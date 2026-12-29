//! Which messages and reactions are ours, where a chat's disappearing timer
//! comes from, and what a forward or a reply sends.
//!
//! Everything received goes in as the frame signal-cli writes.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyModifiers};
use rstest::rstest;
use serde_json::{Value, json};

use crate::app::{ActionMenuHint, App, InputMode, OverlayKind, SendRequest};
use crate::conversation_store::DisplayMessage;
use crate::db::{Database, RowAuthor};
use crate::signal::parse::{parse_rpc_result, parse_signal_event};
use crate::signal::types::MessageStatus;

const ME: &str = "+15550000000";
const ALICE: (&str, &str) = ("+15551234567", "abcdef12-3456-7890-abcd-ef1234567890");
const BOB: (&str, &str) = ("+15559876543", "0f0f0f0f-1111-2222-3333-444444444444");
const GROUP: &str = "dGVzdGdyb3VwaWQ=";
const T: i64 = 1_700_000_000_000;

struct Rig {
    app: App,
    dir: PathBuf,
}

fn app_at(dir: &Path) -> App {
    let db = Database::open(&dir.join("siggy-test.db")).unwrap();
    let mut app = App::new(ME.to_string(), db, &dir.join("config.toml"));
    app.media.download_dir = dir.join("downloads");
    app.load_from_db().unwrap();
    app.set_connected();
    app.sync.active = false;
    app
}

/// A `receive` notification from `source`, called `name`.
fn frame(source: (&str, &str), name: &str, ts: i64, content: Value) -> String {
    let mut envelope = json!({
        "source": source.0, "sourceNumber": source.0, "sourceUuid": source.1,
        "sourceName": name, "sourceDevice": 1, "timestamp": ts,
    });
    let content = content.as_object().unwrap().clone();
    envelope.as_object_mut().unwrap().extend(content);
    json!({
        "jsonrpc": "2.0", "method": "receive",
        "params": { "envelope": envelope, "account": ME },
    })
    .to_string()
}

/// A JsonDataMessage, in the group or 1:1, with `extra` keys.
fn data(ts: i64, text: Option<&str>, in_group: bool, extra: Value) -> Value {
    let mut data = json!({
        "timestamp": ts, "message": text, "expiresInSeconds": 0,
        "isExpirationUpdate": false, "viewOnce": false,
    });
    if in_group {
        data["groupInfo"] = json!({
            "groupId": GROUP, "groupName": "Climbing Club", "revision": 7, "type": "DELIVER",
        });
    }
    let extra = extra.as_object().unwrap().clone();
    data.as_object_mut().unwrap().extend(extra);
    json!({ "dataMessage": data })
}

impl Rig {
    fn new() -> Self {
        let dir = crate::test_support::test_tempdir();
        std::fs::create_dir(dir.join("downloads")).unwrap();
        Self {
            app: app_at(&dir),
            dir: dir.to_path_buf(),
        }
    }

    fn receive(&mut self, line: &str) {
        let response = serde_json::from_str(line).unwrap();
        let event = parse_signal_event(&response, &self.dir.join("downloads"));
        // None for a message without content.
        if let Some(event) = event {
            self.app.handle_signal_event(event);
        }
    }

    fn says(&mut self, who: (&str, &str), name: &str, ts: i64, text: &str) {
        self.receive(&frame(who, name, ts, data(ts, Some(text), true, json!({}))));
    }

    fn list(&mut self, method: &str, result: Value) {
        let event = parse_rpc_result(method, &result, None).expect("an event");
        self.app.handle_signal_event(event);
    }

    fn list_group(&mut self, timer: Option<i64>) {
        let mut group = json!({
            "id": GROUP, "name": "Climbing Club",
            "members": [
                { "number": ME, "uuid": "99999999-8888-7777-6666-555555555555" },
                { "number": ALICE.0, "uuid": ALICE.1 },
                { "number": BOB.0, "uuid": BOB.1 },
            ],
        });
        if let Some(seconds) = timer {
            group["messageExpirationTime"] = json!(seconds);
        }
        self.list("listGroups", json!([group]));
    }

    /// Check live and after a restart.
    fn both(&self, check: impl Fn(&App, &str)) {
        check(&self.app, "live");
        check(&app_at(&self.dir), "after a restart");
    }

    /// Open `conv_id` with the message sent at `ts` focused.
    fn focus(&mut self, conv_id: &str, ts: i64) {
        self.app.active_conversation = Some(conv_id.to_string());
        self.app.scroll.focused_index = self.app.store.conversations[conv_id].find_msg_idx(ts);
        assert!(self.app.scroll.focused_index.is_some());
    }

    fn submit(&mut self, text: &str) -> Option<SendRequest> {
        self.app.input.buffer = text.to_string();
        self.app.input.cursor = text.len();
        self.app.handle_input()
    }
}

fn row(app: &App, conv_id: &str, ts: i64) -> DisplayMessage {
    let conv = &app.store.conversations[conv_id];
    conv.messages[conv.find_msg_idx(ts).expect("the message")].clone()
}

fn timer(app: &App, conv_id: &str) -> i64 {
    app.store.conversations[conv_id].expiration_timer
}

// --- Whose message it is ----------------------------------------------------

