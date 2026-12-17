use serde::Serialize;

pub type Result<T, E = MailError> = std::result::Result<T, E>;

/// Errors are grouped by what the caller should do about them.
#[derive(Debug, thiserror::Error)]
pub enum MailError {
    /// Wrong credentials. Retrying without user action risks locking the account.
    #[error("The server rejected the user name or password. {0}")]
    Auth(String),
    /// The connection could not be made or was lost. Safe to retry later.
    #[error("Could not reach the mail server. {0}")]
    Network(String),
    /// The server understood the request and refused it.
    #[error("The mail server refused the request. {0}")]
    Refused(String),
    /// The server sent something we could not understand.
    #[error("Unexpected answer from the mail server. {0}")]
    Protocol(String),
    #[error("Storage problem. {0}")]
    Store(#[from] rusqlite::Error),
    #[error("{0}")]
    Invalid(String),
}

impl MailError {
    pub fn kind(&self) -> &'static str {
        match self {
            MailError::Auth(_) => "auth",
            MailError::Network(_) => "network",
            MailError::Refused(_) => "refused",
            MailError::Protocol(_) => "protocol",
            MailError::Store(_) => "store",
            MailError::Invalid(_) => "invalid",
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        MailError::Invalid(msg.into())
    }
}

impl From<async_imap::error::Error> for MailError {
    fn from(e: async_imap::error::Error) -> Self {
        use async_imap::error::Error as E;
        match e {
            // The IMAP codec reports unparsable input as `io::ErrorKind::Other`.
            E::Io(e) if e.kind() == std::io::ErrorKind::Other => MailError::Protocol(e.to_string()),
            E::Io(e) => MailError::Network(e.to_string()),
            E::ConnectionLost => MailError::Network("The connection was closed.".into()),
            E::No(m) | E::Bad(m) => MailError::Refused(readable(&m)),
            E::Append => MailError::Refused("The message could not be stored.".into()),
            other => MailError::Protocol(other.to_string()),
        }
    }
}

/// `code: None, info: Some("Invalid credentials")` → `Invalid credentials`
fn readable(m: &str) -> String {
    let text = m.split_once("info: Some(\"").map(|(_, t)| t.trim_end_matches("\")").replace("\\\"", "\"").replace("\\'", "'"));
    let code = m.strip_prefix("code: Some(").and_then(|c| c.split_once("),")).map(|(c, _)| c.to_uppercase());
    match (text, code) {
        // Keep machine readable codes that callers look at.
        (Some(t), Some(c)) if c.contains("UNAVAILABLE") || c.contains("TRYCREATE") => format!("{t} [{c}]"),
        (Some(t), _) => t,
        (None, _) => "No reason was given.".into(),
    }
}

impl From<std::io::Error> for MailError {
    fn from(e: std::io::Error) -> Self {
        MailError::Network(e.to_string())
    }
}

impl From<tokio::time::error::Elapsed> for MailError {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        MailError::Network("The server took too long to answer.".into())
    }
}

impl Serialize for MailError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("MailError", 2)?;
        st.serialize_field("kind", self.kind())?;
        st.serialize_field("message", self.to_string().trim())?;
        st.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_texts_are_readable() {
        assert_eq!(readable("code: None, info: Some(\"Can't \\\"do\\\" that\")"), "Can't \"do\" that");
        assert_eq!(readable("code: Some(TryCreate), info: Some(\"No such mailbox\")"), "No such mailbox [TRYCREATE]");
        assert_eq!(readable("code: None, info: None"), "No reason was given.");
    }

    #[test]
    fn serializes_for_the_ui() {
        let j = serde_json::to_value(MailError::Auth("Nope".into())).unwrap();
        assert_eq!(j["kind"], "auth");
        assert!(j["message"].as_str().unwrap().contains("Nope"));
    }
}
