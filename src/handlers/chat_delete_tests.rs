//! Chats deleted or cleared on another of our devices (#860), through the
//! real event path and on a file DB, so that every state can be compared
//! with what a restart shows.

use std::path::PathBuf;

use chrono::DateTime;
use crossterm::event::KeyCode;
use rstest::rstest;

use crate::app::{App, EditTarget, InputMode, OverlayKind};
use crate::db::{Database, PinChange, RowAuthor};
use crate::domain::EmojiPickerSource;
use crate::mute::MuteState;
use crate::signal::types::{
    Attachment, Contact, MessageStatus, PollData, PollOption, SendToken, SignalEvent, SignalMessage,
};

const ME: &str = "+15550000001";
const ALICE: &str = "+15550001111";
const ALICE_UUID: &str = "aaaaaaaa-8600-4000-8000-000000000001";
const BOB: &str = "+15550002222";
const GROUP: &str = "Z3JvdXAtODYwLWNoYXQtZGVsZXRlcy1mb3Itc2lnZ3k=";
const T: i64 = 1_700_000_000_000;

struct Rig {
    app: App,
    dir: PathBuf,
}

fn app_at(dir: &std::path::Path) -> App {
    let db = Database::open(&dir.join("siggy-test.db")).unwrap();
    let mut app = App::new(ME.to_string(), db, &dir.join("config.toml"));
    app.media.download_dir = dir.join("downloads");
    app.load_from_db().unwrap();
    app.set_connected();
    app.sync.active = false;
    app
}

/// What a chat shows, of the messages that a restart loads.
fn shown(app: &App) -> Vec<String> {
    let chats = app.store.conversation_order.iter().map(|id| {
        let conv = &app.store.conversations[id];
        let first_unread = app.store.last_read_index.get(id).copied().unwrap_or(0);
        let first_unread = conv.messages.get(first_unread).map(|m| m.timestamp_ms);
        let page = conv.messages.len().saturating_sub(App::PAGE_SIZE);
        let rows = conv.messages[page..].iter().map(|m| {
            let emojis: Vec<_> = m.reactions.iter().map(|r| r.emoji.as_str()).collect();
            let votes: Vec<_> = m.poll_votes.iter().map(|v| v.voter.as_str()).collect();
            format!(
                "{} {} {} pinned={} edited={} {emojis:?} {votes:?}",
                m.timestamp_ms, m.sender_id, m.body, m.is_pinned, m.is_edited
            )
        });
        let rows: Vec<_> = rows.collect();
        format!(
            "{id} {} unread={} from {first_unread:?} muted={} blocked={} {rows:#?}",
            conv.name,
            conv.unread,
            app.muted_conversations.contains_key(id),
            app.blocked.conversations.contains(id),
        )
    });
    chats.collect()
}

fn text(source: &str, group: Option<&str>, ts: i64, body: &str) -> SignalMessage {
    SignalMessage {
        source: source.to_string(),
        timestamp: DateTime::from_timestamp_millis(ts).unwrap(),
        body: Some(body.to_string()),
        group_id: group.map(str::to_string),
        ..Default::default()
    }
}

fn anchors(list: &[(&str, i64)]) -> Vec<(String, i64)> {
    list.iter().map(|(a, ts)| (a.to_string(), *ts)).collect()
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

    /// With Alice in the contact list, so that her chat is no request.
    fn with_alice() -> Self {
        let mut rig = Self::new();
        rig.list_alice(ALICE);
        rig
    }

    fn list_alice(&mut self, number: &str) {
        self.app
            .handle_signal_event(SignalEvent::ContactList(vec![Contact {
                number: Some(number.to_string()),
                name: Some("Alice".to_string()),
                uuid: Some(ALICE_UUID.to_string()),
                username: None,
                expiration_timer: None,
            }]));
    }

    fn receive(&mut self, msg: SignalMessage) {
        self.app
            .handle_signal_event(SignalEvent::MessageReceived(msg));
    }

    /// Alice writes in the 1:1 chat.
    fn alice(&mut self, ts: i64, body: &str) {
        self.receive(text(ALICE, None, ts, body));
    }

    /// We write in Alice's chat, on the phone.
    fn mine(&mut self, ts: i64, body: &str) {
        let mut msg = text(ME, None, ts, body);
        msg.is_outgoing = true;
        msg.destination = Some(ALICE.to_string());
        self.receive(msg);
    }

    fn notice(&mut self, conv_id: &str, ts: i64) {
        self.app.handle_signal_event(SignalEvent::SystemMessage {
            conv_id: conv_id.to_string(),
            is_group: conv_id == GROUP,
            body: "a notice".to_string(),
            timestamp: DateTime::from_timestamp_millis(ts).unwrap(),
            timestamp_ms: ts,
        });
    }

    fn react(&mut self, conv_id: &str, author: &str, ts: i64, emoji: &str) {
        self.app.handle_signal_event(SignalEvent::ReactionReceived {
            conv_id: conv_id.to_string(),
            emoji: emoji.to_string(),
            sender: BOB.to_string(),
            sender_name: None,
            target_author: author.to_string(),
            target_timestamp: ts,
            is_remove: false,
        });
    }

    fn delete(&mut self, conv_id: &str, recent: &[(&str, i64)], full: bool) {
        self.delete_with(conv_id, recent, &[], full);
    }

    fn delete_with(
        &mut self,
        conv_id: &str,
        recent: &[(&str, i64)],
        lasting: &[(&str, i64)],
        full: bool,
    ) {
        self.app
            .handle_signal_event(SignalEvent::ChatDeleteForMeReceived {
                conv_id: conv_id.to_string(),
                recent: anchors(recent),
                recent_lasting: anchors(lasting),
                is_full_delete: full,
            });
    }

    fn delete_local_only(&mut self, conv_id: &str) {
        self.app
            .handle_signal_event(SignalEvent::LocalChatDeleteForMeReceived {
                conv_id: conv_id.to_string(),
            });
    }

    /// Open a chat, and let what that sends go out.
    fn open(&mut self, conv_id: &str) {
        self.app.join_conversation(conv_id);
        self.app.pending.read_receipts.clear();
    }

    fn bodies(&self, conv_id: &str) -> Vec<&str> {
        let messages = &self.app.store.conversations[conv_id].messages;
        messages.iter().map(|m| m.body.as_str()).collect()
    }

    /// The same live as after a restart.
    #[track_caller]
    fn survives_restart(&self) {
        assert_eq!(shown(&self.app), shown(&app_at(&self.dir)));
    }

    fn count(&self, sql: &str) -> i64 {
        let conn = rusqlite::Connection::open(self.dir.join("siggy-test.db")).unwrap();
        conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    /// Nothing waits to go out to anyone.
    #[track_caller]
    fn sends_nothing(&self) {
        let pending = &self.app.pending;
        assert!(pending.typing_stop.is_none());
        assert!(pending.trigger_sends.is_empty());
        assert!(pending.read_receipts.is_empty());
        assert!(pending.undos.is_empty());
    }

    fn draw(&mut self) {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|f| crate::ui::draw(f, &mut self.app))
            .unwrap();
    }
}

