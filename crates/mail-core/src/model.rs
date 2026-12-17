use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    Tls,
    StartTls,
    /// Plain text. Only offered for local bridges and used by the tests.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

impl Server {
    pub fn new(host: &str, port: u16, security: Security) -> Self {
        Server { host: host.into(), port, security }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(default)]
    pub id: i64,
    /// What the sidebar calls the account, e.g. "Work".
    pub label: String,
    pub email: String,
    /// The sender name on outgoing mail.
    #[serde(default)]
    pub full_name: String,
    pub username: String,
    pub imap: Server,
    pub smtp: Server,
    /// HTML.
    #[serde(default)]
    pub signature: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inbox,
    Drafts,
    Sent,
    Archive,
    Junk,
    Trash,
    Other,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Inbox => "inbox",
            Role::Drafts => "drafts",
            Role::Sent => "sent",
            Role::Archive => "archive",
            Role::Junk => "junk",
            Role::Trash => "trash",
            Role::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Role {
        match s {
            "inbox" => Role::Inbox,
            "drafts" => Role::Drafts,
            "sent" => Role::Sent,
            "archive" => Role::Archive,
            "junk" => Role::Junk,
            "trash" => Role::Trash,
            _ => Role::Other,
        }
    }

    /// The name used when the server has no such mailbox and one must be created.
    pub fn default_name(self) -> &'static str {
        match self {
            Role::Inbox => "INBOX",
            Role::Drafts => "Drafts",
            Role::Sent => "Sent",
            Role::Archive => "Archive",
            Role::Junk => "Junk",
            Role::Trash => "Trash",
            Role::Other => "Other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Folder {
    pub id: i64,
    pub account_id: i64,
    /// The exact name on the wire.
    #[serde(skip)]
    pub path: String,
    /// Decoded path, separated by `/`. Used to build the tree.
    pub display_path: String,
    pub name: String,
    pub role: Role,
    pub selectable: bool,
    /// Holds a copy of everything (Gmail's All Mail): never worth downloading twice.
    pub holds_all: bool,
    /// Exists only locally so far.
    #[serde(skip)]
    pub pending_create: bool,
    #[serde(skip)]
    pub uidvalidity: Option<u32>,
    /// The first complete pass is done, so new mail is really new.
    pub synced: bool,
    pub total: i64,
    pub unread: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Addr {
    #[serde(default)]
    pub name: String,
    pub email: String,
}

impl Addr {
    pub fn new(name: &str, email: &str) -> Self {
        Addr { name: name.into(), email: email.into() }
    }
    pub fn display(&self) -> &str {
        if self.name.is_empty() { &self.email } else { &self.name }
    }
    pub fn full(&self) -> String {
        if self.name.is_empty() || self.name == self.email {
            self.email.clone()
        } else {
            format!("{} <{}>", self.name, self.email)
        }
    }
}

/// What is known about a message from its headers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Envelope {
    pub message_id: String,
    pub in_reply_to: String,
    pub references: Vec<String>,
    pub subject: String,
    pub from: Addr,
    pub reply_to: Vec<Addr>,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub bcc: Vec<Addr>,
    pub date: i64,
    pub has_attachments: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

/// A message as found on the server.
#[derive(Debug, Clone, Default)]
pub struct Incoming {
    pub uid: u32,
    pub flags: Flags,
    pub size: i64,
    pub envelope: Envelope,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageMeta {
    pub id: i64,
    pub account_id: i64,
    pub folder_id: i64,
    pub thread_id: i64,
    pub message_id: String,
    pub in_reply_to: String,
    #[serde(skip)]
    pub references: Vec<String>,
    pub subject: String,
    pub from: Addr,
    pub reply_to: Vec<Addr>,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub bcc: Vec<Addr>,
    pub date: i64,
    pub size: i64,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
    pub has_attachments: bool,
    pub has_body: bool,
    pub preview: String,
    #[serde(skip)]
    pub srv_folder_id: Option<i64>,
    #[serde(skip)]
    pub uid: Option<u32>,
}

/// Which messages a list shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct View {
    /// One mailbox.
    pub folder: Option<i64>,
    /// The mailboxes with this role in every account.
    pub role: Option<Role>,
    /// Flagged messages everywhere.
    pub flagged: bool,
    /// Search text. Combined with the scope above, or everywhere if there is none.
    pub query: String,
    pub only_unread: bool,
    pub only_flagged: bool,
    pub only_attachments: bool,
    /// Group by conversation.
    pub threaded: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// Thread id in conversation view, message id otherwise.
    pub key: i64,
    /// Every message this row stands for in the current view, newest first.
    pub ids: Vec<i64>,
    pub folder_id: i64,
    pub account_id: i64,
    pub senders: String,
    pub subject: String,
    pub preview: String,
    pub date: i64,
    pub unread: bool,
    pub flagged: bool,
    pub answered: bool,
    pub has_attachments: bool,
    /// Messages in the whole conversation.
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Page {
    pub total: i64,
    pub unread: i64,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Flag {
    Seen,
    Flagged,
    Answered,
}

impl Flag {
    pub fn imap(self) -> &'static str {
        match self {
            Flag::Seen => "\\Seen",
            Flag::Flagged => "\\Flagged",
            Flag::Answered => "\\Answered",
        }
    }
    pub(crate) fn column(self) -> &'static str {
        match self {
            Flag::Seen => "seen",
            Flag::Flagged => "flagged",
            Flag::Answered => "answered",
        }
    }
}

/// A change waiting to be made on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OpKind {
    Flag { flag: Flag, value: bool },
    Move { dest: i64 },
    Delete,
    /// Upload a message that exists only locally.
    Append { folder: i64 },
}

#[derive(Debug, Clone)]
pub struct Op {
    pub id: i64,
    pub account_id: i64,
    pub msg_id: i64,
    pub kind: OpKind,
    pub attempts: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutboxState {
    Queued,
    Sending,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxItem {
    pub id: i64,
    pub account_id: i64,
    pub state: OutboxState,
    pub subject: String,
    pub recipients: Vec<String>,
    pub send_at: i64,
    pub attempts: i64,
    pub error: String,
    pub draft: crate::compose::Draft,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// Position of the part in the parsed message.
    pub index: u32,
    pub name: String,
    pub mime: String,
    pub size: usize,
}
