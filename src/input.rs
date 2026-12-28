//! Slash-command parsing.
//!
//! Translates the user's typed input buffer into an [`InputAction`] enum
//! consumed by the event loop. Slash commands (`/join`, `/part`, `/quit`,
//! `/sidebar`, `/help`, ...) live in [`COMMANDS`] alongside their
//! autocomplete metadata. Also home to the composer's UTF-8 cursor-movement
//! helpers, exported via `lib.rs` so the `fuzz_input_edit` harness drives the
//! real code instead of a hand-copied duplicate.

/// Find the byte position one character forward from `pos` in `buf`.
pub fn next_char_pos(buf: &str, pos: usize) -> usize {
    if pos >= buf.len() {
        return buf.len();
    }
    pos + buf[pos..].chars().next().map_or(1, |c| c.len_utf8())
}

/// Find the byte position one character backward from `pos` in `buf`.
pub fn prev_char_pos(buf: &str, pos: usize) -> usize {
    if pos == 0 {
        return 0;
    }
    pos - buf[..pos].chars().next_back().map_or(1, |c| c.len_utf8())
}

/// Metadata for a slash command (used for autocomplete + help)
pub struct CommandInfo {
    pub name: &'static str,
    /// Space-separated aliases (`"/q /exit"`). Empty when the command has none.
    pub alias: &'static str,
    pub args: &'static str,
    pub description: &'static str,
}

impl CommandInfo {
    /// Each alias token, skipping the empty string used by commands with none.
    pub fn aliases(&self) -> impl Iterator<Item = &str> {
        self.alias.split_whitespace()
    }
}

/// The manual update check (#753). Hidden from the palette and autocomplete
/// when `update_check = false`.
pub const UPDATE_COMMAND: &str = "/update";

pub const COMMANDS: &[CommandInfo] = &[
    CommandInfo {
        name: "/join",
        alias: "/j",
        args: "<name>",
        description: "Switch to a conversation",
    },
    CommandInfo {
        name: "/part",
        alias: "/p",
        args: "",
        description: "Leave current conversation",
    },
    CommandInfo {
        name: "/delete",
        alias: "",
        args: "",
        description: "Delete current conversation",
    },
    CommandInfo {
        name: "/sidebar",
        alias: "/sb",
        args: "",
        description: "Toggle sidebar",
    },
    CommandInfo {
        name: "/bell",
        alias: "",
        args: "[type]",
        description: "Toggle notifications (direct/group)",
    },
    CommandInfo {
        name: "/mute",
        alias: "",
        args: "[duration]",
        description: "Mute/unmute (e.g. 1h, 8h, 1d, 1w)",
    },
    CommandInfo {
        name: "/block",
        alias: "",
        args: "",
        description: "Block current contact/group",
    },
    CommandInfo {
        name: "/unblock",
        alias: "",
        args: "",
        description: "Unblock current contact/group",
    },
    CommandInfo {
        name: "/attach",
        alias: "/a",
        args: "",
        description: "Attach a file",
    },
    CommandInfo {
        name: "/paste",
        alias: "/pa",
        args: "",
        description: "Paste from clipboard (text, image, or file)",
    },
    CommandInfo {
        name: "/search",
        alias: "/s",
        args: "<query>",
        description: "Search messages",
    },
    CommandInfo {
        name: "/contacts",
        alias: "/c",
        args: "",
        description: "Browse contacts",
    },
    CommandInfo {
        name: "/settings",
        alias: "",
        args: "",
        description: "Open settings",
    },
    CommandInfo {
        name: "/disappearing",
        alias: "/dm",
        args: "<duration>",
        description: "Set disappearing timer (off/30s/5m/1h/1d/1w)",
    },
    CommandInfo {
        name: "/group",
        alias: "/g",
        args: "",
        description: "Group management",
    },
    CommandInfo {
        name: "/theme",
        alias: "/t",
        args: "",
        description: "Change color theme",
    },
    CommandInfo {
        name: "/poll",
        alias: "",
        args: "\"question\" \"opt1\" \"opt2\" [--single]",
        description: "Create a poll",
    },
    CommandInfo {
        name: "/verify",
        alias: "/v",
        args: "",
        description: "Verify contact identity",
    },
    CommandInfo {
        name: "/profile",
        alias: "",
        args: "",
        description: "Edit your Signal profile",
    },
    CommandInfo {
        name: "/about",
        alias: "",
        args: "",
        description: "About siggy",
    },
    CommandInfo {
        name: UPDATE_COMMAND,
        alias: "",
        args: "",
        description: "Check for updates (one request to GitHub)",
    },
    CommandInfo {
        name: "/keybindings",
        alias: "/kb",
        args: "",
        description: "Configure keybindings",
    },
    CommandInfo {
        name: "/emoji",
        alias: "/e",
        args: "[search]",
        description: "Open emoji picker",
    },
    CommandInfo {
        name: "/export",
        alias: "",
        args: "[txt|md|json] [n]",
        description: "Export chat history to a file",
    },
    CommandInfo {
        name: "/archive",
        alias: "",
        args: "",
        description: "Archive / unarchive the current conversation",
    },
    CommandInfo {
        name: "/unread",
        alias: "",
        args: "",
        description: "Mark the current conversation unread and close it",
    },
    CommandInfo {
        name: "/preview",
        alias: "",
        args: "[url]",
        description: "Fetch a link preview for your next message (no arg clears)",
    },
    CommandInfo {
        name: "/clearcache",
        alias: "",
        args: "",
        description: "Delete this account's cached image thumbnails",
    },
    CommandInfo {
        name: "/triggers",
        alias: "",
        args: "",
        description: "Reload message trigger rules from triggers.toml",
    },
    CommandInfo {
        name: "/help",
        alias: "/h",
        args: "",
        description: "Show help",
    },
    CommandInfo {
        name: "/lock",
        alias: "",
        args: "",
        description: "Lock the session (requires passphrase to resume)",
    },
    CommandInfo {
        name: "/lock-reset",
        alias: "",
        args: "",
        description: "Change the lock passphrase",
    },
    CommandInfo {
        name: "/quit",
        // Space-separated; autocomplete and the palette match each token.
        alias: "/q /exit",
        args: "",
        description: "Exit siggy",
    },
];

