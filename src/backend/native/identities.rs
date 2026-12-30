//! Identity keys, safety numbers and who is verified (#999).
//!
//! Everyone has an identity key, and a safety number stands for two people's
//! keys. If both see the same number, nobody sits between them. "Verified"
//! therefore always means one key: with a new key they are not verified.
//!
//! Where the pieces live:
//! - presage's `identities` table has the key that a message was last sent or
//!   received with. A new key replaces the old one without a word, because
//!   siggy opens the store with `OnNewIdentity::Trust`.
//! - presage's contacts have what the phone says about a key (`verified`,
//!   from the storage service at every session start). The phone's word on a
//!   key goes: siggy doesn't tell it anything, so siggy must not say something
//!   else.
//! - [`Identities`] has the keys that were verified in siggy, in a file beside
//!   the account store. They count on this device only. presage's own table is
//!   no place for them: the next storage sync overwrites it.
//!
//! In doubt nobody is verified: an unreadable file, two accounts with one
//! number, or a connection that was made with another key.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto::verified::State;
use presage::libsignal_service::protocol::{
    Aci, Fingerprint, IdentityKey, IdentityKeyStore, ServiceId, SessionStore, SignalProtocolError,
};
use presage::libsignal_service::push_service::DEFAULT_DEVICE_ID;
use presage::libsignal_service::session_store::SessionStoreExt;
use presage::model::messages::Received;
use presage::store::{ContentsStore, Store};
use presage_store_sqlite::SqliteStore;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::debug_log;
use crate::signal::types::{IdentityInfo, SignalEvent, TrustLevel};

use super::send::without_ids;
use super::supervisor::{EngineEvent, contact_e164};

/// What official clients and signal-cli (`Utils.getFingerprint`) use.
const ITERATIONS: u32 = 5200;
/// The people are named by their ACIs. (Version 1 used phone numbers.)
const VERSION: u32 = 2;

pub(super) const CHANGED: &str = "the safety number has changed, compare it again";
const NO_KEY: &str = "no key of theirs is known yet";
const TWO_ACCOUNTS: &str = "two Signal accounts have this number";
const PHONE_DISAGREES: &str = "your phone has this key as not verified, verify it there";
const OTHER_CONNECTION: &str =
    "messages still use another key of theirs, send one and compare the number again";
const NOT_READ: &str = "the account store can't be read";
const NOT_STORED: &str = "it can't be stored";

/// The 60 digits for two people, each an id and an identity key. Both sides
/// get the same ones. `None` never happens with [`ITERATIONS`].
pub(super) fn fingerprint(
    own: (&[u8], &IdentityKey),
    theirs: (&[u8], &IdentityKey),
) -> Option<String> {
    Fingerprint::new(VERSION, ITERATIONS, own.0, own.1, theirs.0, theirs.1)
        .and_then(|fingerprint| fingerprint.display_string())
        .ok()
}

/// The safety number of two accounts, as every Signal app shows it.
pub(super) fn safety_number(
    own: (Uuid, &IdentityKey),
    theirs: (Uuid, &IdentityKey),
) -> Option<String> {
    let id = |aci: Uuid| Aci::from(aci).service_id_binary();
    fingerprint((&id(own.0), own.1), (&id(theirs.0), theirs.1))
}

/// Without the people in it: libsignal's errors name them.
fn log_failed(what: &str, e: &dyn std::fmt::Display) {
    let e = without_ids(&e.to_string());
    debug_log::logf(format_args!("identities: {what} failed: {e}"));
}

fn hex(bytes: &[u8], separator: &str) -> String {
    let bytes: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    bytes.join(separator)
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// A key that the user verified in siggy.
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    /// The identity key in hex.
    key: String,
    /// They had another key since. That counts even if this one is back.
    changed: bool,
}

/// Who presage's store knows, by number and by group.
struct Person {
    aci: Uuid,
    number: Option<String>,
    /// The key that the phone's contact list names, and its state.
    phone: Option<(Vec<u8>, State)>,
}

impl Person {
    /// Their id in the app: the number, else the ACI.
    fn key(&self) -> String {
        self.number.clone().unwrap_or_else(|| self.aci.to_string())
    }

    /// What the phone says about `key`.
    fn phone_state(&self, key: &IdentityKey) -> Option<State> {
        let (named, state) = self.phone.as_ref()?;
        (**named == *key.serialize()).then_some(*state)
    }
}

