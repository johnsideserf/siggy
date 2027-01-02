//! Binary entry point and event loop.
//!
//! Polls the keyboard at 50 ms, drains [`signal::types::SignalEvent`]s into
//! the [`app::App`] state, and renders each frame via [`ui::draw`].
//! Orchestrates the first-run flow: setup wizard -> device linking -> app
//! startup.

// Backend features are mutually exclusive (#640 U7, plan R2/KTD-1): the
// boundary is compile-time selected and exactly one engine exists per binary.
#[cfg(all(feature = "signal-cli-backend", feature = "native-backend"))]
compile_error!(
    "features `signal-cli-backend` and `native-backend` are mutually exclusive; enable exactly one"
);
#[cfg(not(any(feature = "signal-cli-backend", feature = "native-backend")))]
compile_error!(
    "one backend feature is required: `signal-cli-backend` (default) or `native-backend`"
);

mod app;
mod attachment_cleanup;
mod attachment_path;
mod audio;
mod autocomplete;
mod backend;
mod compose;
mod config;
mod conversation_store;
mod db;
mod debug_log;
mod demo;
mod domain;
mod engine_version;
mod export;
mod fs_migrate;
mod handlers;
mod image_render;
mod input;
mod instance_lock;
mod keybindings;
mod link;
mod list_overlay;
mod mute;
mod person_name;
mod preview;
mod settings_profile;
mod setup;
mod signal;
#[cfg(test)]
mod test_support;
mod theme;
mod thumb_cache;
mod trigger;
mod ui;
mod update_check;
mod wide_glyph_backend;
mod wrapped_text;

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;
use crossterm::{
    cursor::{Hide, MoveTo, RestorePosition, SavePosition, Show},
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind,
    },
    execute, queue,
    style::{Print, ResetColor, SetForegroundColor},
    terminal::{
        BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
        disable_raw_mode, enable_raw_mode,
    },
};
use ratatui::{
    Terminal,
    layout::{Constraint, Flex, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders},
};

use app::{App, InputMode, OverlayKind, SendRequest};
use backend::headless::Headless;
use config::Config;
use setup::SetupResult;
#[cfg(feature = "signal-cli-backend")]
use signal::client::SignalClient;
use signal::types::LinkState;
use wide_glyph_backend::{AppBackend, WideGlyphBackend};
use wrapped_text::WrappedText;

/// Keyboard polling interval for the main event loop.
const POLL_TIMEOUT: Duration = Duration::from_millis(50);

/// Minimum gap between redraws triggered by backend events while the initial
/// sync burst is active. Throttled so a backlog isn't spent re-rendering
/// (#326); 150ms rather than the original 500ms so the screen keeps moving
/// while a budgeted drain works through the backlog (#769). Key and mouse
/// input still redraw immediately.
const SYNC_REDRAW_INTERVAL: Duration = Duration::from_millis(150);

/// How long to wait for the startup contact sync before giving up on the
/// loading spinner. If the contact list never comes back (e.g. signal-cli is
/// not properly linked), the app would otherwise spin on "Loading..." forever
/// with no feedback. After this grace period we clear the loading state, show a
/// diagnostic hint, and let the user reach the rest of the app. Generous enough
/// not to fire on a slow-but-healthy first sync.
const STARTUP_SYNC_TIMEOUT: Duration = Duration::from_secs(20);

/// Translate signal-cli stderr into a clearer message for the non-interactive
/// CLI commands when it indicates a well-known fatal condition. signal-cli
/// allows only one process per account, so running `--send`/`--receive` while
/// the siggy TUI is open makes signal-cli block on the account lock and the
/// command times out with an otherwise opaque error. Returns `None` when
/// nothing recognised, so the caller keeps its generic message.
#[cfg(feature = "signal-cli-backend")]
fn cli_stderr_hint(stderr: &str) -> Option<&'static str> {
    let e = stderr.to_ascii_lowercase();
    if e.contains("is in use by another instance") || e.contains("config file is in use") {
        Some("another siggy or signal-cli instance is using this account - close it and try again")
    } else if e.contains("is not registered") {
        Some("this account is not registered - run `siggy --setup` to link a device")
    } else {
        None
    }
}

/// Native single-instance guard for the non-TUI paths that touch the store
/// (#685): take this process's exclusive store lock, or print the
/// actionable copy and exit 1. The native twin of signal-cli's own
/// per-account lock. No-op with no account configured, and on the
/// signal-cli build (signal-cli enforces its own lock).
fn native_instance_guard_or_exit(config: &Config) {
    #[cfg(feature = "native-backend")]
    if !config.account.is_empty()
        && let Err(e) = backend::native::store::lock_account(&config.account)
    {
        eprintln!("{e}");
        std::process::exit(1);
    }
    #[cfg(not(feature = "native-backend"))]
    let _ = config;
}

/// Take the siggy-level per-account lock (#814) for a mode that runs the
/// messaging engine (TUI, `--send`, `--receive`, `--watch`). signal-cli's
/// own account lock makes a second process wait rather than fail, so two
/// TUIs on one account both started and then every send timed out. On
/// refusal, returns the message to show, naming the holder's PID when
/// known.
///
/// Fails open on I/O errors (unwritable data dir and the like): the lock
/// only improves an error message, it must not stop siggy from starting.
fn account_instance_guard(config: &Config) -> Result<(), String> {
    if config.account.is_empty() {
        return Ok(());
    }
    let base = dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    match instance_lock::hold_account_lock_in(&base, &config.account) {
        Err(instance_lock::LockError::Held) => Err(instance_lock::in_use_message(
            instance_lock::account_lock_holder_in(&base, &config.account),
        )),
        Ok(()) | Err(instance_lock::LockError::Io { .. }) => Ok(()),
    }
}

/// [`account_instance_guard`] for the plain-terminal paths: print the
/// refusal and exit 1. Not used by `--check`/`--list`, which are documented
/// to work while the TUI is open.
fn account_instance_guard_or_exit(config: &Config) {
    if let Err(msg) = account_instance_guard(config) {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

/// Classify a `--send` recipient, which can be any id that `--list` prints:
/// phone numbers, uuids and usernames (`@name.123` or `u:name.123`,
/// normalized to signal-cli's `u:` form) are 1:1 targets; anything else is
/// treated as a group id (#257, #612, #930).
fn oneshot_target(recipient: &str) -> (String, bool) {
    if let Some(handle) = recipient
        .strip_prefix('@')
        .or_else(|| recipient.strip_prefix("u:"))
    {
        // Lowercase like the interactive /join path (usernames are
        // case-insensitive; nicknames are canonically lowercase)
        (format!("u:{}", handle.to_lowercase()), false)
    } else {
        // Group ids are padded base64 and can start with a `+` too.
        let is_number = recipient.starts_with('+') && !recipient.ends_with('=');
        let service_id = recipient.strip_prefix("PNI:").unwrap_or(recipient);
        let is_person = is_number || uuid::Uuid::try_parse(service_id).is_ok();
        (recipient.to_string(), !is_person)
    }
}

/// Send a single message non-interactively, await confirmation, and return
/// whether it was accepted (#257). Sends through the compiled-in engine
/// (#686), then waits up to 30s for the correlated `SendTimestamp` (ok) or
/// `SendFailed`.
///
/// Drives a [`backend::headless::Headless`] engine rather than the
/// [`backend::Backend`] trait: the headless modes need raw send/event access
/// without an [`App`], which `Backend` deliberately does not expose. Same
/// applies to `run_receive_stream` and `run_watch`.
async fn run_send_oneshot<H: Headless>(
    engine: &mut H,
    recipient: &str,
    body: &str,
) -> Result<bool> {
    let (target, is_group) = oneshot_target(recipient);
    let token = match engine.send_text(&target, body, is_group).await {
        Ok(token) => token,
        // It may have stopped already; then its own reason says more.
        Err(e) => {
            return Err(engine
                .finish()
                .await
                .map_or(e, |hint| anyhow::anyhow!("{hint}")));
        }
    };

    let mut held = None;
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match engine.next_event().await {
                Some(signal::types::SignalEvent::SendTimestamp { token: t, .. }) if t == token => {
                    return Some(true);
                }
                Some(signal::types::SignalEvent::SentPartly {
                    token: t,
                    undelivered,
                    total,
                    ..
                }) if t == token => {
                    eprintln!("not delivered to {} of {total}", undelivered.len());
                    return Some(true);
                }
                Some(signal::types::SignalEvent::SendFailed { token: t, why }) if t == token => {
                    held = handlers::outcome::held_text(&why);
                    return Some(false);
                }
                Some(_) => continue,
                None => return None, // engine stopped (child exited)
            }
        }
    })
    .await;

    let hint = engine.finish().await;
    // There is nobody to ask here (#1012).
    if let Some(held) = held {
        anyhow::bail!(held);
    }
    match outcome {
        // It also fails when the engine stops before it answers.
        Ok(Some(ok)) => match hint {
            Some(hint) if !ok => Err(anyhow::anyhow!("{hint}")),
            _ => Ok(ok),
        },
        Ok(None) => Err(match hint {
            Some(hint) => anyhow::anyhow!("{hint}"),
            None => anyhow::anyhow!(
                "{} disconnected before confirming the send",
                backend::ACTIVE_ENGINE_NAME
            ),
        }),
        Err(_) => Err(match hint {
            Some(hint) => anyhow::anyhow!("{hint}"),
            None => anyhow::anyhow!("timed out waiting for send confirmation"),
        }),
    }
}

/// Resolve the message database path for `config` (#260): the custom `db_path`
/// (absolute as-is, relative under the data dir) or the default `siggy.db`. Does
/// not perform the legacy signal-tui.db rename (that is a startup-only concern).
fn resolve_db_path(config: &Config) -> std::path::PathBuf {
    let db_dir = dirs::data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("siggy");
    match config.db_path.as_deref().filter(|p| !p.is_empty()) {
        Some(custom) => {
            let p = std::path::Path::new(custom);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                db_dir.join(p)
            }
        }
        None => db_dir.join("siggy.db"),
    }
}

/// Stream incoming messages to stdout, one tab-separated line each
/// (`timestamp_ms`, sender, group-id-or-empty, body), until the engine
/// stops or the user interrupts (Ctrl-C) (#257). Outgoing/sync and
/// body-less (attachment-only) messages are skipped; the body has control
/// characters stripped so each message stays a single clean line.
async fn run_receive_stream<H: Headless>(engine: &mut H) -> Result<()> {
    use std::io::Write;
    loop {
        match engine.next_event().await {
            Some(
                signal::types::SignalEvent::MessageReceived(msg)
                | signal::types::SignalEvent::PollCreated { message: msg, .. },
            ) => {
                if msg.is_outgoing {
                    continue;
                }
                if let Some(body) = msg.body.as_deref().filter(|b| !b.is_empty()) {
                    let clean = debug_log::strip_control_chars(body, false);
                    let group = msg.group_id.as_deref().unwrap_or("");
                    println!(
                        "{}\t{}\t{}\t{}",
                        msg.timestamp.timestamp_millis(),
                        msg.source,
                        group,
                        clean
                    );
                    let _ = std::io::stdout().flush();
                }
            }
            None => break,
            Some(_) => {}
        }
    }
    // If the engine stopped for a recognised reason (account lock held by
    // another instance, not registered), report it instead of exiting cleanly.
    match engine.finish().await {
        Some(hint) => Err(anyhow::anyhow!("{hint}")),
        None => Ok(()),
    }
}

/// Headless trigger mode (#615): evaluate `triggers.toml` rules over the
/// incoming stream and execute their actions, logging one line per firing.
/// For 1:1 chats the conversation "name" is the phone number here (no
/// contact list without the TUI), so `conversation` filters should use ids.
async fn run_watch(config: &Config) -> Result<()> {
    let mut engine = trigger::TriggerEngine::load_default();
    for warning in &engine.warnings {
        eprintln!("warning: {warning}");
    }
    if engine.rule_count() == 0 {
        let path = trigger::TriggerEngine::rules_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "triggers.toml".to_string());
        anyhow::bail!("no trigger rules loaded; create {path}");
    }
    println!("watching with {} rule(s)", engine.rule_count());

    let mut client = backend::headless::start(config).await?;
    watch(&mut client, &mut engine).await
}

