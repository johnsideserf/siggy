//! presage's copies of messages (#1059): none stays longer than siggy needs
//! it, and none goes before.
//!
//! The rigs are those of the files and of the sending tests. Where presage
//! would save a message, they call the same method of the same store.

use std::path::Path;

use presage::libsignal_service::proto;
use presage::libsignal_service::proto::addressable_message::Author;
use presage::libsignal_service::proto::conversation_identifier::Identifier;
use presage::libsignal_service::proto::sync_message::delete_for_me::{
    ConversationDelete, MessageDeletes,
};
use presage::libsignal_service::proto::sync_message::{CallEvent, DeleteForMe};
use presage::libsignal_service::protocol::Aci;
use presage::model::messages::Received;
use presage::store::ContentsStore as _;
use rstest::rstest;
use uuid::Uuid;

use super::fake_wire::{File, server};
use super::file_tests::{PHOTO, Rig, file, local, message, now, photo, serve, thread};
use super::hold_tests;
use super::journal::JournalWriter;
use super::outgoing::{
    delete_message, edit_message, group_identifier, reaction_message, read_receipt,
};
use super::receive_parity_tests::Chat::{self, With};
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use super::receive_parity_tests::{Store, admin_delete, item, poll, received, service_id, vote};
use crate::app::SendRequest;
use crate::db::RowAuthor;

const SECRET: &str = "meet me at the old mill";

fn store_db(dir: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("store.sqlite")).unwrap()
}

/// How many messages presage has.
fn copies(dir: &Path) -> i64 {
    let count = "SELECT COUNT(*) FROM thread_messages";
    store_db(dir)
        .query_row(count, [], |row| row.get(0))
        .unwrap()
}

/// Write what is in the WAL file to the database, and empty the file.
fn checkpoint(dir: &Path) {
    let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
    let busy: i64 = store_db(dir).query_row(sql, [], |row| row.get(0)).unwrap();
    assert_eq!(busy, 0);
}

/// Whether `text` is in the bytes of presage's database. `secure_delete`
/// doesn't reach the WAL file, where it stays until SQLite writes over it.
fn is_on_disk(dir: &Path, text: &str) -> bool {
    checkpoint(dir);
    ["store.sqlite", "store.sqlite-wal"].iter().any(|name| {
        let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    })
}

/// Everyone who can send something, and where.
const SENT: [(Who, Chat); 6] = [
    (Alice, With(Alice)),
    (Carol, With(Carol)),
    (Carol, Chat::Group),
    (Me, With(Carol)),
    (Me, With(Me)),
    (Me, Chat::Group),
];

fn says(body: &str) -> proto::DataMessage {
    message(Some(body), vec![])
}

#[tokio::test]
async fn a_stored_message_leaves_no_copy() {
    local(async {
        for (from, chat) in SENT {
            let mut rig = Rig::new().await;
            let sent = item(from, chat, now(), says(SECRET));
            rig.presage_saves(chat, &sent).await;
            assert_eq!(copies(&rig.dir), 1);
            // In the database itself, not only in the WAL file.
            assert!(is_on_disk(&rig.dir, SECRET));
            rig.map(&sent).await;
            rig.until(|rig| rig.bodies() == [SECRET]).await;
            assert_eq!(copies(&rig.dir), 0, "{from:?} in {chat:?}");
            assert!(!is_on_disk(&rig.dir, SECRET), "{from:?} in {chat:?}");
        }
    })
    .await;
}

