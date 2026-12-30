# Security

## Trust model

siggy is a **thin TUI layer** over [signal-cli](https://github.com/AsamK/signal-cli).
It does not implement any cryptographic protocols, manage credentials, or contact
Signal servers directly. All security-critical operations are delegated to signal-cli,
which implements the full Signal Protocol.

This means siggy inherits signal-cli's security posture:

- **What signal-cli handles**: key generation, key exchange, message encryption/decryption,
  identity verification, contact and group management, attachment encryption, and all
  network communication with Signal servers.
- **What siggy handles**: rendering messages in a terminal, storing a local cache of
  conversations in SQLite, and forwarding user actions to signal-cli via JSON-RPC.

siggy never sees plaintext cryptographic keys or raw network traffic.

### Credential storage

Signal credentials (identity keys, session keys, pre-keys) are stored by signal-cli
in its own data directory (`~/.local/share/signal-cli/` on Linux). **siggy does not
read, write, or manage these files.** If credential storage security is a concern,
it should be addressed at the signal-cli level or via OS-level protections (encrypted
home directory, restrictive file permissions).

## Encryption

### In transit

All messages are end-to-end encrypted using the Signal Protocol, handled entirely
by signal-cli. siggy communicates with signal-cli over a local stdin/stdout pipe
using JSON-RPC -- no network sockets are involved.

### At rest

Messages are stored **unencrypted** in a local SQLite database (`siggy.db`). This is
the same approach used by Signal Desktop and most other messaging clients. The
rationale is that local storage protection is best handled at the OS level
(full-disk encryption, screen lock, file permissions) rather than by individual
applications.

The database uses `PRAGMA secure_delete = ON`, which zeroes out deleted content in
the database file rather than leaving it recoverable in free pages.

### Files on disk

| File | Contents | Location |
|------|----------|----------|
| `siggy.db` | Message history, contacts, groups | Platform data directory (`~/.local/share/siggy/` on Linux) |
| `siggy.db-wal` | Recent uncommitted writes | Same directory |
| `config.toml` | Settings (no phone number) | Platform config directory |
| `secrets.toml` | Phone number (`0600` on Unix) | Same directory as `config.toml` |
| `keybindings.toml` | Keybinding overrides (`<name>.keybindings.toml` for `-c <name>.toml`) | Same directory as `config.toml` |
| `debug.log` | Debug output (opt-in, PII redacted by default) | `~/.cache/siggy/` |
| Image cache | Downscaled PNG copies of images siggy has shown (received, sent and link-preview images), so they display fast after a restart. One directory per account, named by a hash of the database path, never the phone number. Files are `0600`, directories `0700` on Unix. Never written in incognito mode. Thumbnails are deleted together with their message when it expires, is deleted by its sender, or its conversation is deleted, and when the original file is gone (at the next start). `/clearcache` deletes all of the account's thumbnails; turning off **Image cache** in `/settings` stops new ones but keeps existing files | `~/.cache/siggy/thumbs/<hash>/` (platform cache directory) |
| Download directory | Received attachments (removed when the message expires or the sender deletes it, see below) | `~/signal-downloads/` or configured path |

Platform config directories:
- **Linux / macOS**: `~/.config/siggy/`
- **Windows**: `%APPDATA%\siggy\`

### Disappearing and deleted messages

When a disappearing message expires, or its sender deletes it for everyone,
siggy removes the message from its database and deletes the copy of each
attachment it saved in the download directory for that message (images,
files, voice notes, link-preview images). This applies to attachments
received from v1.17.0 on. A message that expired while siggy was closed
is cleaned up the next time siggy starts. If you go back to an older
version for a while, attachments received in that time aren't tracked, so
they stay when their message expires.

siggy only deletes a file it created itself for that message. It does
**not** delete:

- attachments downloaded by an earlier siggy version;
- a file that was already in the download directory. A received attachment
  with the same name never overwrites it: unless the contents are identical,
  it is saved under a suffixed name such as `photo-a1b2c3d4.jpg`, and that
  copy is the one deleted with the message;
- copies you made elsewhere (only files inside the download directory count);
- a file that another message still uses;
- signal-cli's own attachment store in its data directory.

"Delete for me" keeps the downloaded file. If the message was a disappearing
one, the file is still deleted when its timer runs out. Deleting a whole chat
keeps the files of its messages too.

#### Deleted on your phone

This only works in the native backend preview: signal-cli doesn't pass these
deletions on. There, a message you delete for yourself on your phone is deleted
in siggy too, and so is a chat:

- siggy removes the messages that the phone deleted and keeps anything newer.
  The chat itself goes once nothing is left in it. If you only cleared the
  chat's history on the phone, the empty chat stays.
- The phone names the newest messages it had. If siggy has none of them, it
  can't tell how far to go, so it deletes nothing.
- An older message that reaches siggy after the deletion still shows up.
- If the chat is open, siggy leaves it. What you were typing isn't lost: press
  Up in the composer to get it back.
- Downloaded files stay, as when you delete a chat in siggy.

The image cache's thumbnails of a message's images are deleted when it
expires or is deleted by its sender, including images siggy does not own
(such as a photo you sent from another folder, whose original is kept).
Deleting a conversation deletes the thumbnails of its images too.

### File permissions

On **Unix** (Linux / macOS), siggy creates its sensitive files and directories
with restrictive permissions: the lock hash, debug log, and their parent
directories are set to owner-only (`0600` for files, `0700` for directories).

On **Windows** there is no portable equivalent of `chmod`, so siggy does not set
an explicit DACL. Instead it relies on the default per-user ACLs that Windows
applies to the profile directories these files live in (`%APPDATA%`,
`%USERPROFILE%`, `%LOCALAPPDATA%`). Under those defaults other standard user
accounts cannot read your siggy files, but **local administrators still can**.
If that is part of your threat model, enable BitLocker (full-volume encryption)
or store your profile on an encrypted volume. This is a deliberate choice over
manipulating Win32 security descriptors, which could lock you out of your own
files if it went wrong.

## Privacy features

### Incognito mode

```sh
siggy --incognito
```

Uses an in-memory database instead of on-disk SQLite. No messages, conversations,
or read markers are written to disk, and the image cache is neither read nor
written. When you exit, everything is gone.

### Notification previews

Desktop notification content is configurable via the `notification_preview` setting
in `/settings`:

| Level | Title | Body |
|-------|-------|------|
| `full` (default) | Sender name | Message content |
| `sender` | Sender name | "New message" |
| `minimal` | "New message" | *(empty)* |

### Debug logging

Debug logging is **opt-in only** and disabled by default.

- `--debug` -- enables logging with **PII redaction**: phone numbers are masked
  (e.g. `+4***...567`), message bodies are replaced with `[msg: 42 chars]`, and
  contact/group lists show only counts.
- `--debug-full` -- enables logging with full unredacted output. Only use this
  when you need actual message content for troubleshooting, and delete the log
  file afterwards.

Debug logs are written to `~/.cache/siggy/debug.log` with 10 MB rotation. On
Unix systems, the log file and directory are created with restrictive permissions
(0600 / 0700). See [File permissions](#file-permissions) for how this differs on
Windows.

Chat exports (`/export`) and the unredacted `--debug-full` log have terminal
control characters stripped on write (newlines and tabs are kept), so opening
either with `cat`/`type` cannot execute escape sequences embedded in a message
body. Desktop notification titles and previews are likewise stripped of control
characters before being handed to the OS notifier.

### Clipboard

Copied message content is automatically cleared from the system clipboard after
30 seconds (configurable via `clipboard_clear_seconds` in config).

### Update check

Update check: one request to GitHub when you press it, nothing else. Install
detection is local only. siggy never contacts GitHub at startup or in the
background; see [Checking for updates](features.md#checking-for-updates).
Set `update_check = false` to remove the action entirely.

### Session lock

`Ctrl-L` (or `/lock`) blanks the chat behind a passphrase prompt for the
"someone walked up to my terminal" case. Set `lock_timeout = N` (minutes) in the
config to also auto-lock after N minutes without a keypress (0, the default,
disables it; mouse movement does not count as activity). The passphrase is
stored as an argon2 PHC hash at `{config_dir}/lock_hash`, never as plaintext.
While locked:

- Keyboard input is intercepted; nothing reaches the composer
- Terminal bell and OS desktop notifications are suppressed
- Window title is clamped to bare `siggy` so the unread count does not leak

### Display privacy mode

Set `privacy_timeout_seconds = N` to replace the rendered terminal frame with
stable Matrix-like symbols after N seconds without a keypress. Set
`privacy_start_scrambled = true` to start with a scrambled display, or press
`F12` to scramble it immediately. The first keypress only reveals the screen.
While scrambled, Siggy ignores mouse and paste events, suppresses new desktop
notifications and terminal bells, and hides the unread count in the window
title.

The scramble fills every cell, including spaces, with a pattern independent of
the original content and layout.
Message text remains intact in memory and SQLite, so use `--incognito` when
local persistence is also a concern.

The scramble uses ASCII symbols by default. Set `privacy_use_katakana = true`
to use half-width Japanese katakana, digits, and `Z`, matching the classic
Matrix-rain character palette. The film's glyphs were custom mirrored
letterforms, so the terminal version cannot reproduce that mirroring without a
custom font. Terminals do not reliably report font glyph coverage, so Katakana
is opt-in rather than an automatic default.

**Threat model.** Session lock is a deterrent against casual on-screen
snooping, not a defence against an attacker with shell access. Anyone who can
read your home directory can also delete `lock_hash` and bypass the prompt,
which is the same escape hatch the maintainer uses to recover from a
forgotten passphrase (`siggy --reset-lock`). If you need stronger
at-rest protection for the message DB, rely on full-disk encryption.

## Recommendations

- **Enable full-disk encryption** on your device (BitLocker, LUKS, FileVault).
  This is the single most effective protection for data at rest.
- **Use `--incognito` mode** for sensitive sessions where you don't want any
  messages persisted to disk.
- **Set `notification_preview = "sender"` or `"minimal"`** if you're concerned
  about notification content being visible on lock screens or in screen recordings.
- **Use a screen lock** to prevent physical access to your terminal session.
- **On shared Unix systems**, restrict file permissions on the config directory
  (`chmod 700 ~/.config/siggy`).
- **On Windows**, the config and cache directories inherit your user profile's
  default ACLs (other standard users cannot read them; local administrators can).
  Enable BitLocker if you need protection beyond that. See
  [File permissions](#file-permissions).

## Reporting vulnerabilities

If you discover a security issue, please report it responsibly via
[GitHub Issues](https://github.com/johnsideserf/siggy/issues) or contact the
maintainer directly. We take security seriously and will respond promptly.