/// How long `--watch` waits for the contact list.
const CONTACTS_TIMEOUT: Duration = Duration::from_secs(30);

/// The loop of [`run_watch`]. Rules only fire for strangers if they say so
/// (#945). If that matters for a message, and its sender isn't known to be a
/// contact, it waits for a fresh contact list. Without one, they count as a
/// stranger. A group counts as accepted: nothing here tells.
async fn watch<H: Headless>(client: &mut H, engine: &mut trigger::TriggerEngine) -> Result<()> {
    let mut contacts = std::collections::HashSet::new();
    let mut waiting: Vec<signal::types::SignalMessage> = Vec::new();
    let mut deadline = tokio::time::Instant::now();
    let mut replies = Replies::default();
    loop {
        let event = if waiting.is_empty() {
            client.next_event().await
        } else {
            match tokio::time::timeout_at(deadline, client.next_event()).await {
                Ok(event) => event,
                Err(_) => Some(signal::types::SignalEvent::Error(
                    "listContacts: no answer".to_string(),
                )),
            }
        };
        match event {
            Some(
                signal::types::SignalEvent::MessageReceived(msg)
                | signal::types::SignalEvent::PollCreated { message: msg, .. },
            ) => {
                let known = msg.is_outgoing
                    || msg.group_id.is_some()
                    || contacts.contains(&msg.source)
                    || !with_trigger_context(&msg, false, |ctx| engine.acceptance_matters(ctx));
                if known {
                    // Unless acceptance doesn't matter, they are accepted.
                    fire_triggers(client, engine, &mut replies, &msg, true).await;
                    continue;
                }
                if !waiting.is_empty() {
                    waiting.push(msg); // the list is on its way
                    continue;
                }
                match client.request_contacts().await {
                    Ok(true) => {
                        deadline = tokio::time::Instant::now() + CONTACTS_TIMEOUT;
                        waiting.push(msg);
                    }
                    Ok(false) => fire_triggers(client, engine, &mut replies, &msg, true).await,
                    Err(e) => {
                        eprintln!("can't read the contacts: {e}");
                        fire_triggers(client, engine, &mut replies, &msg, false).await;
                    }
                }
            }
            Some(signal::types::SignalEvent::ContactList(list)) => {
                contacts = list
                    .into_iter()
                    .flat_map(|contact| [contact.number, contact.uuid])
                    .flatten()
                    .collect();
                for msg in std::mem::take(&mut waiting) {
                    let accepted = contacts.contains(&msg.source);
                    fire_triggers(client, engine, &mut replies, &msg, accepted).await;
                }
            }
            Some(signal::types::SignalEvent::Error(e))
                if !waiting.is_empty() && e.starts_with("listContacts:") =>
            {
                eprintln!("can't read the contacts, so new senders count as strangers: {e}");
                for msg in std::mem::take(&mut waiting) {
                    fire_triggers(client, engine, &mut replies, &msg, false).await;
                }
            }
            Some(event) => replies.confirm(&event),
            None => break,
        }
    }
    for (conv_id, _) in replies.0.values() {
        eprintln!("reply to {conv_id} was not confirmed");
    }
    match client.finish().await {
        Some(hint) => Err(anyhow::anyhow!("{hint}")),
        None => Ok(()),
    }
}

