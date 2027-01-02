//! Files that aren't here yet (#1058): whatever stops siggy while one loads,
//! it is there after the next start, once.
//!
//! What a phone sends goes through presage's store, the journal, the app and
//! siggy.db, as it does in siggy. Only the download itself is
//! [`fake_wire`](super::fake_wire)'s.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use presage::libsignal_service::proto;
use presage::libsignal_service::proto::attachment_pointer::AttachmentIdentifier;
use presage::model::messages::Received;
use presage::store::{ContentsStore as _, Thread};
use presage_store_sqlite::SqliteStore;
use rstest::rstest;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, LocalSet};

use super::NativeBackend;
use super::action_tests::linked_store;
use super::attachments::{run_file_loop, temp_file};
use super::copies::run_cleaner;
use super::fake_wire::{File, server};
use super::guarded_store::{GuardedStore, Use};
use super::identities::Identities;
use super::journal::JournalWriter;
use super::receive_parity_tests::Chat::{self, With};
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use super::receive_parity_tests::{MASTER_KEY, Store, item, send_directory};
use super::supervisor::{
    EngineEvent, EngineStatus, ItemSinks, ReceiveEngine, load_resolver, process_item, recover,
};
use crate::app::App;
use crate::backend::Backend as _;
use crate::db::Database;
use crate::signal::types::SignalEvent;

const KEY: [u8; 64] = [0xC7; 64];
const DIGEST: [u8; 32] = [0xD9; 32];
pub(super) const PHOTO: &[u8] = b"the photo";

pub(super) fn now() -> u64 {
    chrono::Utc::now().timestamp_millis() as u64 - 5000
}

/// A file as the sender's phone describes it. The server knows it by `cdn`.
pub(super) fn file(cdn: &str, name: &str, content_type: &str) -> proto::AttachmentPointer {
    proto::AttachmentPointer {
        content_type: Some(content_type.into()),
        file_name: Some(name.into()),
        key: Some(KEY.to_vec()),
        digest: Some(DIGEST.to_vec()),
        size: Some(9),
        attachment_identifier: Some(AttachmentIdentifier::CdnKey(cdn.into())),
        ..Default::default()
    }
}

pub(super) fn photo() -> proto::AttachmentPointer {
    file("photo-cdn", "photo.jpg", "image/jpeg")
}

pub(super) fn message(
    body: Option<&str>,
    files: Vec<proto::AttachmentPointer>,
) -> proto::DataMessage {
    proto::DataMessage {
        body: body.map(Into::into),
        attachments: files,
        ..Default::default()
    }
}

pub(super) fn serve(cdn: &str, answer: File) {
    server(|s| s.files.insert(cdn.into(), answer));
}

fn asked() -> Vec<String> {
    server(|s| s.asked.clone())
}

pub(super) fn thread(chat: Chat) -> Thread {
    match chat {
        With(who) => Thread::Contact(super::receive_parity_tests::service_id(who)),
        Chat::Group => Thread::Group(MASTER_KEY),
    }
}

/// A row as the user sees it: what it says, and its picture.
type Row = (String, Option<String>);

pub(super) struct Rig {
    pub(super) dir: PathBuf,
    pub(super) app: App,
    backend: NativeBackend,
    events: mpsc::UnboundedSender<EngineEvent>,
    status: watch::Sender<EngineStatus>,
    /// The engine's loops for files and for presage's copies.
    loops: Vec<JoinHandle<()>>,
    /// Who is an admin.
    pub(super) directory: Store,
    pub(super) blocked: HashSet<String>,
}

fn downloads(dir: &Path) -> PathBuf {
    dir.join("downloads")
}

impl Rig {
    pub(super) async fn new() -> Self {
        let dir = crate::test_support::test_tempdir();
        linked_store(&dir).await;
        Self::start(dir).await
    }

