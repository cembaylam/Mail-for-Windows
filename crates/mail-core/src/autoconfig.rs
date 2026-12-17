//! Finds server settings from nothing but an email address.

use crate::model::{Security, Server};
use crate::{MailError, Result};
use serde::Serialize;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    /// "google", "icloud", … or "other".
    pub provider: String,
    pub imap: Server,
    pub smtp: Server,
    pub username: String,
    /// Where to get an app password, for providers that demand one.
    pub app_password_url: String,
    /// Set when this provider cannot work with a password at all.
    pub unsupported: String,
}

struct Provider {
    id: &'static str,
    domains: &'static [&'static str],
    /// Mail exchangers that give the provider away for custom domains.
    mx: &'static [&'static str],
    imap: (&'static str, u16, Security),
    smtp: (&'static str, u16, Security),
    app_password_url: &'static str,
}

use Security::{StartTls, Tls};

const MICROSOFT_NOTE: &str =
    "Microsoft no longer accepts passwords from mail apps; it requires its own browser sign-in, which this version does not have yet.";

const PROVIDERS: &[Provider] = &[
    Provider { id: "google", domains: &["gmail.com", "googlemail.com"], mx: &["google.com", "googlemail.com"], imap: ("imap.gmail.com", 993, Tls), smtp: ("smtp.gmail.com", 465, Tls), app_password_url: "https://myaccount.google.com/apppasswords" },
    Provider { id: "icloud", domains: &["icloud.com", "me.com", "mac.com"], mx: &["icloud.com"], imap: ("imap.mail.me.com", 993, Tls), smtp: ("smtp.mail.me.com", 587, StartTls), app_password_url: "https://account.apple.com/account/manage" },
    Provider { id: "microsoft", domains: &["outlook.com", "hotmail.com", "live.com", "msn.com", "outlook.com.tr", "hotmail.com.tr", "hotmail.co.uk", "windowslive.com"], mx: &["outlook.com"], imap: ("outlook.office365.com", 993, Tls), smtp: ("smtp.office365.com", 587, StartTls), app_password_url: "" },
    Provider { id: "yahoo", domains: &["yahoo.com", "yahoo.com.tr", "yahoo.co.uk", "ymail.com", "rocketmail.com"], mx: &["yahoodns.net"], imap: ("imap.mail.yahoo.com", 993, Tls), smtp: ("smtp.mail.yahoo.com", 465, Tls), app_password_url: "https://login.yahoo.com/account/security" },
    Provider { id: "aol", domains: &["aol.com"], mx: &[], imap: ("imap.aol.com", 993, Tls), smtp: ("smtp.aol.com", 465, Tls), app_password_url: "https://login.aol.com/account/security" },
    Provider { id: "fastmail", domains: &["fastmail.com", "fastmail.fm"], mx: &["messagingengine.com"], imap: ("imap.fastmail.com", 993, Tls), smtp: ("smtp.fastmail.com", 465, Tls), app_password_url: "https://app.fastmail.com/settings/security/tokens" },
    Provider { id: "yandex", domains: &["yandex.com", "yandex.ru", "yandex.com.tr", "ya.ru"], mx: &["yandex.net", "yandex.ru"], imap: ("imap.yandex.com", 993, Tls), smtp: ("smtp.yandex.com", 465, Tls), app_password_url: "https://id.yandex.com/security/app-passwords" },
    Provider { id: "zoho", domains: &["zoho.com", "zohomail.com"], mx: &["zoho.com"], imap: ("imap.zoho.com", 993, Tls), smtp: ("smtp.zoho.com", 465, Tls), app_password_url: "https://accounts.zoho.com/home#security/app_password" },
    Provider { id: "gmx", domains: &["gmx.com", "gmx.net", "gmx.de"], mx: &["gmx.net"], imap: ("imap.gmx.com", 993, Tls), smtp: ("mail.gmx.com", 465, Tls), app_password_url: "" },
];

fn from_provider(p: &Provider, email: &str) -> Discovery {
    Discovery {
        provider: p.id.into(),
        imap: Server::new(p.imap.0, p.imap.1, p.imap.2),
        smtp: Server::new(p.smtp.0, p.smtp.1, p.smtp.2),
        username: email.into(),
        app_password_url: p.app_password_url.into(),
        unsupported: if p.id == "microsoft" { MICROSOFT_NOTE.into() } else { String::new() },
    }
}

pub fn by_domain(email: &str) -> Option<Discovery> {
    let domain = email.rsplit('@').next()?.to_lowercase();
    PROVIDERS.iter().find(|p| p.domains.contains(&domain.as_str())).map(|p| from_provider(p, email))
}

fn by_mx(email: &str, hosts: &[String]) -> Option<Discovery> {
    hosts.iter().find_map(|h| {
        let h = h.trim_end_matches('.').to_lowercase();
        PROVIDERS
            .iter()
            .find(|p| p.mx.iter().any(|m| h == *m || h.ends_with(&format!(".{m}"))))
            .map(|p| from_provider(p, email))
    })
}

/// Known providers first, then the domain's own configuration, its mail exchanger, Mozilla's
/// public database (which is told the domain, never the address) and finally a guess.
pub async fn discover(email: &str) -> Result<Discovery> {
    let email = email.trim();
    if !crate::compose::is_valid_email(email) {
        return Err(MailError::invalid("This is not a valid email address."));
    }
    if let Some(d) = by_domain(email) {
        return Ok(d);
    }
    let domain = email.rsplit('@').next().unwrap_or_default().to_lowercase();
    let mx = {
        let d = domain.clone();
        tokio::time::timeout(Duration::from_secs(6), tokio::task::spawn_blocking(move || mx_hosts(&d)))
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default()
    };
    if let Some(d) = by_mx(email, &mx) {
        return Ok(d);
    }
    if let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(6)).https_only(true).build() {
        for url in [
            format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
            format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml"),
            format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
        ] {
            let Ok(r) = http.get(url).send().await else { continue };
            if !r.status().is_success() {
                continue;
            }
            if let Some(d) = r.text().await.ok().and_then(|t| parse_config(&t, email)) {
                return Ok(d);
            }
        }
    }
    Ok(Discovery {
        provider: "other".into(),
        imap: Server::new(&format!("imap.{domain}"), 993, Tls),
        smtp: Server::new(&format!("smtp.{domain}"), 465, Tls),
        username: email.into(),
        app_password_url: String::new(),
        unsupported: String::new(),
    })
}