/// Parsed user input — either a command or plain text to send
#[derive(Debug, PartialEq)]
pub enum InputAction {
    /// Send text to the current conversation
    SendText(String),
    /// Switch to a conversation by name/number
    Join(String),
    /// Leave current conversation (go back to no selection)
    Part,
    /// Delete the current conversation (with confirmation)
    DeleteConversation,
    /// Quit the application
    Quit,
    /// Lock the session immediately (boss key as a command).
    Lock,
    /// Begin the passphrase-change flow (locks the screen, prompts for current).
    LockReset,
    /// Toggle sidebar visibility
    ToggleSidebar,
    /// Toggle terminal bell notifications (None = both, Some("direct"/"group") = specific)
    ToggleBell(Option<String>),
    /// Mute/unmute the current conversation (None = toggle permanent, Some = timed)
    Mute(Option<String>),
    /// Block the current contact/group
    Block,
    /// Unblock the current contact/group
    Unblock,
    /// Show help text
    Help,
    /// Open settings overlay
    Settings,
    /// Open contacts overlay
    Contacts,
    /// Open file browser to attach a file
    Attach,
    /// Paste clipboard contents (image, file path, or text)
    Paste,
    /// Search messages in current (or all) conversations
    Search(String),
    /// Set disappearing message timer (raw duration string)
    SetDisappearing(String),
    /// Open group management menu
    Group,
    /// Open theme picker
    Theme,
    /// Create a poll
    Poll {
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
    },
    /// Show identity verification overlay
    Verify,
    /// Edit Signal profile
    Profile,
    /// Show about overlay
    About,
    /// Check GitHub for a newer release (manual only, #753)
    CheckUpdate,
    /// Open keybindings overlay
    Keybindings,
    /// Open the emoji picker overlay (optional initial search filter)
    Emoji(String),
    /// Export chat history to a file (optional format and last-N limit)
    Export {
        format: ExportFormat,
        limit: Option<usize>,
    },
    /// Fetch a link preview to attach to the next message (None clears it)
    Preview(Option<String>),
    /// Reload triggers.toml and report the rule count
    TriggersReload,
    /// Delete this account's on-disk image thumbnail cache (#788)
    ClearCache,
    /// Toggle the archived flag on the current conversation
    Archive,
    /// Mark the current conversation unread and close it
    MarkUnread,
    /// Unknown command
    Unknown(String),
}

