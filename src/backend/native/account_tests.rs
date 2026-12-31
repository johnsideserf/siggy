//! `/verify` and `/profile` with the native engine (#999): from the user's
//! keys to the engine's own code and back, through every way a request can
//! end.
//!
//! The store is on disk and looks linked. Nothing here gets as far as the
//! network: verifying needs none, and where a profile would be fetched the
//! test answers instead (`own_profile::retrieve` refuses in test builds).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::KeyCode;
use presage::libsignal_service::Profile;
use presage::libsignal_service::prelude::{ProfileKey, Uuid};
use presage::libsignal_service::profile_name::ProfileName;
use presage::store::ContentsStore as _;
use presage_store_sqlite::SqliteStore;
use tokio::sync::{mpsc, watch};
use tokio::task::LocalSet;

use super::NativeBackend;
use super::action_tests::linked_store;
use super::identities::Identities;
use super::identity_tests::{OUR_NUMBER, new_key, set_key, set_keys};
use super::own_profile;
use super::profiles::fixtures as fx;
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use super::receive_parity_tests::{T, group_id, received, send_directory, text};
use super::runtime::EngineThread;
use super::send::{self, SendCommand};
use super::supervisor::{self, EngineEvent, EngineStatus, ReceiveEngine};
use crate::app::{App, OverlayKind, SendRequest};
use crate::backend::Backend as _;
use crate::db::Database;
use crate::signal::types::{IdentityInfo, SendToken, SignalEvent, TrustLevel};
use TrustLevel::{TrustedUnverified, TrustedVerified, Untrusted};

struct Rig {
    app: App,
    backend: NativeBackend,
    events: Option<mpsc::UnboundedSender<EngineEvent>>,
    _status: watch::Sender<EngineStatus>,
    commands: Option<mpsc::UnboundedReceiver<SendCommand>>,
}

impl Rig {
    /// In the chat `chat` (an id in the app).
    fn new(chat: &str) -> Self {
        let dir = crate::test_support::test_tempdir();
        let db = Database::open(&dir.join("siggy.db")).unwrap();
        let mut app = App::new(Me.key().to_string(), db, &dir.join("config.toml"));
        app.load_from_db().unwrap();
        send_directory(&mut app);
        app.store
            .get_or_create_conversation(chat, chat, chat == group_id(), &app.db);
        app.active_conversation = Some(chat.to_string());
        app.status_message.clear();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (status, status_rx) = watch::channel(EngineStatus::Connected);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, command_tx));
        app.verify.this_device_only = !backend.supports_verified_sync();
        app.profile.read_only = !backend.supports_profile_update();
        Self {
            app,
            backend,
            events: Some(event_tx),
            _status: status,
            commands: Some(command_rx),
        }
    }

    async fn dispatch(&mut self, request: SendRequest) {
        self.backend.dispatch(&mut self.app, request).await;
    }

    async fn command(&mut self, line: &str) {
        self.app.input.buffer = line.to_string();
        self.app.input.cursor = line.len();
        let request = self.app.handle_input().expect("a request");
        self.dispatch(request).await;
    }

    async fn press(&mut self, code: KeyCode) {
        if let (_, Some(request)) = self.app.handle_overlay_key(code) {
            self.dispatch(request).await;
        }
    }

    /// What the engine was asked.
    fn asked(&mut self) -> Option<SendCommand> {
        self.commands.as_mut().unwrap().try_recv().ok()
    }

    /// The engine says `event`.
    fn engine(&mut self, event: SignalEvent) {
        let journal_id = None;
        let events = self.events.as_ref().unwrap();
        events.send(EngineEvent { journal_id, event }).unwrap();
        assert!(self.backend.drain_events(&mut self.app));
    }

    /// The real send loop on `store_file` answers what it was asked so far.
    fn run(&mut self, store_file: &Path) {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let engine = self.backend.engine.as_mut().unwrap();
        // The loop ends once all it was asked has been taken.
        engine.commands = command_tx;
        let silent = engine.silent.clone();
        let commands = self.commands.replace(command_rx).unwrap();
        let events = self.events.clone().unwrap();
        let store_file = store_file.to_path_buf();
        // presage's futures need the engine thread's stack.
        let engine = EngineThread::spawn("test-send", move || async move {
            let (tx, mut answers) = mpsc::unbounded_channel();
            let identities = Arc::new(Identities::open(&store_file));
            send::run_send_loop(store_file, commands, tx, identities, silent).await;
            while let Some(answer) = answers.recv().await {
                events.send(answer).ok().unwrap();
            }
        });
        engine.unwrap().join().unwrap();
        self.backend.drain_events(&mut self.app);
    }

    fn trust(&self, who: Who) -> Option<TrustLevel> {
        self.app.identity_trust.get(who.key()).copied()
    }
}

