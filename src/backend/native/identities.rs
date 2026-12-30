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
//! In doubt nobody is verified: an unreadable file, or two accounts with one
//! number.
//!
//! Someone verified who has another key gets no messages until the user has
//! compared it or sends anyway (#1012). The rule is [`Record::allows`], and
//! [`guarded_store`](super::guarded_store) asks it for each encryption, so a
//! connection that was made with another key isn't used either.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto::verified::State;
use presage::libsignal_service::protocol::{
    Aci, Fingerprint, IdentityKey, IdentityKeyStore, ServiceId, SignalProtocolError,
};
use presage::libsignal_service::push_service::DEFAULT_DEVICE_ID;
use presage::model::contacts::Contact;
use presage::model::messages::Received;
use presage::store::{ContentsStore, Store};
use presage_store_sqlite::SqliteStore;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::debug_log;
use crate::signal::types::{IdentityInfo, SignalEvent, TrustLevel};

use super::receive::derive_group_id;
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

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

fn digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// What siggy keeps about one person, by ACI. Keys are in hex.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// The key that the user verified in siggy.
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// They had another key since. That counts even if `key` is back.
    changed: bool,
    /// The last key that the phone had as verified. It stays when the phone
    /// moves on to a new key: they were verified once.
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    /// The user sends to this key without having compared it. It is gone as
    /// soon as they have another one.
    #[serde(skip_serializing_if = "Option::is_none")]
    anyway: Option<String>,
    /// The file was damaged, so they may have been verified.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unknown: bool,
    /// The last key siggy saw, and the one before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    seen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<String>,
    /// They got another key at this time (ms), and no chat says so yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<i64>,
}

/// What the phone's contact list says: a key and its state.
type Phone = Option<(Vec<u8>, State)>;

fn named(phone: &Phone, key: &IdentityKey) -> Option<State> {
    let (named, state) = phone.as_ref()?;
    (**named == *key.serialize()).then_some(*state)
}

impl Record {
    /// Whether the user has verified them, now or with an earlier key. The
    /// phone only calls a key "unverified" if it was preceded by a verified
    /// one.
    fn was_verified(&self, phone: &Phone) -> bool {
        self.key.is_some()
            || self.phone.is_some()
            || matches!(phone, Some((_, State::Verified | State::Unverified)))
    }

    /// Whether messages may go to `key` of theirs.
    fn allows(&self, phone: &Phone, key: &IdentityKey) -> bool {
        let key_hex = Some(hex(&key.serialize(), ""));
        if self.anyway == key_hex {
            return true;
        }
        match named(phone, key) {
            Some(State::Verified) => return true,
            Some(State::Unverified) => return false,
            Some(State::Default) | None => {}
        }
        if self.key == key_hex && !self.changed {
            return true;
        }
        !self.unknown && !self.was_verified(phone)
    }

    /// They use `key` now.
    fn meet(&mut self, key: &str) {
        if self.key.as_deref().is_some_and(|verified| verified != key) {
            self.changed = true;
        }
        if self.seen.as_deref() == Some(key) {
            return;
        }
        if let Some(before) = self.seen.replace(key.to_string()) {
            // For the notice. The first key ever is no change.
            self.notice = Some(chrono::Utc::now().timestamp_millis());
            self.before = Some(before);
        }
        self.anyway = None;
    }

    /// Take over what the phone says.
    fn hear(&mut self, phone: &Phone, current: &IdentityKey) {
        let Some((named, state)) = phone else {
            return;
        };
        let is_current = **named == *current.serialize();
        let named = Some(hex(named, ""));
        match state {
            State::Verified => {
                self.phone = named;
                if is_current {
                    // From now on it is the phone's to take back.
                    self.key = None;
                    self.changed = false;
                    self.unknown = false;
                }
            }
            State::Default if is_current && self.phone == named => self.phone = None,
            State::Default | State::Unverified => {}
        }
    }
}

/// Why messages to someone are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    /// The user verified them with another key than they have now.
    Changed,
    /// siggy can't read whether they are verified, or with which key.
    Unknown,
}

/// The state of the record file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum File {
    Good,
    /// Nobody knows any more who was verified. Everybody might have been.
    Damaged,
    /// It may be fine, so it is not written to.
    Unreadable,
}

/// Who presage's store knows, by number and by group.
struct Person {
    aci: Uuid,
    number: Option<String>,
    /// The key that the phone's contact list names, and its state.
    phone: Phone,
}

impl Person {
    /// Their id in the app: the number, else the ACI.
    fn key(&self) -> String {
        self.number.clone().unwrap_or_else(|| self.aci.to_string())
    }
}