/// A name that reads like siggy's own word for us gets the number behind it.
/// The message counts as received in every way.
#[rstest]
#[case::plain("you", "you (+1***4567)")]
#[case::case("You", "You (+1***4567)")]
#[case::spaces("  YOU\u{a0}", "YOU (+1***4567)")]
#[case::invisible("\u{200b}y\u{ad}ou\u{2060}", "you (+1***4567)")]
#[case::filler("\u{3164}you", "you (+1***4567)")]
#[case::punctuation("you.", "you. (+1***4567)")]
#[case::unknown("Unknown  sender", "Unknown  sender (+1***4567)")]
#[case::invisible_only("\u{200b}\u{3164} ", "+1***4567")]
#[case::other("Youssef", "Youssef")]
#[case::other_words("you and me", "you and me")]
#[case::emoji("Ana \u{1f469}\u{200d}\u{1f680}", "Ana \u{1f469}\u{200d}\u{1f680}")]
fn a_received_message_is_never_ours(#[case] name: &str, #[case] shown: &str) {
    let mut rig = Rig::new();
    rig.app.notifications.desktop_notifications = true;
    crate::app::DESKTOP_NOTIFICATIONS_SHOWN.with(|n| n.borrow_mut().clear());
    rig.says(ALICE, name, T, "the first");
    rig.says(ALICE, name, T + 1, "the second");
    // signal-cli delivers it again.
    rig.says(ALICE, name, T + 1, "the second");

    rig.both(|app, when| {
        let conv = &app.store.conversations[GROUP];
        let names: Vec<_> = conv.messages.iter().map(|m| m.sender.as_str()).collect();
        assert_eq!(names, [shown, shown], "{when}");
        assert!(!conv.messages[0].is_outgoing(), "{when}");
        assert_eq!(conv.unread, 2, "{when}");
        assert_eq!(app.db.unread_count(GROUP).unwrap(), 2, "{when}");
        let found = app.db.search_all_messages("the first", 10).unwrap();
        assert_eq!(found[0].0, shown, "{when}");
    });
    let shown_notifications =
        crate::app::DESKTOP_NOTIFICATIONS_SHOWN.with(|n| std::mem::take(&mut *n.borrow_mut()));
    let title = format!("Climbing Club - {shown}");
    assert_eq!(shown_notifications[0].0, title);
}

/// Nobody but its author can edit or delete it, and no action offers it.
#[test]
fn a_received_message_belongs_to_its_sender() {
    let mut rig = Rig::new();
    rig.says(ALICE, "you", T, "from Alice");
    rig.focus(GROUP, T);
    let labels: Vec<_> = rig
        .app
        .action_menu_items()
        .iter()
        .map(|i| i.label)
        .collect();
    assert!(!labels.contains(&"Edit"), "{labels:?}");
    let author = RowAuthor::of_row(&row(&rig.app, GROUP, T));
    assert_eq!(author, RowAuthor::Ids(vec![ALICE.0.to_string()]));
    assert_eq!(
        rig.app.db.message_authors(GROUP, T).unwrap(),
        [("you (+1***4567)".to_string(), ALICE.0.to_string(), false)]
    );
    assert_eq!(
        rig.app.db.incoming_messages_at(T).unwrap(),
        [(GROUP.to_string(), true, ALICE.0.to_string())]
    );
}

/// The person is called the same everywhere siggy names them.
#[test]
fn a_name_is_shown_alike_everywhere() {
    const SHOWN: &str = "You (+1***4567)";
    let mut rig = Rig::new();
    let contact = json!([{ "number": ALICE.0, "uuid": ALICE.1, "name": "You" }]);
    rig.list("listContacts", contact);
    rig.list_group(None);
    rig.says(BOB, "Bob", T, "hello");
    let quote = json!({ "quote": { "id": T - 5, "authorNumber": ALICE.0, "text": "hi" } });
    rig.receive(&frame(
        BOB,
        "Bob",
        T + 1,
        data(T + 1, Some("re"), true, quote),
    ));
    let mention = json!({ "mentions": [{ "uuid": ALICE.1, "start": 0, "length": 1 }] });
    let text = data(T + 2, Some("\u{fffc} look"), true, mention);
    rig.receive(&frame(BOB, "Bob", T + 2, text));
    let reaction = json!({ "reaction": {
        "emoji": "🎉", "targetAuthor": BOB.0, "targetSentTimestamp": T, "isRemove": false,
    }});
    rig.receive(&frame(
        ALICE,
        "You",
        T + 3,
        data(T + 3, None, true, reaction),
    ));
    let pin = json!({ "pinMessage": { "targetAuthor": BOB.0, "targetSentTimestamp": T } });
    rig.receive(&frame(ALICE, "You", T + 4, data(T + 4, None, true, pin)));
    let direct = data(T + 5, Some("psst"), false, json!({}));
    rig.receive(&frame(ALICE, "You", T + 5, direct));

    let app = &rig.app;
    assert_eq!(app.store.person_name(ALICE.0), Some(SHOWN));
    assert_eq!(row(app, GROUP, T).reactions[0].sender, SHOWN);
    assert_eq!(row(app, GROUP, T + 1).quote.unwrap().author, SHOWN);
    assert_eq!(row(app, GROUP, T + 2).body, format!("@{SHOWN} look"));
    let pinned = app.store.conversations[GROUP].messages.last().unwrap();
    assert_eq!(pinned.body, format!("{SHOWN} pinned a message"));
    assert_eq!(app.store.conversations[ALICE.0].name, SHOWN);
    assert_eq!(row(app, ALICE.0, T + 5).sender, SHOWN);
}

