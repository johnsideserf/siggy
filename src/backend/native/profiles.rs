//! Profile names for people who are not synced contacts (U16 PR D, #643).
//!
//! Group members and message-request senders who are not in the primary's
//! synced contact list used to render as uuid fragments: native names came
//! only from presage's contact store. signal-cli names them from their
//! Signal profile, so native does too, with the same precedence: a contact
//! name always wins, a profile name fills in where there is none.
//!
//! Where the pieces live:
//! - presage (pinned fork with the #878 fix) fetches a sender's profile the
//!   first time it sees a new profile key and stores it in its `profiles`
//!   table, keyed by that key; a stranger gets a NAMELESS contact row. Such
//!   a row is not a synced contact ([`is_synced_contact`]) and never enters
//!   the directory's `ContactList`, or the app would auto-accept their
//!   message request.
//! - [`load_profile_book`] reads cached profile names for everyone with a
//!   known key, keyed by their latest profile key (`profile_keys`, else
//!   the contact row, else their group roster entry).
//! - Since #777 contacts come from the storage service, whose names fall
//!   back to the profile name or the bare number when the phone has no
//!   nickname or system name for someone. The supervisor's resolver ranks
//!   such a fallback like a profile name (the contact is still a contact).
//! - [`ProfilePlanner`] decides who still needs a fetch: once per (person,
//!   key) per session, never for self or named contacts, never without a key.
//! - [`run_profile_worker`] fetches one at a time on the engine thread,
//!   paced, pausing the whole queue when the server rate-limits. Failures
//!   are silent apart from the debug log, like typing indicators.
//! - [`repair_first_sight_rows`] repairs stores written before the #878
//!   fix, where presage had overwritten contacts with profile names.
//!
//! Names refresh when the profile key changes (the cache is keyed by key).
//! A rename without a key rotation is not picked up: siggy fetches each
//! (person, key) once and reads presage's cache after that. (presage's own
//! lookup refetches after a day since #777, but siggy never asks it again
//! for a key it already has a profile for.)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use presage::libsignal_service::ProfileManagerError;
use presage::libsignal_service::content::ContentBody;
use presage::libsignal_service::prelude::{ProfileKey, ServiceError, Uuid};
use presage::libsignal_service::profile_name::ProfileName;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::model::contacts::Contact as StoreContact;
use presage::model::messages::Received;
use presage::store::ContentsStore;
use presage_store_sqlite::{SqliteStore, SqliteStoreError};
use tokio::sync::mpsc;

use super::guarded_store::Engine;
use crate::debug_log;

/// A raw 32-byte profile key.
pub(super) type KeyBytes = [u8; 32];

/// Spacing between profile fetches. No server number to match; the point
/// is that a big group roster trickles in instead of bursting.
pub(super) const PROFILE_FETCH_PACE: Duration = Duration::from_millis(500);
/// Pause when the server rate-limits without saying for how long.
const RATE_LIMIT_DEFAULT: Duration = Duration::from_secs(5 * 60);
/// Longest pause a `Retry-After` can impose.
const RATE_LIMIT_MAX: Duration = Duration::from_secs(60 * 60);
/// Results handed to the supervisor at once at most, so a long roster
/// re-renders in chunks rather than once per member or all at the end.
const RESULT_BATCH: usize = 32;

/// Signal's joined profile name (given + family, CJKV order handled by
/// libsignal-service), or `None` when blank.
pub(super) fn display_name(name: Option<&ProfileName<String>>) -> Option<String> {
    let joined = name?.to_string();
    let joined = joined.trim();
    (!joined.is_empty()).then(|| joined.to_string())
}

/// Whether a presage contact row came from the storage service (or, in
/// stores from before #777, the primary's contact sync): it has a number
/// or a name. presage's first-sight row for a non-contact has neither
/// (#878), and must not count as a contact.
pub(super) fn is_synced_contact(contact: &StoreContact) -> bool {
    contact.phone_number.is_some() || !contact.name.trim().is_empty()
}

/// A profile key from raw bytes, when they are the right length.
pub(super) fn key_bytes(raw: &[u8]) -> Option<KeyBytes> {
    raw.try_into().ok()
}

/// What native knows about profiles this session, per ACI uuid string.
#[derive(Default)]
pub(super) struct ProfileBook {
    /// The latest profile key known for each person.
    keys: HashMap<String, KeyBytes>,
    /// The fetched (or cached) profile: the key it belongs to and its
    /// name. `None` = the profile has no name.
    fetched: HashMap<String, (KeyBytes, Option<String>)>,
}

impl ProfileBook {
    /// The person's profile name, if one was fetched (possibly under an
    /// older key: a stale name beats a uuid fragment until the refetch).
    pub(super) fn name(&self, aci: &str) -> Option<&str> {
        self.fetched.get(aci).and_then(|(_, name)| name.as_deref())
    }

    pub(super) fn key(&self, aci: &str) -> Option<KeyBytes> {
        self.keys.get(aci).copied()
    }

    /// A newer key seen on the wire supersedes the stored one.
    pub(super) fn note_key(&mut self, aci: &str, key: KeyBytes) {
        self.keys.insert(aci.to_string(), key);
    }

    pub(super) fn record(&mut self, aci: &str, key: KeyBytes, name: Option<String>) {
        self.keys.entry(aci.to_string()).or_insert(key);
        self.fetched.insert(aci.to_string(), (key, name));
    }

