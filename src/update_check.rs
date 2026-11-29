//! Manual "Check for updates" (#753, Phase 1).
//!
//! Nothing here runs unless the user asks: the About overlay's `u` key and
//! the `/update` command are the only callers of [`UpdateCheckState::start`].
//! There is no startup check, no timer, and no cached "check later".
//!
//! One request is sent per check: `GET` [`RELEASES_LATEST_URL`] with only the
//! headers in [`REQUEST_HEADERS`], identical for every user. The fetcher
//! takes no arguments, so it cannot carry the detected install method or
//! anything else about the user.
//!
//! Install-method detection is local only (the running binary's resolved
//! path, plus `$CARGO_HOME/.crates2.json` for cargo installs) and never
//! spawns a process. The rules live in the pure [`detect_install_method`];
//! [`detect_local`] does the filesystem/env lookups around it.
//!
//! Like `/preview` (see `crate::preview`), the check runs on a background
//! thread and reports over an mpsc channel that the main loop drains
//! (`App::poll_update_check`).

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use crate::config::InstallMethodSetting;

/// The only URL the update check ever requests.
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/johnsideserf/siggy/releases/latest";

/// The complete set of headers the update check sets. Every user's request
/// looks the same: no install method, no OS details beyond ureq's defaults.
pub const REQUEST_HEADERS: &[(&str, &str)] = &[
    ("User-Agent", concat!("siggy/", env!("CARGO_PKG_VERSION"))),
    ("Accept", "application/vnd.github+json"),
];

/// Cap on the release JSON (bytes). The real body is a few KB.
const MAX_BODY_BYTES: u64 = 1024 * 1024;

// --- Install method --------------------------------------------------------

/// How this siggy binary was (probably) installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMethod {
    Homebrew,
    Cargo,
    SystemPackage,
    InstallScript,
    WindowsInstaller,
    Unknown,
}

/// What to tell the user to run (or do) to upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeHint {
    /// A shell command; the About overlay can copy it to the clipboard.
    Command(&'static str),
    /// Prose only, no single command to run.
    Note(&'static str),
}

impl UpgradeHint {
    pub fn text(self) -> &'static str {
        match self {
            UpgradeHint::Command(s) | UpgradeHint::Note(s) => s,
        }
    }
}

impl InstallMethod {
    /// Short user-facing name.
    pub fn label(self) -> &'static str {
        match self {
            InstallMethod::Homebrew => "Homebrew",
            InstallMethod::Cargo => "cargo install",
            InstallMethod::SystemPackage => "system package",
            InstallMethod::InstallScript => "install.sh",
            InstallMethod::WindowsInstaller => "install.ps1",
            InstallMethod::Unknown => "unknown",
        }
    }

    /// Upgrade command or hint. Commands are taken from README.md.
    pub fn upgrade_hint(self) -> UpgradeHint {
        match self {
            InstallMethod::Homebrew => UpgradeHint::Command("brew upgrade siggy"),
            InstallMethod::Cargo => UpgradeHint::Command("cargo install siggy --locked"),
            InstallMethod::SystemPackage => UpgradeHint::Note(
                "Managed by your system package manager (e.g. AUR siggy-bin), update it there",
            ),
            InstallMethod::InstallScript => UpgradeHint::Command(
                "curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash",
            ),
            InstallMethod::WindowsInstaller => UpgradeHint::Command(
                "irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex",
            ),
            InstallMethod::Unknown => UpgradeHint::Note(
                "Download from the release page, or see the install options at https://github.com/johnsideserf/siggy#install",
            ),
        }
    }
}

/// Result of install-method detection, with the evidence for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub method: InstallMethod,
    /// Human-readable evidence, e.g. "binary at /opt/homebrew/Cellar/...".
    pub reason: String,
}

/// Path as a `/`-separated string so the rules work for Windows paths too.
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    // Canonicalized Windows paths carry a verbatim `\\?\` prefix.
    let s = s.strip_prefix("//?/").map(str::to_string).unwrap_or(s);
    s.trim_end_matches('/').to_string()
}

