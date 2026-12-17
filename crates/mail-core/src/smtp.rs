//! Sending. One connection per message: simple, and nothing can go stale.

use crate::model::{Account, Security};
use crate::{MailError, Result};
use lettre::address::Envelope;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(60);

fn transport(a: &Account, password: &str) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let s = &a.smtp;
    let tls = match s.security {
        Security::None => Tls::None,
        sec => {
            let p = TlsParameters::new(s.host.clone()).map_err(|e| MailError::Network(e.to_string()))?;
            if sec == Security::Tls { Tls::Wrapper(p) } else { Tls::Required(p) }
        }
    };
    let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&s.host).port(s.port).tls(tls).timeout(Some(TIMEOUT));
    if !password.is_empty() {
        b = b.credentials(Credentials::new(a.username.clone(), password.into()));
    }
    Ok(b.build())
}

fn classify(e: lettre::transport::smtp::Error) -> MailError {
    use std::error::Error;
    let detail = match e.source() {
        Some(s) => format!("{e}: {s}"),
        None => e.to_string(),
    };
    let code = e.status().map(u16::from);
    match code {
        Some(530 | 534 | 535 | 538) => MailError::Auth(detail),
        _ if e.is_permanent() => MailError::Refused(detail),
        _ if e.is_client() => MailError::Refused(detail),
        _ => MailError::Network(detail),
    }
}

pub async fn send(a: &Account, password: &str, recipients: &[String], raw: &[u8]) -> Result<()> {
    let parse = |s: &str| s.parse::<Address>().map_err(|e| MailError::Refused(format!("{s}: {e}")));
    let to = recipients.iter().map(|r| parse(r)).collect::<Result<Vec<_>>>()?;
    let envelope = Envelope::new(Some(parse(&a.email)?), to).map_err(|e| MailError::Refused(e.to_string()))?;
    transport(a, password)?.send_raw(&envelope, raw).await.map_err(classify)?;
    Ok(())
}

/// Connects and signs in without sending anything.
pub async fn check(a: &Account, password: &str) -> Result<()> {
    match transport(a, password)?.test_connection().await {
        Ok(true) => Ok(()),
        Ok(false) => Err(MailError::Network("The outgoing mail server did not respond as expected.".into())),
        Err(e) => Err(classify(e)),
    }
}