/// Parse a line of input into an action
pub fn parse_input(input: &str) -> InputAction {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return InputAction::SendText(String::new());
    }

    if !trimmed.starts_with('/') {
        // Handle :q and :quit as vim-style quit aliases
        if trimmed == ":q" || trimmed == ":quit" {
            return InputAction::Quit;
        }
        return InputAction::SendText(trimmed.to_string());
    }

    let mut parts = trimmed.splitn(2, ' ');
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().unwrap_or("").trim().to_string();

    match cmd {
        "/join" | "/j" => {
            if arg.is_empty() {
                InputAction::Unknown("/join requires a contact or group name".to_string())
            } else {
                InputAction::Join(arg)
            }
        }
        "/part" | "/p" => InputAction::Part,
        "/delete" => InputAction::DeleteConversation,
        "/quit" | "/q" | "/exit" => InputAction::Quit,
        "/lock" => InputAction::Lock,
        "/lock-reset" => InputAction::LockReset,
        "/sidebar" | "/sb" => InputAction::ToggleSidebar,
        "/bell" | "/notify" => {
            if arg.is_empty() {
                InputAction::ToggleBell(None)
            } else {
                InputAction::ToggleBell(Some(arg))
            }
        }
        "/mute" => {
            if arg.is_empty() {
                InputAction::Mute(None)
            } else {
                InputAction::Mute(Some(arg))
            }
        }
        "/block" => InputAction::Block,
        "/unblock" => InputAction::Unblock,
        "/attach" | "/a" => InputAction::Attach,
        "/paste" | "/pa" => InputAction::Paste, // /p taken by /part, /pa is the initialism
        "/search" | "/s" => {
            if arg.is_empty() {
                InputAction::Unknown("/search requires a query".to_string())
            } else {
                InputAction::Search(arg)
            }
        }
        "/contacts" | "/c" => InputAction::Contacts,
        "/settings" => InputAction::Settings,
        "/disappearing" | "/dm" => {
            if arg.is_empty() {
                InputAction::Unknown(
                    "/disappearing requires a duration (e.g. off, 30s, 5m, 1h, 1d, 1w)".to_string(),
                )
            } else {
                InputAction::SetDisappearing(arg)
            }
        }
        "/group" | "/g" => InputAction::Group,
        "/theme" | "/t" => InputAction::Theme,
        "/poll" => match parse_poll_args(&arg) {
            Some((question, options, allow_multiple)) if options.len() >= 2 => InputAction::Poll {
                question,
                options,
                allow_multiple,
            },
            _ => InputAction::Unknown(
                "Usage: /poll \"question\" \"option1\" \"option2\" [--single]".into(),
            ),
        },
        "/emoji" | "/e" => InputAction::Emoji(arg),
        "/verify" | "/v" => InputAction::Verify,
        "/profile" => InputAction::Profile,
        "/about" => InputAction::About,
        UPDATE_COMMAND => InputAction::CheckUpdate,
        "/keybindings" | "/kb" => InputAction::Keybindings,
        "/export" => parse_export_args(&arg),
        "/preview" => {
            if arg.is_empty() {
                InputAction::Preview(None)
            } else {
                InputAction::Preview(Some(arg))
            }
        }
        "/archive" => InputAction::Archive,
        "/unread" => InputAction::MarkUnread,
        "/triggers" => InputAction::TriggersReload,
        "/clearcache" => InputAction::ClearCache,
        "/help" | "/h" => InputAction::Help,
        _ => InputAction::Unknown(format!("Unknown command: {cmd}")),
    }
}

/// Output format for a conversation export. Rendering lives in
/// `crate::export`; the enum lives here so the `/export` parser stays inside
/// the fuzzable lib target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Text,
    Markdown,
    Json,
}

impl ExportFormat {
    /// Parse a `/export` argument token; `None` if it is not a format name.
    pub fn from_arg(arg: &str) -> Option<Self> {
        match arg.to_ascii_lowercase().as_str() {
            "txt" | "text" => Some(ExportFormat::Text),
            "md" | "markdown" => Some(ExportFormat::Markdown),
            "json" => Some(ExportFormat::Json),
            _ => None,
        }
    }

    /// File extension for the export file.
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Text => "txt",
            ExportFormat::Markdown => "md",
            ExportFormat::Json => "json",
        }
    }
}

/// Parse `/export` arguments: an optional format name (txt/md/json) and an
/// optional last-N message count, in either order. Defaults to plain text.
fn parse_export_args(arg: &str) -> InputAction {
    let mut format = ExportFormat::Text;
    let mut limit = None;
    for token in arg.split_whitespace() {
        if let Ok(n) = token.parse::<usize>() {
            limit = Some(n);
        } else if let Some(f) = ExportFormat::from_arg(token) {
            format = f;
        } else {
            return InputAction::Unknown(
                "Usage: /export [txt|md|json] [n] (e.g. /export md 100)".to_string(),
            );
        }
    }
    InputAction::Export { format, limit }
}