/// A linked store that knows everyone's keys.
async fn store_with_keys(dir: &Path) -> PathBuf {
    let file = linked_store(dir).await;
    set_keys(&fx::open_store(dir).await).await;
    file
}

fn broken_store(dir: &Path) -> PathBuf {
    let file = dir.join("broken.sqlite");
    std::fs::write(&file, b"this is not a sqlite database").unwrap();
    file
}

fn release(file: &Path) {
    crate::instance_lock::release_for_process(&super::store::lock_file_for(file));
}

fn info(who: Who, number: &str, trust_level: TrustLevel) -> IdentityInfo {
    IdentityInfo {
        number: who.number().map(str::to_string),
        uuid: Some(who.aci().to_string()),
        fingerprint: "05".to_string(),
        safety_number: number.to_string(),
        trust_level,
        added_timestamp: 0,
        held: false,
    }
}

// --- /verify ---

#[tokio::test]
async fn verify_shows_the_number_and_marks_the_key_on_this_device() {
    let dir = tempfile::tempdir().unwrap();
    let file = store_with_keys(dir.path()).await;
    let mut rig = Rig::new(Alice.key());
    rig.command("/verify").await;
    rig.run(&file);
    assert_eq!(rig.app.verify.identities[0].safety_number, OUR_NUMBER);
    assert_eq!(rig.trust(Alice), Some(TrustedUnverified));
    assert_eq!(rig.app.status_message, "");
    assert!(rig.app.verify.this_device_only, "and the overlay says so");

    rig.press(KeyCode::Char('v')).await;
    assert!(rig.asked().is_none(), "asks first");
    rig.press(KeyCode::Char('v')).await;
    // Nothing is claimed before it is so.
    assert_eq!(rig.app.status_message, "Verifying Alice...");
    assert_eq!(rig.trust(Alice), Some(TrustedUnverified));
    rig.run(&file);
    assert_eq!(rig.trust(Alice), Some(TrustedVerified));
    assert_eq!(rig.app.verify.identities[0].trust_level, TrustedVerified);
    assert_eq!(
        rig.app.status_message,
        "Verified Alice on this device only (your phone isn't told)"
    );
    assert!(rig.app.pending.undos.is_empty());

    // Still so for the next siggy, until the key changes.
    for (change, level) in [(false, TrustedVerified), (true, Untrusted)] {
        if change {
            let store = fx::open_store(dir.path()).await;
            set_key(&store, Alice, &new_key(9)).await;
        }
        let mut rig = Rig::new(Alice.key());
        rig.command("/verify").await;
        rig.run(&file);
        assert_eq!(rig.trust(Alice), Some(level));
    }
    release(&file);
}

/// The numbers of a whole group, and of nobody else.
#[tokio::test]
async fn verify_in_a_group_asks_for_its_members() {
    let dir = tempfile::tempdir().unwrap();
    let file = store_with_keys(dir.path()).await;
    let mut rig = Rig::new(&group_id());
    rig.command("/verify").await;
    rig.run(&file);
    let mut shown: Vec<_> = rig.app.verify.identities.iter().collect();
    shown.sort_by_key(|i| i.uuid.clone());
    let people: Vec<_> = shown.iter().map(|i| i.person().unwrap()).collect();
    assert_eq!(people, [Carol.key(), Alice.key()]);
    assert!(shown.iter().all(|i| i.safety_number.len() == 60));

    let mut rig = Rig::new(Carol.key());
    rig.command("/verify").await;
    let Some(SendCommand::ListIdentities { people }) = rig.asked() else {
        panic!("not asked");
    };
    assert_eq!(people, [Carol.key()]);
    release(&file);
}