/// Everybody has their own reaction, whatever they are called.
#[test]
fn reactions_belong_to_the_person_who_reacted() {
    let mut rig = Rig::new();
    rig.says(BOB, "Bob", T, "who's in?");
    let react = |rig: &mut Rig, who, name: &str, emoji: &str, is_remove: bool, ts: i64| {
        let reaction = json!({ "reaction": {
            "emoji": emoji, "targetAuthor": BOB.0, "targetSentTimestamp": T, "isRemove": is_remove,
        }});
        rig.receive(&frame(who, name, ts, data(ts, None, true, reaction)));
    };
    let emojis = |app: &App| {
        let mut all: Vec<_> = row(app, GROUP, T)
            .reactions
            .iter()
            .map(|r| (r.emoji.clone(), r.is_from_me()))
            .collect();
        all.sort();
        all
    };
    // Alice is called like our number, then both are called alike.
    react(&mut rig, ALICE, ME, "🎉", false, T + 1);
    react(&mut rig, BOB, ME, "🔥", false, T + 2);
    rig.list_group(None);
    rig.focus(GROUP, T);
    rig.app
        .prepare_reaction_send_emoji("👍")
        .expect("a request");
    let expected = [("🎉", false), ("👍", true), ("🔥", false)].map(|(e, o)| (e.to_string(), o));
    rig.both(|app, when| assert_eq!(emojis(app), expected, "{when}"));

    // Taking one back leaves the others.
    rig.app
        .prepare_reaction_send_emoji("👍")
        .expect("a request");
    react(&mut rig, BOB, ME, "🔥", true, T + 3);
    let expected = [("🎉".to_string(), false)];
    rig.both(|app, when| assert_eq!(emojis(app), expected, "{when}"));
}

fn store_row(app: &App, sender: &str, sender_id: &str, status: Option<MessageStatus>, ts: i64) {
    let at = chrono::DateTime::from_timestamp_millis(ts).unwrap();
    let stored = app.db.insert_message_full(
        GROUP,
        sender,
        &at.to_rfc3339(),
        "stored text",
        false,
        status,
        ts,
        sender_id,
        None,
        None,
        None,
        0,
        0,
        0,
        &[],
        false,
    );
    assert!(stored.unwrap().is_some());
}

/// The rule holds on its own, also for a row whose name was never treated
/// by `person_name::shown_name`.
#[test]
fn a_row_with_a_sender_id_is_not_ours_by_its_name() {
    let mut rig = Rig::new();
    rig.list_group(None);
    store_row(&rig.app, "Alice", ALICE.0, None, T);
    rig.app = app_at(&rig.dir);
    let mut m = row(&rig.app, GROUP, T).clone();
    m.sender = "you".to_string();
    assert!(!m.is_outgoing());
    m.sender_id = String::new();
    assert!(m.is_outgoing(), "an old row has only the name");
}

/// Rows an earlier version stored are read by their sender id and status. A
/// row from before there were sender ids has nothing but the name.
#[rstest]
#[case::received("you", ALICE.0, None, false, "you (+1***4567)")]
#[case::received_in_capitals("YOU", ALICE.0, None, false, "YOU (+1***4567)")]
#[case::ours("you", ME, Some(MessageStatus::Delivered), true, "you")]
#[case::ours_from_another_number("you", "+15557770000", Some(MessageStatus::Read), true, "you")]
#[case::ours_by_the_id("you", "you", None, true, "you")]
#[case::old_and_ours("you", "", None, true, "you")]
#[case::old_and_received("Alice", "", None, false, "Alice")]
fn stored_rows(
    #[case] sender: &str,
    #[case] sender_id: &str,
    #[case] status: Option<MessageStatus>,
    #[case] ours: bool,
    #[case] shown: &str,
) {
    let mut rig = Rig::new();
    rig.list_group(None);
    store_row(&rig.app, sender, sender_id, status, T);
    rig.app = app_at(&rig.dir);
    let app = &rig.app;
    let m = row(app, GROUP, T);
    assert_eq!(m.is_outgoing(), ours);
    assert_eq!(m.sender, shown);
    assert_eq!(app.store.conversations[GROUP].unread, usize::from(!ours));
    assert_eq!(app.db.unread_count(GROUP).unwrap(), usize::from(!ours));
    assert_eq!(app.db.mark_unread(GROUP).unwrap(), !ours);
    assert_eq!(app.db.message_authors(GROUP, T).unwrap()[0].2, ours);
    assert_eq!(
        app.db.search_messages(GROUP, "stored", 9).unwrap()[0].0,
        shown
    );
    // The same message, by its place in the transcript or by its text.
    for (entry, text) in [(0, "edited since"), (1, "stored text")] {
        let echoed = app.db.outgoing_message_exists(GROUP, T, entry, text);
        assert_eq!(echoed, ours, "{text}");
    }
}

/// What we send from our phone, in the group.
fn phone_frame(ts: i64, text: &str) -> String {
    let sent = data(ts, Some(text), true, json!({}))["dataMessage"].clone();
    let sync = json!({ "syncMessage": { "sentMessage": sent } });
    frame((ME, "99999999-8888-7777-6666-555555555555"), "Me", ts, sync)
}

/// Our message and one of someone called "you" can have the same timestamp
/// and text. Each is stored once, however often it is delivered.
#[rstest]
fn messages_of_the_same_millisecond_stay_apart(#[values(false, true)] ours_first: bool) {
    let mut rig = Rig::new();
    let theirs = frame(ALICE, "you", T, data(T, Some("hi"), true, json!({})));
    let ours = phone_frame(T, "hi");
    let order = if ours_first {
        [&ours, &theirs]
    } else {
        [&theirs, &ours]
    };
    for line in order.into_iter().chain(order) {
        rig.receive(line);
    }
    rig.both(|app, when| {
        let conv = &app.store.conversations[GROUP];
        let mut rows: Vec<_> = conv
            .messages
            .iter()
            .map(|m| (m.sender.as_str(), m.is_outgoing()))
            .collect();
        rows.sort();
        assert_eq!(rows, [("you", true), ("you (+1***4567)", false)], "{when}");
    });
}