/// What the rules see of a message.
fn with_trigger_context<T>(
    msg: &signal::types::SignalMessage,
    accepted: bool,
    f: impl FnOnce(&trigger::MessageContext<'_>) -> T,
) -> T {
    let conv_id = msg.group_id.as_deref().unwrap_or(&msg.source);
    let sender_name = msg
        .source_name
        .as_deref()
        .and_then(|name| person_name::shown_name(name, &msg.source));
    f(&trigger::MessageContext {
        body: msg.body.as_deref().unwrap_or_default(),
        sender_id: &msg.source,
        sender_name: sender_name.as_deref(),
        conv_id,
        conv_name: msg.group_name.as_deref().unwrap_or(conv_id),
        is_group: msg.group_id.is_some(),
        is_outgoing: msg.is_outgoing,
        accepted,
        timestamp_ms: msg.timestamp.timestamp_millis(),
    })
}

/// The replies of `--watch` on their way: to which chat, and the text. Only
/// the engine's answer tells whether one was sent (#930).
#[derive(Default)]
struct Replies(std::collections::HashMap<signal::types::SendToken, (String, String)>);

impl Replies {
    fn confirm(&mut self, event: &signal::types::SignalEvent) {
        use signal::types::SignalEvent::{SendFailed, SendTimestamp, SentPartly};
        use std::io::Write;
        let (SendTimestamp { token, .. } | SentPartly { token, .. } | SendFailed { token, .. }) =
            event
        else {
            return;
        };
        let Some((conv_id, text)) = self.0.remove(token) else {
            return;
        };
        if let SendFailed { why, .. } = event {
            let why = why.error.as_deref().unwrap_or("rejected");
            eprintln!("reply to {conv_id} failed: {why}");
            return;
        }
        if let SentPartly {
            undelivered, total, ..
        } = event
        {
            let missed = undelivered.len();
            eprintln!("reply to {conv_id} not delivered to {missed} of {total}");
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        println!("{now_ms}\treply\t{conv_id}\t{text}");
        let _ = std::io::stdout().flush();
    }
}

/// Run the rules on a message and do what they say, with one line per action.
/// That of a reply follows once it is sent ([`Replies`]).
async fn fire_triggers<H: Headless>(
    client: &mut H,
    engine: &mut trigger::TriggerEngine,
    replies: &mut Replies,
    msg: &signal::types::SignalMessage,
    accepted: bool,
) {
    use std::io::Write;
    let actions = with_trigger_context(msg, accepted, |ctx| engine.evaluate(ctx, Instant::now()));
    for action in actions {
        let now_ms = chrono::Utc::now().timestamp_millis();
        match action {
            trigger::TriggerAction::Reply {
                conv_id,
                is_group,
                text,
            } => match client.send_text(&conv_id, &text, is_group).await {
                Ok(token) => {
                    replies.0.insert(token, (conv_id, text));
                }
                Err(e) => eprintln!("reply to {conv_id} failed: {e}"),
            },
            trigger::TriggerAction::Run { argv, stdin_json } => {
                match trigger::execute_run(&argv, stdin_json) {
                    Ok(()) => println!("{now_ms}\trun\t{}", argv.join(" ")),
                    Err(e) => eprintln!("run {} failed: {e}", argv.join(" ")),
                }
            }
        }
    }
    let _ = std::io::stdout().flush();
}

/// Pure core of the `--check` verdict (plan U5, #640): exit code plus the
/// actionable stderr hint, from the probe results. `link_state` is `None`
/// when the registration probe was skipped because it could not succeed
/// (missing binary or no account configured). Ready requires an actual
/// [`LinkState::Linked`] answer - `--check` used to report "ready" without
/// verifying registration at all (flow gap G1).
fn check_verdict(
    found: bool,
    account_ok: bool,
    link_state: Option<LinkState>,
) -> (i32, Option<&'static str>) {
    let ready = found && account_ok && link_state == Some(LinkState::Linked);
    let hint = match link_state {
        // Same phrasing as cli_stderr_hint's unregistered case, so every
        // surface gives the same recovery instruction.
        Some(LinkState::Unlinked) => {
            Some("this account is not registered - run `siggy --setup` to link a device")
        }
        Some(LinkState::Corrupt) => Some(
            "local account data is unusable - run `siggy --reset-account`, then `siggy --setup`",
        ),
        _ => None,
    };
    (if ready { 0 } else { 1 }, hint)
}

/// The version and the engine, so that a bug report names both (#644). The
/// version stays the second word, for scripts.
fn version_line() -> String {
    let (version, engine) = (env!("CARGO_PKG_VERSION"), backend::ACTIVE_ENGINE_NAME);
    format!("siggy {version} ({engine})")
}

/// Non-interactive setup health report for scripts/CI (#257; rewritten on the
/// adapter's link-state probe in #640 U5). Plain stdout, no TUI. Reports the
/// active engine and, when it can be probed, the account's actual link
/// state; exit 0 only when the binary is found, an account is set, and that
/// account is registered. Note: the registration probe spawns a one-shot
/// signal-cli, so it shares `--send`'s caveat - while the siggy TUI holds the
/// account lock the probe times out and reports unlinked.
async fn run_check(config: &Config, resolved_config_path: &std::path::Path) -> i32 {
    // The native engine has no other program to look for.
    let (found, location) = if backend::NEEDS_CLI_BINARY {
        let (found, location, _) = setup::check_signal_cli(&config.signal_cli_path).await;
        (found, location)
    } else {
        (true, String::new())
    };
    let account_ok = !config.account.is_empty();
    println!("{}", version_line());
    println!("backend:      {}", backend::ACTIVE_ENGINE_NAME);
    println!("config:       {}", resolved_config_path.display());
    println!(
        "account:      {}",
        if account_ok {
            config.account.as_str()
        } else {
            "(not set)"
        }
    );
    let outdated = found.then(|| engine_version::warning(&location)).flatten();
    if backend::NEEDS_CLI_BINARY {
        println!(
            "signal-cli:   {}",
            if found {
                location
            } else {
                format!("NOT FOUND (configured: {})", config.signal_cli_path)
            }
        );
    }
    println!("download dir: {}", config.download_dir.display());
    // Probe registration only when the probe can succeed: it needs the
    // binary and an account. Otherwise the report is already "not ready".
    let link_state = if found && account_ok {
        let state = backend::probe_link_state(config).await;
        println!(
            "link:         {}",
            match state {
                LinkState::Linked => "linked",
                LinkState::Unlinked => "NOT LINKED",
                LinkState::Corrupt => "CORRUPT",
            }
        );
        Some(state)
    } else {
        None
    };
    let (exit_code, hint) = check_verdict(found, account_ok, link_state);
    println!(
        "status:       {}",
        if exit_code == 0 { "ready" } else { "not ready" }
    );
    if let Some(outdated) = outdated {
        eprintln!("{outdated}");
    }
    if let Some(hint) = hint {
        eprintln!("{hint}");
    }
    exit_code
}

/// Whether the session should auto-lock now (#438). `timeout_mins == 0` disables
/// it; otherwise lock once keyboard `idle` reaches that many minutes and we are
/// not already locked. Only keypresses reset idle (the caller excludes mouse
/// motion), so a wireless mouse on a desk can't hold the lock open forever.
fn should_auto_lock(timeout_mins: u64, idle: Duration, already_locked: bool) -> bool {
    timeout_mins > 0 && !already_locked && idle >= Duration::from_secs(timeout_mins * 60)
}

/// Whether the rendered frame should be privacy-scrambled after keyboard
/// inactivity. The caller clears `privacy_scrambled` on the next keypress.
fn should_scramble_privacy(timeout_secs: u64, idle: Duration, already_scrambled: bool) -> bool {
    timeout_secs > 0 && !already_scrambled && idle >= Duration::from_secs(timeout_secs)
}

/// Whether the startup contact sync has run past its grace period without
/// completing (`loading` still true). Pure, like `should_auto_lock`, so the
/// watchdog decision can be unit-tested without driving the event loop.
fn startup_sync_timed_out(loading: bool, elapsed: Duration) -> bool {
    loading && elapsed >= STARTUP_SYNC_TIMEOUT
}

/// Decide whether an Omarchy theme reload is warranted, and what mtime stamp
/// should be remembered afterward.
///
/// `current_stamp` must already reflect the post-change state on disk --
/// callers only invoke this once they have something worth checking (a fired
/// signal, or a due periodic poll), and by the time a signal is observed the
/// write it announces has already landed. Verified, not assumed (#697 review
/// Finding 6): in `/usr/share/omarchy/bin/omarchy-theme-set` (Omarchy
/// 4.0.0.alpha), the directory swap (`mv "$NEXT_THEME_PATH"
/// "$CURRENT_THEME_PATH"`, line 293) and the `theme.name` write (`echo
/// "$THEME_NAME" >.../theme.name`, line 296) both happen before the script
/// fires `omarchy-hook theme-set "$THEME_NAME"` (line 339), which is what
/// runs the installed `pkill -USR1 siggy` hook. The returned stamp is always
/// `current_stamp`, whether or not `changed` is true: a `signal_fired`
/// reload still stores the fresh value, so the very next scheduled mtime
/// check compares against reality instead of a stale, pre-signal stamp and
/// firing a redundant reload for the same change (#697 review finding).
///
/// Pure and I/O-free so the decision is unit-testable without a filesystem.
fn theme_poll_decision(
    signal_fired: bool,
    previous_stamp: Option<SystemTime>,
    current_stamp: Option<SystemTime>,
) -> (bool, Option<SystemTime>) {
    let changed = signal_fired || current_stamp != previous_stamp;
    (changed, current_stamp)
}

/// Set restrictive permissions (0600) on a sensitive file (Unix only).
#[cfg(unix)]
fn set_file_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

// On Windows there is no portable chmod equivalent, so siggy relies on the
// default per-user ACLs that Windows applies to the profile directories these
// files live under (%APPDATA%, %USERPROFILE%, %LOCALAPPDATA%): other standard
// users cannot read them, though local administrators still can. Setting an
// owner-only DACL would mean linking the Win32 security APIs and could lock a
// user out of their own files if SID resolution failed, so the reliance is
// documented in docs/src/user-guide/security.md instead (#504).
#[cfg(not(unix))]
fn set_file_permissions(_path: &std::path::Path) {}

/// Set restrictive permissions (0700) on a sensitive directory (Unix only).
#[cfg(unix)]
fn set_dir_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

// No-op on Windows for the same reason as `set_file_permissions` above.
#[cfg(not(unix))]
fn set_dir_permissions(_path: &std::path::Path) {}

/// Handle type for the Omarchy theme-change signal (SIGUSR1). SIGUSR1 itself
/// is unix-only, but this alias lets `Option<ThemeSignal>` flow unconditionally
/// through `run_main_flow` -> `run_with_engine` -> `run_app` without `#[cfg]`
/// on every parameter and call site along the way. On non-unix targets
/// `Infallible` has no values, so the `Option` is always `None` and nothing
/// signal-related is ever constructed or reachable there.
#[cfg(unix)]
type ThemeSignal = tokio::signal::unix::Signal;
#[cfg(not(unix))]
type ThemeSignal = std::convert::Infallible;

#[tokio::main]
async fn main() -> Result<()> {
    // Parse CLI args
    let args: Vec<String> = std::env::args().collect();
    let mut config_path: Option<&str> = None;
    let mut account: Option<String> = None;
    let mut force_setup = false;
    let mut demo_mode = false;
    let mut incognito = false;
    let mut debug = false;
    let mut debug_full = false;
    let mut reset_lock = false;
    let mut reset_account = false;
    let mut check = false;
    let mut list = false;
    let mut receive = false;
    let mut watch = false;
    let mut send_args: Option<(String, String)> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-c" | "--config" => {
                if i + 1 < args.len() {
                    config_path = Some(&args[i + 1]);
                    i += 2;
                } else {
                    eprintln!("--config requires a path argument");
                    std::process::exit(1);
                }
            }
            "-a" | "--account" => {
                if i + 1 < args.len() {
                    account = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    eprintln!("--account requires a phone number");
                    std::process::exit(1);
                }
            }
            "--setup" => {
                force_setup = true;
                i += 1;
            }
            "--demo" => {
                demo_mode = true;
                i += 1;
            }
            "--incognito" => {
                incognito = true;
                i += 1;
            }
            "--debug" => {
                debug = true;
                i += 1;
            }
            "--debug-full" => {
                debug_full = true;
                i += 1;
            }
            "--reset-lock" => {
                reset_lock = true;
                i += 1;
            }
            "--reset-account" => {
                reset_account = true;
                i += 1;
            }
            "--check" => {
                check = true;
                i += 1;
            }
            "--list" => {
                list = true;
                i += 1;
            }
            "--receive" => {
                receive = true;
                i += 1;
            }
            "--watch" => {
                watch = true;
                i += 1;
            }
            "--send" => {
                if i + 2 < args.len() {
                    send_args = Some((args[i + 1].clone(), args[i + 2].clone()));
                    i += 3;
                } else {
                    eprintln!("--send requires <recipient> <message>");
                    std::process::exit(2);
                }
            }
            "--help" => {
                eprintln!("siggy - Terminal Signal client");
                eprintln!();
                eprintln!("Usage: siggy [OPTIONS]");
                eprintln!();
                eprintln!("Options:");
                eprintln!(
                    "  -a, --account <NUMBER>  Phone number (E.164 format); not saved. Env: SIGGY_ACCOUNT"
                );
                eprintln!("  -c, --config <PATH>     Config file path");
                eprintln!("      --setup             Run first-time setup wizard");
                eprintln!(
                    "      --demo              Launch with dummy data (no signal-cli needed)"
                );
                eprintln!("      --incognito         No local message storage (in-memory only)");
                eprintln!("      --debug             Write debug log (PII redacted)");
                eprintln!("      --debug-full        Write debug log (full, unredacted)");
                eprintln!("      --reset-lock        Delete the session-lock passphrase and exit");
                eprintln!(
                    "      --reset-account     Clear local signal-cli account data (for a clean relink) and exit"
                );
                eprintln!(
                    "      --check             Print a setup health report and exit (0 = ready)"
                );
                eprintln!("      --send <TO> <MSG>   Send one message non-interactively and exit");
                eprintln!(
                    "      --list              List cached conversations (tab-separated) and exit"
                );
                eprintln!(
                    "      --receive           Stream incoming messages (tab-separated) until interrupted"
                );
                eprintln!("  -V, --version           Print version and exit");
                eprintln!("      --help              Show this help");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                // On stdout for scripts/CI (#257).
                println!("{}", version_line());
                std::process::exit(0);
            }
            _ => {
                eprintln!("Unknown argument: {}", args[i]);
                std::process::exit(1);
            }
        }
    }

    if debug_full {
        debug_log::enable_full();
        debug_log::log("=== siggy debug session started (full/unredacted) ===");
    } else if debug {
        debug_log::enable();
        debug_log::log("=== siggy debug session started (PII redacted) ===");
    }

    // Load config
    let resolved_config_path = match config_path {
        Some(p) => std::path::PathBuf::from(p),
        None => Config::default_config_path(),
    };

    if reset_lock {
        let hash_path = domain::lock_hash_path(&resolved_config_path);
        if hash_path.exists() {
            std::fs::remove_file(&hash_path)?;
            println!("Removed lock hash: {}", hash_path.display());
        } else {
            println!(
                "No lock hash to remove (looked for {})",
                hash_path.display()
            );
        }
        return Ok(());
    }

    // Account precedence (#719): -a > SIGGY_ACCOUNT > secrets file > legacy
    // config.toml. load() resolves the last three; -a is session-only.
    let mut config = Config::load(config_path)?;
    config.apply_cli_account(account);

    // Refuse to run with `proxy` set (#656): the old passthrough used a
    // signal-cli flag that never existed, and every other spawn (linking,
    // --check probes) ignored the proxy entirely. Erroring out here beats
    // silently sending traffic the user asked to proxy out directly.
    if let Some(msg) = config.proxy_unsupported_error() {
        eprintln!("{msg}");
        std::process::exit(1);
    }

    // Non-interactive counterpart to the relink guard (#603/#607): clear stale
    // local signal-cli account data so a subsequent `--setup` can relink from a
    // clean slate. Exits without launching the TUI. Note: this only removes
    // local data; a server-side conflict also needs old devices removed on the
    // phone.
    if reset_account {
        if config.account.is_empty() {
            eprintln!("no account configured; nothing to reset");
            std::process::exit(1);
        }
        native_instance_guard_or_exit(&config);
        if !setup::account_exists_locally(&config.account) {
            println!("No local account data found for {}.", config.account);
            std::process::exit(0);
        }
        match setup::delete_local_account_data(&config).await {
            Ok(()) => {
                println!(
                    "Cleared local signal-cli account data for {}. Run `siggy --setup` to relink.",
                    config.account
                );
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("failed to clear account data: {e}");
                std::process::exit(1);
            }
        }
    }

    // Non-interactive setup health report for scripts/CI (#257). Exit 0 only
    // when signal-cli is detected, an account is set, and the account is
    // actually registered (#640 U5 - the old report never checked the link).
    if check {
        native_instance_guard_or_exit(&config);
        std::process::exit(run_check(&config, &resolved_config_path).await);
    }

    // Non-interactive conversation list for scripts (#257). Reads the cached DB
    // (no signal-cli spawn) and prints tab-separated rows: unread, type, name, id
    // -- no header, so it pipes cleanly into grep/cut/awk.
    if list {
        let db_path = resolve_db_path(&config);
        if !db_path.exists() {
            eprintln!(
                "no database at {} (run siggy once to create it)",
                db_path.display()
            );
            std::process::exit(1);
        }
        let db = db::Database::open(&db_path)?;
        for c in db.load_conversations(1)? {
            let kind = if c.is_group { "group" } else { "dm" };
            println!("{}\t{}\t{}\t{}", c.unread, kind, c.name, c.id);
        }
        std::process::exit(0);
    }

    // Non-interactive incoming-message stream for scripts (#257). Runs until
    // the engine stops or Ctrl-C; no TUI.
    if receive {
        account_instance_guard_or_exit(&config);
        let result = match backend::headless::start(&config).await {
            Ok(mut engine) => run_receive_stream(&mut engine).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("receive failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // Headless trigger mode (#615). Mutually exclusive with the TUI on the
    // same account: signal-cli allows one process per account.
    if watch {
        account_instance_guard_or_exit(&config);
        match run_watch(&config).await {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("watch failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // Non-interactive one-shot send for scripts/cron (#257). No TUI; exit 0 on
    // confirmed send, 1 on rejection/timeout/error.
    if let Some((recipient, body)) = send_args {
        account_instance_guard_or_exit(&config);
        let result = match backend::headless::start_send_only(&config).await {
            Ok(mut engine) => run_send_oneshot(&mut engine, &recipient, &body).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(true) => {
                println!("sent");
                std::process::exit(0);
            }
            Ok(false) => {
                eprintln!(
                    "send failed: {} rejected the message",
                    backend::ACTIVE_ENGINE_NAME
                );
                std::process::exit(1);
            }
            Err(e) => {
                eprintln!("send failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // Disable the default Windows Ctrl+C handler for the TUI only — crossterm
    // captures it as a key event in raw mode, so the OS handler would just cause
    // a noisy exit. Done here (not at startup) so non-interactive commands above
    // (--receive etc.) stay interruptible with Ctrl-C.
    #[cfg(windows)]
    unsafe {
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: usize, add: i32) -> i32;
        }
        SetConsoleCtrlHandler(0, 1);
    }

    // Register the SIGUSR1 handler as early as possible in the process --
    // before raw mode, the alternate screen, the first-run setup wizard, QR
    // device linking (which can wait on the user for minutes), the
    // signal-cli JVM spawn, and `App::load_from_db` all run. POSIX's default
    // disposition for SIGUSR1 is Term, so every one of those steps is a
    // window in which an Omarchy `pkill -USR1 siggy` theme-set hook (see
    // README.md) would kill the process outright, bypassing the terminal
    // restore below and leaving the user's shell in raw mode inside the
    // alternate screen (#697 review Finding 1: CRITICAL). `signal()`
    // installs the handler synchronously, so calling it here replaces the
    // process-wide disposition before any of those windows opens; a failure
    // to register (any non-unix target, or a unix host that rejects it)
    // degrades gracefully -- theme following over SIGUSR1 just never fires,
    // exactly as before this fix.
    #[cfg(unix)]
    let theme_signal: Option<ThemeSignal> = {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::user_defined1()).ok()
    };
    #[cfg(not(unix))]
    let theme_signal: Option<ThemeSignal> = None;

    // Fail fast on a second native instance (#685) while stderr is still a
    // plain terminal. run_with_engine re-checks after the setup wizard, which
    // may change the account.
    if !demo_mode {
        account_instance_guard_or_exit(&config);
        native_instance_guard_or_exit(&config);
    }

    // Set up terminal BEFORE anything else so all errors render in the TUI
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if config.mouse_enabled {
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
    } else {
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    }
    let backend = WideGlyphBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Run the main flow inside a closure so we can always restore the terminal
    let result = run_main_flow(
        &mut terminal,
        &mut config,
        force_setup,
        demo_mode,
        incognito,
        &resolved_config_path,
        theme_signal,
    )
    .await;

    // Restore terminal
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    terminal.show_cursor()?;

    if let Err(e) = result {
        eprintln!("Error: {e:?}");
        std::process::exit(1);
    }

    Ok(())
}

async fn run_main_flow(
    terminal: &mut Terminal<AppBackend>,
    config: &mut Config,
    force_setup: bool,
    demo_mode: bool,
    incognito: bool,
    config_path: &std::path::Path,
    theme_signal: Option<ThemeSignal>,
) -> Result<()> {
    if demo_mode {
        let database = db::Database::open_in_memory()?;
        let demo_config = Config {
            account: "+15551234567".to_string(),
            ..Config::default()
        };
        return run_app(
            terminal,
            backend::DemoBackend,
            &demo_config,
            database,
            false,
            config_path,
            theme_signal,
        )
        .await;
    }

    // Run setup wizard if needed
    let mut setup_handled_linking = false;
    if config.needs_setup() || force_setup {
        match setup::run_setup(terminal, config, force_setup).await? {
            SetupResult::Completed(new_config) => {
                *config = *new_config;
                setup_handled_linking = true;
            }
            SetupResult::Skipped => {}
            SetupResult::Cancelled => {
                return Ok(());
            }
        }
    }

    // Create download directory
    if !config.download_dir.exists() {
        std::fs::create_dir_all(&config.download_dir)?;
        set_dir_permissions(&config.download_dir);
    }

    // Open database (in-memory for incognito mode)
    let database = if incognito {
        db::Database::open_in_memory()?
    } else {
        let data_root = dirs::data_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
        let db_dir = data_root.join("siggy");
        let old_db_dir = data_root.join("signal-tui");
        fs_migrate::migrate_path(&old_db_dir, &db_dir);

        std::fs::create_dir_all(&db_dir)?;
        set_dir_permissions(&db_dir);
        let db_path = resolve_db_path(config);
        if config
            .db_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .is_some()
        {
            // Custom per-account db (#260) may live outside db_dir; ensure its
            // parent exists. No legacy rename - that only applies to the default.
            if let Some(parent) = db_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
        } else {
            fs_migrate::migrate_path(&db_dir.join("signal-tui.db"), &db_path);
        }
        set_file_permissions(&db_path);
        db::Database::open(&db_path)?
    };

    // In incognito mode, redirect attachments to a temp directory
    let incognito_tmp_dir = if incognito {
        let tmp = std::env::temp_dir().join(format!("siggy-incognito-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        set_dir_permissions(&tmp);
        config.download_dir = tmp.clone();
        Some(tmp)
    } else {
        None
    };

    // Everything from engine spawn to engine shutdown is cfg-dispatched
    // (#642 U9): the two engines have different lifecycles (signal-cli owns
    // a child process the adapter borrows; native owns its engine thread
    // outright), so each gets its own helper instead of a shared shape with
    // holes in it.
    let result = run_with_engine(
        terminal,
        config,
        database,
        incognito,
        config_path,
        setup_handled_linking,
        theme_signal,
    )
    .await;

    // Clean up incognito temp directory
    if let Some(ref tmp) = incognito_tmp_dir {
        let _ = std::fs::remove_dir_all(tmp);
    }

    result
}

/// signal-cli engine lifecycle (extracted verbatim from `run_main_flow` in
/// #642 U9): spawn the child, sniff registration, fall back to the linking
/// flow when unlinked, run the app on the borrowing adapter, shut down.
#[cfg(feature = "signal-cli-backend")]
async fn run_with_engine(
    terminal: &mut Terminal<AppBackend>,
    config: &mut Config,
    database: db::Database,
    incognito: bool,
    config_path: &std::path::Path,
    setup_handled_linking: bool,
    theme_signal: Option<ThemeSignal>,
) -> Result<()> {
    // Single-instance guard (#814): a no-op when main() already took it, but
    // the setup wizard may have just chosen a different account.
    if let Err(msg) = account_instance_guard(config) {
        show_error_screen(
            terminal,
            &format!("Failed to Start {}", backend::ACTIVE_ENGINE_NAME),
            &msg,
        )
        .await?;
        return Ok(());
    }

    // Spawn signal-cli backend directly (skip the old pre-flight check that spawned
    // a throwaway JVM process). If the account isn't registered, signal-cli will exit
    // quickly and we fall back to the linking flow.
    let mut signal_client = match SignalClient::spawn(config).await {
        Ok(client) => client,
        Err(e) => {
            let msg = format!("{e}");
            show_error_screen(
                terminal,
                &format!("Failed to Start {}", backend::ACTIVE_ENGINE_NAME),
                &msg,
            )
            .await?;
            return Ok(());
        }
    };

    // Registration gating goes through the adapter's link-state sniff
    // (#640 U5, flow gap G1): the 500ms child-exit window and stderr read
    // live in backend::signal_cli now, so main no longer interprets process
    // behavior. Anything short of Linked falls back to the linking flow.
    if !setup_handled_linking
        && backend::signal_cli::SignalCliBackend::startup_link_state(&mut signal_client).await
            != LinkState::Linked
    {
        signal_client.shutdown().await?;

        match setup::offer_account_reset(terminal, config).await? {
            setup::BeforeLinking::Link => match link::run_linking_flow(terminal, config).await {
                Ok(link::LinkResult::Success) => {}
                Ok(link::LinkResult::Cancelled) => {
                    return Ok(());
                }
                Err(e) => {
                    let msg = format!("{e}");
                    show_error_screen(terminal, "Device Linking Failed", &msg).await?;
                    return Ok(());
                }
            },
            setup::BeforeLinking::AlreadyLinked => {}
            setup::BeforeLinking::Back => return Ok(()),
        }

        // Re-spawn after successful linking
        signal_client = match SignalClient::spawn(config).await {
            Ok(client) => client,
            Err(e) => {
                let msg = format!("{e}");
                show_error_screen(
                    terminal,
                    &format!("Failed to Start {}", backend::ACTIVE_ENGINE_NAME),
                    &msg,
                )
                .await?;
                return Ok(());
            }
        };
    }

    // Run the app
    // ActiveBackend is the cfg-selected engine (signal-cli today, see
    // src/backend/). It borrows the client: run_with_engine keeps ownership
    // because shutdown happens after run_app returns.
    let result = run_app(
        terminal,
        backend::ActiveBackend::new(&mut signal_client),
        config,
        database,
        incognito,
        config_path,
        theme_signal,
    )
    .await;

    // Shut down signal-cli
    signal_client.shutdown().await?;

    result
}

/// Native engine lifecycle (#642): registration gating through the store
/// probe, fall back to the native linking flow when unlinked (U10), then
/// run the UI. Still the receive/send stub adapter until U11/U12; there is
/// no engine process to spawn or shut down - the linking session owns its
/// own thread and the store is the only persistent artifact.
#[cfg(feature = "native-backend")]
async fn run_with_engine(
    terminal: &mut Terminal<AppBackend>,
    config: &mut Config,
    database: db::Database,
    incognito: bool,
    config_path: &std::path::Path,
    setup_handled_linking: bool,
    theme_signal: Option<ThemeSignal>,
) -> Result<()> {
    // Same gate order as the signal-cli arm: anything short of Linked falls
    // back to the linking flow. Corrupt also lands here - the flow's
    // provisioning restart clears the registration row (presage calls
    // clear_registration at session start), which is the native equivalent
    // of the #603 relink path.
    //
    // Single-instance guards first (#685, #814): no-ops when main() already
    // took them, but the setup wizard may have just chosen a different account.
    if let Err(msg) = account_instance_guard(config) {
        show_error_screen(
            terminal,
            &format!("Failed to Start {}", backend::ACTIVE_ENGINE_NAME),
            &msg,
        )
        .await?;
        return Ok(());
    }
    if let Err(e) = backend::native::store::lock_account(&config.account) {
        show_error_screen(
            terminal,
            &format!("Failed to Start {}", backend::ACTIVE_ENGINE_NAME),
            &e.to_string(),
        )
        .await?;
        return Ok(());
    }
    if !setup_handled_linking
        && backend::native::NativeBackend::link_state(config).await != LinkState::Linked
    {
        match link::run_linking_flow(terminal, config).await {
            Ok(link::LinkResult::Success) => {}
            Ok(link::LinkResult::Cancelled) => {
                return Ok(());
            }
            Err(e) => {
                let msg = format!("{e}");
                show_error_screen(terminal, "Device Linking Failed", &msg).await?;
                return Ok(());
            }
        }
    }

    run_app(
        terminal,
        backend::ActiveBackend::new(),
        config,
        database,
        incognito,
        config_path,
        theme_signal,
    )
    .await
}

/// Show a full-screen error in the TUI instead of crashing to stderr.
async fn show_error_screen(
    terminal: &mut Terminal<AppBackend>,
    title: &str,
    message: &str,
) -> Result<()> {
    let title = title.to_string();
    let message = message.to_string();

    loop {
        let title = title.clone();
        let message = message.clone();
        terminal.draw(|frame| {
            let area = frame.area();

            let [_, content_area, _] = Layout::vertical([
                Constraint::Min(1),
                Constraint::Length(12),
                Constraint::Min(1),
            ])
            .flex(Flex::Center)
            .areas(area);

            let [content] = Layout::horizontal([Constraint::Percentage(70)])
                .flex(Flex::Center)
                .areas(content_area);

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Red))
                .title(format!(" {} ", title))
                .title_style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD));
            let inner = block.inner(content);
            frame.render_widget(block, content);

            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("  {message}"),
                    Style::default().fg(Color::Red),
                )),
                Line::from(""),
                Line::from(""),
                Line::from(Span::styled(
                    "  Check that signal-cli is installed and accessible.",
                    Style::default().fg(Color::Gray),
                )),
                Line::from(Span::styled(
                    "  Run with --setup to reconfigure.",
                    Style::default().fg(Color::Gray),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "  Press any key to exit",
                    Style::default().fg(Color::DarkGray),
                )),
            ];

            let paragraph = WrappedText::new(lines);
            frame.render_widget(paragraph, inner);
        })?;

        if event::poll(Duration::from_millis(100))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            return Ok(());
        }
    }
}

