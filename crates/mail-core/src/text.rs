//! Small text helpers: search folding, subjects and mailbox names.

/// Lower-cases and folds the Turkish dotted/dotless i so that "İstanbul", "ISTANBUL" and
/// "istanbul" all find each other. Other diacritics are folded by the FTS tokenizer.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'İ' | 'I' | 'ı' => out.push('i'),
            c if c.is_ascii() => out.push(c.to_ascii_lowercase()),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

const PREFIXES: &[&str] = &["re", "fwd", "fw", "aw", "wg", "ynt", "ilt", "sv", "vs", "tr", "rv"];

/// Strips any run of reply and forward markers ("Re: Fwd: [2] …") from a subject.
pub fn base_subject(s: &str) -> &str {
    let mut s = s.trim();
    'outer: loop {
        if let Some(colon) = s.find(':') {
            let head = s[..colon].trim();
            // "Re[2]" and "Re(2)"
            let word = head.split(['[', '(']).next().unwrap_or("").trim();
            for p in PREFIXES {
                if word.eq_ignore_ascii_case(p) {
                    s = s[colon + 1..].trim_start();
                    continue 'outer;
                }
            }
        }
        return s;
    }
}

pub fn collapse_whitespace(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(s.len()));
    let mut n = 0;
    let mut space = false;
    for c in s.chars() {
        // Newsletters pad their preview text with invisible characters.
        let invisible = matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}' | '\u{ad}' | '\u{34f}' | '\u{2060}' | '\u{2007}' | '\u{fffc}' | '\u{61c}');
        if invisible {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = true;
            continue;
        }
        if space && n > 0 {
            out.push(' ');
            n += 1;
        }
        space = false;
        if n >= max_chars {
            break;
        }
        out.push(c);
        n += 1;
    }
    out.truncate(out.trim_end().len());
    out
}

/// Decodes IMAP's modified UTF-7 mailbox names (RFC 3501 §5.1.3).
pub fn decode_utf7(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let code = &after[..end];
        if code.is_empty() {
            out.push('&');
        } else if let Some(text) = decode_b64_utf16(code) {
            out.push_str(&text);
        } else {
            out.push_str(&rest[start..start + end + 2]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+,";

fn decode_b64_utf16(code: &str) -> Option<String> {
    let (mut acc, mut bits) = (0u32, 0);
    let mut units = Vec::new();
    for b in code.bytes() {
        let v = B64.iter().position(|&x| x == b)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 16 {
            bits -= 16;
            units.push((acc >> bits) as u16);
            acc &= (1 << bits) - 1;
        }
    }
    String::from_utf16(&units).ok()
}

pub fn encode_utf7(s: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<u16> = Vec::new();
    fn flush(out: &mut String, pending: &mut Vec<u16>) {
        if pending.is_empty() {
            return;
        }
        out.push('&');
        let (mut acc, mut bits) = (0u32, 0);
        for u in pending.drain(..) {
            acc = (acc << 16) | u as u32;
            bits += 16;
            while bits >= 6 {
                bits -= 6;
                out.push(B64[((acc >> bits) & 63) as usize] as char);
                acc &= (1 << bits) - 1;
            }
        }
        if bits > 0 {
            out.push(B64[((acc << (6 - bits)) & 63) as usize] as char);
        }
        out.push('-');
    }
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut out, &mut pending);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            let mut buf = [0u16; 2];
            pending.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut out, &mut pending);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_turkish_i() {
        assert_eq!(fold("İSTANBUL Işık"), "istanbul işik");
        assert_eq!(fold("ISTANBUL"), fold("istanbul"));
    }

    #[test]
    fn strips_reply_prefixes() {
        assert_eq!(base_subject("Re: Fwd: RE[2]: Lunch: today?"), "Lunch: today?");
        assert_eq!(base_subject("Ynt: Toplantı"), "Toplantı");
        assert_eq!(base_subject("Report: Q3"), "Report: Q3");
        assert_eq!(base_subject("Re:"), "");
        assert_eq!(base_subject(""), "");
    }

    #[test]
    fn utf7_round_trips() {
        for (plain, wire) in [
            ("Gönderilmiş", "G&APY-nderilmi&AV8-"),
            ("R&D", "R&-D"),
            ("日本語", "&ZeVnLIqe-"),
            ("INBOX", "INBOX"),
            ("🎉 fun", "&2DzfiQ- fun"),
        ] {
            assert_eq!(encode_utf7(plain), wire);
            assert_eq!(decode_utf7(wire), plain);
        }
    }

    #[test]
    fn broken_utf7_is_left_alone() {
        assert_eq!(decode_utf7("a&b"), "a&b");
        assert_eq!(decode_utf7("a&!!-b"), "a&!!-b");
    }

    #[test]
    fn whitespace_is_collapsed_and_limited() {
        assert_eq!(collapse_whitespace("  a \r\n\t b\u{200c}\u{200c} c ", 100), "a b c");
        assert_eq!(collapse_whitespace("abcdef", 3), "abc");
        assert_eq!(collapse_whitespace("", 3), "");
    }
}
