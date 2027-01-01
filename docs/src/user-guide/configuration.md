# Configuration

## Config file location

siggy loads its config from a TOML file at the platform-specific path:

| Platform | Path |
|---|---|
| Linux / macOS | `~/.config/siggy/config.toml` |
| Windows | `%APPDATA%\siggy\config.toml` |

You can override the path with the `-c` flag:

```sh
siggy -c /path/to/config.toml
```

Settings changes are saved back to that file. If it doesn't exist yet, siggy
creates it the first time it saves.

Two more files sit next to the config file and follow `-c` with it:

| Config file | Secrets file | Keybinding overrides |
|---|---|---|
| `config.toml` | `secrets.toml` | `keybindings.toml` |
| `work.toml` | `work.secrets.toml` | `work.keybindings.toml` |

See [Account and secrets.toml](#account-and-secretstoml) and
[Per-key overrides](keybindings.md#per-key-overrides).

## Config fields

All fields are optional. Here is a complete example with defaults:

```toml
signal_cli_path = "signal-cli"
# download_dir = "~/signal-downloads"   # only written when changed
notify_direct = true
notify_group = true
desktop_notifications = false
notification_preview = "full"
clipboard_clear_seconds = 30
lock_timeout = 0
privacy_timeout_seconds = 0
privacy_start_scrambled = false
privacy_use_katakana = false
image_mode = "halfblock"
image_max_width = 40
preview_image_max_width = 30
image_max_height = 30
image_cache = true
image_cache_max_mb = 200
sixel_max_colors = 256
sixel_diffusion = 0.875
show_link_previews = true
date_separators = true
show_receipts = true
color_receipts = true
nerd_fonts = false
emoji_to_text = false
show_reactions = true
reaction_verbose = false
send_read_receipts = true
mouse_enabled = true
sidebar_on_right = false
theme = "Default"
keybinding_profile = "Default"
settings_profile = "Default"
update_check = true
install_method = "auto"
```

### Field reference

| Field | Type | Default | Description |
|---|---|---|---|
| `signal_cli_path` | string | `"signal-cli"` | Path to the signal-cli binary. A leading `~/` means your home directory |
| `download_dir` | string | `~/signal-downloads/` | Directory for downloaded attachments. A leading `~/` means your home directory. Left out of the file while it is the default |
| `notify_direct` | bool | `true` | Terminal bell on new direct messages |
| `notify_group` | bool | `true` | Terminal bell on new group messages |
| `desktop_notifications` | bool | `false` | OS-level desktop notifications for incoming messages |
| `notification_preview` | string | `"full"` | Notification content level: `full`, `sender`, or `minimal` |
| `clipboard_clear_seconds` | int | `30` | Seconds before clipboard auto-clears after copying (0 = disabled) |
| `lock_timeout` | int | `0` | Minutes of keyboard inactivity before the session auto-locks (0 = disabled) |
| `privacy_timeout_seconds` | int | `0` | Seconds of keyboard inactivity before the rendered terminal frame is scrambled (0 = disabled) |
| `privacy_start_scrambled` | bool | `false` | Start with the terminal frame scrambled. The first keypress only reveals it. |
| `privacy_use_katakana` | bool | `false` | Use Matrix-style half-width katakana instead of ASCII privacy symbols; enable only with a compatible terminal font |
| `db_path` | string | *(unset)* | Override the message database path. Absolute paths are used as-is; relative paths resolve under the data dir. Leave unset for the default `siggy.db`. Used to run multiple accounts side by side (see below) |
| `image_mode` | string | `"halfblock"` | Image rendering mode: `native` (Kitty / iTerm2 / Sixel), `halfblock` (universal Unicode fallback), or `none` |
| `image_max_width` | int | `40` | Maximum attachment image width in terminal cells |
| `preview_image_max_width` | int | `30` | Maximum link preview thumbnail width in terminal cells |
| `image_max_height` | int | `30` | Maximum image height in terminal cell rows |
| `image_cache` | bool | `true` | Keep small copies of rendered images on disk, so they show up fast again after a restart (see [Image thumbnail cache](features.md#image-thumbnail-cache)). Also the **Image cache** toggle in `/settings`. Turning it off stops reading and writing the cache but keeps the files already there; `/clearcache` deletes them |
| `image_cache_max_mb` | int | `200` | Size cap of the image cache per account, in MB. When it is exceeded, the least recently used thumbnails are deleted until it is under 90% of the cap |
| `sixel_max_colors` | int | `256` | Maximum Sixel palette colors (`2`-`256`) |
| `sixel_diffusion` | float | `0.875` | Sixel Floyd-Steinberg diffusion strength (`0.0`-`1.0`) |
| `audio_player` | string | *(unset)* | Command for inline voice message playback, e.g. `"mpv --no-config"`. Leave unset to autodetect a player on PATH (mpv, ffplay, afplay, cvlc, paplay, aplay) |
| `show_link_previews` | bool | `true` | Show link preview cards for URLs in messages |
| `date_separators` | bool | `true` | Show date separator lines between messages from different days |
| `show_receipts` | bool | `true` | Show delivery/read receipt status symbols |
| `color_receipts` | bool | `true` | Colored receipt status symbols (vs monochrome) |
| `nerd_fonts` | bool | `false` | Use Nerd Font glyphs for status symbols |
| `emoji_to_text` | bool | `false` | Convert emoji to text emoticons/shortcodes |
| `show_reactions` | bool | `true` | Show emoji reactions on messages |
| `reaction_verbose` | bool | `false` | Show reaction sender names instead of counts |
| `send_read_receipts` | bool | `true` | Send read receipts when viewing conversations |
| `mouse_enabled` | bool | `true` | Enable mouse support (click sidebar, scroll, etc.) |
| `sidebar_on_right` | bool | `false` | Display sidebar on the right side instead of left |
| `theme` | string | `"Default"` | Color theme name |
| `keybinding_profile` | string | `"Default"` | Keybinding profile (`Default`, `Emacs`, `Minimal`, or custom) |
| `settings_profile` | string | `"Default"` | Settings profile preset (`Default`, `Minimal`, `Full`, or custom) |
| `update_check` | bool | `true` | Offer the manual "Check for updates" action (`u` in About, `/update`). `false` hides it everywhere, e.g. for distro packages. siggy never checks on its own; see [Checking for updates](features.md#checking-for-updates) |
| `install_method` | string | `"auto"` | Which upgrade command the update check suggests: `auto` (detect locally from the binary's location), `brew`, `cargo`, or `manual` (show the release link and README install options). Any value but `auto` skips detection |

> **Removed: `proxy`.** Earlier versions documented a `proxy` field that was passed to
> signal-cli as `--proxy`, a flag signal-cli does not have, so it never worked and
> connections were never proxied ([#656](https://github.com/johnsideserf/siggy/issues/656)).
> siggy now refuses to start while `proxy` is set; remove the line from config.toml.
> To route signal-cli through a proxy, use an OS-level mechanism such as JVM proxy
> properties (`JAVA_TOOL_OPTIONS`) or proxychains.

## Account and secrets.toml

Your account (phone number in E.164 format) is not stored in `config.toml`. It
lives in a separate `secrets.toml` in the same directory, which siggy creates
with owner-only permissions (`0600` on Unix):

```toml
# ~/.config/siggy/secrets.toml
account = "+15551234567"
```

The setup wizard (`siggy --setup`) writes this file when you link an account.

siggy picks the account from the first of these that is set:

1. the `-a` / `--account` flag
2. the `SIGGY_ACCOUNT` environment variable (ignored when empty)
3. `secrets.toml`
4. a legacy `account` line in `config.toml`

An account given with `-a` or `SIGGY_ACCOUNT` applies to that session only.
siggy never writes it to disk, and saving settings leaves `secrets.toml` as it was.

**Upgrading.** Older versions kept `account` in `config.toml`, and siggy still
reads it there. The next time siggy saves the config (e.g. when you close the
settings overlay), it moves the account into `secrets.toml` and removes it from
`config.toml`. If both files have an account and they differ, `secrets.toml`
wins and the `config.toml` value is dropped. Either case writes one line to the
debug log.

**Downgrading.** siggy v1.15.1 and older can't read `secrets.toml` or `~/...`
paths, so after the move they open the setup wizard. Your files are left
alone. To run an older version, quit the wizard, copy the `account` line from
`secrets.toml` back into `config.toml`, and write any `~/...` path out in
full.

A config file with a name other than `config.toml` gets its own secrets file
next to it: `work.toml` pairs with `work.secrets.toml`. This keeps the
[multiple accounts](#multiple-accounts) setup separate.

### Keeping config.toml in dotfiles

`config.toml` holds no phone number. Paths under your home directory are written
as `~/...` and the default download directory is left out, so the file can be
committed to a dotfiles repository. Keep the secrets out of it:

```gitignore
# in your dotfiles repo
.config/siggy/secrets.toml
.config/siggy/*.secrets.toml
```

On a new machine, either run `siggy --setup` or set `SIGGY_ACCOUNT`.

## CLI flags

CLI flags override config file values for the current session:

| Flag | Overrides |
|---|---|
| `-a +15551234567` | Account for this session (not saved; see [Account and secrets.toml](#account-and-secretstoml)) |
| `-c /path/to/config.toml` | Config file path |
| `--incognito` | Uses in-memory database (no persistence) |
| `--demo` | Launch with dummy data (no signal-cli needed) |
| `--setup` | Re-run the first-time setup wizard |
| `--debug` | Write debug log to `~/.cache/siggy/debug.log` (PII redacted) |
| `--debug-full` | Same as `--debug` but without redaction |
| `--reset-lock` | Delete the session-lock passphrase hash and exit |
| `--reset-account` | Clear local signal-cli account data for the configured account and exit, for a clean relink (`siggy --reset-account` then `siggy --setup`). Only removes local data; a server-side conflict also needs old devices removed on your phone |
| `--check` | Print a setup health report (config, account, signal-cli, download dir) and exit; exit code 0 when ready, 1 otherwise |
| `--send <TO> <MSG>` | Send one message non-interactively and exit (`TO` = `+E164` for a 1:1 or a group id); exit 0 on confirmed send, 1 on failure/timeout |
| `--list` | Print cached conversations as tab-separated rows (`unread`, `type`, `name`, `id`) and exit; reads the local DB, no signal-cli needed |
| `--receive` | Stream incoming messages as tab-separated rows (`timestamp_ms`, `sender`, `group-id`, `body`) until signal-cli disconnects or interrupted (Ctrl-C) |
| `--watch` | Headless trigger mode: run `triggers.toml` rules over the incoming stream (auto-reply / run commands) without the TUI |
| `-V`, `--version` | Print `siggy <version> (<engine>)` to stdout and exit, e.g. `siggy 1.22.1 (signal-cli)` |

## Environment variables

| Var | Effect |
|---|---|
| `SIGGY_ACCOUNT` | Account to use (E.164), overriding `secrets.toml` but not `-a`. Not saved to disk. Empty values are ignored. |
| `SIGGY_IMAGE_PROTOCOL` | Force image protocol selection (`kitty` / `iterm2` / `sixel` / `halfblock`). Useful inside tmux where auto-detection cannot see the outer terminal. |

## Settings overlay

![Settings overlay](../settings-menu.png)

Press `/settings` inside the app to open the settings overlay. This provides
toggles for runtime settings:

- Notification toggles (direct / group / desktop)
- Notification preview level (cycles full / sender / minimal)
- Sidebar visibility / position
- Image mode (cycles native / halfblock / none) and link previews
- Date separators
- Show read receipts / receipt colors / nerd font icons
- Emoji-to-text mode
- Show reactions / verbose reactions
- Send read receipts
- Mouse support
- Theme selector
- Keybinding profile selector
- Settings profile selector

Changes made in the settings overlay are saved to the config file siggy was
started with (the `-c` file, if you gave one) when you close the overlay, and
persist across sessions.

## Settings profiles

Settings profiles are presets that configure all display toggles at once.
Three built-in profiles are included:

| Profile | Description |
|---|---|
| **Default** | Balanced defaults for most users |
| **Minimal** | IRC-style stripped back UI - disables images, previews, receipts, notifications, date separators |
| **Full** | Everything enabled |

In the settings overlay, use `h`/`l` on the Profile row to cycle through
profiles, or press Enter to open the profile management overlay where you can:

- **Load** a profile (Enter) - applies all toggles and previews the result
- **Save as** (S) - save your current settings as a new custom profile
- **Save** (s) - overwrite a custom profile with current settings
- **Delete** (d) - remove a custom profile

Custom profiles are stored as TOML files in `~/.config/siggy/profiles/`.
Built-in profiles cannot be modified or deleted.

## Incognito mode

```sh
siggy --incognito
```

Incognito mode replaces the on-disk SQLite database with an in-memory database.
No messages, conversations, or read markers are saved. When you exit, all data is
gone. The status bar shows a bold magenta **incognito** indicator.

## Multiple accounts

siggy runs one account per process, but you can use several accounts side by side
by giving each its own config file, secrets file (with its own `account`) and
database (via `db_path`), then selecting the config with `-c`:

```toml
# ~/.config/siggy/personal.toml
db_path = "personal.db"        # resolves to <data dir>/siggy/personal.db

# ~/.config/siggy/personal.secrets.toml
account = "+15551110000"
```

```toml
# ~/.config/siggy/work.toml
db_path = "work.db"

# ~/.config/siggy/work.secrets.toml
account = "+15552220000"
```

An `account` line still inside `personal.toml` or `work.toml` keeps working.
The next time siggy saves that config, it moves the line into the matching
`*.secrets.toml`, as it does for `config.toml`. You can also skip the secrets
files and pass `-a` each time.

```sh
siggy -c ~/.config/siggy/personal.toml
siggy -c ~/.config/siggy/work.toml
```

Each account keeps a separate message history. `db_path` accepts an absolute
path too. Without `db_path` the default `siggy.db` is used, so existing
single-account setups are unaffected. The non-interactive `--list` honors the
selected config's `db_path` as well.

Keybinding overrides are per config file too. Keys you rebind while running
with `-c work.toml` are saved to `work.keybindings.toml` next to it, and only
that config loads them. The default `config.toml` keeps using
`keybindings.toml`.

**Upgrading.** siggy v1.16.1 and older shared one `keybindings.toml` between
all configs. If you use `-c` and had rebinds there, copy them over once per
config, since siggy does not fall back to the shared file:

```sh
cp ~/.config/siggy/keybindings.toml ~/.config/siggy/work.keybindings.toml
```
