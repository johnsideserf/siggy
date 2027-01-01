//! Blocks made on the phone, as signal-cli lists them (#895).
//!
//! Every test goes through signal-cli's stdin and stdout: the lists have the
//! keys that `JsonContact` and `ListGroupsCommand.JsonGroup` write.

use std::path::{Path, PathBuf};
use std::time::Instant;

use crossterm::event::{KeyCode, KeyModifiers};
use rstest::rstest;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::Backend;
use super::signal_cli::SignalCliBackend;
use crate::app::App;
use crate::db::Database;
use crate::domain::{BlockState, SendRequest};
use crate::signal::client::SignalClient;
use crate::signal::types::{SignalEvent, SignalMessage};

const ME: &str = "+12025550100";
const ALICE: &str = "+12025550101";
const ALICE_UUID: &str = "00000000-0000-4000-8000-000000000101";
/// Known by uuid only.
const CAROL: &str = "00000000-0000-4000-8000-000000000103";
/// Not a contact: signal-cli knows no name the user gave them.
const SAM: &str = "+12025550199";
const SAM_UUID: &str = "00000000-0000-4000-8000-000000000199";
const GROUP: &str = "dGVzdGdyb3VwaWQ=";
const FAILED: &str = "Failed to send message";
/// signal-cli has done it, but couldn't tell the phone.
const NOT_SYNCED: &str = "Failed to sync block to linked devices: timeout";

struct Rig {
    app: App,
    path: PathBuf,
    client: SignalClient,
    wire: mpsc::Receiver<String>,
    /// Time of the last message (ms): two in one millisecond are one.
    clock: i64,
}

fn methods(sent: &[(String, String)]) -> Vec<&str> {
    sent.iter().map(|(method, _)| method.as_str()).collect()
}

fn app_at(path: &Path) -> App {
    let db = Database::open(path).unwrap();
    let mut app = App::new(ME.to_string(), db, &path.with_file_name("config.toml"));
    app.load_from_db().unwrap();
    app.set_connected();
    app.sync.active = false;
    app.send_read_receipts = true;
    app
}

/// A `listContacts` entry. `blocked: None` leaves the field out.
fn contact(
    number: Option<&str>,
    uuid: Option<&str>,
    name: Option<&str>,
    blocked: Option<bool>,
) -> Value {
    let mut entry = json!({
        "number": number, "uuid": uuid, "username": null, "name": name,
        "givenName": name, "familyName": null, "nickName": null,
        "nickGivenName": null, "nickFamilyName": null, "note": null,
        "color": null, "isArchived": false, "isHidden": false,
        "messageExpirationTime": 0, "profileSharing": name.is_some(),
        "unregistered": false, "profile": null,
    });
    if let Some(blocked) = blocked {
        entry["isBlocked"] = blocked.into();
    }
    entry
}

/// How signal-cli lists `conv_id`.
fn listed(conv_id: &str, blocked: Option<bool>) -> Value {
    match conv_id {
        ALICE => contact(Some(ALICE), Some(ALICE_UUID), Some("Alice"), blocked),
        CAROL => contact(None, Some(CAROL), Some("Carol"), blocked),
        SAM => contact(Some(SAM), Some(SAM_UUID), None, blocked),
        GROUP => {
            let mut group = json!({
                "id": GROUP, "name": "Climbing Club", "isMember": true, "members": [],
                "messageExpirationTime": 0,
            });
            if let Some(blocked) = blocked {
                group["isBlocked"] = blocked.into();
            }
            group
        }
        _ => panic!("nobody lists {conv_id}"),
    }
}

impl Rig {
    /// siggy with the open, accepted chat `conv_id`.
    fn new(conv_id: &str) -> Self {
        let path = crate::test_support::test_tempdir().join("siggy-test.db");
        let mut app = app_at(&path);
        app.store
            .get_or_create_conversation(conv_id, conv_id, conv_id == GROUP, &app.db);
        app.active_conversation = Some(conv_id.to_string());
        let (client, wire) = SignalClient::for_test(ME);
        Self {
            app,
            path,
            client,
            wire,
            clock: 1_700_000_000_000,
        }
    }

    /// Ask signal-cli for the list that has `conv_id`. Returns the RPC id.
    async fn ask(&mut self, conv_id: &str) -> String {
        let id = if conv_id == GROUP {
            self.client.list_groups().await
        } else {
            self.client.list_contacts().await
        };
        self.wire.try_recv().expect("a request");
        id.unwrap()
    }

    /// signal-cli writes `reply`.
    fn read(&mut self, reply: Value) {
        for event in self.client.read_all_for_test(&reply.to_string()) {
            self.app.handle_signal_event(event);
        }
    }

    fn answer_list(&mut self, id: &str, entries: Vec<Value>) {
        self.read(json!({ "jsonrpc": "2.0", "id": id, "result": entries }));
    }

    /// Ask for the list and get it.
    async fn list(&mut self, conv_id: &str, entries: Vec<Value>) {
        let id = self.ask(conv_id).await;
        self.answer_list(&id, entries);
    }

    fn command(&mut self, text: &str) -> Option<crate::app::SendRequest> {
        self.app.input.buffer = text.to_string();
        self.app.input.cursor = text.len();
        self.app.handle_input()
    }

    /// `/block` or `/unblock` in the open chat. Returns the request's id.
    async fn send(&mut self, text: &str) -> String {
        let request = self.command(text);
        let request = request.unwrap_or_else(|| panic!("no request: {}", self.app.status_message));
        SignalCliBackend::new(&mut self.client)
            .dispatch(&mut self.app, request)
            .await;
        let line: Value = serde_json::from_str(&self.wire.try_recv().unwrap()).unwrap();
        assert_eq!(line["method"], text[1..]);
        line["id"].as_str().unwrap().to_string()
    }

