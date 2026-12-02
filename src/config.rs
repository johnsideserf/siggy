//! TOML configuration at the platform-specific user config dir.
//!
//! Held as [`Config`]; persists `signal_cli_path`, `download_dir`, and
//! assorted UI preferences. The account (E.164 phone) lives in a separate
//! 0600 secrets file next to config.toml (#719), see
//! [`Config::secrets_path_for`]. Includes silent migrations: the legacy
//! `~/.config/signal-tui/` -> `~/.config/siggy/` rename, the
//! `inline_images` / `native_images` -> `image_mode` field collapse, and
//! moving a legacy config.toml `account` into the secrets file on save.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Notification preview detail level. Drives whether desktop notification
/// bodies show the message text, just the sender, or nothing beyond
/// "new message". Persisted in `notification_preview` config field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationPreview {
    /// Show sender + body.
    #[default]
    Full,
    /// Show sender only.
    Sender,
    /// Show "new message" only.
    Minimal,
}

impl NotificationPreview {
    /// Cycle to the next preview level (Full -> Sender -> Minimal -> Full).
    pub fn cycle(self) -> Self {
        match self {
            Self::Full => Self::Sender,
            Self::Sender => Self::Minimal,
            Self::Minimal => Self::Full,
        }
    }

    /// User-facing label for the settings overlay.
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Sender => "sender",
            Self::Minimal => "minimal",
        }
    }
}

/// Image rendering mode. Selects the protocol used to draw inline image
/// previews in the chat pane. Persisted in `image_mode` config field.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageMode {
    /// Native terminal image protocols (Kitty, iTerm2, Sixel).
    Native,
    /// Unicode halfblock approximation. Universal fallback.
    #[default]
    Halfblock,
    /// Do not render images.
    None,
}

impl ImageMode {
    /// Cycle to the next image mode (Native -> Halfblock -> None -> Native).
    pub fn cycle(self) -> Self {
        match self {
            Self::Native => Self::Halfblock,
            Self::Halfblock => Self::None,
            Self::None => Self::Native,
        }
    }

    /// User-facing label for the settings overlay.
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Halfblock => "halfblock",
            Self::None => "none",
        }
    }
}

