//! What siggy shows and stores while signal-cli works on an action, and
//! after it failed (#916). Votes have their own tests in `signal_cli.rs`
//! (#912).
//!
//! Every test goes from the user's keys to the request on signal-cli's
//! stdin, and back through its answer.

use std::path::{Path, PathBuf};

use crossterm::event::KeyCode;
use rstest::rstest;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::Backend;
use super::signal_cli::SignalCliBackend;
use crate::app::{ActionMenuHint, App, GroupMenuState, OverlayKind, SendRequest};
use crate::conversation_store::DisplayMessage;
use crate::db::Database;
use crate::signal::client::SignalClient;
use crate::signal::types::{
    Attachment, Contact, Group, LinkPreview, MessageStatus, PollData, PollOption, SignalEvent,
    SignalMessage,
};

const ME: &str = "+10000000000";
const ALICE: &str = "+15551234567";
const CAROL: &str = "c0c0c0c0-1111-2222-3333-444444444444";
const GROUP: &str = "dGVzdGdyb3VwaWQ=";
/// Our own message, with everything a message can have.
const RICH: i64 = 1_700_000_000_000;
const POLL: i64 = 1_700_000_001_000;
const FAILED: &str = "Failed to send message";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    React(&'static str),
    Pin,
    Unpin,
    Delete,
    EndPoll,
    Timer(&'static str),
    Block,
    Unblock,
    Accept,
    AddMember,
    RemoveMember,
    Rename(&'static str),
    Leave,
}

impl Act {
    /// Do it the way the user does.
    fn request(self, app: &mut App, conv_id: &str) -> SendRequest {
        app.active_conversation = Some(conv_id.to_string());
        let target = if self == Act::EndPoll { POLL } else { RICH };
        app.scroll.focused_index = app.store.conversations[conv_id].find_msg_idx(target);
        let command = |app: &mut App, text: &str| {
            app.input.buffer = text.to_string();
            app.input.cursor = text.len();
            app.handle_input()
        };
        let group_menu = |app: &mut App, state, key| {
            app.group_menu.state = Some(state);
            app.group_menu.filtered = vec![(ALICE.to_string(), "Alice".to_string())];
            app.group_menu.index = 0;
            app.handle_group_menu_key(key)
        };
        match self {
            Act::React(emoji) => app.prepare_reaction_send_emoji(emoji),
            Act::Pin => {
                assert!(
                    app.execute_action_by_hint(ActionMenuHint::PinToggle)
                        .is_none()
                );
                app.handle_pin_duration_key(KeyCode::Enter)
            }
            Act::Unpin => app.execute_action_by_hint(ActionMenuHint::PinToggle),
            Act::Delete => app.handle_delete_confirm_key(KeyCode::Char('y')),
            Act::EndPoll => app.execute_action_by_hint(ActionMenuHint::EndPoll),
            Act::Timer(duration) => command(app, &format!("/disappearing {duration}")),
            Act::Block => command(app, "/block"),
            Act::Unblock => command(app, "/unblock"),
            Act::Accept => app.handle_message_request_key(KeyCode::Char('a')),
            Act::AddMember => group_menu(app, GroupMenuState::AddMember, KeyCode::Enter),
            Act::RemoveMember => group_menu(app, GroupMenuState::RemoveMember, KeyCode::Enter),
            Act::Rename(name) => {
                app.group_menu.input = name.to_string();
                group_menu(app, GroupMenuState::Rename, KeyCode::Enter)
            }
            Act::Leave => group_menu(app, GroupMenuState::LeaveConfirm, KeyCode::Char('y')),
        }
        .unwrap_or_else(|| panic!("{self:?} sends a request: {}", app.status_message))
    }

    fn method(self) -> &'static str {
        match self {
            Act::React(_) => "sendReaction",
            Act::Pin => "sendPinMessage",
            Act::Unpin => "sendUnpinMessage",
            Act::Delete => "remoteDelete",
            Act::EndPoll => "sendPollTerminate",
            Act::Timer(_) => "updateContact or updateGroup",
            Act::Block => "block",
            Act::Unblock => "unblock",
            Act::Accept => "sendMessageRequestResponse",
            Act::AddMember | Act::RemoveMember | Act::Rename(_) => "updateGroup",
            Act::Leave => "quitGroup",
        }
    }
}

struct Rig {
    app: App,
    path: PathBuf,
    client: SignalClient,
    wire: mpsc::Receiver<String>,
}

fn app_at(path: &Path) -> App {
    let db = Database::open(path).unwrap();
    let mut app = App::new(ME.to_string(), db, &path.with_file_name("config.toml"));
    app.load_from_db().unwrap();
    app.set_connected();
    app
}

fn at(ts: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(ts).unwrap()
}

/// `source`'s message in `conv_id`.
fn message(source: &str, conv_id: &str, ts: i64, body: &str) -> SignalMessage {
    let is_group = conv_id == GROUP;
    let is_outgoing = source == ME;
    SignalMessage {
        source: source.to_string(),
        timestamp: at(ts),
        body: Some(body.to_string()),
        group_id: is_group.then(|| conv_id.to_string()),
        is_outgoing,
        destination: (is_outgoing && !is_group).then(|| conv_id.to_string()),
        ..Default::default()
    }
}

fn reaction(sender: &str, conv_id: &str, emoji: &str, is_remove: bool) -> SignalEvent {
    SignalEvent::ReactionReceived {
        conv_id: conv_id.to_string(),
        emoji: emoji.to_string(),
        sender: sender.to_string(),
        sender_name: None,
        target_author: ME.to_string(),
        target_timestamp: RICH,
        is_remove,
    }
}

fn pinned_by(sender: &str, conv_id: &str, pinned: bool) -> SignalEvent {
    let (conv_id, sender) = (conv_id.to_string(), sender.to_string());
    let (sender_name, target_author) = (None, ME.to_string());
    if pinned {
        SignalEvent::PinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp: RICH,
        }
    } else {
        SignalEvent::UnpinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp: RICH,
        }
    }
}