    /// `/block` or `/unblock` that has to wait, so nothing is sent.
    async fn send_later(&mut self, text: &str) {
        let request = self.command(text).expect("a request");
        SignalCliBackend::new(&mut self.client)
            .dispatch(&mut self.app, request)
            .await;
        assert_eq!(self.sent(), [], "{text} waits");
    }

    /// The main loop comes round. Returns what that sends, see [`Self::sent`].
    async fn pass(&mut self) -> Vec<(String, String)> {
        SignalCliBackend::new(&mut self.client)
            .send_waiting_blocks(&mut self.app)
            .await;
        self.sent()
    }

    /// Method and id of each request signal-cli got.
    fn sent(&mut self) -> Vec<(String, String)> {
        let mut sent = Vec::new();
        while let Ok(line) = self.wire.try_recv() {
            let line: Value = serde_json::from_str(&line).unwrap();
            let text = |key: &str| line[key].as_str().unwrap().to_string();
            sent.push((text("method"), text("id")));
        }
        sent
    }

    /// signal-cli exits. siggy hears of the requests first, then of the end.
    fn exit(&mut self) {
        self.client.end_for_test();
        for event in self.client.exit_for_test() {
            self.app.handle_signal_event(event);
        }
    }

    fn answer(&mut self, id: &str, error: Option<&str>) {
        self.read(match error {
            Some(text) => json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": -1, "message": text, "data": null } }),
            None => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        });
    }

    /// siggy blocked `conv_id` in an earlier session.
    fn blocked_before(&mut self, conv_id: &str) {
        self.app.blocked.conversations.insert(conv_id.to_string());
        self.app.db.set_blocked(conv_id, true).unwrap();
    }

    fn message_from(&mut self, source: &str, conv_id: &str) {
        self.clock += 1;
        self.app
            .handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
                source: source.to_string(),
                timestamp: chrono::DateTime::from_timestamp_millis(self.clock).unwrap(),
                body: Some("hello".to_string()),
                group_id: (conv_id == GROUP).then(|| GROUP.to_string()),
                ..Default::default()
            }));
    }

    /// Who gets a read receipt now.
    fn receipts(&mut self) -> Vec<String> {
        let receipts = self.app.take_read_receipts().into_iter();
        receipts.map(|r| r.recipient).collect()
    }

    /// Whether the open chat is told that the user types, however they do.
    fn shows_typing(&mut self) -> bool {
        type Act = fn(&mut App) -> Option<SendRequest>;
        let ways: [(&str, Act); 4] = [
            ("", |app| app.handle_paste("hi".to_string())),
            ("", |app| {
                app.handle_insert_key(KeyModifiers::NONE, KeyCode::Char('a'))
            }),
            ("a", |app| {
                app.handle_insert_key(KeyModifiers::ALT, KeyCode::Enter)
            }),
            ("two words", |app| {
                app.handle_insert_key(KeyModifiers::CONTROL, KeyCode::Char('w'))
            }),
        ];
        let shown = ways.map(|(text, act)| {
            self.app.input.buffer = text.to_string();
            self.app.input.cursor = text.len();
            let request = act(&mut self.app);
            let started = matches!(request, Some(SendRequest::Typing { stop: false, .. }));
            assert_eq!(started, request.is_some(), "{request:?}");
            assert_eq!(self.app.typing.reset(), started, "a stop follows a start");
            started
        });
        assert!(shown.iter().all(|s| *s == shown[0]), "{shown:?}");
        shown[0]
    }

    /// The engine connected so long ago that no report is waited for.
    fn waited_long_enough(&mut self) {
        self.app.blocked.connected_at = Some(Instant::now() - BlockState::REPORT_WAIT);
    }

    /// Whether siggy shows `conv_id` as blocked, and whether it has stored
    /// a block of its own.
    fn shown_and_stored(&self, conv_id: &str) -> (bool, bool) {
        let restarted = app_at(&self.path);
        let stored = restarted.is_blocked(conv_id);
        let own = self.app.blocked.conversations.contains(conv_id);
        assert_eq!(own, stored, "siggy's own block, live and after a restart");
        (self.app.is_blocked(conv_id), stored)
    }
}