/// A receipt or a send's answer changes our message only.
#[test]
fn a_status_belongs_to_our_message() {
    let mut rig = Rig::new();
    rig.list_group(None);
    store_row(&rig.app, "you", ALICE.0, None, T);
    store_row(&rig.app, "you", ME, Some(MessageStatus::Sending), T);
    let db = &rig.app.db;
    let read = MessageStatus::Read.to_i32();
    db.update_message_timestamp_ms(GROUP, T, T, MessageStatus::Sent.to_i32())
        .unwrap();
    db.update_message_status(GROUP, T, read).unwrap();
    rig.app = app_at(&rig.dir);
    let mut stored: Vec<_> = rig.app.store.conversations[GROUP]
        .messages
        .iter()
        .map(|m| (m.sender_id.clone(), m.status))
        .collect();
    stored.sort_by(|a, b| a.0.cmp(&b.0));
    let expected = [
        (ME.to_string(), Some(MessageStatus::Read)),
        (ALICE.0.to_string(), None),
    ];
    assert_eq!(stored, expected);
}

// --- Disappearing timers ----------------------------------------------------

/// Our poll disappears like every other message of ours in the chat.
#[rstest]
#[case(3600)]
#[case(0)]
fn our_poll_has_the_chats_timer(#[case] seconds: i64) {
    let mut rig = Rig::new();
    rig.list_group(Some(seconds));
    rig.app.active_conversation = Some(GROUP.to_string());
    let request = rig.submit(r#"/poll "Lunch?" "Pizza" "Soup""#);
    assert!(matches!(request, Some(SendRequest::PollCreate { .. })));
    rig.both(|app, when| {
        let poll = app.store.conversations[GROUP].messages.last().unwrap();
        assert!(poll.poll_data.is_some(), "{when}");
        assert_eq!(poll.expires_in_seconds, seconds, "{when}");
        let start = if seconds > 0 { poll.timestamp_ms } else { 0 };
        assert_eq!(poll.expiration_start_ms, start, "{when}");
    });
}

/// A group's timer is the one signal-cli lists for it.
#[test]
fn a_groups_timer_comes_from_the_group_list() {
    let mut rig = Rig::new();
    rig.list_group(Some(3600));
    rig.both(|app, when| assert_eq!(timer(app, GROUP), 3600, "{when}"));
    // A message keeps its own time to live, and says nothing about the group.
    for (ts, seconds) in [(T, 0), (T + 1, 5)] {
        let expires = json!({ "expiresInSeconds": seconds });
        rig.receive(&frame(
            ALICE,
            "Alice",
            ts,
            data(ts, Some("hi"), true, expires),
        ));
        assert_eq!(row(&rig.app, GROUP, ts).expires_in_seconds, seconds);
        rig.both(|app, when| assert_eq!(timer(app, GROUP), 3600, "{when}"));
    }
    let expires = json!({ "expiresInSeconds": 5, "isExpirationUpdate": true });
    rig.receive(&frame(
        ALICE,
        "Alice",
        T + 2,
        data(T + 2, None, true, expires),
    ));
    rig.both(|app, when| assert_eq!(timer(app, GROUP), 3600, "{when}"));

    // What we send there has the group's timer.
    rig.app.active_conversation = Some(GROUP.to_string());
    rig.submit("hello").expect("a request");
    let sent = rig.app.store.conversations[GROUP].messages.last().unwrap();
    assert_eq!(sent.expires_in_seconds, 3600);

    // A list without the field, from an older signal-cli, changes nothing.
    rig.list_group(None);
    rig.both(|app, when| assert_eq!(timer(app, GROUP), 3600, "{when}"));
    rig.list_group(Some(0));
    rig.both(|app, when| assert_eq!(timer(app, GROUP), 0, "{when}"));
}

/// A 1:1 chat's timer comes from its messages, but only from ones that have
/// something to show.
#[rstest]
#[case::text(Some("hi"), json!({}), 0)]
#[case::attachment(None, json!({ "attachments": [
    { "contentType": "text/plain", "filename": "a.txt", "id": "no-such-file", "size": 1 },
]}), 0)]
#[case::group_call(None, json!({ "groupCallUpdate": { "eraId": "1" } }), 3600)]
#[case::profile_key(None, json!({ "isProfileKeyUpdate": true }), 3600)]
fn a_direct_chats_timer(#[case] text: Option<&str>, #[case] extra: Value, #[case] expected: i64) {
    let mut rig = Rig::new();
    let expires = json!({ "expiresInSeconds": 3600 });
    rig.receive(&frame(
        ALICE,
        "Alice",
        T,
        data(T, Some("one"), false, expires),
    ));
    rig.both(|app, when| assert_eq!(timer(app, ALICE.0), 3600, "{when}"));
    rig.receive(&frame(
        ALICE,
        "Alice",
        T + 1,
        data(T + 1, text, false, extra),
    ));
    rig.both(|app, when| assert_eq!(timer(app, ALICE.0), expected, "{when}"));
}

// --- What a forward and a reply send ----------------------------------------

/// A row of `conv_id` for the received or synced file `name`.
fn attachment_row(rig: &mut Rig, name: &str, ours: bool, ts: i64) -> PathBuf {
    let path = rig.dir.join("downloads").join(name);
    std::fs::write(&path, "contents").unwrap();
    let kind = if name.ends_with(".png") {
        "image"
    } else {
        "attachment"
    };
    let body = format!("[{kind}: {name}](file://{})", path.display());
    let at = chrono::DateTime::from_timestamp_millis(ts).unwrap();
    let (sender, sender_id) = if ours {
        ("you", ME)
    } else {
        ("Alice", ALICE.0)
    };
    let status = ours.then_some(MessageStatus::Sent);
    let stored = rig.app.db.insert_message_full(
        GROUP,
        sender,
        &at.to_rfc3339(),
        &body,
        false,
        status,
        ts,
        sender_id,
        None,
        None,
        None,
        0,
        0,
        0,
        &[],
        true,
    );
    assert!(stored.unwrap().is_some());
    path
}

