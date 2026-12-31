//! Changed safety numbers (#1012): the notice, and messages to verified
//! people that wait for the user.
//!
//! Everything between the user's keys and the store is siggy's own. Where a
//! message would leave, [`fake_wire`](super::fake_wire) takes over, so nothing
//! here can reach Signal.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use presage::libsignal_service::content::ContentBody;
use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto::verified::State;
use presage::libsignal_service::protocol::{
    Aci, Direction, IdentityKey, IdentityKeyStore as _, Pni, ServiceId, SessionStore as _,
};
use presage::libsignal_service::session_store::SessionStoreExt as _;
use presage::store::{SendingSessions, Store as _};
use presage_store_sqlite::SqliteStore;
use tokio::sync::{mpsc, watch};

use super::NativeBackend;
use super::action_tests::linked_store;
use super::fake_wire::{Server, server};
use super::guarded_store::{GuardedProtocolStore, GuardedStore, Use};
use super::identities::{Held, Identities};
use super::identity_tests::{new_key, phone_says, set_key, set_keys, set_session};
use super::journal::JournalWriter;
use super::profiles::fixtures as fx;
use super::receive_parity_tests::Who::{self, Alice, Carol, Me};
use super::receive_parity_tests::{T, group_id, received, send_directory, shown, text};
use super::runtime::EngineThread;
use super::send::{self, SendCommand};
use super::supervisor::{self, EngineEvent, EngineStatus, ItemSinks, ReceiveEngine};
use crate::app::{App, EditTarget, OverlayKind, SendRequest};
use crate::backend::Backend as _;
use crate::db::Database;
use crate::domain::ReadReceipt;
use crate::signal::types::{MessageStatus, SignalEvent, TrustLevel};

fn uuid(who: Who) -> Uuid {
    who.aci().parse().unwrap()
}

fn id(who: Who) -> ServiceId {
    Aci::from(uuid(who)).into()
}

/// The first key of theirs, as [`set_keys`] sets it.
async fn first_key(store: &SqliteStore, who: Who) -> IdentityKey {
    let address = id(who).to_protocol_address(1u32.try_into().unwrap());
    let key = store.aci_protocol_store().get_identity(&address).await;
    key.unwrap().unwrap()
}

fn hex(key: &IdentityKey) -> String {
    let bytes: Vec<String> = key.serialize().iter().map(|b| format!("{b:02x}")).collect();
    bytes.join(" ")
}

// --- the rules, on a store ---

struct Rules {
    dir: PathBuf,
    store: SqliteStore,
    identities: Arc<Identities>,
}

impl Rules {
    async fn new() -> Self {
        let dir = crate::test_support::test_tempdir();
        let file = linked_store(&dir).await;
        let store = fx::open_store(&dir).await;
        set_keys(&store).await;
        let identities = Arc::new(Identities::open(&file));
        let rules = Self {
            dir,
            store,
            identities,
        };
        rules.look().await;
        rules
    }

    /// siggy reads the directory, as at every start.
    async fn look(&self) {
        self.identities
            .look_at(vec![Alice.key().into(), Carol.key().into()]);
        self.identities.list(&self.store, uuid(Me)).await.unwrap();
    }

    async fn restart(&mut self) {
        self.identities = Arc::new(Identities::open(&self.dir.join("store.sqlite")));
        self.look().await;
    }

    async fn guarded(&self, r#use: Use) -> GuardedStore {
        let file = self.dir.join("store.sqlite");
        let identities = self.identities.clone();
        let store = GuardedStore::open(file.to_str().unwrap(), identities, r#use).await;
        store.unwrap()
    }

    /// They use `key` from now on: it came with a message.
    async fn meet(&self, who: Who, key: &IdentityKey) {
        let mut store = self.guarded(Use::Receiving).await.aci_protocol_store();
        let address = id(who).to_protocol_address(1u32.try_into().unwrap());
        store.save_identity(&address, key).await.unwrap();
    }

    async fn verify(&self, who: Who) {
        let list = self.identities.list(&self.store, uuid(Me)).await.unwrap();
        let info = list.into_iter().find(|i| i.person() == Some(who.key()));
        let number = info.unwrap().safety_number;
        let trust = self
            .identities
            .trust(&self.store, uuid(Me), who.key(), &number);
        trust.await.unwrap();
    }

    async fn send_anyway(&self, people: &[(Who, &IdentityKey)]) -> Result<(), String> {
        let people = people
            .iter()
            .map(|(who, key)| (who.key().to_string(), hex(key)));
        let people: Vec<_> = people.collect();
        let identities = &self.identities;
        identities.send_anyway(&self.store, uuid(Me), &people).await
    }

    async fn held(&self, people: &[Who]) -> Vec<(Who, Held)> {
        let ids: Vec<Uuid> = people.iter().map(|who| uuid(*who)).collect();
        let held = self.identities.held(&self.store, uuid(Me), &ids).await;
        // The same as for a message that is on its way already.
        for who in people.iter().filter(|who| **who != Me) {
            let key = first_key(&self.store, *who).await;
            let sends = self
                .identities
                .may_send(&self.store, uuid(*who), &key)
                .await;
            assert_eq!(sends, !held.iter().any(|(aci, _)| *aci == uuid(*who)));
        }
        let who = |aci| [Me, Alice, Carol].into_iter().find(|who| uuid(*who) == aci);
        held.into_iter()
            .map(|(aci, why)| (who(aci).unwrap(), why))
            .collect()
    }

    /// Whose change is news, and in which chats.
    async fn news(&self) -> Option<(Vec<String>, Vec<(String, Vec<String>)>)> {
        let news = self.identities.news(&self.store, uuid(Me)).await?;
        self.identities.told(&news);
        match news.event {
            SignalEvent::KeysChanged { people, groups, .. } => Some((people, groups)),
            other => panic!("{other:?}"),
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("identity-trust.json")
    }
}

const NOBODY: Vec<(Who, Held)> = Vec::new();

#[tokio::test]
async fn someone_never_verified_is_never_held() {
    let mut rules = Rules::new().await;
    assert_eq!(rules.held(&[Alice, Carol, Me]).await, NOBODY);
    for key in [new_key(9), new_key(8)] {
        rules.meet(Alice, &key).await;
        assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY);
        rules.restart().await;
        assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY);
    }
}

#[tokio::test]
async fn someone_verified_in_siggy_is_held_with_a_new_key() {
    let mut rules = Rules::new().await;
    let first = first_key(&rules.store, Alice).await;
    rules.verify(Alice).await;
    assert_eq!(rules.held(&[Alice]).await, NOBODY);

    rules.meet(Alice, &new_key(9)).await;
    assert_eq!(rules.held(&[Carol, Alice]).await, [(Alice, Held::Changed)]);
    rules.restart().await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
    // Something happened in between, so the old key doesn't settle it.
    rules.meet(Alice, &first).await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
    rules.restart().await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);

    rules.verify(Alice).await;
    assert_eq!(rules.held(&[Alice]).await, NOBODY);
    rules.meet(Alice, &new_key(8)).await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
}

/// A key that changed while siggy was closed, or in a siggy from before.
#[tokio::test]
async fn a_change_that_siggy_did_not_see_holds_too() {
    let mut rules = Rules::new().await;
    rules.verify(Alice).await;
    set_key(&rules.store, Alice, &new_key(9)).await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
    rules.restart().await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
}

