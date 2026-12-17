//! An in-memory IMAP and SMTP server with switches for everything that goes wrong in real life.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct Msg {
    pub uid: u32,
    pub flags: BTreeSet<String>,
    pub date: i64,
    pub raw: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct Mailbox {
    pub attrs: String,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub msgs: Vec<Msg>,
}

#[derive(Debug, Clone)]
pub struct SentMail {
    pub from: String,
    pub to: Vec<String>,
    pub data: String,
}

pub struct State {
    pub user: String,
    pub pass: String,
    pub caps: String,
    pub boxes: BTreeMap<String, Mailbox>,
    pub sent: Vec<SentMail>,
    /// Every IMAP command received, without its tag.
    pub log: Vec<String>,
    /// Answer the next n commands with this name with NO.
    pub refuse: HashMap<String, u32>,
    /// Perform the next n commands with this name, then cut the connection instead of answering.
    pub drop_after: HashMap<String, u32>,
    /// Answer recipients containing this text with 550.
    pub reject_rcpt: Option<String>,
    /// Number of SMTP sessions to turn away with a temporary error.
    pub smtp_busy: u32,
    pub offline: bool,
    /// Put mail sent to the account's own user into the inbox, like a real server.
    pub loopback: bool,
    generation: u64,
}

impl State {
    pub fn add(&mut self, mailbox: &str, raw: impl AsRef<[u8]>, flags: &[&str], date: i64) -> u32 {
        let b = self.boxes.get_mut(mailbox).unwrap_or_else(|| panic!("no mailbox {mailbox}"));
        let uid = b.uidnext;
        b.uidnext += 1;
        b.msgs.push(Msg { uid, flags: flags.iter().map(|s| s.to_string()).collect(), date, raw: raw.as_ref().to_vec() });
        self.generation += 1;
        uid
    }

    pub fn create(&mut self, name: &str, attrs: &str) {
        let v = 1000 + self.boxes.len() as u32;
        self.boxes
            .entry(name.into())
            .or_insert(Mailbox { attrs: attrs.into(), uidvalidity: v, uidnext: 1, msgs: vec![] });
    }

    pub fn count(&self, mailbox: &str) -> usize {
        self.boxes.get(mailbox).map_or(0, |b| b.msgs.len())
    }

    fn take(map: &mut HashMap<String, u32>, key: &str) -> bool {
        match map.get_mut(key) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    }
}

#[derive(Clone)]
pub struct TestServer {
    state: Arc<Mutex<State>>,
    changed: watch::Sender<u64>,
    pub imap_port: u16,
    pub smtp_port: u16,
}

pub const ALL_CAPS: &str = "IMAP4rev1 IDLE MOVE UIDPLUS SPECIAL-USE";

impl TestServer {
    pub async fn start(user: &str, pass: &str) -> TestServer {
        Self::start_on(user, pass, 0, 0).await
    }