/// A block made on the phone counts here like one made in siggy, also a
/// stranger's, whom the contact list itself leaves out.
#[rstest]
#[tokio::test]
async fn a_chat_blocked_on_the_phone_is_blocked_here(
    #[values(ALICE, CAROL, SAM, GROUP)] conv_id: &str,
) {
    let mut rig = Rig::new(conv_id);
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, false));

    let sender = if conv_id == GROUP { ALICE } else { conv_id };
    rig.message_from(sender, conv_id);
    assert!(rig.app.pending.read_receipts.is_empty(), "no read receipt");
    rig.app.active_conversation = None;
    rig.message_from(sender, conv_id);
    assert!(!rig.app.notifications.pending_bell, "no notification");
    rig.app.active_conversation = Some(conv_id.to_string());
    let id = rig.send("/block").await;
    rig.answer(&id, None);
    assert!(rig.app.is_blocked(conv_id));
    rig.sent();

    // And unblocked there.
    rig.list(conv_id, vec![listed(conv_id, Some(false))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
    rig.app.active_conversation = None;
    rig.message_from(sender, conv_id);
    assert!(rig.app.notifications.pending_bell);
    rig.app.active_conversation = Some(conv_id.to_string());
    rig.message_from(sender, conv_id);
    assert!(!rig.app.pending.read_receipts.is_empty());
}

/// The other list says nothing about this one's chats.
#[tokio::test]
async fn each_list_replaces_only_its_own_blocks() {
    let mut rig = Rig::new(ALICE);
    rig.app
        .store
        .get_or_create_conversation(GROUP, "Climbing Club", true, &rig.app.db);
    rig.list(ALICE, vec![listed(ALICE, Some(true))]).await;
    rig.list(GROUP, vec![listed(GROUP, Some(true))]).await;
    assert!(rig.app.is_blocked(ALICE) && rig.app.is_blocked(GROUP));
    rig.list(GROUP, vec![]).await;
    assert!(rig.app.is_blocked(ALICE) && !rig.app.is_blocked(GROUP));
    rig.list(ALICE, vec![]).await;
    assert!(!rig.app.is_blocked(ALICE));
}

/// signal-cli's answer is the truth, also for a block that siggy stored.
#[rstest]
#[tokio::test]
async fn an_unblock_on_the_phone_ends_a_stored_block(
    #[values(ALICE, CAROL, SAM, GROUP)] conv_id: &str,
) {
    let mut rig = Rig::new(conv_id);
    rig.blocked_before(conv_id);
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, true));
    rig.list(conv_id, vec![listed(conv_id, Some(false))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
}

/// A list without the field, or with something else in it, changes nothing.
#[rstest]
#[tokio::test]
async fn a_list_that_does_not_say_changes_nothing(
    #[values(ALICE, GROUP)] conv_id: &str,
    #[values(false, true)] own: bool,
    #[values(None, Some(Value::Null), Some(json!("yes")))] field: Option<Value>,
) {
    let mut rig = Rig::new(conv_id);
    if own {
        rig.blocked_before(conv_id);
    } else {
        rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    }
    let mut entry = listed(conv_id, None);
    if let Some(value) = field {
        entry["isBlocked"] = value;
    }
    rig.list(conv_id, vec![entry]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, own));
}

/// signal-cli leaves hidden and unregistered people out of its list
/// (RecipientStore.getRecipients), so a missing one may still be blocked.
#[rstest]
#[tokio::test]
async fn a_stored_block_outlasts_a_list_without_the_chat(#[values(ALICE, GROUP)] conv_id: &str) {
    let mut rig = Rig::new(conv_id);
    rig.blocked_before(conv_id);
    rig.list(conv_id, vec![]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, true));
}

/// A chat goes by number or uuid, and so does signal-cli's entry.
#[rstest]
#[case::chat_by_uuid(ALICE_UUID, Some(ALICE), Some(ALICE_UUID))]
#[case::entry_by_uuid(ALICE, None, Some(ALICE_UUID))]
#[case::entry_by_number(ALICE_UUID, Some(ALICE), None)]
#[tokio::test]
async fn a_block_finds_its_chat_by_number_and_uuid(
    #[case] conv_id: &str,
    #[case] number: Option<&str>,
    #[case] uuid: Option<&str>,
) {
    let mut rig = Rig::new(conv_id);
    if number.is_none() || uuid.is_none() {
        // Learned from an earlier list.
        let numbers = &mut rig.app.store.number_to_uuid;
        numbers.insert(ALICE.to_string(), ALICE_UUID.to_string());
    }
    // Nameless, so that the contact list itself leaves the chat alone.
    let entry = |blocked| contact(number, uuid, None, Some(blocked));
    rig.list(conv_id, vec![entry(true)]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, false));
    rig.blocked_before(conv_id);
    rig.list(conv_id, vec![entry(false)]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
}

/// A list that was asked for before a block or unblock, whose answer says
/// how things were before it, or how they are after it.
#[rstest]
#[tokio::test]
async fn an_older_list_does_not_undo_a_change_made_here(
    #[values(ALICE, SAM, GROUP)] conv_id: &str,
    #[values("/block", "/unblock")] command: &str,
    #[values(false, true)] list_first: bool,
    #[values(
        None,
        Some(FAILED),
        Some("Failed to sync block to linked devices: timeout")
    )]
    error: Option<&str>,
    #[values(false, true)] list_says: bool,
) {
    let mut rig = Rig::new(conv_id);
    let before = command == "/unblock";
    if before {
        rig.blocked_before(conv_id);
        rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    }
    let list = rig.ask(conv_id).await;
    let request = rig.send(command).await;
    let late = vec![listed(conv_id, Some(list_says))];
    if list_first {
        rig.answer_list(&list, late.clone());
        assert_eq!(rig.app.is_blocked(conv_id), !before, "still on its way");
        rig.answer(&request, error);
    } else {
        rig.answer(&request, error);
        rig.answer_list(&list, late);
    }
    let after = if error == Some(FAILED) {
        before
    } else {
        !before
    };
    assert_eq!(rig.shown_and_stored(conv_id), (after, after));

    // The next list counts again.
    rig.list(conv_id, vec![listed(conv_id, Some(false))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    assert_eq!(rig.shown_and_stored(conv_id), (true, false));
}

/// One asked for while the block is on its way may be from before it too.
#[tokio::test]
async fn a_list_asked_for_during_a_block_does_not_undo_it() {
    let mut rig = Rig::new(ALICE);
    let request = rig.send("/block").await;
    let list = rig.ask(ALICE).await;
    rig.answer(&request, None);
    rig.answer_list(&list, vec![listed(ALICE, Some(false))]);
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
}

/// The rest of such a list counts.
#[tokio::test]
async fn an_older_list_still_counts_for_other_chats() {
    let mut rig = Rig::new(ALICE);
    rig.app
        .store
        .get_or_create_conversation(CAROL, "Carol", false, &rig.app.db);
    rig.blocked_before(CAROL);
    let list = rig.ask(ALICE).await;
    rig.send("/block").await;
    let entries = vec![listed(ALICE, Some(false)), listed(CAROL, Some(false))];
    rig.answer_list(&list, entries);
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
    assert_eq!(rig.shown_and_stored(CAROL), (false, false));
}

/// After a failure nobody knows what a list that came in the meantime was
/// right about, so siggy asks again.
#[rstest]
#[tokio::test]
async fn a_failed_change_asks_for_a_new_list(#[values(ALICE, GROUP)] conv_id: &str) {
    let mut rig = Rig::new(conv_id);
    let request = rig.send("/block").await;
    rig.answer(&request, Some(FAILED));
    let pending = &rig.app.pending;
    assert_eq!(pending.contacts_refresh_now, conv_id != GROUP);
    assert_eq!(pending.groups_refresh_now, conv_id == GROUP);
}

/// `/unblock` really unblocks a chat that was blocked on the phone, and a
/// failure leaves exactly what was there.
#[rstest]
#[tokio::test]
async fn a_phone_block_can_be_undone_here(
    #[values(ALICE, SAM, CAROL, GROUP)] conv_id: &str,
    #[values(false, true)] own: bool,
) {
    let mut rig = Rig::new(conv_id);
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    if own {
        rig.blocked_before(conv_id);
    }
    let request = rig.send("/unblock").await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false), "at once");
    rig.answer(&request, Some(FAILED));
    assert_eq!(rig.shown_and_stored(conv_id), (true, own), "undone");
    assert!(rig.app.status_message.starts_with("Not unblocked"));

    let request = rig.send("/unblock").await;
    rig.answer(&request, None);
    assert_eq!(rig.shown_and_stored(conv_id), (false, false));
}