    pub(super) async fn start(dir: PathBuf) -> Self {
        let siggy_db = dir.join("siggy.db");
        let db = Database::open(&siggy_db).unwrap();
        let mut app = App::new(Me.key().to_string(), db, &dir.join("config.toml"));
        app.media.download_dir = downloads(&dir);
        app.load_from_db().unwrap();
        send_directory(&mut app);
        super::replay_journal(&mut app);
        let (events, event_rx) = mpsc::unbounded_channel();
        let (status, status_rx) = watch::channel(EngineStatus::Connected);
        let mut engine = ReceiveEngine::for_test(event_rx, status_rx, mpsc::unbounded_channel().0);
        let (wanted, wanted_rx) = mpsc::unbounded_channel();
        engine.files = wanted;
        let store = dir.join("store.sqlite");
        let cleaner = tokio::task::spawn_local(run_cleaner(store.clone(), siggy_db));
        let files = tokio::task::spawn_local(run_file_loop(
            store.clone(),
            downloads(&dir),
            wanted_rx,
            events.clone(),
            Arc::new(Identities::open(&store)),
        ));
        let mut backend = NativeBackend::new();
        backend.engine = Some(engine);
        super::apply_status(&mut app, &EngineStatus::Connected);
        let rig = Self {
            dir,
            app,
            backend,
            events,
            status,
            loops: vec![cleaner, files],
            directory: Store::default(),
            blocked: HashSet::new(),
        };
        rig.recover().await;
        rig
    }

    /// A session of the engine starts.
    pub(super) async fn recover(&self) {
        let journal = JournalWriter::open(&self.dir.join("siggy.db")).unwrap();
        self.recover_with(Some(&journal)).await;
    }

    pub(super) async fn recover_with(&self, journal: Option<&JournalWriter>) {
        let store = self.store().await;
        let own = (Me.aci(), Me.number().unwrap());
        let mut resolver = load_resolver(&store, own.0, own.1).await;
        let sinks = ItemSinks {
            journal,
            events: &self.events,
            copies: Some(&store),
        };
        let (_blocked, blocked) = watch::channel(self.blocked.clone());
        let recovered = recover(own.0, &mut resolver, &blocked, &sinks, async |_, _| {});
        assert!(recovered.await.is_ok());
    }

    /// Killed, and started again.
    pub(super) async fn restart(self) -> Self {
        let dir = self.stop().await;
        Self::start(dir).await
    }

    /// Killed. Returns where its files are.
    pub(super) async fn stop(self) -> PathBuf {
        for task in self.loops {
            task.abort();
            let _ = task.await;
        }
        let dir = self.dir.clone();
        drop((self.app, self.backend, self.events, self.status));
        let store = dir.join("store.sqlite");
        crate::instance_lock::release_for_process(&super::store::lock_file_for(&store));
        dir
    }

    /// The store as the engine that receives has it.
    pub(super) async fn store(&self) -> GuardedStore {
        let path = self.dir.join("store.sqlite");
        let identities = Arc::new(Identities::open(&path));
        let store = GuardedStore::open(path.to_str().unwrap(), identities, Use::Receiving);
        store.await.unwrap()
    }

    /// `item` arrives: presage stores it, and the engine hands it over.
    pub(super) async fn arrive(&self, chat: Chat, item: &Received) {
        self.presage_saves(chat, item).await;
        self.map(item).await;
    }

    pub(super) async fn presage_saves(&self, chat: Chat, item: &Received) {
        let Received::Content(content) = item else {
            panic!("no message");
        };
        let (store, chat) = (self.store().await, thread(chat));
        let saved = store.save_message(&chat, (**content).clone());
        saved.await.unwrap();
    }

    pub(super) async fn map(&self, item: &Received) {
        let journal = JournalWriter::open(&self.dir.join("siggy.db")).unwrap();
        let store = self.store().await;
        self.map_with(item, Some(&journal), Some(&store)).await;
    }

