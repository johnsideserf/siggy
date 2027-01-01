//! Quitting (#1042).
//!
//! The end of siggy is the end of the engine, and of every request that it
//! hasn't carried out. So once the user quits (`App::should_quit`), the main
//! loop goes on until what they asked for is answered, for [`MAX_WAIT`] at
//! most. Until then the only input that counts is to quit again, which ends
//! siggy at once.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyModifiers};

use crate::app::{App, InputMode};
use crate::keybindings::{BindingMode, KeyAction};

/// Longest wait in total, however many requests there are.
const MAX_WAIT: Duration = Duration::from_secs(5);

/// The status bar's notice meanwhile.
pub(crate) const NOTICE: &str = "Finishing what was sent. Quit again to stop now.";

/// Every command that quits, see `input::parse_input`.
const COMMANDS: [&str; 5] = ["/quit", "/q", "/exit", ":q", ":quit"];

/// How far quitting has got.
#[derive(Default)]
pub struct Quitting {
    /// When siggy began to wait. `None` if it doesn't.
    since: Option<Instant>,
    /// The user has quit again.
    again: bool,
    /// A quit command being typed.
    typed: String,
}

impl Quitting {
    pub(crate) fn is_waiting(&self) -> bool {
        self.since.is_some()
    }
}

/// A key after the user has quit. Only another quit counts: the key for it,
/// also on the lock screen or in an overlay, or one of the [`COMMANDS`].
pub(crate) fn handle_key(app: &mut App, modifiers: KeyModifiers, code: KeyCode) {
    let action = app
        .keybindings
        .resolve(modifiers, code, BindingMode::Global);
    let quitting = &mut app.pending.quitting;
    let mut typed = quitting.typed.clone();
    match code {
        _ if action == Some(KeyAction::Quit) => quitting.again = true,
        KeyCode::Enter => quitting.again |= COMMANDS.contains(&typed.as_str()),
        KeyCode::Backspace => {
            typed.pop();
        }
        KeyCode::Char(c) => typed.push(c),
        _ => {}
    }
    // Any other text would be lost, so it doesn't get into the composer.
    if typed != quitting.typed && COMMANDS.iter().any(|command| command.starts_with(&typed)) {
        quitting.typed.clone_from(&typed);
        app.mode = InputMode::Insert;
        app.input.cursor = typed.len();
        app.input.buffer = typed;
    }
}

/// Whether siggy, which the user has quit, can end now. `silent`: the engine
/// is busy with something that [`is_unanswered`] doesn't know of, see
/// `Backend::has_silent_requests`.
pub(crate) fn is_over(app: &mut App, silent: bool, now: Instant) -> bool {
    // Without an engine no answer comes, and a new one wouldn't know the
    // requests.
    let is_down = app.connection_error.is_some();
    if app.pending.quitting.again || is_down || !(silent || is_unanswered(app)) {
        return true;
    }
    let since = *app.pending.quitting.since.get_or_insert(now);
    now.saturating_duration_since(since) >= MAX_WAIT
}