// --- One block or unblock of a chat at a time (#1020) ---

/// signal-cli runs requests side by side, so the second of two could be done
/// first. It goes out once the first is answered, and only if signal-cli
/// hasn't confirmed what it asks for. For a block after an unblock see
/// [`an_unblock_and_then_a_block`].
#[rstest]
#[case::the_other_way(&["/block", "/unblock"], None, &["unblock"])]
#[case::and_back(&["/block", "/unblock", "/block"], None, &[])]
#[case::often(&["/block", "/unblock", "/block", "/unblock"], None, &["unblock"])]
#[case::kept_without_network(&["/block", "/unblock", "/block"], Some(NOT_SYNCED), &[])]
#[case::undone_without_network(&["/block", "/unblock"], Some(NOT_SYNCED), &["unblock"])]
#[case::failed(&["/block", "/unblock", "/block"], Some(FAILED), &["block"])]
#[case::perhaps_failed(&["/block", "/unblock"], Some(FAILED), &["unblock"])]
#[tokio::test]
async fn a_later_command_waits_for_the_answer(
    #[values(ALICE, CAROL, GROUP)] conv_id: &str,
    #[case] commands: &[&str],
    #[case] first_answer: Option<&str>,
    #[case] then: &[&str],
) {
    let mut rig = Rig::new(conv_id);
    let first = rig.send(commands[0]).await;
    for command in &commands[1..] {
        rig.send_later(command).await;
        let wanted = *command == "/block";
        assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted), "at once");
        assert_eq!(rig.pass().await, [], "the first is not answered");
    }
    let wanted = commands.last() == Some(&"/block");
    rig.answer(&first, first_answer);
    assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted), "answered");
    assert!(
        !rig.app.status_message.starts_with("Not ") && (then.is_empty() || !told_not_synced(&rig)),
        "not the last word: {}",
        rig.app.status_message
    );
    // A list doesn't have what waits.
    rig.list(conv_id, vec![listed(conv_id, Some(!wanted))])
        .await;
    if !then.is_empty() {
        assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted), "a list");
    }

    let sent = rig.pass().await;
    assert_eq!(methods(&sent), then);
    let Some((_, id)) = sent.first() else { return };
    rig.answer(id, None);
    assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted), "done");
    let by_engine = rig.app.blocked.is_blocked_by_engine(|id| id == conv_id);
    assert_eq!(by_engine, wanted);
    assert_eq!(rig.pass().await, [], "nothing is sent twice");
}

fn told_not_synced(rig: &Rig) -> bool {
    rig.app.status_message.contains("were not told")
}

/// The block doesn't wait, so that it isn't lost if siggy ends first. Nobody
/// knows then which was done last, so it goes out once more after both.
///
/// A failure undoes only itself: what is there then is what signal-cli did
/// before it.
#[rstest]
#[case::both_work(None, None, true)]
#[case::unblock_fails(Some(FAILED), None, true)]
#[case::block_fails(None, Some(FAILED), false)]
#[case::both_fail(Some(FAILED), Some(FAILED), true)]
#[tokio::test]
async fn an_unblock_and_then_a_block(
    #[values(ALICE, GROUP)] conv_id: &str,
    #[values(false, true)] was_own: bool,
    #[values(false, true)] block_answered_first: bool,
    #[case] unblock: Option<&str>,
    #[case] block: Option<&str>,
    #[case] expected: bool,
) {
    let mut rig = Rig::new(conv_id);
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    if was_own {
        rig.blocked_before(conv_id);
    }
    let first = rig.send("/unblock").await;
    let second = rig.send("/block").await;
    let mut answers = [(&first, unblock), (&second, block)];
    if block_answered_first {
        answers.reverse();
    }
    for (id, error) in answers {
        assert_eq!(rig.pass().await, [], "not before both are answered");
        rig.answer(id, error);
        assert!(rig.app.is_blocked(conv_id), "the last wish");
        assert!(!rig.app.status_message.starts_with("Not "));
    }
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["block"]);
    rig.answer(&sent[0].1, block);
    let own = block.is_none() || (expected && was_own);
    assert_eq!(rig.shown_and_stored(conv_id), (expected, own));
    let by_engine = rig.app.blocked.is_blocked_by_engine(|id| id == conv_id);
    assert_eq!(by_engine, expected, "signal-cli has it so too");
    let told = rig.app.status_message.starts_with("Not blocked: ");
    assert_eq!(told, block.is_some());
    assert_eq!(rig.pass().await, []);
}