/// Convert a ratatui Color to a crossterm Color for direct terminal output.
fn ratatui_color_to_crossterm(c: Color) -> crossterm::style::Color {
    match c {
        Color::Reset => crossterm::style::Color::Reset,
        Color::Black => crossterm::style::Color::Black,
        Color::Red => crossterm::style::Color::DarkRed,
        Color::Green => crossterm::style::Color::DarkGreen,
        Color::Yellow => crossterm::style::Color::DarkYellow,
        Color::Blue => crossterm::style::Color::DarkBlue,
        Color::Magenta => crossterm::style::Color::DarkMagenta,
        Color::Cyan => crossterm::style::Color::DarkCyan,
        Color::Gray => crossterm::style::Color::Grey,
        Color::DarkGray => crossterm::style::Color::DarkGrey,
        Color::LightRed => crossterm::style::Color::Red,
        Color::LightGreen => crossterm::style::Color::Green,
        Color::LightYellow => crossterm::style::Color::Yellow,
        Color::LightBlue => crossterm::style::Color::Blue,
        Color::LightMagenta => crossterm::style::Color::Magenta,
        Color::LightCyan => crossterm::style::Color::Cyan,
        Color::White => crossterm::style::Color::White,
        Color::Rgb(r, g, b) => crossterm::style::Color::Rgb { r, g, b },
        Color::Indexed(i) => crossterm::style::Color::AnsiValue(i),
    }
}