// --- What goes and what stays ---

#[rstest]
fn everything_up_to_the_newest_anchor_goes(#[values(false, true)] full: bool) {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    rig.mine(T + 1, "two");
    rig.alice(T + 2, "three");
    rig.alice(T + 3, "newer");

    // In any order, and with one that never got here.
    let recent = [(ALICE, T), (ALICE, T + 2), (ALICE, T + 9), (ME, T + 1)];
    rig.delete(ALICE, &recent, full);

    assert_eq!(rig.bodies(ALICE), ["newer"]);
    assert_eq!(rig.app.store.conversations[ALICE].unread, 1);
    rig.survives_restart();
}

#[test]
fn every_row_of_a_message_goes_and_so_does_another_of_the_same_time() {
    let mut rig = Rig::new();
    let file = |name: &str| Attachment {
        id: name.to_string(),
        content_type: "image/png".to_string(),
        filename: Some(name.to_string()),
        local_path: None,
        created_by_siggy: false,
        missing: None,
    };
    for (who, ts) in [(ALICE, T), (BOB, T), (ALICE, T + 1), (BOB, T + 1)] {
        let mut msg = text(who, Some(GROUP), ts, "text");
        msg.attachments = vec![file("a.png"), file("b.png")];
        rig.receive(msg);
    }
    assert_eq!(rig.bodies(GROUP).len(), 12);

    rig.delete(GROUP, &[(BOB, T)], true);

    let left = &rig.app.store.conversations[GROUP];
    assert_eq!(left.messages.len(), 6);
    assert!(left.messages.iter().all(|m| m.timestamp_ms == T + 1));
    assert_eq!(left.unread, 2);
    rig.survives_restart();
}

#[rstest]
#[case::recent_first(&[(ALICE, T)], 2)]
#[case::none_of_the_recent_is_here(&[(ALICE, T + 50)], 1)]
#[case::no_recent(&[], 1)]
fn the_lasting_anchors_only_count_if_no_recent_one_is_here(
    #[case] recent: &[(&str, i64)],
    #[case] left: usize,
) {
    let mut rig = Rig::with_alice();
    for (ts, body) in [(T, "one"), (T + 1, "two"), (T + 2, "three")] {
        rig.alice(ts, body);
    }
    rig.delete_with(ALICE, recent, &[(ALICE, T + 1)], false);
    assert_eq!(rig.bodies(ALICE).len(), left);
    rig.survives_restart();
}

#[rstest]
#[case::other_time(GROUP, &[(ALICE, T + 7)])]
#[case::other_author(GROUP, &[(BOB, T)])]
#[case::not_ours(GROUP, &[(ME, T)])]
#[case::other_chat(ALICE, &[(ALICE, T)])]
#[case::no_time(GROUP, &[(ALICE, 0)])]
#[case::no_anchors(GROUP, &[])]
fn without_a_match_nothing_goes(
    #[case] conv_id: &str,
    #[case] recent: &[(&str, i64)],
    #[values(false, true)] full: bool,
) {
    let mut rig = Rig::new();
    rig.receive(text(ALICE, Some(GROUP), T, "one"));
    rig.receive(text(ALICE, Some(GROUP), T + 1, "two"));
    // An undated row of an old version.
    let old = rig.app.db.insert_message(
        GROUP,
        "Alice",
        "2023-01-01T00:00:00Z",
        "old",
        false,
        None,
        0,
    );
    old.unwrap();
    let before = rig.count("SELECT COUNT(*) FROM messages");

    rig.delete_with(conv_id, recent, recent, full);

    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), before);
    assert_eq!(
        rig.app.store.conversation_order,
        [GROUP],
        "and none is made"
    );
}