/// A group with two files in it, and Bob's chat to forward them to.
fn files() -> (Rig, PathBuf, PathBuf) {
    let mut rig = Rig::new();
    rig.list_group(None);
    let direct = data(T - 1, Some("hi"), false, json!({}));
    rig.receive(&frame(BOB, "Bob", T - 1, direct));
    let photo = attachment_row(&mut rig, "photo.png", false, T);
    let list = attachment_row(&mut rig, "my list.txt", true, T + 1);
    rig.app = app_at(&rig.dir);
    let bob = rig.app.store.conversations.get_mut(BOB.0).unwrap();
    bob.accepted = true;
    (rig, photo, list)
}

fn forward(rig: &mut Rig, ts: i64) -> Option<(String, Option<PathBuf>)> {
    rig.focus(GROUP, ts);
    rig.app.execute_action_by_hint(ActionMenuHint::Forward);
    let request = rig.app.handle_forward_key(KeyCode::Enter)?;
    let SendRequest::Message {
        recipient,
        body,
        attachment,
        ..
    } = request
    else {
        panic!("not a message");
    };
    assert_eq!(recipient, BOB.0);
    Some((body, attachment))
}

/// Forwarding a file sends the file. No text says where it is here.
#[test]
fn forwarding_a_file_sends_the_file() {
    let (mut rig, photo, list) = files();
    let sent = forward(&mut rig, T);
    assert_eq!(sent, Some(("[Forwarded]".to_string(), Some(photo))));
    assert_eq!(rig.app.status_message, "Forwarded to Bob");
    let sent = forward(&mut rig, T + 1);
    assert_eq!(sent, Some(("[Forwarded]".to_string(), Some(list))));
}

/// A file that is gone, or not one siggy uses, isn't forwarded.
#[test]
fn a_file_that_is_not_there_is_not_forwarded() {
    let (mut rig, photo, _) = files();
    std::fs::remove_file(&photo).unwrap();
    assert_eq!(forward(&mut rig, T), None);
    let expected = "Can't forward photo.png: the file isn't available here";
    assert_eq!(rig.app.status_message, expected);
    assert_eq!(rig.app.current_overlay, None);

    let elsewhere = rig.dir.join("elsewhere.png");
    std::fs::write(&elsewhere, "contents").unwrap();
    let conv = rig.app.store.conversations.get_mut(GROUP).unwrap();
    let at = conv.find_msg_idx(T).unwrap();
    conv.messages[at].body = format!("[image: photo.png](file://{})", elsewhere.display());
    assert_eq!(forward(&mut rig, T), None);
    assert_eq!(rig.app.status_message, expected);
}

/// The group with one row in it as v0.1.0 to v0.3.0 stored them: a name for
/// a sender, and nothing that marks it as a file. `{}` in `body` is the path
/// of a file that is there.
fn row_before_v0_3_1(body: &str, ours: bool) -> Rig {
    let (mut rig, photo, _) = files();
    let body = body.replace("{}", photo.to_str().unwrap());
    let at = chrono::DateTime::from_timestamp_millis(T + 5).unwrap();
    let sender = if ours { "you" } else { "Alice" };
    let at = at.to_rfc3339();
    rig.app
        .db
        .insert_message(GROUP, sender, &at, &body, false, None, T + 5)
        .unwrap();
    rig.app = app_at(&rig.dir);
    let bob = rig.app.store.conversations.get_mut(BOB.0).unwrap();
    bob.accepted = true;
    // A reply finds the sender by the name.
    let contact = json!([{ "number": ALICE.0, "uuid": ALICE.1, "name": "Alice" }]);
    rig.list("listContacts", contact);
    let old = row(&rig.app, GROUP, T + 5);
    assert_eq!((old.is_attachment, old.is_outgoing()), (false, ours));
    rig
}

/// A file row from before v0.3.1 goes by its name, and its file isn't used.
#[rstest]
#[case::arrow("[image: old.png] -> {}")]
#[case::arrow_file("[attachment: old.png] -> {}")]
#[case::arrow_windows(r"[attachment: old.png] -> C:\Users\me\old.png")]
#[case::uri("[image: old.png] file://{}")]
#[case::uri_file("[attachment: old.png] file://{}")]
#[case::uri_windows("[image: old.png] file:///C:/Users/me/old.png")]
fn a_file_row_from_before_v0_3_1_goes_by_its_name(
    #[case] body: &str,
    #[values(false, true)] ours: bool,
) {
    let mut rig = row_before_v0_3_1(body, ours);
    assert_eq!(forward(&mut rig, T + 5), None);
    let expected = "Can't forward old.png: the file isn't available here";
    assert_eq!(rig.app.status_message, expected);
    assert_eq!(rig.app.current_overlay, None);
    assert_eq!(row(&rig.app, GROUP, T + 5).image_path, None);

    rig.focus(GROUP, T + 5);
    let menu = rig.app.action_menu_items();
    assert!(!menu.iter().any(|i| i.label == "Edit"));
    assert!(press(&mut rig, "e").is_none());
    assert!(rig.app.editing_message.is_none());
    assert_eq!(rig.app.input.buffer, "");

    assert!(press(&mut rig, "dd").is_none());
    let box_text = screen(&mut rig.app);
    assert!(box_text.contains("\u{201c}old.png\u{201d}"), "{box_text}");
    press(&mut rig, "n");

    assert_eq!(reply(&mut rig, T + 5).1, "old.png");
}