    /// Whether the fetched profile belongs to the latest known key.
    fn is_current(&self, aci: &str) -> bool {
        matches!(
            (self.keys.get(aci), self.fetched.get(aci)),
            (Some(key), Some((fetched_with, _))) if key == fetched_with
        )
    }

    /// Everyone with a known key, for the session-start backfill.
    pub(super) fn acis(&self) -> Vec<String> {
        self.keys.keys().cloned().collect()
    }

    /// (ACI, profile name) for everyone whose profile has a name.
    pub(super) fn named(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fetched
            .iter()
            .filter_map(|(aci, (_, name))| name.as_deref().map(|n| (aci.as_str(), n)))
    }
}

/// Cached profile names for `candidates` (ACI → fallback key from their
/// contact row or group roster). presage's `profile_keys` table, which
/// tracks the latest key a sender used, wins over the fallback.
pub(super) async fn load_profile_book(
    store: &SqliteStore,
    candidates: HashMap<String, Option<KeyBytes>>,
) -> ProfileBook {
    let mut book = ProfileBook::default();
    for (aci, fallback) in candidates {
        let Ok(uuid) = Uuid::parse_str(&aci) else {
            continue;
        };
        let service_id: ServiceId = Aci::from(uuid).into();
        let latest = match store.profile_key(&service_id).await {
            Ok(key) => key.map(|k| k.bytes),
            Err(e) => {
                debug_log::logf(format_args!("profile key read failed: {e}"));
                None
            }
        };
        let Some(key) = latest.or(fallback) else {
            continue;
        };
        book.note_key(&aci, key);
        match store.profile(uuid, ProfileKey::create(key)).await {
            Ok(Some(profile)) => book.record(&aci, key, display_name(profile.name.as_ref())),
            Ok(None) => {}
            Err(e) => debug_log::logf(format_args!("cached profile read failed: {e}")),
        }
    }
    book
}

/// One profile to fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProfileJob {
    pub aci: String,
    pub key: KeyBytes,
}

/// Per-session fetch bookkeeping: each (person, key) is tried at most once
/// per session, whatever the outcome. Failures retry next session.
#[derive(Default)]
pub(super) struct ProfilePlanner {
    tried: HashSet<(String, KeyBytes)>,
}

impl ProfilePlanner {
    /// The fetch this person needs, if any. `wire_key` is the profile key
    /// their message carried; it supersedes what the book knows.
    pub(super) fn plan(
        &mut self,
        aci: &str,
        wire_key: Option<KeyBytes>,
        own_aci: &str,
        has_contact_name: bool,
        book: &mut ProfileBook,
    ) -> Option<ProfileJob> {
        if aci == own_aci || has_contact_name {
            return None;
        }
        if let Some(key) = wire_key {
            book.note_key(aci, key);
        }
        let key = book.key(aci)?;
        if book.is_current(aci) || !self.tried.insert((aci.to_string(), key)) {
            return None;
        }
        Some(ProfileJob {
            aci: aci.to_string(),
            key,
        })
    }
}

/// The person a received item comes from, with the profile key it carried
/// (DataMessage or edit), when they are a peer with an ACI. Any traffic
/// counts: a group member who only ever types or reacts still gets named
/// from their roster key.
pub(super) fn profile_hint(item: &Received, own_aci: &str) -> Option<(String, Option<KeyBytes>)> {
    let Received::Content(content) = item else {
        return None;
    };
    let ServiceId::Aci(aci) = content.metadata.sender else {
        return None;
    };
    let sender = Uuid::from(aci).to_string();
    if sender == own_aci {
        return None;
    }
    let data = match &content.body {
        ContentBody::DataMessage(dm) => Some(dm),
        ContentBody::EditMessage(edit) => edit.data_message.as_ref(),
        _ => None,
    };
    let key = data
        .and_then(|dm| dm.profile_key.as_deref())
        .and_then(key_bytes);
    Some((sender, key))
}

/// Why a fetch failed, as far as the worker cares.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum FetchError {
    /// 413/429: pause the whole queue, then retry the same job.
    RateLimited(Option<Duration>),
    /// Anything else (404, bad key, network): give up on this job for the
    /// session.
    Failed(String),
}

/// One profile fetch. Production wraps presage's Manager; tests fake it.
pub(super) trait ProfileFetcher {
    async fn fetch(&mut self, aci: &str, key: KeyBytes) -> Result<Option<String>, FetchError>;
}

/// A fetched profile: whose, under which key, and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProfileResult {
    pub aci: String,
    pub key: KeyBytes,
    pub name: Option<String>,
}

