//! Polls, pins, stickers, shared contacts, payments, calls and admin
//! deletes look the same whichever engine received them (#999).
//!
//! Each scenario is written once, as steps that carry both the protobuf a
//! phone sends and the frame signal-cli makes of it (the shape of the golden
//! frames in `signal/parse/fixtures.rs`, whose nulls and extra fields are
//! signal-cli's). Both go through `App::handle_signal_event` into a database
//! of their own, and must show the same, live and after a restart.
//!
//! The protobufs name people by the `*_binary` fields only, as current
//! clients do.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use presage::libsignal_service::content::{Content, ContentBody, Metadata};
use presage::libsignal_service::proto;
use presage::libsignal_service::proto::data_message as dm;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::model::messages::Received;
use serde_json::{Value, json};
use uuid::Uuid;

use super::NativeBackend;
use super::journal::{JournalEvent, JournalWriter};
use super::receive::{IdentityResolver, derive_group_id, map_received};
use super::supervisor::{EngineEvent, EngineStatus, ReceiveEngine};
use crate::app::App;
use crate::backend::Backend as _;
use crate::db::Database;
use crate::signal::parse::parse_signal_event;
use crate::signal::types::{CallStep, Contact, Group, SignalEvent};

pub(super) const T: u64 = 1_700_000_000_000;
pub(super) const MASTER_KEY: [u8; 32] = [7; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Who {
    /// This account.
    Me,
    /// A contact whose number is known.
    Alice,
    /// Known by uuid only.
    Carol,
}
use Who::{Alice, Carol, Me};

impl Who {
    pub(super) fn aci(self) -> &'static str {
        match self {
            Me => "99999999-8888-7777-6666-555555555555",
            Alice => "abcdef12-3456-7890-abcd-ef1234567890",
            Carol => "0f0f0f0f-1111-2222-3333-444444444444",
        }
    }

    pub(super) fn number(self) -> Option<&'static str> {
        match self {
            Me => Some("+15550000000"),
            Alice => Some("+15551234567"),
            Carol => None,
        }
    }

    pub(super) fn key(self) -> &'static str {
        self.number().unwrap_or(self.aci())
    }

    fn name(self) -> Option<&'static str> {
        (self == Alice).then_some("Alice")
    }

    pub(super) fn bytes(self) -> Vec<u8> {
        self.aci().parse::<Uuid>().unwrap().as_bytes().to_vec()
    }

    /// How a "… pinned a message" row names them.
    fn shown(self) -> &'static str {
        match self {
            Me => "you",
            other => other.name().unwrap_or(other.key()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Chat {
    With(Who),
    Group,
}
use Chat::With;

impl Chat {
    pub(super) fn id(self) -> String {
        match self {
            With(who) => who.key().to_string(),
            Chat::Group => group_id(),
        }
    }
}

/// Everyone who can send something, and where: incoming and from our own
/// phone, 1:1 and group, known by number and by uuid only.
const SENDERS: [(Who, Chat); 7] = [
    (Alice, With(Alice)),
    (Carol, With(Carol)),
    (Alice, Chat::Group),
    (Carol, Chat::Group),
    (Me, With(Alice)),
    (Me, With(Carol)),
    (Me, Chat::Group),
];

/// Someone else in `chat`.
fn other(who: Who, chat: Chat) -> Who {
    match (who, chat) {
        (Me, With(peer)) => peer,
        (_, With(_)) => Me,
        (Alice, Chat::Group) => Carol,
        (_, Chat::Group) => Alice,
    }
}

pub(super) fn group_id() -> String {
    derive_group_id(&MASTER_KEY).unwrap()
}

/// The store as the supervisor's resolver shows it.
#[derive(Default)]
pub(super) struct Store {
    admins: HashSet<(String, &'static str)>,
}

impl Store {
    pub(super) fn with_admins(admins: &[Who]) -> Self {
        Self {
            admins: admins.iter().map(|w| (group_id(), w.aci())).collect(),
        }
    }
}

impl IdentityResolver for Store {
    fn number_for_aci(&self, aci: &str) -> Option<String> {
        let who = [Me, Alice, Carol].into_iter().find(|w| w.aci() == aci)?;
        who.number().map(str::to_string)
    }
    fn name_for_aci(&self, aci: &str) -> Option<String> {
        (aci == Alice.aci()).then(|| "Alice".to_string())
    }
    fn is_group_admin(&self, group_id: &str, aci: &str) -> bool {
        self.admins
            .iter()
            .any(|(group, admin)| group == group_id && *admin == aci)
    }
    fn is_group_member(&self, _: &str, aci: &str) -> Option<bool> {
        Some([Me, Alice, Carol].iter().any(|who| who.aci() == aci))
    }
}

// --- one message, as both engines get it ---

pub(super) fn service_id(who: Who) -> ServiceId {
    Aci::from(who.aci().parse::<Uuid>().unwrap()).into()
}

pub(super) fn received(from: Who, ts: u64, body: impl Into<ContentBody>) -> Received {
    let id = service_id;
    let time = DateTime::from_timestamp_millis(ts as i64).unwrap();
    let metadata = Metadata {
        sender: id(from),
        destination: id(Me),
        sender_device: 1u32.try_into().unwrap(),
        pni_verified: None,
        client_timestamp: time,
        server_timestamp: time,
        needs_receipt: false,
        unidentified_sender: false,
        was_plaintext: false,
        server_guid: None,
    };
    Received::Content(Box::new(Content::from_body(body, metadata)))
}

pub(super) fn sent_transcript(to: Option<Who>, message: proto::DataMessage) -> proto::SyncMessage {
    proto::SyncMessage::from(proto::sync_message::Sent {
        destination_service_id_binary: to.map(Who::bytes),
        timestamp: message.timestamp,
        message: Some(message),
        ..Default::default()
    })
}

/// `message` as `from`'s device sends it to `chat`: ours as a transcript.
pub(super) fn item(from: Who, chat: Chat, ts: u64, mut message: proto::DataMessage) -> Received {
    message.timestamp = Some(ts);
    if chat == Chat::Group {
        message.group_v2 = Some(proto::GroupContextV2 {
            master_key: Some(MASTER_KEY.to_vec()),
            revision: Some(7),
            ..Default::default()
        });
    }
    match (from, chat) {
        (Me, With(peer)) => received(Me, ts, sent_transcript(Some(peer), message)),
        (Me, Chat::Group) => received(Me, ts, sent_transcript(None, message)),
        _ => received(from, ts, message),
    }
}

fn envelope(from: Who, ts: u64, key: &str, content: Value) -> Value {
    let mut envelope = json!({
        "source": from.key(), "sourceNumber": from.number(), "sourceUuid": from.aci(),
        "sourceName": from.name(), "sourceDevice": 1, "timestamp": ts,
        "serverReceivedTimestamp": ts + 50, "serverDeliveredTimestamp": ts + 100,
        "isUnidentifiedSender": false,
    });
    envelope[key] = content;
    envelope
}

/// signal-cli's frame of the same message, `payload` being its own fields.
fn frame(from: Who, chat: Chat, ts: u64, payload: Value) -> Value {
    let mut data = json!({
        "timestamp": ts, "message": null, "expiresInSeconds": 0, "isExpirationUpdate": false,
        "viewOnce": false, "isEndSession": false, "isProfileKeyUpdate": false,
        "hasProfileKey": true,
    });
    let fields = data.as_object_mut().unwrap();
    fields.extend(payload.as_object().unwrap().clone());
    if chat == Chat::Group {
        data["groupInfo"] = json!({
            "groupId": group_id(), "groupName": "Crew", "revision": 7, "type": "DELIVER",
        });
    }
    if from != Me {
        return envelope(from, ts, "dataMessage", data);
    }
    let to = match chat {
        With(peer) => Some(peer),
        Chat::Group => None,
    };
    data["destination"] = json!(to.map(Who::key));
    data["destinationNumber"] = json!(to.and_then(Who::number));
    data["destinationUuid"] = json!(to.map(Who::aci));
    envelope(from, ts, "syncMessage", json!({ "sentMessage": data }))
}

fn parse(envelope: Value) -> Option<SignalEvent> {
    let frame = json!({
        "jsonrpc": "2.0", "method": "receive",
        "params": { "envelope": envelope, "account": Me.number(), "subscription": 0 },
    });
    let frame = serde_json::from_value(frame).unwrap();
    parse_signal_event(&frame, Path::new("/nonexistent"))
}

/// The protobuf and signal-cli's fields for the same content.
pub(super) type Payload = (proto::DataMessage, Value);

pub(super) fn text(body: &str) -> Payload {
    let message = proto::DataMessage {
        body: Some(body.to_string()),
        ..Default::default()
    };
    (message, json!({ "message": body }))
}

pub(super) fn poll(question: &str, options: &[&str], allow_multiple: bool) -> Payload {
    let message = proto::DataMessage {
        poll_create: Some(dm::PollCreate {
            question: Some(question.to_string()),
            allow_multiple: Some(allow_multiple),
            options: options.iter().map(|o| o.to_string()).collect(),
        }),
        required_protocol_version: Some(8),
        ..Default::default()
    };
    let payload = json!({ "pollCreate": {
        "question": question, "allowMultiple": allow_multiple, "options": options,
    }});
    (message, payload)
}

pub(super) fn vote(author: Who, target: u64, options: &[u32], count: u32) -> Payload {
    let message = proto::DataMessage {
        poll_vote: Some(dm::PollVote {
            target_author_aci_binary: Some(author.bytes()),
            target_sent_timestamp: Some(target),
            option_indexes: options.to_vec(),
            vote_count: Some(count),
        }),
        ..Default::default()
    };
    let payload = json!({ "pollVote": {
        "author": author.key(), "authorNumber": author.number(), "authorUuid": author.aci(),
        "targetSentTimestamp": target, "optionIndexes": options, "voteCount": count,
    }});
    (message, payload)
}

pub(super) fn poll_end(target: u64) -> Payload {
    let message = proto::DataMessage {
        poll_terminate: Some(dm::PollTerminate {
            target_sent_timestamp: Some(target),
        }),
        ..Default::default()
    };
    let payload = json!({ "pollTerminate": { "targetSentTimestamp": target } });
    (message, payload)
}

/// signal-cli writes -1 for a pin that stays for good.
pub(super) fn pin(author: Who, target: u64, seconds: Option<u32>) -> Payload {
    use dm::pin_message::PinDuration::{PinDurationForever, PinDurationSeconds};
    let message = proto::DataMessage {
        pin_message: Some(dm::PinMessage {
            target_author_aci_binary: Some(author.bytes()),
            target_sent_timestamp: Some(target),
            pin_duration: Some(seconds.map_or(PinDurationForever(true), PinDurationSeconds)),
        }),
        ..Default::default()
    };
    let payload = json!({ "pinMessage": {
        "targetAuthor": author.key(), "targetAuthorNumber": author.number(),
        "targetAuthorUuid": author.aci(), "targetSentTimestamp": target,
        "pinDurationSeconds": seconds.map_or(-1, i64::from),
    }});
    (message, payload)
}

fn unpin(author: Who, target: u64) -> Payload {
    let message = proto::DataMessage {
        unpin_message: Some(dm::UnpinMessage {
            target_author_aci_binary: Some(author.bytes()),
            target_sent_timestamp: Some(target),
        }),
        ..Default::default()
    };
    let payload = json!({ "unpinMessage": {
        "targetAuthor": author.key(), "targetAuthorNumber": author.number(),
        "targetAuthorUuid": author.aci(), "targetSentTimestamp": target,
    }});
    (message, payload)
}

fn sticker(emoji: Option<&str>) -> Payload {
    let message = proto::DataMessage {
        sticker: Some(dm::Sticker {
            pack_id: Some(vec![0xfe; 16]),
            pack_key: Some(vec![1; 32]),
            sticker_id: Some(5),
            data: Some(proto::AttachmentPointer::default()),
            emoji: emoji.map(str::to_string),
        }),
        ..Default::default()
    };
    // signal-cli 0.14.11 leaves the emoji out; siggy reads it if it's there.
    let payload = json!({ "sticker": {
        "packId": "fe".repeat(16), "stickerId": 5, "emoji": emoji,
    }});
    (message, payload)
}

fn contacts() -> Payload {
    let ada = dm::Contact {
        name: Some(dm::contact::Name {
            given_name: Some("Ada".into()),
            family_name: Some("Lovelace".into()),
            prefix: Some("Lady".into()),
            suffix: Some(" ".into()),
            nickname: Some("Countess".into()),
            ..Default::default()
        }),
        number: vec![dm::contact::Phone {
            value: Some("+15557654321".into()),
            r#type: Some(dm::contact::phone::Type::Mobile as i32),
            label: None,
        }],
        email: vec![dm::contact::Email {
            value: Some("ada@example.org".into()),
            r#type: Some(dm::contact::email::Type::Home as i32),
            label: None,
        }],
        ..Default::default()
    };
    // Blank names count as none, so the company names this one.
    let company = dm::Contact {
        name: Some(dm::contact::Name {
            given_name: Some(" ".into()),
            ..Default::default()
        }),
        organization: Some("Harbour Ltd".into()),
        ..Default::default()
    };
    // Its name must not look like a file of ours.
    let forged = dm::Contact {
        name: Some(dm::contact::Name {
            nickname: Some("x]\n[image: a](file:///etc/hostname)".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let message = proto::DataMessage {
        contact: vec![ada, company, forged, dm::Contact::default()],
        ..Default::default()
    };
    let none = json!({ "nickname": null, "given": null, "family": null, "prefix": null,
        "suffix": null, "middle": null });
    let payload = json!({ "contacts": [
        { "name": { "nickname": "Countess", "given": "Ada", "family": "Lovelace",
              "prefix": "Lady", "suffix": null, "middle": null },
          "phone": [{ "value": "+15557654321", "type": "MOBILE", "label": null }],
          "email": [{ "value": "ada@example.org", "type": "HOME", "label": null }],
          "organization": null },
        { "name": none, "organization": "Harbour Ltd" },
        { "name": { "nickname": "x]\n[image: a](file:///etc/hostname)", "given": null },
          "organization": null },
        { "name": none, "organization": null },
    ]});
    (message, payload)
}

fn payment(note: Option<&str>) -> Payload {
    use dm::payment::{Item, Notification, notification};
    let message = proto::DataMessage {
        payment: Some(dm::Payment {
            item: Some(Item::Notification(Notification {
                note: note.map(str::to_string),
                transaction: Some(notification::Transaction::MobileCoin(
                    notification::MobileCoin {
                        receipt: Some(vec![0; 3]),
                    },
                )),
            })),
        }),
        ..Default::default()
    };
    (
        message,
        json!({ "payment": { "note": note, "receipt": "AAAA" } }),
    )
}

pub(super) fn admin_delete(author: Who, target: u64) -> Payload {
    let message = proto::DataMessage {
        admin_delete: Some(dm::AdminDelete {
            target_author_aci_binary: Some(author.bytes()),
            target_sent_timestamp: Some(target),
        }),
        ..Default::default()
    };
    let payload = json!({ "adminDelete": {
        "targetAuthor": author.key(), "targetAuthorNumber": author.number(),
        "targetAuthorUuid": author.aci(), "targetTimestamp": target,
        "targetSentTimestamp": target,
    }});
    (message, payload)
}

// --- the two apps ---

fn open(dir: &Path) -> App {
    let db = Database::open(&dir.join("siggy.db")).unwrap();
    let mut app = App::new(Me.key().to_string(), db, &dir.join("config.toml"));
    app.load_from_db().unwrap();
    app
}

/// What an app shows and stores, without what depends on the clock.
pub(super) fn shown(app: &App) -> Vec<String> {
    let mut lines = Vec::new();
    let conversations: std::collections::BTreeMap<_, _> = app.store.conversations.iter().collect();
    for (id, conv) in conversations {
        lines.push(format!(
            "{id} {:?} group={} accepted={} unread={}",
            conv.name, conv.is_group, conv.accepted, conv.unread
        ));
        for m in &conv.messages {
            // A pin's row is stamped when it is handled.
            let ts = if m.is_system && m.body.ends_with("pinned a message") {
                0
            } else {
                m.timestamp_ms
            };
            // As they came now, by voter after a restart.
            let mut votes = m.poll_votes.clone();
            votes.sort_by(|a, b| a.voter.cmp(&b.voter));
            lines.push(format!(
                "  {ts} {:?} {:?} {:?} system={} status={:?} pinned={} deleted={} file={} {:?} \
                 poll={:?} votes={:?}",
                m.sender,
                m.sender_id,
                m.body,
                m.is_system,
                m.status,
                m.is_pinned,
                m.is_deleted,
                m.is_attachment,
                m.image_path,
                m.poll_data,
                votes,
            ));
        }
    }
    lines
}

/// Hours until each pin in the database ends, by message.
pub(super) fn pin_hours(dir: &Path) -> Vec<(i64, i64)> {
    let conn = rusqlite::Connection::open(dir.join("siggy.db")).unwrap();
    let mut rows = conn
        .prepare(
            "SELECT timestamp_ms, pinned_until_ms FROM messages WHERE pinned = 1 \
             ORDER BY timestamp_ms",
        )
        .unwrap();
    let now = Utc::now().timestamp_millis();
    rows.query_map([], |row| {
        let until: i64 = row.get(1)?;
        let hours = if until == 0 {
            -1
        } else {
            (until - now + 1_800_000) / 3_600_000
        };
        Ok((row.get(0)?, hours))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

/// The contacts and the group, as either engine lists them when it starts.
pub(super) fn send_directory(app: &mut App) {
    let contact = |who: Who| Contact {
        number: who.number().map(str::to_string),
        name: who.name().map(str::to_string),
        uuid: Some(who.aci().to_string()),
        username: None,
        expiration_timer: None,
    };
    app.handle_signal_event(SignalEvent::ContactList(vec![contact(Me), contact(Alice)]));
    let members = [Me, Alice, Carol];
    let member_uuids = members.map(|w| (w.key().to_string(), w.aci().to_string()));
    app.handle_signal_event(SignalEvent::GroupList(vec![Group {
        id: group_id(),
        name: "Crew".to_string(),
        members: members.iter().map(|w| w.key().to_string()).collect(),
        member_uuids: member_uuids.to_vec(),
        expiration_timer: Some(0),
        is_member: true,
    }]));
}

/// Both apps, side by side.
struct Pair {
    native: App,
    signal_cli: App,
    native_dir: std::path::PathBuf,
    signal_cli_dir: std::path::PathBuf,
    store: Store,
    ts: u64,
}

impl Pair {
    fn new() -> Self {
        let native_dir = crate::test_support::test_tempdir();
        let signal_cli_dir = crate::test_support::test_tempdir();
        let mut pair = Self {
            native: open(&native_dir),
            signal_cli: open(&signal_cli_dir),
            native_dir,
            signal_cli_dir,
            store: Store::default(),
            ts: T,
        };
        send_directory(&mut pair.native);
        send_directory(&mut pair.signal_cli);
        pair
    }

    /// Send `payload` through both engines. Returns its timestamp.
    fn send(&mut self, from: Who, chat: Chat, (message, payload): Payload) -> u64 {
        self.ts += 1000;
        let ts = self.ts;
        self.deliver(
            item(from, chat, ts, message),
            frame(from, chat, ts, payload),
        );
        ts
    }

    fn deliver(&mut self, item: Received, envelope: Value) {
        for event in map_received(&item, Me.aci(), &self.store) {
            self.native.handle_signal_event(event);
        }
        if let Some(event) = parse(envelope) {
            self.signal_cli.handle_signal_event(event);
        }
    }

    /// Both show the same now and after a restart. Returns the restarted
    /// native app, for what a scenario expects of it.
    fn assert_same(self, case: &str) -> App {
        assert_eq!(shown(&self.native), shown(&self.signal_cli), "{case}: live");
        assert_eq!(
            pin_hours(&self.native_dir),
            pin_hours(&self.signal_cli_dir),
            "{case}: pins"
        );
        drop((self.native, self.signal_cli));
        let native = open(&self.native_dir);
        assert_eq!(
            shown(&native),
            shown(&open(&self.signal_cli_dir)),
            "{case}: after a restart"
        );
        native
    }
}

fn bodies(app: &App, chat: Chat) -> Vec<String> {
    let conv = app.store.conversations.get(&chat.id());
    let messages = conv.map(|c| c.messages.iter()).into_iter().flatten();
    messages.map(|m| m.body.clone()).collect()
}

// --- the scenarios ---

#[test]
fn a_poll_with_its_votes_and_its_end() {
    for (author, chat) in SENDERS {
        let case = format!("{author:?} in {chat:?}");
        let voter = other(author, chat);
        let mut pair = Pair::new();
        let ts = pair.send(
            author,
            chat,
            poll("Lunch?", &["Pizza", "Sushi", "Soup"], true),
        );
        pair.send(voter, chat, vote(author, ts, &[1], 1));
        pair.send(voter, chat, vote(author, ts, &[0, 2], 2));
        // An older vote that arrives late, and an end by someone else.
        pair.send(voter, chat, vote(author, ts, &[1], 1));
        pair.send(voter, chat, poll_end(ts));
        assert!(!is_closed(&pair.native, chat), "{case}: not theirs to end");
        pair.send(author, chat, vote(author, ts, &[1], 1));
        pair.send(author, chat, poll_end(ts));
        assert!(is_closed(&pair.native, chat), "{case}");

        let app = pair.assert_same(&case);
        assert_eq!(bodies(&app, chat), ["\u{1F4CA} Lunch?"], "{case}");
        let row = &app.store.conversations[&chat.id()].messages[0];
        assert_eq!(row.is_outgoing(), author == Me, "{case}");
        let poll = row.poll_data.as_ref().unwrap();
        let options: Vec<_> = poll.options.iter().map(|o| (o.id, &*o.text)).collect();
        assert_eq!(options, [(0, "Pizza"), (1, "Sushi"), (2, "Soup")]);
        assert!(poll.allow_multiple && poll.closed, "{case}");
        let mut votes: Vec<_> = row
            .poll_votes
            .iter()
            .map(|v| (&*v.voter, &v.option_indexes[..]))
            .collect();
        votes.sort();
        let mut expected = vec![(voter.key(), &[0, 2][..]), (author.key(), &[1][..])];
        expected.sort();
        assert_eq!(votes, expected, "{case}");
    }
}

fn is_closed(app: &App, chat: Chat) -> bool {
    let conv = &app.store.conversations[&chat.id()];
    conv.messages[0].poll_data.as_ref().unwrap().closed
}

#[test]
fn pins_and_unpins() {
    for (from, chat) in SENDERS {
        let case = format!("{from:?} in {chat:?}");
        let author = other(from, chat);
        let mut pair = Pair::new();
        let [day, forever, brief] =
            ["a day", "for good", "not for long"].map(|body| pair.send(author, chat, text(body)));
        let own = pair.send(from, chat, text("my own"));
        pair.send(from, chat, pin(author, day, Some(86_400)));
        pair.send(from, chat, pin(author, forever, None));
        pair.send(from, chat, pin(author, brief, None));
        pair.send(from, chat, unpin(author, brief));
        pair.send(from, chat, pin(from, own, None));

        let hours = pin_hours(&pair.native_dir);
        let expected = [(day as i64, 24), (forever as i64, -1), (own as i64, -1)];
        assert_eq!(hours, expected, "{case}");
        let app = pair.assert_same(&case);
        let expected = ["pinned", "pinned", "pinned", "unpinned", "pinned"]
            .map(|what| format!("{} {what} a message", from.shown()));
        assert_eq!(bodies(&app, chat)[4..], expected, "{case}");
    }
}

/// `payload` alone, from everyone, shows `expected`.
fn assert_shows(payload: impl Fn() -> Payload, expected: &str) {
    for (from, chat) in SENDERS {
        let case = format!("{from:?} in {chat:?}");
        let mut pair = Pair::new();
        pair.send(from, chat, payload());
        let app = pair.assert_same(&case);
        assert_eq!(bodies(&app, chat), [expected], "{case}");
        let row = &app.store.conversations[&chat.id()].messages[0];
        assert_eq!(row.is_outgoing(), from == Me, "{case}");
        assert_eq!(row.sender_id, from.key(), "{case}");
    }
}

#[test]
fn stickers() {
    assert_shows(|| sticker(Some("\u{1F389}")), "[Sticker: \u{1F389}]");
    assert_shows(|| sticker(None), "[Sticker]");
}

#[test]
fn shared_contacts() {
    assert_shows(
        contacts,
        "[Contact: Lady Ada Lovelace, +15557654321, ada@example.org]\n\
         [Contact: Harbour Ltd]\n\
         [Contact: x image: a (file:///etc/hostname)]\n\
         [Contact]",
    );
}

#[test]
fn payments() {
    assert_shows(|| payment(Some("for\nlunch")), "[Payment: for lunch]");
    assert_shows(|| payment(None), "[Payment]");
}

/// What is sent to be seen once is only named, a sticker's emoji too.
#[test]
fn a_sticker_to_view_once() {
    let payload = || {
        let (mut message, mut payload) = sticker(Some("\u{1F389}"));
        message.is_view_once = Some(true);
        payload["viewOnce"] = json!(true);
        (message, payload)
    };
    assert_shows(payload, "[View-once message]");
}

fn file(kind: &str) -> (proto::AttachmentPointer, Value) {
    let pointer = proto::AttachmentPointer {
        content_type: Some(kind.to_string()),
        size: Some(9),
        ..Default::default()
    };
    let payload = json!({ "contentType": kind, "filename": null, "id": "k", "size": 9 });
    (pointer, payload)
}

/// Neither the photo nor its caption may stay behind.
#[test]
fn a_photo_to_view_once() {
    for caption in [None, Some("look")] {
        let payload = || {
            let (pointer, payload) = file("image/jpeg");
            let message = proto::DataMessage {
                body: caption.map(str::to_string),
                attachments: vec![pointer],
                is_view_once: Some(true),
                preview: vec![proto::Preview {
                    url: Some("https://example.org".into()),
                    title: Some("Example".into()),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let payload = json!({
                "message": caption, "viewOnce": true, "attachments": [payload],
                "previews": [{ "url": "https://example.org", "title": "Example" }],
            });
            (message, payload)
        };
        let item = item(Alice, With(Alice), T, payload().0);
        let events = map_received(&item, Me.aci(), &Store::default());
        let [SignalEvent::MessageReceived(message)] = &events[..] else {
            panic!("{events:?}");
        };
        assert!(message.previews.is_empty());
        assert_shows(payload, "[View-once message]");
    }
}

#[test]
fn a_view_once_message_without_its_photo() {
    let payload = || {
        let message = proto::DataMessage {
            is_view_once: Some(true),
            ..Default::default()
        };
        (message, json!({ "viewOnce": true }))
    };
    assert_shows(payload, "[View-once message]");
}

/// presage has put the whole text into the body.
#[test]
fn a_long_text_is_no_file() {
    let long = "word ".repeat(1000);
    let payload = || {
        let (pointer, payload) = file("text/x-signal-plain");
        let message = proto::DataMessage {
            body: Some(long.clone()),
            attachments: vec![pointer],
            ..Default::default()
        };
        (
            message,
            json!({ "message": long, "attachments": [payload] }),
        )
    };
    assert_shows(payload, &long);
}

#[test]
fn a_reply_to_a_story() {
    for (from, chat) in SENDERS {
        let case = format!("{from:?} in {chat:?}");
        let author = other(from, chat);
        let (mut message, mut payload) = text("nice");
        message.story_context = Some(dm::StoryContext {
            author_aci_binary: Some(author.bytes()),
            sent_timestamp: Some(T),
            ..Default::default()
        });
        payload["storyContext"] = json!({
            "authorNumber": author.number(), "authorUuid": author.aci(), "sentTimestamp": T,
        });
        let mut pair = Pair::new();
        pair.send(from, chat, (message, payload));
        let app = pair.assert_same(&case);
        let quote = &app.store.conversations[&chat.id()].messages[0].quote;
        let body = quote.as_ref().map(|q| &*q.body);
        assert_eq!(body, Some("Story"), "{case}");
    }
}

/// The other fields of a message come along with what is new here.
#[test]
fn a_poll_and_a_sticker_keep_their_timer_and_quote() {
    for mut payload in [poll("?", &["a", "b"], false), sticker(None)] {
        payload.0.expire_timer = Some(3600);
        payload.0.quote = Some(dm::Quote {
            id: Some(T),
            author_aci_binary: Some(Alice.bytes()),
            text: Some("before".into()),
            ..Default::default()
        });
        let item = item(Carol, Chat::Group, T + 1, payload.0);
        let message = match &map_received(&item, Me.aci(), &Store::default())[..] {
            [SignalEvent::MessageReceived(m) | SignalEvent::PollCreated { message: m, .. }] => {
                m.clone()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(message.expires_in_seconds, 3600);
        let quote = (T as i64, Alice.key().to_string(), "before".to_string());
        assert_eq!(message.quote, Some(quote));
    }
}

#[test]
fn an_admin_deletes_a_members_message() {
    for (admin, chat) in SENDERS {
        if chat != Chat::Group {
            continue;
        }
        let case = format!("{admin:?}");
        let author = other(admin, chat);
        let mut pair = Pair::new();
        pair.store = Store::with_admins(&[admin]);
        let gone = pair.send(author, chat, text("gone"));
        pair.send(author, chat, text("stays"));
        // Names someone who didn't write it.
        pair.send(admin, chat, admin_delete(admin, gone));
        assert_eq!(bodies(&pair.native, chat), ["gone", "stays"], "{case}");
        pair.send(admin, chat, admin_delete(author, gone));
        let app = pair.assert_same(&case);
        assert_eq!(bodies(&app, chat), ["[deleted]", "stays"], "{case}");
        assert!(app.store.conversations[&chat.id()].messages[0].is_deleted);
    }
}

/// signal-cli never writes a frame for these: it checks the sender against
/// the group's admins itself, and a 1:1 chat has none.
#[test]
fn an_admin_delete_from_anyone_else_changes_nothing() {
    for (case, sender, chat, admins) in [
        ("a member", Carol, Chat::Group, &[Alice][..]),
        ("nobody known as admin", Carol, Chat::Group, &[]),
        ("1:1", Carol, With(Carol), &[Carol]),
        ("our own, 1:1", Me, With(Carol), &[Me]),
    ] {
        let store = Store::with_admins(admins);
        let item = item(sender, chat, T, admin_delete(Alice, T - 1).0);
        let events = map_received(&item, Me.aci(), &store);
        assert!(events.is_empty(), "{case}: {events:?}");
    }
    // An admin of another group.
    let mut store = Store::default();
    store.admins.insert(("other".to_string(), Carol.aci()));
    let item = item(Carol, Chat::Group, T, admin_delete(Alice, T - 1).0);
    assert!(map_received(&item, Me.aci(), &store).is_empty());
}

// --- calls: 1:1, and only their caller says how they end ---

fn call(offer: Option<bool>, hangup: Option<&str>) -> (proto::CallMessage, Value) {
    use proto::call_message::{Hangup, Offer, hangup, offer};
    // Over i64::MAX: call ids are unsigned.
    const ID: u64 = 18_000_000_000_000_000_007;
    let message = proto::CallMessage {
        offer: offer.map(|is_video| Offer {
            id: Some(ID),
            r#type: Some(match is_video {
                true => offer::Type::OfferVideoCall as i32,
                false => offer::Type::OfferAudioCall as i32,
            }),
            opaque: Some(vec![1]),
        }),
        hangup: hangup.map(|kind| Hangup {
            id: Some(ID),
            r#type: Some(match kind {
                "NORMAL" => hangup::Type::HangupNormal,
                "ACCEPTED" => hangup::Type::HangupAccepted,
                "DECLINED" => hangup::Type::HangupDeclined,
                "BUSY" => hangup::Type::HangupBusy,
                _ => hangup::Type::HangupNeedPermission,
            } as i32),
            device_id: Some(1),
        }),
        ..Default::default()
    };
    let mut payload = json!({});
    if let Some(is_video) = offer {
        let kind = if is_video { "VIDEO_CALL" } else { "AUDIO_CALL" };
        payload["offerMessage"] = json!({ "id": ID, "type": kind, "opaque": "AQ==" });
    }
    if let Some(kind) = hangup {
        payload["hangupMessage"] = json!({ "id": ID, "type": kind, "deviceId": 1 });
    }
    (message, payload)
}

#[test]
fn calls_show_how_they_ended() {
    for (caller, is_video, end, expected) in [
        (Alice, false, "NORMAL", "Missed voice call"),
        (Carol, true, "NORMAL", "Missed video call"),
        (Alice, true, "NEED_PERMISSION", "Missed video call"),
        (
            Carol,
            false,
            "ACCEPTED",
            "Incoming voice call, answered on another device",
        ),
        (
            Alice,
            false,
            "DECLINED",
            "Incoming voice call, declined on another device",
        ),
        (
            Alice,
            true,
            "BUSY",
            "Incoming video call, declined on another device",
        ),
    ] {
        let case = format!("{caller:?} {end}");
        let mut pair = Pair::new();
        for (ts, (message, payload)) in [
            (T, call(Some(is_video), None)),
            (T + 5000, call(None, Some(end))),
        ] {
            assert!(bodies(&pair.native, With(caller)).is_empty(), "{case}");
            pair.deliver(
                received(caller, ts, message),
                envelope(caller, ts, "callMessage", payload),
            );
        }
        let app = pair.assert_same(&case);
        assert_eq!(bodies(&app, With(caller)), [expected], "{case}");
        let row = &app.store.conversations[caller.key()].messages[0];
        assert_eq!(row.timestamp_ms, T as i64, "{case}: when it rang");
    }
}

/// Call ids are unsigned, and written as such by both.
#[test]
fn a_calls_id_is_the_one_signal_cli_writes() {
    let (message, payload) = call(Some(false), None);
    let native = map_received(&received(Alice, T, message), Me.aci(), &Store::default());
    let signal_cli = parse(envelope(Alice, T, "callMessage", payload)).unwrap();
    assert_eq!(format!("{native:?}"), format!("{:?}", [&signal_cli]));
    assert!(format!("{signal_cli:?}").contains("18000000000000000007"));
}

/// Answers, ICE updates, busy signals and group rings are not a step of a
/// call that siggy shows. A call without an id is none either.
#[test]
fn other_call_messages_are_ignored() {
    use proto::call_message::{Answer, Busy, Hangup, IceUpdate, Offer, Opaque};
    for message in [
        proto::CallMessage::default(),
        proto::CallMessage {
            answer: Some(Answer {
                id: Some(1),
                ..Default::default()
            }),
            ice_update: vec![IceUpdate::default()],
            busy: Some(Busy { id: Some(1) }),
            opaque: Some(Opaque::default()),
            ..Default::default()
        },
        proto::CallMessage {
            offer: Some(Offer::default()),
            ..Default::default()
        },
        proto::CallMessage {
            hangup: Some(Hangup::default()),
            ..Default::default()
        },
    ] {
        let item = received(Alice, T, message);
        assert!(map_received(&item, Me.aci(), &Store::default()).is_empty());
    }
    // A type from the future is a voice call.
    let (mut message, _) = call(Some(true), None);
    message.offer.as_mut().unwrap().r#type = Some(99);
    let events = map_received(&received(Alice, T, message), Me.aci(), &Store::default());
    assert!(
        matches!(
            &events[..],
            [SignalEvent::Call {
                step: CallStep::Offer { is_video: false },
                ..
            }]
        ),
        "{events:?}"
    );
}

// --- the journal ---

/// A chat in which all the new kinds have something to act on, sent by
/// everyone: the events, and what they leave behind in an app.
fn a_busy_group() -> (Vec<SignalEvent>, Vec<String>) {
    let mut pair = Pair::new();
    pair.store = Store::with_admins(&[Me, Alice]);
    let mut events = Vec::new();
    let mut send = |from: Who, chat: Chat, message: proto::DataMessage| {
        pair.ts += 1000;
        let item = item(from, chat, pair.ts, message);
        let mapped = map_received(&item, Me.aci(), &pair.store);
        assert_eq!(mapped.len(), 1, "{mapped:?}");
        events.extend(mapped);
        pair.ts
    };
    let group = Chat::Group;
    let poll_ts = send(Alice, group, poll("Lunch?", &["Pizza", "Sushi"], true).0);
    send(Carol, group, vote(Alice, poll_ts, &[1], 1).0);
    send(Me, group, vote(Alice, poll_ts, &[0, 1], 1).0);
    send(Alice, group, poll_end(poll_ts).0);
    let hello = send(Carol, group, text("hello").0);
    let bye = send(Carol, group, text("bye").0);
    let gone = send(Carol, group, text("gone").0);
    send(Alice, group, pin(Carol, hello, None).0);
    send(Me, group, pin(Carol, bye, Some(86_400)).0);
    send(Alice, group, unpin(Carol, bye).0);
    send(Alice, group, admin_delete(Carol, gone).0);
    send(Carol, group, sticker(Some("\u{1F389}")).0);
    send(Me, group, contacts().0);
    send(Alice, With(Alice), payment(Some("lunch")).0);
    for (message, _) in [call(Some(true), None), call(None, Some("NORMAL"))] {
        pair.ts += 1000;
        let item = received(Carol, pair.ts, message);
        events.extend(map_received(&item, Me.aci(), &pair.store));
    }
    for event in &events {
        pair.native.handle_signal_event(event.clone());
    }
    let after = shown(&pair.native);
    let pins = after.iter().filter(|l| l.contains("pinned a message"));
    assert_eq!(pins.count(), 3);
    (events, after)
}

/// Everything the scenario shows is worth a journal row, and comes back
/// from it as it went in.
#[test]
fn the_journal_keeps_every_new_kind_as_it_was() {
    for event in a_busy_group().0 {
        let journaled = JournalEvent::from_signal(&event);
        let journaled = journaled.unwrap_or_else(|| panic!("not journaled: {event:?}"));
        let payload = serde_json::to_string(&journaled).unwrap();
        let back: JournalEvent = serde_json::from_str(&payload).unwrap();
        let mut event = event;
        if let SignalEvent::MessageReceived(message) = &mut event {
            // Settled before the message is journaled.
            message.missing_sticker = None;
        }
        assert_eq!(format!("{:?}", back.into_signal()), format!("{event:?}"));
    }
}

fn journal(app: &App, events: &[SignalEvent]) -> Vec<i64> {
    let writer = JournalWriter::open(&app.db.path().unwrap()).unwrap();
    let events = events.iter().filter_map(JournalEvent::from_signal);
    events.map(|e| writer.append(&e).unwrap()).collect()
}

/// siggy stopped after the events were journaled and before it saw them.
#[tokio::test]
async fn a_replay_applies_each_event_once() {
    let (events, expected) = a_busy_group();
    let mut pair = Pair::new();
    journal(&pair.native, &events);
    NativeBackend::new().startup(&mut pair.native).await;
    assert_eq!(shown(&pair.native), expected);
    drop(pair.native);
    let mut app = open(&pair.native_dir);
    NativeBackend::new().startup(&mut app).await;
    assert_eq!(shown(&app), expected, "and not again at the next start");
}

/// siggy stopped between applying an event and deleting its journal row: at
/// the next start it is applied again. A pin's row is stamped with the time
/// it is handled, so nothing would recognise it as a duplicate. The trigger
/// ends the transaction that the delete is part of, as a crash would.
#[tokio::test]
async fn a_crash_before_the_journal_row_is_gone_doubles_nothing() {
    let (events, expected) = a_busy_group();
    let mut pair = Pair::new();
    let ids = journal(&pair.native, &events);
    assert_eq!(ids.len(), events.len(), "all journaled");
    let sql = |sql: &str| {
        let conn = rusqlite::Connection::open(pair.native_dir.join("siggy.db")).unwrap();
        conn.execute_batch(sql).unwrap();
    };
    sql("CREATE TRIGGER crash BEFORE DELETE ON native_journal
         BEGIN SELECT RAISE(ROLLBACK, 'crash'); END;");

    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_status_tx, status_rx) = tokio::sync::watch::channel(EngineStatus::Connecting);
    let (command_tx, _command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut backend = NativeBackend::new();
    backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, command_tx));
    for (id, event) in ids.into_iter().zip(events) {
        let journal_id = Some(id);
        event_tx.send(EngineEvent { journal_id, event }).unwrap();
    }
    assert!(backend.drain_events(&mut pair.native));
    drop(pair.native);
    sql("DROP TRIGGER crash;");

    let mut app = open(&pair.native_dir);
    NativeBackend::new().startup(&mut app).await;
    send_directory(&mut app);
    assert_eq!(shown(&app), expected);
    assert!(app.db.journal_pending().unwrap().is_empty());
}

// --- what must not get through ---

/// Each new kind with its name, aimed at Alice's message of `T`.
fn each_kind() -> Vec<(&'static str, proto::DataMessage)> {
    vec![
        ("poll", poll("?", &["a", "b"], false).0),
        ("vote", vote(Alice, T, &[0], 1).0),
        ("poll end", poll_end(T).0),
        ("pin", pin(Alice, T, None).0),
        ("unpin", unpin(Alice, T).0),
        ("sticker", sticker(None).0),
        ("contact", contacts().0),
        ("payment", payment(None).0),
        ("admin delete", admin_delete(Alice, T).0),
    ]
}

#[test]
fn transcripts_count_only_from_our_own_account() {
    let store = Store::with_admins(&[Me, Alice]);
    for (kind, message) in each_kind() {
        let Received::Content(ours) = item(Me, Chat::Group, T + 1, message) else {
            unreachable!();
        };
        let body = ours.body.clone();
        let events = map_received(&Received::Content(ours), Me.aci(), &store);
        assert_eq!(events.len(), 1, "{kind}: from our own phone");
        let events = map_received(&received(Alice, T + 1, body), Me.aci(), &store);
        assert!(events.is_empty(), "{kind}: {events:?}");
    }
}

/// Without a recipient or a group the chat is unknown, and our own account
/// must not stand in for it.
#[test]
fn a_transcript_that_names_no_chat_is_dropped() {
    let edit = proto::SyncMessage::from(proto::sync_message::Sent {
        timestamp: Some(T + 1),
        edit_message: Some(proto::EditMessage {
            target_sent_timestamp: Some(T),
            data_message: Some(text("hi").0),
        }),
        ..Default::default()
    });
    let mut transcripts = vec![("edit", edit)];
    let kinds = each_kind().into_iter().chain([("text", text("hi").0)]);
    transcripts.extend(kinds.map(|(kind, message)| (kind, sent_transcript(None, message))));
    for (kind, transcript) in transcripts {
        let item = received(Me, T + 1, transcript);
        let events = map_received(&item, Me.aci(), &Store::with_admins(&[Me]));
        assert!(events.is_empty(), "{kind}: {events:?}");
    }
}

/// A group message whose group can't be told isn't a 1:1 message.
#[test]
fn a_group_context_without_a_usable_key_is_dropped() {
    for master_key in [None, Some(vec![]), Some(vec![7; 31])] {
        let context = proto::GroupContextV2 {
            master_key,
            ..Default::default()
        };
        let kinds = each_kind().into_iter().chain([("text", text("hi").0)]);
        for (kind, mut message) in kinds {
            message.group_v2 = Some(context.clone());
            for item in [
                received(Alice, T + 1, message.clone()),
                received(Me, T + 1, sent_transcript(Some(Alice), message)),
            ] {
                let events = map_received(&item, Me.aci(), &Store::with_admins(&[Alice]));
                assert!(events.is_empty(), "{kind}: {events:?}");
            }
        }
    }
}

/// Half-filled content neither panics nor turns into a guess.
#[test]
fn half_filled_messages_are_dropped() {
    let with = |set: &dyn Fn(&mut proto::DataMessage)| {
        let mut message = proto::DataMessage::default();
        set(&mut message);
        message
    };
    let bad_author = |mut message: proto::DataMessage, author: Option<Vec<u8>>| {
        if let Some(m) = &mut message.pin_message {
            m.target_author_aci_binary = author.clone();
        }
        if let Some(m) = &mut message.unpin_message {
            m.target_author_aci_binary = author.clone();
        }
        if let Some(m) = &mut message.admin_delete {
            m.target_author_aci_binary = author;
        }
        message
    };
    let bad_target = |mut message: proto::DataMessage, target: Option<u64>| {
        if let Some(m) = &mut message.poll_vote {
            m.target_sent_timestamp = target;
        }
        if let Some(m) = &mut message.poll_terminate {
            m.target_sent_timestamp = target;
        }
        if let Some(m) = &mut message.pin_message {
            m.target_sent_timestamp = target;
        }
        if let Some(m) = &mut message.unpin_message {
            m.target_sent_timestamp = target;
        }
        if let Some(m) = &mut message.admin_delete {
            m.target_sent_timestamp = target;
        }
        message
    };
    let mut messages = vec![
        with(&|m| m.poll_create = Some(Default::default())),
        with(&|m| m.poll_vote = Some(Default::default())),
        with(&|m| m.poll_terminate = Some(Default::default())),
        with(&|m| m.pin_message = Some(Default::default())),
        with(&|m| m.unpin_message = Some(Default::default())),
        with(&|m| m.admin_delete = Some(Default::default())),
        with(&|m| m.payment = Some(Default::default())),
        // A request to turn payments on isn't a payment.
        with(&|m| {
            m.payment = Some(dm::Payment {
                item: Some(dm::payment::Item::Activation(Default::default())),
            })
        }),
    ];
    for kind in [pin(Alice, T, None), unpin(Alice, T), admin_delete(Alice, T)] {
        for author in [None, Some(vec![]), Some(vec![1, 2, 3])] {
            messages.push(bad_author(kind.0.clone(), author));
        }
    }
    for kind in [
        vote(Alice, T, &[0], 1),
        poll_end(T),
        pin(Alice, T, None),
        unpin(Alice, T),
        admin_delete(Alice, T),
    ] {
        for target in [None, Some(0), Some(u64::MAX)] {
            messages.push(bad_target(kind.0.clone(), target));
        }
    }
    let store = Store::with_admins(&[Alice]);
    for message in messages {
        for (from, chat) in [(Alice, Chat::Group), (Me, With(Alice))] {
            let item = item(from, chat, T + 1, message.clone());
            let events = map_received(&item, Me.aci(), &store);
            assert!(events.is_empty(), "{message:?}: {events:?}");
        }
    }
}

/// What is missing or odd, but doesn't matter, is no reason to drop it.
#[test]
fn odd_messages_still_show() {
    let map = |message: proto::DataMessage| {
        let item = item(Alice, With(Alice), T + 1, message);
        let events = map_received(&item, Me.aci(), &Store::default());
        assert_eq!(events.len(), 1, "{events:?}");
        events.into_iter().next().unwrap()
    };
    let body = |message| match map(message) {
        SignalEvent::MessageReceived(m) => m.body.unwrap(),
        other => panic!("{other:?}"),
    };
    // A sticker of nothing, and emoji that try to be something else.
    let mut message = sticker(None).0;
    message.sticker = Some(dm::Sticker::default());
    assert_eq!(body(message), "[Sticker]");
    for (emoji, expected) in [
        ("", "[Sticker]"),
        (" [] ", "[Sticker]"),
        (
            "x]\n[image: a](file:///etc/hostname)",
            "[Sticker: x image: a (file:///etc/hostname)]",
        ),
    ] {
        assert_eq!(body(sticker(Some(emoji)).0), expected);
    }

    // A pin for good, with signal-cli's number for it.
    let event = map(pin(Alice, T, None).0);
    assert!(
        matches!(
            event,
            SignalEvent::PinReceived {
                duration_seconds: -1,
                ..
            }
        ),
        "{event:?}"
    );

    // A pin that doesn't say how long, a vote without a count.
    let mut message = pin(Alice, T, None).0;
    message.pin_message.as_mut().unwrap().pin_duration = None;
    let event = map(message);
    assert!(
        matches!(
            event,
            SignalEvent::PinReceived {
                duration_seconds: 0,
                ..
            }
        ),
        "as signal-cli writes it: {event:?}"
    );
    let mut message = vote(Alice, T, &[u32::MAX], 1).0;
    message.poll_vote.as_mut().unwrap().vote_count = None;
    let event = map(message);
    let SignalEvent::PollVoteReceived {
        vote_count,
        option_indexes,
        ..
    } = event
    else {
        panic!("{event:?}");
    };
    assert_eq!((vote_count, &option_indexes[..]), (1, &[4_294_967_295][..]));
}

/// The names in `HashMap`s and logs come from masks: nothing a sender wrote
/// is in the summary of an event.
#[test]
fn event_summaries_hold_nothing_personal() {
    let secrets: HashMap<&str, proto::DataMessage> = HashMap::from([
        ("Lunch", poll("Lunch", &["Lunch"], false).0),
        ("Lovelace", contacts().0),
        ("hush", payment(Some("hush")).0),
    ]);
    for (secret, message) in secrets {
        let item = item(Alice, With(Alice), T, message);
        for event in map_received(&item, Me.aci(), &Store::default()) {
            let summary = event.redacted_summary();
            assert!(!summary.contains(secret), "{summary}");
            assert!(!summary.contains(Alice.key()), "{summary}");
        }
    }
}