/// Text in brackets with an arrow behind it is still text.
#[test]
fn text_with_an_arrow_is_forwarded_and_edited() {
    let text = "[image: x] -> see below";
    let mut rig = row_before_v0_3_1(text, false);
    let sent = forward(&mut rig, T + 5);
    assert_eq!(sent, Some((format!("[Forwarded]\n{text}"), None)));
    assert_eq!(reply(&mut rig, T + 5).1, text);

    let mut rig = row_before_v0_3_1(text, true);
    rig.focus(GROUP, T + 5);
    press(&mut rig, "e");
    assert!(rig.app.editing_message.is_some());
}

/// The caption of a picture sent from here is text, whatever it says.
#[test]
fn a_caption_may_be_a_path() {
    let (mut rig, photo, _) = files();
    rig.app.active_conversation = Some(GROUP.to_string());
    rig.app.pending_attachment = Some(photo.clone());
    rig.submit("-> /srv/photos").expect("a request");
    let sent = rig.app.store.conversations[GROUP].messages.last().unwrap();
    let ts = sent.timestamp_ms;
    let expected = ("[Forwarded]\n-> /srv/photos".to_string(), Some(photo));
    assert_eq!(forward(&mut rig, ts), Some(expected));
    rig.focus(GROUP, ts);
    press(&mut rig, "e");
    assert_eq!(rig.app.input.buffer, "-> /srv/photos");
}

/// The line above the chat calls a pinned file by its name.
#[rstest]
#[case::photo(T, "photo.png")]
#[case::file(T + 1, "my list.txt")]
#[case::old(T + 5, "old.png")]
#[case::text(T + 6, "see you at 7")]
fn the_pin_line_names_a_file(#[case] ts: i64, #[case] name: &str) {
    let mut rig = row_before_v0_3_1("[image: old.png] file://{}", false);
    rig.says(ALICE, "Alice", T + 6, "see you\nat 7");
    rig.focus(GROUP, ts);
    let conv = rig.app.store.conversations.get_mut(GROUP).unwrap();
    let at = conv.find_msg_idx(ts).unwrap();
    conv.messages[at].is_pinned = true;
    let screen = screen(&mut rig.app);
    let line = screen.lines().find(|l| l.contains('\u{1f4cc}')).unwrap();
    let (_, shown) = line.split_once(": ").unwrap();
    let (shown, _) = shown.split_once("  ").unwrap();
    assert_eq!(shown, name, "{screen}");
}

/// A picture sent from here is forwarded with its caption, as long as siggy
/// knows where it is.
#[test]
fn forwarding_a_picture_sent_from_here() {
    let (mut rig, photo, _) = files();
    rig.app.active_conversation = Some(GROUP.to_string());
    rig.app.pending_attachment = Some(photo.clone());
    rig.submit("at the sea").expect("a request");
    let sent = rig.app.store.conversations[GROUP].messages.last().unwrap();
    let ts = sent.timestamp_ms;
    assert_eq!(sent.body, "[image: photo.png] at the sea");
    let expected = ("[Forwarded]\nat the sea".to_string(), Some(photo));
    assert_eq!(forward(&mut rig, ts), Some(expected));

    // Where it was is not stored.
    rig.app = app_at(&rig.dir);
    assert_eq!(forward(&mut rig, ts), None);
    let expected = "Can't forward [image: photo.png]: the file isn't available here";
    assert_eq!(rig.app.status_message, expected);
}

/// Text is forwarded as text, whatever it looks like.
#[test]
fn forwarding_text_sends_the_text() {
    let (mut rig, _, _) = files();
    rig.says(ALICE, "Alice", T + 5, "see you at 7");
    let sent = forward(&mut rig, T + 5);
    assert_eq!(sent, Some(("[Forwarded]\nsee you at 7".to_string(), None)));
}

/// A reply quotes a file by its name.
#[rstest]
#[case(T, "photo.png")]
#[case(T + 1, "my list.txt")]
fn a_reply_quotes_a_file_by_its_name(#[case] ts: i64, #[case] name: &str) {
    let (mut rig, _, _) = files();
    rig.focus(GROUP, ts);
    rig.app.execute_action_by_hint(ActionMenuHint::Reply);
    let request = rig.submit("nice").expect("a request");
    let SendRequest::Message { quote_body, .. } = request else {
        panic!("not a message");
    };
    assert_eq!(quote_body.as_deref(), Some(name));
    rig.both(|app, when| {
        let conv = &app.store.conversations[GROUP];
        let quote = conv.messages.last().unwrap().quote.clone();
        assert_eq!(quote.unwrap().body, name, "{when}");
    });
}

/// A forward and a reply go by what an edited message says now. The reply
/// names the last edit, as Signal does.
#[test]
fn an_edited_message_is_sent_as_it_is_now() {
    let (mut rig, _, _) = files();
    rig.says(ALICE, "Alice", T + 5, "see you at 7");
    let edited = data(T + 6, Some("see you at 8"), true, json!({}))["dataMessage"].clone();
    let edit = json!({ "editMessage": { "targetSentTimestamp": T + 5, "dataMessage": edited } });
    rig.receive(&frame(ALICE, "Alice", T + 6, edit));
    let text = "see you at 8";
    let sent = forward(&mut rig, T + 5);
    assert_eq!(sent, Some((format!("[Forwarded]\n{text}"), None)));
    assert_eq!(reply(&mut rig, T + 5), (T + 6, text.to_string()));
}