/// What siggy shows nowhere, or as something else than a message.
#[tokio::test]
async fn nothing_else_leaves_a_copy() {
    let group = |from, message| item(from, Chat::Group, now(), message);
    let cases: Vec<(&str, Chat, Received)> = vec![
        (
            "nothing",
            With(Alice),
            received(Alice, now(), proto::NullMessage::default()),
        ),
        (
            "a receipt",
            With(Alice),
            received(Alice, now(), read_receipt(vec![1, 2])),
        ),
        (
            "an empty message",
            With(Alice),
            item(Alice, With(Alice), now(), Default::default()),
        ),
        (
            "an edit of a message that isn't here",
            With(Carol),
            received(Carol, now(), edit_message(5, says(SECRET))),
        ),
        (
            "a poll",
            Chat::Group,
            group(Carol, poll("?", &["a", "b"], false).0),
        ),
        (
            "a vote",
            Chat::Group,
            group(Carol, vote(Alice, 5, &[0], 1).0),
        ),
        (
            "our own call",
            With(Me),
            received(
                Me,
                now(),
                proto::SyncMessage::from(CallEvent {
                    conversation_id: Some(Alice.bytes()),
                    ..Default::default()
                }),
            ),
        ),
    ];
    local(async {
        for (what, chat, item) in cases {
            let rig = Rig::new().await;
            rig.arrive(chat, &item).await;
            assert_eq!(copies(&rig.dir), 0, "{what}");
        }
    })
    .await;
}

/// Who is blocked, or writes to a group without being in it. Also if siggy
/// was killed before it could ignore them.
#[rstest]
#[tokio::test]
async fn what_siggy_ignores_leaves_no_copy(#[values(false, true)] is_killed: bool) {
    local(async {
        let mut rig = Rig::new().await;
        rig.blocked.insert(Alice.key().to_string());
        let blocked = item(Alice, With(Alice), now(), says(SECRET));
        let mut outsider = item(Carol, Chat::Group, now() + 1, says(SECRET));
        if let Received::Content(content) = &mut outsider {
            content.metadata.sender = Aci::from(Uuid::from_u128(5)).into();
        }
        for (chat, item) in [(With(Alice), &blocked), (Chat::Group, &outsider)] {
            rig.presage_saves(chat, item).await;
            if !is_killed {
                rig.map(item).await;
            }
        }
        if is_killed {
            rig.recover().await;
        }
        assert_eq!(copies(&rig.dir), 0);
        settle(&mut rig).await;
        assert_eq!(rig.bodies(), [""; 0]);
    })
    .await;
}

#[rstest]
#[tokio::test]
async fn what_siggy_sends_leaves_no_copy(#[values(With(Alice), With(Me), Chat::Group)] chat: Chat) {
    let mut rig = hold_tests::Rig::new(&chat.id()).await;
    let conversations = &mut rig.app.store.conversations;
    conversations.get_mut(&chat.id()).unwrap().expiration_timer = 60;
    rig.say(SECRET).await;
    let rows = |rig: &hold_tests::Rig| {
        let messages = rig.app.store.conversations[&chat.id()].messages.iter();
        messages
            .filter(|m| !m.is_system)
            .map(|m| m.timestamp_ms)
            .collect::<Vec<_>>()
    };
    let [at] = rows(&rig)[..] else {
        panic!("{:?}", rows(&rig));
    };
    let edit = SendRequest::Edit {
        recipient: chat.id(),
        body: format!("{SECRET}, at noon"),
        is_group: chat == Chat::Group,
        edit_timestamp: at,
        local_ts_ms: at,
        mentions: vec![],
        text_styles: vec![],
        quote_timestamp: None,
        quote_author: None,
        quote_body: None,
    };
    let delete = SendRequest::RemoteDelete {
        recipient: chat.id(),
        is_group: chat == Chat::Group,
        target_timestamp: at,
    };
    for request in [edit, delete] {
        rig.request(request).await;
    }
    let to = if chat == With(Me) { Me } else { Alice };
    assert_eq!(rig.got(to).len(), 3);
    assert_eq!(copies(&rig.dir), 0);
    assert!(!is_on_disk(&rig.dir, SECRET));
}

#[derive(Debug, Clone, Copy)]
enum End {
    Expired,
    DeletedHere,
    DeletedBySender,
    DeletedByAdmin,
    DeletedForMe,
    ChatDeletedHere,
    ChatDeletedOnPhone,
}

fn addressable(who: Who, at: u64) -> proto::AddressableMessage {
    proto::AddressableMessage {
        author: Some(Author::AuthorServiceIdBinary(who.bytes())),
        sent_timestamp: Some(at),
    }
}