/// The same with the block first.
#[rstest]
#[tokio::test]
async fn a_failed_unblock_after_a_block(#[values(None, Some(FAILED))] block: Option<&str>) {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    rig.answer(&first, block);
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["unblock"]);
    rig.answer(&sent[0].1, Some(FAILED));
    let blocked = block.is_none();
    assert_eq!(rig.shown_and_stored(ALICE), (blocked, blocked));
    assert!(rig.app.status_message.starts_with("Not unblocked: "));
}

#[tokio::test]
async fn different_chats_do_not_wait_for_each_other() {
    let mut rig = Rig::new(ALICE);
    let store = &mut rig.app.store;
    store.get_or_create_conversation(CAROL, "Carol", false, &rig.app.db);
    store.get_or_create_conversation(GROUP, "Climbing Club", true, &rig.app.db);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    for id in [CAROL, GROUP] {
        rig.app.active_conversation = Some(id.to_string());
        rig.send("/block").await;
    }
    rig.answer(&first, None);
    assert_eq!(methods(&rig.pass().await), ["unblock"]);
}

/// The chat moves from its uuid to its number in between.
#[tokio::test]
async fn a_waiting_unblock_follows_its_chat_to_the_number() {
    let mut rig = Rig::new(ALICE_UUID);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    rig.list(ALICE, vec![listed(ALICE, Some(true))]).await;
    assert_eq!(rig.app.active_conversation.as_deref(), Some(ALICE));
    assert!(!rig.app.is_blocked(ALICE));
    rig.answer(&first, None);
    assert_eq!(rig.app.pending.blocks[0].conv_id, ALICE);
    rig.send_later("/block").await;
    rig.send_later("/unblock").await;
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["unblock"]);
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(ALICE), (false, false));
}

/// Nobody knows whether signal-cli did the first before it exited. So the
/// last wish goes to the next signal-cli, once, when that has answered.
#[rstest]
#[tokio::test]
async fn a_waiting_command_outlasts_an_exit(
    #[values(&["/block", "/unblock"], &["/block", "/unblock", "/block"])] commands: &[&str],
    #[values(false, true)] typed_after_the_end: bool,
    #[values(false, true)] changed_while_down: bool,
) {
    let mut rig = Rig::new(ALICE);
    rig.send(commands[0]).await;
    if typed_after_the_end {
        rig.client.end_for_test();
    }
    for command in &commands[1..] {
        rig.send_later(command).await;
    }
    rig.exit();
    rig.pass().await;
    let mut wanted = commands.last() == Some(&"/block");
    assert_eq!(rig.shown_and_stored(ALICE), (wanted, wanted), "exited");
    rig.app.handle_signal_event(SignalEvent::Disconnected);
    if changed_while_down {
        wanted = !wanted;
        let command = if wanted { "/block" } else { "/unblock" };
        rig.send_later(command).await;
    }
    assert_eq!(rig.shown_and_stored(ALICE), (wanted, wanted), "down");
    assert!(!rig.app.status_message.starts_with("Not "));

    (rig.client, rig.wire) = SignalClient::for_test(ME);
    assert_eq!(rig.pass().await, [], "started is not connected");
    rig.app.set_connected();
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), [if wanted { "block" } else { "unblock" }]);
    assert_eq!(rig.pass().await, [], "once");
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(ALICE), (wanted, wanted), "done");
    assert_eq!(rig.pass().await, []);
}

/// It exits with the last wish on its way: that is undone, and siggy says so.
#[tokio::test]
async fn a_waited_command_that_is_lost_is_reported() {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    rig.answer(&first, None);
    assert_eq!(rig.pass().await.len(), 1);
    rig.exit();
    assert_eq!(rig.app.status_message, "Not unblocked: signal-cli stopped");
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
    assert!(rig.app.pending.contacts_refresh_now, "what signal-cli has");
    assert_eq!(rig.pass().await, []);
}

/// signal-cli doesn't answer the first, so the second goes out after a while.
/// If the first is done after all, maybe after the second, the last wish is
/// sent again.
#[rstest]
#[case::never(None)]
#[case::late(Some(None))]
#[case::late_failure(Some(Some(FAILED)))]
#[tokio::test]
async fn an_unanswered_command_does_not_hold_the_next_one_for_ever(
    #[values(ALICE, GROUP)] conv_id: &str,
    #[values("/block", "/unblock")] command: &str,
    #[case] late: Option<Option<&str>>,
) {
    let mut rig = Rig::new(conv_id);
    let wanted = command == "/unblock";
    let other = if wanted { "/block" } else { "/unblock" };
    if wanted {
        rig.blocked_before(conv_id);
    }
    let first = rig.send(command).await;
    if wanted {
        let at_once = rig.send(other).await;
        rig.answer(&at_once, None);
    } else {
        rig.send_later(other).await;
    }
    assert_eq!(rig.pass().await, []);
    let since = &mut rig.app.pending.undos[0].since;
    *since = since.checked_sub(BlockState::ANSWER_WAIT).unwrap();
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), [&other[1..]]);
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted));
    assert_eq!(rig.pass().await, []);

    let Some(error) = late else { return };
    rig.answer(&first, error);
    assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted), "late");
    let again = rig.pass().await;
    if error.is_some() {
        assert_eq!(again, [], "it changed nothing");
        return;
    }
    assert_eq!(methods(&again), [&other[1..]]);
    rig.answer(&again[0].1, None);
    assert_eq!(rig.shown_and_stored(conv_id), (wanted, wanted));
    assert_eq!(rig.pass().await, []);
}