/// Write OSC 8 terminal hyperlink escape sequences directly to the terminal
/// for each detected link region, bypassing ratatui's buffer.
fn emit_osc8_links(
    backend: &mut AppBackend,
    links: &[ui::LinkRegion],
    link_color: Color,
) -> Result<()> {
    if links.is_empty() {
        return Ok(());
    }
    use crossterm::style::SetBackgroundColor;
    use std::io::Write;
    queue!(backend, SavePosition)?;
    for link in links {
        queue!(backend, MoveTo(link.x, link.y))?;
        queue!(
            backend,
            SetForegroundColor(ratatui_color_to_crossterm(link_color))
        )?;
        if let Some(bg) = link.bg {
            // Preserve the background color (e.g. highlight) that ratatui rendered.
            let ct_bg = ratatui_color_to_crossterm(bg);
            queue!(backend, SetBackgroundColor(ct_bg))?;
        }
        // Sanitize URL: strip control characters to prevent terminal escape injection
        let safe_url: String = link.url.chars().filter(|c| !c.is_control()).collect();
        queue!(
            backend,
            Print(format!("\x1b]8;;{}\x07{}\x1b]8;;\x07", safe_url, link.text))
        )?;
        queue!(backend, ResetColor)?;
    }
    queue!(backend, RestorePosition)?;
    backend.flush()?;
    Ok(())
}

/// Look up or encode and cache a PNG for the given image path and cell dimensions.
/// Returns the base64-encoded PNG data, or `None` if the image can't be loaded.
fn get_or_cache_png(
    cache: &mut HashMap<String, (String, u32, u32)>,
    path: &str,
    cell_cols: u32,
    cell_rows: u32,
) -> Option<String> {
    if let Some(cached) = cache.get(path) {
        return Some(cached.0.clone());
    }
    let data = image_render::encode_native_png(std::path::Path::new(path), cell_cols, cell_rows)?;
    let b64 = data.0.clone();
    cache.insert(path.to_string(), data);
    Some(b64)
}

/// Write a single native-image escape sequence, wrapping it in tmux's DCS
/// passthrough envelope when `in_tmux` is true. Outside tmux this is a plain
/// pass-through (byte-for-byte equivalent to `write!(backend, "{seq}")`).
fn emit_passthrough_seq(backend: &mut AppBackend, seq: &str, in_tmux: bool) -> io::Result<()> {
    use std::io::Write;
    if in_tmux {
        backend.write_all(image_render::wrap_for_tmux(seq).as_bytes())
    } else {
        backend.write_all(seq.as_bytes())
    }
}

/// Overwrite previously drawn Sixel image rectangles with spaces.
///
/// This is much cheaper than clearing the whole terminal and avoids re-sending
/// current image rectangles before every Sixel payload.
fn erase_sixel_rects(backend: &mut AppBackend, images: &[app::VisibleImage]) -> Result<()> {
    if images.is_empty() {
        return Ok(());
    }
    queue!(backend, Hide, SavePosition)?;
    for img in images {
        if img.width == 0 || img.height == 0 {
            continue;
        }
        let blank = " ".repeat(img.width as usize);
        for row in 0..img.height {
            queue!(backend, MoveTo(img.x, img.y + row), Print(blank.as_str()))?;
        }
    }
    queue!(backend, RestorePosition, Show)?;
    Ok(())
}

/// Write native terminal image protocol escape sequences.
///
/// For Kitty: process `kitty_pending_transmits` — transmit image data and create
/// virtual placements. The actual display uses Unicode Placeholder cells embedded
/// in the ratatui buffer by `render_placeholder()`.
///
/// For iTerm2: overlay pre-resized images on top of the halfblock placeholders
/// using cursor-positioned inline image sequences.
///
/// When running inside tmux (`$TMUX` set), every Kitty (`\x1b_G…\x1b\\`) and
/// iTerm2 (`\x1b]1337;…\x07`) escape is wrapped in tmux's DCS passthrough
/// envelope so the outer terminal can still see it. Requires `tmux 3.3+` with
/// `set -g allow-passthrough on` (or `all`).
fn emit_native_images(backend: &mut AppBackend, app: &mut App) -> Result<()> {
    let protocol = app.image.image_protocol;
    if protocol == image_render::ImageProtocol::Halfblock {
        return Ok(());
    }

    use std::io::Write;
    let tmux = image_render::in_tmux();

    if protocol == image_render::ImageProtocol::Kitty {
        // Kitty Unicode Placeholders: transmit pending images and create virtual placements.
        // The placeholder cells (U+10EEEE) are already in the ratatui buffer.
        let pending = std::mem::take(&mut app.image.kitty_pending_transmits);
        if pending.is_empty() {
            return Ok(());
        }

        for (id, path, cols, rows) in &pending {
            let b64 = match get_or_cache_png(
                &mut app.image.native_image_cache,
                path,
                *cols as u32,
                *rows as u32,
            ) {
                Some(b) => b,
                None => continue,
            };

            // Transmit image data (a=t = transmit only, no display)
            let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
            for (i, chunk) in chunks.iter().enumerate() {
                let m = if i == chunks.len() - 1 { 0 } else { 1 };
                let chunk_str = std::str::from_utf8(chunk).unwrap_or("");
                let seq = if i == 0 {
                    format!("\x1b_Gf=100,a=t,i={id},q=2,m={m};{chunk_str}\x1b\\")
                } else {
                    format!("\x1b_Gm={m};{chunk_str}\x1b\\")
                };
                emit_passthrough_seq(backend, &seq, tmux)?;
            }

            // Create virtual placement (U=1 enables Unicode Placeholder mode)
            let placement = format!("\x1b_Ga=p,U=1,i={id},c={cols},r={rows},q=2\x1b\\");
            emit_passthrough_seq(backend, &placement, tmux)?;

            for old in app.image.kitty_sent.insert(*id, *cols, *rows) {
                let free = format!("\x1b_Ga=d,d=I,i={old},q=2\x1b\\");
                emit_passthrough_seq(backend, &free, tmux)?;
            }
        }

        backend.flush()?;
        return Ok(());
    }

    // Sixel: slice the cached full Sixel to the visible region (instant string op).
    if protocol == image_render::ImageProtocol::Sixel {
        if app.has_overlay() || app.image.visible_images.is_empty() {
            app.image.visible_images.clear();
            app.image.prev_visible_images.clear();
            return Ok(());
        }

        if app.image.visible_images == app.image.prev_visible_images {
            app.image.visible_images.clear();
            return Ok(());
        }

        let images = std::mem::take(&mut app.image.visible_images);
        let all_cached = images
            .iter()
            .all(|img| app.image.sixel_cache.contains_key(&img.path));
        queue!(backend, Hide, SavePosition)?;

        for img in &images {
            if img.width == 0 || img.height == 0 {
                continue;
            }
            if let Some(full_sixel) = app.image.sixel_cache.get(&img.path) {
                let sliced = image_render::slice_sixel_bands(
                    full_sixel,
                    app.image.cell_px.1,
                    img.full_height,
                    img.crop_top,
                    img.height,
                );
                if let Some(sixel) = sliced {
                    queue!(backend, MoveTo(img.x, img.y))?;
                    write!(backend, "{sixel}")?;
                }
            }
        }

        queue!(backend, RestorePosition, Show)?;
        if all_cached {
            app.image.prev_visible_images = images;
        } else {
            app.image.prev_visible_images.clear();
        }
        return Ok(());
    }

    // iTerm2: only re-render when images change (dedup avoids flicker).
    if app.image.visible_images == app.image.prev_visible_images {
        return Ok(());
    }

    if app.image.visible_images.is_empty() {
        app.image.prev_visible_images.clear();
        return Ok(());
    }

    let images = std::mem::take(&mut app.image.visible_images);

    queue!(backend, SavePosition)?;

    for img in &images {
        let b64 = match get_or_cache_png(
            &mut app.image.native_image_cache,
            &img.path,
            img.width as u32,
            img.full_height as u32,
        ) {
            Some(b) => b,
            None => continue,
        };

        // Crop when partially scrolled out of view, with caching to avoid
        // re-encoding every frame (which causes flicker in iTerm2).
        let b64 = if img.crop_top > 0 || img.height < img.full_height {
            let crop_key = (img.path.clone(), img.crop_top, img.height);
            if let Some(cached) = app.image.iterm2_crop_cache.get(&crop_key) {
                cached.clone()
            } else {
                let px_h = app
                    .image
                    .native_image_cache
                    .get(&img.path)
                    .map(|c| c.2)
                    .unwrap_or(0);
                let cropped = image_render::crop_png_vertical(
                    &b64,
                    px_h,
                    img.full_height,
                    img.crop_top,
                    img.height,
                )
                .unwrap_or(b64);
                app.image
                    .iterm2_crop_cache
                    .insert(crop_key, cropped.clone());
                cropped
            }
        } else {
            b64
        };

        queue!(backend, MoveTo(img.x, img.y))?;

        let seq = format!(
            "\x1b]1337;File=inline=1;width={};height={};preserveAspectRatio=0:{b64}\x07",
            img.width, img.height
        );
        emit_passthrough_seq(backend, &seq, tmux)?;
    }

    queue!(backend, RestorePosition)?;
    // No flush - let EndSynchronizedUpdate send everything atomically.

    app.image.prev_visible_images = images;
    Ok(())
}