/// The message that `from` sent to `chat` at `at` goes.
async fn end_message(rig: &mut Rig, how: End, from: Who, chat: Chat, at: u64) {
    let id = chat.id();
    let conversation = Some(proto::ConversationIdentifier {
        identifier: Some(match chat {
            With(who) => Identifier::ThreadServiceIdBinary(who.bytes()),
            Chat::Group => Identifier::ThreadGroupId(group_identifier(&id).unwrap()),
        }),
    });
    let on_phone = |delete: DeleteForMe| {
        let item = received(Me, now(), proto::SyncMessage::from(delete));
        (With(Me), item)
    };
    let (chat, item) = match how {
        End::Expired => {
            rig.app.db.backdate_expiration(&id, at as i64).unwrap();
            let messages = &mut rig.app.store.conversations.get_mut(&id).unwrap().messages;
            for m in messages {
                m.expiration_start_ms = 1;
            }
            assert!(rig.app.sweep_expired_messages());
            return;
        }
        End::DeletedHere => {
            let author = match from {
                Me => RowAuthor::Me,
                _ => RowAuthor::Ids(vec![from.key().into()]),
            };
            let at = at as i64;
            crate::handlers::keys::delete_message_locally(&mut rig.app, &id, at, &author);
            return;
        }
        End::ChatDeletedHere => {
            rig.app.active_conversation = Some(id);
            rig.app.delete_active_conversation();
            return;
        }
        End::DeletedBySender => (chat, item(from, chat, now(), delete_message(at, now()))),
        End::DeletedByAdmin => {
            rig.directory = Store::with_admins(&[Alice]);
            (chat, item(Alice, chat, now(), admin_delete(from, at).0))
        }
        End::DeletedForMe => on_phone(DeleteForMe {
            message_deletes: vec![MessageDeletes {
                conversation,
                messages: vec![addressable(from, at)],
            }],
            ..Default::default()
        }),
        End::ChatDeletedOnPhone => on_phone(DeleteForMe {
            conversation_deletes: vec![ConversationDelete {
                conversation,
                most_recent_messages: vec![addressable(from, at)],
                is_full_delete: Some(true),
                ..Default::default()
            }],
            ..Default::default()
        }),
    };
    rig.arrive(chat, &item).await;
}

/// Its photo is still missing, so presage has a copy until then.
#[rstest]
#[tokio::test]
async fn a_message_that_is_gone_takes_its_copy_with_it(
    #[values(
        End::Expired,
        End::DeletedHere,
        End::DeletedBySender,
        End::DeletedByAdmin,
        End::DeletedForMe,
        End::ChatDeletedHere,
        End::ChatDeletedOnPhone
    )]
    how: End,
    #[values((Carol, Chat::Group), (Me, With(Carol)))] sent: (Who, Chat),
) {
    let (from, chat) = sent;
    if matches!(how, End::DeletedByAdmin) && chat != Chat::Group {
        return;
    }
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Offline);
        let at = now();
        let mut photo = message(Some(SECRET), vec![photo()]);
        photo.expire_timer = Some(60);
        rig.arrive(chat, &item(from, chat, at, photo)).await;
        rig.until(|rig| rig.waiting() == 1).await;
        settle(&mut rig).await;
        assert_eq!(copies(&rig.dir), 1);
        assert!(is_on_disk(&rig.dir, SECRET));

        end_message(&mut rig, how, from, chat, at).await;
        rig.until(|rig| copies(&rig.dir) == 0).await;
        assert!(!is_on_disk(&rig.dir, SECRET));
        assert_eq!(rig.waiting(), 0);
        assert!(!rig.bodies().contains(&SECRET.to_string()));
    })
    .await;
}