/// The late answer to a block says nothing about one that waits, as an
/// unblock went out in between: it is on its way, or was already done.
#[rstest]
#[tokio::test]
async fn a_late_answer_does_not_stand_in_for_a_newer_block(
    #[values(false, true)] unblocked_first: bool,
) {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    let since = &mut rig.app.pending.undos[0].since;
    *since = since.checked_sub(BlockState::ANSWER_WAIT).unwrap();
    let unblock = rig.send("/unblock").await;
    if unblocked_first {
        rig.answer(&unblock, None);
        let block = rig.send("/block").await;
        rig.send_later("/unblock").await;
        rig.send_later("/block").await;
        rig.answer(&block, Some(FAILED));
        rig.answer(&first, None);
    } else {
        let block = rig.send("/block").await;
        rig.answer(&first, None);
        rig.answer(&unblock, None);
        rig.answer(&block, Some(FAILED));
    }
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["block"]);
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
}

/// The second went out after that wait, and both fail in the end.
#[tokio::test]
async fn both_fail_after_a_long_wait() {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    let since = &mut rig.app.pending.undos[0].since;
    *since = since.checked_sub(BlockState::ANSWER_WAIT).unwrap();
    let sent = rig.pass().await;
    rig.answer(&first, Some(FAILED));
    rig.answer(&sent[0].1, Some(FAILED));
    assert_eq!(rig.shown_and_stored(ALICE), (false, false));
}

/// Deleting the chat doesn't take back what waits.
#[tokio::test]
async fn a_waiting_unblock_outlasts_its_chat() {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    rig.send_later("/unblock").await;
    rig.app.delete_active_conversation();
    rig.answer(&first, None);
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["unblock"]);
    rig.answer(&sent[0].1, None);
    assert!(!rig.app.is_blocked(ALICE));
}

/// While an unblock of a chat that only the phone blocked is on its way, a
/// list changes nothing, whatever it says. If it fails, or never gets out,
/// the phone's block is still there.
#[rstest]
#[tokio::test]
async fn a_list_during_a_failed_unblock_does_not_lose_the_phones_block(
    #[values(ALICE, GROUP)] conv_id: &str,
    #[values(None, Some(true), Some(false))] list_says: Option<bool>,
) {
    let mut rig = Rig::new(conv_id);
    rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    let request = rig.send("/unblock").await;
    let entries = list_says.map(|blocked| listed(conv_id, Some(blocked)));
    rig.list(conv_id, entries.into_iter().collect()).await;
    assert_eq!(rig.shown_and_stored(conv_id), (false, false), "at once");
    rig.answer(&request, Some(FAILED));
    assert_eq!(rig.shown_and_stored(conv_id), (true, false), "undone");

    rig.wire.close();
    let request = rig.command("/unblock").expect("a request");
    SignalCliBackend::new(&mut rig.client)
        .dispatch(&mut rig.app, request)
        .await;
    assert!(rig.app.status_message.starts_with("Not unblocked"));
    assert_eq!(rig.shown_and_stored(conv_id), (true, false), "never sent");
}

/// The first of two unblocks fails while the second waits, or is on its way.
/// If that fails too, the block in between counts.
#[tokio::test]
async fn a_second_unblock_keeps_the_chat_unblocked() {
    let mut rig = Rig::new(ALICE);
    rig.list(ALICE, vec![listed(ALICE, Some(true))]).await;
    let first = rig.send("/unblock").await;
    let block = rig.send("/block").await;
    rig.send_later("/unblock").await;
    rig.answer(&first, Some(FAILED));
    assert_eq!(rig.pass().await, [], "the block is not answered");
    rig.answer(&block, None);
    assert_eq!(rig.shown_and_stored(ALICE), (false, false), "waits");
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["unblock"]);
    assert_eq!(rig.shown_and_stored(ALICE), (false, false), "on its way");
    rig.answer(&sent[0].1, Some(FAILED));
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
}

/// The wish changes while a block is beside an unblock: the last one goes out
/// after both, also if it is the block again.
#[rstest]
#[tokio::test]
async fn the_last_wish_follows_an_unblock_and_a_block(#[values(false, true)] wanted: bool) {
    let mut rig = Rig::new(ALICE);
    rig.blocked_before(ALICE);
    let unblock = rig.send("/unblock").await;
    let block = rig.send("/block").await;
    rig.send_later("/unblock").await;
    if wanted {
        rig.send_later("/block").await;
    }
    rig.answer(&unblock, None);
    rig.answer(&block, None);
    assert_eq!(rig.shown_and_stored(ALICE), (wanted, wanted));
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), [if wanted { "block" } else { "unblock" }]);
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(ALICE), (wanted, wanted));
    assert_eq!(rig.pass().await, []);
}