/// Signal's own apps call a key "unverified" if one before it was verified,
/// and "default" if the user has settled that, or never verified anyone.
#[tokio::test]
async fn someone_verified_on_the_phone_is_held_with_another_key() {
    let old = new_key(9);
    for (current, state, is_held) in [
        (true, State::Default, false),
        (true, State::Verified, false),
        (true, State::Unverified, true),
        (false, State::Default, false),
        (false, State::Verified, true),
        (false, State::Unverified, true),
    ] {
        let mut rules = Rules::new().await;
        let first = first_key(&rules.store, Alice).await;
        let named = if current { &first } else { &old };
        phone_says(&mut rules.store, Alice, named, state).await;
        let case = format!("{state:?} for the current key: {current}");
        let held = rules.held(&[Alice]).await;
        assert_eq!(!held.is_empty(), is_held, "{case}");
        rules.look().await;
        let held = rules.held(&[Alice]).await;
        assert_eq!(!held.is_empty(), is_held, "{case}, listed");
        let list = rules.identities.list(&rules.store, uuid(Me)).await.unwrap();
        let info = list
            .iter()
            .find(|i| i.person() == Some(Alice.key()))
            .unwrap();
        assert_eq!(info.held, is_held, "{case}");
        assert_eq!(info.trust_level == TrustLevel::Untrusted, is_held, "{case}");
    }
}

/// Verified here, but the phone has this very key as not verified: `/verify`
/// says so too.
#[tokio::test]
async fn the_phone_can_hold_someone_verified_in_siggy() {
    let mut rules = Rules::new().await;
    rules.verify(Alice).await;
    let first = first_key(&rules.store, Alice).await;
    phone_says(&mut rules.store, Alice, &first, State::Unverified).await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
    rules.send_anyway(&[(Alice, &first)]).await.unwrap();
    assert_eq!(rules.held(&[Alice]).await, NOBODY);
}

/// The phone's list moves on to the new key, but they were verified once.
#[tokio::test]
async fn siggy_remembers_whom_the_phone_had_verified() {
    let mut rules = Rules::new().await;
    let first = first_key(&rules.store, Alice).await;
    phone_says(&mut rules.store, Alice, &first, State::Verified).await;
    rules.look().await;
    rules.meet(Alice, &new_key(9)).await;
    phone_says(&mut rules.store, Alice, &new_key(9), State::Default).await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
    rules.restart().await;
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);

    // Verified again there.
    phone_says(&mut rules.store, Alice, &new_key(9), State::Verified).await;
    rules.look().await;
    assert_eq!(rules.held(&[Alice]).await, NOBODY);
    // And taken back, for this very key: they are like anybody else now.
    phone_says(&mut rules.store, Alice, &new_key(9), State::Default).await;
    rules.look().await;
    rules.meet(Alice, &new_key(8)).await;
    assert_eq!(rules.held(&[Alice]).await, NOBODY);
}

#[tokio::test]
async fn send_anyway_counts_for_one_key_and_verifies_nobody() {
    for on_the_phone in [false, true] {
        let mut rules = Rules::new().await;
        let first = first_key(&rules.store, Alice).await;
        match on_the_phone {
            false => rules.verify(Alice).await,
            true => phone_says(&mut rules.store, Alice, &first, State::Verified).await,
        }
        rules.look().await;
        let (second, third) = (new_key(9), new_key(8));
        rules.meet(Alice, &second).await;
        rules.send_anyway(&[(Alice, &second)]).await.unwrap();
        for _ in 0..2 {
            assert_eq!(rules.held(&[Alice]).await, NOBODY);
            let list = rules.identities.list(&rules.store, uuid(Me)).await.unwrap();
            let info = list
                .iter()
                .find(|i| i.person() == Some(Alice.key()))
                .unwrap();
            assert_eq!(info.trust_level, TrustLevel::Untrusted);
            assert!(!info.held);
            rules.restart().await;
        }

        // Another one holds again, and so does the one from before it.
        for key in [&third, &second] {
            rules.meet(Alice, key).await;
            assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
            rules.restart().await;
            assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
        }
    }
}

#[tokio::test]
async fn send_anyway_is_for_the_keys_that_were_shown() {
    let rules = Rules::new().await;
    rules.verify(Alice).await;
    rules.verify(Carol).await;
    let (alices, carols) = (new_key(9), new_key(8));
    rules.meet(Alice, &alices).await;
    rules.meet(Carol, &carols).await;
    let both = [(Alice, Held::Changed), (Carol, Held::Changed)];
    assert_eq!(rules.held(&[Alice, Carol]).await, both);

    // Carol has yet another one by now: neither is let through.
    let shown = [(Alice, &alices), (Carol, &new_key(7))];
    let error = rules.send_anyway(&shown).await.unwrap_err();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(rules.held(&[Alice, Carol]).await, both);

    // Only who was named.
    rules.send_anyway(&[(Alice, &alices)]).await.unwrap();
    assert_eq!(rules.held(&[Alice, Carol]).await, [(Carol, Held::Changed)]);
    rules
        .send_anyway(&[(Alice, &alices), (Carol, &carols)])
        .await
        .unwrap();
    assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY);

    // Nobody by that name, nobody named.
    let stranger = vec![("nobody".to_string(), hex(&alices))];
    let identities = &rules.identities;
    for people in [stranger, Vec::new()] {
        let accept = identities.send_anyway(&rules.store, uuid(Me), &people);
        accept.await.unwrap_err();
    }
}

#[tokio::test]
async fn a_confirmation_that_cannot_be_stored_does_not_count() {
    let rules = Rules::new().await;
    rules.verify(Alice).await;
    rules.meet(Alice, &new_key(9)).await;
    std::fs::remove_file(rules.file()).unwrap();
    std::fs::create_dir(rules.file()).unwrap();
    rules
        .send_anyway(&[(Alice, &new_key(9))])
        .await
        .unwrap_err();
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
}

/// Without the file nobody knows who was verified, so it may be anyone.
#[tokio::test]
async fn a_damaged_file_holds_everybody_until_confirmed() {
    for damage in [&b"{\"abcdef12-3456"[..], b"\xff\xfe\x00", b"[]"] {
        let mut rules = Rules::new().await;
        rules.verify(Alice).await;
        std::fs::write(rules.file(), damage).unwrap();
        // Also before siggy has read the directory.
        rules.identities = Arc::new(Identities::open(&rules.dir.join("store.sqlite")));
        let both = [(Alice, Held::Unknown), (Carol, Held::Unknown)];
        assert_eq!(rules.held(&[Alice, Carol, Me]).await, both);
        for _ in 0..2 {
            rules.restart().await;
            assert_eq!(rules.held(&[Alice, Carol, Me]).await, both);
        }

        let first = first_key(&rules.store, Alice).await;
        rules.send_anyway(&[(Alice, &first)]).await.unwrap();
        rules.restart().await;
        assert_eq!(rules.held(&[Alice, Carol]).await, [(Carol, Held::Unknown)]);
        rules.verify(Carol).await;
        assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY);
        // She may have been verified.
        rules.meet(Alice, &new_key(9)).await;
        assert_eq!(rules.held(&[Alice, Carol]).await, [(Alice, Held::Changed)]);

        // Whoever siggy meets from now on was never verified.
        let stranger = "11111111-2222-4333-8444-555555555555";
        fx::save_contact(&mut rules.store, fx::contact(stranger, None, "New", None)).await;
        let stranger: Uuid = stranger.parse().unwrap();
        let mut store = rules.guarded(Use::Receiving).await.aci_protocol_store();
        let address = ServiceId::from(Aci::from(stranger));
        let address = address.to_protocol_address(1u32.try_into().unwrap());
        store.save_identity(&address, &new_key(5)).await.unwrap();
        rules.restart().await;
        let people = [stranger];
        let held = rules.identities.held(&rules.store, uuid(Me), &people);
        assert_eq!(held.await, []);
    }
}

/// It may be fine, so it must neither be ignored nor replaced.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_file_holds_everybody_and_stays() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut rules = Rules::new().await;
    rules.verify(Alice).await;
    let content = std::fs::read(rules.file()).unwrap();
    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(rules.file(), mode).unwrap();
    };
    mode(0o000);
    if std::fs::read(rules.file()).is_ok() {
        return; // root
    }
    rules.identities = Arc::new(Identities::open(&rules.dir.join("store.sqlite")));
    rules.look().await;
    rules.meet(Carol, &new_key(9)).await;
    let both = [(Alice, Held::Unknown), (Carol, Held::Unknown)];
    assert_eq!(rules.held(&[Alice, Carol]).await, both);
    rules
        .send_anyway(&[(Carol, &new_key(9))])
        .await
        .unwrap_err();
    assert_eq!(rules.held(&[Alice, Carol]).await, both);
    std::fs::set_permissions(rules.file(), std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read(rules.file()).unwrap(), content);
    // Readable again: siggy finds out without a restart.
    rules.look().await;
    assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY);
}