/// Fetch queued profiles one at a time until the job channel closes,
/// handing results back in batches whenever the queue runs dry.
pub(super) async fn run_profile_worker(
    mut fetcher: impl ProfileFetcher,
    mut jobs: mpsc::UnboundedReceiver<ProfileJob>,
    results: mpsc::UnboundedSender<Vec<ProfileResult>>,
    pace: Duration,
) {
    let mut batch = Vec::new();
    loop {
        let job = if batch.is_empty() {
            match jobs.recv().await {
                Some(job) => job,
                None => return,
            }
        } else {
            match jobs.try_recv() {
                Ok(job) => job,
                Err(mpsc::error::TryRecvError::Empty) => {
                    flush(&results, &mut batch);
                    continue;
                }
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    flush(&results, &mut batch);
                    return;
                }
            }
        };
        tokio::time::sleep(pace).await;
        loop {
            match fetcher.fetch(&job.aci, job.key).await {
                Ok(name) => {
                    batch.push(ProfileResult {
                        aci: job.aci,
                        key: job.key,
                        name,
                    });
                    break;
                }
                Err(FetchError::RateLimited(after)) => {
                    let wait = after.unwrap_or(RATE_LIMIT_DEFAULT).min(RATE_LIMIT_MAX);
                    debug_log::logf(format_args!(
                        "profile fetch rate-limited; pausing {}s",
                        wait.as_secs()
                    ));
                    // Names already fetched show while the queue waits.
                    flush(&results, &mut batch);
                    tokio::time::sleep(wait).await;
                }
                Err(FetchError::Failed(e)) => {
                    debug_log::logf(format_args!("profile fetch failed: {e}"));
                    break;
                }
            }
        }
        if batch.len() >= RESULT_BATCH {
            flush(&results, &mut batch);
        }
    }
}

fn flush(results: &mpsc::UnboundedSender<Vec<ProfileResult>>, batch: &mut Vec<ProfileResult>) {
    if !batch.is_empty() {
        // A closed receiver means the session ended; the profiles are in
        // presage's cache for the next one.
        let _ = results.send(std::mem::take(batch));
    }
}

/// Rate limits pause the queue; everything else fails the job.
pub(super) fn classify_fetch_error(e: &presage::Error<SqliteStoreError>) -> FetchError {
    let service = match e {
        presage::Error::ServiceError(service)
        | presage::Error::ProfileManagerError(ProfileManagerError::ServiceError(service)) => {
            Some(service)
        }
        _ => None,
    };
    match service {
        Some(ServiceError::RateLimitExceeded { retry_after }) => {
            FetchError::RateLimited(retry_after.and_then(|d| d.to_std().ok()))
        }
        _ => FetchError::Failed(e.to_string()),
    }
}

/// The production fetcher: presage's cached profile lookup, which fetches
/// and stores the profile on a cache miss.
pub(super) struct ManagerFetcher(pub Engine);

impl ProfileFetcher for ManagerFetcher {
    async fn fetch(&mut self, aci: &str, key: KeyBytes) -> Result<Option<String>, FetchError> {
        let uuid = Uuid::parse_str(aci).map_err(|e| FetchError::Failed(e.to_string()))?;
        match self
            .0
            .retrieve_profile_by_uuid(Aci::from(uuid), ProfileKey::create(key))
            .await
        {
            Ok(profile) => Ok(display_name(profile.name.as_ref())),
            Err(e) => Err(classify_fetch_error(&e)),
        }
    }
}

/// Where the one-time repair records its state, beside the account store.
pub(super) fn repair_marker(store_file: &Path) -> PathBuf {
    store_file.with_file_name("first-sight-repair-v1")
}

/// Whether the store still needs a storage-service sync to restore the
/// contacts the repair blanked (#777: contacts come from the storage
/// service; presage no longer has contact sync).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Repair {
    Done,
    SyncNeeded,
}

/// One-time repair of stores written before the #878 presage fix. That
/// presage overwrote a contact with `phone_number: None` and its profile
/// name on the first message carrying a new profile key, and saved
/// strangers the same way, so such a row looks like a synced contact (it
/// has a name) while being a profile name. Blank those names - a profile
/// name is now read from the profiles table - and sync from the storage
/// service, which rewrites the real contacts with their numbers and names.
/// Strangers have no storage record and stay nameless, so their message
/// requests stay requests.
///
/// It runs at session start, and before a link (`linking::link_store`), so
/// the contacts of a fresh link are never taken for damaged rows.
///
/// The marker makes it one-time: after the fix, a username-only contact
/// can legitimately have a name, no number and a profile key. It stays
/// "pending" until a storage sync of siggy's own completes
/// ([`note_storage_sync`]), so the sync repeats each session start until
/// one does. presage's own syncs (at link time, on FetchLatest) don't
/// count: it only logs their errors, so siggy can't tell they completed.
/// A "done" written by a contact sync before #777 stays done.
pub(super) async fn repair_first_sight_rows(store: &mut SqliteStore, marker: &Path) -> Repair {
    match std::fs::read_to_string(marker) {
        Ok(state) if state.trim() == MARKER_PENDING => return Repair::SyncNeeded,
        Ok(_) => return Repair::Done,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            // Unreadable marker: don't risk blanking post-fix rows.
            debug_log::logf(format_args!("profile repair marker unreadable: {e}"));
            return Repair::Done;
        }
    }
    let contacts: Vec<StoreContact> = match store.contacts().await {
        Ok(contacts) => contacts.flatten().collect(),
        Err(e) => {
            // No marker written: the next session start tries again.
            debug_log::logf(format_args!("profile repair: contacts read failed: {e}"));
            return Repair::Done;
        }
    };
    let mut repaired = 0usize;
    for mut contact in contacts {
        if contact.phone_number.is_some() || contact.name.is_empty() {
            continue;
        }
        let service_id: ServiceId = Aci::from(contact.uuid).into();
        if !matches!(store.profile_key(&service_id).await, Ok(Some(_))) {
            continue;
        }
        contact.name.clear();
        match store.save_contact(&contact).await {
            Ok(()) => repaired += 1,
            Err(e) => debug_log::logf(format_args!("profile repair: save failed: {e}")),
        }
    }
    debug_log::logf(format_args!(
        "profile repair: blanked {repaired} profile-named contact rows"
    ));
    let (state, outcome) = if repaired > 0 {
        (MARKER_PENDING, Repair::SyncNeeded)
    } else {
        (MARKER_DONE, Repair::Done)
    };
    if let Err(e) = std::fs::write(marker, state) {
        debug_log::logf(format_args!("profile repair marker write failed: {e}"));
    }
    outcome
}