/// signal-cli exits with the unblock on its way, before or after the block is
/// sent. The block goes to the next one.
#[rstest]
#[tokio::test]
async fn a_block_beside_an_unblock_outlasts_an_exit(#[values(false, true)] sent_before: bool) {
    let mut rig = Rig::new(ALICE);
    rig.blocked_before(ALICE);
    rig.send("/unblock").await;
    if sent_before {
        rig.send("/block").await;
    } else {
        // It can't be written any more.
        rig.wire.close();
        rig.send_later("/block").await;
    }
    rig.exit();
    rig.app.handle_signal_event(SignalEvent::Disconnected);
    assert_eq!(rig.shown_and_stored(ALICE), (true, true), "down");
    assert!(!rig.app.status_message.starts_with("Not "));

    (rig.client, rig.wire) = SignalClient::for_test(ME);
    rig.app.set_connected();
    let sent = rig.pass().await;
    assert_eq!(methods(&sent), ["block"]);
    rig.answer(&sent[0].1, None);
    assert_eq!(rig.shown_and_stored(ALICE), (true, true));
    assert_eq!(rig.pass().await, []);
}

/// Deleting the chat doesn't unblock anybody, and doesn't forget it.
#[rstest]
#[tokio::test]
async fn a_deleted_chat_that_is_blocked_comes_back_blocked(
    #[values(ALICE, SAM, GROUP)] conv_id: &str,
    #[values(false, true)] answered_after: bool,
) {
    let mut rig = Rig::new(conv_id);
    let request = rig.send("/block").await;
    if !answered_after {
        rig.answer(&request, None);
    }
    rig.app.delete_active_conversation();
    if answered_after {
        rig.answer(&request, None);
    }
    let is_group = conv_id == GROUP;
    let store = &mut rig.app.store;
    store.get_or_create_conversation(conv_id, conv_id, is_group, &rig.app.db);
    assert_eq!(rig.shown_and_stored(conv_id), (true, false));

    // Both kinds of chats still follow their own list.
    let other = if is_group { ALICE } else { GROUP };
    rig.list(other, vec![]).await;
    assert!(rig.app.is_blocked(conv_id));
    rig.list(conv_id, vec![listed(conv_id, Some(false))]).await;
    assert!(!rig.app.is_blocked(conv_id));
}

/// A stranger's request that the same list accepts and blocks: siggy must
/// know of the block before it announces their message.
#[tokio::test]
async fn a_blocked_contact_is_not_announced_when_their_request_is_accepted() {
    for blocked in [true, false] {
        let mut rig = Rig::new(CAROL);
        rig.message_from(ALICE, ALICE);
        assert!(!rig.app.store.conversations[ALICE].accepted);
        rig.list(ALICE, vec![listed(ALICE, Some(blocked))]).await;
        assert!(rig.app.store.conversations[ALICE].accepted);
        assert_eq!(rig.app.notifications.pending_bell, !blocked);
    }
}

/// signal-cli stores the phone's block list, then announces it
/// (IncomingMessageHandler, JsonSyncMessage).
#[rstest]
#[case::blocked(json!({ "blockedNumbers": [ALICE], "blockedGroupIds": [] }))]
#[case::nobody(json!({ "blockedNumbers": [], "blockedGroupIds": [] }))]
#[tokio::test]
async fn a_block_list_from_the_phone_asks_for_both_lists(#[case] sync: Value) {
    let mut rig = Rig::new(ALICE);
    rig.read(json!({ "jsonrpc": "2.0", "method": "receive", "params": {
        "account": ME, "envelope": {
            "source": ME, "sourceNumber": ME, "sourceUuid": null, "sourceName": "Me",
            "sourceDevice": 1, "timestamp": 1, "syncMessage": sync,
        } } }));
    let mut backend = SignalCliBackend::new(&mut rig.client);
    backend.refresh_contacts_if_wanted(&mut rig.app).await;
    backend.refresh_groups_if_wanted(&mut rig.app).await;
    let mut methods = Vec::new();
    while let Ok(line) = rig.wire.try_recv() {
        let line: Value = serde_json::from_str(&line).unwrap();
        methods.push(line["method"].as_str().unwrap().to_string());
    }
    assert_eq!(methods, ["listContacts", "listGroups"]);
}

// --- Before signal-cli has said whom it blocks (#1020) ---

/// Read receipts are held until both lists are there, and then go to everyone
/// who isn't blocked. Our own devices hear of the read at once.
#[rstest]
#[tokio::test]
async fn receipts_and_typing_wait_for_the_lists(
    #[values(ALICE, CAROL, GROUP)] conv_id: &str,
    #[values(false, true)] blocked: bool,
    #[values(false, true)] people_first: bool,
) {
    let mut rig = Rig::new(conv_id);
    // In a group the receipt goes to the sender, who isn't blocked.
    let sender = if conv_id == GROUP { ALICE } else { conv_id };
    rig.message_from(sender, conv_id);
    let lists = if people_first {
        [sender, GROUP]
    } else {
        [GROUP, sender]
    };
    for list in lists {
        assert!(rig.receipts().is_empty(), "before {list}");
        assert_eq!(rig.app.pending.read_receipts.len(), 1, "held");
        assert_eq!(rig.app.pending.read_syncs.len(), 1);
        assert!(!rig.shows_typing(), "before {list}");
        let is_blocked = blocked && list == conv_id;
        rig.list(list, vec![listed(list, Some(is_blocked))]).await;
    }
    assert_eq!(rig.receipts(), if blocked { vec![] } else { vec![sender] });
    assert!(rig.app.pending.read_receipts.is_empty(), "nothing is left");
    assert_eq!(rig.shows_typing(), !blocked);
}