    pub(super) async fn map_with(
        &self,
        item: &Received,
        journal: Option<&JournalWriter>,
        copies: Option<&SqliteStore>,
    ) {
        let sinks = ItemSinks {
            journal,
            events: &self.events,
            copies,
        };
        let (_blocked, blocked) = watch::channel(self.blocked.clone());
        let directory = &self.directory;
        let done = process_item(item, Me.aci(), directory, &blocked, &sinks, async |_| {});
        assert!(done.await.is_ok());
    }

    pub(super) async fn queue_empty(&self) {
        self.map(&Received::QueueEmpty).await;
    }

    /// siggy runs until `done`.
    pub(super) async fn until(&mut self, done: impl Fn(&Self) -> bool) {
        for _ in 0..2000 {
            self.backend.files.looked = None;
            self.backend.drain_events(&mut self.app);
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("still waiting: {:?}, asked {:?}", self.rows(), asked());
    }

    /// siggy runs until it has nothing to fetch for now.
    pub(super) async fn idle(&mut self) {
        self.until(|rig| !rig.backend.files.fetching).await;
    }

    pub(super) fn rows(&self) -> Vec<Row> {
        let mut chats: Vec<_> = self.app.store.conversations.iter().collect();
        chats.sort_by_key(|(id, _)| id.to_string());
        let rows = chats.into_iter().flat_map(|(_, chat)| &chat.messages);
        rows.map(|m| (m.body.clone(), m.image_path.clone()))
            .collect()
    }

    pub(super) fn bodies(&self) -> Vec<String> {
        self.rows().into_iter().map(|(body, _)| body).collect()
    }

    /// What the download directory has, by name.
    fn saved(&self) -> Vec<(String, Vec<u8>)> {
        let dir = std::fs::read_dir(downloads(&self.dir));
        let files = dir.into_iter().flatten().map(|f| f.unwrap());
        let mut saved: Vec<_> = files
            .map(|f| {
                let name = f.file_name().into_string().unwrap();
                (name, std::fs::read(f.path()).unwrap())
            })
            .collect();
        saved.sort();
        saved
    }

    /// How many files siggy still waits for.
    pub(super) fn waiting(&self) -> i64 {
        self.count("missing_files")
    }

    fn count(&self, table: &str) -> i64 {
        let db = rusqlite::Connection::open(self.dir.join("siggy.db")).unwrap();
        let sql = format!("SELECT COUNT(*) FROM {table}");
        db.query_row(&sql, [], |row| row.get(0)).unwrap()
    }

    fn link(&self, name: &str) -> String {
        let path = downloads(&self.dir).join(name);
        path.to_str().unwrap().to_string()
    }

    /// The row of a picture that is here.
    pub(super) fn shown(&self, name: &str) -> Row {
        let path = self.link(name);
        let uri = crate::handlers::signal::path_to_file_uri(&path);
        (format!("[image: {name}]({uri})"), Some(path))
    }
}

/// Run a test that has a file loop. In debug builds the futures of the store
/// are too big for the stack of a test.
pub(super) async fn local(test: impl Future<Output = ()>) {
    LocalSet::new().run_until(Box::pin(test)).await;
}

#[derive(Debug, Clone, Copy)]
enum Stop {
    /// Before the app has even seen the message.
    KilledAtOnce,
    Killed,
    Closed,
    Offline,
    ServerError,
}

/// Every chat and sender: the store finds a message by who sent it.
#[rstest]
#[tokio::test]
async fn a_file_that_was_loading_is_there_after_a_restart(
    #[values(
        Stop::KilledAtOnce,
        Stop::Killed,
        Stop::Closed,
        Stop::Offline,
        Stop::ServerError
    )]
    stop: Stop,
    #[values(
        (Alice, With(Alice)),
        (Carol, Chat::Group),
        (Me, With(Carol)),
        (Me, With(Me)),
        (Me, Chat::Group)
    )]
    sent: (Who, Chat),
) {
    local(async {
        let (from, chat) = sent;
        let mut rig = Rig::new().await;
        serve(
            "photo-cdn",
            match stop {
                Stop::Offline => File::Offline,
                Stop::ServerError => File::Status(503),
                _ => File::Loading,
            },
        );
        let sent = item(from, chat, now(), message(None, vec![photo()]));
        rig.arrive(chat, &sent).await;
        rig.queue_empty().await;
        if !matches!(stop, Stop::KilledAtOnce) {
            rig.until(|_| asked().len() == 1).await;
            if matches!(stop, Stop::Offline | Stop::ServerError) {
                rig.idle().await;
                // It isn't asked for again at once.
                rig.idle().await;
                assert_eq!(asked().len(), 1);
            }
            assert_eq!(rig.rows(), [("[image: photo.jpg]".into(), None)]);
            assert_eq!(rig.waiting(), 1);
        }
        if matches!(stop, Stop::Closed) {
            // The app is gone first, and then the engine.
            rig.backend.engine = None;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(rig.saved(), []);

        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let mut rig = rig.restart().await;
        assert_eq!(rig.bodies(), ["[image: photo.jpg]"]);
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0).await;
        let shown = [rig.shown("photo.jpg")];
        assert_eq!(rig.rows(), shown);
        assert_eq!(rig.saved(), [("photo.jpg".into(), PHOTO.to_vec())]);

        let fetched = asked().len();
        let mut rig = rig.restart().await;
        rig.queue_empty().await;
        rig.idle().await;
        assert_eq!(rig.rows(), shown, "as before the restart");
        assert_eq!(asked().len(), fetched);
        assert_eq!(rig.saved().len(), 1);
    })
    .await;
}