/// A storage sync completed: a pending repair is complete.
fn mark_repair_done(marker: &Path) {
    let pending = std::fs::read_to_string(marker).is_ok_and(|s| s.trim() == MARKER_PENDING);
    if pending && let Err(e) = std::fs::write(marker, MARKER_DONE) {
        debug_log::logf(format_args!("profile repair marker write failed: {e}"));
    }
}

/// Record the outcome of siggy's own storage-service sync and return
/// whether it completed. A completed sync finishes a pending repair; a
/// failed one leaves it pending, so the next session start syncs again.
pub(super) fn note_storage_sync<E: std::fmt::Display>(
    marker: &Path,
    outcome: &Result<(), E>,
) -> bool {
    match outcome {
        Ok(()) => {
            mark_repair_done(marker);
            true
        }
        Err(e) => {
            debug_log::logf(format_args!("storage sync failed: {e}"));
            false
        }
    }
}

/// How long the session-start storage sync may take before the session
/// goes on without it. Receive must start regardless: a hung storage
/// request must not keep the engine in `Connecting`.
pub(super) const STORAGE_SYNC_TIMEOUT: Duration = Duration::from_secs(60);

/// Run siggy's own storage-service sync, bounded by `timeout`, and record
/// its outcome ([`note_storage_sync`]). A timeout counts as a failure: it
/// is logged, the repair stays pending, and the next session start (or
/// presage's own sync on a FetchLatest) tries again. The sync future is
/// dropped on timeout; presage saves record by record, so whatever it had
/// written stays, and the next sync rewrites it all. Returns whether the
/// sync completed.
pub(super) async fn run_storage_sync<E: std::fmt::Display>(
    sync: impl std::future::Future<Output = Result<(), E>>,
    marker: &Path,
    timeout: Duration,
) -> bool {
    match tokio::time::timeout(timeout, sync).await {
        Ok(outcome) => note_storage_sync(marker, &outcome),
        Err(_) => {
            debug_log::logf(format_args!(
                "storage sync timed out after {}s; continuing without it",
                timeout.as_secs()
            ));
            false
        }
    }
}

/// Where linking records that presage just synced from the storage
/// service (#895), beside the account store.
pub(super) fn link_sync_marker(store_file: &Path) -> PathBuf {
    store_file.with_file_name("storage-synced-at-link")
}

/// How long after a link its storage sync stands in for the first
/// session-start one. Linking hands over to the receive engine within
/// seconds; an older marker means siggy quit in between, and the store's
/// block flags may have gone stale since.
pub(super) const LINK_SYNC_FRESH: Duration = Duration::from_secs(10 * 60);

/// Record that a link just completed: presage's `link_secondary_device`
/// syncs from the storage service before it returns (it only logs a
/// failure). Best-effort: without the marker the first session start
/// merely syncs again.
pub(super) fn note_link_sync(store_file: &Path, now: SystemTime) {
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if let Err(e) = std::fs::write(link_sync_marker(store_file), secs.to_string()) {
        debug_log::logf(format_args!("link sync marker write failed: {e}"));
    }
}

/// Consume the link marker: whether a link wrote it within
/// [`LINK_SYNC_FRESH`] of `now`. The marker is removed whatever it held,
/// so it stands in for one session-start sync at most.
pub(super) fn take_link_sync(store_file: &Path, now: SystemTime) -> bool {
    let marker = link_sync_marker(store_file);
    let Ok(state) = std::fs::read_to_string(&marker) else {
        return false;
    };
    if let Err(e) = std::fs::remove_file(&marker) {
        debug_log::logf(format_args!("link sync marker remove failed: {e}"));
    }
    let Ok(secs) = state.trim().parse::<u64>() else {
        return false;
    };
    let linked = UNIX_EPOCH + Duration::from_secs(secs);
    now.duration_since(linked)
        .is_ok_and(|age| age <= LINK_SYNC_FRESH)
}

const MARKER_PENDING: &str = "pending";
const MARKER_DONE: &str = "done";

#[cfg(test)]
pub(super) mod fixtures {
    //! A real presage SqliteStore on a temp dir, plus row builders.

    use super::*;
    use presage::libsignal_service::Profile;
    use presage::libsignal_service::groups_v2::Role;
    use presage::libsignal_service::prelude::{Timer, phonenumber};
    use presage::libsignal_service::proto::Verified;
    use presage::model::groups::{Group, Member};
    use presage::model::identity::OnNewIdentity;

    pub(in crate::backend::native) async fn open_store(dir: &Path) -> SqliteStore {
        let path = dir.join("store.sqlite");
        SqliteStore::open(path.to_str().unwrap(), OnNewIdentity::Trust)
            .await
            .expect("open temp store")
    }

    pub(in crate::backend::native) fn contact(
        uuid: &str,
        phone: Option<&str>,
        name: &str,
        key: Option<KeyBytes>,
    ) -> StoreContact {
        StoreContact {
            uuid: Uuid::parse_str(uuid).unwrap(),
            phone_number: phone.map(|p| phonenumber::parse(None, p).unwrap()),
            name: name.to_string(),
            verified: Verified::default(),
            profile_key: key.map(|k| k.to_vec()).unwrap_or_default(),
            expire_timer: 0,
            expire_timer_version: 1,
            inbox_position: 0,
            avatar: None,
        }
    }