#[tokio::test]
async fn a_missing_or_empty_file_holds_nobody() {
    for content in [None, Some(""), Some("\n"), Some("{}")] {
        let mut rules = Rules::new().await;
        std::fs::remove_file(rules.file()).ok();
        if let Some(content) = content {
            std::fs::write(rules.file(), content).unwrap();
        }
        rules.restart().await;
        assert_eq!(rules.held(&[Alice, Carol]).await, NOBODY, "{content:?}");
    }
}

/// If the store can't tell what the phone says, siggy must not guess.
#[tokio::test]
async fn an_unreadable_store_holds() {
    let rules = Rules::new().await;
    rules.verify(Alice).await;
    rules.store.close().await.unwrap();
    let identities = &rules.identities;
    let people = [uuid(Alice), uuid(Me)];
    let held = identities.held(&rules.store, uuid(Me), &people);
    assert_eq!(held.await, [(uuid(Alice), Held::Unknown)]);
    let key = new_key(9);
    let may = identities.may_send(&rules.store, uuid(Alice), &key);
    assert!(!may.await);
}

/// The file as the siggy of #999 wrote it.
#[tokio::test]
async fn an_older_file_is_read() {
    let mut rules = Rules::new().await;
    let first = hex(&first_key(&rules.store, Alice).await).replace(' ', "");
    for (changed, held) in [(false, vec![]), (true, vec![(Alice, Held::Changed)])] {
        let old = format!(
            r#"{{"{}":{{"key":"{first}","changed":{changed}}}}}"#,
            Alice.aci()
        );
        std::fs::write(rules.file(), old).unwrap();
        rules.restart().await;
        assert_eq!(rules.held(&[Alice, Carol]).await, held);
        assert_eq!(rules.news().await, None, "nothing is new");
    }
}

// --- the store, which has the last word ---