/// It comes without a restart too, and the picture is drawn then.
#[tokio::test]
async fn a_failed_download_is_tried_again_when_it_is_due() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Offline);
        let sent = item(Alice, With(Alice), now(), message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| asked().len() == 1 && !rig.backend.files.fetching)
            .await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        rig.app.db.retry_missing_files().unwrap();
        rig.app.image.scan_signature = Some(Default::default());
        rig.until(|rig| rig.waiting() == 0).await;
        assert_eq!(rig.rows(), [rig.shown("photo.jpg")]);
        assert!(rig.app.image.scan_signature.is_none());
    })
    .await;
}

/// Files would hold up the messages that wait on the server.
#[tokio::test]
async fn files_are_fetched_once_the_waiting_messages_are_in() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Loading);
        let sent = item(Alice, With(Alice), now(), message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        rig.idle().await;
        assert_eq!(asked(), [""; 0]);
        rig.queue_empty().await;
        rig.until(|_| asked().len() == 1).await;
        // A message that comes meanwhile doesn't wait for the file.
        let next = item(Alice, With(Alice), now() + 1, message(Some("hi"), vec![]));
        rig.arrive(With(Alice), &next).await;
        rig.until(|rig| rig.bodies() == ["[image: photo.jpg]", "hi"])
            .await;
        assert_eq!(asked().len(), 1);
    })
    .await;
}

/// One file at a time, so that none is fetched for a message that is deleted
/// before its turn.
#[tokio::test]
async fn the_next_file_is_asked_for_when_the_last_one_is_done() {
    local(async {
        let mut rig = Rig::new().await;
        serve("a", File::Loading);
        serve("b", File::Loading);
        let files = vec![
            file("a", "a.jpg", "image/jpeg"),
            file("b", "b.jpg", "image/jpeg"),
        ];
        let sent = item(Alice, With(Alice), now(), message(None, files));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|_| asked().len() == 1).await;
        rig.backend.files.looked = None;
        rig.backend.drain_events(&mut rig.app);
        assert_eq!(rig.count("missing_files WHERE attempts > 0"), 1);
        assert_eq!(rig.waiting(), 2);
    })
    .await;
}