/// What the phone's contact list says about `contact`.
fn phone_of(contact: &Contact) -> Phone {
    let state = State::try_from(contact.verified.state.unwrap_or_default());
    let named = contact.verified.identity_key.clone();
    named.map(|key| (key, state.unwrap_or_default()))
}

/// Everyone in the store, contacts first, without ourselves, and whether that
/// is all of them.
async fn people(store: &SqliteStore, own_aci: Uuid) -> Result<(Vec<Person>, bool), String> {
    let contacts = store.contacts().await.map_err(|e| {
        log_failed("contacts read", &e);
        NOT_READ
    })?;
    let mut seen = HashSet::from([own_aci]);
    let mut people = Vec::new();
    let mut complete = true;
    for contact in contacts {
        let Ok(contact) = contact else {
            complete = false;
            continue;
        };
        if !seen.insert(contact.uuid) {
            continue;
        }
        people.push(Person {
            aci: contact.uuid,
            number: contact_e164(&contact),
            phone: phone_of(&contact),
        });
    }
    match store.groups().await {
        Ok(groups) => {
            for group in groups {
                let Ok((_, group)) = group else {
                    complete = false;
                    continue;
                };
                for member in group.members {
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
        }
        Err(e) => {
            log_failed("groups read", &e);
            complete = false;
        }
    }
    Ok((people, complete))
}

/// What the phone says about them.
async fn phone_state(store: &SqliteStore, aci: Uuid) -> Result<Phone, ()> {
    let contact = store.contact_by_id(&Aci::from(aci).into()).await;
    let contact = contact.map_err(|e| log_failed("contact read", &e))?;
    Ok(contact.as_ref().and_then(phone_of))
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

/// Who is verified, as the engine thread keeps it. Its two loops share one,
/// and no other process has the account open (`store::lock_store`).
pub(super) struct Identities {
    file: PathBuf,
    /// What is in `file`, by ACI.
    book: Mutex<Book>,
    /// Whose safety number the user looks at, by their id in the app.
    looked_at: Mutex<HashSet<String>>,
    /// The numbers computed so far, with our key and theirs.
    numbers: Mutex<HashMap<Uuid, (IdentityKey, IdentityKey, String)>>,
    /// Whom the last list called verified, and with which key.
    shown: Mutex<HashMap<Uuid, IdentityKey>>,
}

struct Book {
    records: HashMap<Uuid, Record>,
    state: File,
    /// `records` has something that the file doesn't have yet.
    unsaved: bool,
}

impl Book {
    fn read(file: &Path) -> Self {
        let empty = HashMap::new;
        let (records, state) = match std::fs::read_to_string(file) {
            Ok(text) if text.trim().is_empty() => (empty(), File::Good),
            Ok(text) => match serde_json::from_str(&text) {
                Ok(records) => (records, File::Good),
                Err(_) => {
                    debug_log::log("identities: the record is damaged");
                    (empty(), File::Damaged)
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (empty(), File::Good),
            // Not text.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                debug_log::log("identities: the record is damaged");
                (empty(), File::Damaged)
            }
            Err(e) => {
                log_failed("record read", &e);
                (empty(), File::Unreadable)
            }
        };
        Self {
            records,
            state,
            unsaved: false,
        }
    }

    fn record(&self, aci: Uuid) -> Record {
        self.records.get(&aci).cloned().unwrap_or_default()
    }
}

/// Written whole or not at all, also when the power fails.
fn write(file: &Path, records: &HashMap<Uuid, Record>) -> std::io::Result<()> {
    use std::io::Write as _;
    let new = file.with_extension("json.new");
    let mut out = std::fs::File::create(&new)?;
    out.write_all(serde_json::to_string(records)?.as_bytes())?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&new, file)
}

impl Identities {
    /// Read what was verified for the account store at `store_file`.
    pub(super) fn open(store_file: &Path) -> Self {
        let file = store_file.with_file_name("identity-trust.json");
        Self {
            book: Mutex::new(Book::read(&file)),
            file,
            looked_at: Mutex::default(),
            numbers: Mutex::default(),
            shown: Mutex::default(),
        }
    }

    /// The user looks at the safety numbers of `people` (ids in the app). A
    /// number takes milliseconds to compute, so the lists have only those.
    pub(super) fn look_at(&self, people: Vec<String>) {
        lock(&self.looked_at).extend(people);
    }

    /// What the user confirmed: here and in the file, or nowhere.
    fn confirm(&self, change: impl FnOnce(&mut HashMap<Uuid, Record>)) -> Result<(), String> {
        let mut book = lock(&self.book);
        if book.state != File::Good {
            return Err(NOT_STORED.to_string());
        }
        let mut records = book.records.clone();
        change(&mut records);
        write(&self.file, &records).map_err(|e| {
            log_failed("record write", &e);
            NOT_STORED.to_string()
        })?;
        book.records = records;
        book.unsaved = false;
        Ok(())
    }

    /// Write what siggy noticed. If that doesn't work it still counts, and
    /// [`Self::check`] tries again.
    fn save(&self, book: &mut Book) {
        book.unsaved = true;
        if book.state == File::Good {
            match write(&self.file, &book.records) {
                Ok(()) => book.unsaved = false,
                Err(e) => log_failed("record write", &e),
            }
        }
    }

    /// presage has stored `key` for them in place of `before`.
    pub(super) fn observe(&self, aci: Uuid, before: Option<&IdentityKey>, key: &IdentityKey) {
        let mut book = lock(&self.book);
        let mut record = book.record(aci);
        if let (None, Some(before)) = (&record.seen, before) {
            record.meet(&hex(&before.serialize(), ""));
        }
        record.meet(&hex(&key.serialize(), ""));
        if record == book.record(aci) {
            return;
        }
        let is_change = record.notice.is_some();
        book.records.insert(aci, record);
        if is_change {
            self.save(&mut book);
        } else {
            // The first message to a big group has many first keys.
            book.unsaved = true;
        }
    }

    /// Whether they had `key` until their last change.
    pub(super) fn is_former(&self, aci: Uuid, key: &IdentityKey) -> bool {
        let record = lock(&self.book).record(aci);
        record.before == Some(hex(&key.serialize(), ""))
    }

    /// Everyone whose key is known, with that key, after noting what is new
    /// about them.
    async fn everyone(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
    ) -> Result<Vec<(Person, IdentityKey)>, String> {
        let (people, mut complete) = people(store, own_aci).await?;
        let mut everyone = Vec::new();
        for person in people {
            match current_key(store, person.aci).await {
                Ok(Some(key)) => everyone.push((person, key)),
                Ok(None) => {}
                Err(e) => {
                    log_failed("key read", &e);
                    complete = false;
                }
            }
        }
        let mut book = lock(&self.book);
        if book.state == File::Unreadable {
            *book = Book::read(&self.file);
        }
        let damaged = book.state == File::Damaged;
        let mut records = book.records.clone();
        for (person, key) in &everyone {
            let record = records.entry(person.aci).or_default();
            record.unknown |= damaged;
            record.meet(&hex(&key.serialize(), ""));
            record.hear(&person.phone, key);
        }
        let write_it = match book.state {
            File::Good => book.unsaved || records != book.records,
            // The new file names everybody who may have been verified.
            File::Damaged => complete,
            File::Unreadable => false,
        };
        book.records = records;
        if write_it {
            match write(&self.file, &book.records) {
                Ok(()) => {
                    book.state = File::Good;
                    book.unsaved = false;
                }
                Err(e) => log_failed("record write", &e),
            }
        }
        drop(book);
        Ok(everyone)
    }

    /// Whether a message to `aci` may be encrypted for `key`. In doubt not.
    pub(super) async fn may_send(&self, store: &SqliteStore, aci: Uuid, key: &IdentityKey) -> bool {
        let Ok(phone) = phone_state(store, aci).await else {
            return false;
        };
        let book = lock(&self.book);
        book.state == File::Good && book.record(aci).allows(&phone, key)
    }

    /// Who of `people` must not get messages for now, and why.
    pub(super) async fn held(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        people: &[Uuid],
    ) -> Vec<(Uuid, Held)> {
        let mut held = Vec::new();
        for &aci in people.iter().filter(|aci| **aci != own_aci) {
            let phone = phone_state(store, aci).await;
            let key = current_key(store, aci).await;
            let book = lock(&self.book);
            let record = book.record(aci);
            let Ok(phone) = phone else {
                held.push((aci, Held::Unknown));
                continue;
            };
            if book.state != File::Good {
                held.push((aci, Held::Unknown));
                continue;
            }
            match key {
                Ok(Some(key)) if !record.allows(&phone, &key) => {
                    let why = match record.unknown && record.before.is_none() {
                        true => Held::Unknown,
                        false => Held::Changed,
                    };
                    held.push((aci, why));
                }
                // No key yet: the store decides about the one that the send
                // fetches.
                Ok(_) => {}
                Err(e) => {
                    log_failed("key read", &e);
                    if record.unknown || record.was_verified(&phone) {
                        held.push((aci, Held::Unknown));
                    }
                }
            }
        }
        held
    }

    /// How far they are trusted with the key they have now.
    fn level(&self, person: &Person, key: &IdentityKey) -> TrustLevel {
        let record = lock(&self.book).record(person.aci);
        match named(&person.phone, key) {
            Some(State::Unverified) => return TrustLevel::Untrusted,
            Some(State::Verified) => return TrustLevel::TrustedVerified,
            Some(State::Default) | None => {}
        }
        match &record.key {
            Some(verified) if !record.changed && *verified == hex(&key.serialize(), "") => {
                TrustLevel::TrustedVerified
            }
            Some(_) => TrustLevel::Untrusted,
            None if record.was_verified(&person.phone) => TrustLevel::Untrusted,
            None => TrustLevel::TrustedUnverified,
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
        let (accounts, _) = people(store, own_aci).await?;
        let mut sharing: HashMap<String, usize> = HashMap::new();
        for person in &accounts {
            *sharing.entry(person.key()).or_default() += 1;
        }
        let mut list: Vec<IdentityInfo> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        let mut shown: HashMap<Uuid, IdentityKey> = HashMap::new();
        for (person, key) in self.everyone(store, own_aci).await? {
            let mut level = self.level(&person, &key);
            let held = {
                let book = lock(&self.book);
                book.state != File::Good || !book.record(person.aci).allows(&person.phone, &key)
            };
            let id = person.key();
            // Two accounts in one chat: verifying one says nothing about who
            // writes there. There is no one number to compare either.
            let shared = sharing.get(&id).is_some_and(|accounts| *accounts > 1);
            if shared && level != TrustLevel::TrustedUnverified {
                level = TrustLevel::Untrusted;
                if let Some(&place) = places.get(&id) {
                    list[place].trust_level = level;
                }
            }
            if let Some(&place) = places.get(&id) {
                // Whoever is held has to be confirmed with their own key.
                if held && !list[place].held {
                    let listed = &mut list[place];
                    listed.uuid = Some(person.aci.to_string());
                    listed.fingerprint = hex(&key.serialize(), " ");
                    listed.held = true;
                }
                continue;
            }
            if level == TrustLevel::TrustedVerified {
                shown.insert(person.aci, key);
            }
            let wanted = !shared && lock(&self.looked_at).contains(&id);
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
                held,
            });
        }
        *lock(&self.shown) = shown;
        Ok(list)
    }

    /// Their safety number, computed once per key.
    async fn number(
        &self,
        own: (Uuid, IdentityKey),
        theirs: (Uuid, IdentityKey),
    ) -> Option<String> {
        if let Some((own_key, key, number)) = lock(&self.numbers).get(&theirs.0)
            && (*own_key, *key) == (own.1, theirs.1)
        {
            return Some(number.clone());
        }
        let number = safety_number((own.0, &own.1), (theirs.0, &theirs.1))?;
        let entry = (own.1, theirs.1, number.clone());
        lock(&self.numbers).insert(theirs.0, entry);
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
        let (mut found, _) = people(store, own_aci).await?;
        found.retain(|person| person.key() == recipient);
        let person = match &found[..] {
            [person] => person,
            [] => return Err(NO_KEY.to_string()),
            _ => return Err(TWO_ACCOUNTS.to_string()),
        };
        self.repair(store, own_aci).await;
        let own_key = store.aci_protocol_store().get_identity_key_pair().await;
        let own_key = *own_key.map_err(not_read)?.identity_key();
        // The last thing to read: what follows is about this key.
        let key = current_key(store, person.aci).await.map_err(not_read)?;
        let key = key.ok_or(NO_KEY)?;

        let current = safety_number((own_aci, &own_key), (person.aci, &key));
        if current.is_none_or(|current| current != digits(number)) {
            return Err(CHANGED.to_string());
        }
        match named(&person.phone, &key) {
            Some(State::Unverified) => return Err(PHONE_DISAGREES.to_string()),
            Some(State::Verified) => return Ok(()),
            Some(State::Default) | None => {}
        }
        self.confirm(|records| {
            let record = records.entry(person.aci).or_default();
            record.meet(&hex(&key.serialize(), ""));
            record.key = Some(hex(&key.serialize(), ""));
            record.changed = false;
            record.anyway = None;
            record.unknown = false;
        })
    }

    /// The user wants to send to `people` without comparing: each by their id
    /// in the app, with the key that was shown (`IdentityInfo::fingerprint`).
    /// For all of them, or if one has another key by now, for none.
    pub(super) async fn send_anyway(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        people_shown: &[(String, String)],
    ) -> Result<(), String> {
        if people_shown.is_empty() {
            return Err(NO_KEY.to_string());
        }
        self.repair(store, own_aci).await;
        let (people, _) = people(store, own_aci).await?;
        let mut accepted = Vec::new();
        for (id, shown) in people_shown {
            let mut error = NO_KEY;
            let mut found = None;
            for person in people.iter().filter(|person| person.key() == *id) {
                let key = current_key(store, person.aci).await.map_err(not_read)?;
                let Some(key) = key else { continue };
                if hex(&key.serialize(), " ") == *shown {
                    found = Some((person.aci, hex(&key.serialize(), "")));
                } else {
                    error = CHANGED;
                }
            }
            accepted.push(found.ok_or(error)?);
        }
        self.confirm(|records| {
            for (aci, key) in accepted {
                let record = records.entry(aci).or_default();
                record.meet(&key);
                record.anyway = Some(key);
            }
        })
    }

    /// If the file couldn't be read, look again, or start a new one that says
    /// so of everybody.
    async fn repair(&self, store: &SqliteStore, own_aci: Uuid) {
        if lock(&self.book).state != File::Good {
            let _ = self.everyone(store, own_aci).await;
        }
    }

    /// Whose new key no chat mentions yet, as an event for the app.
    pub(super) async fn news(&self, store: &SqliteStore, own_aci: Uuid) -> Option<News> {
        let mut of: Vec<(Uuid, i64)> = {
            let book = lock(&self.book);
            let records = book.records.iter();
            let of = records.filter_map(|(aci, record)| Some((*aci, record.notice?)));
            of.filter(|(aci, _)| *aci != own_aci).collect()
        };
        of.sort_unstable();
        let timestamp_ms = of.iter().map(|(_, at)| *at).max()?;
        let (known, _) = people(store, own_aci).await.ok()?;
        let known: HashMap<Uuid, String> = known.iter().map(|p| (p.aci, p.key())).collect();
        let id = |aci: &Uuid| known.get(aci).cloned().unwrap_or_else(|| aci.to_string());
        let mut groups = Vec::new();
        let all = store
            .groups()
            .await
            .map_err(|e| log_failed("groups read", &e));
        for (master_key, group) in all.ok()?.flatten() {
            if store.is_group_left(master_key).await.unwrap_or(false) {
                continue;
            }
            let members: HashSet<Uuid> = group.members.iter().map(|m| m.aci.into()).collect();
            let changed = of.iter().filter(|(aci, _)| members.contains(aci));
            let changed: Vec<String> = changed.map(|(aci, _)| id(aci)).collect();
            if let Some(group_id) = derive_group_id(&master_key)
                && !changed.is_empty()
            {
                groups.push((group_id, changed));
            }
        }
        let people = of.iter().map(|(aci, _)| id(aci)).collect();
        let event = SignalEvent::KeysChanged {
            people,
            groups,
            timestamp_ms,
        };
        Some(News { event, of })
    }

    /// `news` is on its way to the app, and will get there.
    pub(super) fn told(&self, news: &News) {
        let mut book = lock(&self.book);
        for (aci, at) in &news.of {
            if let Some(record) = book.records.get_mut(aci) {
                record.notice.take_if(|notice| notice == at);
            }
        }
        self.save(&mut book);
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
    pub(super) async fn check(
        &self,
        store: &SqliteStore,
        own_aci: Uuid,
        events: &mpsc::UnboundedSender<EngineEvent>,
    ) {
        {
            let mut book = lock(&self.book);
            if book.unsaved {
                self.save(&mut book);
            }
        }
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
        let shown: Vec<Uuid> = lock(&self.shown).keys().copied().collect();
        for aci in shown {
            if self.outdated_for(store, aci).await {
                return true;
            }
        }
        false
    }

    /// [`Self::outdated`] for one person.
    pub(super) async fn outdated_for(&self, store: &SqliteStore, aci: Uuid) -> bool {
        let Some(shown) = lock(&self.shown).get(&aci).copied() else {
            return false;
        };
        !matches!(current_key(store, aci).await, Ok(Some(key)) if key == shown)
    }
}

/// [`Identities::news`].
pub(super) struct News {
    pub(super) event: SignalEvent,
    /// Whose, and when they got the key.
    of: Vec<(Uuid, i64)>,
}

fn not_read(e: SignalProtocolError) -> String {
    log_failed("key read", &e);
    NOT_READ.to_string()
}