    pub(in crate::backend::native) async fn save_contact(
        store: &mut SqliteStore,
        contact: StoreContact,
    ) {
        store.save_contact(&contact).await.unwrap();
    }

    /// A profile cached under `key` (also recorded as their latest key,
    /// as presage's fetch does).
    pub(in crate::backend::native) async fn save_profile(
        store: &mut SqliteStore,
        uuid: &str,
        key: KeyBytes,
        given: &str,
        family: Option<&str>,
    ) {
        let profile = Profile {
            name: Some(ProfileName {
                given_name: given.to_string(),
                family_name: family.map(str::to_string),
            }),
            ..Default::default()
        };
        store
            .save_profile(
                Uuid::parse_str(uuid).unwrap(),
                ProfileKey::create(key),
                profile,
                chrono::Utc::now(),
            )
            .await
            .unwrap();
    }

    /// presage's record of the latest key a sender used.
    pub(in crate::backend::native) async fn note_profile_key(
        store: &mut SqliteStore,
        uuid: &str,
        key: KeyBytes,
    ) {
        store
            .upsert_profile_key(&Uuid::parse_str(uuid).unwrap(), ProfileKey::create(key))
            .await
            .unwrap();
    }

    pub(in crate::backend::native) async fn save_group(
        store: &SqliteStore,
        master_key: [u8; 32],
        title: &str,
        members: &[(&str, KeyBytes)],
    ) {
        save_group_with_admins(store, master_key, title, members, &[]).await;
    }

    pub(in crate::backend::native) async fn save_group_with_admins(
        store: &SqliteStore,
        master_key: [u8; 32],
        title: &str,
        members: &[(&str, KeyBytes)],
        admins: &[&str],
    ) {
        let group = Group {
            title: title.to_string(),
            avatar: String::new(),
            disappearing_messages_timer: Some(Timer { duration: 300 }),
            access_control: None,
            revision: 1,
            members: members
                .iter()
                .map(|(uuid, key)| Member {
                    aci: Aci::from(Uuid::parse_str(uuid).unwrap()),
                    role: match admins.contains(uuid) {
                        true => Role::Administrator,
                        false => Role::Default,
                    },
                    profile_key: ProfileKey::create(*key),
                    joined_at_revision: 0,
                    label: None,
                    label_emoji: None,
                })
                .collect(),
            pending_members: vec![],
            requesting_members: vec![],
            invite_link_password: vec![],
            description: None,
        };
        store.save_group(master_key, group).await.unwrap();
    }

    pub(in crate::backend::native) async fn contact_row(
        store: &SqliteStore,
        uuid: &str,
    ) -> StoreContact {
        let aci: ServiceId = Aci::from(Uuid::parse_str(uuid).unwrap()).into();
        store
            .contact_by_id(&aci)
            .await
            .unwrap()
            .expect("row exists")
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use presage::libsignal_service::content::{Content, Metadata};
    use presage::libsignal_service::proto;

    const OWN: &str = "00000000-0000-4000-8000-000000000000";
    const ALICE: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const BOB: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    const CAROL: &str = "cccccccc-0000-4000-8000-000000000003";
    const DAVE: &str = "dddddddd-0000-4000-8000-000000000004";
    const K1: KeyBytes = [1u8; 32];
    const K2: KeyBytes = [2u8; 32];
    const K3: KeyBytes = [3u8; 32];

    // --- names and contact classification ---

    #[test]
    fn display_name_joins_given_and_family_and_drops_blanks() {
        let name = |given: &str, family: Option<&str>| ProfileName {
            given_name: given.to_string(),
            family_name: family.map(str::to_string),
        };
        assert_eq!(
            display_name(Some(&name("Bob", Some("Smith")))).as_deref(),
            Some("Bob Smith")
        );
        assert_eq!(
            display_name(Some(&name("Bob", None))).as_deref(),
            Some("Bob")
        );
        assert_eq!(
            display_name(Some(&name("", Some("Smith")))).as_deref(),
            Some("Smith")
        );
        assert_eq!(display_name(Some(&name("  ", None))), None);
        assert_eq!(display_name(None), None);
    }

    #[test]
    fn a_nameless_numberless_row_is_not_a_synced_contact() {
        assert!(is_synced_contact(&contact(
            ALICE,
            Some("+15550001111"),
            "Alice",
            None
        )));
        assert!(is_synced_contact(&contact(
            ALICE,
            Some("+15550001111"),
            "",
            None
        )));
        assert!(
            is_synced_contact(&contact(CAROL, None, "Carol", None)),
            "a username-only contact has a name"
        );
        assert!(
            !is_synced_contact(&contact(BOB, None, "", Some(K1))),
            "presage's first-sight row for a stranger (#878)"
        );
    }

    // --- cached profiles ---

    #[tokio::test]
    async fn the_book_reads_cached_names_under_the_latest_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_store(dir.path()).await;
        // Bob: stranger, fetched by presage on first sight.
        save_profile(&mut store, BOB, K1, "Bob", Some("Builder")).await;
        // Carol: only a group roster key, profile cached under it.
        save_profile(&mut store, CAROL, K2, "Carol", None).await;
        // Dave: profile cached under K1, but he has since rotated to K3.
        save_profile(&mut store, DAVE, K1, "Old Dave", None).await;
        note_profile_key(&mut store, DAVE, K3).await;

        let book = load_profile_book(
            &store,
            HashMap::from([
                (BOB.to_string(), None),
                (CAROL.to_string(), Some(K2)),
                (DAVE.to_string(), Some(K1)),
                (ALICE.to_string(), None),
            ]),
        )
        .await;

        assert_eq!(book.name(BOB), Some("Bob Builder"));
        assert_eq!(book.name(CAROL), Some("Carol"));
        assert_eq!(book.key(DAVE), Some(K3), "profile_keys beats the fallback");
        assert_eq!(book.name(DAVE), None, "nothing cached under the new key");
        assert_eq!(book.key(ALICE), None, "no key anywhere");
    }

