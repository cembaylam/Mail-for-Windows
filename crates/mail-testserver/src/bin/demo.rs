//! Two local mail accounts full of made-up mail, to try the app without a real account.
//!
//! `demo [extra messages]` – see `tools/demo.ps1`, which also starts the app against it.

use mail_testserver::{base64, mail_date, now, TestServer};

const HOUR: i64 = 3600;
const DAY: i64 = 86400;

struct Mail<'a> {
    id: &'a str,
    reply_to: &'a str,
    from: &'a str,
    to: &'a str,
    cc: &'a str,
    subject: &'a str,
    date: i64,
}

impl Mail<'_> {
    fn head(&self) -> String {
        let mut h = format!(
            "Message-ID: <{}@demo>\r\nFrom: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMIME-Version: 1.0\r\n",
            self.id, self.from, self.to, self.subject, mail_date(self.date)
        );
        if !self.cc.is_empty() {
            h += &format!("Cc: {}\r\n", self.cc);
        }
        if !self.reply_to.is_empty() {
            h += &format!("In-Reply-To: <{0}@demo>\r\nReferences: <{0}@demo>\r\n", self.reply_to);
        }
        h
    }

    fn text(&self, body: &str) -> String {
        format!("{}Content-Type: text/plain; charset=utf-8\r\n\r\n{}", self.head(), body.replace('\n', "\r\n"))
    }

    fn html(&self, body: &str) -> String {
        format!("{}Content-Type: text/html; charset=utf-8\r\n\r\n{}", self.head(), body.replace('\n', "\r\n"))
    }

    /// `files`: name, type, content id ("" for a normal attachment), data.
    fn with_files(&self, html: &str, files: &[(&str, &str, &str, &[u8])]) -> String {
        let mut m = format!(
            "{}Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}\r\n",
            self.head(),
            html.replace('\n', "\r\n")
        );
        for (name, mime, cid, data) in files {
            let how = if cid.is_empty() { "attachment" } else { "inline" };
            let id = if cid.is_empty() { String::new() } else { format!("Content-ID: <{cid}>\r\n") };
            let data = base64(data).as_bytes().chunks(76).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("\r\n");
            m += &format!(
                "--b1\r\nContent-Type: {mime}; name=\"{name}\"\r\nContent-Disposition: {how}; filename=\"{name}\"\r\n{id}Content-Transfer-Encoding: base64\r\n\r\n{data}\r\n"
            );
        }
        m + "--b1--\r\n"
    }
}

const NEWSLETTER: &str = r##"<body style="margin:0;background:#f4f1ea"><table width="100%" bgcolor="#f4f1ea" cellpadding="0" cellspacing="0"><tr><td align="center" style="padding:28px 0">
<table width="600" cellpadding="0" cellspacing="0" style="background:#ffffff;border-radius:10px;font-family:Georgia,serif;color:#33302a">
<tr><td style="padding:34px 44px 8px;font-size:13px;letter-spacing:3px;color:#a0522d">THE SLOW KITCHEN</td></tr>
<tr><td style="padding:0 44px;font-size:32px;line-height:38px">Seven soups for the darkest week of the year</td></tr>
<tr><td style="padding:18px 44px;font-size:16px;line-height:26px">When the sun sets before five, the stove becomes the best seat in the house. This week: a roasted squash soup with brown butter, a lentil soup that tastes like it took all day, and the only chicken broth recipe you will ever need.</td></tr>
<tr><td style="padding:6px 44px 22px"><a href="https://example.com/soups" style="display:inline-block;background:#a0522d;color:#ffffff;text-decoration:none;padding:13px 26px;border-radius:6px;font-family:Arial,sans-serif;font-size:15px">Read the recipes</a></td></tr>
<tr><td style="padding:0 44px"><img src="https://example.com/soup.jpg" width="512" height="10" alt=""></td></tr>
<tr><td><table width="100%" cellpadding="0" cellspacing="0"><tr>
<td width="50%" style="padding:16px 12px 30px 44px;font-size:15px;line-height:23px"><b>Squash &amp; brown butter</b><br>45 minutes, one pan, no peeling.</td>
<td width="50%" style="padding:16px 44px 30px 12px;font-size:15px;line-height:23px"><b>Lentils, all day</b><br>The secret is a spoon of miso at the end.</td></tr></table></td></tr>
<tr><td style="padding:18px 44px;background:#faf8f3;font-family:Arial,sans-serif;font-size:12px;color:#9a948a;border-radius:0 0 10px 10px">You receive this because you signed up at a farmers market. <a href="https://example.com/unsubscribe" style="color:#9a948a">Unsubscribe</a></td></tr>
</table></td></tr></table></body>"##;