/// What people send arrives with any key, whoever they are.
#[tokio::test]
async fn messages_from_a_held_person_still_arrive() {
    let rules = Rules::new().await;
    rules.verify(Alice).await;
    let address = id(Alice).to_protocol_address(1u32.try_into().unwrap());
    let key = new_key(9);
    for r#use in [Use::Receiving, Use::Sending] {
        let store = rules.guarded(r#use).await.aci_protocol_store();
        let trusted = store.is_trusted_identity(&address, &key, Direction::Receiving);
        assert!(trusted.await.unwrap(), "{:?}", r#use);
    }
    // Receipts, and the request to send a message again.
    let store = rules.guarded(Use::Receiving).await.aci_protocol_store();
    let trusted = store.is_trusted_identity(&address, &key, Direction::Sending);
    assert!(trusted.await.unwrap());

    let store = rules.guarded(Use::Sending).await.aci_protocol_store();
    let trusted = store.is_trusted_identity(&address, &key, Direction::Sending);
    assert!(!trusted.await.unwrap());
    // /verify has to show the number of the key that was refused.
    assert!(first_key(&rules.store, Alice).await == key);
    assert_eq!(rules.held(&[Alice]).await, [(Alice, Held::Changed)]);
}

/// Whether the receive loop could open a message now.
async fn can_receive(rules: &Rules) -> bool {
    let lock = rules.guarded(Use::Receiving).await.session_lock();
    let wait = std::time::Duration::from_millis(100);
    tokio::time::timeout(wait, lock.acquire()).await.is_ok()
}

/// What presage does with our store for one message that it sends.
async fn sending_sessions(rules: &Rules) -> SendingSessions<GuardedProtocolStore> {
    let store = rules.guarded(Use::Sending).await;
    SendingSessions::new(store.aci_protocol_store(), store.session_lock())
}

/// Sending and receiving have a store each on the same connections. At once,
/// they would undo each other's step, and messages get lost.
#[tokio::test]
async fn nothing_is_received_while_a_message_is_encrypted() {
    let rules = Rules::new().await;
    let key = first_key(&rules.store, Alice).await;
    set_session(&rules.store, Alice, 1, &key).await;
    let address = id(Alice).to_protocol_address(1u32.try_into().unwrap());

    let mut sessions = sending_sessions(&rules).await;
    let session = sessions.load_session(&address).await.unwrap().unwrap();
    assert!(!can_receive(&rules).await);
    sessions.store_session(&address, &session).await.unwrap();
    assert!(can_receive(&rules).await, "it is on its way");
}

/// Our store hides the connection of a held person and refuses their key.
/// Neither may leave the receive loop waiting.
#[tokio::test]
async fn a_message_that_is_held_does_not_stop_receiving() {
    let rules = Rules::new().await;
    rules.verify(Alice).await;
    let key = new_key(9);
    set_session(&rules.store, Alice, 1, &key).await;
    let address = id(Alice).to_protocol_address(1u32.try_into().unwrap());

    let sessions = sending_sessions(&rules).await;
    assert!(sessions.load_session(&address).await.unwrap().is_none());
    assert!(can_receive(&rules).await, "their new key is fetched");
    let trusted = sessions.is_trusted_identity(&address, &key, Direction::Sending);
    assert!(!trusted.await.unwrap());
    assert!(can_receive(&rules).await, "it was refused");
}

/// Their old devices keep connections with the old key. Used, they would
/// hold every message for good, as only the server says that they are gone.
#[tokio::test]
async fn a_connection_with_a_key_that_is_not_allowed_is_not_used() {
    let rules = Rules::new().await;
    let first = first_key(&rules.store, Alice).await;
    let second = new_key(9);
    set_session(&rules.store, Alice, 1, &second).await;
    set_session(&rules.store, Alice, 2, &first).await;
    let device = |n: u32| id(Alice).to_protocol_address(n.try_into().unwrap());
    let sending = rules.guarded(Use::Sending).await.aci_protocol_store();
    let receiving = rules.guarded(Use::Receiving).await.aci_protocol_store();
    let devices = async |store: &GuardedProtocolStore| {
        let subs = store.get_sub_device_sessions(&id(Alice)).await.unwrap();
        let main = store.load_session(&device(1)).await.unwrap().is_some();
        let sub = store.load_session(&device(2)).await.unwrap().is_some();
        (main, sub, subs.len())
    };
    // Never verified: both are used.
    assert_eq!(devices(&sending).await, (true, true, 1));
    rules.verify(Alice).await;
    rules.meet(Alice, &second).await;
    rules.send_anyway(&[(Alice, &second)]).await.unwrap();
    assert_eq!(devices(&sending).await, (true, false, 0));
    assert_eq!(
        devices(&receiving).await,
        (true, true, 1),
        "what they send is read"
    );
}

// --- the notice ---

#[tokio::test]
async fn a_change_is_news_once_and_a_first_key_is_not() {
    let mut rules = Rules::new().await;
    let first = first_key(&rules.store, Alice).await;
    let in_both = |who: Who| {
        let people = vec![who.key().to_string()];
        Some((people.clone(), vec![(group_id(), people)]))
    };
    assert_eq!(rules.news().await, None, "the first run");
    rules.meet(Alice, &first).await;
    assert_eq!(rules.news().await, None, "the same key");

    // Change, back again, and another change. After a restart it is known.
    for key in [&new_key(9), &first, &new_key(8)] {
        rules.meet(Alice, key).await;
        rules.meet(Alice, key).await;
        assert_eq!(rules.news().await, in_both(Alice));
        assert_eq!(rules.news().await, None);
        rules.restart().await;
        assert_eq!(rules.news().await, None);
    }
    // While siggy was closed, and for someone known by uuid.
    set_key(&rules.store, Carol, &new_key(7)).await;
    rules.restart().await;
    assert_eq!(rules.news().await, in_both(Carol));
    rules.restart().await;
    assert_eq!(rules.news().await, None);

    // Noticed, but siggy ended before it could say so.
    rules.meet(Alice, &new_key(6)).await;
    rules.restart().await;
    assert_eq!(rules.news().await, in_both(Alice));
}

/// The first key of someone new is written down soon, not at once: the first
/// message to a big group has many. What changes is written at once.
#[tokio::test]
async fn a_first_key_is_stored_with_the_next_check() {
    let mut rules = Rules::new().await;
    let stranger: Uuid = "11111111-2222-4333-8444-555555555555".parse().unwrap();
    let id = ServiceId::from(Aci::from(stranger));
    let address = id.to_protocol_address(1u32.try_into().unwrap());
    let mut store = rules.guarded(Use::Sending).await.aci_protocol_store();
    store.save_identity(&address, &new_key(5)).await.unwrap();
    let (events, _keep) = mpsc::unbounded_channel();
    rules
        .identities
        .check(&rules.store, uuid(Me), &events)
        .await;
    let file = std::fs::read_to_string(rules.file()).unwrap();
    assert!(file.contains(&hex(&new_key(5)).replace(' ', "")));
    assert_eq!(rules.news().await, None);
    rules.restart().await;
    let mut store = rules.guarded(Use::Sending).await.aci_protocol_store();
    store.save_identity(&address, &new_key(6)).await.unwrap();
    let file = std::fs::read_to_string(rules.file()).unwrap();
    for key in [new_key(5), new_key(6)] {
        assert!(file.contains(&hex(&key).replace(' ', "")));
    }
    // Known by nothing but their uuid, and in no chat.
    let news = Some((vec![stranger.to_string()], Vec::new()));
    assert_eq!(rules.news().await, news);
}

/// Our own devices, and the identity that belongs to a phone number: a PNI
/// has a key of its own.
#[tokio::test]
async fn our_own_keys_and_pni_keys_are_no_news() {
    let mut rules = Rules::new().await;
    rules.meet(Me, &new_key(9)).await;
    let mut store = rules.guarded(Use::Receiving).await.aci_protocol_store();
    let pni = ServiceId::from(Pni::from(uuid(Alice)));
    let pni = pni.to_protocol_address(1u32.try_into().unwrap());
    for key in [new_key(8), new_key(7)] {
        store.save_identity(&pni, &key).await.unwrap();
    }
    assert_eq!(rules.news().await, None);
    rules.restart().await;
    assert_eq!(rules.news().await, None);
    assert_eq!(rules.held(&[Me, Alice]).await, NOBODY);
}

/// All devices of a person have the same key, but a device that is gone may
/// still have a connection with the old one. Using it is no change back.
#[tokio::test]
async fn an_old_connection_is_no_news() {
    let mut rules = Rules::new().await;
    let first = first_key(&rules.store, Alice).await;
    set_session(&rules.store, Alice, 2, &first).await;
    rules.meet(Alice, &new_key(9)).await;
    assert!(rules.news().await.is_some());
    let mut store = rules.guarded(Use::Sending).await.aci_protocol_store();
    let second_device = id(Alice).to_protocol_address(2u32.try_into().unwrap());
    store.save_identity(&second_device, &first).await.unwrap();
    assert_eq!(rules.news().await, None);
    rules.restart().await;
    assert_eq!(rules.news().await, None);
    rules.meet(Alice, &new_key(9)).await;
    assert_eq!(rules.news().await, None);
}

/// Everyone at once is one event, with one entry per chat.
#[tokio::test]
async fn many_changes_are_one_event() {
    let rules = Rules::new().await;
    rules.meet(Alice, &new_key(9)).await;
    rules.meet(Carol, &new_key(8)).await;
    let (mut people, groups) = rules.news().await.unwrap();
    people.sort();
    assert_eq!(people, [Alice.key(), Carol.key()]);
    assert_eq!(groups.len(), 1);
    assert_eq!((&*groups[0].0, groups[0].1.len()), (&*group_id(), 2));
}

// --- the whole way ---

struct Rig {
    app: App,
    dir: PathBuf,
    file: PathBuf,
    store: SqliteStore,
    backend: NativeBackend,
    events: mpsc::UnboundedSender<EngineEvent>,
    _status: watch::Sender<EngineStatus>,
    commands: mpsc::UnboundedReceiver<SendCommand>,
    /// For the next [`Rig::run`].
    devices: HashMap<Uuid, (IdentityKey, Vec<u8>)>,
    offline: Vec<Uuid>,
    meanwhile: Option<Box<dyn FnOnce() + Send>>,
    /// What people got so far, us included, and with which key.
    arrived: Vec<(Uuid, IdentityKey, ContentBody)>,
    uploads: usize,
    fetches: usize,
}

fn open(dir: &std::path::Path) -> App {
    let db = Database::open(&dir.join("siggy.db")).unwrap();
    let mut app = App::new(Me.key().to_string(), db, &dir.join("config.toml"));
    app.load_from_db().unwrap();
    app
}

impl Rig {
    /// In the chat `chat` (an id in the app).
    async fn new(chat: &str) -> Self {
        let dir = crate::test_support::test_tempdir();
        let file = linked_store(&dir).await;
        let store = fx::open_store(&dir).await;
        set_keys(&store).await;
        let mut app = open(&dir);
        send_directory(&mut app);
        let is_group = chat == group_id();
        app.store
            .get_or_create_conversation(chat, chat, is_group, &app.db);
        app.active_conversation = Some(chat.to_string());
        app.status_message.clear();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (status, status_rx) = watch::channel(EngineStatus::Connected);
        let (command_tx, commands) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, command_tx));
        let mut rig = Self {
            app,
            dir,
            file,
            store,
            backend,
            events,
            _status: status,
            commands,
            devices: HashMap::new(),
            offline: Vec::new(),
            meanwhile: None,
            arrived: Vec::new(),
            uploads: 0,
            fetches: 0,
        };
        rig.notice().await;
        rig
    }

    async fn dispatch(&mut self, request: SendRequest) {
        self.backend.dispatch(&mut self.app, request).await;
    }

    /// Type `line` and press Enter. Returns the message's time here.
    async fn say(&mut self, line: &str) {
        self.app.input.buffer = line.to_string();
        self.app.input.cursor = line.len();
        let request = self.app.handle_input().expect("a request");
        self.dispatch(request).await;
        self.run();
    }

    async fn press(&mut self, keys: &str) {
        for key in keys.chars() {
            if let (_, Some(request)) = self.app.handle_overlay_key(KeyCode::Char(key)) {
                self.dispatch(request).await;
                self.run();
            }
        }
    }

    /// The real send loop, just started, answers what it was asked so far.
    fn run(&mut self) {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let engine = self.backend.engine.as_mut().unwrap();
        engine.commands = command_tx;
        let silent = engine.silent.clone();
        let commands = std::mem::replace(&mut self.commands, command_rx);
        let events = self.events.clone();
        let file = self.file.clone();
        let (devices, offline) = (self.devices.clone(), self.offline.clone());
        let meanwhile = self.meanwhile.take();
        let engine = EngineThread::spawn("test-send", move || async move {
            server(|s| {
                *s = Server {
                    devices,
                    offline: offline.into_iter().collect(),
                    ..Default::default()
                };
                s.meanwhile = meanwhile.map(|f| f as Box<dyn FnOnce()>);
            });
            let (tx, mut answers) = mpsc::unbounded_channel();
            let identities = Arc::new(Identities::open(&file));
            send::run_send_loop(file, commands, tx, identities.clone(), silent).await;
            // Typing and receipts have no answer. Each has a manager, and so
            // a share of this.
            while Arc::strong_count(&identities) > 1 {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            while let Some(answer) = answers.recv().await {
                events.send(answer).ok().unwrap();
            }
            server(|s| (std::mem::take(&mut s.arrived), s.uploads, s.fetches))
        });
        let (arrived, uploads, fetches) = engine.unwrap().join().unwrap();
        self.arrived.extend(arrived);
        self.uploads += uploads;
        self.fetches += fetches;
        self.backend.drain_events(&mut self.app);
        assert!(
            self.app.pending.sends.is_empty(),
            "every request is answered"
        );
        assert!(
            self.app.pending.undos.is_empty(),
            "every request is answered"
        );
    }

    /// The engine starts, looks at the keys and says what is new.
    async fn notice(&mut self) {
        let identities = Identities::open(&self.file);
        identities.list(&self.store, uuid(Me)).await.unwrap();
        self.announce(&identities, None).await;
    }

    async fn announce(
        &mut self,
        identities: &Identities,
        item: Option<&presage::model::messages::Received>,
    ) {
        let journal = JournalWriter::open(&self.dir.join("siggy.db")).unwrap();
        let sinks = ItemSinks {
            journal: Some(&journal),
            events: &self.events,
        };
        let own = uuid(Me);
        let told = supervisor::announce(item, &self.store, own, identities, &sinks);
        told.await.unwrap();
    }

    async fn new_key(&mut self, who: Who, n: u8) {
        set_key(&self.store, who, &new_key(n)).await;
        self.notice().await;
        self.backend.drain_events(&mut self.app);
    }

    async fn verify(&mut self, who: Who) {
        let identities = Identities::open(&self.file);
        identities.look_at(vec![who.key().to_string()]);
        let list = identities.list(&self.store, uuid(Me)).await.unwrap();
        let info = list.into_iter().find(|i| i.person() == Some(who.key()));
        let number = info.unwrap().safety_number;
        let trust = identities.trust(&self.store, uuid(Me), who.key(), &number);
        trust.await.unwrap();
    }

    /// What `who` got, as text or kind of message.
    fn got(&self, who: Who) -> Vec<String> {
        let theirs = self.arrived.iter().filter(|(aci, _, _)| *aci == uuid(who));
        theirs.map(|(_, _, message)| kind(message)).collect()
    }

    /// The rows of the open chat, live and after a restart.
    fn rows(&self) -> Vec<(String, Option<MessageStatus>)> {
        let id = self.app.active_conversation.clone().unwrap();
        let rows = |app: &App| -> Vec<_> {
            let messages = app.store.conversations[&id].messages.iter();
            messages.map(|m| (m.body.clone(), m.status)).collect()
        };
        assert_eq!(shown(&self.app), shown(&open(&self.dir)));
        rows(&self.app)
    }

    fn status(&self) -> &str {
        &self.app.status_message
    }

    /// Send the last message again, by its action menu.
    async fn resend(&mut self) {
        let id = self.app.active_conversation.clone().unwrap();
        let messages = &self.app.store.conversations[&id].messages;
        let last = messages.iter().rposition(|m| !m.is_system);
        self.app.scroll.focused_index = last;
        let resend = crate::app::ActionMenuHint::Resend;
        let request = self.app.execute_action_by_hint(resend).expect("a resend");
        self.dispatch(request).await;
        self.run();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        crate::instance_lock::release_for_process(&super::store::lock_file_for(&self.file));
    }
}