/// The caption of a picture sent from here can be edited. The picture stays,
/// and where it is isn't told.
#[test]
fn an_edited_caption_is_sent_with_its_picture() {
    let (mut rig, photo, _) = files();
    rig.app.active_conversation = Some(GROUP.to_string());
    rig.app.pending_attachment = Some(photo.clone());
    rig.submit("at the sea").expect("a request");
    let conv = rig.app.store.conversations.get_mut(GROUP).unwrap();
    let message = conv.messages.last_mut().unwrap();
    message.status = Some(MessageStatus::Sent);
    let ts = message.timestamp_ms;
    rig.focus(GROUP, ts);
    rig.app.execute_action_by_hint(ActionMenuHint::Edit);
    let text = rig.app.input.buffer.replace("sea", "lake");
    let request = rig.submit(&text).expect("a request");
    assert!(matches!(request, SendRequest::Edit { .. }));
    let (forwarded, file) = forward(&mut rig, ts).expect("a request");
    assert!(forwarded.ends_with("at the lake"), "{forwarded}");
    assert_eq!(file, Some(photo));
    let (_, quoted) = reply(&mut rig, ts);
    assert!(quoted.ends_with("at the lake"), "{quoted}");
    for sent in [forwarded, quoted] {
        assert!(!sent.contains(rig.dir.to_str().unwrap()), "{sent}");
    }
}

/// The timestamp and the text that a reply to the message at `ts` quotes.
fn reply(rig: &mut Rig, ts: i64) -> (i64, String) {
    rig.focus(GROUP, ts);
    rig.app.execute_action_by_hint(ActionMenuHint::Reply);
    let Some(SendRequest::Message {
        quote_timestamp,
        quote_body,
        ..
    }) = rig.submit("nice")
    else {
        panic!("not a message");
    };
    (quote_timestamp.unwrap(), quote_body.unwrap())
}

/// Quotes stored by an earlier version, some cut off after 50 characters.
#[rstest]
#[case("[image: a.png](file:///home/me/dl/a.png)", "a.png")]
#[case("[image: a.png](file:///home/me/Downloads/Signal/si…", "a.png")]
#[case(
    "[attachment: a rather long file name, 2024.pdf](fi…",
    "a rather long file name, 2024.pdf"
)]
#[case(
    "[attachment: a rather long file name, 202401.pdf](…",
    "a rather long file name, 202401.pdf"
)]
#[case(
    "[voice \u{25b6} note.ogg 0:03](file:///home/me/dl/note.ogg)",
    "note.ogg 0:03"
)]
#[case("[image: a.png -> /home/me/dl/a.png]", "a.png")]
#[case("[image: a.png] -> /home/me/Downloads/Signal/siggy/…", "a.png")]
#[case("[attachment: a.pdf] file:///home/me/Downloads/Sign…", "a.pdf")]
#[case("[image: a.png] at the sea", "[image: a.png] at the sea")]
#[case("see [this](file:///srv/doc)", "see [this](file:///srv/doc)")]
fn a_stored_quote_is_shown_without_the_path(#[case] stored: &str, #[case] shown: &str) {
    let mut rig = Rig::new();
    rig.list_group(None);
    let at = chrono::DateTime::from_timestamp_millis(T).unwrap();
    let ours = Some(MessageStatus::Sent);
    let (quote_author, quote_ts) = (Some(ALICE.0), Some(T - 9));
    let inserted = rig.app.db.insert_message_full(
        GROUP,
        "you",
        &at.to_rfc3339(),
        "nice",
        false,
        ours,
        T,
        ME,
        quote_author,
        Some(stored),
        quote_ts,
        0,
        0,
        0,
        &[],
        false,
    );
    assert!(inserted.unwrap().is_some());
    rig.app = app_at(&rig.dir);
    assert_eq!(row(&rig.app, GROUP, T).quote.unwrap().body, shown);

    // An edit sends the quote again.
    rig.focus(GROUP, T);
    rig.app.execute_action_by_hint(ActionMenuHint::Edit);
    let request = rig.submit("very nice").expect("a request");
    let SendRequest::Edit { quote_body, .. } = request else {
        panic!("not an edit");
    };
    assert_eq!(quote_body.as_deref(), Some(shown));
}

/// A file has no text to edit.
#[test]
fn a_file_is_not_edited() {
    let (mut rig, _, _) = files();
    rig.focus(GROUP, T + 1);
    let labels: Vec<_> = rig
        .app
        .action_menu_items()
        .iter()
        .map(|i| i.label)
        .collect();
    assert!(!labels.contains(&"Edit"), "{labels:?}");
    rig.app.execute_action_by_hint(ActionMenuHint::Edit);
    assert!(rig.app.editing_message.is_none());
    assert_eq!(rig.app.input.buffer, "");
    assert_eq!(rig.app.status_message, "A file can't be edited, only text");

    // By its key, and from the menu, which doesn't offer it.
    rig.app.status_message.clear();
    assert!(press(&mut rig, "e").is_none());
    assert!(rig.app.editing_message.is_none());
    assert_eq!(rig.app.status_message, "A file can't be edited, only text");
    assert!(press(&mut rig, "\ne").is_none());
    assert!(rig.app.editing_message.is_none());
    assert_eq!(rig.app.current_overlay, Some(OverlayKind::ActionMenu));
}

// --- What opens on a message stays on it (#944) -----------------------------