/// Reads Mozilla's autoconfig format.
pub fn parse_config(xml: &str, email: &str) -> Option<Discovery> {
    use quick_xml::events::Event;
    let (local, domain) = email.rsplit_once('@')?;
    let fill = |s: &str| {
        s.replace("%EMAILADDRESS%", email).replace("%EMAILLOCALPART%", local).replace("%EMAILDOMAIN%", domain)
    };
    #[derive(Default)]
    struct Found {
        host: String,
        port: u16,
        sec: Option<Security>,
        user: String,
    }
    let mut r = quick_xml::Reader::from_str(xml);
    let (mut imap, mut smtp): (Option<Found>, Option<Found>) = (None, None);
    let mut cur: Option<(bool, Found)> = None;
    let mut field = String::new();
    loop {
        match r.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_string();
                let kind = e
                    .attributes()
                    .flatten()
                    .find(|a| a.key.as_ref() == "type")
                    .map(|a| a.value.to_lowercase())
                    .unwrap_or_default();
                match name.as_str() {
                    "incomingServer" if kind == "imap" => cur = Some((true, Found::default())),
                    "outgoingServer" if kind == "smtp" => cur = Some((false, Found::default())),
                    _ => {}
                }
                field = name;
            }
            Ok(Event::Text(t)) => {
                if let Some((_, f)) = &mut cur {
                    let v = t.trim().to_string();
                    match field.as_str() {
                        "hostname" => f.host = fill(&v),
                        "port" => f.port = v.parse().unwrap_or(0),
                        "username" => f.user = fill(&v),
                        "socketType" => {
                            f.sec = match v.to_uppercase().as_str() {
                                "SSL" => Some(Tls),
                                "STARTTLS" => Some(StartTls),
                                // Never set up an unencrypted account automatically.
                                _ => None,
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                field.clear();
                if matches!(e.name().as_ref(), "incomingServer" | "outgoingServer") {
                    if let Some((incoming, f)) = cur.take() {
                        if !f.host.is_empty() && f.port > 0 && f.sec.is_some() {
                            let slot = if incoming { &mut imap } else { &mut smtp };
                            slot.get_or_insert(f);
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let (i, s) = (imap?, smtp?);
    Some(Discovery {
        provider: "other".into(),
        username: if i.user.is_empty() { email.into() } else { i.user },
        imap: Server::new(&i.host, i.port, i.sec?),
        smtp: Server::new(&s.host, s.port, s.sec?),
        app_password_url: String::new(),
        unsupported: String::new(),
    })
}

/// Mail exchangers of a domain, through the Windows resolver.
#[cfg(windows)]
pub fn mx_hosts(domain: &str) -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::Dns::*;
    let name: Vec<u16> = domain.encode_utf16().chain(Some(0)).collect();
    let mut head: *mut DNS_RECORDA = std::ptr::null_mut();
    let mut out: Vec<(u16, String)> = Vec::new();
    // SAFETY: `name` is NUL terminated and outlives the call. On success Windows hands us a linked
    // list that stays valid until DnsFree; only MX records are read through the MX union member, and
    // the W function returns wide strings.
    unsafe {
        let status = DnsQuery_W(
            name.as_ptr(),
            DNS_TYPE_MX,
            DNS_QUERY_STANDARD,
            std::ptr::null_mut(),
            &mut head,
            std::ptr::null_mut(),
        );
        if status == 0 {
            let mut p = head;
            while !p.is_null() {
                let rec = &*(p as *const DNS_RECORDW);
                if rec.wType == DNS_TYPE_MX {
                    let mx = rec.Data.MX;
                    if !mx.pNameExchange.is_null() {
                        let mut len = 0;
                        while *mx.pNameExchange.add(len) != 0 {
                            len += 1;
                        }
                        let s = std::slice::from_raw_parts(mx.pNameExchange, len);
                        out.push((mx.wPreference, String::from_utf16_lossy(s)));
                    }
                }
                p = rec.pNext as *mut DNS_RECORDA;
            }
        }
        if !head.is_null() {
            DnsFree(head as *const _, DnsFreeRecordList);
        }
    }
    out.sort();
    out.into_iter().map(|x| x.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_big_providers() {
        let d = by_domain("Someone@GMail.com").unwrap();
        assert_eq!((d.provider.as_str(), d.imap.host.as_str()), ("google", "imap.gmail.com"));
        assert!(!d.app_password_url.is_empty());
        assert!(!by_domain("a@hotmail.com").unwrap().unsupported.is_empty());
        assert!(by_domain("a@example.org").is_none());
    }

    #[test]
    fn recognises_custom_domains_by_mx() {
        let d = by_mx("me@corp.example", &["ASPMX.L.GOOGLE.COM.".into()]).unwrap();
        assert_eq!((d.provider.as_str(), d.username.as_str()), ("google", "me@corp.example"));
        assert_eq!(by_mx("me@x.y", &["x-y.mail.protection.outlook.com".into()]).unwrap().provider, "microsoft");
        assert!(by_mx("me@x.y", &["mail.notgoogle.com".into()]).is_none());
    }

    const XML: &str = r#"<?xml version="1.0"?><clientConfig version="1.1"><emailProvider id="x">
      <incomingServer type="pop3"><hostname>pop.x.y</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
      <incomingServer type="imap"><hostname>plain.x.y</hostname><port>143</port><socketType>plain</socketType></incomingServer>
      <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port><socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
      <outgoingServer type="smtp"><hostname>smtp.x.y</hostname><port>587</port><socketType>STARTTLS</socketType><username>%EMAILADDRESS%</username></outgoingServer>
    </emailProvider></clientConfig>"#;

    #[test]
    fn reads_autoconfig_files() {
        let d = parse_config(XML, "jo@x.y").unwrap();
        assert_eq!(d.imap, Server::new("imap.x.y", 993, Tls));
        assert_eq!(d.smtp, Server::new("smtp.x.y", 587, StartTls));
        assert_eq!(d.username, "jo");
        assert!(parse_config("<html>404</html>", "jo@x.y").is_none());
        assert!(parse_config("", "jo@x.y").is_none());
    }

    #[tokio::test]
    async fn rejects_nonsense() {
        assert!(discover("nope").await.is_err());
    }
}
