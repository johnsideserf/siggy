<p align="center">
  <img src="https://raw.githubusercontent.com/johnsideserf/siggy/master/siggy-banner.png" alt="siggy" width="600">
</p>

<p align="center">
  <a href="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml"><img src="https://github.com/johnsideserf/siggy/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/johnsideserf/siggy/releases/latest"><img src="https://img.shields.io/github/v/release/johnsideserf/siggy" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/johnsideserf/siggy" alt="License: AGPL-3.0"></a>
  <a href="https://crates.io/crates/siggy"><img src="https://img.shields.io/crates/v/siggy" alt="crates.io"></a>
  <a href="https://johnsideserf.github.io/siggy/"><img src="https://img.shields.io/badge/docs-siggy-blue" alt="Docs"></a>
  <a href="https://ko-fi.com/johnsideserf"><img src="https://img.shields.io/badge/Ko--fi-Support%20siggy-ff5e5b?logo=ko-fi&logoColor=white" alt="Ko-fi"></a>
  <a href="https://x.com/siggyapp"><img src="https://img.shields.io/badge/follow-@siggyapp-000000?logo=x&logoColor=white" alt="Follow @siggyapp"></a>
</p>

<p align="center">
  <b>English</b>
  &nbsp;|&nbsp;
  <a href="translations/README.id.md">Bahasa Indonesia</a>
  &nbsp;|&nbsp;
  <a href="translations/README.cs.md">Čeština</a>
  &nbsp;|&nbsp;
  <a href="translations/README.da.md">Dansk</a>
  &nbsp;|&nbsp;
  <a href="translations/README.de.md">Deutsch</a>
  &nbsp;|&nbsp;
  <a href="translations/README.es.md">Español</a>
  &nbsp;|&nbsp;
  <a href="translations/README.fr.md">Français</a>
  &nbsp;|&nbsp;
  <a href="translations/README.it.md">Italiano</a>
  &nbsp;|&nbsp;
  <a href="translations/README.nl.md">Nederlands</a>
  &nbsp;|&nbsp;
  <a href="translations/README.pl.md">Polski</a>
  &nbsp;|&nbsp;
  <a href="translations/README.pt-BR.md">Português</a>
  &nbsp;|&nbsp;
  <a href="translations/README.fi.md">Suomi</a>
  &nbsp;|&nbsp;
  <a href="translations/README.sv.md">Svenska</a>
  &nbsp;|&nbsp;
  <a href="translations/README.vi.md">Tiếng Việt</a>
  &nbsp;|&nbsp;
  <a href="translations/README.tr.md">Türkçe</a>
  &nbsp;|&nbsp;
  <a href="translations/README.ru.md">Русский</a>
  &nbsp;|&nbsp;
  <a href="translations/README.uk.md">Українська</a>
  &nbsp;|&nbsp;
  <a href="translations/README.ar.md">العربية</a>
  &nbsp;|&nbsp;
  <a href="translations/README.fa.md">فارسی</a>
  &nbsp;|&nbsp;
  <a href="translations/README.hi.md">हिन्दी</a>
  &nbsp;|&nbsp;
  <a href="translations/README.ja.md">日本語</a>
  &nbsp;|&nbsp;
  <a href="translations/README.ko.md">한국어</a>
  &nbsp;|&nbsp;
  <a href="translations/README.zh-CN.md">简体中文</a>
  &nbsp;|&nbsp;
  <a href="translations/README.zh-TW.md">繁體中文</a>
  &nbsp;|&nbsp;
  <a href="TRANSLATING.md">Contribute a translation</a>
</p>