/// A blocked member of a group that isn't blocked.
#[tokio::test]
async fn a_blocked_member_gets_no_held_receipt() {
    let mut rig = Rig::new(GROUP);
    rig.message_from(SAM, GROUP);
    rig.message_from(ALICE, GROUP);
    rig.list(GROUP, vec![listed(GROUP, Some(false))]).await;
    assert!(rig.receipts().is_empty());
    let people = vec![listed(SAM, Some(true)), listed(ALICE, Some(false))];
    rig.list(ALICE, people).await;
    assert_eq!(rig.receipts(), [ALICE]);
}

/// The chat moves from its uuid to its number while its receipt is held.
#[rstest]
#[tokio::test]
async fn a_held_receipt_follows_its_chat_to_the_number(#[values(false, true)] blocked: bool) {
    let mut rig = Rig::new(ALICE_UUID);
    rig.message_from(ALICE_UUID, ALICE_UUID);
    rig.list(GROUP, vec![]).await;
    assert!(rig.receipts().is_empty());
    rig.list(ALICE, vec![listed(ALICE, Some(blocked))]).await;
    assert_eq!(rig.app.active_conversation.as_deref(), Some(ALICE));
    assert_eq!(rig.receipts().len(), usize::from(!blocked));
    assert_eq!(rig.shows_typing(), !blocked);
}

/// A list that fails or never comes doesn't hold them for ever. What the
/// other list said counts.
#[rstest]
#[tokio::test]
async fn a_missing_list_is_not_waited_for_for_ever(
    #[values(ALICE, GROUP)] missing: &str,
    #[values(false, true)] fails: bool,
) {
    let (there, sender) = if missing == GROUP {
        (ALICE, ALICE)
    } else {
        (GROUP, CAROL)
    };
    let mut rig = Rig::new(missing);
    rig.app.queue_single_read_receipt(missing, CAROL, 1);
    rig.app.queue_single_read_receipt(there, sender, 2);
    rig.list(there, vec![listed(there, Some(true))]).await;
    let request = rig.ask(missing).await;
    if fails {
        rig.answer(&request, Some(FAILED));
    }
    assert!(rig.receipts().is_empty());
    assert!(!rig.shows_typing());

    rig.waited_long_enough();
    assert_eq!(rig.receipts(), [CAROL], "not for the blocked chat");
    assert!(rig.shows_typing());
}

/// What is known stays known when signal-cli is started again. If nothing is
/// known yet, the new one is asked again and gets its time to answer.
#[rstest]
#[tokio::test]
async fn a_reconnect_keeps_what_is_known(#[values(false, true)] known: bool) {
    let mut rig = Rig::new(ALICE);
    if known {
        rig.list(GROUP, vec![]).await;
        rig.list(ALICE, vec![listed(ALICE, Some(false))]).await;
    }
    rig.app.connected = false;
    rig.message_from(ALICE, ALICE);
    rig.waited_long_enough();
    assert!(rig.receipts().is_empty(), "not connected");
    assert!(!rig.shows_typing(), "not connected");
    rig.app.set_connected();
    assert_eq!(rig.receipts().len(), usize::from(known));
    assert_eq!(rig.shows_typing(), known);
}

/// The debug log says how many, never who.
#[tokio::test]
async fn the_log_names_nobody() {
    let mut rig = Rig::new(ALICE);
    let id = rig.ask(ALICE).await;
    let entries = json!([listed(ALICE, Some(true)), listed(SAM, Some(false))]);
    let line = json!({ "jsonrpc": "2.0", "id": id, "result": entries }).to_string();
    let events = rig.client.read_all_for_test(&line);
    let texts: Vec<String> = events.iter().map(|e| e.redacted_summary()).collect();
    assert_eq!(texts, ["BlockList(count=1)", "ContactList(count=1)"]);
}

/// A repeated block reaches signal-cli even when siggy still shows the chat
/// as blocked, as after an unblock on the phone that siggy hasn't read yet.
#[rstest]
#[tokio::test]
async fn block_is_sent_again_for_a_chat_that_shows_as_blocked(
    #[values(ALICE, CAROL, GROUP)] conv_id: &str,
    #[values(false, true)] stored: bool,
) {
    let mut rig = Rig::new(conv_id);
    if stored {
        rig.blocked_before(conv_id);
    } else {
        rig.list(conv_id, vec![listed(conv_id, Some(true))]).await;
    }
    assert!(rig.app.is_blocked(conv_id));

    let id = rig.send("/block").await;
    rig.answer(&id, None);
    assert_eq!(rig.shown_and_stored(conv_id), (true, true));
}

/// If the repeated block fails, what siggy stored before stays as it was.
#[rstest]
#[tokio::test]
async fn a_failed_repeated_block_keeps_the_previous_block(#[values(false, true)] stored: bool) {
    let mut rig = Rig::new(ALICE);
    if stored {
        rig.blocked_before(ALICE);
    } else {
        rig.list(ALICE, vec![listed(ALICE, Some(true))]).await;
    }

    let id = rig.send("/block").await;
    rig.answer(&id, Some(FAILED));
    assert_eq!(rig.shown_and_stored(ALICE), (true, stored));
}

#[tokio::test]
async fn repeated_blocks_in_flight_revert_when_every_request_fails() {
    let mut rig = Rig::new(ALICE);
    let first = rig.send("/block").await;
    rig.send_later("/block").await;
    rig.answer(&first, Some(FAILED));
    let next = rig.pass().await;
    assert_eq!(methods(&next), ["block"]);
    rig.answer(&next[0].1, Some(FAILED));
    assert_eq!(rig.shown_and_stored(ALICE), (false, false));
}