fn kind(message: &ContentBody) -> String {
    use presage::libsignal_service::proto::sync_message::Content;
    let data = |m: &presage::libsignal_service::proto::DataMessage| {
        let kinds = [
            ("reaction", m.reaction.is_some()),
            ("delete", m.delete.is_some()),
            ("pin", m.pin_message.is_some()),
            ("unpin", m.unpin_message.is_some()),
            ("poll", m.poll_create.is_some()),
            ("vote", m.poll_vote.is_some()),
            ("poll end", m.poll_terminate.is_some()),
            ("file", !m.attachments.is_empty()),
            ("timer", m.body.is_none() && m.expire_timer.is_some()),
        ];
        let kind = kinds.iter().find(|(_, is)| *is).map(|(kind, _)| *kind);
        kind.map_or_else(|| m.body.clone().unwrap_or_default(), str::to_string)
    };
    match message {
        ContentBody::DataMessage(m) => data(m),
        ContentBody::EditMessage(m) => format!("edit: {}", data(m.data_message.as_ref().unwrap())),
        ContentBody::TypingMessage(_) => "typing".to_string(),
        ContentBody::ReceiptMessage(_) => "receipt".to_string(),
        ContentBody::SynchronizeMessage(m) => match &m.content {
            Some(Content::Sent(sent)) => match &sent.message {
                Some(m) => format!("sent {}", data(m)),
                None => "sent edit".to_string(),
            },
            _ => "sync".to_string(),
        },
        other => panic!("{other:?}"),
    }
}

const FAILED: Option<MessageStatus> = Some(MessageStatus::Failed);
const SENT: Option<MessageStatus> = Some(MessageStatus::Sent);
const NOTICE: &str = "\u{26A0} Safety number changed";

#[tokio::test]
async fn a_held_message_fails_and_goes_out_once_after_comparing() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.say("one").await;
    rig.new_key(Alice, 9).await;
    rig.say("two").await;
    let one = ("one".to_string(), SENT);
    let notice = (NOTICE.to_string(), None);
    let two = |status| ("two".to_string(), status);
    assert_eq!(rig.rows(), [one.clone(), notice.clone(), two(FAILED)]);
    assert_eq!(
        rig.status(),
        "Message not sent: the safety number of Alice changed. \
         Compare it in /verify, or choose there to send anyway"
    );
    assert_eq!(rig.got(Alice), ["one"]);
    assert_eq!(rig.got(Me), ["sent one"], "nor does our phone hear of it");

    rig.say("/verify").await;
    rig.press("vv").await;
    rig.app.close_overlay();
    rig.resend().await;
    assert_eq!(rig.rows(), [one, notice, two(SENT)]);
    assert_eq!(rig.got(Alice), ["one", "two"]);
    assert_eq!(rig.got(Me), ["sent one", "sent two"]);
    assert!(rig.arrived.last().unwrap().1 == rig.arrived[1].1);
}

/// `s` and a capital `Y`, which nobody types by accident.
#[tokio::test]
async fn a_held_message_goes_out_after_send_anyway() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.new_key(Alice, 9).await;
    rig.say("hello").await;
    rig.say("/verify").await;
    for keys in ["s", "Y", "sy", "ss", "sxY", "messY", "sjY"] {
        rig.press(keys).await;
        rig.press("x").await;
        let held = &rig.app.verify.identities[0];
        assert!(held.held, "{keys:?} is not a confirmation");
    }
    rig.press("sY").await;
    let status = rig.status();
    assert!(
        status.starts_with("You can send to Alice until"),
        "{status}"
    );
    let info = &rig.app.verify.identities[0];
    assert!(!info.held);
    assert_eq!(info.trust_level, TrustLevel::Untrusted);
    assert_eq!(rig.got(Alice), [""; 0], "nothing goes out by itself");
    rig.app.close_overlay();
    rig.resend().await;
    assert_eq!(rig.got(Alice), ["hello"]);

    // The next change holds again.
    rig.new_key(Alice, 8).await;
    rig.say("again").await;
    assert_eq!(rig.rows().last(), Some(&("again".to_string(), FAILED)));
    assert_eq!(rig.got(Alice), ["hello"]);
}

/// Where nobody is held, the keys do nothing.
#[tokio::test]
async fn send_anyway_is_only_offered_for_held_people() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.say("/verify").await;
    rig.press("sY").await;
    assert_eq!(rig.status(), "");
    assert!(!rig.app.verify.sending_anyway);
}