impl Rig {
    /// The chat `conv_id` with our own rich message (Alice liked it) and a
    /// poll of ours.
    fn new(conv_id: &str) -> Self {
        let dir = crate::test_support::test_tempdir();
        let path = dir.join("siggy-test.db");
        let photo = dir.join("photo.png");
        std::fs::write(&photo, "a photo").unwrap();
        let mut app = app_at(&path);
        app.handle_signal_event(SignalEvent::GroupList(vec![Group {
            id: GROUP.to_string(),
            name: "Climbing Club".to_string(),
            members: vec![ME.to_string(), ALICE.to_string()],
            member_uuids: Vec::new(),
        }]));
        app.handle_signal_event(SignalEvent::MessageReceived(message(
            if conv_id == GROUP { ALICE } else { conv_id },
            conv_id,
            RICH - 1000,
            "hello",
        )));
        app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
            attachments: vec![Attachment {
                id: "1".to_string(),
                content_type: "image/png".to_string(),
                filename: Some("photo.png".to_string()),
                local_path: Some(photo.to_string_lossy().to_string()),
                created_by_siggy: true,
            }],
            quote: Some((RICH - 1000, ALICE.to_string(), "hello".to_string())),
            previews: vec![LinkPreview {
                url: "https://example.org".to_string(),
                title: Some("Example".to_string()),
                description: None,
                image_path: None,
                image_created_by_siggy: false,
            }],
            ..message(ME, conv_id, RICH, "see https://example.org")
        }));
        app.handle_signal_event(reaction(ALICE, conv_id, "🎉", false));
        let poll_data = PollData {
            question: "Lunch?".to_string(),
            options: vec![PollOption {
                id: 0,
                text: "yes".to_string(),
            }],
            allow_multiple: false,
            closed: false,
        };
        app.handle_signal_event(SignalEvent::PollCreated {
            message: message(ME, conv_id, POLL, "📊 Lunch?"),
            poll_data,
        });
        let (client, wire) = SignalClient::for_test(ME);
        Self {
            app,
            path,
            client,
            wire,
        }
    }

    /// What the user did before `act`, so that `act` changes something.
    fn prepare(&mut self, act: Act, conv_id: &str) {
        match act {
            Act::Unpin => self.event(pinned_by(ME, conv_id, true)),
            Act::Unblock => {
                self.app.blocked.conversations.insert(conv_id.to_string());
                self.app.db.set_blocked(conv_id, true).unwrap();
            }
            _ => {}
        }
    }

    fn event(&mut self, event: SignalEvent) {
        self.app.handle_signal_event(event);
    }

    async fn dispatch(&mut self, request: SendRequest) {
        SignalCliBackend::new(&mut self.client)
            .dispatch(&mut self.app, request)
            .await;
    }

    /// Do `act`. Returns the request signal-cli got.
    async fn act(&mut self, act: Act, conv_id: &str) -> Value {
        let request = act.request(&mut self.app, conv_id);
        self.dispatch(request).await;
        let line: Value = serde_json::from_str(&self.wire.try_recv().expect("a request")).unwrap();
        let method = line["method"].as_str().unwrap();
        assert!(act.method().contains(method), "{act:?} sent {method}");
        while self.wire.try_recv().is_ok() {} // the group list, asked for again
        line
    }

    /// signal-cli answers `request`. Without `error`, some people got it
    /// and others didn't, which signal-cli reports as a success.
    fn answer(&mut self, request: &Value, error: Option<&str>) {
        let mut reply = json!({ "jsonrpc": "2.0", "id": request["id"] });
        match error {
            Some(text) => {
                reply["error"] = json!({ "code": -1, "message": text, "data": null });
            }
            None => {
                reply["result"] = json!({ "timestamp": 1, "results": [
                    { "recipientAddress": { "number": ALICE }, "type": "SUCCESS" },
                    { "recipientAddress": { "uuid": CAROL }, "type": "NETWORK_FAILURE" },
                ]});
            }
        }
        if let Some(event) = self.client.read_line_for_test(&reply.to_string()) {
            self.event(event);
        }
    }

    /// Check `expected` live and after a restart.
    fn both(&self, check: impl Fn(&App, &str)) {
        check(&self.app, "live");
        check(&app_at(&self.path), "after restart");
    }
}