    // --- planning ---

    fn book_with(entries: &[(&str, KeyBytes, Option<KeyBytes>)]) -> ProfileBook {
        // (aci, latest key, key the cached profile was fetched with)
        let mut book = ProfileBook::default();
        for (aci, key, fetched) in entries {
            if let Some(fetched) = fetched {
                book.record(aci, *fetched, Some("cached".to_string()));
            }
            book.note_key(aci, *key);
        }
        book
    }

    #[test]
    fn plan_fetches_each_person_and_key_once() {
        let mut book = book_with(&[(BOB, K1, None)]);
        let mut planner = ProfilePlanner::default();
        assert_eq!(
            planner.plan(BOB, None, OWN, false, &mut book),
            Some(ProfileJob {
                aci: BOB.to_string(),
                key: K1
            })
        );
        assert_eq!(planner.plan(BOB, None, OWN, false, &mut book), None, "once");
        assert_eq!(
            planner.plan(BOB, Some(K2), OWN, false, &mut book),
            Some(ProfileJob {
                aci: BOB.to_string(),
                key: K2
            }),
            "a new key on the wire is worth a fetch"
        );
        assert_eq!(book.key(BOB), Some(K2));
    }

    #[test]
    fn plan_skips_self_named_contacts_keyless_and_current_profiles() {
        let mut book = book_with(&[(OWN, K1, None), (ALICE, K1, None), (CAROL, K2, Some(K2))]);
        let mut planner = ProfilePlanner::default();
        assert_eq!(planner.plan(OWN, None, OWN, false, &mut book), None, "self");
        assert_eq!(
            planner.plan(ALICE, Some(K1), OWN, true, &mut book),
            None,
            "a contact name wins; no fetch needed"
        );
        assert_eq!(
            planner.plan(DAVE, None, OWN, false, &mut book),
            None,
            "no key"
        );
        assert_eq!(
            planner.plan(CAROL, None, OWN, false, &mut book),
            None,
            "cached"
        );
        assert_eq!(
            planner.plan(CAROL, Some(K3), OWN, false, &mut book),
            Some(ProfileJob {
                aci: CAROL.to_string(),
                key: K3
            }),
            "cached under an older key"
        );
    }

    fn content(sender: &str, body: impl Into<ContentBody>) -> Received {
        let sender: ServiceId = Aci::from(Uuid::parse_str(sender).unwrap()).into();
        let metadata = Metadata {
            sender,
            destination: Aci::from(Uuid::parse_str(OWN).unwrap()).into(),
            sender_device: 1u32.try_into().unwrap(),
            pni_verified: None,
            client_timestamp: chrono::DateTime::from_timestamp_millis(1_000).unwrap(),
            server_timestamp: chrono::DateTime::from_timestamp_millis(1_000).unwrap(),
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            server_guid: None,
        };
        Received::Content(Box::new(Content::from_body(body, metadata)))
    }

    #[test]
    fn hints_name_the_peer_and_the_key_their_message_carried() {
        let with_key = proto::DataMessage {
            body: Some("hi".into()),
            profile_key: Some(K1.to_vec()),
            ..Default::default()
        };
        assert_eq!(
            profile_hint(&content(BOB, with_key.clone()), OWN),
            Some((BOB.to_string(), Some(K1)))
        );
        let edit = proto::EditMessage {
            target_sent_timestamp: Some(1),
            data_message: Some(with_key.clone()),
        };
        assert_eq!(
            profile_hint(&content(BOB, edit), OWN),
            Some((BOB.to_string(), Some(K1)))
        );
        let typing = proto::TypingMessage {
            timestamp: Some(1),
            action: Some(proto::typing_message::Action::Started.into()),
            group_id: None,
        };
        assert_eq!(
            profile_hint(&content(CAROL, typing), OWN),
            Some((CAROL.to_string(), None)),
            "any traffic names its sender; the key comes from the book"
        );
        assert_eq!(profile_hint(&content(OWN, with_key), OWN), None, "self");
        assert_eq!(profile_hint(&Received::QueueEmpty, OWN), None);
    }

    // --- the worker ---

    /// Scripted fetcher: answers per ACI, in order, recording each call.
    struct Fake {
        answers: HashMap<String, Vec<Result<Option<String>, FetchError>>>,
        calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl ProfileFetcher for Fake {
        async fn fetch(&mut self, aci: &str, _key: KeyBytes) -> Result<Option<String>, FetchError> {
            self.calls.borrow_mut().push(aci.to_string());
            let queue = self.answers.get_mut(aci).expect("scripted");
            queue.remove(0)
        }
    }