/// Long enough for the cleaner to have been round.
async fn settle(rig: &mut Rig) {
    for _ in 0..30 {
        rig.idle().await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

#[derive(Debug, Clone, Copy)]
enum Fetched {
    Here,
    NotFound,
    Damaged,
}

/// Also if the app hasn't seen the message yet: then only the journal knows
/// that its file is missing.
#[rstest]
#[tokio::test]
async fn a_copy_stays_until_its_files_are_settled(
    #[values(Fetched::Here, Fetched::NotFound, Fetched::Damaged)] how: Fetched,
    #[values(false, true)] is_seen: bool,
) {
    local(async {
        let mut rig = Rig::new().await;
        serve("a", File::Offline);
        serve("b", File::Offline);
        let files = vec![
            file("a", "a.jpg", "image/jpeg"),
            file("b", "b.jpg", "image/jpeg"),
        ];
        let sent = item(Carol, Chat::Group, now(), message(Some(SECRET), files));
        rig.arrive(Chat::Group, &sent).await;
        if is_seen {
            rig.until(|rig| rig.waiting() == 2).await;
            settle(&mut rig).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        }
        assert_eq!(copies(&rig.dir), 1);
        let mut rig = rig.restart().await;
        rig.queue_empty().await;
        settle(&mut rig).await;
        assert_eq!(rig.waiting(), 2);
        assert_eq!(copies(&rig.dir), 1);

        // One of two is here: the other one still needs the copy.
        serve("a", File::Bytes(PHOTO.to_vec()));
        rig.app.db.retry_missing_files().unwrap();
        rig.until(|rig| rig.waiting() == 1).await;
        settle(&mut rig).await;
        assert_eq!(copies(&rig.dir), 1);

        serve(
            "b",
            match how {
                Fetched::Here => File::Bytes(b"b".to_vec()),
                Fetched::NotFound => File::Status(404),
                Fetched::Damaged => File::BadDigest,
            },
        );
        let mut rig = rig.restart().await;
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0).await;
        rig.until(|rig| copies(&rig.dir) == 0).await;
        assert!(!is_on_disk(&rig.dir, SECRET));
        let b = match how {
            Fetched::Here => rig.shown("b.jpg").0,
            Fetched::NotFound => "[image: b.jpg - no longer available]".into(),
            Fetched::Damaged => "[image: b.jpg - damaged]".into(),
        };
        let bodies = [SECRET.to_string(), rig.shown("a.jpg").0, b];
        assert_eq!(rig.bodies(), bodies);
    })
    .await;
}

/// The server delivers it again when it didn't get our ack.
#[tokio::test]
async fn a_second_delivery_leaves_no_copy() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let sent = item(Alice, With(Alice), now(), message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0 && !rig.bodies().is_empty())
            .await;
        rig.arrive(With(Alice), &sent).await;
        rig.until(|rig| copies(&rig.dir) == 0).await;
        assert_eq!(rig.rows(), [rig.shown("photo.jpg")]);
    })
    .await;
}

/// presage has told the server that it is here, and siggy was killed.
#[tokio::test]
async fn what_siggy_did_not_get_to_is_there_after_a_restart() {
    local(async {
        for (from, chat) in SENT {
            let rig = Rig::new().await;
            let first = item(from, chat, now(), says("first"));
            let mut second = message(Some(SECRET), vec![photo()]);
            second.expire_timer = Some(60);
            let second = item(from, chat, now() + 1, second);
            // Two, if the journal couldn't be written the time before.
            rig.presage_saves(chat, &first).await;
            rig.presage_saves(chat, &second).await;
            serve("photo-cdn", File::Bytes(PHOTO.to_vec()));

            let mut rig = rig.restart().await;
            rig.queue_empty().await;
            rig.until(|rig| copies(&rig.dir) == 0).await;
            let photo = rig.shown("photo.jpg").0;
            let bodies = ["first", SECRET, &photo];
            assert_eq!(rig.bodies(), bodies, "{from:?} in {chat:?}");
            let rows = &rig.app.store.conversations[&chat.id()].messages;
            assert_eq!(rows[0].is_outgoing(), from == Me);
            assert_eq!(rows[1].expires_in_seconds, 60);
            let rig = rig.restart().await;
            assert_eq!(rig.bodies(), bodies);
        }
    })
    .await;
}