/// Everything siggy knows about a chat.
fn state(app: &App, conv_id: &str) -> String {
    format!(
        "{:#?}\nblocked: {}\ncontact name: {:?}\nlisted: {}",
        app.store.conversations.get(conv_id),
        app.blocked.conversations.contains(conv_id),
        app.store.contact_names.get(conv_id),
        app.store.conversation_order.contains(&conv_id.to_string()),
    )
}

fn assert_same(before: &str, after: &str, when: &str) {
    let changed: Vec<_> = before
        .lines()
        .zip(after.lines())
        .filter(|(b, a)| b != a)
        .take(5)
        .collect();
    assert!(before == after, "{when}, first changes: {changed:#?}");
}

fn rows(app: &App, conv_id: &str, ts: i64) -> Vec<DisplayMessage> {
    app.store.conversations[conv_id]
        .messages
        .iter()
        .filter(|m| m.timestamp_ms == ts)
        .cloned()
        .collect()
}

fn own_reaction(app: &App, conv_id: &str) -> Option<String> {
    let own: Vec<String> = rows(app, conv_id, RICH)
        .iter()
        .flat_map(|m| m.reactions.clone())
        .filter(|r| r.is_from_me())
        .map(|r| r.emoji)
        .collect();
    assert!(own.len() < 2, "one reaction per person: {own:?}");
    own.into_iter().next()
}

fn system_rows(app: &App, conv_id: &str) -> Vec<String> {
    app.store.conversations[conv_id]
        .messages
        .iter()
        .filter(|m| m.is_system)
        .map(|m| m.body.clone())
        .collect()
}

#[derive(Debug, Clone, Copy)]
enum Failure {
    /// signal-cli answers with an error.
    Refused,
    /// signal-cli exits with the request unanswered.
    Exits,
    /// signal-cli's output ends, and nothing says what became of the
    /// request.
    AlreadyGone,
    /// signal-cli has exited, but its stdin still takes lines (#918).
    NotRunning,
    /// The request can't be written.
    PipeClosed,
}