/// Directory part of a normalized path (everything before the last `/`).
fn parent_of(normalized: &str) -> &str {
    normalized.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Does `.crates2.json` record an install of the `siggy` crate?
fn crates2_lists_siggy(json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    value
        .get("installs")
        .and_then(|v| v.as_object())
        .is_some_and(|installs| {
            // Keys look like "siggy 1.15.1 (registry+https://...)".
            installs
                .keys()
                .any(|k| k.split_whitespace().next() == Some("siggy"))
        })
}

/// Classify the running binary's install method from its resolved path.
///
/// Pure: the caller resolves `current_exe`, looks up `$CARGO_HOME` / home and
/// reads `.crates2.json` (see [`detect_local`]). `cargo_home` falls back to
/// `<home>/.cargo` when `None`. Never shells out.
pub fn detect_install_method(
    exe: &Path,
    cargo_home: Option<&Path>,
    home: Option<&Path>,
    crates2_json: Option<&str>,
) -> Detection {
    let exe_s = norm(exe);
    let dir = parent_of(&exe_s);
    let at = format!("binary at {}", exe.display());
    let detection = |method, reason: String| Detection { method, reason };

    if exe_s.contains("/Cellar/siggy/") {
        return detection(InstallMethod::Homebrew, at);
    }

    let cargo_home = cargo_home
        .map(Path::to_path_buf)
        .or_else(|| home.map(|h| h.join(".cargo")));
    if let Some(cargo_home) = &cargo_home
        && dir == format!("{}/bin", norm(cargo_home))
    {
        return if crates2_json.is_some_and(crates2_lists_siggy) {
            detection(
                InstallMethod::Cargo,
                format!(
                    "{at}, listed in {}",
                    cargo_home.join(".crates2.json").display()
                ),
            )
        } else {
            detection(
                InstallMethod::Unknown,
                format!(
                    "{at} is in cargo's bin dir, but siggy is not listed in {}",
                    cargo_home.join(".crates2.json").display()
                ),
            )
        };
    }

    if dir == "/usr/bin" || dir == "/usr/local/bin" {
        return detection(InstallMethod::SystemPackage, at);
    }

    if let Some(home) = home
        && dir == format!("{}/.local/bin", norm(home))
    {
        return detection(
            InstallMethod::InstallScript,
            format!("{at}; a best guess, ~/.local/bin is also used for manual installs"),
        );
    }

    if exe_s
        .to_ascii_lowercase()
        .ends_with("/appdata/local/siggy/siggy.exe")
    {
        return detection(InstallMethod::WindowsInstaller, at);
    }

    detection(InstallMethod::Unknown, at)
}

/// Gather the local facts and run [`detect_install_method`]. Reads only the
/// running binary's path, `$CARGO_HOME` / home, and `.crates2.json`.
pub fn detect_local() -> Detection {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return Detection {
                method: InstallMethod::Unknown,
                reason: format!("couldn't locate the running binary: {e}"),
            };
        }
    };
    let canon = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let exe = canon(exe);
    let home = dirs::home_dir().map(canon);
    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".cargo")))
        .map(canon);
    let crates2 = cargo_home
        .as_ref()
        .and_then(|c| std::fs::read_to_string(c.join(".crates2.json")).ok());
    detect_install_method(
        &exe,
        cargo_home.as_deref(),
        home.as_deref(),
        crates2.as_deref(),
    )
}

/// Apply the `install_method` config: `auto` runs `detect`, anything else
/// skips detection entirely. Returns the method and the line explaining it.
pub fn resolve_install_method(
    setting: InstallMethodSetting,
    detect: impl FnOnce() -> Detection,
) -> (InstallMethod, String) {
    let configured =
        |method, name: &str| (method, format!("install_method set in config (\"{name}\")"));
    match setting {
        InstallMethodSetting::Auto => {
            let d = detect();
            let line = if d.method == InstallMethod::Unknown {
                format!("Couldn't detect your install method ({})", d.reason)
            } else {
                format!("Detected: {} ({})", d.method.label(), d.reason)
            };
            (d.method, line)
        }
        InstallMethodSetting::Brew => configured(InstallMethod::Homebrew, "brew"),
        InstallMethodSetting::Cargo => configured(InstallMethod::Cargo, "cargo"),
        InstallMethodSetting::Manual => configured(InstallMethod::Unknown, "manual"),
    }
}