/// Parse `/poll` arguments: extract quoted strings and `--single` flag.
/// Returns (question, options, allow_multiple) or None on parse failure.
fn parse_poll_args(input: &str) -> Option<(String, Vec<String>, bool)> {
    let mut parts: Vec<String> = Vec::new();
    let mut allow_multiple = true;
    let mut chars = input.chars().peekable();

    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' {
            // Quoted string
            chars.next(); // skip opening quote
            let mut s = String::new();
            loop {
                match chars.next() {
                    Some('\\') => {
                        if let Some(escaped) = chars.next() {
                            s.push(escaped);
                        }
                    }
                    Some('"') => break,
                    Some(ch) => s.push(ch),
                    None => break,
                }
            }
            parts.push(s);
        } else {
            // Unquoted token
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                s.push(c);
                chars.next();
            }
            if s == "--single" {
                allow_multiple = false;
            } else {
                parts.push(s);
            }
        }
    }

    if parts.len() < 3 {
        // Need at least question + 2 options
        return None;
    }
    let question = parts.remove(0);
    Some((question, parts, allow_multiple))
}

/// Format seconds as a compact duration: "30s", "5m", "1h", "1d", "1w".
pub fn format_compact_duration(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86400 {
        format!("{}h", seconds / 3600)
    } else if seconds < 604800 {
        format!("{}d", seconds / 86400)
    } else {
        format!("{}w", seconds / 604800)
    }
}

/// Status-bar copy once a disappearing-timer change has gone to the
/// backend (shared by every adapter so the wording cannot drift).
pub fn disappearing_status(seconds: i64) -> String {
    if seconds == 0 {
        "Disappearing messages disabled".to_string()
    } else {
        format!(
            "Disappearing messages set to {}",
            format_compact_duration(seconds)
        )
    }
}

/// Status-bar copy once a message-request response has gone to the backend
/// (shared by every adapter so the wording cannot drift).
pub fn message_request_status(response_type: &str) -> String {
    match response_type {
        "accept" => "Message request accepted".to_string(),
        "delete" => "Message request deleted".to_string(),
        _ => String::new(),
    }
}

/// Parse a human-readable duration string into seconds.
/// Returns Ok(seconds) or Err(message) for invalid input.
pub fn parse_duration_to_seconds(s: &str) -> Result<i64, String> {
    let s = s.trim().to_lowercase();
    if s == "off" || s == "0" {
        return Ok(0);
    }
    // Try parsing as number + suffix
    let (num_str, multiplier) = if let Some(n) = s.strip_suffix('s') {
        (n, 1i64)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400)
    } else if let Some(n) = s.strip_suffix('w') {
        (n, 604800)
    } else {
        return Err(format!("Invalid duration: {s}. Use off/30s/5m/1h/1d/1w/4w"));
    };
    match num_str.parse::<i64>() {
        Ok(n) if n > 0 => n
            .checked_mul(multiplier)
            .ok_or_else(|| format!("Duration too large: {s}")),
        _ => Err(format!("Invalid duration: {s}. Use off/30s/5m/1h/1d/1w/4w")),
    }
}

/// Format remaining mute time compactly for sidebar display.
/// Uses the largest unit that yields a value >= 1: `~Nw`, `~Nd`, `~Nh`, `~Nm`.
/// For less than 60 seconds returns `~<1m`.
pub fn format_mute_remaining(seconds: i64) -> String {
    if seconds < 60 {
        "~<1m".to_string()
    } else if seconds < 3600 {
        format!("~{}m", seconds / 60)
    } else if seconds < 86400 {
        format!("~{}h", seconds / 3600)
    } else if seconds < 604800 {
        format!("~{}d", seconds / 86400)
    } else {
        format!("~{}w", seconds / 604800)
    }
}

/// Replace `:shortcode:` patterns in text with their corresponding emoji.
/// Unrecognized shortcodes are left as-is.
pub fn replace_shortcodes(input: &str) -> String {
    let spans = shortcode_spans(input);
    replace_spans(input, &spans, |_| true)
}

/// [`replace_shortcodes`] for the text of an edit (#883). `original` is
/// the composer text the edit started from, `edited` the text it sends.
/// A shortcode converts only if the edit made it: one the edit left in
/// place stays text, since the message already showed it as text.
///
/// Both texts are split into tokens, each shortcode one token and every
/// other char its own, and diffed (longest common subsequence). A
/// shortcode of `edited` the diff matches to the same shortcode in
/// `original` was left in place; every other one was typed, completed or
/// formed by the edit (a closing colon typed, a char deleted), and
/// converts, the same code as a literal one beside it included.
pub fn replace_shortcodes_in_edit(original: &str, edited: &str) -> String {
    let edited_spans = shortcode_spans(edited);
    let a = shortcode_tokens(original, &shortcode_spans(original));
    let b = shortcode_tokens(edited, &edited_spans);
    let kept = kept_tokens(&a, &b);
    // The k-th shortcode token of `b` is edited_spans[k].
    let typed: Vec<bool> = b
        .iter()
        .zip(&kept)
        .filter(|((is_code, _), _)| *is_code)
        .map(|(_, &kept)| !kept)
        .collect();
    replace_spans(edited, &edited_spans, |k| typed[k])
}