/// How siggy was installed, for the "Check for updates" upgrade hint (#753).
/// Persisted in `install_method`. `Auto` detects it locally from the binary's
/// path; any other value skips detection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallMethodSetting {
    /// Detect from the running binary's location (local only).
    #[default]
    Auto,
    /// Homebrew: suggest `brew upgrade siggy`.
    Brew,
    /// crates.io: suggest `cargo install siggy --locked`.
    Cargo,
    /// Show the release link and the README install options.
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Effective account, phone number in E.164 format (e.g., +15551234567).
    /// Resolved as `-a` > `SIGGY_ACCOUNT` > secrets file > legacy config.toml
    /// value (#719). Still read from config.toml for old configs, but never
    /// written there: `save()` persists [`Config::persisted_account`] to the
    /// secrets file instead.
    #[serde(default, skip_serializing)]
    pub account: String,

    /// The account as stored on disk (secrets file, else legacy config.toml).
    /// This, not `account`, is what `save()` writes, so an account supplied
    /// only via `-a` / `SIGGY_ACCOUNT` is never persisted. pub(crate) only so
    /// struct-update syntax keeps working outside this module.
    #[serde(skip)]
    pub(crate) persisted_account: String,

    /// Legacy `account` found in config.toml at load; drives the one-time
    /// migration log line on the next save.
    #[serde(skip)]
    pub(crate) legacy_account: String,

    /// The file this config was loaded from (`-c <path>` or the default),
    /// so `save()` writes back to it rather than to the default config
    /// (#754). Clones carry it. `None` (e.g. `Config::default()`) saves to
    /// the default path.
    #[serde(skip)]
    pub(crate) source_path: Option<PathBuf>,

    /// Path to signal-cli binary. A leading `~/` expands to the home dir on
    /// load; home-relative paths are written back as `~/...`.
    #[serde(
        default = "default_signal_cli_path",
        serialize_with = "ser_signal_cli_path",
        deserialize_with = "de_signal_cli_path"
    )]
    pub signal_cli_path: String,

    /// Directory for downloaded attachments. Omitted from the file when it is
    /// the default; `~` handling as for `signal_cli_path`.
    #[serde(
        default = "default_download_dir",
        serialize_with = "ser_download_dir",
        deserialize_with = "de_download_dir",
        skip_serializing_if = "is_default_download_dir"
    )]
    pub download_dir: PathBuf,

    /// Terminal bell for 1:1 messages in background conversations
    #[serde(default = "default_true")]
    pub notify_direct: bool,

    /// Terminal bell for group messages in background conversations
    #[serde(default = "default_true")]
    pub notify_group: bool,

    /// OS-level desktop notifications for incoming messages
    #[serde(default)]
    pub desktop_notifications: bool,

    /// Notification preview level (full / sender / minimal).
    #[serde(default)]
    pub notification_preview: NotificationPreview,

    /// Seconds before clipboard is auto-cleared after copying (0 = disabled)
    #[serde(default = "default_clipboard_clear_seconds")]
    pub clipboard_clear_seconds: u64,

    /// Minutes of keyboard inactivity before the session auto-locks (0 = disabled)
    #[serde(default)]
    pub lock_timeout: u64,

    /// Seconds of keyboard inactivity before the terminal frame is scrambled (0 = disabled)
    #[serde(default)]
    pub privacy_timeout_seconds: u64,

    /// Whether the terminal frame starts scrambled on launch
    #[serde(default)]
    pub privacy_start_scrambled: bool,

    /// Use Matrix-style half-width katakana for privacy scrambling
    #[serde(default)]
    pub privacy_use_katakana: bool,

    /// Override the message database path (for running multiple accounts side by
    /// side, each with its own config + db). Absolute paths are used as-is;
    /// relative paths resolve under the data dir. `None` keeps the default
    /// `siggy.db`, so existing single-account setups are unaffected (#260).
    #[serde(default)]
    pub db_path: Option<String>,

    /// Image display mode (native / halfblock / none). `None` here means the
    /// field was absent from the on-disk TOML and migration should fill it in
    /// from the legacy `inline_images` / `native_images` flags.
    #[serde(default)]
    pub image_mode: Option<ImageMode>,

    /// Override cell pixel width for Sixel sizing (0 = auto-detect)
    #[serde(default)]
    pub cell_pixel_width: u16,

    /// Override cell pixel height for Sixel sizing (0 = auto-detect)
    #[serde(default)]
    pub cell_pixel_height: u16,

    /// Maximum inline image attachment width in terminal cells
    #[serde(default = "default_image_max_width")]
    pub image_max_width: u32,

    /// Maximum link preview thumbnail width in terminal cells
    #[serde(default = "default_preview_image_max_width")]
    pub preview_image_max_width: u32,

    /// Maximum inline image height in terminal cell rows
    #[serde(default = "default_image_max_height")]
    pub image_max_height: u32,

    /// Maximum colors for Sixel encoding (2-256)
    #[serde(default = "default_sixel_max_colors")]
    pub sixel_max_colors: u16,

    /// Floyd-Steinberg diffusion strength for Sixel encoding (0.0-1.0)
    #[serde(default = "default_sixel_diffusion")]
    pub sixel_diffusion: f32,

    /// Keep downscaled copies of rendered images on disk so they don't have
    /// to be decoded from the original again (#788). Turning this off stops
    /// reads and writes but keeps existing files (`/clearcache` removes them).
    #[serde(default = "default_true")]
    pub image_cache: bool,

    /// Size cap of the on-disk image cache, per account, in MB (#788).
    #[serde(default = "default_image_cache_max_mb")]
    pub image_cache_max_mb: u64,

    /// Command used to play voice messages inline, e.g. "mpv --no-config".
    /// Absent or empty autodetects a CLI player on PATH (mpv, ffplay,
    /// afplay, cvlc, paplay, aplay, in that order).
    #[serde(default)]
    pub audio_player: Option<String>,

    /// Legacy: show inline halfblock image previews (migrated to image_mode)
    #[serde(default = "default_true", skip_serializing)]
    pub inline_images: bool,

    /// Show link previews (title, description, thumbnail) for URLs in messages
    #[serde(default = "default_true")]
    pub show_link_previews: bool,

    /// Legacy: use native terminal image protocols (migrated to image_mode)
    #[serde(default, skip_serializing)]
    pub native_images: bool,

    /// Show date separator lines between messages from different days
    #[serde(default = "default_true")]
    pub date_separators: bool,

    /// Show delivery/read receipt status symbols on outgoing messages
    #[serde(default = "default_true")]
    pub show_receipts: bool,

    /// Use colored status symbols (vs monochrome DarkGray)
    #[serde(default = "default_true")]
    pub color_receipts: bool,

    /// Use Nerd Font glyphs for status symbols
    #[serde(default)]
    pub nerd_fonts: bool,

    /// Convert emoji to text emoticons/shortcodes in message display
    #[serde(default)]
    pub emoji_to_text: bool,

    /// Show emoji reactions on messages
    #[serde(default = "default_true")]
    pub show_reactions: bool,

    /// Show verbose reaction display (usernames instead of counts)
    #[serde(default)]
    pub reaction_verbose: bool,

    /// Show Signal usernames (@handle) next to 1:1 conversation names (#612)
    #[serde(default = "default_true")]
    pub show_usernames: bool,

    /// Send read receipts to message senders when viewing conversations
    #[serde(default = "default_true")]
    pub send_read_receipts: bool,

    /// Enable mouse support (click sidebar, scroll messages, click links)
    #[serde(default = "default_true")]
    pub mouse_enabled: bool,

    /// Display sidebar on the right side instead of left
    #[serde(default)]
    pub sidebar_on_right: bool,

    /// Sidebar width in columns (14-40, default 22)
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: u16,

    /// Color theme name (matches a built-in or custom theme)
    #[serde(default = "default_theme")]
    pub theme: String,

    /// Keybinding profile name (matches a built-in or custom profile)
    #[serde(default = "default_keybinding_profile")]
    pub keybinding_profile: String,

    /// Settings profile name (matches a built-in or custom profile)
    #[serde(default = "default_settings_profile")]
    pub settings_profile: String,

    /// Show the manual "Check for updates" action (About overlay `u`,
    /// `/update`). False hides it everywhere, e.g. for distro packages whose
    /// package manager owns updates (#753). Never checks on its own.
    #[serde(default = "default_true")]
    pub update_check: bool,

    /// Install method used for the upgrade hint: auto / brew / cargo /
    /// manual. Non-auto values skip local detection (#753).
    #[serde(default)]
    pub install_method: InstallMethodSetting,

    /// REMOVED (#656): this was passed to signal-cli as `--proxy`, a flag
    /// that does not exist in any signal-cli version, so it never worked.
    /// Still deserialized so startup can refuse to run with it set instead
    /// of silently connecting unproxied; never written back to disk.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy: String,
}