/// The key changes between the comparison and the second `v`: whoever sits in
/// between must not be confirmed by it.
#[tokio::test]
async fn a_number_that_changes_on_the_screen_must_be_compared_again() {
    let mut rig = Rig::new(Alice.key());
    rig.command("/verify").await;
    rig.engine(SignalEvent::IdentityList(vec![info(
        Alice,
        "111",
        TrustedUnverified,
    )]));
    rig.asked();
    rig.press(KeyCode::Char('v')).await;
    // The same list again changes nothing.
    rig.engine(SignalEvent::IdentityList(vec![info(
        Alice,
        "111",
        TrustedUnverified,
    )]));
    assert!(rig.app.verify.confirming);

    rig.engine(SignalEvent::IdentityList(vec![info(
        Alice, "222", Untrusted,
    )]));
    assert!(!rig.app.verify.confirming);
    assert_eq!(
        rig.app.status_message,
        "The safety number has changed: compare it again"
    );
    rig.press(KeyCode::Char('v')).await;
    assert!(rig.asked().is_none(), "asks again");
}

/// In a group the next list can have another order.
#[tokio::test]
async fn the_selected_member_stays_selected() {
    let mut rig = Rig::new(&group_id());
    rig.command("/verify").await;
    rig.asked();
    let (alice, carol) = (
        info(Alice, "111", TrustedUnverified),
        info(Carol, "222", TrustedUnverified),
    );
    rig.engine(SignalEvent::IdentityList(vec![
        alice.clone(),
        carol.clone(),
    ]));
    rig.app.verify.index = 1;
    rig.press(KeyCode::Char('v')).await;
    rig.engine(SignalEvent::IdentityList(vec![carol.clone(), alice]));
    rig.press(KeyCode::Char('v')).await;
    let Some(SendCommand::TrustIdentity {
        recipient,
        safety_number,
        ..
    }) = rig.asked()
    else {
        panic!("not asked");
    };
    assert_eq!((recipient.as_str(), &*safety_number), (Carol.key(), "222"));

    // Whoever was selected has left the list.
    rig.press(KeyCode::Char('v')).await;
    let alice = info(Alice, "111", TrustedUnverified);
    rig.engine(SignalEvent::IdentityList(vec![alice]));
    assert!(!rig.app.verify.confirming);
}

/// What the engine finds wrong is said, and nobody is shown as verified.
#[tokio::test]
async fn a_failed_verification_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let file = store_with_keys(dir.path()).await;
    let broken = broken_store(dir.path());
    for (file, who, number, why) in [
        (&file, Alice.key(), "123", "the safety number has changed"),
        (&file, "+15550000404", OUR_NUMBER, "no key of theirs"),
        (&broken, Alice.key(), OUR_NUMBER, ""),
    ] {
        let mut rig = Rig::new(Alice.key());
        rig.dispatch(SendRequest::TrustIdentity {
            recipient: who.to_string(),
            safety_number: number.to_string(),
        })
        .await;
        rig.run(file);
        let status = &rig.app.status_message;
        assert!(status.contains("not verified: "), "{status}");
        assert!(status.contains(why), "{status}");
        assert_ne!(rig.trust(Alice), Some(TrustedVerified));
        assert!(rig.app.pending.undos.is_empty());
    }

    let mut rig = Rig::new(Alice.key());
    rig.command("/verify").await;
    rig.run(&broken);
    let status = &rig.app.status_message;
    assert!(status.contains("Identities not loaded: "), "{status}");
    release(&file);
    release(&broken);
}