/// A shortcode found in a text: its byte range, colons included, and the
/// emoji it names.
type ShortcodeSpan = (usize, usize, &'static emojis::Emoji);

/// The shortcodes of `input`, in order, as [`replace_shortcodes`] reads
/// them: a colon that doesn't open a valid one can still close it or
/// open the next, and a valid one's closing colon is its own.
fn shortcode_spans(input: &str) -> Vec<ShortcodeSpan> {
    let mut spans = Vec::new();
    let mut pos = 0;
    while let Some(found) = input[pos..].find(':') {
        let start = pos + found;
        let after_colon = start + 1;
        if let Some(len) = input[after_colon..].find(':') {
            let candidate = &input[after_colon..after_colon + len];
            if !candidate.is_empty()
                && candidate
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '+')
                && let Some(emoji) = emojis::get_by_shortcode(candidate)
            {
                let end = after_colon + len + 1;
                spans.push((start, end, emoji));
                pos = end;
                continue;
            }
        }
        pos = after_colon;
    }
    spans
}

/// `input` with each shortcode of `spans` for which `convert(k)` holds
/// (k its index in `spans`) replaced by its emoji.
fn replace_spans(input: &str, spans: &[ShortcodeSpan], convert: impl Fn(usize) -> bool) -> String {
    let mut result = String::with_capacity(input.len());
    let mut pos = 0;
    for (k, &(start, end, emoji)) in spans.iter().enumerate() {
        result.push_str(&input[pos..start]);
        if convert(k) {
            result.push_str(emoji.as_str());
        } else {
            result.push_str(&input[start..end]);
        }
        pos = end;
    }
    result.push_str(&input[pos..]);
    result
}

/// `input` as diff tokens: (is a shortcode, its text), each shortcode of
/// `spans` one token and every other char its own.
fn shortcode_tokens<'a>(input: &'a str, spans: &[ShortcodeSpan]) -> Vec<(bool, &'a str)> {
    fn push_chars<'a>(tokens: &mut Vec<(bool, &'a str)>, text: &'a str) {
        tokens.extend(
            text.char_indices()
                .map(|(i, c)| (false, &text[i..i + c.len_utf8()])),
        );
    }
    let mut tokens = Vec::with_capacity(input.len());
    let mut pos = 0;
    for &(start, end, _) in spans {
        push_chars(&mut tokens, &input[pos..start]);
        tokens.push((true, &input[start..end]));
        pos = end;
    }
    push_chars(&mut tokens, &input[pos..]);
    tokens
}

/// The most cells the diff in [`kept_tokens`] fills (2 bytes each). Past
/// it, the changed middle counts as typed.
const EDIT_DIFF_MAX_CELLS: usize = 1 << 20;