#[rstest]
#[case::not_found(Some(File::Status(404)), 0, "no longer available", 1)]
#[case::bad_digest(Some(File::BadDigest), 0, "damaged", 1)]
#[case::too_old(None, 46, "no longer available", 0)]
#[tokio::test]
async fn siggy_says_so_when_it_stops_trying(
    #[case] answer: Option<File>,
    #[case] days: u64,
    #[case] reason: &str,
    #[case] attempts: usize,
) {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", answer.unwrap_or(File::Bytes(PHOTO.to_vec())));
        let at = now() - days * 24 * 60 * 60 * 1000;
        let sent = item(Alice, With(Alice), at, message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty() && rig.waiting() == 0)
            .await;
        let says = [(format!("[image: photo.jpg - {reason}]"), None)];
        assert_eq!(rig.rows(), says);
        let mut rig = rig.restart().await;
        rig.queue_empty().await;
        rig.idle().await;
        assert_eq!(rig.rows(), says);
        assert_eq!(asked().len(), attempts);
        assert_eq!(rig.saved(), []);
    })
    .await;
}

/// presage only logs it when it can't save a message. Someone else's at the
/// same time isn't taken for it.
#[tokio::test]
async fn a_message_that_presage_does_not_have_ends_the_attempts() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let at = now();
        for (who, body) in [(Alice, "hers"), (Carol, "other")] {
            let sent = message(Some(body), vec![photo()]);
            let sent = item(who, Chat::Group, at, sent);
            match who {
                Carol => rig.arrive(Chat::Group, &sent).await,
                _ => rig.map(&sent).await,
            }
        }
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty() && rig.waiting() == 0)
            .await;
        let gone = "[image: photo.jpg - no longer available]";
        let photo = rig.shown("photo.jpg").0;
        assert_eq!(rig.bodies(), ["hers", gone, "other", &photo]);
        assert_eq!(asked().len(), 1);
    })
    .await;
}

#[derive(Debug, Clone, Copy)]
enum End {
    Expired,
    DeletedBySender,
    ChatDeleted,
}

fn end_message(rig: &mut Rig, how: End, at: i64) {
    let chat = Alice.key().to_string();
    match how {
        End::Expired => {
            rig.app.db.backdate_expiration(&chat, at).unwrap();
            for m in &mut rig.app.store.conversations.get_mut(&chat).unwrap().messages {
                m.expiration_start_ms = 1;
            }
            rig.app.sweep_expired_messages();
        }
        End::DeletedBySender => rig
            .app
            .handle_signal_event(SignalEvent::RemoteDeleteReceived {
                conv_id: chat.clone(),
                sender: chat,
                target_timestamp: at,
            }),
        End::ChatDeleted => rig.app.db.delete_conversation(&chat).unwrap(),
    }
}

/// While the file is waited for, and while it is on its way.
#[rstest]
#[tokio::test]
async fn nothing_is_fetched_for_a_message_that_is_gone(
    #[values(End::Expired, End::DeletedBySender, End::ChatDeleted)] how: End,
    #[values(false, true)] is_loading: bool,
) {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Offline);
        let at = now();
        let mut sent = message(None, vec![photo()]);
        sent.expire_timer = Some(60);
        let sent = item(Alice, With(Alice), at, sent);
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| asked().len() == 1 && !rig.backend.files.fetching)
            .await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        if is_loading {
            rig.app.db.retry_missing_files().unwrap();
            rig.backend.files.looked = None;
            rig.backend.drain_events(&mut rig.app);
            assert!(rig.backend.files.fetching);
        }
        end_message(&mut rig, how, at as i64);
        assert_eq!(rig.waiting(), 0);
        rig.app.db.retry_missing_files().unwrap();
        rig.idle().await;
        assert_eq!(rig.saved(), []);
        // Without presage's copy a file that was asked for isn't fetched.
        let asked = asked().len();
        assert!(asked == 1 || is_loading && asked == 2, "{asked}");
        assert_eq!(rig.count("attachment_files"), 0);
    })
    .await;
}