/// A row without a sender id could be anyone's.
#[test]
fn an_ambiguous_anchor_is_no_match() {
    let mut rig = Rig::new();
    rig.receive(text(ALICE, Some(GROUP), T, "one"));
    let old = rig
        .app
        .db
        .insert_message(GROUP, "Someone", "", "old", false, None, T);
    old.unwrap();
    rig.delete(GROUP, &[(ALICE, T)], true);
    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), 2);
    assert_eq!(rig.bodies(GROUP), ["one"]);
}

#[test]
fn an_anchor_may_name_an_edit() {
    let mut rig = Rig::with_alice();
    rig.alice(T, "typo");
    rig.alice(T + 2, "newer");
    rig.app.handle_signal_event(SignalEvent::EditReceived {
        conv_id: ALICE.to_string(),
        sender: ALICE.to_string(),
        sender_name: None,
        target_timestamp: T,
        new_body: "fixed".to_string(),
        mentions: vec![],
        text_styles: vec![],
        new_timestamp: T + 5,
        is_outgoing: false,
    });
    assert_eq!(rig.bodies(ALICE), ["fixed", "newer"]);

    // The message keeps its own time: what came after it stays.
    rig.delete(ALICE, &[(ALICE, T + 5)], true);

    assert_eq!(rig.bodies(ALICE), ["newer"]);
    assert_eq!(rig.count("SELECT COUNT(*) FROM message_revisions"), 0);
    rig.survives_restart();
}

/// The anchor may be loaded or not; what isn't loaded goes too.
#[rstest]
#[case::unread_anchor_not_loaded(60, false)]
#[case::anchor_not_loaded(60, true)]
#[case::anchor_loaded(200, true)]
#[case::unread_anchor_loaded(200, false)]
#[case::all(249, true)]
fn more_than_a_page_of_messages(#[case] anchor: i64, #[case] read: bool) {
    let total = 2 * App::PAGE_SIZE as i64 + 50;
    let mut rig = Rig::with_alice();
    for i in 0..total {
        rig.alice(T + i, "text");
    }
    if read {
        rig.open(ALICE);
        rig.app.mark_read();
    }
    rig.app = app_at(&rig.dir);
    assert_eq!(rig.bodies(ALICE).len(), App::PAGE_SIZE);
    assert!(rig.app.store.has_more_messages.contains(ALICE));

    rig.delete(ALICE, &[(ALICE, T + anchor)], false);

    let left = total - 1 - anchor;
    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), left);
    rig.survives_restart();
    let unread = if read { 0 } else { left as usize };
    assert_eq!(rig.app.store.conversations[ALICE].unread, unread);

    // Scrolling up finds the rest, once.
    rig.app.active_conversation = Some(ALICE.to_string());
    for _ in 0..4 {
        rig.app.load_more_messages();
    }
    let times: Vec<i64> = rig.app.store.conversations[ALICE]
        .messages
        .iter()
        .map(|m| m.timestamp_ms)
        .collect();
    let expected: Vec<i64> = (anchor + 1..total).map(|i| T + i).collect();
    assert_eq!(times, expected);
}

/// Notices up to the limit belong to the deleted part, later ones don't.
/// Rows of the first versions have no `timestamp_ms`, but say when they are
/// from. One that doesn't stays.
#[test]
fn notices_and_undated_rows() {
    let mut rig = Rig::with_alice();
    let old = |rig: &Rig, body: &str, time: &str| {
        let db = &rig.app.db;
        db.insert_message(ALICE, "Alice", time, body, false, None, 0)
            .unwrap();
    };
    rig.notice(ALICE, T);
    rig.alice(T + 1, "one");
    rig.notice(ALICE, T + 2);
    old(&rig, "before", "2023-11-14T22:13:19Z"); // T - 1 s
    old(&rig, "after", "2023-11-14T22:13:30Z"); // T + 10 s
    old(&rig, "whenever", "1970-01-01T00:00:00Z");
    rig.app = app_at(&rig.dir);

    rig.delete(ALICE, &[(ALICE, T + 1)], true);

    assert_eq!(rig.bodies(ALICE), ["after", "whenever", "a notice"]);
    let messages = &rig.app.store.conversations[ALICE].messages;
    let times: Vec<_> = messages.iter().map(|m| m.timestamp_ms).collect();
    assert_eq!(times, [0, 0, T + 2]);
    rig.survives_restart();
}

/// Rows that stay although they are older than a page of removed ones.
#[test]
fn what_stays_shows_even_if_it_was_not_loaded() {
    let mut rig = Rig::with_alice();
    let undated = "1970-01-01T00:00:00Z";
    rig.app
        .store
        .get_or_create_conversation(ALICE, "Alice", false, &rig.app.db);
    rig.app
        .db
        .insert_message(ALICE, "Alice", undated, "whenever", false, None, 0)
        .unwrap();
    let total = App::PAGE_SIZE as i64 + 20;
    for i in 0..total {
        rig.alice(T + i, "text");
    }
    rig.app = app_at(&rig.dir);
    rig.delete(ALICE, &[(ALICE, T + total - 1)], true);
    assert_eq!(rig.bodies(ALICE), ["whenever"]);
    rig.survives_restart();
}