/// Whether something that the user asked for is on its way, or waits for that.
/// Not read receipts: they go out whenever a chat is read, so quitting right
/// after that would always take longer.
fn is_unanswered(app: &App) -> bool {
    let pending = &app.pending;
    !pending.sends.is_empty()
        || !pending.undos.is_empty()
        || !pending.blocks.is_empty()
        || !pending.trigger_sends.is_empty()
        || app.profile.save.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::domain::{InFlight, ReadReceipt, SendRequest, Undo, WaitingBlock};
    use crate::input::{InputAction, parse_input};
    use crate::signal::types::SendToken;
    use rstest::rstest;

    const CHAT: &str = "00000000-0000-4000-8000-000000000101";

    fn test_app() -> App {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("me".to_string(), db, &config_path);
        app.set_connected();
        app.should_quit = true;
        app
    }

    fn send(app: &mut App) {
        let sent = (CHAT.to_string(), 1);
        app.pending.sends.insert(SendToken::new("send"), sent);
    }

    fn request(app: &mut App) {
        app.pending.undos.push(InFlight {
            token: SendToken::new("request"),
            undo: Undo::Accept {
                conv_id: CHAT.to_string(),
            },
            superseded: false,
            since: Instant::now(),
        });
    }

    fn waiting_block(app: &mut App) {
        app.pending.blocks.push(WaitingBlock {
            conv_id: CHAT.to_string(),
            is_group: false,
            blocked: true,
            previous: false,
            always: false,
        });
    }

    fn automatic_reply(app: &mut App) {
        // Any request will do: it only has to be queued.
        app.pending.trigger_sends.push(SendRequest::ListIdentities);
    }

    fn profile(app: &mut App) {
        app.profile.save = Some(SendToken::new("profile"));
    }

    fn type_keys(app: &mut App, text: &str) {
        for c in text.chars() {
            handle_key(app, KeyModifiers::NONE, KeyCode::Char(c));
        }
        handle_key(app, KeyModifiers::NONE, KeyCode::Enter);
    }

    #[rstest]
    #[case::send(send)]
    #[case::request(request)]
    #[case::waiting_block(waiting_block)]
    #[case::automatic_reply(automatic_reply)]
    #[case::profile(profile)]
    fn waits_for_what_the_user_asked_for(#[case] ask: fn(&mut App)) {
        let mut app = test_app();
        let start = Instant::now();
        ask(&mut app);
        assert!(!is_over(&mut app, false, start));
        assert_eq!(app.notice(), Some(NOTICE));

        app.pending.sends.clear();
        app.pending.undos.clear();
        app.pending.blocks.clear();
        app.pending.trigger_sends.clear();
        app.profile.save = None;
        assert!(is_over(&mut app, false, start), "answered");
    }

    #[test]
    fn waits_for_what_only_the_engine_knows_of() {
        let mut app = test_app();
        assert!(!is_over(&mut app, true, Instant::now()));
        assert!(is_over(&mut app, false, Instant::now()));
    }

    #[test]
    fn nothing_else_holds_siggy_up() {
        let mut app = test_app();
        app.pending.read_receipts.push(ReadReceipt {
            recipient: CHAT.to_string(),
            timestamps: vec![1],
            conv_id: CHAT.to_string(),
        });
        app.pending.read_syncs.push((CHAT.to_string(), 1));
        app.pending.contacts_refresh = true;
        app.pending.groups_refresh_now = true;
        app.profile.load = Some(SendToken::new("load"));
        assert!(is_over(&mut app, false, Instant::now()));
        assert_ne!(app.notice(), Some(NOTICE));
    }

    /// A later request doesn't start the wait anew.
    #[test]
    fn waits_five_seconds_in_total() {
        let mut app = test_app();
        let start = Instant::now();
        send(&mut app);
        assert!(!is_over(&mut app, false, start));
        app.pending.sends.clear();
        request(&mut app);
        assert!(!is_over(
            &mut app,
            false,
            start + Duration::from_millis(4900)
        ));
        assert!(is_over(&mut app, false, start + Duration::from_secs(5)));
    }

    /// Not to be connected yet is no reason to give up: a starting signal-cli
    /// has the request already.
    #[test]
    fn a_dead_engine_ends_the_wait_but_a_starting_one_does_not() {
        let mut app = test_app();
        send(&mut app);
        app.connected = false;
        assert!(!is_over(&mut app, false, Instant::now()));
        app.connection_error = Some("signal-cli stopped".to_string());
        assert!(is_over(&mut app, false, Instant::now()));
        assert!(is_over(&mut app, true, Instant::now()));
    }

    #[test]
    fn every_way_to_quit_ends_the_wait() {
        for command in COMMANDS {
            assert_eq!(parse_input(command), InputAction::Quit, "{command}");
            let mut app = test_app();
            send(&mut app);
            type_keys(&mut app, command);
            assert!(is_over(&mut app, false, Instant::now()), "{command}");
        }
        // The key works wherever the first one was pressed.
        type Place = fn(&mut App);
        let places: [Place; 4] = [
            |_| {},
            |app| app.lock_now(),
            |app| app.lock.privacy_scrambled = true,
            |app| app.input.buffer = "put back by a failed edit".to_string(),
        ];
        for place in places {
            let mut app = test_app();
            send(&mut app);
            place(&mut app);
            handle_key(&mut app, KeyModifiers::CONTROL, KeyCode::Char('c'));
            assert!(is_over(&mut app, false, Instant::now()));
        }
    }

    #[test]
    fn no_other_input_is_accepted() {
        let mut app = test_app();
        send(&mut app);
        type_keys(&mut app, "hello");
        type_keys(&mut app, "/block");
        assert!(!is_over(&mut app, false, Instant::now()));
        // Only what can become a quit command shows.
        assert_eq!(app.input.buffer, "/");

        handle_key(&mut app, KeyModifiers::NONE, KeyCode::Backspace);
        type_keys(&mut app, ":q");
        assert_eq!(app.input.buffer, ":q");
        assert!(is_over(&mut app, false, Instant::now()));
    }
}