/// The key changes between the question and the answer, before or after siggy
/// has noticed.
#[tokio::test]
async fn send_anyway_is_refused_for_a_key_that_was_not_shown() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.new_key(Alice, 9).await;
    rig.say("/verify").await;
    rig.press("s").await;
    set_key(&rig.store, Alice, &new_key(8)).await;
    rig.press("Y").await;
    let status = rig.status();
    assert!(status.starts_with("Still held for Alice: "), "{status}");
    assert!(rig.app.verify.identities[0].held);

    rig.press("s").await;
    assert!(rig.app.verify.sending_anyway);
    set_key(&rig.store, Alice, &new_key(7)).await;
    rig.dispatch(SendRequest::ListIdentities).await;
    rig.run();
    assert!(!rig.app.verify.sending_anyway, "asks again");
    rig.press("Y").await;
    assert!(rig.app.verify.identities[0].held);
    rig.app.close_overlay();
    rig.say("hello").await;
    assert_eq!(rig.got(Alice), [""; 0]);
}

#[tokio::test]
async fn someone_never_verified_gets_messages_with_a_notice_only() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.new_key(Alice, 9).await;
    rig.say("hello").await;
    let hello = ("hello".to_string(), SENT);
    assert_eq!(rig.rows(), [(NOTICE.to_string(), None), hello]);
    assert_eq!(rig.got(Alice), ["hello"]);
}

#[tokio::test]
async fn note_to_self_is_never_held() {
    let mut rig = Rig::new(Me.key()).await;
    rig.verify(Alice).await;
    rig.new_key(Alice, 9).await;
    set_key(&rig.store, Me, &new_key(8)).await;
    rig.notice().await;
    rig.say("note").await;
    assert_eq!(rig.rows(), [("note".to_string(), SENT)]);
    assert_eq!(rig.got(Me), ["sent note"]);
}

/// One of them, then both: the text names who, and one confirmation is for
/// all of them.
#[tokio::test]
async fn a_group_message_is_held_for_whoever_changed() {
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Alice).await;
    rig.verify(Carol).await;
    rig.new_key(Alice, 9).await;
    rig.say("one").await;
    let status = rig.status();
    assert!(
        status.contains("the safety number of Alice changed"),
        "{status}"
    );
    assert!(rig.arrived.is_empty(), "nobody gets it, nor our phone");

    rig.new_key(Carol, 8).await;
    rig.say("two").await;
    let both = format!("the safety numbers of Alice and {} changed", Carol.key());
    let other = format!("the safety numbers of {} and Alice changed", Carol.key());
    let status = rig.status().to_string();
    assert!(
        status.contains(&both) || status.contains(&other),
        "{status}"
    );

    rig.say("/verify").await;
    rig.press("sY").await;
    let status = rig.status().to_string();
    assert!(
        status.contains("Alice") && status.contains(Carol.key()),
        "{status}"
    );
    rig.app.close_overlay();
    rig.resend().await;
    assert_eq!(
        (rig.got(Alice), rig.got(Carol)),
        (vec!["two".to_string()], vec!["two".to_string()])
    );
    let bodies: Vec<_> = rig
        .rows()
        .into_iter()
        .filter(|(_, s)| s.is_some())
        .collect();
    assert_eq!(
        bodies,
        [("one".to_string(), FAILED), ("two".to_string(), SENT)]
    );
}

/// Verified people in the group who didn't change hold nothing, and neither
/// do people who changed but were never verified.
#[tokio::test]
async fn a_group_is_not_held_for_people_never_verified() {
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Alice).await;
    rig.new_key(Carol, 9).await;
    rig.say("hello").await;
    assert_eq!((rig.got(Alice).len(), rig.got(Carol).len()), (1, 1));
}

/// The four ways in which the key can change in the middle of a send.
#[tokio::test]
async fn a_key_that_changes_during_the_send_gets_nothing() {
    enum Way {
        NoConnection,
        NewDevice,
        StaleDevice,
        MessageMeanwhile,
    }
    use Way::*;
    for way in [NoConnection, NewDevice, StaleDevice, MessageMeanwhile] {
        for verified in [true, false] {
            let mut rig = Rig::new(Alice.key()).await;
            let first = first_key(&rig.store, Alice).await;
            let second = new_key(9);
            if verified {
                rig.verify(Alice).await;
            }
            let mut devices = vec![1];
            match way {
                NoConnection => {}
                NewDevice => {
                    set_session(&rig.store, Alice, 1, &first).await;
                    devices.push(2);
                }
                StaleDevice => set_session(&rig.store, Alice, 1, &first).await,
                MessageMeanwhile => {
                    set_session(&rig.store, Alice, 1, &first).await;
                    let store = rig.store.clone();
                    rig.meanwhile = Some(Box::new(move || {
                        // As the receive loop does it.
                        tokio::task::spawn_local(async move {
                            set_key(&store, Alice, &new_key(9)).await;
                            set_session(&store, Alice, 1, &new_key(9)).await;
                        });
                    }));
                }
            }
            rig.devices.insert(uuid(Alice), (second, devices));
            rig.say("secret").await;
            let status = rig.rows().last().unwrap().1;
            if !verified {
                assert_eq!((status, rig.got(Alice).len()), (SENT, 1));
                assert!(rig.arrived[0].1 == second);
                continue;
            }
            assert_eq!(status, FAILED);
            assert!(rig.arrived.is_empty(), "nor does our phone hear of it");
            let text = rig.status();
            assert!(
                text.contains("the safety number of Alice changed"),
                "{text}"
            );

            // The new number is there to be confirmed, and then it goes out.
            rig.say("/verify").await;
            assert_eq!(rig.app.verify.identities[0].fingerprint, hex(&second));
            rig.press("sY").await;
            rig.app.close_overlay();
            rig.resend().await;
            assert_eq!(rig.got(Alice), ["secret"]);
            assert!(rig.arrived[0].1 == second);
        }
    }
}

/// In a group the others may have it already. Whoever changed doesn't.
#[tokio::test]
async fn a_key_that_changes_during_a_group_send_misses_that_member() {
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Carol).await;
    rig.devices.insert(uuid(Carol), (new_key(9), vec![1]));
    rig.say("hello").await;
    assert_eq!((rig.got(Alice).len(), rig.got(Carol).len()), (1, 0));
    assert_eq!(rig.got(Me), ["sent hello"]);
    assert_eq!(rig.rows().last().unwrap().1, SENT);
    let status = rig.status();
    assert!(status.starts_with("Not delivered to 1 of 2: "), "{status}");
    assert!(status.contains(Carol.key()), "{status}");

    // Nobody else can be reached: it has failed, and our phone isn't told.
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Alice).await;
    rig.verify(Carol).await;
    rig.devices.insert(uuid(Alice), (new_key(9), vec![1]));
    rig.devices.insert(uuid(Carol), (new_key(8), vec![1]));
    rig.say("hello").await;
    assert!(rig.arrived.is_empty());
    let status = rig.status();
    assert!(status.contains("the safety numbers of"), "{status}");
}

/// The key turns out to have changed long after siggy gave up waiting. The
/// request still has one end, and the message can be sent again.
#[tokio::test]
async fn a_held_message_can_be_overdue_first() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.app.input.buffer = "hello".to_string();
    rig.app.input.cursor = 5;
    let request = rig.app.handle_input().unwrap();
    rig.dispatch(request).await;
    let Ok(SendCommand::Message {
        token,
        timestamp_ms,
        ..
    }) = rig.commands.try_recv()
    else {
        panic!("not sent");
    };
    let quick = std::time::Duration::from_millis(5);
    let people = [(uuid(Alice), Held::Changed)];
    let held = super::delivery::held(&rig.store, &people).await;
    let send = async {
        tokio::time::sleep(quick * 10).await;
        Err::<(), _>(held)
    };
    let events = rig.events.clone();
    send::drive_send_within(quick, send, token, timestamp_ms, events).await;
    rig.backend.drain_events(&mut rig.app);
    assert!(rig.app.pending.sends.is_empty());
    assert_eq!(rig.rows(), [("hello".to_string(), FAILED)]);
    let status = rig.status();
    assert!(
        status.contains("the safety number of Alice changed"),
        "{status}"
    );
    rig.resend().await;
    assert_eq!(rig.rows(), [("hello".to_string(), SENT)]);
    assert_eq!(rig.got(Alice), ["hello"]);
}