/// A message of ours that is still on its way reaches the phone after the
/// deletion.
#[test]
fn a_message_on_its_way_stays() {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    rig.open(ALICE);
    for body in ["sent", "failed"] {
        rig.app.input.buffer = body.to_string();
        rig.app.handle_input().expect("a request");
        // Two of ours in one millisecond would be one message.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let conv = rig.app.store.conversations.get_mut(ALICE).unwrap();
    let [_, sent, failed] = &mut conv.messages[..] else {
        panic!("three messages");
    };
    let local = sent.timestamp_ms;
    failed.status = Some(MessageStatus::Failed);
    let failed_ts = failed.timestamp_ms;
    rig.app.db.mark_message_failed(ALICE, failed_ts).unwrap();
    let token = SendToken::new("t1");
    let sends = &mut rig.app.pending.sends;
    sends.insert(token.clone(), (ALICE.to_string(), local));
    let later = failed_ts + 1000;
    rig.alice(later, "their clock is ahead");

    rig.delete(ALICE, &[(ALICE, later)], true);
    assert_eq!(rig.bodies(ALICE), ["sent"]);

    rig.app.handle_signal_event(SignalEvent::SendTimestamp {
        token,
        server_ts: later + 5,
    });
    let message = &rig.app.store.conversations[ALICE].messages[0];
    assert_eq!(message.status, Some(MessageStatus::Sent));
    assert_eq!(message.timestamp_ms, later + 5);
    rig.survives_restart();
}

// --- What belongs to the messages ---

fn poll(rig: &mut Rig, ts: i64) {
    rig.app.handle_signal_event(SignalEvent::PollCreated {
        message: text(ALICE, None, ts, "poll"),
        poll_data: PollData {
            question: "Lunch?".to_string(),
            options: vec![PollOption {
                id: 0,
                text: "yes".to_string(),
            }],
            allow_multiple: false,
            closed: false,
        },
    });
    vote(rig, ts);
}

fn vote(rig: &mut Rig, ts: i64) {
    rig.app.handle_signal_event(SignalEvent::PollVoteReceived {
        conv_id: ALICE.to_string(),
        target_timestamp: ts,
        voter: BOB.to_string(),
        voter_name: None,
        option_indexes: vec![0],
        vote_count: 1,
    });
}

#[test]
fn reactions_votes_pins_and_edits_go_or_stay_with_their_message() {
    let mut rig = Rig::with_alice();
    for ts in [T, T + 10] {
        poll(&mut rig, ts);
        rig.react(ALICE, ALICE, ts, "🎉");
        rig.alice(ts + 1, "typo");
        rig.app.handle_signal_event(SignalEvent::EditReceived {
            conv_id: ALICE.to_string(),
            sender: ALICE.to_string(),
            sender_name: None,
            target_timestamp: ts + 1,
            new_body: "fixed".to_string(),
            mentions: vec![],
            text_styles: vec![],
            new_timestamp: ts + 2,
            is_outgoing: false,
        });
        let author = RowAuthor::Ids(vec![ALICE.to_string()]);
        let pin = PinChange::Pin { until_ms: None };
        super::signal::set_pinned(&mut rig.app, ALICE, ts + 1, &author, pin);
    }
    // For a message that is still to come: it is older, but it stays.
    rig.react(ALICE, ALICE, T - 5, "👍");
    vote(&mut rig, T - 5);

    rig.delete(ALICE, &[(ALICE, T + 9), (ALICE, T + 1)], true);

    let messages = &rig.app.store.conversations[ALICE].messages;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].reactions.len(), 1);
    assert_eq!(messages[0].poll_votes.len(), 1);
    assert!(messages[1].is_pinned && messages[1].is_edited);
    assert_eq!(rig.count("SELECT COUNT(*) FROM reactions"), 2);
    assert_eq!(rig.count("SELECT COUNT(*) FROM poll_votes"), 2);
    assert_eq!(rig.count("SELECT COUNT(*) FROM message_revisions"), 1);
    rig.survives_restart();

    poll_arrives_late(&mut rig);
}

/// Older than what was deleted, but siggy only gets it now: it shows.
fn poll_arrives_late(rig: &mut Rig) {
    poll(rig, T - 5);
    let messages = &rig.app.store.conversations[ALICE].messages;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].reactions.len(), 1);
    assert_eq!(messages[0].poll_votes.len(), 1);
    rig.survives_restart();
}