const RECEIPT: &str = r##"<div style="font-family:Arial,sans-serif;max-width:520px;color:#222"><h2 style="color:#0b7a4b">Your train tickets</h2>
<table width="100%" cellpadding="8" style="border-collapse:collapse;font-size:14px"><tr style="background:#eef7f2"><td><b>Friday 18 December</b></td><td align="right">Coach 4, seats 31–32</td></tr>
<tr><td>08:12 &nbsp; Central Station</td><td align="right">Platform 7</td></tr><tr><td>11:46 &nbsp; Harbour City</td><td align="right">Platform 2</td></tr>
<tr style="border-top:1px solid #ddd"><td><b>Total</b></td><td align="right"><b>€ 86.40</b></td></tr></table><p style="font-size:13px;color:#777">Show this message or the attached PDF on the train.</p></div>"##;

fn fill_home(s: &mut mail_testserver::State, me: &str, extra: i64) {
    let t = now();
    let m = |id, reply_to, from, subject, date| Mail { id, reply_to, from, to: me, cc: "", subject, date };
    let sketch: &[u8] = include_bytes!("../../assets/garden-house.png");
    let maya = "Maya Lindqvist <maya@lindqvist.example>";
    let theo = "Theo Okafor <theo.okafor@studio-north.example>";

    s.create("Family", "");
    s.create("Receipts", "");
    s.create("Projects", "");
    s.create("Projects/Garden House", "");
    s.create("Projects/Book Club", "");

    let cabin = "Re: Cabin weekend – who brings what?";
    s.add("INBOX", m("c1", "", maya, "Cabin weekend – who brings what?", t - 2 * DAY).text("Hi all,\n\nthe cabin is ours from Friday afternoon until Sunday! The kitchen has the basics, but we should split the rest:\n\n- breakfast\n- firewood\n- games\n- one big dinner on Saturday\n\nWho takes what?\n\nMaya"), &["\\Seen"], t - 2 * DAY);
    s.add("Sent", Mail { id: "c2", reply_to: "c1", from: me, to: maya, cc: "", subject: cabin, date: t - 2 * DAY + 2 * HOUR }.text("I'll do Saturday dinner. Thinking of a big pot of chilli, one half without meat.\n\n> Who takes what?"), &["\\Seen"], t - 2 * DAY + 2 * HOUR);
    s.add("INBOX", Mail { cc: "Jonas Weber <jonas@weber.example>", ..m("c3", "c1", theo, cabin, t - DAY) }.html("<div>Firewood and games are on me. I have the new expedition game, it takes four hours and ruins friendships.</div><div><br></div><div>Theo</div><br><blockquote type=\"cite\"><div>On 15 Dec 2026, Maya Lindqvist wrote:</div><br>The kitchen has the basics, but we should split the rest.</blockquote>"), &["\\Seen"], t - DAY);
    s.add("INBOX", m("c4", "c3", maya, cabin, t - 14 * 60).html("<div>Perfect, then I bring breakfast and the good coffee. ☕️</div><div><br></div><div>The road up there can be icy, so let's leave <b>before 2 pm</b>. I can pick up two of you at the station – who needs a ride?</div><div><br></div><div>Maya</div><br><blockquote type=\"cite\"><div>On 16 Dec 2026, Theo Okafor wrote:</div><br>Firewood and games are on me.</blockquote>"), &[], t - 14 * 60);

    s.add("INBOX", m("n1", "", "The Slow Kitchen <letters@slowkitchen.example>", "Seven soups for the darkest week of the year", t - 2 * HOUR).html(NEWSLETTER), &[], t - 2 * HOUR);
    s.add("INBOX", m("p1", "", "Elif Aydın <elif@aydin-architects.example>", "=?utf-8?B?R2FyZGVuIGhvdXNlIOKAkyBmaW5hbCBkcmF3aW5ncw==?=", t - 4 * HOUR).with_files(
        "<div>Hello,</div><div><br></div><div>here are the final drawings for the garden house. The north window is now 20 cm wider, as we discussed, and the roof overhang covers the bench.</div><div><br></div><div><img src=\"cid:sketch@demo\" width=\"340\" alt=\"Sketch\"></div><div><br></div><div>If you are happy with them, I will send everything to the carpenter on Monday.</div><div><br></div><div>Best wishes,<br>Elif</div>",
        &[("sketch.png", "image/png", "sketch@demo", sketch), ("Garden House – Plans.pdf", "application/pdf", "", &[37; 418_000]), ("Costs.xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "", &[80; 23_400]), ("north-side.png", "image/png", "", sketch)],
    ), &["\\Flagged", "\\Seen"], t - 4 * HOUR);
    s.add("INBOX", m("t1", "", "Northern Rail <tickets@northernrail.example>", "Your tickets for Friday", t - 7 * HOUR).with_files(RECEIPT, &[("tickets.pdf", "application/pdf", "", &[37; 88_000])]), &["\\Seen"], t - 7 * HOUR);
    s.add("INBOX", m("d1", "", "Dad <henrik@lindqvist.example>", "The old photo album", t - DAY - 5 * HOUR).text("I found the album from the summer at the lake, the one with the red canoe. I am scanning the pages this week.\n\nYour mother says you were braver then. I say you just could not read the warning signs yet.\n\nCall us on Sunday?\n\nDad"), &["\\Seen", "\\Answered"], t - DAY - 5 * HOUR);
    s.add("INBOX", m("l1", "", "City Library <notices@library.example>", "2 books are due on Tuesday", t - 3 * DAY).text("Dear reader,\n\nthese items are due on Tuesday:\n\n  The Left Hand of Darkness\n  A Field Guide to Getting Lost\n\nYou can renew them once at https://library.example/renew without visiting us.\n\nYour City Library"), &["\\Seen"], t - 3 * DAY);
    s.add("INBOX", m("b1", "", "Priya Raman <priya@bookclub.example>", "January pick: your votes please", t - 4 * DAY).text("Three candidates this time:\n\n1. Piranesi\n2. The Summer Book\n3. Stoner\n\nVotes until Sunday. Last month's winner was decided by a coin, let's do better."), &["\\Seen", "\\Flagged"], t - 4 * DAY);
    s.add("INBOX", m("r1", "", "Riverside Dental <hello@riversidedental.example>", "Appointment confirmed: 6 January, 09:30", t - 6 * DAY).text("Your appointment is confirmed.\n\nWednesday, 6 January at 09:30\nDr. Novak, room 3\n\nPlease arrive five minutes early."), &["\\Seen"], t - 6 * DAY);
    s.add("INBOX", m("g1", "", "Jonas Weber <jonas@weber.example>", "That song from yesterday", t - 12 * DAY).text("Found it! It was on the radio again this morning. I'll play it in the car on Friday, all of it, no skipping."), &["\\Seen"], t - 12 * DAY);

    s.add("Projects/Garden House", m("gh1", "", "Elif Aydın <elif@aydin-architects.example>", "First sketches", t - 40 * DAY).text("Three directions to react to. My favourite is the second one, but I won't say why yet."), &["\\Seen"], t - 40 * DAY);
    s.add("Receipts", m("rc1", "", "Paper & Ink <shop@paperink.example>", "Receipt #20417", t - 30 * DAY).text("2 x Notebook A5, dotted\n1 x Fountain pen ink, blue-black\n\nTotal: € 31.50"), &["\\Seen"], t - 30 * DAY);
    s.add("Junk", m("j1", "", "Prize Department <win@lucky.example>", "YOU ARE THE 1.000.000th VISITOR", t - 2 * DAY).text("Claim now!!!"), &[], t - 2 * DAY);
    s.add("Drafts", Mail { id: "dr1", reply_to: "", from: me, to: "Dad <henrik@lindqvist.example>", cc: "", subject: "Sunday", date: t - DAY }.text("Hi Dad,\n\nSunday works, around four? I want to hear about the"), &["\\Seen", "\\Draft"], t - DAY);

    let people = ["Ada Moreau <ada@moreau.example>", theo, maya, "Samuel Ito <samuel@ito.example>", "Workshop Berlin <events@workshop.example>", "Nora Haddad <nora@haddad.example>"];
    let topics = ["Notes from Thursday", "Photos from the hike", "Invoice for November", "Quick question about the shelf", "Plans for the spring", "Minutes and next steps", "The recipe you asked for", "Change of address"];
    for i in 0..extra {
        let (p, topic) = (people[(i % 6) as usize], topics[(i % 8) as usize]);
        let date = t - 13 * DAY - i * 3 * HOUR;
        let id = format!("x{i}");
        let mail = Mail { id: &id, reply_to: "", from: p, to: me, cc: "", subject: topic, date }.text("Just a short note so that this does not get lost. The details are in the shared folder, and nothing here is urgent.\n\nTalk soon!");
        s.add("INBOX", mail, if i % 9 == 4 { &[] } else { &["\\Seen"] }, date);
    }
}

fn fill_work(s: &mut mail_testserver::State, me: &str) {
    let t = now();
    let m = |id, reply_to, from, subject, date| Mail { id, reply_to, from, to: me, cc: "", subject, date };
    let theo = "Theo Okafor <theo.okafor@studio-north.example>";
    s.add("INBOX", m("w1", "", theo, "Homepage draft is up for review", t - 50 * 60).html("<div>Hi,</div><div><br></div><div>the new homepage draft is on the staging site. Three things I'd like your eyes on:</div><ol><li>Is the first sentence clear without knowing us?</li><li>The colours of the buttons in dark mode</li><li>Loading time on the train Wi-Fi</li></ol><div>No rush, tomorrow noon is fine. <a href=\"https://staging.studio-north.example\">Open the draft</a></div><div><br></div><div>Theo</div>"), &[], t - 50 * 60);
    s.add("INBOX", m("w2", "", "Ingrid Solberg <ingrid@studio-north.example>", "Moving Thursday's meeting to 10:30", t - 5 * HOUR).text("Good morning,\n\nthe client asked for a later start, so we begin at 10:30 instead of 9:00. Same room, same people, better coffee.\n\nIngrid"), &["\\Seen"], t - 5 * HOUR);
    s.add("INBOX", m("w3", "", "Build Monitor <builds@studio-north.example>", "Nightly build passed", t - 9 * HOUR).text("All 1,284 tests passed in 3 min 12 s."), &["\\Seen"], t - 9 * HOUR);
    s.add("INBOX", m("w4", "", "Ingrid Solberg <ingrid@studio-north.example>", "Offer for the museum project", t - 2 * DAY).with_files("<div>Please read the second page carefully, the timeline is ambitious. I marked the risky parts.</div><div><br></div><div>Ingrid</div>", &[("Offer Museum v4.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "", &[80; 64_000])]), &["\\Seen"], t - 2 * DAY);
}

#[tokio::main]
async fn main() {
    let extra = std::env::args().nth(1).and_then(|n| n.parse().ok()).unwrap_or(60);
    let home = TestServer::start_on("alex@home.example", "demo", 11143, 11025).await;
    let work = TestServer::start_on("alex@studio-north.example", "demo", 12143, 12025).await;
    home.with(|s| {
        s.loopback = true;
        fill_home(s, "Alex Winter <alex@home.example>", extra);
    });
    work.with(|s| {
        s.loopback = true;
        fill_work(s, "Alex Winter <alex@studio-north.example>");
    });
    println!("demo mail servers are running; stop with Ctrl+C");
    let _ = tokio::signal::ctrl_c().await;
}