    pub async fn start_on(user: &str, pass: &str, imap: u16, smtp: u16) -> TestServer {
        let mut st = State {
            user: user.into(),
            pass: pass.into(),
            caps: ALL_CAPS.into(),
            boxes: BTreeMap::new(),
            sent: vec![],
            log: vec![],
            refuse: HashMap::new(),
            drop_after: HashMap::new(),
            reject_rcpt: None,
            smtp_busy: 0,
            offline: false,
            loopback: false,
            generation: 0,
        };
        for (n, a) in [("INBOX", ""), ("Drafts", "\\Drafts"), ("Sent", "\\Sent"), ("Trash", "\\Trash"), ("Junk", "\\Junk"), ("Archive", "\\Archive")] {
            st.create(n, a);
        }
        let imap = TcpListener::bind(("127.0.0.1", imap)).await.expect("bind imap");
        let smtp = TcpListener::bind(("127.0.0.1", smtp)).await.expect("bind smtp");
        let s = TestServer {
            state: Arc::new(Mutex::new(st)),
            changed: watch::channel(0).0,
            imap_port: imap.local_addr().unwrap().port(),
            smtp_port: smtp.local_addr().unwrap().port(),
        };
        let a = s.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = imap.accept().await {
                if !a.lock().offline {
                    tokio::spawn(a.clone().imap(c));
                }
            }
        });
        let b = s.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = smtp.accept().await {
                if !b.lock().offline {
                    tokio::spawn(b.clone().smtp(c));
                }
            }
        });
        s
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the state and wakes up connections in IDLE.
    pub fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let (r, g) = {
            let mut s = self.lock();
            let r = f(&mut s);
            s.generation += 1;
            (r, s.generation)
        };
        self.changed.send_replace(g);
        r
    }

    /// Refuses new connections and cuts the existing ones.
    pub fn set_offline(&self, offline: bool) {
        self.with(|s| s.offline = offline);
    }

    async fn imap(self, c: TcpStream) {
        let _ = c.set_nodelay(true);
        let (r, mut w) = c.into_split();
        let mut r = BufReader::with_capacity(1 << 16, r);
        let mut selected: Option<String> = None;
        let mut authed = false;
        let mut changed = self.changed.subscribe();
        if w.write_all(b"* OK Test server ready\r\n").await.is_err() {
            return;
        }
        loop {
            let cmd = tokio::select! {
                c = read_command(&mut r, &mut w) => c,
                _ = async { while changed.changed().await.is_ok() { if self.lock().offline { break } } } => return,
            };
            let Some(cmd) = cmd else { return };
            if cmd.len() < 2 {
                let _ = w.write_all(b"* BAD what?\r\n").await;
                continue;
            }
            let tag = cmd[0].text();
            let mut name = cmd[1].text().to_uppercase();
            let mut args = &cmd[2..];
            let uid = name == "UID";
            if uid && !args.is_empty() {
                name = args[0].text().to_uppercase();
                args = &args[1..];
            }
            let line = cmd[1..].iter().map(|t| t.text()).collect::<Vec<_>>().join(" ");
            let (refuse, cut) = {
                let mut s = self.lock();
                if name != "LOGIN" {
                    s.log.push(line);
                }
                let s = &mut *s;
                (State::take(&mut s.refuse, &name), State::take(&mut s.drop_after, &name))
            };
            if refuse {
                if w.write_all(format!("{tag} NO {name} refused\r\n").as_bytes()).await.is_err() {
                    return;
                }
                continue;
            }
            if name == "IDLE" {
                if self.idle(&tag, &selected, &mut r, &mut w).await.is_none() {
                    return;
                }
                continue;
            }
            let mut out = Vec::new();
            let ok = self.run(&name, args, &mut selected, &mut authed, &mut out);
            if cut {
                return;
            }
            let end = match ok {
                Ok(m) => format!("{tag} OK {m}\r\n"),
                Err(m) => format!("{tag} NO {m}\r\n"),
            };
            out.extend_from_slice(end.as_bytes());
            if w.write_all(&out).await.is_err() || name == "LOGOUT" {
                return;
            }
        }
    }

    async fn idle(
        &self,
        tag: &str,
        selected: &Option<String>,
        r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
        w: &mut tokio::net::tcp::OwnedWriteHalf,
    ) -> Option<()> {
        let name = selected.clone()?;
        let mut rx = self.changed.subscribe();
        w.write_all(b"+ idling\r\n").await.ok()?;
        let mut line = String::new();
        let shape = |s: &Self| {
            let st = s.lock();
            (st.offline, st.boxes.get(&name).map(|b| b.msgs.iter().map(|m| (m.uid, m.flags.len())).collect::<Vec<_>>()))
        };
        let mut last = shape(self);
        loop {
            tokio::select! {
                n = r.read_line(&mut line) => {
                    if n.ok()? == 0 { return None }
                    w.write_all(format!("{tag} OK done\r\n").as_bytes()).await.ok()?;
                    return Some(());
                }
                c = rx.changed() => {
                    c.ok()?;
                    let now = shape(self);
                    if now.0 { return None }
                    if now != last {
                        let n = now.1.as_ref().map_or(0, Vec::len);
                        w.write_all(format!("* {n} EXISTS\r\n").as_bytes()).await.ok()?;
                        last = now;
                    }
                }
            }
        }
    }

    fn run(&self, name: &str, args: &[Tok], selected: &mut Option<String>, authed: &mut bool, out: &mut Vec<u8>) -> Result<String, String> {
        let arg = |i: usize| args.get(i).map(Tok::text).unwrap_or_default();
        if !*authed && !matches!(name, "LOGIN" | "CAPABILITY" | "LOGOUT" | "NOOP") {
            return Err("[AUTHENTICATIONFAILED] log in first".into());
        }
        match name {
            "CAPABILITY" => out.extend_from_slice(format!("* CAPABILITY {}\r\n", self.lock().caps).as_bytes()),
            "NOOP" | "SUBSCRIBE" => {}
            "LOGOUT" => out.extend_from_slice(b"* BYE\r\n"),
            "LOGIN" => {
                let s = self.lock();
                if arg(0) != s.user || arg(1) != s.pass {
                    return Err("[AUTHENTICATIONFAILED] Invalid credentials".into());
                }
                *authed = true;
            }
            "LIST" => {
                for (n, b) in &self.lock().boxes {
                    out.extend_from_slice(format!("* LIST ({}) \"/\" \"{n}\"\r\n", b.attrs).as_bytes());
                }
            }
            "CREATE" => self.with(|s| {
                if s.boxes.contains_key(&arg(0)) {
                    return Err("[ALREADYEXISTS] Mailbox exists".to_string());
                }
                s.create(&arg(0), "");
                Ok(())
            })?,
            "SELECT" => {
                let s = self.lock();
                let b = s.boxes.get(&arg(0)).ok_or("[NONEXISTENT] No such mailbox")?;
                out.extend_from_slice(
                    format!(
                        "* {} EXISTS\r\n* 0 RECENT\r\n* FLAGS (\\Seen \\Flagged \\Answered \\Deleted \\Draft)\r\n* OK [UIDVALIDITY {}] ok\r\n* OK [UIDNEXT {}] ok\r\n",
                        b.msgs.len(), b.uidvalidity, b.uidnext
                    )
                    .as_bytes(),
                );
                *selected = Some(arg(0));
            }
            "SEARCH" => {
                let s = self.lock();
                let b = current(&s, selected)?;
                let hit: Vec<String> = b
                    .msgs
                    .iter()
                    .filter(|m| {
                        arg(0).eq_ignore_ascii_case("ALL") || {
                            let head = String::from_utf8_lossy(header(&m.raw)).to_lowercase();
                            head.contains(&format!("{}: {}", arg(1), arg(2)).to_lowercase())
                        }
                    })
                    .map(|m| m.uid.to_string())
                    .collect();
                out.extend_from_slice(format!("* SEARCH {}\r\n", hit.join(" ")).as_bytes());
            }
            "FETCH" => {
                let s = self.lock();
                let b = current(&s, selected)?;
                let what = args[1..].iter().map(Tok::text).collect::<Vec<_>>().join(" ").to_uppercase();
                for (i, m) in b.msgs.iter().enumerate().filter(|(_, m)| in_set(&arg(0), m.uid)) {
                    let mut f = format!("* {} FETCH (UID {}", i + 1, m.uid).into_bytes();
                    if what.contains("FLAGS") {
                        f.extend_from_slice(format!(" FLAGS ({})", m.flags.iter().cloned().collect::<Vec<_>>().join(" ")).as_bytes());
                    }
                    if what.contains("INTERNALDATE") {
                        f.extend_from_slice(format!(" INTERNALDATE \"{}\"", imap_date(m.date)).as_bytes());
                    }
                    if what.contains("RFC822.SIZE") {
                        f.extend_from_slice(format!(" RFC822.SIZE {}", m.raw.len()).as_bytes());
                    }
                    for (key, data) in [("BODY.PEEK[HEADER]", header(&m.raw)), ("BODY.PEEK[]", &m.raw[..])] {
                        if what.contains(key) {
                            f.extend_from_slice(format!(" {} {{{}}}\r\n", key.replace(".PEEK", ""), data.len()).as_bytes());
                            f.extend_from_slice(data);
                        }
                    }
                    f.extend_from_slice(b")\r\n");
                    out.extend_from_slice(&f);
                }
            }
            "STORE" => self.with(|s| {
                let b = current_mut(s, selected)?;
                let add = arg(1).starts_with('+');
                for m in b.msgs.iter_mut().filter(|m| in_set(&arg(0), m.uid)) {
                    for f in args[2..].iter().map(Tok::text).filter(|t| t.starts_with('\\')) {
                        if add {
                            m.flags.insert(f);
                        } else {
                            m.flags.remove(&f);
                        }
                    }
                }
                Ok::<_, String>(())
            })?,
            "EXPUNGE" => self.with(|s| {
                let b = current_mut(s, selected)?;
                let set = arg(0);
                b.msgs.retain(|m| !m.flags.contains("\\Deleted") || (!set.is_empty() && !in_set(&set, m.uid)));
                Ok::<_, String>(())
            })?,
            "COPY" | "MOVE" => self.with(|s| {
                let dest = arg(1);
                if !s.boxes.contains_key(&dest) {
                    return Err("[TRYCREATE] No such mailbox".to_string());
                }
                let b = current_mut(s, selected)?;
                let hit: Vec<Msg> = b.msgs.iter().filter(|m| in_set(&arg(0), m.uid)).cloned().collect();
                if name == "MOVE" {
                    b.msgs.retain(|m| !in_set(&arg(0), m.uid));
                }
                let d = s.boxes.get_mut(&dest).unwrap();
                for mut m in hit {
                    m.uid = d.uidnext;
                    d.uidnext += 1;
                    d.msgs.push(m);
                }
                Ok(())
            })?,
            "APPEND" => {
                let raw = args.last().map(|t| t.bytes().to_vec()).unwrap_or_default();
                let flags: Vec<String> = args.iter().map(Tok::text).filter(|t| t.starts_with('\\')).collect();
                self.with(|s| {
                    if !s.boxes.contains_key(&arg(0)) {
                        return Err("[TRYCREATE] No such mailbox".to_string());
                    }
                    let f: Vec<&str> = flags.iter().map(String::as_str).collect();
                    s.add(&arg(0), raw, &f, now());
                    Ok(())
                })?
            }
            _ => return Err(format!("unknown command {name}")),
        }
        Ok(format!("{name} completed"))
    }

    async fn smtp(self, c: TcpStream) -> Option<()> {
        let (r, mut w) = c.into_split();
        let mut r = BufReader::new(r);
        {
            let busy = {
                let mut s = self.lock();
                let b = s.smtp_busy > 0;
                s.smtp_busy = s.smtp_busy.saturating_sub(1);
                b
            };
            if busy {
                w.write_all(b"421 too busy, try later\r\n").await.ok()?;
                return None;
            }
        }
        w.write_all(b"220 test ESMTP\r\n").await.ok()?;
        let (mut from, mut to, mut authed) = (String::new(), Vec::new(), false);
        loop {
            let mut line = String::new();
            if r.read_line(&mut line).await.ok()? == 0 {
                return None;
            }
            let l = line.trim_end().to_string();
            let up = l.to_uppercase();
            let addr = || l.split_once('<').and_then(|x| x.1.split_once('>')).map(|x| x.0.to_string()).unwrap_or_default();
            let reply: String = if up.starts_with("EHLO") || up.starts_with("HELO") {
                "250-test\r\n250-8BITMIME\r\n250 AUTH PLAIN LOGIN\r\n".into()
            } else if up.starts_with("AUTH PLAIN") {
                let token = unbase64(l[10..].trim());
                let ok = {
                    let s = self.lock();
                    token == format!("\0{}\0{}", s.user, s.pass).into_bytes()
                };
                authed = ok;
                if ok { "235 ok\r\n".into() } else { "535 5.7.8 Username and Password not accepted\r\n".into() }
            } else if up.starts_with("MAIL") {
                from = addr();
                if authed { "250 ok\r\n".into() } else { "530 authenticate first\r\n".into() }
            } else if up.starts_with("RCPT") {
                let a = addr();
                let bad = self.lock().reject_rcpt.as_ref().is_some_and(|x| a.contains(x.as_str()));
                if bad {
                    format!("550 5.1.1 {a}: no such user\r\n")
                } else {
                    to.push(a);
                    "250 ok\r\n".into()
                }
            } else if up == "DATA" {
                w.write_all(b"354 go\r\n").await.ok()?;
                let mut data = String::new();
                loop {
                    let mut l = Vec::new();
                    if r.read_until(b'\n', &mut l).await.ok()? == 0 {
                        return None;
                    }
                    if l == b".\r\n" {
                        break;
                    }
                    let l = if l.starts_with(b"..") { &l[1..] } else { &l[..] };
                    data.push_str(&String::from_utf8_lossy(l));
                }
                self.with(|s| {
                    if s.loopback && to.contains(&s.user) {
                        s.add("INBOX", &data, &[], now());
                    }
                    s.sent.push(SentMail { from: from.clone(), to: std::mem::take(&mut to), data });
                });
                "250 accepted\r\n".into()
            } else if up == "QUIT" {
                w.write_all(b"221 bye\r\n").await.ok()?;
                return None;
            } else if up == "NOOP" || up == "RSET" {
                "250 ok\r\n".into()
            } else {
                "502 what?\r\n".into()
            };
            w.write_all(reply.as_bytes()).await.ok()?;
        }
    }
}