// --- Versions --------------------------------------------------------------

/// `X.Y.Z` with an optional `-pre` suffix (build metadata `+...` ignored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

/// Parse `vX.Y.Z` / `X.Y.Z` / `X.Y.Z-pre`. `None` for anything else.
pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.trim();
    let s = s
        .strip_prefix('v')
        .or_else(|| s.strip_prefix('V'))
        .unwrap_or(s);
    let s = s.split('+').next()?;
    let (core, pre) = match s.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre.to_string())),
        Some(_) => return None,
        None => (s, None),
    };
    let mut parts = core.split('.');
    let mut num = || -> Option<u64> {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        p.parse().ok()
    };
    let (major, minor, patch) = (num()?, num()?, num()?);
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
        pre,
    })
}

/// semver-style pre-release ordering: dot-separated identifiers, numeric ones
/// compared as numbers and ranked below alphanumeric ones.
fn cmp_pre(a: &str, b: &str) -> Ordering {
    let mut ai = a.split('.');
    let mut bi = b.split('.');
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A release beats its own pre-releases.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_pre(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "v{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

// --- Release JSON ----------------------------------------------------------

/// The two fields we use from GitHub's `releases/latest` response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag_name: String,
    pub html_url: String,
}

/// Parse a `releases/latest` body. Errors name the missing/bad field.
pub fn parse_release(json: &str) -> Result<Release, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("response is not valid JSON: {e}"))?;
    let field = |name: &str| -> Result<String, String> {
        value
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("response has no {name}"))
    };
    Ok(Release {
        tag_name: field("tag_name")?,
        html_url: field("html_url")?,
    })
}

// --- Fetching --------------------------------------------------------------

/// Why the fetch failed, mapped to a one-line message by [`FetchError::message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// DNS / connect / timeout / IO: most likely offline.
    Offline(String),
    /// HTTP 403 or 429 from GitHub's API.
    RateLimited,
    /// Any other non-2xx status.
    Status(u16),
    Other(String),
}

impl FetchError {
    pub fn message(&self) -> String {
        match self {
            FetchError::Offline(e) => {
                format!("Update check failed: couldn't reach GitHub, are you offline? ({e})")
            }
            FetchError::RateLimited => {
                "Update check failed: GitHub rate limit reached, try again later".to_string()
            }
            FetchError::Status(code) => format!("Update check failed: GitHub returned HTTP {code}"),
            FetchError::Other(e) => format!("Update check failed: {e}"),
        }
    }

    fn from_ureq(e: ureq::Error) -> Self {
        match e {
            ureq::Error::StatusCode(403 | 429) => FetchError::RateLimited,
            ureq::Error::StatusCode(code) => FetchError::Status(code),
            ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(_)
            | ureq::Error::Io(_) => FetchError::Offline(e.to_string()),
            other => FetchError::Other(other.to_string()),
        }
    }
}

/// Returns the raw `releases/latest` body. Injectable so tests never touch
/// the network; it takes no arguments, so nothing about the user can leak
/// into the request.
pub type Fetcher = Arc<dyn Fn() -> Result<String, FetchError> + Send + Sync>;

/// The real fetcher: one GET to [`RELEASES_LATEST_URL`].
pub fn github_fetcher() -> Fetcher {
    Arc::new(fetch_latest_release)
}

fn fetch_latest_release() -> Result<String, FetchError> {
    let mut request = crate::preview::agent().get(RELEASES_LATEST_URL);
    for (name, value) in REQUEST_HEADERS {
        request = request.header(*name, *value);
    }
    let mut response = request.call().map_err(FetchError::from_ureq)?;
    response
        .body_mut()
        .with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_string()
        .map_err(|e| FetchError::Other(format!("couldn't read GitHub's response: {e}")))
}