fn default_true() -> bool {
    true
}

fn default_theme() -> String {
    // Fresh installs follow the desktop theme when one is detectable.
    // find_theme() falls back to the built-in Default when it is not, so this
    // is safe on every platform.
    //
    // The precise backward-compatibility guarantee (#697 review Finding 3):
    // `theme` has carried an explicit key in every config written since
    // #103/b0b0cda (2026-03-03), because `Config::save()` serialises the
    // whole struct and `theme` has no `skip_serializing_if`. Any such config
    // is unaffected here -- serde only calls this default when the key is
    // *absent* from the file, never to override a present value. The one
    // config that DOES see this default fire is one written before that
    // commit landed: it has no `theme` key at all, so a user upgrading from
    // that vintage will see their theme silently switch to "Omarchy" (which
    // itself falls back to the built-in Default when Omarchy is not
    // installed) on their next start, rather than keeping whatever theme
    // they had picked before `theme` existed as a field.
    crate::theme::omarchy::THEME_NAME.to_string()
}

fn default_keybinding_profile() -> String {
    "Default".to_string()
}

fn default_settings_profile() -> String {
    "Default".to_string()
}

fn default_clipboard_clear_seconds() -> u64 {
    30
}

fn default_sidebar_width() -> u16 {
    22
}

fn default_image_max_width() -> u32 {
    40
}

fn default_preview_image_max_width() -> u32 {
    30
}

fn default_image_max_height() -> u32 {
    30
}

fn default_image_cache_max_mb() -> u64 {
    200
}

fn default_sixel_max_colors() -> u16 {
    256
}

fn default_sixel_diffusion() -> f32 {
    0.875
}

fn default_signal_cli_path() -> String {
    "signal-cli".to_string()
}

fn default_download_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("signal-downloads")
}

impl Default for Config {
    fn default() -> Self {
        Self {
            account: String::new(),
            persisted_account: String::new(),
            legacy_account: String::new(),
            source_path: None,
            signal_cli_path: default_signal_cli_path(),
            download_dir: default_download_dir(),
            notify_direct: true,
            notify_group: true,
            desktop_notifications: false,
            notification_preview: NotificationPreview::Full,
            clipboard_clear_seconds: default_clipboard_clear_seconds(),
            lock_timeout: 0,
            privacy_timeout_seconds: 0,
            privacy_start_scrambled: false,
            privacy_use_katakana: false,
            db_path: None,
            image_mode: Some(ImageMode::Halfblock),
            cell_pixel_width: 0,
            cell_pixel_height: 0,
            image_max_width: default_image_max_width(),
            preview_image_max_width: default_preview_image_max_width(),
            image_max_height: default_image_max_height(),
            sixel_max_colors: default_sixel_max_colors(),
            sixel_diffusion: default_sixel_diffusion(),
            image_cache: true,
            image_cache_max_mb: default_image_cache_max_mb(),
            audio_player: None,
            inline_images: true,
            show_link_previews: true,
            native_images: false,
            date_separators: true,
            show_receipts: true,
            color_receipts: true,
            nerd_fonts: false,
            emoji_to_text: false,
            show_reactions: true,
            reaction_verbose: false,
            show_usernames: true,
            send_read_receipts: true,
            mouse_enabled: true,
            sidebar_on_right: false,
            sidebar_width: default_sidebar_width(),
            theme: default_theme(),
            keybinding_profile: default_keybinding_profile(),
            settings_profile: default_settings_profile(),
            update_check: true,
            install_method: InstallMethodSetting::Auto,
            proxy: String::new(),
        }
    }
}

impl Config {
    pub fn load(path: Option<&str>) -> Result<Self> {
        let config_path = match path {
            Some(p) => PathBuf::from(p),
            None => {
                let new_path = Self::default_config_path();
                if let (Some(new_dir), Some(old_dir)) = (new_path.parent(), legacy_config_dir()) {
                    crate::fs_migrate::migrate_path(&old_dir, new_dir);
                }
                new_path
            }
        };

        Self::load_at(&config_path)
    }

    /// Load the config at an already-resolved path, reading `SIGGY_ACCOUNT`
    /// from the environment exactly as startup does. Used to re-read the
    /// `-c` / default config before saving settings (#754).
    pub fn load_at(config_path: &Path) -> Result<Self> {
        Self::load_from(config_path, std::env::var(ACCOUNT_ENV).ok())
    }

    /// Load the config at `config_path` plus its secrets file. `env_account`
    /// is the `SIGGY_ACCOUNT` value (passed in so tests never read the real
    /// environment); a blank value is ignored.
    pub fn load_from(config_path: &Path, env_account: Option<String>) -> Result<Self> {
        let mut config = if config_path.exists() {
            let contents = std::fs::read_to_string(config_path)
                .with_context(|| format!("Failed to read config from {}", config_path.display()))?;
            let mut config: Config = toml::from_str(&contents).with_context(|| {
                format!("Failed to parse config from {}", config_path.display())
            })?;
            config.migrate_legacy_image_mode();
            config
        } else {
            Config::default()
        };

        config.legacy_account = std::mem::take(&mut config.account);
        let secrets = Secrets::read(&Self::secrets_path_for(config_path))?.unwrap_or_default();
        config.persisted_account = if secrets.account.is_empty() {
            config.legacy_account.clone()
        } else {
            secrets.account
        };
        config.account = match env_account.map(|a| a.trim().to_string()) {
            Some(a) if !a.is_empty() => a,
            _ => config.persisted_account.clone(),
        };
        config.source_path = Some(config_path.to_path_buf());
        Ok(config)
    }