fn current<'a>(s: &'a State, sel: &Option<String>) -> Result<&'a Mailbox, String> {
    sel.as_ref().and_then(|n| s.boxes.get(n)).ok_or_else(|| "nothing selected".into())
}

fn current_mut<'a>(s: &'a mut State, sel: &Option<String>) -> Result<&'a mut Mailbox, String> {
    sel.as_ref().and_then(|n| s.boxes.get_mut(n)).ok_or_else(|| "nothing selected".into())
}

fn header(raw: &[u8]) -> &[u8] {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map_or(raw, |i| &raw[..i + 4])
}

fn in_set(set: &str, uid: u32) -> bool {
    set.split(',').any(|p| match p.split_once(':') {
        Some((a, b)) => {
            let (a, b) = (a.parse().unwrap_or(0), if b == "*" { u32::MAX } else { b.parse().unwrap_or(0) });
            (a..=b).contains(&uid)
        }
        None => p.parse() == Ok(uid),
    })
}

enum Tok {
    Text(String),
    Literal(Vec<u8>),
}

impl Tok {
    fn text(&self) -> String {
        match self {
            Tok::Text(t) => t.clone(),
            Tok::Literal(b) => String::from_utf8_lossy(b).into_owned(),
        }
    }
    fn bytes(&self) -> &[u8] {
        match self {
            Tok::Text(t) => t.as_bytes(),
            Tok::Literal(b) => b,
        }
    }
}