/// Its chat isn't loaded, so its row is still there.
#[tokio::test]
async fn nothing_is_fetched_for_an_expired_message_that_is_not_swept_yet() {
    local(async {
        let mut rig = Rig::new().await;
        let at = now();
        let mut sent = message(None, vec![photo()]);
        sent.expire_timer = Some(60);
        let sent = item(Alice, With(Alice), at, sent);
        rig.arrive(With(Alice), &sent).await;
        rig.idle().await;
        let db = &rig.app.db;
        db.backdate_expiration(Alice.key(), at as i64).unwrap();
        rig.queue_empty().await;
        rig.idle().await;
        assert_eq!(asked(), [""; 0]);
        assert_eq!(rig.waiting(), 1);
    })
    .await;
}

/// The expiry deletes the file whether it came before or after the restart,
/// and never one that was there before.
#[rstest]
#[tokio::test]
async fn an_expired_message_takes_its_file_with_it_after_a_restart(
    #[values(false, true)] was_there: bool,
) {
    local(async {
        let mut rig = Rig::new().await;
        if was_there {
            std::fs::create_dir(downloads(&rig.dir)).unwrap();
            std::fs::write(rig.link("photo.jpg"), PHOTO).unwrap();
        }
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let at = now();
        let mut sent = message(None, vec![photo()]);
        sent.expire_timer = Some(60);
        let sent = item(Alice, With(Alice), at, sent);
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty() && rig.waiting() == 0)
            .await;
        assert_eq!(rig.saved().len(), 1);
        let db = &rig.app.db;
        db.backdate_expiration(Alice.key(), at as i64).unwrap();
        let rig = rig.restart().await;
        assert_eq!(rig.rows(), []);
        assert_eq!(rig.saved().len(), usize::from(was_there));
    })
    .await;
}

/// Each row gets its own file, also when one of them can't be had.
#[tokio::test]
async fn files_of_one_message_go_to_their_own_rows() {
    local(async {
        let mut rig = Rig::new().await;
        serve("a", File::Loading);
        serve("c", File::Bytes(b"c".to_vec()));
        let files = vec![
            // A phone puts the whole of a long text first. siggy has it.
            file("text", "long.txt", "text/x-signal-plain"),
            file("a", "a.jpg", "image/jpeg"),
            file("b", "b.jpg", "image/jpeg"),
            file("c", "c.pdf", "application/pdf"),
        ];
        let sent = message(Some("caption"), files);
        let sent = item(Alice, With(Alice), now(), sent);
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 1).await;
        let pdf = crate::handlers::signal::path_to_file_uri(&rig.link("c.pdf"));
        let pdf = format!("[attachment: c.pdf]({pdf})");
        let gone = "[image: b.jpg - no longer available]";
        assert_eq!(rig.bodies(), ["caption", "[image: a.jpg]", gone, &pdf]);

        serve("a", File::Bytes(b"a".to_vec()));
        let mut rig = rig.restart().await;
        rig.queue_empty().await;
        rig.until(|rig| rig.waiting() == 0).await;
        let (a, path) = rig.shown("a.jpg");
        let rows = [
            ("caption".into(), None),
            (a, path),
            (gone.into(), None),
            (pdf, None),
        ];
        assert_eq!(rig.rows(), rows);
        let saved = [
            ("a.jpg".into(), b"a".to_vec()),
            ("c.pdf".into(), b"c".to_vec()),
        ];
        assert_eq!(rig.saved(), saved);
        assert!(!asked().contains(&"text".to_string()));
        let rig = rig.restart().await;
        assert_eq!(rig.rows(), rows);
    })
    .await;
}

