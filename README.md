# Mail for Windows

A fast IMAP mail client for Windows 11 in Rust, with the look of Mail on macOS inside a real Windows window.

| | |
|---|---|
| Run it | `cargo build --release -p mail-app`, then `target\x86_64-pc-windows-msvc\release\Mail.exe` |
| Build the installer | `tools\package.ps1` makes `target\Mail-<version>-x64.msi`; add `-Install` to install it too (current user, no administrator rights) |
| Try it with made-up mail | `cargo build -p mail-app -p mail-testserver`, then `tools\demo.ps1` |

## Where things are

| | |
|---|---|
| Settings | `%APPDATA%\Mail for Windows\settings.toml` – plain text with comments; changes apply while the app runs |
| Mail, log | `%LOCALAPPDATA%\Mail for Windows\` |
| Passwords | Windows Credential Manager, never in a file |

Gmail, iCloud and Yahoo need an *app password* (Google: <https://myaccount.google.com/apppasswords>).
Outlook.com and Microsoft 365 are not supported yet; they only accept a browser sign-in.

## Keys

`Ctrl+N` new · `Ctrl+R` reply · `Ctrl+Shift+R` reply all · `Ctrl+Shift+F` forward · `Ctrl+Enter` send · `E` archive · `Del` trash ·
`U` read/unread · `L` flag · `Ctrl+Z` undo · `Space` scroll, then next · `Ctrl+F` search · `Ctrl+K` commands and mailboxes · `Ctrl+1…4` favourites · `F5` get mail

Search understands `from:` `to:` `subject:` `is:unread` `is:flagged` `has:attachment`.

## Code

- `crates/mail-core` – everything except the window: storage (SQLite), IMAP, SMTP, MIME, HTML cleaning, drafts, settings, sync
- `app` – the Windows shell (Tauri): windows, commands, notifications
- `ui` – HTML, CSS and JavaScript, no build step; logic without a page is in `ui/js/lib`
- `crates/mail-testserver` – IMAP and SMTP servers in memory, for tests and the demo; not part of the app

The window only ever reads the local database. Every action changes the database at once and is queued there; the queue is
carried out on the server in the background and survives crashes and time offline.

## Tests

```
cargo test --workspace                                   # units, storage, and sync against a misbehaving server
npm test                                                 # UI logic
tools\demo.ps1 -Fresh -DebugPort 9333                    # then, in a second terminal:
python ui-tests\window_test.py                           # drives the real window
```