/// As when a chat is deleted in siggy: the files stay, their thumbnails go.
/// A path in a text is never one to delete.
#[rstest]
fn files_stay_and_thumbnails_go(#[values(false, true)] loaded: bool) {
    let mut rig = Rig::with_alice();
    rig.app.image.thumbs.dir = Some(rig.dir.join("thumbs"));
    std::fs::create_dir(rig.dir.join("thumbs")).unwrap();
    let path = |name: &str| rig.dir.join("downloads").join(name);
    let (theirs, private) = (path("a.png"), path("private.png"));
    let paths = [&theirs, &private].map(|p| p.to_string_lossy().into_owned());
    for (i, file) in paths.iter().enumerate() {
        std::fs::write(file, b"data").unwrap();
        rig.app
            .db
            .thumb_touch(&format!("k{i}"), file, 4, 1)
            .unwrap();
    }
    let mut msg = text(ALICE, None, T, "look");
    msg.attachments = vec![Attachment {
        id: "a".to_string(),
        content_type: "image/png".to_string(),
        filename: Some("a.png".to_string()),
        local_path: Some(paths[0].clone()),
        created_by_siggy: true,
        missing: None,
    }];
    rig.receive(msg);
    rig.alice(T + 1, &format!("[image: x](file://{})", paths[1]));

    rig.alice(T + 2, "newer");
    if !loaded {
        let conv = rig.app.store.conversations.get_mut(ALICE).unwrap();
        conv.messages.retain(|m| m.timestamp_ms == T + 2);
    }

    rig.delete(ALICE, &[(ALICE, T + 1)], true);

    assert_eq!(rig.bodies(ALICE), ["newer"]);
    assert!(theirs.exists() && private.exists());
    let thumbs = "SELECT COUNT(*) FROM image_thumbs WHERE key = 'k0'";
    assert_eq!(rig.count(thumbs), 0);
}

/// All or nothing, also within the transaction that takes the event out of
/// the journal.
#[test]
fn a_failing_database_leaves_everything_as_it_was() {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    poll(&mut rig, T + 1);
    let conn = rusqlite::Connection::open(rig.dir.join("siggy-test.db")).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER no BEFORE DELETE ON poll_votes
         BEGIN SELECT RAISE(ABORT, 'no'); END;",
    )
    .unwrap();
    let before = shown(&rig.app);

    rig.app.db.begin_batch();
    rig.delete(ALICE, &[(ALICE, T + 1)], true);
    rig.app.db.commit_batch();

    assert_eq!(shown(&rig.app), before);
    assert!(rig.app.status_message.contains("DB error"));
    rig.survives_restart();
}

/// The timers of what is gone needn't be watched any more.
#[test]
fn disappearing_messages_are_counted_off() {
    let mut rig = Rig::with_alice();
    for (ts, seconds) in [(T, 3600), (T + 1, 0), (T + 2, 3600)] {
        let mut msg = text(
            ALICE,
            None,
            chrono::Utc::now().timestamp_millis() + ts - T,
            "x",
        );
        msg.expires_in_seconds = seconds;
        rig.receive(msg);
    }
    assert_eq!(rig.app.expiring_msg_count, 2);
    let second = rig.app.store.conversations[ALICE].messages[1].timestamp_ms;
    rig.delete(ALICE, &[(ALICE, second)], true);
    assert_eq!(rig.app.expiring_msg_count, 1);
}

// --- The chat itself ---

#[test]
fn a_deleted_chat_goes_like_one_deleted_here() {
    let mut rig = Rig::with_alice();
    rig.receive(text(BOB, Some(GROUP), T, "elsewhere"));
    rig.alice(T, "one");
    rig.alice(T + 1, "two");
    rig.react(ALICE, ALICE, T, "🎉");
    let app = &mut rig.app;
    app.apply_mute(ALICE, Some(MuteState::Permanent));
    app.db.set_blocked(ALICE, true).unwrap();
    app.blocked.conversations.insert(ALICE.to_string());
    app.scroll.positions.insert(ALICE.to_string(), (3, Some(0)));
    app.store.has_more_messages.insert(ALICE.to_string());
    app.sync
        .suppressed_notifications
        .insert(ALICE.to_string(), 2);
    app.db.save_read_marker(ALICE, 1).unwrap();
    app.status_message.clear();

    rig.delete(ALICE, &[(ALICE, T + 1)], true);

    let app = &rig.app;
    assert_eq!(app.store.conversation_order, [GROUP]);
    assert!(!app.store.conversations.contains_key(ALICE));
    assert!(!app.store.last_read_index.contains_key(ALICE));
    assert!(!app.store.has_more_messages.contains(ALICE));
    assert!(!app.scroll.positions.contains_key(ALICE));
    assert!(!app.muted_conversations.contains_key(ALICE));
    assert!(!app.blocked.conversations.contains(ALICE));
    assert!(app.sync.suppressed_notifications.is_empty());
    assert_eq!(app.status_message, "", "it wasn't open");
    for (table, column) in [
        ("messages", "conversation_id"),
        ("reactions", "conversation_id"),
        ("read_markers", "conversation_id"),
        ("conversations", "id"),
    ] {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE {column} = '{ALICE}'");
        assert_eq!(rig.count(&sql), 0, "{table}");
    }
    rig.sends_nothing();
    rig.survives_restart();
}

/// A request deleted on the phone needs no answer from here.
#[test]
fn a_deleted_request_is_not_answered() {
    let mut rig = Rig::new();
    rig.alice(T, "hello, stranger");
    assert!(!rig.app.store.conversations[ALICE].accepted);
    rig.open(ALICE);
    assert!(rig.app.is_overlay(OverlayKind::MessageRequest));

    rig.delete(ALICE, &[(ALICE, T)], true);

    assert!(rig.app.store.conversations.is_empty());
    assert!(!rig.app.has_overlay());
    rig.sends_nothing();
}