async fn run_app<B: backend::Backend>(
    terminal: &mut Terminal<AppBackend>,
    mut backend: B,
    config: &Config,
    db: db::Database,
    incognito: bool,
    config_path: &std::path::Path,
    #[cfg_attr(not(unix), allow(unused_mut, unused_variables))] mut theme_signal: Option<
        ThemeSignal,
    >,
) -> Result<()> {
    let mut app = App::new(config.account.clone(), db, config_path);
    // Table-driven boolean toggles (notifications, display, messages,
    // interface) load through the shared SETTINGS table, paired with the save
    // loop in save_settings (#498).
    app.apply_settings_from_config(config);
    // Non-toggle scalar settings, copied directly.
    app.notifications.notification_preview = config.notification_preview;
    app.notifications.clipboard_clear_seconds = config.clipboard_clear_seconds;
    app.lock.privacy_scrambled = config.privacy_start_scrambled;
    app.lock.privacy_use_katakana = config.privacy_use_katakana;
    app.image.image_mode = config.image_mode.unwrap_or_default();
    app.image.image_max_width = config.image_max_width.clamp(1, 240);
    app.image.preview_image_max_width = config.preview_image_max_width.clamp(1, 240);
    app.image.image_max_height = config.image_max_height.clamp(1, 120);
    app.image.sixel_encode = image_render::SixelEncodeSettings {
        max_colors: config.sixel_max_colors.clamp(2, 256),
        diffusion: config.sixel_diffusion.clamp(0.0, 1.0),
    };
    app.incognito = incognito;
    // Thumbnail cache (#788): one dir per account DB, created on first write.
    // None in incognito or with an in-memory DB, which turns it off.
    app.image.thumbs.max_bytes = thumb_cache::mb_to_bytes(config.image_cache_max_mb);
    app.image.thumbs.dir = if incognito {
        None
    } else {
        app.db.path().and_then(|p| thumb_cache::default_dir(&p))
    };
    app.media.download_dir = config.download_dir.clone();
    app.media.audio_player = config.audio_player.clone();
    // Update check (#753): config only. Nothing here or below starts a check.
    app.media.update_check.enabled = config.update_check;
    app.media.update_check.install_method = config.install_method;
    // Message triggers (#615): loaded here (not in App::new) so tests and
    // demo mode never pick up the user's triggers.toml.
    app.triggers = trigger::TriggerEngine::load_default();
    for warning in &app.triggers.warnings {
        debug_log::logf(format_args!("triggers.toml: {warning}"));
    }
    app.sidebar_width = config.sidebar_width.clamp(14, 40);
    if config.cell_pixel_width > 0 && config.cell_pixel_height > 0 {
        app.image.cell_px = (config.cell_pixel_width, config.cell_pixel_height);
    }
    app.theme_picker.available_themes = theme::all_themes();
    app.theme = theme::find_theme(&config.theme);
    let mut kb = keybindings::find_profile(&config.keybinding_profile);
    // Rebinds are paired with the config file (#758), like its secrets file.
    let overrides = keybindings::load_overrides_from(&app.keybindings_path());
    kb.apply_overrides(&overrides);
    app.keybindings = kb;
    app.keybindings_overlay.available_profiles = keybindings::all_profile_names();
    app.settings_profiles.name = config.settings_profile.clone();
    app.settings_profiles.available = settings_profile::all_settings_profiles();
    app.load_from_db()?;
    // After load_from_db, whose expiry purge may already have evicted some.
    app.start_thumb_sweep();
    app.expiring_msg_count = app
        .store
        .conversations
        .values()
        .flat_map(|c| &c.messages)
        .filter(|m| m.expires_in_seconds > 0)
        .count();
    // KTD-10 (#643 U13): the group menu gates mutating admin ops when the
    // active backend cannot perform them. Runtime, not compile-time: --demo
    // picks DemoBackend inside the same binary.
    app.group_menu.admin_gated = !backend.supports_group_admin();
    // Same for blocks (#643 U16): they still apply locally, the copy says
    // when they cannot reach the phone.
    app.blocked.sync_gated = !backend.supports_block_sync();
    // And for what /verify and /profile can do (#999).
    app.verify.this_device_only = !backend.supports_verified_sync();
    app.profile.name_read_only = !backend.supports_profile_name_update();
    // Per-backend startup: mark connected and kick off the initial sync
    // (signal-cli), or populate the demo fixtures (see src/backend/).
    backend.startup(&mut app).await;

    // Omarchy signals a theme change the same way it does for helix and btop
    // (`pkill -USR1`). tokio's "full" feature already provides this; no new
    // dependency. Non-unix targets simply never fire. Registration itself
    // happens in `main()`, before raw mode / setup / linking / spawn -- see
    // `ThemeSignal` and the comment there (#697 review Finding 1) -- so by
    // the time we get here `theme_signal` is just the handle we were handed.

    // Fallback for users who have not installed the theme-set hook: notice a
    // theme change by the mtime of Omarchy's theme.name.
    let omarchy_name_path = theme::omarchy::theme_name_path();
    let mut omarchy_stamp = omarchy_name_path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok());
    let mut last_theme_check = Instant::now();

    let mut last_expiry_sweep = Instant::now();
    let mut last_sync_redraw = Instant::now();
    let mut owes_redraw = false;
    // Initialise far enough in the past that the spinner ticks on the very
    // first loop iteration. Without this the spinner sits on frame 0 for the
    // first 80ms after entering run_app, which on slow hardware looks like a
    // freeze before any animation starts (#426).
    let mut last_spinner_tick = Instant::now()
        .checked_sub(Duration::from_millis(80))
        .unwrap_or_else(Instant::now);
    let mut needs_redraw = true;
    // Read, but not handled before the next draw.
    let mut held_key: Option<Event> = None;
    let mut last_title: Option<String> = None;
    let mut reconnect = backend::reconnect::Supervisor::default();
    // Auto-lock idle tracking (#438): reset on every keypress (not mouse).
    let mut last_activity = Instant::now();
    let mut last_privacy_scrambled = false;
    // Startup-sync watchdog: when the loop begins, `app.loading` is still true
    // until the contact list arrives. If it never does, the timeout below clears
    // the spinner so the app does not appear hung (see STARTUP_SYNC_TIMEOUT).
    let loop_started = Instant::now();
    // Loop-rate diagnostics: only counted/logged when --debug is on. Helps
    // locate non-converging redraw triggers (see issue #408). Cheap when off.
    let mut diag_last = Instant::now();
    let mut diag_iter = 0u32;
    let mut diag_render = 0u32;
    let mut diag_term_event = 0u32;
    let mut diag_signal_event = 0u32;

    // Re-enable terminal modes — on Windows, spawning cmd.exe subprocesses
    // (signal-cli.bat, check_account_registered) can reset console input mode flags.
    if config.mouse_enabled {
        execute!(
            terminal.backend_mut(),
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
    } else {
        execute!(terminal.backend_mut(), EnableBracketedPaste)?;
    }

    loop {
        diag_iter = diag_iter.wrapping_add(1);
        // Only redraw when state has changed (avoids resetting cursor blink timer every 50ms)
        if needs_redraw {
            diag_render = diag_render.wrapping_add(1);
            let native = app.image.image_mode == crate::domain::ImageMode::Native;
            let sixel_mode =
                native && app.image.image_protocol == image_render::ImageProtocol::Sixel;
            let privacy_scrambled = app.lock.privacy_scrambled;

            if privacy_scrambled != last_privacy_scrambled {
                if sixel_mode {
                    erase_sixel_rects(terminal.backend_mut(), &app.image.prev_visible_images)?;
                }
                terminal.clear()?;
                app.image.prev_visible_images.clear();
                app.clear_kitty_placements();
                last_privacy_scrambled = privacy_scrambled;
            }

            // Always start sync update for atomic rendering (prevents cursor flicker).
            queue!(terminal.backend_mut(), BeginSynchronizedUpdate)?;

            // Force full redraw when active conversation changes (clears native image artifacts)
            let conversation_changed =
                native && app.active_conversation != app.prev_active_conversation;
            let scroll_changed = sixel_mode && app.scroll.offset != app.image.sixel_prev_scroll;
            let clear_previous_sixels =
                sixel_mode && (conversation_changed || scroll_changed || app.has_overlay());

            if conversation_changed {
                app.prev_active_conversation = app.active_conversation.clone();
                app.image.visible_images.clear();
                terminal.clear()?;
            }
            // Sixel: force full redraw when scroll changes so ratatui resends
            // ALL cells. The text output (inside sync) overwrites the terminal
            // buffer, then after EndSync our Sixel overlays at the new positions.
            // Without this, stale Sixel pixels persist at old image positions
            // because ratatui's diff only sends changed cells.
            if scroll_changed {
                app.image.sixel_prev_scroll = app.scroll.offset;
                app.image.visible_images.clear();
                terminal.clear()?;
            }
            if clear_previous_sixels {
                erase_sixel_rects(terminal.backend_mut(), &app.image.prev_visible_images)?;
                app.image.prev_visible_images.clear();
            }
            terminal.draw(|frame| ui::draw(frame, &mut app))?;
            app.scroll.drawn_offset = app.scroll.offset;
            // Post-draw work that needs cursor hidden: OSC8 links use MoveTo,
            // and non-Sixel native images write escape sequences. Sixel emit
            // happens outside sync and handles its own cursor.
            let has_post_draw = !privacy_scrambled
                && (!app.image.link_regions.is_empty() || (native && !sixel_mode));
            if has_post_draw && app.mode == InputMode::Insert {
                queue!(terminal.backend_mut(), Hide)?;
            }
            if !privacy_scrambled {
                emit_osc8_links(
                    terminal.backend_mut(),
                    &app.image.link_regions,
                    app.theme.link,
                )?;
            }
            if native && !sixel_mode && !privacy_scrambled {
                emit_native_images(terminal.backend_mut(), &mut app)?;
            }
            if has_post_draw && app.mode == InputMode::Insert {
                queue!(terminal.backend_mut(), Show)?;
            }
            execute!(terminal.backend_mut(), EndSynchronizedUpdate)?;
            // Sixel: emit AFTER sync update ends. WT composites text ON TOP
            // of Sixel within sync, so text can't clear stale pixels. Outside
            // sync, the text from ratatui's diff has already been processed,
            // and our Sixel overlays cleanly on top. SavePosition/RestorePosition
            // in emit keeps cursor at the input bar (no Hide/Show needed).
            if sixel_mode && !privacy_scrambled {
                use std::io::Write;
                emit_native_images(terminal.backend_mut(), &mut app)?;
                terminal.backend_mut().flush()?;
            }
            needs_redraw = false;
        }

        // Background image rendering: drain completed renders and spawn new ones
        if app.ensure_active_images() {
            needs_redraw = true;
        }
        // Background /preview fetch (#267): apply the result when it lands.
        if app.poll_preview_fetch() {
            needs_redraw = true;
        }
        // Manual update check (#753): apply the result when it lands.
        if app.poll_update_check() {
            needs_redraw = true;
        }
        // Voice playback progress (#618): reap the player / refresh the line.
        if app.tick_voice_playback() {
            needs_redraw = true;
        }
        // Keep the encode caches bounded (#492). Cheap O(1) length check per tick.
        app.image.enforce_cache_caps();

        // Debounced message search: keystrokes mark the query dirty; the DB
        // scan runs here once typing pauses (#491).
        if app.is_overlay(OverlayKind::Search)
            && app
                .search
                .run_if_due(app.active_conversation.as_deref(), &app.db)
        {
            needs_redraw = true;
        }

        // Animate the loading spinner on a wall-clock cadence so its speed
        // is decoupled from event-loop iteration rate. The drain loop above
        // collapses bursts of input into a single outer iteration, which
        // would otherwise tie the spinner to "events arrived" rather than
        // "time passed". 80ms = 12.5fps, brisk but not frantic.
        //
        // The counter advances whenever loading=true regardless of sync state
        // (see #426 -- otherwise the spinner appears frozen during the initial
        // sync burst). The redraw, however, only fires outside sync so the
        // sync redraw throttle (SYNC_REDRAW_INTERVAL, #326/#769) still applies.
        // During sync the spinner therefore animates at ~6-7fps (one frame per
        // throttled redraw), and at 12.5fps after sync ends.
        if app.loading && last_spinner_tick.elapsed() >= Duration::from_millis(80) {
            app.spinner_tick = app.spinner_tick.wrapping_add(1);
            last_spinner_tick = Instant::now();
            if app.should_tick_spinner() {
                needs_redraw = true;
            }
        }

        // Startup-sync watchdog: if the contact list never came back, stop
        // spinning on "Loading..." forever and surface a diagnostic hint so the
        // user knows to check their link instead of staring at a frozen screen.
        // Fires once (clearing `loading` makes the guard false); a late contact
        // list still clears the state again harmlessly.
        if startup_sync_timed_out(app.loading, loop_started.elapsed()) {
            app.loading = false;
            app.startup_status.clear();
            // While signal-cli is down or being restarted, the status bar
            // already says more (#918).
            if app.connection_error.is_none()
                && matches!(
                    app.pending.engine_start,
                    None | Some(domain::EngineStart::First)
                )
            {
                app.status_message = backend::reconnect::SLOW_SYNC_HINT.to_string();
            }
            needs_redraw = true;
        }

        // Extend the scrollback when scrolled to the top: widen the render
        // window over loaded messages, paging from the DB only when memory
        // is exhausted (#488).
        if app.scroll.at_top {
            app.extend_scrollback();
            needs_redraw = true;
        }

        // Poll for events with a short timeout so we stay responsive to signal events.
        // Drain all queued terminal events in one pass so a flood of mouse-move events
        // (with EnableMouseCapture, terminals send one per pixel of motion) doesn't
        // multiply the per-tick bookkeeping below into a busy loop. See issue #408.
        //
        // When the backend still has a backlog queued (its drain is budgeted,
        // #769), don't idle: check the terminal without waiting and go
        // straight back to draining.
        let poll_timeout = if backend.has_pending_events() {
            Duration::ZERO
        } else {
            POLL_TIMEOUT
        };
        let mut had_terminal_event = held_key.is_some() || event::poll(poll_timeout)?;
        while had_terminal_event {
            diag_term_event = diag_term_event.wrapping_add(1);
            let (terminal_event, was_held) = match held_key.take() {
                Some(key) => (key, true),
                None => (event::read()?, false),
            };
            // A key acts on what is highlighted, which only drawing finds
            // out after scrolling (#972). It waits once, never longer.
            if !was_held
                && matches!(terminal_event, Event::Key(_))
                && app.scroll.is_ahead_of_screen()
            {
                held_key = Some(terminal_event);
                needs_redraw = true;
                break;
            }
            match terminal_event {
                // Whoever has quit can only quit again (#1042).
                Event::Key(key) if app.should_quit && key.kind == KeyEventKind::Press => {
                    needs_redraw = true;
                    handlers::quit::handle_key(&mut app, key.modifiers, key.code);
                }
                Event::Key(_) | Event::Mouse(_) | Event::Paste(_) if app.should_quit => {}
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    needs_redraw = true;
                    last_activity = Instant::now();
                    if app.keybindings_overlay.capturing && !app.lock.privacy_scrambled {
                        app.handle_keybinding_capture(key.modifiers, key.code);
                    } else if !app.handle_global_key(key.modifiers, key.code) {
                        let (overlay_handled, send_request) = app.handle_overlay_key(key.code);
                        if let Some(req) = send_request {
                            backend.dispatch(&mut app, req).await;
                        }
                        if !overlay_handled {
                            let send_request = match app.mode {
                                InputMode::Normal => app.handle_normal_key(key.modifiers, key.code),
                                InputMode::Insert => app.handle_insert_key(key.modifiers, key.code),
                            };
                            if let Some(req) = send_request {
                                backend.dispatch(&mut app, req).await;
                            }
                        }
                    }
                }
                Event::Mouse(mouse) if !app.lock.privacy_scrambled => {
                    // Only redraw for clicks and scroll, not bare mouse moves
                    if !matches!(mouse.kind, event::MouseEventKind::Moved) {
                        needs_redraw = true;
                    }
                    if let Some(req) = app.handle_mouse_event(mouse) {
                        backend.dispatch(&mut app, req).await;
                    }
                }
                Event::Paste(text) if !app.lock.privacy_scrambled => {
                    needs_redraw = true;
                    if let Some(req) = app.handle_paste(text) {
                        backend.dispatch(&mut app, req).await;
                    }
                }
                Event::Resize(..) => {
                    needs_redraw = true;
                    app.clear_kitty_state();
                }
                _ => {}
            }
            had_terminal_event = event::poll(Duration::ZERO)?;
        }

        // Auto-lock after configured keyboard inactivity (#438).
        if should_auto_lock(
            config.lock_timeout,
            last_activity.elapsed(),
            app.lock.is_locked(),
        ) {
            app.lock_now();
            needs_redraw = true;
        }

        if should_scramble_privacy(
            config.privacy_timeout_seconds,
            last_activity.elapsed(),
            app.lock.privacy_scrambled,
        ) && !app.lock.is_locked()
        {
            app.lock.privacy_scrambled = true;
            needs_redraw = true;
        }

        // Before the drain, which then handles what they reported.
        let silent = backend.has_silent_requests();
        // Drain signal events (non-blocking), detect disconnect
        if backend.drain_events(&mut app) {
            diag_signal_event = diag_signal_event.wrapping_add(1);
            owes_redraw = true;
        }
        // During sync: throttle redraws to keep UI responsive. The last one
        // still comes, or the screen would keep what it says until then (#933).
        if owes_redraw && (!app.sync.active || last_sync_redraw.elapsed() >= SYNC_REDRAW_INTERVAL) {
            needs_redraw = true;
            owes_redraw = false;
            last_sync_redraw = Instant::now();
        }

        // Supervised reconnect (#497, #918), one tick per loop iteration.
        // Also marks the app connected once the engine has answered.
        if reconnect
            .tick(&mut backend, &mut app, config, Instant::now())
            .await
        {
            needs_redraw = true;
        }

        // Check if initial sync burst has ended
        if app.sync.active && app.sync.should_end() {
            app.end_sync();
            needs_redraw = true;
        }

        // Dispatch queued read receipts
        for receipt in app.take_read_receipts() {
            backend
                .dispatch(&mut app, SendRequest::ReadReceipt(receipt))
                .await;
        }

        // Dispatch queued read syncs to our own devices (#861)
        if app.connected {
            for req in app.pending.take_read_sync_batches() {
                backend.dispatch(&mut app, req).await;
            }
        }

        // Dispatch auto-replies queued by message triggers (#615)
        for req in std::mem::take(&mut app.pending.trigger_sends) {
            backend.dispatch(&mut app, req).await;
        }

        // Blocks and unblocks that waited for an earlier one (#1020)
        backend.send_waiting_blocks(&mut app).await;

        // A new message request may mean a stale contact list (#887)
        backend.refresh_contacts_if_wanted(&mut app).await;
        // A group changed: its new state is in the group list
        backend.refresh_groups_if_wanted(&mut app).await;

        // Expire stale typing indicators
        if app.typing.cleanup() {
            needs_redraw = true;
        }

        // Check if our outgoing typing indicator has timed out
        if let Some(typing_stop) = app.check_typing_timeout() {
            backend.dispatch(&mut app, typing_stop).await;
        }
        // Drain pending typing stop from conversation switches
        if let Some(typing_stop) = app.pending.typing_stop.take() {
            backend.dispatch(&mut app, typing_stop).await;
        }

        if handlers::calls::expire(&mut app, Instant::now()) {
            needs_redraw = true;
        }
        let find = handlers::stickers::find_file;
        if handlers::stickers::look(&mut app, Instant::now(), find) {
            needs_redraw = true;
        }

        // Periodic sweep of expired disappearing messages and timed mutes (every 10s)
        if last_expiry_sweep.elapsed() >= Duration::from_secs(10) {
            app.sweep_expired_messages();
            app.sweep_expired_mutes();
            app.sweep_expired_pins(chrono::Utc::now().timestamp_millis());
            last_expiry_sweep = Instant::now();
            needs_redraw = true;
        }

        // Follow Omarchy desktop theme changes (every 10s, alongside the
        // sweep above). A SIGUSR1 from the theme-set hook short-circuits the
        // wait, but both paths funnel through `theme_poll_decision` so the
        // remembered mtime stamp is refreshed either way (#697 review
        // finding: a signal-triggered reload that left the stamp stale used
        // to cause one redundant reload at the next periodic check).
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut signal_fired = false;
        #[cfg(unix)]
        if let Some(sig) = theme_signal.as_mut() {
            signal_fired =
                std::future::poll_fn(|cx| std::task::Poll::Ready(sig.poll_recv(cx).is_ready()))
                    .await;
        }
        let mtime_check_due = last_theme_check.elapsed() >= Duration::from_secs(10);
        let mut theme_changed = false;
        if signal_fired || mtime_check_due {
            if mtime_check_due {
                last_theme_check = Instant::now();
            }
            let current_stamp = omarchy_name_path
                .as_ref()
                .and_then(|p| std::fs::metadata(p).ok())
                .and_then(|m| m.modified().ok());
            let (changed, stamp) = theme_poll_decision(signal_fired, omarchy_stamp, current_stamp);
            omarchy_stamp = stamp;
            theme_changed = changed;
        }
        if theme_changed && let Some(t) = theme::maybe_reload_omarchy(&app.theme) {
            app.theme = t;
            app.theme_picker.available_themes = theme::all_themes();
            needs_redraw = true;
        }

        // Terminal bell on new messages in background conversations. Suppress
        // while the session is locked or the display is scrambled.
        if app.notifications.pending_bell {
            app.notifications.pending_bell = false;
            if !app.lock.hides_activity() {
                execute!(terminal.backend_mut(), Print("\x07"))?;
            }
        }

        // Auto-clear clipboard after timeout
        app.check_clipboard_clear();

        // Delete paste temp files that have passed their 10s post-send delay
        app.cleanup_paste_files();

        // Dynamic mouse capture toggle from settings
        if let Some(enabled) = app.mouse.pending_toggle.take() {
            if enabled {
                execute!(terminal.backend_mut(), EnableMouseCapture)?;
            } else {
                execute!(terminal.backend_mut(), DisableMouseCapture)?;
            }
        }

        // Update terminal title with unread count, but only when it actually changes.
        // Emitting SetTitle every tick (~20Hz) is a write+flush per iteration the terminal
        // has to parse, which compounds with mouse-move event storms. See issue #408.
        let unread = app.store.total_unread();
        let title = if app.lock.hides_activity() {
            "siggy".to_string()
        } else if unread > 0 {
            format!("siggy ({unread})")
        } else {
            "siggy".to_string()
        };
        if last_title.as_deref() != Some(title.as_str()) {
            execute!(
                terminal.backend_mut(),
                crossterm::terminal::SetTitle(&title)
            )?;
            last_title = Some(title);
        }

        // Periodic loop-rate digest under --debug. Helps diagnose unconverged
        // redraw triggers in real-world setups (issue #408). No-op when off.
        if diag_last.elapsed() >= Duration::from_secs(5) {
            debug_log::logf(format_args!(
                "loop 5s: iter={diag_iter} render={diag_render} term_ev={diag_term_event} sig_ev={diag_signal_event} bg_in_flight={} active_conv={}",
                app.image.image_render_in_flight.len(),
                app.active_conversation
                    .as_deref()
                    .map(|_| "yes")
                    .unwrap_or("no"),
            ));
            diag_last = Instant::now();
            diag_iter = 0;
            diag_render = 0;
            diag_term_event = 0;
            diag_signal_event = 0;
        }

        // What was asked for is finished first (#1042).
        if app.should_quit && handlers::quit::is_over(&mut app, silent, Instant::now()) {
            break;
        }
    }

    // The engine ends with siggy. What it hasn't answered counts as failed,
    // as if it had stopped by itself.
    handlers::outcome::fail_unanswered(&mut app, "siggy was closed");

    // Stop any voice playback so the player does not outlive the app (#618).
    app.stop_voice_playback();

    // Restore terminal title on exit
    execute!(terminal.backend_mut(), crossterm::terminal::SetTitle("")).ok();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use signal::types::{SendToken, SignalEvent};
    use std::collections::VecDeque;

    /// Scripted [`Headless`] engine for the oneshot loops (#686): replays a
    /// fixed event queue, then reports stopped; records sends.
    struct ScriptedEngine {
        events: VecDeque<SignalEvent>,
        sent: Vec<(String, String, bool)>,
        contact_requests: usize,
        finish_hint: Option<String>,
        finished: bool,
    }

    impl ScriptedEngine {
        fn new(events: Vec<SignalEvent>) -> Self {
            Self {
                events: events.into(),
                sent: Vec::new(),
                contact_requests: 0,
                finish_hint: None,
                finished: false,
            }
        }
    }

    impl Headless for ScriptedEngine {
        async fn next_event(&mut self) -> Option<SignalEvent> {
            self.events.pop_front()
        }

        async fn send_text(
            &mut self,
            recipient: &str,
            body: &str,
            is_group: bool,
        ) -> Result<SendToken> {
            self.sent
                .push((recipient.to_string(), body.to_string(), is_group));
            Ok(SendToken::new("tok"))
        }

        async fn request_contacts(&mut self) -> Result<bool> {
            self.contact_requests += 1;
            Ok(true)
        }

        async fn finish(&mut self) -> Option<String> {
            self.finished = true;
            self.finish_hint.clone()
        }
    }

    fn ping(from: &str, group: Option<&str>) -> SignalEvent {
        SignalEvent::MessageReceived(signal::types::SignalMessage {
            source: from.to_string(),
            source_name: None,
            source_uuid: None,
            timestamp: chrono::Utc::now(),
            body: Some("ping".to_string()),
            attachments: vec![],
            group_id: group.map(str::to_string),
            group_name: None,
            is_outgoing: false,
            destination: None,
            mentions: vec![],
            text_styles: vec![],
            quote: None,
            expires_in_seconds: 0,
            previews: Vec::new(),
            missing_sticker: None,
        })
    }

    /// `--watch` answers contacts and groups, and strangers only on request.
    /// Contacts are looked up again for everyone who isn't known yet.
    #[tokio::test]
    async fn watch_answers_strangers_only_if_told_to() {
        let contacts = |ids: &[&str]| {
            let contact = |id: &&str| signal::types::Contact {
                number: id.starts_with('+').then(|| id.to_string()),
                uuid: (!id.starts_with('+')).then(|| id.to_string()),
                name: None,
                username: None,
                expiration_timer: None,
            };
            SignalEvent::ContactList(ids.iter().map(contact).collect())
        };
        for (extra, expected, requests) in [
            ("", vec!["club", "+1", "u-2", "+3"], 2),
            // Whether they are contacts doesn't matter here.
            ("strangers = true", vec!["club", "+1", "u-2", "+9", "+3"], 0),
            ("from = \"+9\"", vec!["+9"], 0),
            ("match_mode = \"exact\"\nfrom = \"+8\"", vec![], 0),
        ] {
            let mut client = ScriptedEngine::new(vec![
                ping("+9", Some("club")),
                ping("+1", None),
                ping("u-2", None),
                ping("+9", None),
                contacts(&["+1", "u-2"]),
                ping("+3", None),
                contacts(&["+1", "u-2", "+3"]),
            ]);
            let rule = format!("[[trigger]]\nmatch = \"ping\"\nreply = \"pong\"\n{extra}");
            let mut engine = trigger::TriggerEngine::from_toml_str(&rule, 0);
            watch(&mut client, &mut engine).await.unwrap();
            let mut answered: Vec<_> = client.sent.iter().map(|(to, ..)| to.as_str()).collect();
            if extra.starts_with("from") {
                answered.retain(|to| *to != "club");
            }
            assert_eq!(answered, expected, "{extra}");
            assert_eq!(client.contact_requests, requests, "{extra}");
        }
    }

    /// Without a contact list, a message isn't dropped: its sender counts as
    /// a stranger, and the next one asks again.
    #[tokio::test]
    async fn watch_goes_on_when_the_contacts_cannot_be_read() {
        let rules = "[[trigger]]\nmatch = \"ping\"\nreply = \"contacts only\"\n\
                     [[trigger]]\nmatch = \"ping\"\nreply = \"anyone\"\nstrangers = true";
        let mut engine = trigger::TriggerEngine::from_toml_str(rules, 0);
        let mut client = ScriptedEngine::new(vec![
            ping("+1", None),
            SignalEvent::Error("sendTyping: unrelated".to_string()),
            ping("+2", None),
            SignalEvent::Error("listContacts: failed".to_string()),
            ping("+3", None),
            SignalEvent::ContactList(vec![signal::types::Contact {
                number: Some("+3".to_string()),
                uuid: None,
                name: None,
                username: None,
                expiration_timer: None,
            }]),
        ]);
        watch(&mut client, &mut engine).await.unwrap();
        let sent: Vec<_> = client
            .sent
            .iter()
            .map(|(to, text, _)| (to.as_str(), text.as_str()))
            .collect();
        assert_eq!(
            sent,
            [
                ("+1", "anyone"),
                ("+2", "anyone"),
                ("+3", "contacts only"),
                ("+3", "anyone")
            ]
        );
        assert_eq!(client.contact_requests, 2);
    }

    #[tokio::test]
    async fn send_oneshot_waits_for_its_own_confirmation() {
        let mut engine = ScriptedEngine::new(vec![
            SignalEvent::SyncComplete,
            SignalEvent::SendFailed {
                token: SendToken::new("other"),
                why: Default::default(),
            },
            SignalEvent::SendTimestamp {
                token: SendToken::new("tok"),
                server_ts: 1,
            },
        ]);
        assert!(
            run_send_oneshot(&mut engine, "@Ada.42", "hi")
                .await
                .unwrap()
        );
        // Target classification happens before the engine sees it.
        assert_eq!(engine.sent, [("u:ada.42".into(), "hi".into(), false)]);
        assert!(engine.finished, "engine is shut down after the send");
    }

    #[tokio::test]
    async fn send_oneshot_reports_rejection() {
        let mut engine = ScriptedEngine::new(vec![SignalEvent::SendFailed {
            token: SendToken::new("tok"),
            why: Default::default(),
        }]);
        assert!(!run_send_oneshot(&mut engine, "grp==", "hi").await.unwrap());
        assert_eq!(engine.sent, [("grp==".into(), "hi".into(), true)]);
    }

    /// #1012: nobody is there to confirm a changed safety number.
    #[cfg(feature = "native-backend")]
    #[tokio::test]
    async fn send_oneshot_says_whom_a_message_is_held_for() {
        use signal::types::{SendFailure, SendProblem, Undelivered};
        for (problem, why) in [
            (SendProblem::Identity, "has changed for Alice"),
            (SendProblem::Unknown, "you verified Alice"),
        ] {
            let missed = Undelivered {
                person: Some("Alice".to_string()),
                problem,
            };
            let mut engine = ScriptedEngine::new(vec![SignalEvent::SendFailed {
                token: SendToken::new("tok"),
                why: SendFailure {
                    error: None,
                    undelivered: vec![missed],
                },
            }]);
            let sent = run_send_oneshot(&mut engine, "grp==", "hi").await;
            let error = sent.unwrap_err().to_string();
            assert!(error.contains(why) && error.contains("/verify"), "{error}");
            assert!(engine.finished);
        }
    }

    #[tokio::test]
    async fn send_oneshot_disconnect_prefers_the_engine_hint() {
        let mut engine = ScriptedEngine::new(vec![]);
        let err = run_send_oneshot(&mut engine, "+15550001111", "hi")
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "{} disconnected before confirming the send",
                backend::ACTIVE_ENGINE_NAME
            )
        );

        let mut engine = ScriptedEngine::new(vec![]);
        engine.finish_hint = Some("relink needed".into());
        let err = run_send_oneshot(&mut engine, "+15550001111", "hi")
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "relink needed");
    }

    #[tokio::test]
    async fn receive_stream_ends_cleanly_or_with_the_engine_hint() {
        let mut engine = ScriptedEngine::new(vec![SignalEvent::SyncComplete]);
        assert!(run_receive_stream(&mut engine).await.is_ok());
        assert!(engine.finished);

        let mut engine = ScriptedEngine::new(vec![]);
        engine.finish_hint = Some("not registered".into());
        assert_eq!(
            run_receive_stream(&mut engine)
                .await
                .unwrap_err()
                .to_string(),
            "not registered"
        );
    }

    /// The oneshot error copy is formatted from the engine name now (#686);
    /// the signal-cli build must keep printing "signal-cli" byte-for-byte.
    #[cfg(feature = "signal-cli-backend")]
    #[test]
    fn signal_cli_engine_name_is_unchanged() {
        assert_eq!(backend::ACTIVE_ENGINE_NAME, "signal-cli");
    }

    #[test]
    fn oneshot_target_classifies_recipients() {
        // Phone number: 1:1, passed through
        assert_eq!(
            oneshot_target("+15551234567"),
            ("+15551234567".into(), false)
        );
        // Username forms: 1:1, normalized to signal-cli's u: prefix and
        // lowercased like the interactive /join path (#612)
        assert_eq!(oneshot_target("@alice.42"), ("u:alice.42".into(), false));
        assert_eq!(oneshot_target("@Alice.42"), ("u:alice.42".into(), false));
        assert_eq!(oneshot_target("u:Alice.42"), ("u:alice.42".into(), false));
        // Every id that --list prints: a uuid is a person, also a phone
        // number's, and a group id can start with a plus (#930).
        for (id, is_group) in [
            ("0f0f0f0f-1111-2222-3333-444444444444", false),
            ("PNI:0f0f0f0f-1111-2222-3333-444444444444", false),
            ("grpid==", true),
            ("+3Rk0w6Yb1mPz9sQeT5uVhXaCdEfGjKlMnOpQrStUv8=", true),
        ] {
            assert_eq!(oneshot_target(id), (id.to_string(), is_group));
        }
    }

    #[test]
    fn theme_poll_signal_refreshes_stamp_so_the_next_check_does_not_reload_again() {
        // Reproduces the #697 review finding: a SIGUSR1-triggered reload must
        // update the remembered stamp to the file's current mtime (the write
        // already happened on disk by the time the signal is observed), or
        // the very next scheduled mtime check sees a "changed" file and
        // reloads a second time for the same underlying change.
        let previous = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let on_disk_after_signal = SystemTime::UNIX_EPOCH + Duration::from_secs(200);

        let (changed, stamp_after_signal) =
            theme_poll_decision(true, Some(previous), Some(on_disk_after_signal));
        assert!(changed, "a fired signal must always report a change");

        // The next periodic mtime check: no signal this time, and the file
        // has not moved since the signal-triggered reload.
        let (changed_again, _) =
            theme_poll_decision(false, stamp_after_signal, Some(on_disk_after_signal));
        assert!(
            !changed_again,
            "a stamp refreshed by the signal path must not cause a redundant reload \
             at the next mtime check"
        );
    }

    #[test]
    fn should_auto_lock_respects_timeout_and_state() {
        let min = Duration::from_secs(60);
        // Disabled: never locks, however idle.
        assert!(!should_auto_lock(0, Duration::from_secs(99999), false));
        // Enabled, idle past the threshold, not yet locked -> lock.
        assert!(should_auto_lock(1, min, false));
        assert!(should_auto_lock(5, 5 * min, false));
        // Idle below the threshold -> don't lock.
        assert!(!should_auto_lock(
            5,
            5 * min - Duration::from_secs(1),
            false
        ));
        // Already locked -> no-op (don't re-lock).
        assert!(!should_auto_lock(1, 10 * min, true));
    }

    #[test]
    fn should_scramble_privacy_respects_timeout_and_state() {
        assert!(!should_scramble_privacy(0, Duration::from_secs(999), false));
        assert!(!should_scramble_privacy(5, Duration::from_secs(4), false));
        assert!(should_scramble_privacy(5, Duration::from_secs(5), false));
        assert!(!should_scramble_privacy(5, Duration::from_secs(5), true));
    }

    #[cfg(feature = "signal-cli-backend")]
    #[test]
    fn cli_stderr_hint_recognises_known_fatal_conditions() {
        // The lock-contention line signal-cli prints when the TUI is open.
        assert_eq!(
            cli_stderr_hint(
                "INFO  SignalAccount - Config file is in use by another instance, waiting…"
            ),
            Some(
                "another siggy or signal-cli instance is using this account - close it and try again"
            )
        );
        // Unregistered account.
        assert_eq!(
            cli_stderr_hint("User +447588442858 is not registered."),
            Some("this account is not registered - run `siggy --setup` to link a device")
        );
        // Unrecognised stderr -> no hint (caller keeps its generic message).
        assert_eq!(cli_stderr_hint("some unrelated warning"), None);
        assert_eq!(cli_stderr_hint(""), None);
    }

    #[test]
    fn startup_sync_timed_out_only_fires_while_loading_past_grace() {
        // Not loading -> never times out, however long it has been.
        assert!(!startup_sync_timed_out(false, STARTUP_SYNC_TIMEOUT * 2));
        // Loading but still within the grace period -> keep waiting.
        assert!(!startup_sync_timed_out(
            true,
            STARTUP_SYNC_TIMEOUT - Duration::from_secs(1)
        ));
        // Loading past the grace period -> time out.
        assert!(startup_sync_timed_out(true, STARTUP_SYNC_TIMEOUT));
        assert!(startup_sync_timed_out(true, STARTUP_SYNC_TIMEOUT * 2));
    }

    // The reconnect backoff test moved to src/backend/mod.rs
    // (reconnect_policy_backoff_is_exponential_and_capped) when the schedule
    // became adapter policy (#640 U5).

    #[test]
    fn the_version_names_the_engine() {
        let line = version_line();
        let words: Vec<&str> = line.split(' ').collect();
        let engine = if cfg!(feature = "native-backend") {
            "(native)"
        } else {
            "(signal-cli)"
        };
        assert_eq!(words, ["siggy", env!("CARGO_PKG_VERSION"), engine]);
    }

    // --- --check verdict (plan U5: fix the "reports OK without checking" lie) ---

    #[test]
    fn check_verdict_requires_a_verified_link_for_ready() {
        // Fully configured and registered: ready, exit 0, no hint.
        assert_eq!(
            check_verdict(true, true, Some(LinkState::Linked)),
            (0, None)
        );
        // Unlinked account: nonzero with the actionable relink instruction.
        let (code, hint) = check_verdict(true, true, Some(LinkState::Unlinked));
        assert_eq!(code, 1);
        let hint = hint.expect("unlinked must carry an actionable hint");
        assert!(
            hint.contains("--setup"),
            "hint should say how to relink: {hint}"
        );
        // Corrupt local data: nonzero with reset guidance.
        let (code, hint) = check_verdict(true, true, Some(LinkState::Corrupt));
        assert_eq!(code, 1);
        assert!(
            hint.expect("corrupt must carry a hint")
                .contains("--reset-account")
        );
        // Probe skipped (missing binary or no account): not ready, as before.
        assert_eq!(check_verdict(false, true, None).0, 1);
        assert_eq!(check_verdict(true, false, None).0, 1);
    }
}
