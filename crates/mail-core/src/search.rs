//! Turns what people type in the search field into an FTS5 query plus filters.

use crate::text::fold;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// FTS5 MATCH expression; empty when only filters were given.
    pub fts: String,
    pub unread: bool,
    pub flagged: bool,
    pub attachments: bool,
}

/// Supports `from:`, `to:`, `subject:`, `is:unread`, `is:flagged`, `has:attachment` and "phrases".
/// Every word must match, as a prefix, so results narrow while typing.
pub fn parse(input: &str) -> Query {
    let mut q = Query::default();
    let mut terms = Vec::new();
    for (field, value) in tokens(input) {
        let f = fold(&field);
        let v = fold(&value);
        match (f.as_str(), v.as_str()) {
            ("is", "unread") => q.unread = true,
            ("is", "flagged") => q.flagged = true,
            ("has", "attachment" | "attachments") => q.attachments = true,
            _ => {
                let column = match f.as_str() {
                    "" => None,
                    "from" => Some("sender"),
                    "to" | "cc" => Some("recipients"),
                    "subject" => Some("subject"),
                    // "http://…" or "10:30" – not a field, search for the text itself.
                    _ => {
                        push(&mut terms, None, &format!("{f} {v}"));
                        continue;
                    }
                };
                push(&mut terms, column, &v);
            }
        }
    }
    q.fts = terms.join(" AND ");
    q
}

fn push(terms: &mut Vec<String>, column: Option<&str>, value: &str) {
    // The tokenizer splits on punctuation, so a value without any letter or digit matches nothing.
    if !value.chars().any(char::is_alphanumeric) {
        return;
    }
    let quoted = format!("\"{}\"*", value.replace('"', "\"\""));
    terms.push(match column {
        Some(c) => format!("{c} : {quoted}"),
        None => quoted,
    });
}

fn tokens(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut field, mut cur) = (String::new(), String::new());
    let mut quoted = false;
    let mut had_quote = false;
    for c in input.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                had_quote = true;
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() || !field.is_empty() {
                    out.push((std::mem::take(&mut field), std::mem::take(&mut cur)));
                }
                had_quote = false;
            }
            ':' if !quoted && !had_quote && field.is_empty() && !cur.is_empty() => {
                field = std::mem::take(&mut cur);
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || !field.is_empty() {
        out.push((field, cur));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_are_prefixes() {
        assert_eq!(parse("Quarterly rep").fts, r#""quarterly"* AND "rep"*"#);
    }

    #[test]
    fn fields_and_filters() {
        let q = parse(r#"from:anna subject:"big plan" is:unread has:attachment is:flagged"#);
        assert_eq!(q.fts, r#"sender : "anna"* AND subject : "big plan"*"#);
        assert!(q.unread && q.attachments && q.flagged);
    }

    #[test]
    fn hostile_input_is_quoted() {
        assert_eq!(parse(r#"a" OR b*"#).fts, r#""a or b*"*"#);
        assert_eq!(parse("( ) * -").fts, "");
        assert_eq!(parse("").fts, "");
        assert_eq!(parse("NEAR").fts, r#""near"*"#);
    }

    #[test]
    fn unknown_field_is_text() {
        assert_eq!(parse("http://example.com").fts, r#""http //example.com"*"#);
        assert_eq!(parse("from:").fts, "");
    }
}