    fn job(aci: &str) -> ProfileJob {
        ProfileJob {
            aci: aci.to_string(),
            key: K1,
        }
    }

    fn result(aci: &str, name: Option<&str>) -> ProfileResult {
        ProfileResult {
            aci: aci.to_string(),
            key: K1,
            name: name.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn the_worker_batches_results_and_skips_failures_silently() {
        let calls = std::rc::Rc::default();
        let fake = Fake {
            answers: HashMap::from([
                (BOB.to_string(), vec![Ok(Some("Bob".to_string()))]),
                (
                    CAROL.to_string(),
                    vec![Err(FetchError::Failed("404".into()))],
                ),
                (DAVE.to_string(), vec![Ok(None)]),
            ]),
            calls: std::rc::Rc::clone(&calls),
        };
        let (job_tx, job_rx) = mpsc::unbounded_channel();
        let (result_tx, mut result_rx) = mpsc::unbounded_channel();
        for aci in [BOB, CAROL, DAVE] {
            job_tx.send(job(aci)).unwrap();
        }
        drop(job_tx);
        run_profile_worker(fake, job_rx, result_tx, Duration::ZERO).await;

        assert_eq!(
            result_rx.try_recv().unwrap(),
            vec![result(BOB, Some("Bob")), result(DAVE, None)],
            "one batch for a queue drained in one go; the failure left out"
        );
        assert!(
            result_rx.try_recv().is_err(),
            "channel closed, nothing else"
        );
        assert_eq!(calls.borrow().as_slice(), [BOB, CAROL, DAVE]);
    }

    #[tokio::test]
    async fn a_rate_limit_pauses_then_retries_the_same_job() {
        let calls = std::rc::Rc::default();
        let fake = Fake {
            answers: HashMap::from([
                (
                    BOB.to_string(),
                    vec![
                        Err(FetchError::RateLimited(Some(Duration::from_millis(80)))),
                        Ok(Some("Bob".to_string())),
                    ],
                ),
                (CAROL.to_string(), vec![Ok(Some("Carol".to_string()))]),
            ]),
            calls: std::rc::Rc::clone(&calls),
        };
        let (job_tx, job_rx) = mpsc::unbounded_channel();
        let (result_tx, mut result_rx) = mpsc::unbounded_channel();
        job_tx.send(job(BOB)).unwrap();
        job_tx.send(job(CAROL)).unwrap();
        drop(job_tx);
        let start = std::time::Instant::now();
        run_profile_worker(fake, job_rx, result_tx, Duration::ZERO).await;

        assert!(
            start.elapsed() >= Duration::from_millis(80),
            "waited out Retry-After"
        );
        assert_eq!(calls.borrow().as_slice(), [BOB, BOB, CAROL]);
        let mut got = Vec::new();
        while let Ok(batch) = result_rx.try_recv() {
            got.extend(batch);
        }
        assert_eq!(
            got,
            vec![result(BOB, Some("Bob")), result(CAROL, Some("Carol"))]
        );
    }

    #[test]
    fn rate_limits_are_told_apart_from_other_failures() {
        use presage::libsignal_service::prelude::ServiceError;
        let limited = presage::Error::<SqliteStoreError>::ProfileManagerError(
            ProfileManagerError::ServiceError(ServiceError::RateLimitExceeded {
                retry_after: Some(chrono::Duration::seconds(30)),
            }),
        );
        assert_eq!(
            classify_fetch_error(&limited),
            FetchError::RateLimited(Some(Duration::from_secs(30)))
        );
        let bare =
            presage::Error::<SqliteStoreError>::ServiceError(ServiceError::RateLimitExceeded {
                retry_after: None,
            });
        assert_eq!(classify_fetch_error(&bare), FetchError::RateLimited(None));
        let missing = presage::Error::<SqliteStoreError>::ProfileManagerError(
            ProfileManagerError::ServiceError(ServiceError::NotFoundError),
        );
        assert!(matches!(
            classify_fetch_error(&missing),
            FetchError::Failed(_)
        ));
    }

    // --- one-time repair of pre-#878 stores ---

    #[tokio::test]
    async fn repair_blanks_profile_named_rows_once_and_asks_for_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let marker = repair_marker(&dir.path().join("store.sqlite"));
        let mut store = open_store(dir.path()).await;
        // Synced contact with a number: untouched even with a profile key.
        save_contact(
            &mut store,
            contact(ALICE, Some("+15550001111"), "Alice", None),
        )
        .await;
        note_profile_key(&mut store, ALICE, K1).await;
        // Pre-#878 damage: no number, the profile name as the contact name.
        save_contact(&mut store, contact(BOB, None, "Bob Builder", Some(K2))).await;
        note_profile_key(&mut store, BOB, K2).await;
        // Username-only contact presage never fetched: no profile key.
        save_contact(&mut store, contact(CAROL, None, "Carol", None)).await;

        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );
        assert_eq!(contact_row(&store, BOB).await.name, "", "blanked");
        assert_eq!(
            contact_row(&store, BOB).await.profile_key,
            K2.to_vec(),
            "rest kept"
        );
        assert_eq!(contact_row(&store, ALICE).await.name, "Alice");
        assert_eq!(contact_row(&store, CAROL).await.name, "Carol");

        // Until a storage sync completes, every session start syncs again, and
        // touches nothing: a post-fix username-only contact with a name and
        // a profile key must survive.
        save_contact(&mut store, contact(DAVE, None, "Dave", Some(K3))).await;
        note_profile_key(&mut store, DAVE, K3).await;
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );
        assert_eq!(contact_row(&store, DAVE).await.name, "Dave");