/// Everyone in the store, contacts first, without ourselves.
async fn people(store: &SqliteStore, own_aci: Uuid) -> Result<Vec<Person>, String> {
    let contacts = store.contacts().await.map_err(|e| {
        log_failed("contacts read", &e);
        NOT_READ
    })?;
    let mut seen = HashSet::from([own_aci]);
    let mut people = Vec::new();
    for contact in contacts.flatten() {
        if !seen.insert(contact.uuid) {
            continue;
        }
        let state = State::try_from(contact.verified.state.unwrap_or_default());
        let named = contact.verified.identity_key.clone();
        people.push(Person {
            aci: contact.uuid,
            number: contact_e164(&contact),
            phone: named.map(|key| (key, state.unwrap_or_default())),
        });
    }
    match store.groups().await {
        Ok(groups) => {
            for member in groups.flatten().flat_map(|(_, group)| group.members) {
                let aci = Uuid::from(member.aci);
                if seen.insert(aci) {
                    people.push(Person {
                        aci,
                        number: None,
                        phone: None,
                    });
                }
            }
        }
        Err(e) => log_failed("groups read", &e),
    }
    Ok(people)
}

/// The key that presage has for them.
async fn current_key(
    store: &SqliteStore,
    aci: Uuid,
) -> Result<Option<IdentityKey>, SignalProtocolError> {
    let id = ServiceId::from(Aci::from(aci));
    let address = id.to_protocol_address(*DEFAULT_DEVICE_ID);
    store.aci_protocol_store().get_identity(&address).await
}