/// siggy was killed after it had stored the message.
#[rstest]
#[tokio::test]
async fn a_copy_that_was_left_behind_goes_at_the_next_start(#[values(false, true)] is_seen: bool) {
    local(async {
        let mut rig = Rig::new().await;
        let sent = item(Alice, With(Alice), now(), says(SECRET));
        rig.presage_saves(With(Alice), &sent).await;
        let journal = JournalWriter::open(&rig.dir.join("siggy.db")).unwrap();
        rig.map_with(&sent, Some(&journal), None).await;
        if is_seen {
            rig.until(|rig| !rig.bodies().is_empty()).await;
        }
        assert_eq!(copies(&rig.dir), 1);
        let mut rig = rig.restart().await;
        rig.until(|rig| copies(&rig.dir) == 0).await;
        settle(&mut rig).await;
        assert_eq!(rig.bodies(), [SECRET]);
        assert_eq!(rig.restart().await.bodies(), [SECRET]);
    })
    .await;
}

/// The disk is full, say. The app shows the message, but it may not have
/// stored it.
#[tokio::test]
async fn a_message_that_could_not_be_journaled_keeps_its_copy() {
    local(async {
        let rig = Rig::new().await;
        let siggy = rusqlite::Connection::open(rig.dir.join("siggy.db")).unwrap();
        let rename = |from, to| {
            let sql = format!("ALTER TABLE {from} RENAME TO {to}");
            siggy.execute_batch(&sql).unwrap();
        };
        rename("native_journal", "away");
        let sent = item(Alice, With(Alice), now(), says(SECRET));
        rig.arrive(With(Alice), &sent).await;
        assert_eq!(copies(&rig.dir), 1);
        rename("away", "native_journal");
        let mut rig = rig.restart().await;
        rig.until(|rig| rig.bodies() == [SECRET]).await;
        assert_eq!(copies(&rig.dir), 0);
    })
    .await;
}

/// With siggy.db in memory nothing may stay on disk either. What a siggy
/// before left is for the next one that can store it.
#[tokio::test]
async fn incognito_leaves_no_copy_and_takes_none() {
    local(async {
        let rig = Rig::new().await;
        let before = item(Alice, With(Alice), now(), says("before"));
        rig.presage_saves(With(Alice), &before).await;
        rig.recover_with(None).await;
        assert_eq!(copies(&rig.dir), 1);
        let sent = item(Alice, With(Alice), now() + 1, says(SECRET));
        rig.presage_saves(With(Alice), &sent).await;
        let store = rig.store().await;
        rig.map_with(&sent, None, Some(&store)).await;
        assert!(!is_on_disk(&rig.dir, SECRET));
        assert_eq!(copies(&rig.dir), 1);
        drop(store);
        let mut rig = rig.restart().await;
        rig.until(|rig| rig.bodies() == ["before"]).await;
    })
    .await;
}

/// Each names a message that presage has no copy of any more.
#[tokio::test]
async fn what_names_an_older_message_still_works() {
    local(async {
        let chat = With(Carol);
        let mut rig = Rig::new().await;
        let at = now() - 1000;
        rig.arrive(chat, &item(Carol, chat, at, says("frist")))
            .await;
        let question = poll("where?", &["mill", "barn"], false).0;
        rig.arrive(chat, &item(Carol, chat, at + 1, question)).await;
        rig.arrive(chat, &item(Carol, chat, at + 2, says("oops")))
            .await;
        rig.until(|rig| rig.bodies().len() == 3).await;
        assert_eq!(copies(&rig.dir), 0);

        let mut edited = says("first");
        edited.timestamp = Some(at + 3);
        let edit = received(Carol, at + 3, edit_message(at, edited));
        let carol = service_id(Carol).raw_uuid();
        let reaction = reaction_message("👍", false, carol, at, at + 4);
        let mut reply = says("yes");
        reply.quote = Some(proto::data_message::Quote {
            id: Some(at),
            author_aci_binary: Some(Carol.bytes()),
            text: Some("first".into()),
            ..Default::default()
        });
        for item in [
            edit,
            item(Me, chat, at + 4, reaction),
            item(Me, chat, at + 5, reply),
            item(Me, chat, at + 6, vote(Carol, at + 1, &[1], 1).0),
            item(Carol, chat, at + 7, delete_message(at + 2, at + 7)),
        ] {
            rig.arrive(chat, &item).await;
        }
        rig.until(|rig| rig.bodies().last().is_some_and(|b| b == "yes"))
            .await;
        settle(&mut rig).await;
        for _ in 0..2 {
            let rows = &rig.app.store.conversations[&chat.id()].messages;
            assert_eq!(rows[0].body, "first");
            assert!(rows[0].is_edited);
            assert_eq!(rows[0].reactions.len(), 1);
            assert_eq!(rows[1].poll_votes.len(), 1);
            assert!(rows[2].is_deleted);
            assert_eq!(rows[3].quote.as_ref().unwrap().timestamp_ms, at as i64);
            assert_eq!(copies(&rig.dir), 0);
            rig = rig.restart().await;
        }
    })
    .await;
}

