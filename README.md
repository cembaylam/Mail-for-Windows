<p align="center"><img src="app/icons/128x128@2x.png" width="112" alt=""></p>
<h1 align="center">Mail for Windows</h1>
<p align="center">A fast, calm mail client for Windows 11, written in Rust.<br>The look of Mail on macOS inside a real Windows window.</p>

![A conversation in Mail](docs/conversation.png)

<p align="center"><sub>All mail in these pictures is made up. It comes from the <a href="#try-it-without-an-account">demo</a>.</sub></p>

## Why

Most mail apps on Windows are either a web page in a frame or a large office suite. This one does a single thing: it shows your mail at once, lets you deal with it at once, and stays out of the way.

- **It never makes you wait.** The window only reads a database on your PC. Opening, searching, archiving and deleting do not wait for the server.
- **It does not lose your work.** Every action is stored before it is sent to the server, so it survives a crash, a power cut or a day offline.
- **It respects your privacy.** Remote pictures, which tell senders when and where you read, stay off until you ask for them. Scripts in messages never run.

## A tour

### Conversations

Messages that belong together are shown together, newest first, including your own answers. Quoted text is folded away behind `•••`, because it is already on the screen.

### Newsletters as they were designed

Coloured messages keep their own look, even in dark mode. Wide ones shrink to fit.

![A newsletter with remote pictures hidden](docs/newsletter.png)

### Dark mode

Follows Windows, or stays light or dark if you prefer. The sidebar is Mica, the Windows 11 material that takes on the colours of your wallpaper.

![A message with attachments in dark mode](docs/dark.png)

### Writing

<img src="docs/compose.png" width="560" align="right" alt="The window for writing a message">

Addresses complete themselves from people you have written to or heard from. Pasted text keeps its structure but loses the fonts and colours of where it came from.

Drafts save themselves while you type. If you mention an attachment and forget to attach it, Mail asks before sending.

After **Send** you have ten seconds to change your mind.

<br clear="all">

### Everything from the keyboard

`Ctrl+K` finds any command or mailbox from a few letters, or searches all your mail.

![The command palette](docs/palette.png)

| Key | | Key | |
|---|---|---|---|
| `Ctrl+N` | New message | `E` | Archive |
| `Ctrl+R` | Reply | `Del` | Move to Trash |
| `Ctrl+Shift+R` | Reply all | `U` | Read / unread |
| `Ctrl+Shift+F` | Forward | `L` | Flag |
| `Ctrl+Enter` | Send | `Ctrl+Z` | Undo |
| `Ctrl+F` | Search | `Space` | Scroll, then next message |
| `Ctrl+K` | Commands and mailboxes | `Ctrl+1` … `4` | Inbox, Flagged, Drafts, Sent |
| `F5` | Get mail | `Ctrl+,` | Settings |

Search understands `from:anna`, `to:`, `subject:"big plan"`, `is:unread`, `is:flagged` and `has:attachment`.

### Settings in one text file

Use the window, or edit the file. It is commented, and changes apply while Mail is running. If you make a mistake, Mail tells you where and keeps the last good settings.

![Settings](docs/settings.png)

```toml
[general]
theme = "system"
conversations = true
undo_send_seconds = 10

[[account]]
email = "me@example.com"
name = "My Name"
label = "Personal"
imap = "imap.example.com:993 tls"
smtp = "smtp.example.com:465 tls"
```

## How fast

Measured with 20,000 messages on a Ryzen 9 5950X:

| | |
|---|---|
| Start, until the window is filled | 0.4 s |
| Open a message | 23 ms |
| Open the window for a new message | 0.12 s |
| Search everything | 21 ms |
| Scroll | 60 frames per second |

## Install

There is no download yet, so you build it yourself. You need [Rust](https://rustup.rs) with the Visual Studio C++ build tools, and for the installer [.NET](https://dotnet.microsoft.com) and WiX:

```powershell
dotnet tool install -g wix --version 5.0.2
tools\package.ps1 -Install
```

This makes `target\Mail-<version>-x64.msi` and installs it for the current user, without administrator rights. To run Mail without installing it, use `cargo build --release -p mail-app` and start `target\x86_64-pc-windows-msvc\release\Mail.exe`.

> [!NOTE]
> The build is tuned for the processor of the PC it is made on and may not run on another one. To change that, remove `target-cpu=native` and the `/arch:AVX2` flag in `.cargo/config.toml`.

### Accounts

Any IMAP account works. Servers are found automatically for most addresses.

| Provider | |
|---|---|
| Gmail | Needs an [app password](https://myaccount.google.com/apppasswords) |
| iCloud, Yahoo | Need an app password from your account page |
| Outlook.com, Microsoft 365 | Not supported yet; they only accept a browser sign-in |

### Where your data is

| | |
|---|---|
| Settings | `%APPDATA%\Mail for Windows\settings.toml` |
| Mail and log | `%LOCALAPPDATA%\Mail for Windows\` |
| Passwords | Windows Credential Manager, never in a file |

## Try it without an account

```powershell
cargo build -p mail-app -p mail-testserver
tools\demo.ps1
```

This starts two small mail servers on your PC with made-up mail, and Mail connected to them. You can write, send and delete as you like. Your real settings and mail are not touched.

## How it works

```mermaid
flowchart LR
    UI[Window] -- reads --> DB[(Database on this PC)]
    UI -- actions --> DB
    DB -- queued actions --> Engine[Background engine]
    Engine -- new mail --> DB
    Engine <-- IMAP / SMTP --> Server[Mail server]
```

An action such as archiving changes the database at once and leaves an entry in a queue. The engine carries out the queue on the server in the background. Undo, offline work and recovery after a crash all follow from this one idea.

| Folder | |
|---|---|
| `crates/mail-core` | Everything except the window: storage (SQLite), IMAP, SMTP, message parsing, HTML cleaning, drafts, settings, sync |
| `app` | The Windows side, built on [Tauri](https://tauri.app): windows, commands, notifications |
| `ui` | HTML, CSS and JavaScript without a build step |
| `crates/mail-testserver` | Mail servers in memory for tests and the demo; not part of the app |
| `installer` | The MSI package |

### Tests

```powershell
cargo test --workspace      # logic, storage, and sync against a server that misbehaves on purpose
npm test                    # logic of the user interface
```

A third set drives the real window. It needs Python with `playwright`:

```powershell
tools\demo.ps1 -Fresh -DebugPort 9333      # in one terminal
python ui-tests\window_test.py             # in another
```

## Not there yet

Sign-in through the browser (needed for Microsoft accounts), printing, rules, and calendar invitations.

## Credits

The typeface is [Inter](https://rsms.me/inter/) and the icons are from [Lucide](https://lucide.dev); see [their licences](ui/fonts/LICENSES.md). This project is not connected to Apple or Microsoft.