/// Splits a command into words, quoted strings and literals. Parentheses are only separators here.
async fn read_command(r: &mut BufReader<tokio::net::tcp::OwnedReadHalf>, w: &mut tokio::net::tcp::OwnedWriteHalf) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    loop {
        let mut line = Vec::new();
        if r.read_until(b'\n', &mut line).await.ok()? == 0 {
            return None;
        }
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        let mut chars = line.chars().peekable();
        let mut literal = None;
        while let Some(&c) = chars.peek() {
            match c {
                ' ' | '(' | ')' => {
                    chars.next();
                }
                '"' => {
                    chars.next();
                    let mut s = String::new();
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => s.extend(chars.next()),
                            '"' => break,
                            c => s.push(c),
                        }
                    }
                    out.push(Tok::Text(s));
                }
                '{' => {
                    let s: String = chars.by_ref().collect();
                    literal = s.trim_matches(['{', '}', '+']).parse::<usize>().ok();
                }
                _ => {
                    let mut s = String::new();
                    while let Some(&c) = chars.peek() {
                        if matches!(c, ' ' | '(' | ')') {
                            break;
                        }
                        s.push(c);
                        chars.next();
                    }
                    out.push(Tok::Text(s));
                }
            }
        }
        let Some(n) = literal else { return Some(out) };
        w.write_all(b"+ go on\r\n").await.ok()?;
        let mut data = vec![0; n];
        r.read_exact(&mut data).await.ok()?;
        out.push(Tok::Literal(data));
    }
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