/// The keys that the connections with their devices were made with. Messages
/// go to these, whatever the `identities` table says: the storage service
/// overwrites that with the phone's key.
async fn connection_keys(
    store: &SqliteStore,
    aci: Uuid,
) -> Result<Vec<Vec<u8>>, SignalProtocolError> {
    let protocol = store.aci_protocol_store();
    let id = ServiceId::from(Aci::from(aci));
    let mut devices = protocol.get_sub_device_sessions(&id).await?;
    devices.push(*DEFAULT_DEVICE_ID);
    let mut keys = Vec::new();
    for device in devices {
        let address = id.to_protocol_address(device);
        let Some(session) = protocol.load_session(&address).await? else {
            continue;
        };
        match session.remote_identity_key_bytes() {
            Ok(key) => keys.extend(key),
            // Only ended ones.
            Err(SignalProtocolError::SessionNotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(keys)
}

/// Whether all their connections use `key`. Not if that can't be read.
fn all_use(keys: &Result<Vec<Vec<u8>>, SignalProtocolError>, key: &IdentityKey) -> bool {
    let key = key.serialize();
    match keys {
        Ok(keys) => keys.iter().all(|used| **used == *key),
        Err(e) => {
            log_failed("sessions read", e);
            false
        }
    }
}

/// Who is verified, as the engine thread keeps it. Its two loops share one,
/// and no other process has the account open (`store::lock_store`).
pub(super) struct Identities {
    file: PathBuf,
    /// What is in `file`, by ACI.
    records: RefCell<HashMap<Uuid, Record>>,
    /// Whose safety number the user looks at, by their id in the app.
    looked_at: RefCell<HashSet<String>>,
    /// The numbers computed so far, with our key and theirs.
    numbers: RefCell<HashMap<Uuid, (IdentityKey, IdentityKey, String)>>,
    /// Whom the last list called verified, and with which key.
    shown: RefCell<HashMap<Uuid, IdentityKey>>,
}

impl Identities {
    /// Read what was verified for the account store at `store_file`.
    pub(super) fn open(store_file: &Path) -> Self {
        let file = store_file.with_file_name("identity-trust.json");
        let records = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| {
                debug_log::log("identities: the record is damaged, nobody is verified");
                HashMap::new()
            }),
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log_failed("record read", &e);
                }
                HashMap::new()
            }
        };
        Self {
            file,
            records: RefCell::new(records),
            looked_at: RefCell::default(),
            numbers: RefCell::default(),
            shown: RefCell::default(),
        }
    }

    /// The user looks at the safety numbers of `people` (ids in the app). A
    /// number takes milliseconds to compute, so the lists have only those.
    pub(super) fn look_at(&self, people: Vec<String>) {
        self.looked_at.borrow_mut().extend(people);
    }

    /// Change the record of `aci` here and in the file, or nowhere.
    fn record(&self, aci: Uuid, record: Option<Record>) -> std::io::Result<()> {
        let mut records = self.records.borrow().clone();
        match record {
            Some(record) => records.insert(aci, record),
            None => records.remove(&aci),
        };
        // Written whole or not at all.
        let new = self.file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_string(&records)?)?;
        std::fs::rename(&new, &self.file)?;
        self.records.replace(records);
        Ok(())
    }

    /// How far `person` is trusted with the key they have now. Notes what
    /// that key means for their record.
    fn level(&self, person: &Person, key: &IdentityKey, connected: bool) -> TrustLevel {
        let verified = match connected {
            true => TrustLevel::TrustedVerified,
            false => TrustLevel::TrustedUnverified,
        };
        let record = self.records.borrow().get(&person.aci).cloned();
        let note = |changed: Option<Record>| {
            if let Err(e) = self.record(person.aci, changed) {
                log_failed("record write", &e);
            }
        };
        match person.phone_state(key) {
            Some(State::Unverified) => return TrustLevel::Untrusted,
            Some(State::Verified) => {
                // From now on it is the phone's to take back.
                if record.is_some() {
                    note(None);
                }
                return verified;
            }
            Some(State::Default) | None => {}
        }
        match record {
            Some(record) if record.changed => TrustLevel::Untrusted,
            Some(record) if record.key == hex(&key.serialize(), "") => verified,
            Some(record) => {
                note(Some(Record {
                    changed: true,
                    ..record
                }));
                TrustLevel::Untrusted
            }
            None => match person.phone {
                // The phone verified another key.
                Some((_, State::Verified)) => TrustLevel::Untrusted,
                _ => TrustLevel::TrustedUnverified,
            },
        }
    }

    /// Everyone whose key is known, with their trust.
    pub(super) async fn list(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
    ) -> Result<Vec<IdentityInfo>, String> {
        let own_key = match store.aci_protocol_store().get_identity_key_pair().await {
            Ok(pair) => Some(*pair.identity_key()),
            Err(e) => {
                log_failed("own key read", &e);
                None
            }
        };
        let people = people(store, own_aci).await?;
        let mut accounts: HashMap<String, usize> = HashMap::new();
        for person in &people {
            *accounts.entry(person.key()).or_default() += 1;
        }
        let mut list: Vec<IdentityInfo> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        let mut shown: HashMap<Uuid, IdentityKey> = HashMap::new();
        for person in people {
            // Their connections only matter if they could be verified.
            let relevant = self.records.borrow().contains_key(&person.aci)
                || matches!(person.phone, Some((_, State::Verified)));
            let connections = match relevant {
                true => connection_keys(store, person.aci).await,
                false => Ok(Vec::new()),
            };
            // The last thing to read: what follows is about this key.
            let key = match current_key(store, person.aci).await {
                Ok(Some(key)) => key,
                Ok(None) => continue,
                Err(e) => {
                    log_failed("key read", &e);
                    continue;
                }
            };
            let mut level = self.level(&person, &key, all_use(&connections, &key));
            let id = person.key();
            // Two accounts in one chat: verifying one says nothing about who
            // writes there. There is no one number to compare either.
            let shared = accounts.get(&id).is_some_and(|accounts| *accounts > 1);
            if shared && level != TrustLevel::TrustedUnverified {
                level = TrustLevel::Untrusted;
                if let Some(&place) = places.get(&id) {
                    list[place].trust_level = level;
                }
            }
            if places.contains_key(&id) {
                continue;
            }
            if level == TrustLevel::TrustedVerified {
                shown.insert(person.aci, key);
            }
            let wanted = !shared && self.looked_at.borrow().contains(&id);
            let number = match own_key.filter(|_| wanted) {
                Some(own_key) => self.number((own_aci, own_key), (person.aci, key)).await,
                None => None,
            };
            places.insert(id, list.len());
            list.push(IdentityInfo {
                number: person.number,
                uuid: Some(person.aci.to_string()),
                fingerprint: hex(&key.serialize(), " "),
                safety_number: number.unwrap_or_default(),
                trust_level: level,
                // presage doesn't note when it first saw a key.
                added_timestamp: 0,
            });
        }
        self.shown.replace(shown);
        Ok(list)
    }

    /// Their safety number, computed once per key.
    async fn number(
        &self,
        own: (Uuid, IdentityKey),
        theirs: (Uuid, IdentityKey),
    ) -> Option<String> {
        if let Some((own_key, key, number)) = self.numbers.borrow().get(&theirs.0)
            && (*own_key, *key) == (own.1, theirs.1)
        {
            return Some(number.clone());
        }
        let number = safety_number((own.0, &own.1), (theirs.0, &theirs.1))?;
        let entry = (own.1, theirs.1, number.clone());
        self.numbers.borrow_mut().insert(theirs.0, entry);
        // A big group has many: messages go on in between.
        tokio::task::yield_now().await;
        Some(number)
    }

    /// The user has compared `number` with `recipient` (their id in the app):
    /// from now on the key that it stands for is verified, on this device.
    /// The error says why not.
    pub(super) async fn trust(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        recipient: &str,
        number: &str,
    ) -> Result<(), String> {
        let not_read = |e: SignalProtocolError| {
            log_failed("key read", &e);
            NOT_READ.to_string()
        };
        let mut found = people(store, own_aci).await?;
        found.retain(|person| person.key() == recipient);
        let person = match &found[..] {
            [person] => person,
            [] => return Err(NO_KEY.to_string()),
            _ => return Err(TWO_ACCOUNTS.to_string()),
        };
        let own_key = store.aci_protocol_store().get_identity_key_pair().await;
        let own_key = *own_key.map_err(not_read)?.identity_key();
        let connections = connection_keys(store, person.aci).await;
        // The last thing to read: what follows is about this key.
        let key = current_key(store, person.aci).await.map_err(not_read)?;
        let key = key.ok_or(NO_KEY)?;

        let current = safety_number((own_aci, &own_key), (person.aci, &key));
        if current.is_none_or(|current| current != digits(number)) {
            return Err(CHANGED.to_string());
        }
        if !all_use(&connections, &key) {
            return Err(OTHER_CONNECTION.to_string());
        }
        match person.phone_state(&key) {
            Some(State::Unverified) => return Err(PHONE_DISAGREES.to_string()),
            Some(State::Verified) => return Ok(()),
            Some(State::Default) | None => {}
        }
        let record = Record {
            key: hex(&key.serialize(), ""),
            changed: false,
        };
        self.record(person.aci, Some(record)).map_err(|e| {
            log_failed("record write", &e);
            NOT_STORED.to_string()
        })
    }

    /// Tell the app who is trusted. If that can't be read, nobody is shown as
    /// verified.
    pub(super) async fn send_list(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        events: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        let list = self.list(store, own_aci).await.unwrap_or_default();
        let _ = events.send(EngineEvent {
            journal_id: None,
            event: SignalEvent::IdentityList(list),
        });
    }

    /// Send a new list if someone who is shown as verified has another key.
    /// presage gives no sign of a new key, and sending can bring one too.
    pub(super) async fn check(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        events: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if self.outdated(store).await {
            self.send_list(store, own_aci, events).await;
        }
    }

    /// [`Self::check`] for the sender of `item`, before the app gets it: a
    /// message with a new key never shows in a chat marked as verified.
    pub(super) async fn before(
        &self,
        item: &Received,
        store: &SqliteStore,
        own_aci: Uuid,
        events: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        if let Received::Content(content) = item
            && self
                .outdated_for(store, content.metadata.sender.raw_uuid())
                .await
        {
            self.send_list(store, own_aci, events).await;
        }
    }

    /// Whether the last list calls someone verified who no longer is, because
    /// their key has changed.
    pub(super) async fn outdated(&self, store: &SqliteStore) -> bool {
        let shown: Vec<Uuid> = self.shown.borrow().keys().copied().collect();
        for aci in shown {
            if self.outdated_for(store, aci).await {
                return true;
            }
        }
        false
    }

    /// [`Self::outdated`] for one person.
    pub(super) async fn outdated_for(&self, store: &SqliteStore, aci: Uuid) -> bool {
        let Some(shown) = self.shown.borrow().get(&aci).copied() else {
            return false;
        };
        let connections = connection_keys(store, aci).await;
        let key = current_key(store, aci).await;
        !matches!(key, Ok(Some(key)) if key == shown) || !all_use(&connections, &shown)
    }
}