/// Every request ends in an answer, also when there is no engine to give it.
#[tokio::test]
async fn without_an_engine_every_request_is_answered() {
    let trust = || SendRequest::TrustIdentity {
        recipient: Alice.key().to_string(),
        safety_number: OUR_NUMBER.to_string(),
    };
    for (request, text) in [
        (trust as fn() -> SendRequest, "Alice not verified: "),
        (|| SendRequest::ListIdentities, "Identities not loaded: "),
        (|| SendRequest::LoadProfile, "Profile not loaded: "),
    ] {
        // Not connected.
        let mut rig = Rig::new(Alice.key());
        rig.backend.engine = None;
        rig.dispatch(request()).await;
        assert_eq!(rig.app.status_message, format!("{text}not connected"));

        // The engine stopped before.
        let mut rig = Rig::new(Alice.key());
        rig.commands = None;
        rig.dispatch(request()).await;
        let status = format!("{text}native engine stopped");
        assert_eq!(rig.app.status_message, status);
        assert!(rig.app.pending.undos.is_empty() && rig.app.profile.load.is_none());

        // It stops with the request on its way.
        let mut rig = Rig::new(Alice.key());
        rig.dispatch(request()).await;
        assert!(rig.asked().is_some());
        rig.events = None;
        rig.backend.drain_events(&mut rig.app);
        let status = format!("{text}the native engine stopped");
        assert_eq!(rig.app.status_message, status);
        assert!(rig.app.pending.undos.is_empty() && rig.app.profile.load.is_none());
        // Said once.
        rig.app.status_message.clear();
        rig.backend.drain_events(&mut rig.app);
        assert_eq!(rig.app.status_message, "");
    }
}

/// The engine's own guard for a store that doesn't answer.
#[tokio::test]
async fn a_request_that_hangs_is_answered() {
    let hung = std::future::pending::<Result<(), String>>();
    let answer = send::answered_within(hung, Duration::from_secs(1)).await;
    assert_eq!(answer, Err("no answer after 1s".to_string()));
}

// --- keys that change while siggy runs ---