    /// Apply the `-a/--account` CLI flag: highest precedence, session-only.
    pub fn apply_cli_account(&mut self, cli_account: Option<String>) {
        if let Some(acct) = cli_account {
            self.account = acct;
        }
    }

    /// Record an account the user just linked (setup wizard): it becomes both
    /// the effective account and the one `save()` persists.
    pub fn set_linked_account(&mut self, account: String) {
        self.persisted_account = account.clone();
        self.account = account;
    }

    /// The secrets file paired with `config_path`: `secrets.toml` for the
    /// default `config.toml`, `<stem>.secrets.toml` for any other config file
    /// so side-by-side multi-account configs (#260) never share one.
    pub fn secrets_path_for(config_path: &Path) -> PathBuf {
        let dir = config_path.parent().unwrap_or_else(|| Path::new(""));
        let name = match config_path.file_stem().and_then(|s| s.to_str()) {
            Some("config") | None => "secrets.toml".to_string(),
            Some(stem) => format!("{stem}.secrets.toml"),
        };
        dir.join(name)
    }

    /// Backfill `image_mode` from the legacy `inline_images` / `native_images`
    /// flags when upgrading from a config written by siggy < v1.6.0. No-op
    /// once `image_mode` is set.
    fn migrate_legacy_image_mode(&mut self) {
        if self.image_mode.is_some() {
            return;
        }
        self.image_mode = Some(if self.native_images {
            ImageMode::Native
        } else if self.inline_images {
            ImageMode::Halfblock
        } else {
            ImageMode::None
        });
    }

    /// Serialize this config to TOML and write it back to the file it was
    /// loaded from (`-c <path>` or the default), see [`Config::save_target`].
    pub fn save(&self) -> Result<()> {
        self.save_to(&self.save_target())
    }

    /// Where `save()` writes: the path this config was loaded from, or the
    /// default config path for a config that was never loaded (#754).
    pub fn save_target(&self) -> PathBuf {
        self.source_path
            .clone()
            .unwrap_or_else(Self::default_config_path)
    }

    /// Write config.toml (never containing `account`) and, when there is a
    /// persisted account, the paired secrets file. The secrets file is
    /// written first so a failure in between can't drop a migrating account.
    pub fn save_to(&self, config_path: &Path) -> Result<()> {
        if let Some(parent) = config_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create config directory {}", parent.display())
            })?;
            Self::set_dir_permissions(parent);
        }

        let secrets_path = Self::secrets_path_for(config_path);
        if !self.persisted_account.is_empty() {
            let on_disk = Secrets::read(&secrets_path)?.unwrap_or_default();
            if on_disk.account != self.persisted_account {
                let mut secrets = on_disk;
                secrets.account = self.persisted_account.clone();
                let contents =
                    toml::to_string_pretty(&secrets).context("Failed to serialize secrets")?;
                write_private(&secrets_path, &contents).with_context(|| {
                    format!("Failed to write secrets to {}", secrets_path.display())
                })?;
            }
        }
        if !self.legacy_account.is_empty() {
            if self.legacy_account == self.persisted_account {
                crate::debug_log::logf(format_args!(
                    "config: moved `account` from {} to {}",
                    config_path.display(),
                    secrets_path.display()
                ));
            } else {
                crate::debug_log::logf(format_args!(
                    "config: `account` in {} differs from {}; keeping the secrets file value and dropping the config value",
                    config_path.display(),
                    secrets_path.display()
                ));
            }
        }

        let contents = toml::to_string_pretty(self).context("Failed to serialize config")?;
        std::fs::write(config_path, contents)
            .with_context(|| format!("Failed to write config to {}", config_path.display()))?;
        Self::set_file_permissions(config_path);
        Ok(())
    }

    /// Set restrictive permissions (0600) on a sensitive file (Unix only).
    #[cfg(unix)]
    fn set_file_permissions(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }

    #[cfg(not(unix))]
    fn set_file_permissions(_path: &std::path::Path) {}

    /// Set restrictive permissions (0700) on a sensitive directory (Unix only).
    #[cfg(unix)]
    pub(crate) fn set_dir_permissions(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }

    #[cfg(not(unix))]
    pub(crate) fn set_dir_permissions(_path: &std::path::Path) {}

    /// Returns true if the account is empty and setup is needed.
    pub fn needs_setup(&self) -> bool {
        self.account.is_empty()
    }

    /// Hard startup error when `proxy` is set (#656). The old passthrough
    /// invented a `--proxy` flag signal-cli never had: the main process died
    /// at arg parsing while linking and `--check` probes ran WITHOUT the
    /// proxy, i.e. unproxied. Refusing to start is the only honest behavior;
    /// anything else silently leaks traffic a user asked to route elsewhere.
    pub fn proxy_unsupported_error(&self) -> Option<String> {
        if self.proxy.is_empty() {
            return None;
        }
        Some(format!(
            "the `proxy` config field is set (\"{}\"), but proxying is not supported by the signal-cli backend.\n\
             signal-cli has no proxy option; earlier siggy versions passed it a flag that does not exist, so\n\
             connections were never proxied. Traffic would go out directly, NOT through your proxy.\n\
             Remove the `proxy` line from config.toml to start siggy. To route signal-cli through a proxy,\n\
             use an OS-level mechanism instead (e.g. JAVA_TOOL_OPTIONS JVM proxy properties or proxychains).",
            self.proxy
        ))
    }

    pub fn default_config_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join("siggy")
            .join("config.toml")
    }
}