/// Whatever goes wrong, the chat is as it was: every part of every message,
/// now and after a restart, and the user is told.
#[rstest]
#[case::add_reaction(Act::React("👍"), None, ALICE)]
#[case::add_reaction_uuid_only(Act::React("👍"), None, CAROL)]
#[case::add_reaction_in_group(Act::React("👍"), None, GROUP)]
#[case::change_reaction(Act::React("👍"), Some("🔥"), ALICE)]
#[case::change_reaction_in_group(Act::React("👍"), Some("🔥"), GROUP)]
#[case::remove_reaction(Act::React("🔥"), Some("🔥"), ALICE)]
#[case::remove_reaction_in_group(Act::React("🔥"), Some("🔥"), GROUP)]
#[case::pin(Act::Pin, None, ALICE)]
#[case::pin_in_group(Act::Pin, None, GROUP)]
#[case::unpin(Act::Unpin, None, ALICE)]
#[case::unpin_in_group(Act::Unpin, None, GROUP)]
#[case::delete(Act::Delete, Some("🔥"), ALICE)]
#[case::delete_uuid_only(Act::Delete, Some("🔥"), CAROL)]
#[case::delete_in_group(Act::Delete, Some("🔥"), GROUP)]
#[case::end_poll(Act::EndPoll, None, ALICE)]
#[case::end_poll_in_group(Act::EndPoll, None, GROUP)]
#[case::timer(Act::Timer("5m"), None, ALICE)]
#[case::timer_in_group(Act::Timer("5m"), None, GROUP)]
#[case::block(Act::Block, None, ALICE)]
#[case::block_group(Act::Block, None, GROUP)]
#[case::unblock(Act::Unblock, None, ALICE)]
#[case::accept(Act::Accept, None, ALICE)]
#[case::add_member(Act::AddMember, None, GROUP)]
#[case::remove_member(Act::RemoveMember, None, GROUP)]
#[case::rename(Act::Rename("New Crew"), None, GROUP)]
#[case::leave(Act::Leave, None, GROUP)]
#[tokio::test]
async fn a_failed_action_changes_nothing(
    #[case] act: Act,
    #[case] reacted_before: Option<&str>,
    #[case] conv_id: &str,
    #[values(
        Failure::Refused,
        Failure::Exits,
        Failure::AlreadyGone,
        Failure::NotRunning,
        Failure::PipeClosed
    )]
    failure: Failure,
) {
    let mut rig = Rig::new(conv_id);
    if let Some(emoji) = reacted_before {
        rig.event(reaction(ME, conv_id, emoji, false));
    }
    rig.prepare(act, conv_id);
    let live = state(&rig.app, conv_id);
    let stored = state(&app_at(&rig.path), conv_id);

    let reason = match failure {
        Failure::Refused => {
            let request = rig.act(act, conv_id).await;
            rig.answer(&request, Some(FAILED));
            FAILED
        }
        Failure::Exits => {
            rig.act(act, conv_id).await;
            for event in rig.client.exit_for_test() {
                rig.event(event);
            }
            "signal-cli stopped"
        }
        Failure::AlreadyGone => {
            rig.act(act, conv_id).await;
            SignalCliBackend::new(&mut rig.client).drain_events(&mut rig.app);
            "signal-cli stopped"
        }
        Failure::NotRunning => {
            rig.client.end_for_test();
            rig.act(act, conv_id).await;
            "signal-cli is not running"
        }
        Failure::PipeClosed => {
            rig.wire.close();
            let request = act.request(&mut rig.app, conv_id);
            rig.dispatch(request).await;
            "to signal-cli stdin"
        }
    };

    assert_same(&live, &state(&rig.app, conv_id), "live");
    assert_same(
        &stored,
        &state(&app_at(&rig.path), conv_id),
        "after restart",
    );
    assert!(
        rig.app.status_message.contains(reason),
        "the user is told why: {:?}",
        rig.app.status_message
    );
    assert!(rig.app.pending.undos.is_empty(), "nothing left to undo");
    assert!(rig.path.with_file_name("photo.png").exists());

    // Then signal-cli's exit is noticed, which must not report it again.
    let told = rig.app.status_message.clone();
    if !matches!(failure, Failure::AlreadyGone) {
        for event in rig.client.exit_for_test() {
            rig.event(event);
        }
    }
    SignalCliBackend::new(&mut rig.client).drain_events(&mut rig.app);
    assert_eq!(rig.app.status_message, told, "settled once");
    assert_same(&live, &state(&rig.app, conv_id), "after the exit");
}

