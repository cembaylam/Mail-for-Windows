//! Everything the mail client does, without any user interface.
//!
//! The design is local-first: the UI only ever reads from [`store::Store`] and every change is
//! applied there first, together with a durable entry in an operation queue. [`engine::Engine`]
//! replays that queue against the server and keeps the store in step with it.

pub mod autoconfig;
pub mod compose;
pub mod engine;
pub mod error;
pub mod html;
pub mod imap;
pub mod mime;
pub mod model;
pub mod search;
pub mod secrets;
pub mod settings;
pub mod smtp;
pub mod store;
pub mod sync;
pub mod text;

pub use error::{MailError, Result};