#[test]
fn a_deleted_group_stays_away_until_someone_writes() {
    let mut rig = Rig::new();
    let list = || {
        SignalEvent::GroupList(vec![crate::signal::types::Group {
            id: GROUP.to_string(),
            name: "Club".to_string(),
            members: vec![],
            member_uuids: vec![],
            expiration_timer: None,
            is_member: true,
        }])
    };
    rig.app.handle_signal_event(list());
    rig.receive(text(BOB, Some(GROUP), T, "one"));
    rig.delete(GROUP, &[(BOB, T)], true);
    rig.app.handle_signal_event(list());
    assert!(rig.app.store.conversations.is_empty());
    rig.receive(text(BOB, Some(GROUP), T + 1, "two"));
    assert_eq!(rig.bodies(GROUP), ["two"]);
    rig.survives_restart();
}

#[test]
fn a_cleared_chat_stays_empty() {
    let mut rig = Rig::with_alice();
    rig.receive(text(BOB, Some(GROUP), T, "elsewhere"));
    rig.alice(T, "one");
    rig.alice(T + 1, "two");
    rig.app.apply_mute(ALICE, Some(MuteState::Permanent));
    assert_eq!(rig.app.store.conversation_order, [ALICE, GROUP]);

    rig.delete(ALICE, &[(ALICE, T + 1)], false);

    assert!(rig.bodies(ALICE).is_empty());
    assert_eq!(rig.app.store.conversations[ALICE].unread, 0);
    assert!(rig.app.muted_conversations.contains_key(ALICE));
    rig.survives_restart();

    rig.alice(T + 2, "three");
    assert_eq!(rig.app.store.conversations[ALICE].unread, 1);
    rig.survives_restart();
}

#[rstest]
fn a_replay_leaves_newer_messages_alone(#[values(false, true)] full: bool) {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    let recent = [(ALICE, T)];
    rig.delete_with(ALICE, &recent, &recent, full);
    rig.alice(T + 1, "newer");
    let before = shown(&rig.app);
    for _ in 0..2 {
        rig.delete_with(ALICE, &recent, &recent, full);
        assert_eq!(shown(&rig.app), before);
    }
    rig.survives_restart();
}

// --- The chat is open ---

#[test]
fn the_open_chat_goes_but_what_was_typed_stays() {
    let mut rig = Rig::with_alice();
    rig.receive(text(BOB, Some(GROUP), T, "elsewhere"));
    rig.mine(T, "one");
    rig.open(ALICE);
    let app = &mut rig.app;
    app.mode = InputMode::Insert;
    app.input.buffer = "half a thou".to_string();
    app.input.cursor = 4;
    app.typing.sent = true;
    app.editing_message = Some(EditTarget {
        timestamp_ms: T,
        conv_id: ALICE.to_string(),
        original: "one".to_string(),
    });
    app.pending_attachment = Some(PathBuf::from("a.png"));
    app.scroll.offset = 5;
    app.scroll.focused_index = Some(0);
    app.scroll.jump_stack.push((3, Some(0)));

    rig.delete(ALICE, &[(ME, T)], true);

    let app = &mut rig.app;
    assert!(app.active_conversation.is_none());
    assert!(app.editing_message.is_none() && app.reply_target.is_none());
    assert!(app.pending_attachment.is_none());
    assert_eq!((app.scroll.offset, app.scroll.focused_index), (0, None));
    assert!(app.scroll.jump_stack.is_empty());
    assert_eq!(app.input.buffer, "half a thou");
    assert_eq!(app.input.cursor, 4);
    assert!(app.status_message.contains("Alice"), "says so");
    assert!(app.status_message.contains("text"), "and about the text");
    rig.sends_nothing();
    rig.draw();

    // It goes nowhere, and another chat doesn't get it either.
    let app = &mut rig.app;
    app.next_conversation();
    assert_eq!(app.active_conversation.as_deref(), Some(GROUP));
    app.pending.read_receipts.clear();
    assert_eq!(app.input.buffer, "");
    app.history_up();
    assert_eq!(app.input.buffer, "half a thou", "still there");

    app.mark_read();
    app.active_conversation = None;
    assert!(app.handle_input().is_none());
    rig.sends_nothing();
    rig.survives_restart();
}

#[rstest]
#[case::action_menu(OverlayKind::ActionMenu, true)]
#[case::delete(OverlayKind::DeleteConfirm, true)]
#[case::delete_chat(OverlayKind::DeleteConversationConfirm, true)]
#[case::reaction(OverlayKind::ReactionPicker, true)]
#[case::pin(OverlayKind::PinDuration, true)]
#[case::vote(OverlayKind::PollVote, true)]
#[case::forward(OverlayKind::Forward, true)]
#[case::group(OverlayKind::GroupMenu, true)]
#[case::verify(OverlayKind::Verify, true)]
#[case::file(OverlayKind::FilePicker, true)]
#[case::autocomplete(OverlayKind::Autocomplete, true)]
#[case::help(OverlayKind::Help, false)]
#[case::settings(OverlayKind::Settings, false)]
#[case::contacts(OverlayKind::Contacts, false)]
#[case::search(OverlayKind::Search, false)]
#[case::palette(OverlayKind::Palette, false)]
fn overlays_about_the_chat_go_with_it(#[case] overlay: OverlayKind, #[case] closes: bool) {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    rig.open(ALICE);
    rig.app.open_overlay(overlay);

    rig.delete(ALICE, &[(ALICE, T)], true);

    assert_eq!(rig.app.is_overlay(overlay), !closes);
    assert!(rig.app.scroll.opened_on.is_none());
    rig.draw();
    let (_, request) = rig.app.handle_overlay_key(KeyCode::Enter);
    assert!(request.is_none());
    rig.sends_nothing();
}