/// Offline is not held: the text says what is wrong.
#[tokio::test]
async fn a_send_that_fails_otherwise_is_not_called_held() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.offline.push(uuid(Alice));
    rig.say("hello").await;
    let status = rig.status();
    assert!(status.contains("could not be reached"), "{status}");
}

#[tokio::test]
async fn a_held_edit_brings_back_the_old_text() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.say("old").await;
    rig.new_key(Alice, 9).await;
    let id = Alice.key().to_string();
    let edit = |rig: &mut Rig| {
        let messages = &rig.app.store.conversations[&id].messages;
        let message = messages.iter().find(|m| !m.is_system).unwrap();
        rig.app.editing_message = Some(EditTarget {
            timestamp_ms: message.timestamp_ms,
            conv_id: id.clone(),
            original: message.body.clone(),
        });
    };
    edit(&mut rig);
    rig.say("new").await;
    assert_eq!(rig.rows()[0], ("old".to_string(), SENT));
    assert_eq!(rig.got(Alice), ["old"]);
    // What was typed is back, ready for Enter.
    assert_eq!(rig.app.input.buffer, "new");
    assert!(rig.app.editing_message.is_some());
    let status = rig.status();
    assert!(
        status.starts_with("Edit not sent: the safety number of Alice"),
        "{status}"
    );

    // Something else is in the way: the text is one key away.
    edit(&mut rig);
    rig.app.input.buffer = "newer".to_string();
    rig.app.input.cursor = 5;
    let request = rig.app.handle_input().unwrap();
    rig.dispatch(request).await;
    rig.app.input.buffer = "a draft".to_string();
    rig.run();
    assert_eq!(rig.app.input.buffer, "a draft");
    assert_eq!(rig.app.input.history.last().unwrap(), "newer");
    let status = rig.status();
    assert!(status.contains("Up brings back what you typed"), "{status}");
}

#[tokio::test]
async fn a_held_poll_is_sent_again_whole() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.new_key(Alice, 9).await;
    rig.say("/poll \"Lunch?\" \"Yes\" \"No\"").await;
    assert_eq!(rig.rows().last().unwrap().1, FAILED);
    assert!(rig.arrived.is_empty());
    rig.say("/verify").await;
    rig.press("sY").await;
    rig.app.close_overlay();
    rig.resend().await;
    let (_, _, ContentBody::DataMessage(message)) = &rig.arrived[0] else {
        panic!("not a poll");
    };
    let poll = message.poll_create.as_ref().unwrap();
    assert_eq!(poll.question.as_deref(), Some("Lunch?"));
    assert_eq!(poll.options, ["Yes", "No"]);
}

/// The file isn't uploaded, and is still there for the resend.
#[tokio::test]
async fn a_held_attachment_is_not_uploaded() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.verify(Alice).await;
    rig.new_key(Alice, 9).await;
    let file = rig.app.paste_temp_path.join("photo.txt");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "x").unwrap();
    rig.app.pending_attachment = Some(file.clone());
    rig.say("look").await;
    assert_eq!((rig.uploads, rig.arrived.len()), (0, 0));
    assert_eq!(rig.rows().last().unwrap().1, FAILED);
    assert!(file.exists());
    rig.say("/verify").await;
    rig.press("sY").await;
    rig.app.close_overlay();
    rig.resend().await;
    assert_eq!((rig.uploads, rig.got(Alice)), (1, vec!["file".to_string()]));
}

/// Everything else that siggy sends to people. What has content waits, and
/// what shows already is undone. A delete goes out: it only takes back.
#[tokio::test]
async fn what_else_is_held() {
    for chat in [Alice.key().to_string(), group_id()] {
        let is_group = chat == group_id();
        let mut rig = Rig::new(&chat).await;
        rig.verify(Alice).await;
        rig.say("mine").await;
        let ts = rig.app.store.conversations[&chat].messages[0].timestamp_ms;
        rig.new_key(Alice, 9).await;
        rig.arrived.clear();
        rig.fetches = 0;
        let before = rig.rows();

        rig.app.scroll.focused_index = Some(0);
        let request = rig.app.prepare_reaction_send_emoji("\u{1F44D}");
        rig.dispatch(request.unwrap()).await;
        rig.run();
        let status = rig.status().to_string();
        assert_eq!(
            status,
            "error: Reaction not sent: a safety number has changed, see /verify"
        );
        let message = |rig: &Rig| rig.app.store.conversations[&chat].messages[0].clone();
        assert!(message(&rig).reactions.is_empty(), "it isn't shown as sent");

        let (author, recipient) = (Me.key().to_string(), chat.clone());
        rig.dispatch(SendRequest::Pin {
            recipient: recipient.clone(),
            is_group,
            target_author: author,
            target_timestamp: ts,
            pin_duration: -1,
        })
        .await;
        rig.run();
        let status = rig.status().to_string();
        assert!(status.contains("not pinned: a safety number"), "{status}");
        assert!(!message(&rig).is_pinned);

        if !is_group {
            rig.dispatch(SendRequest::UpdateExpiration {
                conv_id: recipient.clone(),
                is_group,
                seconds: 60,
            })
            .await;
            rig.run();
            let status = rig.status().to_string();
            assert!(
                status.contains("timer not sent: a safety number"),
                "{status}"
            );
        }
        rig.app.status_message.clear();
        for stop in [false, true] {
            rig.dispatch(SendRequest::Typing {
                recipient: recipient.clone(),
                is_group,
                stop,
            })
            .await;
        }
        rig.dispatch(SendRequest::ReadReceipt(ReadReceipt {
            recipient: Alice.key().to_string(),
            timestamps: vec![T as i64],
            conv_id: String::new(),
        }))
        .await;
        rig.run();
        assert_eq!(rig.status(), "", "nobody waits for these");
        assert!(rig.arrived.is_empty(), "{:?}", rig.got(Alice));
        assert_eq!(rig.fetches, 0, "no key is fetched for what is held");
        assert_eq!(rig.rows().len(), before.len());

        // To ourselves, and a delete, which everybody gets.
        rig.dispatch(SendRequest::ReadSync {
            messages: vec![(Alice.key().to_string(), T as i64)],
        })
        .await;
        rig.dispatch(SendRequest::RemoteDelete {
            recipient,
            is_group,
            target_timestamp: ts,
        })
        .await;
        rig.run();
        assert_eq!(rig.got(Alice), ["delete"]);
        assert_eq!(rig.got(Carol).len(), usize::from(is_group));
        let mut ours = rig.got(Me);
        ours.sort();
        assert_eq!(ours, ["sent delete", "sync"]);
    }
}