/// Press the keys in Normal mode (`\n` is Enter).
fn press(rig: &mut Rig, keys: &str) -> Option<SendRequest> {
    rig.app.mode = InputMode::Normal;
    let mut request = None;
    for key in keys.chars() {
        let code = match key {
            '\n' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        let (handled, sent) = rig.app.handle_overlay_key(code);
        request = if handled {
            sent
        } else {
            rig.app.handle_normal_key(KeyModifiers::NONE, code)
        };
    }
    request
}

fn screen(app: &mut App) -> String {
    let backend = ratatui::backend::TestBackend::new(120, 24);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal.draw(|frame| crate::ui::draw(frame, app)).unwrap();
    terminal.backend().to_string()
}

/// The delete box calls a file by its name, and other messages by their
/// text.
#[rstest]
#[case::photo(T, "photo.png")]
#[case::file(T + 1, "my list.txt")]
#[case::text(T + 5, "see you at 7")]
fn the_delete_box_names_a_file(#[case] ts: i64, #[case] name: &str) {
    let (mut rig, _, _) = files();
    rig.says(ALICE, "Alice", T + 5, "see you at 7");
    rig.focus(GROUP, ts);
    assert!(press(&mut rig, "dd").is_none());
    let screen = screen(&mut rig.app);
    assert!(
        screen.contains(&format!("\u{201c}{name}\u{201d}")),
        "{screen}"
    );
}

/// The picker forwards the file it was opened on, if it is still there when
/// a chat is picked.
#[rstest]
#[case::by_key("f")]
#[case::from_the_menu("\nf")]
fn a_forward_takes_its_file_when_a_chat_is_picked(
    #[case] keys: &str,
    #[values(false, true)] removed: bool,
) {
    let (mut rig, photo, _) = files();
    rig.focus(GROUP, T);
    assert!(press(&mut rig, keys).is_none());
    assert_eq!(rig.app.current_overlay, Some(OverlayKind::Forward));
    rig.says(ALICE, "Alice", T + 5, "see you at 7");
    rig.app.scroll.focused_index = None;
    if removed {
        std::fs::remove_file(&photo).unwrap();
    }
    let request = press(&mut rig, "\n");
    assert_eq!(rig.app.current_overlay, None);
    assert_eq!(rig.app.scroll.opened_on, None);
    if removed {
        assert!(request.is_none());
        let expected = "Can't forward photo.png: the file isn't available here";
        assert_eq!(rig.app.status_message, expected);
        return;
    }
    let Some(SendRequest::Message {
        body, attachment, ..
    }) = request
    else {
        panic!("not a message");
    };
    assert_eq!((body.as_str(), attachment), ("[Forwarded]", Some(photo)));
}

/// The caption is the one it has when a chat is picked.
#[test]
fn a_forward_takes_its_caption_when_a_chat_is_picked() {
    let (mut rig, photo, _) = files();
    rig.app.active_conversation = Some(GROUP.to_string());
    rig.app.pending_attachment = Some(photo.clone());
    rig.submit("at the sea").expect("a request");
    rig.app.scroll.focused_index = None;
    assert!(press(&mut rig, "f").is_none());
    let conv = rig.app.store.conversations.get_mut(GROUP).unwrap();
    conv.messages.last_mut().unwrap().body = "[image: photo.png] at the lake".to_string();
    let Some(SendRequest::Message {
        body, attachment, ..
    }) = press(&mut rig, "\n")
    else {
        panic!("not a message");
    };
    let expected = ("[Forwarded]\nat the lake", Some(photo));
    assert_eq!((body.as_str(), attachment), expected);
}

/// Our message and one of someone called "you" with the same timestamp:
/// what opens on theirs is about theirs.
#[rstest]
fn an_overlay_opens_on_the_right_one_of_two(#[values(false, true)] ours_first: bool) {
    let two = || {
        let mut rig = Rig::new();
        let theirs = frame(ALICE, "you", T, data(T, Some("from her"), true, json!({})));
        let ours = phone_frame(T, "from us");
        let (first, second) = if ours_first {
            (ours, theirs)
        } else {
            (theirs, ours)
        };
        rig.receive(&first);
        rig.receive(&second);
        let messages = &rig.app.store.conversations[GROUP].messages;
        let at = messages.iter().position(|m| m.body == "from her");
        rig.app.active_conversation = Some(GROUP.to_string());
        rig.app.scroll.focused_index = at;
        rig
    };
    let alice = RowAuthor::Ids(vec![ALICE.0.to_string()]);

    // `y` deletes hers here, and asks nobody to delete anything.
    let mut rig = two();
    assert!(press(&mut rig, "dd").is_none());
    let target = rig.app.scroll.opened_on.clone().expect("a target");
    assert_eq!(target.author, alice);
    let box_text = screen(&mut rig.app);
    assert!(box_text.contains("Delete locally?"), "{box_text}");
    rig.says(BOB, "Bob", T - 5, "earlier");
    rig.says(BOB, "Bob", T + 5, "later");
    assert!(press(&mut rig, "y").is_none());
    rig.both(|app, when| {
        let messages = &app.store.conversations[GROUP].messages;
        let deleted: Vec<_> = messages.iter().filter(|m| m.is_deleted).collect();
        assert_eq!(deleted.len(), 1, "{when}");
        assert_eq!(deleted[0].sender_id, ALICE.0, "{when}");
    });

    let mut rig = two();
    let Some(SendRequest::Reaction { target_author, .. }) = press(&mut rig, "r1") else {
        panic!("not a reaction");
    };
    assert_eq!(target_author, ALICE.0);

    let mut rig = two();
    press(&mut rig, "q");
    let (author, snippet, target) = rig.app.reply_target.clone().expect("a reply");
    assert_eq!((author.as_str(), snippet.as_str()), (ALICE.0, "from her"));
    assert_eq!(target.author, alice);

    let mut rig = two();
    press(&mut rig, "e");
    assert!(rig.app.editing_message.is_none());
}