#[rstest]
fn the_emoji_picker_only_closes_for_a_reaction(#[values(false, true)] reaction: bool) {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    rig.open(ALICE);
    let source = match reaction {
        true => EmojiPickerSource::Reaction,
        false => EmojiPickerSource::Input,
    };
    rig.app.emoji_picker.open(source, None);
    rig.app.open_overlay(OverlayKind::EmojiPicker);
    rig.delete(ALICE, &[(ALICE, T)], true);
    assert_eq!(rig.app.is_overlay(OverlayKind::EmojiPicker), !reaction);
}

/// Lists that are open don't offer a chat that is gone.
#[test]
fn open_lists_forget_the_chat() {
    let mut rig = Rig::with_alice();
    rig.receive(text(BOB, Some(GROUP), T, "elsewhere"));
    rig.alice(T, "one");
    let app = &mut rig.app;
    app.join_conversation(GROUP);
    app.open_overlay(OverlayKind::Forward);
    app.update_forward_filter();
    assert_eq!(app.forward.filtered.len(), 1);

    rig.delete(ALICE, &[(ALICE, T)], true);

    let app = &mut rig.app;
    assert!(app.is_overlay(OverlayKind::Forward), "of the open chat");
    assert!(app.forward.filtered.is_empty());
    assert_eq!(app.active_conversation.as_deref(), Some(GROUP));

    app.open_overlay(OverlayKind::Palette);
    app.refresh_palette_filter();
    let palette = app.palette.filtered.len();
    rig.delete(GROUP, &[(BOB, T)], true);
    assert_eq!(rig.app.palette.filtered.len(), palette - 1);
}

#[test]
fn places_in_the_open_chat_stay_on_their_messages() {
    let mut rig = Rig::with_alice();
    for i in 0..6 {
        rig.alice(T + i, &format!("text {i}"));
    }
    rig.open(ALICE);
    rig.app.mark_read();
    rig.app.mode = InputMode::Normal;
    rig.app.scroll.offset = 2;
    rig.app.scroll.focused_index = Some(4);
    rig.app.scroll.jump_stack = vec![(9, Some(1)), (8, Some(5))];
    rig.app.open_overlay(OverlayKind::ActionMenu);

    rig.delete(ALICE, &[(ALICE, T + 2)], true);

    let app = &rig.app;
    assert_eq!(rig.bodies(ALICE), ["text 3", "text 4", "text 5"]);
    assert_eq!(app.scroll.focused_index, Some(1));
    assert_eq!(app.scroll.jump_stack, [(9, None), (8, Some(2))]);
    assert_eq!(app.selected_message().unwrap().body, "text 4");
    assert_eq!(app.store.last_read_index[ALICE], 3);
    rig.draw();
    rig.app.close_overlay();

    // And now all of them.
    rig.app.scroll.offset = 2;
    rig.delete(ALICE, &[(ALICE, T + 5)], false);
    let app = &rig.app;
    assert_eq!(app.active_conversation.as_deref(), Some(ALICE));
    assert_eq!((app.scroll.offset, app.scroll.focused_index), (0, None));
    assert!(app.selected_message().is_none());
    rig.draw();
    rig.sends_nothing();
}

/// A reply or an edit of a message that is gone isn't sent, and the text
/// stays in the composer.
#[rstest]
fn a_reply_or_edit_of_a_removed_message_is_refused(#[values(false, true)] edit: bool) {
    let mut rig = Rig::with_alice();
    rig.mine(T, "one");
    rig.alice(T + 1, "two");
    rig.open(ALICE);
    if edit {
        rig.app.editing_message = Some(EditTarget {
            timestamp_ms: T,
            conv_id: ALICE.to_string(),
            original: "one".to_string(),
        });
    } else {
        rig.app.scroll.focused_index = Some(0);
        let target = rig.app.selected_target().unwrap();
        rig.app.reply_target = Some((ME.to_string(), "one".to_string(), target));
    }
    rig.app.input.buffer = "typed".to_string();

    rig.delete(ALICE, &[(ME, T)], true);

    assert!(rig.app.handle_input().is_none());
    assert_eq!(rig.app.input.buffer, "typed");
    assert!(rig.app.status_message.contains("gone"));
}

#[test]
fn search_results_lose_what_was_deleted() {
    let mut rig = Rig::with_alice();
    rig.receive(text(BOB, Some(GROUP), T, "needle oldest"));
    rig.receive(text(BOB, Some(GROUP), T + 1, "needle elsewhere"));
    rig.alice(T + 2, "needle one");
    rig.alice(T + 3, "needle two");
    rig.app.search.open("needle".to_string(), None, &rig.app.db);
    let found = |rig: &Rig| -> Vec<String> {
        let results = rig.app.search.results.iter();
        results.map(|r| r.body.replace("needle ", "")).collect()
    };
    assert_eq!(found(&rig), ["two", "one", "elsewhere", "oldest"]);
    rig.app.search.index = 2;

    rig.delete(ALICE, &[(ALICE, T + 2)], false);

    assert_eq!(found(&rig), ["two", "elsewhere", "oldest"]);
    assert_eq!(rig.app.search.index, 1, "still on the same one");

    rig.app.search.index = 0;
    rig.delete(ALICE, &[(ALICE, T + 3)], true);
    assert_eq!(found(&rig), ["elsewhere", "oldest"]);
    assert_eq!(rig.app.search.index, 0);
}