A terminal-based Signal messenger client with an IRC aesthetic. Wraps [signal-cli](https://github.com/AsamK/signal-cli) via JSON-RPC for the messaging backend.

![siggy screenshot](https://raw.githubusercontent.com/johnsideserf/siggy/master/screenshot.png)

## Install

### Homebrew (macOS)

```sh
brew tap johnsideserf/siggy
brew install siggy
```

### Pre-built binaries

Download the latest release for your platform from [Releases](https://github.com/johnsideserf/siggy/releases).

**Linux / macOS** (one-liner):

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

**Windows** (PowerShell):

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Both scripts download the latest release binary and check for signal-cli.

### From crates.io

Requires Rust 1.90+.

```sh
cargo install siggy
```

### Build from source

Or clone and build locally:

```sh
git clone https://github.com/johnsideserf/siggy.git
cd siggy
cargo build --release
# Binary is at target/release/siggy
```

## Prerequisites

- [signal-cli](https://github.com/AsamK/signal-cli) installed and accessible on PATH (or configured via `signal_cli_path`)
- A Signal account linked as a secondary device (the setup wizard handles this)

## Usage

```sh
siggy                        # Launch (uses config file)
siggy -a +15551234567        # Specify account
siggy -c /path/to/config.toml  # Custom config path
siggy --setup                # Re-run first-time setup wizard
siggy --demo                 # Launch with dummy data (no signal-cli needed)
siggy --incognito            # No local message storage (in-memory only)
```

On first launch, the setup wizard guides you through locating signal-cli, entering your phone number, and linking your device via QR code.

## Configuration

Config is loaded from:
- **Linux/macOS:** `~/.config/siggy/config.toml`
- **Windows:** `%APPDATA%\siggy\config.toml`

```toml
account = "+15551234567"
signal_cli_path = "signal-cli"
download_dir = "/home/user/signal-downloads"
notify_direct = true
notify_group = true
desktop_notifications = false
inline_images = true
mouse_enabled = true
send_read_receipts = true
theme = "Omarchy"
```

All fields are optional. `signal_cli_path` defaults to `"signal-cli"` (found via PATH), and `download_dir` defaults to `~/signal-downloads/`. On Windows, use the full path to `signal-cli.bat` if it isn't in your PATH.

### Inline images inside tmux

Outside tmux, siggy auto-detects Kitty / iTerm2 / WezTerm / Ghostty and renders attachments as native pixel images. Inside tmux, two things have to be set up because tmux hides the outer terminal from siggy:

1. Tell tmux to forward unknown escape sequences. Requires tmux 3.3+:

   ```
   set -g allow-passthrough on
   ```

   Older tmux uses `set -g allow-passthrough all`.

2. Tell siggy which protocol the outer terminal speaks (auto-detection sees only tmux):

   ```sh
   SIGGY_IMAGE_PROTOCOL=kitty siggy        # or iterm2 / sixel / halfblock
   ```

If `SIGGY_IMAGE_PROTOCOL` is unset, the existing auto-detection runs (correct outside tmux, falls back to halfblock inside it). Sixel passes through tmux 3.4+ natively and does not need the env var.

For larger Sixel previews, keep `image_mode = "native"` and raise the terminal-cell
limits in `config.toml`:

```toml
image_max_width = 80
image_max_height = 45
sixel_max_colors = 256
sixel_diffusion = 0.875
```

## Theming

Open the theme picker with `/theme` (alias `/t`) or from `/settings` > Theme.
Drop a custom `*.toml` theme file into your themes directory
(`~/.config/siggy/themes/` on Linux/macOS, `%APPDATA%\siggy\themes\` on
Windows) and it appears in the picker; see
[`themes/custom-theme-template.toml`](themes/custom-theme-template.toml) for a
fully-commented starting point.

### Omarchy

On [Omarchy](https://omarchy.org), siggy follows your desktop theme out of the
box -- a fresh install picks up whatever theme you are running, and switching
themes with `omarchy theme set` retints siggy within about 10 seconds without
a restart. Pick any other theme from `/theme` to pin it instead.

This is why a fresh `config.toml` carries `theme = "Omarchy"`: it does not
name a fixed color scheme, it means "follow the desktop theme." On a machine
without Omarchy installed, the same setting just falls back to siggy's
built-in Default theme, so the value is harmless (if not very interesting)
there too.

For instant retinting rather than within-10-seconds, optionally install the
theme-set hook:

```sh
printf '#!/bin/bash\npkill -USR1 siggy\n' > ~/.config/omarchy/hooks/theme-set.d/siggy
chmod +x ~/.config/omarchy/hooks/theme-set.d/siggy
```

This is entirely optional -- siggy never writes into `~/.config/omarchy/`
itself, and the 10-second background poll keeps things in sync without it.

Theme authors can override siggy's derived colors by shipping a `siggy.toml`
(in siggy's own theme format) alongside `colors.toml` in the theme directory.

## Features

- **Messaging** -- Send and receive 1:1 and group messages
- **Attachments** -- Image previews rendered inline as halfblock art; non-image attachments shown as `[attachment: filename]`
- **Clickable links** -- Web links and attachment names are OSC 8 hyperlinks (clickable in terminals like Windows Terminal, iTerm2, etc.)
- **Typing indicators** -- Shows who is typing with contact name resolution
- **Message sync** -- Messages sent from your phone appear in the TUI
- **Persistence** -- SQLite message storage with WAL mode; conversations and read markers survive restarts
- **Unread tracking** -- Unread counts in sidebar with "new messages" separator in chat
- **Notifications** -- Terminal bell on new messages (configurable per direct/group, per-chat mute) and OS-level desktop notifications
- **Contact resolution** -- Names from your Signal address book; groups auto-populated on startup
- **Message reactions** -- React with `r` in Normal mode; emoji picker with badge display (`👍 2 ❤️ 1`)
- **Reply / quote** -- Press `q` on a focused message to reply with quoted context
- **Edit messages** -- Press `e` to edit your own sent messages
- **Delete messages** -- Press `dd` to delete locally or remotely (for your own messages)
- **Delete conversations** -- Use `/delete` to remove the current conversation locally (declines pending message requests)
- **Message search** -- `/search <query>` with `n`/`N` to jump between results
- **@mentions** -- Type `@` in group chats to mention members with autocomplete
- **Message selection** -- Focused message highlight when scrolling; `j`/`k` to move between messages
- **Read receipts** -- Status symbols on outgoing messages (Sending → Sent → Delivered → Read → Viewed)
- **Disappearing messages** -- Honors Signal's disappearing message timers; set per-conversation with `/disappearing`
- **Group management** -- Create groups, add/remove members, rename, leave via `/group`
- **Message requests** -- Accept or delete messages from unknown senders
- **Block / unblock** -- Block contacts or groups with `/block` and `/unblock`
- **Mouse support** -- Click sidebar conversations, scroll messages, click to position cursor
- **Color themes** -- Selectable themes via `/theme` or `/settings`
- **Setup wizard** -- First-run onboarding with QR code device linking
- **Vim keybindings** -- Modal editing (Normal/Insert) with full cursor movement
- **Command autocomplete** -- Tab-completion popup for slash commands
- **Settings overlay** -- Toggle notifications, sidebar, inline images from within the app
- **Responsive layout** -- Resizable sidebar that auto-hides on narrow terminals (<60 columns)
- **Incognito mode** -- `--incognito` uses in-memory storage; nothing persists after exit
- **Demo mode** -- Try the UI without signal-cli (`--demo`)
- **Update check** -- `/update` or `u` in `/about` shows whether a newer release exists and the upgrade command. One request to GitHub when you press it, nothing else. Install detection is local only

## Commands

| Command | Alias | Description |
|---|---|---|
| `/join <name>` | `/j` | Switch to a conversation by contact name, number, or group |
| `/part` | `/p` | Leave current conversation |
| `/delete` | | Delete current conversation (declines pending message requests) |
| `/attach` | `/a` | Open file browser to attach a file |
| `/search <query>` | `/s` | Search messages in current (or all) conversations |
| `/sidebar` | `/sb` | Toggle sidebar visibility |
| `/bell [type]` | `/notify` | Toggle notifications (`direct`, `group`, or both) |
| `/mute [duration]` | | Mute/unmute current conversation (e.g. `1h`, `8h`, `1d`, `1w`) |
| `/block` | | Block current contact or group |
| `/unblock` | | Unblock current contact or group |
| `/disappearing <dur>` | `/dm` | Set disappearing message timer (`off`, `30s`, `5m`, `1h`, `1d`, `1w`) |
| `/group` | `/g` | Open group management menu |
| `/theme` | `/t` | Open theme picker |
| `/contacts` | `/c` | Browse synced contacts |
| `/settings` | | Open settings overlay |
| `/lock` | | Lock the session |
| `/lock-reset` | | Change the lock passphrase (needs current passphrase) |
| `/help` | `/h` | Show help overlay |
| `/quit` | `/q`, `/exit` | Exit siggy |

Type `/` to open the autocomplete popup. Use `Tab` to complete, arrow keys to navigate.

To message a new contact: `/join +15551234567` (E.164 format).

**Forgot your lock passphrase?** Quit siggy (or kill the process) and run `siggy --reset-lock`. It deletes the stored passphrase hash and prints the path it removed. The next `/lock` will set a fresh passphrase.

## Keyboard Shortcuts

The app uses vim-style modal editing with two modes: **Insert** (default) and **Normal**.

### Global (both modes)

| Key | Action |
|---|---|
| `Ctrl+C` | With a draft: warn, then clear, then quit. Empty composer quits |
| `Tab` / `Shift+Tab` | Next / previous conversation |
| `PgUp` / `PgDn` | Scroll messages (5 lines) |
| `Ctrl+Left` / `Ctrl+Right` | Resize sidebar |

### Normal mode

Press `Esc` to enter Normal mode.

| Key | Action |
|---|---|
| `j` / `k` | Focus next / previous message |
| `Ctrl+E` / `Ctrl+Y` | Scroll down / up 1 line |
| `Ctrl+D` / `Ctrl+U` | Scroll down / up half page |
| `g` / `G` | Scroll to top / bottom |
| `h` / `l` | Move cursor left / right |
| `w` / `b` | Word forward / back |
| `0` / `$` | Start / end of line |
| `x` | Delete character at cursor |
| `D` | Delete from cursor to end |
| `y` / `Y` | Copy message body / full line |
| `r` | React to focused message |
| `q` | Reply / quote focused message |
| `e` | Edit own sent message |
| `dd` | Delete message (local or remote) |
| `n` / `N` | Jump to next / previous search match |
| `i` | Enter Insert mode |
| `a` | Enter Insert mode (cursor right 1) |
| `I` / `A` | Enter Insert mode at start / end of line |
| `o` | Enter Insert mode (clear buffer) |
| `/` | Enter Insert mode with `/` pre-typed |

### Insert mode (default)

| Key | Action |
|---|---|
| `Esc` | Switch to Normal mode |
| `Enter` | Send message / execute command |
| `Shift+Enter` / `Alt+Enter` | Insert newline (for multi-line messages) |
| `Backspace` / `Delete` | Delete characters |
| `Up` / `Down` | Recall input history |
| `Left` / `Right` | Move cursor |
| `Home` / `End` | Jump to start / end of line |

## Architecture

```
Keyboard --> InputAction --> App state --> SignalClient (mpsc) --> signal-cli (JSON-RPC stdin/stdout)
signal-cli --> JsonRpcResponse --> SignalEvent (mpsc) --> App state --> SQLite + Ratatui render
```

```
+------------+   mpsc channels   +----------------+
|  TUI       | <---------------> |  Signal        |
|  (main     |   SignalEvent     |  Backend       |
|  thread)   |   UserCommand     |  (tokio task)  |
+------------+                   +--------+-------+
                                          |
                                   stdin/stdout
                                          |
                                 +--------v-------+
                                 |  signal-cli    |
                                 |  (child proc)  |
                                 +----------------+
```

Built with [Ratatui](https://ratatui.rs/) + [Crossterm](https://github.com/crossterm-rs/crossterm) on a [Tokio](https://tokio.rs/) async runtime.

## License

[AGPL-3.0](LICENSE)

siggy relicensed from GPL-3.0 to AGPL-3.0 in preparation for the native
Signal engine ([#635](https://github.com/johnsideserf/siggy/issues/635)),
which builds on [presage](https://github.com/whisperfish/presage) by the
Whisperfish project and Signal's official
[libsignal](https://github.com/signalapp/libsignal), both AGPL-3.0.

siggy is an independent project and is not affiliated with or endorsed by
Signal Messenger LLC or the Signal Foundation.