#[rstest]
#[case::climbs("../../.bashrc")]
#[case::windows("..\\..\\start.bat")]
#[case::absolute("/etc/passwd")]
#[tokio::test]
async fn a_hostile_name_stays_in_the_directory(#[case] name: &str) {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let files = vec![file("photo-cdn", name, "image/jpeg")];
        let sent = item(Alice, With(Alice), now(), message(None, files));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty() && rig.waiting() == 0)
            .await;
        let [(saved, bytes)] = &rig.saved()[..] else {
            panic!("{:?}", rig.saved());
        };
        assert_eq!(bytes, PHOTO);
        assert!(
            !saved.contains("..") && !saved.contains(['/', '\\']),
            "{saved}"
        );
    })
    .await;
}

#[tokio::test]
async fn another_file_with_the_name_is_left_alone() {
    local(async {
        let mut rig = Rig::new().await;
        std::fs::create_dir(downloads(&rig.dir)).unwrap();
        std::fs::write(rig.link("photo.jpg"), b"the user's").unwrap();
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let sent = item(Alice, With(Alice), now(), message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty() && rig.waiting() == 0)
            .await;
        let saved = rig.saved();
        assert_eq!(saved.len(), 2);
        assert!(saved.contains(&("photo.jpg".into(), b"the user's".to_vec())));
        let (own, _) = saved.iter().find(|(_, bytes)| bytes == PHOTO).unwrap();
        assert_eq!(rig.rows(), [rig.shown(own)]);
    })
    .await;
}

/// Only this account's: another siggy may be at work on its own.
#[tokio::test]
async fn a_half_written_file_is_cleaned_up_at_the_next_start() {
    local(async {
        let rig = Rig::new().await;
        let dir = downloads(&rig.dir);
        std::fs::create_dir(&dir).unwrap();
        let ours = temp_file(&dir, &rig.dir.join("store.sqlite"), 1);
        let others = temp_file(&dir, Path::new("/other/store.sqlite"), 1);
        for path in [&ours, &others, &dir.join("a.part")] {
            std::fs::write(path, b"hal").unwrap();
        }
        let mut rig = rig.restart().await;
        rig.until(|_| !ours.exists()).await;
        assert!(others.exists());
        assert!(dir.join("a.part").exists());
    })
    .await;
}

/// What a file is fetched by is in presage's store only.
#[tokio::test]
async fn siggy_db_has_no_keys() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Loading);
        let sent = item(Alice, With(Alice), now(), message(None, vec![photo()]));
        rig.arrive(With(Alice), &sent).await;
        let look = |rig: &Rig| {
            let has = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).any(|w| w == what);
            let (key, digest) = (format!("{KEY:?}"), format!("{DIGEST:?}"));
            let key = key.replace(' ', "");
            for name in ["siggy.db", "siggy.db-wal"] {
                let bytes = std::fs::read(rig.dir.join(name)).unwrap_or_default();
                assert!(!has(&bytes, &KEY[..16]) && !has(&bytes, &DIGEST[..16]));
                assert!(!has(&bytes, &key.as_bytes()[..40]));
                assert!(!has(&bytes, &digest.replace(' ', "").as_bytes()[..40]));
                assert!(!has(&bytes, b"c7c7c7c7") && !has(&bytes, b"x8fHx8fH"));
            }
        };
        look(&rig);
        rig.queue_empty().await;
        rig.until(|_| asked().len() == 1).await;
        assert_eq!(rig.waiting(), 1);
        look(&rig);
    })
    .await;
}

/// #1030
#[tokio::test]
async fn a_photo_to_view_once_is_never_fetched() {
    local(async {
        let mut rig = Rig::new().await;
        serve("photo-cdn", File::Bytes(PHOTO.to_vec()));
        let mut sent = message(None, vec![photo()]);
        sent.is_view_once = Some(true);
        let sent = item(Alice, With(Alice), now(), sent);
        rig.arrive(With(Alice), &sent).await;
        rig.queue_empty().await;
        rig.until(|rig| !rig.bodies().is_empty()).await;
        rig.idle().await;
        assert_eq!(rig.waiting(), 0);
        assert_eq!(asked(), [""; 0]);
        assert_eq!(rig.saved(), []);
    })
    .await;
}