/// One change on its way when signal-cli exits, and another one refused
/// because it did: both are undone, whichever siggy hears of first (#918).
#[rstest]
#[case::reaction(Act::React("👍"), Act::React("🔥"))]
#[case::pin(Act::Pin, Act::Unpin)]
#[case::block(Act::Block, Act::Unblock)]
#[case::timer(Act::Timer("5m"), Act::Timer("1h"))]
#[case::rename(Act::Rename("One"), Act::Rename("Two"))]
#[tokio::test]
async fn a_refused_change_on_top_of_an_unanswered_one(#[case] first: Act, #[case] second: Act) {
    let mut rig = Rig::new(GROUP);
    let live = state(&rig.app, GROUP);
    let stored = state(&app_at(&rig.path), GROUP);
    rig.act(first, GROUP).await;
    rig.client.end_for_test();
    rig.act(second, GROUP).await;
    assert_eq!(rig.app.pending.undos.len(), 1, "the first is not settled");
    for event in rig.client.exit_for_test() {
        rig.event(event);
    }
    assert!(rig.app.pending.undos.is_empty());
    assert_same(&live, &state(&rig.app, GROUP), "live");
    assert_same(&stored, &state(&app_at(&rig.path), GROUP), "after restart");
}

/// These wait for signal-cli's answer: nothing happens before it, so
/// nothing is lost if siggy stops in between.
#[rstest]
#[case::delete(Act::Delete, ALICE)]
#[case::delete_in_group(Act::Delete, GROUP)]
#[case::timer(Act::Timer("5m"), ALICE)]
#[case::rename(Act::Rename("New Crew"), GROUP)]
#[case::leave(Act::Leave, GROUP)]
#[tokio::test]
async fn nothing_happens_before_the_answer(#[case] act: Act, #[case] conv_id: &str) {
    let mut rig = Rig::new(conv_id);
    let live = state(&rig.app, conv_id);
    let stored = state(&app_at(&rig.path), conv_id);
    rig.act(act, conv_id).await;
    assert_same(&live, &state(&rig.app, conv_id), "live");
    assert_same(
        &stored,
        &state(&app_at(&rig.path), conv_id),
        "after restart",
    );
}

#[rstest]
#[tokio::test]
async fn a_confirmed_delete_removes_every_row(#[values(ALICE, CAROL, GROUP)] conv_id: &str) {
    let mut rig = Rig::new(conv_id);
    let request = rig.act(Act::Delete, conv_id).await;
    assert!(
        rig.app.status_message.starts_with("Deleting"),
        "the wait is shown: {:?}",
        rig.app.status_message
    );
    rig.answer(&request, None);
    rig.both(|app, when| {
        let rows = rows(app, conv_id, RICH);
        assert_eq!(rows.len(), 2, "text and photo, {when}");
        for row in rows {
            assert!(row.is_deleted, "{when}");
            assert_eq!(row.body, "[deleted]", "{when}");
        }
    });
    assert_eq!(rig.app.status_message, "Message deleted for everyone");
}

/// Until the server has it, a message has no timestamp to delete it by.
#[tokio::test]
async fn a_message_on_its_way_cannot_be_deleted_for_everyone() {
    let mut rig = Rig::new(ALICE);
    let conv = rig.app.store.conversations.get_mut(ALICE).unwrap();
    let index = conv.find_msg_idx(RICH).unwrap();
    conv.messages[index].status = Some(MessageStatus::Sending);
    rig.app.active_conversation = Some(ALICE.to_string());
    rig.app.scroll.focused_index = Some(index);
    let request = rig.app.handle_delete_confirm_key(KeyCode::Char('y'));
    assert!(request.is_none());
    assert_eq!(
        rig.app.status_message,
        "can't delete for everyone: this message is still being sent"
    );
    assert!(!rows(&rig.app, ALICE, RICH)[0].is_deleted);
}

/// The chat says so once it is true, not before.
#[rstest]
#[case::pin(Act::Pin, "you pinned a message")]
#[case::unpin(Act::Unpin, "you unpinned a message")]
#[tokio::test]
async fn a_system_row_waits_for_success(
    #[case] act: Act,
    #[case] text: &str,
    #[values(ALICE, GROUP)] conv_id: &str,
) {
    let mut rig = Rig::new(conv_id);
    rig.prepare(act, conv_id);
    let count = |app: &App| {
        let rows = system_rows(app, conv_id);
        rows.iter().filter(|body| *body == text).count()
    };
    let request = rig.act(act, conv_id).await;
    rig.both(|app, when| {
        assert_eq!(count(app), 0, "{when}");
        for row in rows(app, conv_id, RICH) {
            assert_eq!(row.is_pinned, act == Act::Pin, "shown at once, {when}");
        }
    });
    rig.answer(&request, None);
    rig.both(|app, when| assert_eq!(count(app), 1, "{when}"));
}

