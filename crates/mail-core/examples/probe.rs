//! Finds the servers for an address and tries to sign in: `probe <email> [password]`.
use mail_core::{autoconfig::discover, engine::check_account, model::Account};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let email = args.next().expect("usage: probe <email> [password]");
    let d = match discover(&email).await {
        Ok(d) => d,
        Err(e) => return println!("discovery: {e}"),
    };
    println!("{} | {:?} | {:?} {}", d.provider, d.imap, d.smtp, d.unsupported);
    if let Some(pw) = args.next() {
        let a = Account { id: 0, label: String::new(), full_name: String::new(), username: d.username, email, imap: d.imap, smtp: d.smtp, signature: String::new() };
        println!("sign in: {:?}", check_account(&a, &pw).await);
    }
}