/// Contents of the secrets file (#719): values kept out of config.toml so
/// that file can be shared (e.g. in a dotfiles repo) without leaking them.
/// Written 0600. Add future secret fields here.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Secrets {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    account: String,
}

impl Secrets {
    fn read(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let contents = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read secrets from {}", path.display()))?;
        let secrets = toml::from_str(&contents)
            .with_context(|| format!("Failed to parse secrets from {}", path.display()))?;
        Ok(Some(secrets))
    }
}

/// Write `contents` to `path`, creating it 0600 on unix so the secret is
/// never briefly world-readable, and tightening an existing file too.
fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    Config::set_file_permissions(path);
    file.write_all(contents.as_bytes())
}

/// Environment variable that supplies the account without persisting it.
pub const ACCOUNT_ENV: &str = "SIGGY_ACCOUNT";

/// Rewrite `path` as `~` / `~/...` when it lies under `home`, so saved
/// configs don't carry the system username (#719). `None` when it doesn't
/// (or isn't valid UTF-8), in which case the caller writes it verbatim.
fn collapse_home(path: &Path, home: Option<&Path>) -> Option<String> {
    let rel = path.strip_prefix(home?).ok()?;
    if rel.as_os_str().is_empty() {
        return Some("~".to_string());
    }
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    Some(format!("~/{}", parts?.join("/")))
}

/// Inverse of [`collapse_home`]: expand a leading `~` / `~/` to `home`.
/// `~user` forms and anything else pass through untouched.
fn expand_home(s: &str, home: Option<&Path>) -> String {
    let Some(home) = home else {
        return s.to_string();
    };
    if s == "~" {
        return home.to_string_lossy().into_owned();
    }
    // Join segment by segment so the result uses the platform separator
    // (on Windows `home.join("a/b")` would yield a mixed `C:\Users\x\a/b`).
    match s.strip_prefix("~/") {
        Some(rest) => rest
            .split('/')
            .filter(|seg| !seg.is_empty())
            .fold(home.to_path_buf(), |p, seg| p.join(seg))
            .to_string_lossy()
            .into_owned(),
        None => s.to_string(),
    }
}

fn ser_home_path<S: serde::Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
    match collapse_home(path, dirs::home_dir().as_deref()) {
        Some(short) => s.serialize_str(&short),
        None => path.serialize(s),
    }
}

fn ser_download_dir<S: serde::Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
    ser_home_path(path, s)
}

fn ser_signal_cli_path<S: serde::Serializer>(path: &str, s: S) -> Result<S::Ok, S::Error> {
    ser_home_path(Path::new(path), s)
}

fn de_download_dir<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
    let raw = PathBuf::deserialize(d)?;
    Ok(match raw.to_str() {
        Some(s) => PathBuf::from(expand_home(s, dirs::home_dir().as_deref())),
        None => raw,
    })
}

fn de_signal_cli_path<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let raw = String::deserialize(d)?;
    Ok(expand_home(&raw, dirs::home_dir().as_deref()))
}

fn is_default_download_dir(path: &Path) -> bool {
    path == default_download_dir()
}