/// presage would delete Carol's copy on anyone's word, and siggy doesn't
/// delete her message then.
#[tokio::test]
async fn someone_elses_delete_does_not_take_a_file() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Offline);
        let at = now();
        let sent = item(Carol, Chat::Group, at, message(None, vec![photo()]));
        rig.arrive(Chat::Group, &sent).await;
        rig.until(|rig| rig.waiting() == 1).await;
        let store = rig.store().await;
        let found = store.message(&thread(Chat::Group), at).await.unwrap();
        assert!(found.is_none());
        let carol = service_id(Carol);
        let found = store.thread_for_sender_and_timestamp(&carol, at).await;
        assert!(found.unwrap().is_none());

        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0).await;
        assert_eq!(rig.rows(), [rig.shown("photo.jpg")]);
    })
    .await;
}

/// A store as siggy left it before #1059: everything is still there, also
/// from people and groups that are in no list any more.
#[tokio::test]
async fn an_old_store_is_cleaned_while_messages_arrive() {
    const OLD: i64 = 10_000;
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Offline);
        let at = now() - 1000;
        let waiting = item(Alice, With(Alice), at, message(None, vec![photo()]));
        rig.arrive(With(Alice), &waiting).await;
        rig.until(|rig| rig.waiting() == 1).await;
        let dir = rig.stop().await;
        let store = store_db(&dir);
        store
            .execute_batch(&format!(
                "BEGIN;
                 INSERT INTO threads (id, recipient_id) VALUES (101, x'{}'), (102, x'{}');
                 INSERT INTO threads (id, group_master_key) VALUES (103, x'{}'), (104, x'{}');
                 WITH RECURSIVE n(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM n WHERE n < {OLD})
                 INSERT INTO thread_messages
                     SELECT n, 101 + n % 4, '{}', 1, '{}', 0, 0, '{SECRET} ' || n, 0, NULL, NULL
                     FROM n;
                 COMMIT;",
                "0a".repeat(16),
                "0b".repeat(16),
                "07".repeat(32),
                "0c".repeat(32),
                Alice.aci(),
                Me.aci(),
            ))
            .unwrap();
        drop(store);
        assert!(is_on_disk(&dir, SECRET));
        assert_eq!(copies(&dir), OLD + 1);

        let mut rig = Rig::start(dir).await;
        rig.arrive(With(Carol), &item(Carol, With(Carol), now(), says("hi")))
            .await;
        rig.until(|rig| rig.bodies().contains(&"hi".to_string()))
            .await;
        assert!(copies(&rig.dir) > OLD / 2, "it came in between");
        rig.until(|rig| copies(&rig.dir) == 1).await;
        settle(&mut rig).await;
        assert!(!is_on_disk(&rig.dir, SECRET));

        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0).await;
        assert!(rig.rows().contains(&rig.shown("photo.jpg")));
        rig.until(|rig| copies(&rig.dir) == 0).await;
        assert!(!server(|s| s.asked.is_empty()));
    })
    .await;
}