// --- Which chat ---

#[test]
fn a_chat_named_by_its_uuid_is_found_by_its_number_and_the_other_way() {
    // Kept by number, named by uuid.
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    rig.delete(ALICE_UUID, &[(ALICE_UUID, T)], true);
    assert!(rig.app.store.conversations.is_empty());

    // Kept by uuid, as the chat came before the contact, named by number.
    let mut rig = Rig::new();
    rig.receive(text(ALICE_UUID, None, T, "one"));
    rig.app
        .store
        .number_to_uuid
        .insert(ALICE.to_string(), ALICE_UUID.to_string());
    rig.delete(ALICE, &[(ALICE, T)], true);
    assert!(rig.app.store.conversations.is_empty());
    rig.survives_restart();
}

/// The chat was merged into its number after the event was journaled. Its
/// rows keep the uuid as their sender.
#[test]
fn a_merged_chat_is_found() {
    let mut rig = Rig::new();
    rig.receive(text(ALICE_UUID, None, T, "one"));
    rig.list_alice(ALICE);
    rig.alice(T + 1, "two");
    assert_eq!(rig.bodies(ALICE), ["one", "two"]);
    rig.delete(ALICE_UUID, &[(ALICE_UUID, T)], true);
    assert_eq!(rig.bodies(ALICE), ["two"]);
    rig.survives_restart();
}

/// One person's messages under two ids are one chat on the phone, also when
/// only one half has a message that the phone names.
#[test]
fn both_halves_of_a_split_chat_go() {
    let mut rig = Rig::new();
    rig.receive(text(ALICE_UUID, None, T, "one"));
    rig.alice(T + 1, "two");
    rig.alice(T + 3, "newer");
    rig.app
        .store
        .number_to_uuid
        .insert(ALICE.to_string(), ALICE_UUID.to_string());
    rig.delete(ALICE, &[(ALICE, T + 1)], true);
    assert_eq!(rig.app.store.conversation_order, [ALICE]);
    assert_eq!(rig.bodies(ALICE), ["newer"]);
    rig.survives_restart();
}

/// siggy left the group: its chat is only in the DB until the next start.
#[test]
fn a_chat_that_is_only_in_the_database_goes_too() {
    let mut rig = Rig::new();
    rig.receive(text(BOB, Some(GROUP), T, "one"));
    let leave = crate::domain::Undo::Leave {
        group_id: GROUP.to_string(),
    };
    super::undo::apply(&mut rig.app, leave);
    assert!(rig.app.store.conversations.is_empty());
    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), 1);
    rig.delete(GROUP, &[(BOB, T)], true);
    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), 0);
    assert_eq!(rig.count("SELECT COUNT(*) FROM conversations"), 0);
}

// --- A chat without messages there ---

#[test]
fn a_local_only_chat_goes_if_it_has_no_messages_here_either() {
    let mut rig = Rig::with_alice();
    rig.app
        .store
        .get_or_create_conversation(ALICE, "Alice", false, &rig.app.db);
    rig.notice(ALICE, T);
    rig.open(ALICE);
    rig.app.scroll.jump_stack.push((3, Some(0)));
    rig.delete_local_only(ALICE_UUID);
    assert!(rig.app.store.conversations.is_empty());
    assert!(rig.app.active_conversation.is_none());
    assert!(rig.app.scroll.jump_stack.is_empty());
    rig.sends_nothing();
    rig.survives_restart();
}

#[rstest]
#[case::message(false)]
#[case::undated(true)]
fn a_local_only_delete_leaves_a_chat_with_messages(#[case] undated: bool) {
    let mut rig = Rig::with_alice();
    rig.alice(T, "one");
    if undated {
        rig.delete(ALICE, &[(ALICE, T)], false);
        let time = "2023-01-01T00:00:00Z";
        let db = &rig.app.db;
        db.insert_message(ALICE, "Alice", time, "old", false, None, 0)
            .unwrap();
    }
    // Not loaded: only the DB knows it.
    let conv = rig.app.store.conversations.get_mut(ALICE).unwrap();
    conv.messages.clear();
    rig.delete_local_only(ALICE);
    rig.delete_local_only(BOB);
    assert_eq!(rig.app.store.conversation_order, [ALICE]);
    assert_eq!(rig.count("SELECT COUNT(*) FROM messages"), 1);
}

/// Nothing that names a person or says what they wrote.
#[test]
fn the_debug_line_names_nobody() {
    let events = [
        SignalEvent::ChatDeleteForMeReceived {
            conv_id: ALICE.to_string(),
            recent: anchors(&[(ALICE, T)]),
            recent_lasting: vec![],
            is_full_delete: true,
        },
        SignalEvent::LocalChatDeleteForMeReceived {
            conv_id: ALICE.to_string(),
        },
    ];
    let lines = events.map(|e| e.redacted_summary());
    assert_eq!(
        lines,
        [
            "ChatDeleteForMeReceived(recent=1, lasting=0, full=true)",
            "LocalChatDeleteForMeReceived"
        ]
    );
}