/// The engine reports nothing when these have worked, so quitting asks
/// whether it is still busy with them (#1042).
#[tokio::test]
async fn quitting_waits_for_what_has_no_answer() {
    let chat = Alice.key().to_string();
    let mut rig = Rig::new(&chat).await;
    rig.say("mine").await;
    let ts = rig.app.store.conversations[&chat].messages[0].timestamp_ms;
    let broken = rig.dir.join("broken.sqlite");
    std::fs::write(&broken, b"this is not a sqlite database").unwrap();

    let react = |app: &mut App| {
        app.scroll.focused_index = Some(0);
        app.prepare_reaction_send_emoji("\u{1F44D}").unwrap()
    };
    type Ask<'a> = &'a dyn Fn(&mut App) -> SendRequest;
    let asks: [Ask; 4] = [
        &react,
        &|_| SendRequest::UpdateExpiration {
            conv_id: chat.clone(),
            is_group: false,
            seconds: 60,
        },
        &|_| SendRequest::MessageRequestResponse {
            recipient: chat.clone(),
            is_group: false,
            response_type: "accept".to_string(),
        },
        &|_| SendRequest::RemoteDelete {
            recipient: chat.clone(),
            is_group: false,
            target_timestamp: ts,
        },
    ];
    let file = rig.file.clone();
    // Whether each counted while it was being sent.
    let during = Arc::new(std::sync::Mutex::new(Vec::new()));
    for ask in asks {
        // Also if the engine can't even begin.
        for store in [&broken, &file] {
            rig.file = store.clone();
            assert!(!rig.backend.has_silent_requests());
            let request = ask(&mut rig.app);
            let what = request.kind_name();
            rig.dispatch(request).await;
            assert!(rig.backend.has_silent_requests(), "{what} is queued");
            let silent = rig.backend.engine.as_ref().unwrap().silent.clone();
            let seen = during.clone();
            rig.meanwhile = Some(Box::new(move || {
                seen.lock().unwrap().push((what, silent.are_on_their_way()));
            }));
            rig.run();
            assert!(!rig.backend.has_silent_requests(), "{what} is done");
        }
    }
    // The answer to a request goes to ourselves only, which isn't watched.
    let sent = ["reactions", "disappearing-message timers", "deletes"];
    assert_eq!(*during.lock().unwrap(), sent.map(|what| (what, true)));

    // Nobody waits for these.
    rig.dispatch(SendRequest::Typing {
        recipient: chat.clone(),
        is_group: false,
        stop: false,
    })
    .await;
    rig.dispatch(SendRequest::ReadReceipt(ReadReceipt {
        recipient: chat.clone(),
        timestamps: vec![T as i64],
        conv_id: chat.clone(),
    }))
    .await;
    assert!(!rig.backend.has_silent_requests());
}

/// Typing in a group with nobody held, and receipts to someone unheld.
#[tokio::test]
async fn small_things_still_go_out() {
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Alice).await;
    rig.dispatch(SendRequest::Typing {
        recipient: group_id(),
        is_group: true,
        stop: false,
    })
    .await;
    rig.dispatch(SendRequest::ReadReceipt(ReadReceipt {
        recipient: Alice.key().to_string(),
        timestamps: vec![T as i64],
        conv_id: String::new(),
    }))
    .await;
    rig.run();
    let mut got = rig.got(Alice);
    got.sort();
    assert_eq!(got, ["receipt", "typing"]);
    assert_eq!(rig.got(Carol), ["typing"]);
}

/// Without the trust file the text says why.
#[tokio::test]
async fn the_text_says_if_siggy_does_not_know() {
    let mut rig = Rig::new(Alice.key()).await;
    std::fs::write(rig.dir.join("identity-trust.json"), "{").unwrap();
    rig.say("hello").await;
    let status = rig.status();
    assert_eq!(
        status,
        "Message not sent: siggy can't read whether you verified Alice. \
         Compare the number in /verify, or choose there to send anyway"
    );
}

/// The notice, live and after a restart, once, and where it belongs.
#[tokio::test]
async fn the_notice_is_in_the_chats_that_exist() {
    let mut rig = Rig::new(Alice.key()).await;
    rig.say("hello").await;
    let chats = |app: &App| {
        let mut chats: Vec<_> = app.store.conversations.keys().cloned().collect();
        chats.sort();
        chats
    };
    let before = chats(&rig.app);
    assert!(before.contains(&group_id()));
    assert!(!before.contains(&Carol.key().to_string()));
    rig.app.active_conversation = None;
    set_key(&rig.store, Alice, &new_key(9)).await;
    set_key(&rig.store, Carol, &new_key(8)).await;
    rig.notice().await;
    rig.notice().await;
    rig.backend.drain_events(&mut rig.app);
    rig.notice().await;
    rig.backend.drain_events(&mut rig.app);

    assert_eq!(chats(&rig.app), before, "no chat is made for Carol");
    for app in [&rig.app, &open(&rig.dir)] {
        let notices = |id: &str| -> Vec<String> {
            let messages = app.store.conversations[id].messages.iter();
            let system = messages.filter(|m| m.is_system);
            system.map(|m| m.body.clone()).collect()
        };
        assert_eq!(notices(Alice.key()), [NOTICE]);
        let [group] = &notices(&group_id())[..] else {
            panic!("one line for both");
        };
        assert!(
            group.starts_with("\u{26A0} Safety numbers changed: "),
            "{group}"
        );
        assert!(
            group.contains("Alice") && group.contains(Carol.key()),
            "{group}"
        );
        let unread = app.store.conversations.values().map(|c| c.unread);
        assert_eq!(unread.sum::<usize>(), 0);
    }
    assert_eq!(shown(&rig.app), shown(&open(&rig.dir)));
}

/// siggy ends after the engine has noticed and before the app has stored it.
#[tokio::test]
async fn a_notice_survives_a_crash_and_shows_once() {
    let mut rig = Rig::new(Alice.key()).await;
    set_key(&rig.store, Alice, &new_key(9)).await;
    rig.notice().await;
    let mut app = open(&rig.dir);
    super::replay_journal(&mut app);
    let count = |app: &App| {
        let messages = app.store.conversations[Alice.key()].messages.iter();
        messages.filter(|m| m.body == NOTICE).count()
    };
    assert_eq!(count(&app), 1);
    // The engine ended before it had noted that it told the app: it does so
    // again.
    let message = app.store.conversations[Alice.key()]
        .messages
        .last()
        .unwrap();
    app.handle_signal_event(SignalEvent::KeysChanged {
        people: vec![Alice.key().to_string()],
        groups: Vec::new(),
        timestamp_ms: message.timestamp_ms,
    });
    assert_eq!(count(&app), 1);
    assert_eq!(count(&open(&rig.dir)), 1);
}

/// It stands before the message that brought the new key.
#[tokio::test]
async fn the_notice_comes_before_the_message_with_the_new_key() {
    let mut rig = Rig::new(Alice.key()).await;
    let now = chrono::Utc::now().timestamp_millis() as u64;
    for (sent, before) in [(now - 500, true), (now - 7_200_000, false)] {
        let item = received(Alice, sent, text("hi").0);
        let key = if before { new_key(9) } else { new_key(8) };
        set_key(&rig.store, Alice, &key).await;
        let identities = Identities::open(&rig.file);
        identities.list(&rig.store, uuid(Me)).await.unwrap();
        rig.announce(&identities, Some(&item)).await;
        rig.backend.drain_events(&mut rig.app);
        let messages = &rig.app.store.conversations[Alice.key()].messages;
        let notice = messages.last().unwrap().timestamp_ms as u64;
        // An old message is far up in the chat. The notice isn't.
        assert_eq!(notice == sent, before);
        assert!(notice >= sent);
    }
}

/// `--send`: there is nobody to ask.
#[tokio::test]
async fn the_send_mode_says_why_and_fails() {
    let missed = super::delivery::held;
    let rules = Rules::new().await;
    for (held, expected) in [(Held::Changed, "changed"), (Held::Unknown, "can't read")] {
        let super::delivery::Missed::Everyone(why) =
            missed(&rules.store, &[(uuid(Alice), held)]).await
        else {
            panic!("nobody gets it");
        };
        let text = crate::handlers::outcome::held_text(&why).unwrap();
        assert!(text.contains(Alice.key()), "{text}");
        assert!(
            text.contains(expected) && text.contains("/verify"),
            "{text}"
        );
    }
}

/// A verified overlay on the screen offers it, and names whom it is for.
#[tokio::test]
async fn the_overlay_names_whom_it_asks_about() {
    let mut rig = Rig::new(&group_id()).await;
    rig.verify(Alice).await;
    rig.verify(Carol).await;
    rig.new_key(Alice, 9).await;
    rig.say("/verify").await;
    assert!(rig.app.is_overlay(OverlayKind::Verify));
    rig.press("s").await;
    assert!(rig.app.verify.sending_anyway);
    let people = crate::handlers::keys::held_in_overlay(&rig.app);
    let people: Vec<_> = people.iter().map(|i| i.person().unwrap()).collect();
    assert_eq!(people, [Alice.key()]);
}