// --- Check -----------------------------------------------------------------

/// Outcome of a successful check, everything the About overlay shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateReport {
    pub current: Version,
    pub latest: Version,
    pub release_url: String,
    pub method: InstallMethod,
    /// "Detected: Homebrew (binary at ...)" or "install_method set in config (...)".
    pub detection_line: String,
}

impl UpdateReport {
    pub fn update_available(&self) -> bool {
        self.latest > self.current
    }

    /// "You're up to date (vX)" or "vY available (you have vX)".
    pub fn headline(&self) -> String {
        if self.update_available() {
            format!("{} available (you have {})", self.latest, self.current)
        } else {
            format!("You're up to date ({})", self.current)
        }
    }

    pub fn upgrade_hint(&self) -> UpgradeHint {
        self.method.upgrade_hint()
    }

    /// What the About overlay's copy key puts on the clipboard: the upgrade
    /// command, or the release URL when there is no single command.
    pub fn copy_text(&self) -> &str {
        match self.upgrade_hint() {
            UpgradeHint::Command(cmd) => cmd,
            UpgradeHint::Note(_) => &self.release_url,
        }
    }
}

/// Run one check: fetch, parse, compare, then resolve the install method.
/// Errors are complete one-line status messages.
pub fn run_check(
    fetcher: &Fetcher,
    setting: InstallMethodSetting,
    current_version: &str,
    detect: impl FnOnce() -> Detection,
) -> Result<UpdateReport, String> {
    let current = parse_version(current_version)
        .ok_or_else(|| format!("Update check failed: can't parse own version {current_version}"))?;
    let body = fetcher().map_err(|e| e.message())?;
    let bad =
        |detail: String| format!("Update check failed: unexpected response from GitHub ({detail})");
    let release = parse_release(&body).map_err(bad)?;
    let latest = parse_version(&release.tag_name)
        .ok_or_else(|| bad(format!("unrecognised tag {}", release.tag_name)))?;
    let (method, detection_line) = resolve_install_method(setting, detect);
    Ok(UpdateReport {
        current,
        latest,
        release_url: release.html_url,
        method,
        detection_line,
    })
}

/// Run [`run_check`] on a background thread; poll the receiver with
/// `try_recv` from the main loop.
pub fn spawn_check(
    fetcher: Fetcher,
    setting: InstallMethodSetting,
) -> mpsc::Receiver<Result<UpdateReport, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_check(
            &fetcher,
            setting,
            env!("CARGO_PKG_VERSION"),
            detect_local,
        ));
    });
    rx
}

// --- App-side state ----------------------------------------------------------

/// Update-check sub-state (lives in `MediaState`, beside the `/preview`
/// fetch, to keep the `App` field-count ratchet flat).
pub struct UpdateCheckState {
    /// `update_check` config: false hides the action everywhere.
    pub enabled: bool,
    /// `install_method` config: anything but `auto` skips detection.
    pub install_method: InstallMethodSetting,
    /// The network call. Only [`UpdateCheckState::start`] invokes it.
    pub fetcher: Fetcher,
    /// In-flight check (`Some` while checking).
    pub rx: Option<mpsc::Receiver<Result<UpdateReport, String>>>,
    /// Last finished check, shown in the About overlay.
    pub result: Option<Result<UpdateReport, String>>,
}

impl Default for UpdateCheckState {
    fn default() -> Self {
        Self {
            enabled: true,
            install_method: InstallMethodSetting::Auto,
            fetcher: github_fetcher(),
            rx: None,
            result: None,
        }
    }
}

/// Status line when `update_check = false`.
pub const DISABLED_MESSAGE: &str = "Update check is disabled (update_check = false in config)";
/// Status line while a check runs.
pub const CHECKING_MESSAGE: &str = "Checking for updates\u{2026}";