/// Path to the legacy `signal-tui` config directory, if `dirs::config_dir()`
/// is resolvable on this platform.
fn legacy_config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("signal-tui"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_config(inline: bool, native: bool) -> Config {
        // image_mode MUST be explicitly None here -- Config::default()
        // sets it to Some(Halfblock), which would early-return the migration.
        Config {
            image_mode: None,
            inline_images: inline,
            native_images: native,
            ..Config::default()
        }
    }

    #[test]
    fn migrate_legacy_image_mode_native_wins() {
        let mut c = legacy_config(true, true);
        c.migrate_legacy_image_mode();
        assert_eq!(c.image_mode, Some(ImageMode::Native));
    }

    #[test]
    fn migrate_legacy_image_mode_halfblock_when_only_inline() {
        let mut c = legacy_config(true, false);
        c.migrate_legacy_image_mode();
        assert_eq!(c.image_mode, Some(ImageMode::Halfblock));
    }

    #[test]
    fn migrate_legacy_image_mode_none_when_both_disabled() {
        let mut c = legacy_config(false, false);
        c.migrate_legacy_image_mode();
        assert_eq!(c.image_mode, Some(ImageMode::None));
    }

    #[test]
    fn migrate_legacy_image_mode_preserves_existing() {
        let mut c = Config {
            image_mode: Some(ImageMode::Native),
            inline_images: false,
            native_images: false,
            ..Config::default()
        };
        c.migrate_legacy_image_mode();
        assert_eq!(c.image_mode, Some(ImageMode::Native));
    }

    // Filesystem migrations are tested in db::tests::migrate_path_*.
    // The Config::load wiring is exercised by integration; the rename
    // semantics live in `db::migrate_path`.

    // --- proxy guard (#656: the old `--proxy` passthrough never existed in
    // signal-cli, so a set proxy must be a hard startup error, not a silent
    // unproxied connection) ---

    #[test]
    fn proxy_unset_passes_guard() {
        assert_eq!(Config::default().proxy_unsupported_error(), None);
    }

    #[test]
    fn proxy_set_is_a_hard_error_mentioning_the_field() {
        let c = Config {
            proxy: "https://signal-proxy.example.com".to_string(),
            ..Config::default()
        };
        let msg = c.proxy_unsupported_error().expect("set proxy must error");
        assert!(msg.contains("proxy"), "error must name the config field");
        assert!(
            msg.contains("not supported"),
            "error must say proxying is unsupported"
        );
        assert!(
            msg.to_lowercase().contains("not proxied") || msg.to_lowercase().contains("directly"),
            "error must warn that traffic would go out unproxied: {msg}"
        );
    }

    #[test]
    fn empty_proxy_is_not_serialized_into_saved_configs() {
        let toml = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(
            !toml.contains("proxy"),
            "fresh configs must not advertise the removed proxy field:\n{toml}"
        );
    }

    #[test]
    fn set_proxy_still_deserializes_so_the_guard_can_fire() {
        let c: Config = toml::from_str("proxy = \"https://p.example.com\"").unwrap();
        assert_eq!(c.proxy, "https://p.example.com");
    }

    #[test]
    fn a_config_with_an_explicit_theme_is_not_overridden_by_the_new_default() {
        // Guards the promise that switching default_theme() to "Omarchy"
        // cannot change any existing user's theme: serde's default only fires
        // when the key is absent, and save() always writes the key.
        let cfg: Config = toml::from_str("theme = \"Nord\"\n").unwrap();
        assert_eq!(cfg.theme, "Nord");
    }

    #[test]
    fn update_check_keys_default_when_absent() {
        let cfg: Config = toml::from_str("theme = \"Nord\"\n").unwrap();
        assert!(cfg.update_check);
        assert_eq!(cfg.install_method, InstallMethodSetting::Auto);
    }

    #[test]
    fn update_check_keys_parse() {
        let cfg: Config =
            toml::from_str("update_check = false\ninstall_method = \"brew\"\n").unwrap();
        assert!(!cfg.update_check);
        assert_eq!(cfg.install_method, InstallMethodSetting::Brew);
        for (raw, want) in [
            ("auto", InstallMethodSetting::Auto),
            ("cargo", InstallMethodSetting::Cargo),
            ("manual", InstallMethodSetting::Manual),
        ] {
            let cfg: Config = toml::from_str(&format!("install_method = \"{raw}\"\n")).unwrap();
            assert_eq!(cfg.install_method, want);
        }
        assert!(toml::from_str::<Config>("install_method = \"pacman\"\n").is_err());
    }

    #[test]
    fn a_config_without_a_theme_key_defaults_to_omarchy() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.theme, "Omarchy");
    }

    #[test]
    fn privacy_start_scrambled_is_opt_in() {
        assert!(!Config::default().privacy_start_scrambled);
        assert!(!Config::default().privacy_use_katakana);
        assert!(
            !toml::from_str::<Config>("")
                .unwrap()
                .privacy_start_scrambled
        );
        assert!(
            toml::from_str::<Config>("privacy_start_scrambled = true")
                .unwrap()
                .privacy_start_scrambled
        );
        assert!(
            toml::from_str::<Config>("privacy_use_katakana = true")
                .unwrap()
                .privacy_use_katakana
        );
    }

    // --- secrets.toml split (#719) ---

    fn write(path: &Path, contents: &str) {
        std::fs::write(path, contents).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn secrets_path_sits_next_to_the_default_config() {
        let p = Config::secrets_path_for(Path::new("/x/siggy/config.toml"));
        assert_eq!(p, Path::new("/x/siggy/secrets.toml"));
    }

    #[test]
    fn secrets_path_is_per_config_for_named_configs() {
        // Multi-account setups (#260) keep work.toml / personal.toml in the
        // same dir; they must not share one secrets file.
        let p = Config::secrets_path_for(Path::new("/x/siggy/work.toml"));
        assert_eq!(p, Path::new("/x/siggy/work.secrets.toml"));
    }

    #[test]
    fn account_is_loaded_from_secrets_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(&cfg_path, "theme = \"Nord\"\n");
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let c = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(c.account, "+15550001111");
        assert_eq!(c.theme, "Nord");
    }

    #[test]
    fn secrets_toml_loads_even_without_config_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let c = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(c.account, "+15550001111");
    }

    #[test]
    fn env_account_overrides_secrets_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let c = Config::load_from(&cfg_path, Some("+15559990000".into())).unwrap();
        assert_eq!(c.account, "+15559990000");
    }

    #[test]
    fn empty_env_account_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let c = Config::load_from(&cfg_path, Some("  ".into())).unwrap();
        assert_eq!(c.account, "+15550001111");
    }

    #[test]
    fn cli_account_beats_env_account() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let mut c = Config::load_from(&cfg_path, Some("+15559990000".into())).unwrap();
        c.apply_cli_account(Some("+15557770000".into()));
        assert_eq!(c.account, "+15557770000");
        c.apply_cli_account(None);
        assert_eq!(c.account, "+15557770000", "None must not reset the account");
    }

    #[test]
    fn save_writes_account_only_to_secrets_toml_with_0600() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut c = Config::default();
        c.set_linked_account("+15550001111".into());
        c.save_to(&cfg_path).unwrap();

        let cfg = read(&cfg_path);
        assert!(
            !cfg.contains("account"),
            "config.toml leaked account:\n{cfg}"
        );
        assert!(!cfg.contains("+1555"), "config.toml leaked number:\n{cfg}");
        let secrets_path = dir.path().join("secrets.toml");
        assert!(read(&secrets_path).contains("account = \"+15550001111\""));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&secrets_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let back = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(back.account, "+15550001111");
    }

    #[test]
    fn save_without_account_creates_no_secrets_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        Config::default().save_to(&cfg_path).unwrap();
        assert!(cfg_path.exists());
        assert!(!dir.path().join("secrets.toml").exists());
    }

    #[test]
    fn legacy_account_migrates_from_config_toml_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(&cfg_path, "account = \"+15550001111\"\ntheme = \"Nord\"\n");
        let c = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(c.account, "+15550001111");
        c.save_to(&cfg_path).unwrap();

        assert!(!read(&cfg_path).contains("account"));
        assert!(read(&dir.path().join("secrets.toml")).contains("+15550001111"));
        let back = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(back.account, "+15550001111");
        assert_eq!(back.theme, "Nord");
    }

    #[test]
    fn secrets_toml_wins_over_a_differing_legacy_account() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let secrets_path = dir.path().join("secrets.toml");
        write(&cfg_path, "account = \"+15550002222\"\n");
        write(&secrets_path, "account = \"+15550001111\"\n");
        let c = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(c.account, "+15550001111");
        c.save_to(&cfg_path).unwrap();
        assert!(!read(&cfg_path).contains("account"));
        assert!(!read(&secrets_path).contains("+15550002222"));
        assert!(read(&secrets_path).contains("+15550001111"));
    }

    #[test]
    fn env_only_account_is_not_persisted_by_save() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let c = Config::load_from(&cfg_path, Some("+15559990000".into())).unwrap();
        c.save_to(&cfg_path).unwrap();
        assert!(!dir.path().join("secrets.toml").exists());
        assert!(!read(&cfg_path).contains("+1555"));
    }

    #[test]
    fn cli_or_env_account_leaves_existing_secrets_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let secrets_path = dir.path().join("secrets.toml");
        write(&secrets_path, "account = \"+15550001111\"\n");
        let mut c = Config::load_from(&cfg_path, Some("+15559990000".into())).unwrap();
        c.apply_cli_account(Some("+15557770000".into()));
        c.save_to(&cfg_path).unwrap();
        assert_eq!(read(&secrets_path), "account = \"+15550001111\"\n");
        assert!(!read(&cfg_path).contains("+1555"));
    }

    #[test]
    fn linked_account_is_persisted_even_with_an_env_override() {
        // The setup wizard links an account and must persist it.
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        let mut c = Config::load_from(&cfg_path, Some("+15559990000".into())).unwrap();
        c.set_linked_account("+15550001111".into());
        c.save_to(&cfg_path).unwrap();
        assert!(read(&dir.path().join("secrets.toml")).contains("+15550001111"));
    }

    // --- save() honours the loaded path, i.e. `-c` (#754) ---
    //
    // Every test that calls save() first asserts save_target(), so a
    // regression panics before anything can be written to the real
    // default config.

    #[test]
    fn named_config_saves_to_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work.toml");
        let sibling = dir.path().join("config.toml");
        write(&work, "theme = \"Nord\"\n");
        write(&sibling, "theme = \"Dracula\"\n");

        let mut c = Config::load_from(&work, None).unwrap();
        assert_eq!(c.save_target(), work);
        assert_ne!(c.save_target(), Config::default_config_path());
        c.theme = "Gruvbox".into();
        c.save().unwrap();

        assert!(read(&work).contains("Gruvbox"));
        assert_eq!(read(&sibling), "theme = \"Dracula\"\n");
    }

    #[test]
    fn named_config_legacy_account_migrates_to_its_own_secrets_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work.toml");
        let sibling = dir.path().join("config.toml");
        let sibling_secrets = dir.path().join("secrets.toml");
        write(&work, "account = \"+15550001111\"\ntheme = \"Nord\"\n");
        write(&sibling, "theme = \"Dracula\"\n");
        write(&sibling_secrets, "account = \"+15550002222\"\n");

        let c = Config::load_from(&work, None).unwrap();
        assert_eq!(c.save_target(), work);
        c.save().unwrap();

        assert!(!read(&work).contains("account"));
        assert!(read(&dir.path().join("work.secrets.toml")).contains("+15550001111"));
        assert_eq!(read(&sibling), "theme = \"Dracula\"\n");
        assert_eq!(read(&sibling_secrets), "account = \"+15550002222\"\n");
        let back = Config::load_from(&work, None).unwrap();
        assert_eq!(back.account, "+15550001111");
        assert_eq!(back.theme, "Nord");
    }

    #[test]
    fn a_clone_saves_to_the_originals_path() {
        // The setup wizard saves a clone (`working_config`) of the config
        // main loaded.
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work.toml");
        let original = Config::load_from(&work, None).unwrap();
        let mut working = original.clone();
        assert_eq!(working.save_target(), work);
        working.set_linked_account("+15550001111".into());
        working.save().unwrap();
        assert!(work.exists());
        assert!(read(&dir.path().join("work.secrets.toml")).contains("+15550001111"));
        assert!(!dir.path().join("config.toml").exists());
        assert!(!dir.path().join("secrets.toml").exists());
    }

    #[test]
    fn default_config_still_targets_the_default_path() {
        // Guard: a Config that was never loaded keeps saving to the default.
        assert_eq!(
            Config::default().save_target(),
            Config::default_config_path()
        );
    }

    #[test]
    fn save_creates_a_named_config_that_does_not_exist_yet() {
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("accounts").join("new.toml");
        let c = Config::load_from(&fresh, None).unwrap();
        assert_eq!(c.save_target(), fresh);
        c.save().unwrap();
        assert!(fresh.exists());
        assert!(!dir.path().join("accounts").join("config.toml").exists());
    }

    #[test]
    fn old_config_without_secrets_toml_loads_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        write(
            &cfg_path,
            "account = \"+15550001111\"\nsignal_cli_path = \"/opt/signal-cli/bin/signal-cli\"\n\
             download_dir = \"/srv/dl\"\ntheme = \"Nord\"\nsidebar_width = 30\n",
        );
        let c = Config::load_from(&cfg_path, None).unwrap();
        assert_eq!(c.account, "+15550001111");
        assert_eq!(c.signal_cli_path, "/opt/signal-cli/bin/signal-cli");
        assert_eq!(c.download_dir, PathBuf::from("/srv/dl"));
        assert_eq!(c.theme, "Nord");
        assert_eq!(c.sidebar_width, 30);
        assert!(
            !dir.path().join("secrets.toml").exists(),
            "load must not write"
        );
    }

    #[test]
    fn named_configs_keep_separate_accounts() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("secrets.toml"),
            "account = \"+15550001111\"\n",
        );
        let work = dir.path().join("work.toml");
        write(&work, "account = \"+15552220000\"\n");
        let c = Config::load_from(&work, None).unwrap();
        assert_eq!(c.account, "+15552220000");
        c.save_to(&work).unwrap();
        assert!(read(&dir.path().join("work.secrets.toml")).contains("+15552220000"));
        assert!(read(&dir.path().join("secrets.toml")).contains("+15550001111"));
    }

    // --- home-dir leak (#719) ---

    #[test]
    fn default_download_dir_is_not_serialized() {
        let toml = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!toml.contains("download_dir"), "{toml}");
        if let Some(home) = dirs::home_dir() {
            assert!(
                !toml.contains(&*home.to_string_lossy()),
                "default config leaked the home dir:\n{toml}"
            );
        }
    }

    #[test]
    fn collapse_and_expand_home_are_inverse() {
        let home = Path::new("/home/alice");
        assert_eq!(
            collapse_home(Path::new("/home/alice/dl/sig"), Some(home)),
            Some("~/dl/sig".to_string())
        );
        assert_eq!(
            collapse_home(Path::new("/home/alice"), Some(home)),
            Some("~".into())
        );
        assert_eq!(
            collapse_home(Path::new("/home/alicex/dl"), Some(home)),
            None
        );
        assert_eq!(collapse_home(Path::new("/srv/dl"), Some(home)), None);
        assert_eq!(collapse_home(Path::new("signal-cli"), Some(home)), None);
        assert_eq!(collapse_home(Path::new("/home/alice/x"), None), None);

        // Compare as paths: on Windows the joined separator is `\`.
        assert_eq!(
            Path::new(&expand_home("~/dl/sig", Some(home))),
            Path::new("/home/alice/dl/sig")
        );
        assert_eq!(Path::new(&expand_home("~", Some(home))), home);
        assert_eq!(expand_home("~bob/x", Some(home)), "~bob/x");
        assert_eq!(expand_home("/srv/dl", Some(home)), "/srv/dl");
        assert_eq!(expand_home("signal-cli", Some(home)), "signal-cli");
        assert_eq!(expand_home("~/x", None), "~/x");
    }

    #[test]
    fn home_relative_paths_round_trip_as_tilde() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let c = Config {
            download_dir: home.join("Downloads").join("signal"),
            signal_cli_path: home
                .join(".local")
                .join("bin")
                .join("signal-cli")
                .to_string_lossy()
                .into_owned(),
            ..Config::default()
        };
        let toml = toml::to_string_pretty(&c).unwrap();
        assert!(
            toml.contains("download_dir = \"~/Downloads/signal\""),
            "{toml}"
        );
        assert!(
            toml.contains("signal_cli_path = \"~/.local/bin/signal-cli\""),
            "{toml}"
        );
        assert!(!toml.contains(&*home.to_string_lossy()), "{toml}");

        let back: Config = toml::from_str(&toml).unwrap();
        assert_eq!(back.download_dir, c.download_dir);
        assert_eq!(back.signal_cli_path, c.signal_cli_path);
    }

    #[test]
    fn tilde_paths_in_config_load_absolute() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let c: Config =
            toml::from_str("download_dir = \"~/dl\"\nsignal_cli_path = \"~/bin/signal-cli\"\n")
                .unwrap();
        assert_eq!(c.download_dir, home.join("dl"));
        assert_eq!(
            PathBuf::from(&c.signal_cli_path),
            home.join("bin").join("signal-cli")
        );
    }
}