fn lists(events: &mut mpsc::UnboundedReceiver<EngineEvent>) -> Vec<Vec<(String, TrustLevel)>> {
    std::iter::from_fn(|| events.try_recv().ok())
        .filter_map(|event| match event.event {
            SignalEvent::IdentityList(list) => Some(
                list.iter()
                    .map(|i| (i.person().unwrap().to_string(), i.trust_level))
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// The chat's title shows who is verified, so the list comes with the
/// directory, and again before a message that came with a new key.
#[tokio::test]
async fn a_message_with_a_new_key_is_not_shown_as_verified() {
    let dir = tempfile::tempdir().unwrap();
    let file = store_with_keys(dir.path()).await;
    let store = fx::open_store(dir.path()).await;
    let identities = Identities::open(&file);
    let own: Uuid = Me.aci().parse().unwrap();
    let trusted = identities.trust(&store, own, Alice.key(), OUR_NUMBER);
    trusted.await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    supervisor::reload(&store, own, Me.key(), &identities, &tx).await;
    let level = |level| {
        vec![
            (Alice.key().into(), level),
            (Carol.key().into(), TrustedUnverified),
        ]
    };
    assert_eq!(lists(&mut rx), [level(TrustedVerified)]);

    let from = |who| received(who, T, text("hi").0);
    identities.before(&from(Alice), &store, own, &tx).await;
    assert!(lists(&mut rx).is_empty(), "nothing has changed");
    set_key(&store, Alice, &new_key(9)).await;
    identities.before(&from(Carol), &store, own, &tx).await;
    assert!(lists(&mut rx).is_empty(), "not about Carol");
    identities.before(&from(Alice), &store, own, &tx).await;
    assert_eq!(lists(&mut rx), [level(Untrusted)]);
    identities.before(&from(Alice), &store, own, &tx).await;
    assert!(lists(&mut rx).is_empty(), "said already");

    // Sending can bring a new key too, and gives no sign of it.
    let mut number = String::new();
    identities.look_at(vec![Alice.key().into()]);
    for info in identities.list(&store, own).await.unwrap() {
        if info.person() == Some(Alice.key()) {
            number = info.safety_number;
        }
    }
    let trusted = identities.trust(&store, own, Alice.key(), &number);
    trusted.await.unwrap();
    identities.send_list(&store, own, &tx).await;
    assert_eq!(lists(&mut rx), [level(TrustedVerified)]);
    identities.check(&store, own, &tx).await;
    assert!(lists(&mut rx).is_empty());
    set_key(&store, Alice, &new_key(8)).await;
    identities.check(&store, own, &tx).await;
    assert_eq!(lists(&mut rx), [level(Untrusted)]);
}

// --- /profile ---

const KEY: [u8; 32] = [0; 32];

fn profile(given: &str, about: Option<&str>) -> Profile {
    Profile {
        name: Some(ProfileName {
            given_name: given.to_string(),
            family_name: Some("Example".to_string()),
        }),
        about: about.map(str::to_string),
        about_emoji: None,
        avatar: Some("profiles/avatar".to_string()),
        unrestricted_unidentified_access: true,
    }
}

async fn save(store: &mut SqliteStore, profile: Profile) {
    let own = Me.aci().parse().unwrap();
    let (key, now) = (ProfileKey::create(KEY), chrono::Utc::now());
    store.save_profile(own, key, profile, now).await.unwrap();
}

/// What presage's fetch does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fetch {
    /// Gets the profile and stores it.
    Works,
    /// Fails, so presage returns the stored one as if nothing were wrong.
    Stored,
    /// Fails with nothing stored.
    Fails,
    Hangs,
    /// libsignal-service panics on a field that is too short.
    Panics,
}

/// Ask for the profile, with `stored` in the store, and let the engine answer.
async fn load_profile(stored: Option<Profile>, fetch: Fetch, wait: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let mut store = fx::open_store(dir.path()).await;
    if let Some(profile) = stored.clone() {
        save(&mut store, profile).await;
    }
    let mut rig = Rig::new(Alice.key());
    rig.command("/profile").await;
    let Some(SendCommand::LoadProfile { token }) = rig.asked() else {
        panic!("not asked: {}", rig.app.status_message);
    };
    let (tx, mut answers) = mpsc::unbounded_channel();
    let mut signal = store.clone();
    let fetched = move || async move {
        match fetch {
            Fetch::Works => {
                let profile = profile("New", Some("Now"));
                save(&mut signal, profile.clone()).await;
                Ok(profile)
            }
            Fetch::Stored => Ok(stored.unwrap()),
            Fetch::Fails => Err("offline".to_string()),
            Fetch::Hangs => std::future::pending().await,
            Fetch::Panics => panic!("a field that is too short"),
        }
    };
    let whose = (Me.aci().parse().unwrap(), ProfileKey::create(KEY));
    let answer = own_profile::answer(store, whose, fetched, token, &tx, wait);
    LocalSet::new().run_until(answer).await;
    while let Ok(answer) = answers.try_recv() {
        rig.engine(answer.event);
    }
    rig
}

const WAIT: Duration = Duration::from_millis(200);

#[tokio::test]
async fn the_profile_is_fetched_anew_each_time() {
    // presage would give out a stored one for a day.
    for stored in [None, Some(profile("Old", None))] {
        let rig = load_profile(stored, Fetch::Works, WAIT).await;
        let shown = ["New", "Example", "Now", ""].map(str::to_string);
        assert_eq!(rig.app.profile.current, Some(shown));
        assert_eq!(rig.app.status_message, "");
        assert!(rig.app.profile.load.is_none());
    }
}

#[tokio::test]
async fn a_stored_profile_is_shown_as_possibly_old() {
    for fetch in [Fetch::Stored, Fetch::Fails, Fetch::Hangs, Fetch::Panics] {
        let rig = load_profile(Some(profile("Old", None)), fetch, WAIT).await;
        let shown = ["Old", "Example", "", ""].map(str::to_string);
        assert_eq!(rig.app.profile.current, Some(shown), "{fetch:?}");
        let status = &rig.app.status_message;
        assert!(status.contains("may be out of date"), "{fetch:?}: {status}");
    }
}

/// Someone else writes to the store for long, so nothing can be marked as old.
#[tokio::test]
async fn a_busy_store_does_not_delay_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = fx::open_store(dir.path()).await;
    save(&mut store, profile("Old", None)).await;
    let other = rusqlite::Connection::open(dir.path().join("store.sqlite")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();

    let (tx, mut answers) = mpsc::unbounded_channel();
    let whose = (Me.aci().parse().unwrap(), ProfileKey::create(KEY));
    // As presage does with a stored profile that isn't a day old.
    let fetch = || async { Ok(profile("Old", None)) };
    let token = SendToken::new("1");
    let answer = own_profile::answer(store, whose, fetch, token, &tx, WAIT);
    let tasks = LocalSet::new();
    let answer = tasks.run_until(answer);
    let answered = tokio::time::timeout(Duration::from_secs(2), answer).await;
    assert!(answered.is_ok(), "waits for the store");
    let shown = answers.try_recv().unwrap().event;
    assert!(matches!(shown, SignalEvent::OwnProfile { .. }));
    let SignalEvent::Error(text) = answers.try_recv().unwrap().event else {
        panic!("not called old");
    };
    assert!(text.contains("may be out of date"), "{text}");
}

/// Never "(empty)" for what isn't known.
#[tokio::test]
async fn a_profile_that_cannot_be_loaded_says_so() {
    for (fetch, why) in [
        (Fetch::Fails, "offline"),
        (Fetch::Hangs, "no answer after 0s"),
        (Fetch::Panics, "it can't be read"),
    ] {
        let rig = load_profile(None, fetch, WAIT).await;
        assert_eq!(rig.app.profile.current, None, "{fetch:?}");
        assert!(rig.app.profile.load.is_none(), "{fetch:?}");
        let status = &rig.app.status_message;
        assert!(
            status.contains("Profile not loaded: "),
            "{fetch:?}: {status}"
        );
        assert!(status.contains(why), "{fetch:?}: {status}");
    }
}

/// Through the real send loop, as far as the network: there the test build
/// stops, and the user still gets an answer.
#[tokio::test]
async fn the_send_loop_answers_for_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let file = store_with_keys(dir.path()).await;
    let broken = broken_store(dir.path());
    for file in [&file, &broken] {
        let mut rig = Rig::new(Alice.key());
        rig.command("/profile").await;
        rig.run(file);
        let status = &rig.app.status_message;
        assert!(status.contains("Profile not loaded: "), "{status}");
        assert!(rig.app.profile.load.is_none());
        release(file);
    }
}

/// The pinned libsignal-service would clear the badges, the payment address
/// and the phone number sharing with every update, so there is none.
#[tokio::test]
async fn the_profile_cannot_be_changed() {
    let mut rig = Rig::new(Alice.key());
    rig.command("/profile").await;
    rig.asked();
    let token = rig.app.profile.load.clone().unwrap();
    let fields = ["Ann", "Example", "", ""].map(str::to_string);
    rig.engine(SignalEvent::OwnProfile { token, fields });
    for code in [KeyCode::Enter, KeyCode::Char('x')] {
        rig.app.status_message.clear();
        rig.app.profile.index = 1;
        rig.press(code).await;
        assert!(!rig.app.profile.editing && !rig.app.profile.has_changes());
        let status = &rig.app.status_message;
        assert!(status.contains("Change it on your phone"), "{status}");
    }
    // There is no Save button to reach.
    for _ in 0..9 {
        rig.press(KeyCode::Char('j')).await;
    }
    assert_eq!(rig.app.profile.index, 3);
    rig.press(KeyCode::Esc).await;
    assert!(!rig.app.is_overlay(OverlayKind::Profile));

    // Nor does a request get through.
    let changes = [Some("Eve".to_string()), None, None, None];
    rig.dispatch(SendRequest::UpdateProfile { changes }).await;
    assert!(rig.asked().is_none());
    assert!(rig.app.profile.save.is_none());
    let status = &rig.app.status_message;
    assert!(status.contains("Change it on your phone"), "{status}");
}

/// A late answer to an earlier `/profile` is not this one's.
#[tokio::test]
async fn only_the_latest_request_is_shown() {
    let mut rig = Rig::new(Alice.key());
    rig.command("/profile").await;
    let earlier: SendToken = rig.app.profile.load.clone().expect("asked");
    rig.command("/profile").await;
    let fields = ["Old", "", "", ""].map(str::to_string);
    rig.engine(SignalEvent::OwnProfile {
        token: earlier.clone(),
        fields,
    });
    assert_eq!(rig.app.profile.current, None);
    let error = Some("Profile not loaded: offline".to_string());
    let token = earlier;
    rig.engine(SignalEvent::RequestFinished { token, error });
    assert!(rig.app.profile.load.is_some(), "still on its way");
}