impl UpdateCheckState {
    pub fn is_checking(&self) -> bool {
        self.rx.is_some()
    }

    /// Start a check. Returns the status line to show.
    pub fn start(&mut self) -> String {
        if !self.enabled {
            return DISABLED_MESSAGE.to_string();
        }
        if !self.is_checking() {
            self.result = None;
            self.rx = Some(spawn_check(self.fetcher.clone(), self.install_method));
        }
        CHECKING_MESSAGE.to_string()
    }

    /// Drain a finished check. Returns the status line when one landed.
    pub fn poll(&mut self) -> Option<String> {
        let rx = self.rx.as_ref()?;
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Update check failed: check thread died".to_string())
            }
        };
        self.rx = None;
        let status = match &result {
            Ok(report) => report.headline(),
            Err(e) => e.clone(),
        };
        self.result = Some(result);
        Some(status)
    }

    /// Text for the copy key, when a successful check is showing.
    pub fn copy_text(&self) -> Option<&str> {
        match &self.result {
            Some(Ok(report)) => Some(report.copy_text()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn detect(
        exe: &str,
        cargo_home: Option<&str>,
        home: Option<&str>,
        crates2: Option<&str>,
    ) -> Detection {
        detect_install_method(
            Path::new(exe),
            cargo_home.map(Path::new),
            home.map(Path::new),
            crates2,
        )
    }

    const CRATES2_WITH_SIGGY: &str = r#"{"installs":{
        "ripgrep 14.1.0 (registry+https://github.com/rust-lang/crates.io-index)":{},
        "siggy 1.15.1 (registry+https://github.com/rust-lang/crates.io-index)":{"bins":["siggy"]}
    }}"#;
    const CRATES2_WITHOUT_SIGGY: &str = r#"{"installs":{
        "siggy-extra 0.1.0 (registry+https://github.com/rust-lang/crates.io-index)":{}
    }}"#;

    #[rstest]
    #[case("/opt/homebrew/Cellar/siggy/1.15.1/bin/siggy")]
    #[case("/home/linuxbrew/.linuxbrew/Cellar/siggy/1.15.1/bin/siggy")]
    #[case("/usr/local/Cellar/siggy/1.15.1/bin/siggy")]
    fn detects_homebrew_cellar(#[case] exe: &str) {
        let d = detect(exe, None, Some("/home/alice"), None);
        assert_eq!(d.method, InstallMethod::Homebrew);
        assert_eq!(d.reason, format!("binary at {exe}"));
    }

    #[test]
    fn detects_cargo_when_listed_in_crates2() {
        let d = detect(
            "/home/alice/.cargo/bin/siggy",
            Some("/home/alice/.cargo"),
            Some("/home/alice"),
            Some(CRATES2_WITH_SIGGY),
        );
        assert_eq!(d.method, InstallMethod::Cargo);
        assert!(
            d.reason.contains("/home/alice/.cargo/bin/siggy"),
            "{}",
            d.reason
        );
        assert!(d.reason.contains(".crates2.json"), "{}", d.reason);
    }

    #[test]
    fn cargo_home_defaults_to_home_dot_cargo() {
        let d = detect(
            "/home/alice/.cargo/bin/siggy",
            None,
            Some("/home/alice"),
            Some(CRATES2_WITH_SIGGY),
        );
        assert_eq!(d.method, InstallMethod::Cargo);
    }

    #[test]
    fn custom_cargo_home_is_honoured() {
        let d = detect(
            "/opt/rust/cargo/bin/siggy",
            Some("/opt/rust/cargo"),
            Some("/home/alice"),
            Some(CRATES2_WITH_SIGGY),
        );
        assert_eq!(d.method, InstallMethod::Cargo);
    }

    #[rstest]
    #[case(Some(CRATES2_WITHOUT_SIGGY))]
    #[case(Some("not json"))]
    #[case(None)]
    fn cargo_bin_not_listed_is_unknown_with_reason(#[case] crates2: Option<&str>) {
        let d = detect(
            "/home/alice/.cargo/bin/siggy",
            Some("/home/alice/.cargo"),
            Some("/home/alice"),
            crates2,
        );
        assert_eq!(d.method, InstallMethod::Unknown);
        assert!(d.reason.contains("not listed"), "{}", d.reason);
    }

    #[rstest]
    #[case("/usr/bin/siggy")]
    #[case("/usr/local/bin/siggy")]
    fn detects_system_package(#[case] exe: &str) {
        let d = detect(exe, None, Some("/home/alice"), None);
        assert_eq!(d.method, InstallMethod::SystemPackage);
        assert_eq!(d.reason, format!("binary at {exe}"));
    }

    #[test]
    fn local_bin_is_install_script_best_guess() {
        let d = detect(
            "/home/alice/.local/bin/siggy",
            None,
            Some("/home/alice"),
            None,
        );
        assert_eq!(d.method, InstallMethod::InstallScript);
        assert!(d.reason.contains("best guess"), "{}", d.reason);
    }

    #[rstest]
    #[case(r"C:\Users\alice\AppData\Local\siggy\siggy.exe")]
    #[case(r"\\?\C:\Users\alice\AppData\Local\siggy\siggy.exe")]
    fn detects_windows_installer(#[case] exe: &str) {
        let d = detect(exe, None, Some(r"C:\Users\alice"), None);
        assert_eq!(d.method, InstallMethod::WindowsInstaller);
    }

    #[test]
    fn windows_cargo_bin_is_detected() {
        let d = detect(
            r"C:\Users\alice\.cargo\bin\siggy.exe",
            Some(r"C:\Users\alice\.cargo"),
            Some(r"C:\Users\alice"),
            Some(CRATES2_WITH_SIGGY),
        );
        assert_eq!(d.method, InstallMethod::Cargo);
    }

    #[rstest]
    #[case("/opt/siggy/siggy")]
    #[case("/home/alice/src/siggy/target/release/siggy")]
    #[case("/usr/bin/sub/siggy")]
    fn unknown_paths(#[case] exe: &str) {
        let d = detect(exe, None, Some("/home/alice"), None);
        assert_eq!(d.method, InstallMethod::Unknown);
        assert_eq!(d.reason, format!("binary at {exe}"));
    }

    #[rstest]
    #[case(InstallMethodSetting::Brew, InstallMethod::Homebrew)]
    #[case(InstallMethodSetting::Cargo, InstallMethod::Cargo)]
    #[case(InstallMethodSetting::Manual, InstallMethod::Unknown)]
    fn config_override_skips_detection(
        #[case] setting: InstallMethodSetting,
        #[case] expected: InstallMethod,
    ) {
        let (method, line) = resolve_install_method(setting, || {
            panic!("detection must not run when install_method is set")
        });
        assert_eq!(method, expected);
        assert!(line.starts_with("install_method set in config"), "{line}");
    }

    #[test]
    fn auto_runs_detection_and_explains_it() {
        let (method, line) = resolve_install_method(InstallMethodSetting::Auto, || Detection {
            method: InstallMethod::Homebrew,
            reason: "binary at /opt/homebrew/Cellar/siggy/1.15.1/bin/siggy".into(),
        });
        assert_eq!(method, InstallMethod::Homebrew);
        assert_eq!(
            line,
            "Detected: Homebrew (binary at /opt/homebrew/Cellar/siggy/1.15.1/bin/siggy)"
        );

        let (method, line) = resolve_install_method(InstallMethodSetting::Auto, || Detection {
            method: InstallMethod::Unknown,
            reason: "binary at /opt/x".into(),
        });
        assert_eq!(method, InstallMethod::Unknown);
        assert!(
            line.starts_with("Couldn't detect your install method"),
            "{line}"
        );
    }

    #[test]
    fn upgrade_hints_match_readme() {
        let readme = include_str!("../README.md");
        for method in [
            InstallMethod::InstallScript,
            InstallMethod::WindowsInstaller,
        ] {
            let UpgradeHint::Command(cmd) = method.upgrade_hint() else {
                panic!("{method:?} should have a command");
            };
            assert!(readme.contains(cmd), "README lacks {cmd}");
        }
        assert!(readme.contains("brew install siggy"));
        assert!(readme.contains("cargo install siggy"));
        assert!(readme.contains("## Install"));
        assert!(matches!(
            InstallMethod::SystemPackage.upgrade_hint(),
            UpgradeHint::Note(_)
        ));
        assert!(matches!(
            InstallMethod::Unknown.upgrade_hint(),
            UpgradeHint::Note(_)
        ));
    }

    // --- versions ---

    fn v(s: &str) -> Version {
        parse_version(s).unwrap_or_else(|| panic!("parse {s}"))
    }

    #[test]
    fn parses_with_and_without_v_prefix() {
        assert_eq!(v("v1.15.1"), v("1.15.1"));
        assert_eq!(
            v("1.2.3-rc.1"),
            Version {
                major: 1,
                minor: 2,
                patch: 3,
                pre: Some("rc.1".into())
            }
        );
        assert_eq!(v("1.2.3+build5"), v("1.2.3"));
        assert_eq!(v("v1.2.3").to_string(), "v1.2.3");
        assert_eq!(v("1.2.3-beta").to_string(), "v1.2.3-beta");
    }

    #[rstest]
    #[case("")]
    #[case("v")]
    #[case("1.2")]
    #[case("1.2.3.4")]
    #[case("1.2.x")]
    #[case("1.2.3-")]
    #[case("latest")]
    #[case("1.-2.3")]
    fn rejects_bad_versions(#[case] s: &str) {
        assert_eq!(parse_version(s), None, "{s}");
    }

    #[rstest]
    #[case("1.15.1", "1.16.0")]
    #[case("1.15.1", "1.15.2")]
    #[case("1.9.9", "1.10.0")]
    #[case("0.9.0", "1.0.0")]
    #[case("1.16.0-rc.1", "1.16.0")]
    #[case("1.16.0-alpha", "1.16.0-beta")]
    #[case("1.16.0-rc.2", "1.16.0-rc.10")]
    #[case("1.16.0-rc.1", "1.16.0-rc.1.1")]
    #[case("1.16.0-1", "1.16.0-alpha")]
    #[case("1.15.1", "1.16.0-rc.1")]
    fn ordering(#[case] older: &str, #[case] newer: &str) {
        assert!(v(older) < v(newer), "{older} < {newer}");
        assert!(v(newer) > v(older), "{newer} > {older}");
    }

    #[test]
    fn equal_versions() {
        assert_eq!(v("v1.2.3").cmp(&v("1.2.3")), Ordering::Equal);
        assert_eq!(v("1.2.3-rc.1").cmp(&v("v1.2.3-rc.1")), Ordering::Equal);
    }

    // --- release JSON ---

    #[test]
    fn parses_release_json() {
        let r = parse_release(
            r#"{"tag_name":"v1.16.0","html_url":"https://github.com/johnsideserf/siggy/releases/tag/v1.16.0","name":"x","assets":[]}"#,
        )
        .unwrap();
        assert_eq!(r.tag_name, "v1.16.0");
        assert_eq!(
            r.html_url,
            "https://github.com/johnsideserf/siggy/releases/tag/v1.16.0"
        );
    }

    #[rstest]
    #[case(r#"{"html_url":"https://x"}"#, "tag_name")]
    #[case(r#"{"tag_name":"v1.0.0"}"#, "html_url")]
    #[case(r#"{"tag_name":"","html_url":"https://x"}"#, "tag_name")]
    #[case(r#"{"tag_name":5,"html_url":"https://x"}"#, "tag_name")]
    #[case("<html>nope</html>", "not valid JSON")]
    #[case("", "not valid JSON")]
    fn release_json_errors(#[case] body: &str, #[case] needle: &str) {
        let err = parse_release(body).unwrap_err();
        assert!(err.contains(needle), "{err}");
    }

    // --- run_check with fake fetchers (no network) ---

    fn fake(result: Result<&'static str, FetchError>) -> Fetcher {
        Arc::new(move || result.clone().map(str::to_string))
    }

    const NEWER: &str = r#"{"tag_name":"v9.0.0","html_url":"https://github.com/johnsideserf/siggy/releases/tag/v9.0.0"}"#;

    #[test]
    fn run_check_reports_newer_release() {
        let report = run_check(
            &fake(Ok(NEWER)),
            InstallMethodSetting::Brew,
            "1.15.1",
            || unreachable!(),
        )
        .unwrap();
        assert!(report.update_available());
        assert_eq!(report.headline(), "v9.0.0 available (you have v1.15.1)");
        assert_eq!(report.copy_text(), "brew upgrade siggy");
    }

    #[test]
    fn run_check_up_to_date_and_ahead() {
        let same = r#"{"tag_name":"v1.15.1","html_url":"https://x/v1.15.1"}"#;
        let report = run_check(
            &fake(Ok(same)),
            InstallMethodSetting::Manual,
            "1.15.1",
            || unreachable!(),
        )
        .unwrap();
        assert!(!report.update_available());
        assert_eq!(report.headline(), "You're up to date (v1.15.1)");
        // No single command for manual installs: copy the release URL.
        assert_eq!(report.copy_text(), "https://x/v1.15.1");

        // A local pre-release ahead of the latest release is not "behind".
        let report = run_check(
            &fake(Ok(same)),
            InstallMethodSetting::Cargo,
            "1.16.0-rc.1",
            || unreachable!(),
        )
        .unwrap();
        assert!(!report.update_available());
    }

    #[rstest]
    #[case(Err(FetchError::RateLimited), "rate limit")]
    #[case(Err(FetchError::Offline("dns".into())), "offline")]
    #[case(Err(FetchError::Status(500)), "HTTP 500")]
    #[case(Ok("{oops"), "unexpected response")]
    #[case(
        Ok(r#"{"tag_name":"nightly","html_url":"https://x"}"#),
        "unrecognised tag nightly"
    )]
    fn run_check_errors_are_one_line(
        #[case] fetched: Result<&'static str, FetchError>,
        #[case] needle: &str,
    ) {
        let err = run_check(&fake(fetched), InstallMethodSetting::Auto, "1.15.1", || {
            unreachable!("no detection after a failed fetch")
        })
        .unwrap_err();
        assert!(err.starts_with("Update check failed"), "{err}");
        assert!(err.contains(needle), "{err}");
        assert!(!err.contains('\n'), "{err}");
    }

    #[test]
    fn request_headers_are_generic() {
        let names: Vec<&str> = REQUEST_HEADERS.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["User-Agent", "Accept"]);
        assert_eq!(
            REQUEST_HEADERS[0].1,
            concat!("siggy/", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(REQUEST_HEADERS[1].1, "application/vnd.github+json");
        assert_eq!(
            RELEASES_LATEST_URL,
            "https://api.github.com/repos/johnsideserf/siggy/releases/latest"
        );
    }

    #[test]
    fn state_start_is_a_no_op_while_checking_and_when_disabled() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut state = UpdateCheckState {
            fetcher: Arc::new(move || {
                counter.fetch_add(1, AtomicOrdering::SeqCst);
                Ok(NEWER.to_string())
            }),
            install_method: InstallMethodSetting::Brew,
            enabled: false,
            ..Default::default()
        };
        assert_eq!(state.start(), DISABLED_MESSAGE);
        assert!(!state.is_checking());

        state.enabled = true;
        // Hold the in-flight slot with a receiver that never fires so the
        // second start can't race the first thread.
        let (_tx, rx) = mpsc::channel();
        state.rx = Some(rx);
        assert_eq!(state.start(), CHECKING_MESSAGE);
        assert_eq!(calls.load(AtomicOrdering::SeqCst), 0);
    }
}