/// Status lines don't claim success before signal-cli reports it.
#[rstest]
#[case::timer(Act::Timer("5m"), "Disappearing messages set to 5m")]
#[case::add(Act::AddMember, "Added Alice")]
#[case::remove(Act::RemoveMember, "Removed Alice")]
#[case::rename(Act::Rename("New Crew"), "Renamed group to \"New Crew\"")]
#[case::leave(Act::Leave, "Left group \"Climbing Club\"")]
#[tokio::test]
async fn success_is_reported_when_it_is_known(#[case] act: Act, #[case] status: &str) {
    let mut rig = Rig::new(GROUP);
    let alice = (ALICE.to_string(), "Alice".to_string());
    rig.app.store.contact_names.extend([alice]);
    let request = rig.act(act, GROUP).await;
    assert_ne!(rig.app.status_message, status);
    rig.answer(&request, None);
    assert_eq!(rig.app.status_message, status);
    match act {
        Act::Timer(_) => rig.both(|app, when| {
            let timer = app.store.conversations[GROUP].expiration_timer;
            assert_eq!(timer, 300, "{when}");
        }),
        Act::Rename(name) => rig.both(|app, when| {
            assert_eq!(app.store.conversations[GROUP].name, name, "{when}");
        }),
        Act::Leave => {
            assert!(!app_has(&rig.app, GROUP));
            assert_eq!(rig.app.active_conversation, None);
        }
        _ => {}
    }
}

fn app_has(app: &App, conv_id: &str) -> bool {
    app.store.conversations.contains_key(conv_id)
}

/// Two changes of the same thing on their way at once, answered in any
/// order. The last one that worked stays, however late the others fail.
#[rstest]
#[tokio::test]
async fn overlapping_changes_undo_only_what_failed(
    #[values(
        (Act::React("👍"), Act::React("🔥")),
        (Act::Timer("5m"), Act::Timer("1h")),
        (Act::Rename("One"), Act::Rename("Two"))
    )]
    acts: (Act, Act),
    #[values(
        ([(0, false), (1, true)], 2),
        ([(1, true), (0, false)], 2),
        ([(0, true), (1, false)], 1),
        ([(1, false), (0, true)], 1),
        ([(0, false), (1, false)], 0),
        ([(1, false), (0, false)], 0),
        ([(0, true), (1, true)], 2),
        ([(1, true), (0, true)], 2)
    )]
    outcome: ([(usize, bool); 2], usize),
) {
    let mut rig = Rig::new(GROUP);
    let (answers, expected) = outcome;
    let expected = match (expected, acts) {
        (0, _) => None,
        (1, (act, _)) | (_, (_, act)) => Some(act),
    };
    let requests = [rig.act(acts.0, GROUP).await, rig.act(acts.1, GROUP).await];
    for (index, ok) in answers {
        rig.answer(&requests[index], (!ok).then_some(FAILED));
    }
    rig.both(|app, when| {
        let conv = &app.store.conversations[GROUP];
        match acts.0 {
            Act::React(_) => {
                let expected = expected.map(|act| match act {
                    Act::React(emoji) => emoji.to_string(),
                    _ => unreachable!(),
                });
                assert_eq!(own_reaction(app, GROUP), expected, "{when}");
            }
            Act::Timer(_) => {
                let expected = match expected {
                    None => 0,
                    Some(Act::Timer("5m")) => 300,
                    Some(_) => 3600,
                };
                assert_eq!(conv.expiration_timer, expected, "{when}");
            }
            _ => {
                let expected = match expected {
                    Some(Act::Rename(name)) => name,
                    _ => "Climbing Club",
                };
                assert_eq!(conv.name, expected, "{when}");
            }
        }
    });
}

