//! Optional debug logger — writes to ~/.cache/siggy/debug.log when --debug is passed.
//! Rotates log file when it exceeds MAX_LOG_SIZE bytes.
//!
//! `--debug` enables logging with PII redaction (phone numbers masked, message bodies omitted).
//! `--debug-full` enables logging with full unredacted output.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);
static REDACT: AtomicBool = AtomicBool::new(true);
static FILE: Mutex<Option<File>> = Mutex::new(None);
static PATH: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

const MAX_LOG_SIZE: u64 = 10 * 1024 * 1024; // 10 MB

fn log_path() -> std::path::PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| std::path::PathBuf::from(".cache"))
        .join("siggy")
        .join("debug.log")
}

fn setup_file() {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    // Rotate if existing log exceeds size limit
    if path.exists()
        && let Ok(meta) = std::fs::metadata(&path)
        && meta.len() > MAX_LOG_SIZE
    {
        let backup = path.with_extension("log.old");
        let _ = std::fs::rename(&path, &backup);
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        if let Ok(mut guard) = FILE.lock() {
            *guard = Some(f);
        }
        if let Ok(mut guard) = PATH.lock() {
            *guard = Some(path.clone());
        }
    }
    eprintln!("Debug logging enabled: {}", path.display());
}

/// Enable debug logging with PII redaction (--debug).
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
    REDACT.store(true, Ordering::Relaxed);
    setup_file();
}

/// Enable debug logging without PII redaction (--debug-full).
pub fn enable_full() {
    ENABLED.store(true, Ordering::Relaxed);
    REDACT.store(false, Ordering::Relaxed);
    setup_file();
}

/// Whether PII should be redacted in log output.
pub fn redact() -> bool {
    REDACT.load(Ordering::Relaxed)
}

/// Mask a phone number for redacted logging: "+15551234567" → "+1***...567"
pub fn mask_phone(phone: &str) -> String {
    if !redact() {
        return phone.to_string();
    }
    if phone.starts_with('+') && phone.len() > 5 {
        let suffix = &phone[phone.len() - 3..];
        format!("+{}***...{}", &phone[1..2], suffix)
    } else if phone.len() > 8 {
        // Group IDs or other long identifiers
        format!("{}...{}", &phone[..4], &phone[phone.len() - 4..])
    } else {
        "[redacted]".to_string()
    }
}

/// Mask every phone number inside `text`, in the same form as [`mask_phone`]
/// but in any log mode: for text that is shown on screen.
pub fn mask_phones_in(text: &str) -> String {
    // Shorter runs of digits are something else, e.g. a "+0200" time zone.
    const MIN_DIGITS: usize = 7;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(plus) = rest.find('+') {
        let (before, from_plus) = rest.split_at(plus);
        out.push_str(before);
        let digits = from_plus[1..]
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(from_plus.len() - 1);
        let (candidate, after) = from_plus.split_at(1 + digits);
        if digits >= MIN_DIGITS {
            out.push_str(&candidate[..2]);
            out.push_str("***...");
            out.push_str(&candidate[candidate.len() - 3..]);
        } else {
            out.push_str(candidate);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Summarize a message body for redacted logging: "hello world" → "[msg: 11 chars]"
pub fn mask_body(body: &str) -> String {
    if !redact() {
        // --debug-full writes the raw body to a file a user may later cat;
        // strip control chars so it cannot inject terminal escapes (#504).
        return strip_control_chars(body, false);
    }
    format!("[msg: {} chars]", body.len())
}

/// Remove terminal control characters from attacker-controlled text before it
/// is written somewhere that may later be viewed in a terminal (chat exports,
/// the debug log, desktop notifications). Without this, a crafted message body
/// or contact name can carry escape sequences that execute when the file is
/// cat'd or the notification rendered (#504). `keep_newlines` preserves `\n`
/// and `\t` for multi-line file output; everything else in the control range
/// (including ESC and DEL) is dropped.
pub fn strip_control_chars(s: &str, keep_newlines: bool) -> String {
    s.chars()
        .filter(|&c| (keep_newlines && (c == '\n' || c == '\t')) || !c.is_control())
        .collect()
}

pub fn log(msg: &str) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(mut guard) = FILE.lock()
        && let Some(ref mut f) = *guard
    {
        let now = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "[{now}] {msg}");
    }
}

pub fn logf(args: std::fmt::Arguments<'_>) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    log(&format!("{args}"));
}

/// Always-on warning log: writes to the debug log file regardless of whether
/// --debug is enabled. Used for diagnostics the user should see even without
/// opting into full debug logging (e.g. pathologically slow image decodes
/// surfaced by issue #444).
///
/// Lazy-initialises the log file on first call so the warning lands somewhere
/// inspectable. Subsequent warnings reuse the open handle.
pub fn warnf(args: std::fmt::Arguments<'_>) {
    if FILE.lock().map(|g| g.is_none()).unwrap_or(true) {
        setup_file();
    }
    let msg = format!("WARN: {args}");
    if let Ok(mut guard) = FILE.lock()
        && let Some(ref mut f) = *guard
    {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let _ = writeln!(f, "[{now}] {msg}");
    }
}

#[cfg(test)]
mod tests {
    use super::{mask_phones_in, strip_control_chars};

    #[test]
    fn masks_phone_numbers_inside_text() {
        for (text, masked) in [
            (
                "User +12025550100 is not registered.",
                "User +1***...100 is not registered.",
            ),
            ("+12025550100", "+1***...100"),
            ("é+12025550100/+12025550101é", "é+1***...100/+1***...101é"),
            // Not phone numbers.
            (
                "retry in +100 ms, 2025-01-01T10:00+0200",
                "retry in +100 ms, 2025-01-01T10:00+0200",
            ),
            ("1 + 1 = 2 +", "1 + 1 = 2 +"),
            ("", ""),
        ] {
            assert_eq!(mask_phones_in(text), masked);
        }
    }

    #[test]
    fn strips_escape_and_control_chars() {
        // ESC-based OSC 52 clipboard-injection attempt plus a bare CR.
        let evil = "hi\u{1b}]52;c;ZWxz\u{7}\rthere\u{1b}[2J";
        let cleaned = strip_control_chars(evil, false);
        assert_eq!(cleaned, "hi]52;c;ZWxzthere[2J");
        assert!(!cleaned.contains('\u{1b}'));
        assert!(!cleaned.contains('\r'));
    }

    #[test]
    fn keep_newlines_preserves_structure() {
        let s = "line1\nline2\tcol\u{1b}x";
        assert_eq!(strip_control_chars(s, true), "line1\nline2\tcolx");
        // Without keep_newlines, the newline and tab go too.
        assert_eq!(strip_control_chars(s, false), "line1line2colx");
    }

    #[test]
    fn leaves_plain_and_unicode_text_untouched() {
        let s = "Hello, world! caf\u{e9} \u{1f600}";
        assert_eq!(strip_control_chars(s, false), s);
    }
}