        assert!(note_storage_sync(&marker, &Ok::<(), String>(())));
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done
        );
        assert_eq!(contact_row(&store, DAVE).await.name, "Dave");
    }

    /// A store whose repair waits for a storage sync.
    async fn pending_repair(dir: &Path) -> (SqliteStore, PathBuf) {
        let marker = repair_marker(&dir.join("store.sqlite"));
        let mut store = open_store(dir).await;
        save_contact(&mut store, contact(BOB, None, "Bob Builder", Some(K2))).await;
        note_profile_key(&mut store, BOB, K2).await;
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );
        (store, marker)
    }

    /// The session-start sync is bounded: a sync that never completes is
    /// given up after the timeout, reports "not done" so the session goes
    /// on with the directory it has, and leaves the repair pending for the
    /// next session start.
    #[tokio::test]
    async fn a_hung_storage_sync_times_out_and_leaves_the_repair_pending() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, marker) = pending_repair(dir.path()).await;
        let start = std::time::Instant::now();
        let done = run_storage_sync(
            std::future::pending::<Result<(), String>>(),
            &marker,
            Duration::from_millis(50),
        )
        .await;
        assert!(!done, "timed out");
        assert!(start.elapsed() >= Duration::from_millis(50));
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded,
            "still pending"
        );
    }

    /// Within the timeout, the outcome decides as `note_storage_sync` does:
    /// an error leaves the repair pending, success finishes it.
    #[tokio::test]
    async fn a_storage_sync_within_the_timeout_counts_by_its_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, marker) = pending_repair(dir.path()).await;
        let long = Duration::from_secs(60);
        assert!(!run_storage_sync(async { Err::<(), _>("offline") }, &marker, long).await);
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );
        assert!(run_storage_sync(async { Ok::<(), String>(()) }, &marker, long).await);
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done
        );
    }

    /// The link marker (#895) stands in for one session-start sync, and
    /// only shortly after the link: it is consumed on first read, and a
    /// stale or unreadable one doesn't count.
    #[test]
    fn a_link_sync_counts_once_and_only_while_fresh() {
        use std::time::SystemTime;
        let dir = tempfile::tempdir().unwrap();
        let store_file = dir.path().join("store.sqlite");
        let now = SystemTime::now();

        assert!(!take_link_sync(&store_file, now), "no link, no marker");

        note_link_sync(&store_file, now);
        assert!(take_link_sync(&store_file, now + Duration::from_secs(5)));
        assert!(!link_sync_marker(&store_file).exists(), "consumed");
        assert!(!take_link_sync(&store_file, now), "one-time");

        note_link_sync(&store_file, now);
        assert!(
            !take_link_sync(&store_file, now + LINK_SYNC_FRESH + Duration::from_secs(1)),
            "a link long ago (siggy quit before receiving) doesn't count"
        );
        assert!(!link_sync_marker(&store_file).exists(), "stale one removed");

        std::fs::write(link_sync_marker(&store_file), "garbage").unwrap();
        assert!(!take_link_sync(&store_file, now));
        assert!(!link_sync_marker(&store_file).exists());

        // A clock that went backwards since the link: not fresh either way.
        note_link_sync(&store_file, now);
        assert!(!take_link_sync(
            &store_file,
            now - LINK_SYNC_FRESH - Duration::from_secs(1)
        ));
    }

    /// Contacts come from the storage service since #777, so "done" means a
    /// storage sync completed: a failed one leaves the repair pending (the
    /// next session start syncs again), only a successful one finishes it.
    #[tokio::test]
    async fn only_a_completed_storage_sync_finishes_the_repair() {
        let dir = tempfile::tempdir().unwrap();
        let marker = repair_marker(&dir.path().join("store.sqlite"));
        let mut store = open_store(dir.path()).await;
        save_contact(&mut store, contact(BOB, None, "Bob Builder", Some(K2))).await;
        note_profile_key(&mut store, BOB, K2).await;
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );

        assert!(!note_storage_sync(&marker, &Err::<(), _>("offline")));
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded,
            "a failed sync leaves it pending"
        );

        assert!(note_storage_sync(&marker, &Ok::<(), String>(())));
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done,
            "a completed sync finishes it"
        );
        assert!(note_storage_sync(&marker, &Ok::<(), String>(())));
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done,
            "and later syncs keep it done"
        );
    }

    #[tokio::test]
    async fn a_clean_store_needs_no_repair_ever() {
        let dir = tempfile::tempdir().unwrap();
        let marker = repair_marker(&dir.path().join("store.sqlite"));
        let mut store = open_store(dir.path()).await;
        save_contact(
            &mut store,
            contact(ALICE, Some("+15550001111"), "Alice", None),
        )
        .await;
        save_contact(&mut store, contact(BOB, None, "", Some(K1))).await;
        note_profile_key(&mut store, BOB, K1).await;

        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done
        );
        // Later rows are never touched by it.
        save_contact(&mut store, contact(CAROL, None, "Carol", Some(K2))).await;
        note_profile_key(&mut store, CAROL, K2).await;
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done
        );
        assert_eq!(contact_row(&store, CAROL).await.name, "Carol");
        mark_repair_done(&marker);
        assert_eq!(
            repair_first_sight_rows(&mut store, &marker).await,
            Repair::Done
        );
    }
}