/// Pin and unpin are changes of the same thing too.
#[rstest]
#[case::pin_fails(false, true, false)]
#[case::unpin_fails(true, false, true)]
#[case::both_fail(false, false, false)]
#[tokio::test]
async fn an_unpin_right_after_a_pin(
    #[case] pin_ok: bool,
    #[case] unpin_ok: bool,
    #[case] expected: bool,
    #[values(false, true)] unpin_answered_first: bool,
) {
    let mut rig = Rig::new(ALICE);
    let pin = rig.act(Act::Pin, ALICE).await;
    let unpin = rig.act(Act::Unpin, ALICE).await;
    let mut answers = [(pin, pin_ok), (unpin, unpin_ok)];
    if unpin_answered_first {
        answers.reverse();
    }
    for (request, ok) in &answers {
        rig.answer(request, (!ok).then_some(FAILED));
    }
    rig.both(|app, when| {
        let pinned = rows(app, ALICE, RICH).iter().any(|m| m.is_pinned);
        assert_eq!(pinned, expected, "{when}");
    });
}

/// Our reaction set on the phone while one from here is on its way stays
/// when ours fails, also when both are the same.
#[rstest]
#[tokio::test]
async fn a_failed_reaction_keeps_the_phones(
    #[values(None, Some("🔥"))] before: Option<&str>,
    #[values("👍", "🔥")] here: &'static str,
    #[values(None, Some("👍"), Some("😂"))] phone: Option<&str>,
) {
    let mut rig = Rig::new(ALICE);
    if let Some(emoji) = before {
        rig.event(reaction(ME, ALICE, emoji, false));
    }
    let request = rig.act(Act::React(here), ALICE).await;
    let event = reaction(ME, ALICE, phone.unwrap_or("👍"), phone.is_none());
    rig.event(event);
    rig.answer(&request, Some(FAILED));
    rig.both(|app, when| {
        assert_eq!(own_reaction(app, ALICE).as_deref(), phone, "{when}");
    });
}

/// Someone else's pin, unpin or poll end that says the same as ours.
#[rstest]
#[case::pin(Act::Pin)]
#[case::unpin(Act::Unpin)]
#[case::end_poll(Act::EndPoll)]
#[tokio::test]
async fn a_failed_change_keeps_the_same_one_from_elsewhere(#[case] act: Act) {
    let mut rig = Rig::new(GROUP);
    rig.prepare(act, GROUP);
    let request = rig.act(act, GROUP).await;
    rig.event(match act {
        Act::EndPoll => SignalEvent::PollTerminated {
            conv_id: GROUP.to_string(),
            target_timestamp: POLL,
        },
        _ => pinned_by(ALICE, GROUP, act == Act::Pin),
    });
    rig.answer(&request, Some(FAILED));
    rig.both(|app, when| match act {
        Act::EndPoll => {
            let closed = rows(app, GROUP, POLL)[0].poll_data.as_ref().unwrap().closed;
            assert!(closed, "{when}");
        }
        _ => {
            let pinned = rows(app, GROUP, RICH).iter().any(|m| m.is_pinned);
            assert_eq!(pinned, act == Act::Pin, "{when}");
        }
    });
}

/// The contact list says we accepted them (on the phone, say).
#[tokio::test]
async fn a_failed_accept_keeps_a_contact_accepted() {
    let mut rig = Rig::new(ALICE);
    let request = rig.act(Act::Accept, ALICE).await;
    rig.event(SignalEvent::ContactList(vec![Contact {
        number: Some(ALICE.to_string()),
        name: Some("Alice".to_string()),
        uuid: None,
        username: None,
    }]));
    rig.answer(&request, Some(FAILED));
    rig.both(|app, when| assert!(app.store.conversations[ALICE].accepted, "{when}"));
}

/// A failed accept asks again.
#[tokio::test]
async fn a_failed_accept_shows_the_request_again() {
    let mut rig = Rig::new(ALICE);
    let request = rig.act(Act::Accept, ALICE).await;
    assert!(!rig.app.is_overlay(OverlayKind::MessageRequest));
    rig.answer(&request, Some(FAILED));
    assert!(rig.app.is_overlay(OverlayKind::MessageRequest));
}

/// Deleting a request deletes our copy, which is what was asked for. The
/// request only tells our other devices.
#[tokio::test]
async fn a_deleted_request_stays_deleted() {
    let mut rig = Rig::new(ALICE);
    rig.app.active_conversation = Some(ALICE.to_string());
    let request = rig.app.handle_message_request_key(KeyCode::Char('d'));
    rig.dispatch(request.unwrap()).await;
    let line: Value = serde_json::from_str(&rig.wire.try_recv().unwrap()).unwrap();
    rig.answer(&line, Some(FAILED));
    rig.both(|app, when| assert!(!app_has(app, ALICE), "{when}"));
    assert_eq!(
        rig.app.status_message,
        format!("Deleted here, but your other devices were not told: {FAILED}")
    );
}