/// (year, month, day, hour, minute, second) in UTC.
fn civil(t: i64) -> (i64, usize, i64, i64, i64, i64) {
    let z = t.div_euclid(86400) + 719468;
    let s = t.rem_euclid(86400);
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m as usize, d, s / 3600, s / 60 % 60, s % 60)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn imap_date(t: i64) -> String {
    let (y, m, d, h, mi, s) = civil(t);
    format!("{d:02}-{}-{y} {h:02}:{mi:02}:{s:02} +0000", MONTHS[m - 1])
}

pub fn mail_date(t: i64) -> String {
    let (y, m, d, h, mi, s) = civil(t);
    format!("{d} {} {y} {h:02}:{mi:02}:{s:02} +0000", MONTHS[m - 1])
}

fn unbase64(s: &str) -> Vec<u8> {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut acc, mut bits, mut out) = (0u32, 0, Vec::new());
    for v in s.bytes().filter_map(|b| T.iter().position(|&x| x == b)) {
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (i, c) in data.chunks(3).enumerate() {
        if i > 0 && i % 19 == 0 {
            out.push_str("\r\n");
        }
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            out.push(if k <= c.len() { T[(n >> (18 - 6 * k)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// A simple text message for tests.
pub fn text_mail(id: &str, from: &str, subject: &str, body: &str, date: i64, extra: &str) -> String {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\nDate: {}\r\n{extra}MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n",
        mail_date(date)
    )
}