/// For each token of `b`, whether a diff of `a` and `b` (longest common
/// subsequence) keeps it from `a`. The common prefix and suffix are kept
/// first, so the table covers only the changed middle; a middle too big
/// for [`EDIT_DIFF_MAX_CELLS`] counts as all new.
fn kept_tokens<T: PartialEq>(a: &[T], b: &[T]) -> Vec<bool> {
    let mut kept = vec![false; b.len()];
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    kept[..prefix].fill(true);
    kept[b.len() - suffix..].fill(true);
    let am = &a[prefix..a.len() - suffix];
    let bm = &b[prefix..b.len() - suffix];
    let (n, m) = (am.len(), bm.len());
    if n == 0 || m == 0 || (n + 1) * (m + 1) > EDIT_DIFF_MAX_CELLS {
        return kept;
    }
    // lcs[i * w + j] = the LCS length of am[i..] and bm[j..]. Within the
    // cap min(n, m) < 1024, so u16 holds every length.
    let w = m + 1;
    let mut lcs = vec![0u16; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i * w + j] = if am[i] == bm[j] {
                lcs[(i + 1) * w + j + 1] + 1
            } else {
                lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if am[i] == bm[j] {
            kept[prefix + j] = true;
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * w + j] >= lcs[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    // --- Cursor helpers (fuzzed by fuzz_input_edit; #501) ---

    #[test]
    fn next_char_pos_steps_over_multibyte() {
        // "a" + 4-byte emoji + "b"
        let s = "a\u{1F600}b";
        assert_eq!(next_char_pos(s, 0), 1); // past 'a'
        assert_eq!(next_char_pos(s, 1), 5); // past the 4-byte emoji
        assert_eq!(next_char_pos(s, 5), 6); // past 'b'
        assert_eq!(next_char_pos(s, 6), 6); // clamps at end
        assert_eq!(next_char_pos("", 0), 0);
    }

    #[test]
    fn prev_char_pos_steps_over_multibyte() {
        let s = "a\u{1F600}b";
        assert_eq!(prev_char_pos(s, 6), 5); // before 'b'
        assert_eq!(prev_char_pos(s, 5), 1); // before the emoji
        assert_eq!(prev_char_pos(s, 1), 0); // before 'a'
        assert_eq!(prev_char_pos(s, 0), 0); // clamps at start
    }

    // --- /export argument parsing ---

    #[rstest]
    #[case("/export", ExportFormat::Text, None)]
    #[case("/export 100", ExportFormat::Text, Some(100))]
    #[case("/export md", ExportFormat::Markdown, None)]
    #[case("/export json 50", ExportFormat::Json, Some(50))]
    #[case("/export 50 markdown", ExportFormat::Markdown, Some(50))]
    #[case("/export TXT", ExportFormat::Text, None)]
    fn parse_export_variants(
        #[case] input: &str,
        #[case] format: ExportFormat,
        #[case] limit: Option<usize>,
    ) {
        assert_eq!(parse_input(input), InputAction::Export { format, limit });
    }

    #[test]
    fn parse_export_rejects_unknown_tokens() {
        assert!(matches!(
            parse_input("/export csv"),
            InputAction::Unknown(_)
        ));
        assert!(matches!(
            parse_input("/export md extra nonsense"),
            InputAction::Unknown(_)
        ));
    }

    // --- No-arg commands: 19 cases → 1 parameterized test ---

    #[rstest]
    #[case("/part", InputAction::Part)]
    #[case("/p", InputAction::Part)]
    #[case("/delete", InputAction::DeleteConversation)]
    #[case("/quit", InputAction::Quit)]
    #[case("/q", InputAction::Quit)]
    #[case("/exit", InputAction::Quit)]
    #[case("/sidebar", InputAction::ToggleSidebar)]
    #[case("/sb", InputAction::ToggleSidebar)]
    #[case("/mute", InputAction::Mute(None))]
    #[case("/settings", InputAction::Settings)]
    #[case("/attach", InputAction::Attach)]
    #[case("/a", InputAction::Attach)]
    #[case("/paste", InputAction::Paste)]
    #[case("/pa", InputAction::Paste)]
    #[case("/contacts", InputAction::Contacts)]
    #[case("/c", InputAction::Contacts)]
    #[case("/help", InputAction::Help)]
    #[case("/h", InputAction::Help)]
    #[case("/block", InputAction::Block)]
    #[case("/unblock", InputAction::Unblock)]
    #[case("/group", InputAction::Group)]
    #[case("/g", InputAction::Group)]
    #[case("/verify", InputAction::Verify)]
    #[case("/v", InputAction::Verify)]
    #[case("/profile", InputAction::Profile)]
    #[case("/about", InputAction::About)]
    #[case("/update", InputAction::CheckUpdate)]
    #[case("/keybindings", InputAction::Keybindings)]
    #[case("/kb", InputAction::Keybindings)]
    #[case("/bell", InputAction::ToggleBell(None))]
    #[case("/emoji", InputAction::Emoji("".to_string()))]
    #[case("/e", InputAction::Emoji("".to_string()))]
    #[case("/clearcache", InputAction::ClearCache)]
    fn command_returns_expected_action(#[case] input: &str, #[case] expected: InputAction) {
        assert_eq!(parse_input(input), expected);
    }

    // --- Commands with arguments ---

    #[rstest]
    #[case("/join Alice", InputAction::Join("Alice".to_string()))]
    #[case("/j +1234567890", InputAction::Join("+1234567890".to_string()))]
    #[case("/search hello", InputAction::Search("hello".to_string()))]
    #[case("/s world", InputAction::Search("world".to_string()))]
    #[case("/disappearing 30s", InputAction::SetDisappearing("30s".to_string()))]
    #[case("/dm off", InputAction::SetDisappearing("off".to_string()))]
    #[case("/bell direct", InputAction::ToggleBell(Some("direct".to_string())))]
    #[case("/notify group", InputAction::ToggleBell(Some("group".to_string())))]
    #[case("/mute 2h", InputAction::Mute(Some("2h".to_string())))]
    #[case("/mute 1d", InputAction::Mute(Some("1d".to_string())))]
    #[case("/emoji smile", InputAction::Emoji("smile".to_string()))]
    #[case("/e rocket", InputAction::Emoji("rocket".to_string()))]
    fn command_with_argument(#[case] input: &str, #[case] expected: InputAction) {
        assert_eq!(parse_input(input), expected);
    }

    /// The status copy both adapters show once a timer change is queued.
    #[rstest]
    #[case(0, "Disappearing messages disabled")]
    #[case(30, "Disappearing messages set to 30s")]
    #[case(3600, "Disappearing messages set to 1h")]
    #[case(604_800, "Disappearing messages set to 1w")]
    fn disappearing_status_copy(#[case] seconds: i64, #[case] expected: &str) {
        assert_eq!(disappearing_status(seconds), expected);
    }

    /// The copy both adapters show once a message-request response is
    /// queued (U16 PR C moved signal-cli's inline match here).
    #[rstest]
    #[case("accept", "Message request accepted")]
    #[case("delete", "Message request deleted")]
    #[case("block", "")]
    fn message_request_status_copy(#[case] response_type: &str, #[case] expected: &str) {
        assert_eq!(message_request_status(response_type), expected);
    }

    // --- Commands that require an argument but didn't get one ---

    #[rstest]
    #[case("/join")]
    #[case("/search")]
    #[case("/disappearing")]
    fn command_without_required_arg_returns_unknown(#[case] input: &str) {
        let InputAction::Unknown(s) = parse_input(input) else {
            panic!("expected Unknown for {input}");
        };
        assert!(
            s.contains("requires"),
            "error for {input} should mention 'requires': {s}"
        );
    }

    // --- SendText variants ---

    #[rstest]
    #[case("hello world", "hello world")]
    #[case("", "")]
    #[case("   ", "")]
    #[case("  hello  ", "hello")]
    fn send_text_variants(#[case] input: &str, #[case] expected: &str) {
        let InputAction::SendText(s) = parse_input(input) else {
            panic!("expected SendText for {input:?}");
        };
        assert_eq!(s, expected);
    }

    // --- Unknown command ---

    #[test]
    fn unknown_command() {
        let InputAction::Unknown(s) = parse_input("/foo") else {
            panic!("expected Unknown")
        };
        assert!(s.contains("/foo"));
    }

    // --- Duration parser: valid cases ---

    #[rstest]
    #[case("off", 0)]
    #[case("0", 0)]
    #[case("30s", 30)]
    #[case("5m", 300)]
    #[case("1h", 3600)]
    #[case("8h", 28800)]
    #[case("1d", 86400)]
    #[case("1w", 604800)]
    #[case("4w", 2419200)]
    fn duration_parser_valid(#[case] input: &str, #[case] expected: i64) {
        assert_eq!(parse_duration_to_seconds(input).unwrap(), expected);
    }

    // --- Duration parser: invalid cases ---

    #[rstest]
    #[case("abc")]
    #[case("")]
    #[case("0s")]
    #[case("-1h")]
    fn duration_parser_invalid(#[case] input: &str) {
        assert!(
            parse_duration_to_seconds(input).is_err(),
            "expected error for {input:?}"
        );
    }

    // --- Mute remaining formatter ---

    #[rstest]
    #[case(30, "~<1m")]
    #[case(59, "~<1m")]
    #[case(60, "~1m")]
    #[case(90, "~1m")]
    #[case(3599, "~59m")]
    #[case(3600, "~1h")]
    #[case(5400, "~1h")]
    #[case(7200, "~2h")]
    #[case(86400, "~1d")]
    #[case(172800, "~2d")]
    #[case(604800, "~1w")]
    #[case(1209600, "~2w")]
    fn format_mute_remaining_cases(#[case] seconds: i64, #[case] expected: &str) {
        assert_eq!(format_mute_remaining(seconds), expected);
    }

    // --- Poll command ---

    #[test]
    fn poll_command_basic() {
        let result = parse_input(r#"/poll "What for lunch?" "Pizza" "Sushi""#);
        match result {
            InputAction::Poll {
                question,
                options,
                allow_multiple,
            } => {
                assert_eq!(question, "What for lunch?");
                assert_eq!(options, vec!["Pizza", "Sushi"]);
                assert!(allow_multiple);
            }
            other => panic!("expected Poll, got {other:?}"),
        }
    }

    #[test]
    fn poll_command_single_select() {
        let result = parse_input(r#"/poll "Q" "A" "B" --single"#);
        match result {
            InputAction::Poll {
                allow_multiple,
                options,
                ..
            } => {
                assert!(!allow_multiple);
                assert_eq!(options, vec!["A", "B"]);
            }
            other => panic!("expected Poll, got {other:?}"),
        }
    }

    #[test]
    fn poll_command_too_few_options() {
        let result = parse_input(r#"/poll "Q" "A""#);
        assert!(matches!(result, InputAction::Unknown(_)));
    }

    #[test]
    fn poll_command_no_args() {
        let result = parse_input("/poll");
        assert!(matches!(result, InputAction::Unknown(_)));
    }

    // --- Shortcode replacement ---

    #[rstest]
    #[case(":+1:", "\u{1f44d}")]
    #[case(":thumbsup:", "\u{1f44d}")]
    #[case(":rocket:", "\u{1f680}")]
    #[case("hello :+1: world", "hello \u{1f44d} world")]
    #[case(":+1: hello :rocket:", "\u{1f44d} hello \u{1f680}")]
    #[case("", "")]
    #[case("no colons here", "no colons here")]
    fn shortcode_replacement(#[case] input: &str, #[case] expected: &str) {
        assert_eq!(replace_shortcodes(input), expected);
    }

    #[test]
    fn shortcode_unknown_left_as_is() {
        assert_eq!(
            replace_shortcodes(":not_a_real_emoji_xyz:"),
            ":not_a_real_emoji_xyz:"
        );
    }

    #[test]
    fn shortcode_unclosed_colon() {
        assert_eq!(replace_shortcodes("hello :world"), "hello :world");
    }

    #[test]
    fn shortcode_with_spaces_not_replaced() {
        assert_eq!(replace_shortcodes(":has spaces:"), ":has spaces:");
    }

    // --- Shortcodes in an edit (#883) ---

    const UP: &str = "\u{1f44d}";
    const ROCKET: &str = "\u{1f680}";

    #[rstest]
    #[case::unchanged("a :+1: b", "a :+1: b", "a :+1: b")]
    #[case::typed_after("a :+1:", "a :+1: :rocket:", &format!("a :+1: {ROCKET}"))]
    #[case::typed_before(":+1: a", ":rocket: :+1: a", &format!("{ROCKET} :+1: a"))]
    #[case::same_code_typed("a :+1: b", "a :+1: b :+1:", &format!("a :+1: b {UP}"))]
    #[case::closing_colon_typed("a :+1", "a :+1:", &format!("a {UP}"))]
    #[case::opening_colon_typed("a +1:", "a :+1:", &format!("a {UP}"))]
    #[case::formed_by_deleting("a :+1x:", "a :+1:", &format!("a {UP}"))]
    #[case::formed_by_joining("a :+ 1:", "a :+1:", &format!("a {UP}"))]
    #[case::text_changed_around("é :+1: ü", "ö :+1: ä", "ö :+1: ä")]
    #[case::trimmed_ends("  :+1:  ", ":+1:", ":+1:")]
    #[case::edits_on_both_sides(
        ":+1: x :rocket:",
        "y :+1: x :rocket: z :+1:",
        &format!("y :+1: x :rocket: z {UP}")
    )]
    #[case::no_original("", "a :+1:", &format!("a {UP}"))]
    #[case::all_deleted_and_retyped(":rocket:", ":+1:", UP)]
    fn shortcodes_in_edit(#[case] original: &str, #[case] edited: &str, #[case] expected: &str) {
        assert_eq!(replace_shortcodes_in_edit(original, edited), expected);
    }

    #[test]
    fn shortcodes_in_edit_kept_literal_still_consume_their_colons() {
        // The scan is replace_shortcodes's: a literal ":+1:" consumes its
        // closing colon, so "1:rocket" after it isn't read as a code.
        let text = "a :+1:rocket: b";
        assert_eq!(replace_shortcodes(text), format!("a {UP}rocket: b"));
        assert_eq!(replace_shortcodes_in_edit(text, text), text);
    }

    #[test]
    fn shortcodes_in_edit_too_big_to_diff_convert_the_changed_middle() {
        // Changed from the first char to the last of a long text, past
        // the diff's size cap: the middle counts as typed, as before #883.
        let original = format!("a{}:+1:{}b", "x".repeat(2000), "x".repeat(2000));
        let edited = format!("c{}:+1:{}d", "x".repeat(2000), "x".repeat(2000));
        let expected = format!("c{}{UP}{}d", "x".repeat(2000), "x".repeat(2000));
        assert_eq!(replace_shortcodes_in_edit(&original, &edited), expected);
        // A long text changed only at one end diffs no middle and keeps it.
        let edited = format!("{original} :rocket:");
        assert_eq!(
            replace_shortcodes_in_edit(&original, &edited),
            format!("{original} {ROCKET}")
        );
    }
}