/// signal-cli stores a block before it uses the network (ManagerImpl.
/// setContactsBlocked), so after this error it still has it.
#[rstest]
#[case::block(Act::Block, "block", true)]
#[case::unblock(Act::Unblock, "unblock", false)]
#[tokio::test]
async fn a_block_signal_cli_kept_stays(
    #[case] act: Act,
    #[case] name: &str,
    #[case] blocked: bool,
    #[values(ALICE, GROUP)] conv_id: &str,
) {
    let mut rig = Rig::new(conv_id);
    rig.prepare(act, conv_id);
    let request = rig.act(act, conv_id).await;
    let error =
        format!("Failed to sync {name} to linked devices: timeout (UnexpectedErrorException)");
    rig.answer(&request, Some(&error));
    rig.both(|app, when| {
        assert_eq!(
            app.blocked.conversations.contains(conv_id),
            blocked,
            "{when}"
        );
    });
    assert!(rig.app.status_message.contains(&error));
}

/// A message sent while the timer change is on its way gets the timer its
/// recipients see: signal-cli puts a new 1:1 timer on it at once, a group's
/// only when the server has confirmed it. A failed change leaves the old
/// one on it, or our copy would vanish and theirs would not.
#[rstest]
#[case::failed(ALICE, false, 0)]
#[case::failed_in_group(GROUP, false, 0)]
#[case::worked(ALICE, true, 300)]
#[case::worked_in_group(GROUP, true, 0)]
#[tokio::test]
async fn a_message_sent_during_a_timer_change(
    #[case] conv_id: &str,
    #[case] ok: bool,
    #[case] expected: i64,
) {
    let mut rig = Rig::new(conv_id);
    let old = rows(&rig.app, conv_id, RICH)[0].expires_in_seconds;
    let request = rig.act(Act::Timer("5m"), conv_id).await;
    rig.app.input.buffer = "meanwhile".to_string();
    assert!(rig.app.handle_input().is_some());
    rig.answer(&request, (!ok).then_some(FAILED));
    rig.app.input.buffer = "afterwards".to_string();
    assert!(rig.app.handle_input().is_some());

    rig.both(|app, when| {
        let find = |body: &str| {
            let messages = &app.store.conversations[conv_id].messages;
            messages.iter().find(|m| m.body == body).unwrap().clone()
        };
        let meanwhile = find("meanwhile");
        assert_eq!(meanwhile.expires_in_seconds, expected, "{when}");
        let start = if expected > 0 {
            meanwhile.timestamp_ms
        } else {
            0
        };
        assert_eq!(meanwhile.expiration_start_ms, start, "{when}");
        let after = find("afterwards").expires_in_seconds;
        assert_eq!(after, if ok { 300 } else { 0 }, "{when}");
        let earlier = rows(app, conv_id, RICH)[0].expires_in_seconds;
        assert_eq!(earlier, old, "sent before the change, {when}");
    });
}

/// The message was deleted on the phone while our reaction was on its way.
#[tokio::test]
async fn a_deleted_message_gets_no_reaction_back() {
    let mut rig = Rig::new(ALICE);
    rig.event(reaction(ME, ALICE, "🔥", false));
    let request = rig.act(Act::React("👍"), ALICE).await;
    rig.event(SignalEvent::RemoteDeleteReceived {
        conv_id: ALICE.to_string(),
        sender: ME.to_string(),
        target_timestamp: RICH,
    });
    let before = state(&rig.app, ALICE);
    rig.answer(&request, Some(FAILED));
    assert_same(&before, &state(&rig.app, ALICE), "live");
}

/// The chat went away while the reaction was on its way: nothing comes
/// back into the database for it.
#[tokio::test]
async fn a_deleted_chat_stays_empty() {
    let mut rig = Rig::new(ALICE);
    rig.event(reaction(ME, ALICE, "🔥", false));
    let request = rig.act(Act::React("👍"), ALICE).await;
    rig.app.delete_active_conversation();
    rig.answer(&request, Some(FAILED));
    assert!(rig.app.db.load_reactions(ALICE).unwrap().is_empty());
    assert!(!app_has(&rig.app, ALICE));
}
