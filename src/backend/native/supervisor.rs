//! Receive supervisor (#642 U11 stage 2, plan KTD-2/KTD-5/KTD-6).
//!
//! Owns the long-lived engine thread: opens the account store, loads the
//! registered [`Manager`], emits the store's contact/group directory, then
//! consumes `receive_messages()` item by item - map, journal (KTD-2),
//! emit, and only then pull the next item. `QueueEmpty` maps to
//! [`SignalEvent::SyncComplete`] (KTD-5); the wall-clock sync heuristic
//! never runs natively. Items from blocked contacts and groups are dropped
//! first, before any of that (U16 PR C, against the set the adapter
//! mirrors into [`ReceiveEngine::blocked`]).
//!
//! Since the #777 presage bump:
//! - presage acks each envelope to the server only after it has decrypted
//!   and stored it, just before yielding the item here (an envelope
//!   dropped unacked is delivered again on the next connection). The
//!   journal still matters: the window between that ack and the journal
//!   append below is unchanged (see `journal.rs`).
//! - presage sends delivery receipts itself, for sealed-sender
//!   DataMessages and EditMessages (Signal-Android's rule), batched until
//!   the queue drains. siggy sends none of its own.
//! - Contacts, and the block flags presage filters by, come from the
//!   storage service. presage syncs at link time and when another device
//!   announces a change (a FetchLatest sync for the storage manifest,
//!   after which this loop reloads the directory); siggy syncs once more
//!   at every session start, before receive (#895). presage drops and
//!   acks content from threads its store marks blocked, so a stale flag
//!   after a phone-side unblock loses messages server-side: see
//!   [`session_start_sync`]. Each directory reload tells the app who is
//!   blocked there ([`emit_blocked`]).
//!
//! Reconnect policy (plan flow question Q4 default): network-class errors
//! retry indefinitely with capped exponential backoff - a laptop that
//! slept through the night reconnects on wake without ceremony. Auth and
//! store errors terminate with actionable copy instead; retrying those
//! would loop forever against a server that already said no.
//!
//! Everything here runs on the [`EngineThread`]'s current-thread runtime
//! because the store futures are partially `!Send` (KTD-8); the main
//! thread sees only the mpsc event stream and the watch status.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt;
use presage::libsignal_service::prelude::Uuid;
use presage::manager::{DeviceStatus, Manager};
use presage::model::messages::Received;
use presage::store::{ContentsStore, Thread};
use presage_store_sqlite::SqliteStore;
use tokio::sync::{mpsc, watch};

use crate::debug_log;
use crate::signal::types::{
    BlockReport, Contact, Group, ListedChat, MissingFile, ProfileNameEntry, SignalEvent,
};

use super::attachments;
use super::copies;
use super::group_admin::{self, GroupState};
use super::guarded_store::{Engine, GuardedStore, Use};
use super::identities::Identities;
use super::journal::{JournalEvent, JournalWriter};
use super::profiles::{self, KeyBytes, ProfileBook, ProfileJob, ProfilePlanner, ProfileResult};
use super::receive::{self, IdentityResolver};
use super::runtime::EngineThread;

/// Connection lifecycle as the main loop sees it, published over a watch
/// channel so `drain_events` reflects the latest state without queueing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineStatus {
    /// Opening the store / websocket (initial state).
    Connecting,
    /// Receive stream is live.
    Connected,
    /// Stream lost; retrying with capped backoff (1-based attempt count).
    Reconnecting { attempt: u32 },
    /// Unrecoverable: auth revoked or store unusable. The copy is
    /// user-facing (rendered via `app.connection_error`).
    Terminal(String),
}

/// One boundary event plus the journal row that guarantees it survives a
/// crash. `journal_id` is `None` for transient events and when journaling
/// is unavailable (in-memory DB in tests).
pub struct EngineEvent {
    pub journal_id: Option<i64>,
    pub event: SignalEvent,
}

/// Handle the adapter holds: the event queue, the status watch, the send
/// command channel (U12), and the engine thread keeping them all alive.
pub struct ReceiveEngine {
    pub events: mpsc::UnboundedReceiver<EngineEvent>,
    pub status: watch::Receiver<EngineStatus>,
    /// Adapter → engine send path (#642 U12). A closed receiver means the
    /// engine thread is gone; `dispatch` fails the send honestly.
    pub commands: mpsc::UnboundedSender<super::send::SendCommand>,
    /// What the user did and the engine answers only if it fails (#1042).
    pub silent: super::send::SilentActions,
    /// The files the app wants (#1058). Each is answered by a
    /// [`SignalEvent::FileFetched`].
    pub files: mpsc::UnboundedSender<MissingFile>,
    /// Adapter → engine mirror of the app's blocked conversations (U16
    /// PR C). The receive loop drops traffic from these before mapping,
    /// journaling or acking it, like signal-cli does for blocked contacts
    /// and groups. The adapter republishes whenever the app's set changes.
    pub blocked: watch::Sender<HashSet<String>>,
    /// `None` only in tests that fake the channels; production always
    /// carries the thread handle so the supervisor outlives frames.
    #[allow(dead_code)]
    thread: Option<EngineThread<()>>,
}

impl ReceiveEngine {
    /// Hand the engine something the user did that it answers only if it
    /// fails. False if its thread is gone.
    pub fn send_silent(&self, command: super::send::SendCommand) -> bool {
        self.silent.count(&command);
        self.commands.send(command).is_ok()
    }

    /// Test seam: a ReceiveEngine around hand-fed channels, no thread. The
    /// blocked-set mirror starts empty; tests read it back via `blocked`.
    /// Nobody fetches files until the test sets `files`.
    #[cfg(test)]
    pub fn for_test(
        events: mpsc::UnboundedReceiver<EngineEvent>,
        status: watch::Receiver<EngineStatus>,
        commands: mpsc::UnboundedSender<super::send::SendCommand>,
    ) -> Self {
        Self {
            events,
            status,
            commands,
            silent: Default::default(),
            files: mpsc::unbounded_channel().0,
            blocked: watch::Sender::new(HashSet::new()),
            thread: None,
        }
    }
}

/// Spawn the supervisor on its engine thread. `journal_db` is siggy.db's
/// path (None disables journaling - in-memory test DBs only; production
/// callers always pass it, this is not a soft-degrade switch). `blocked` is
/// the app's blocked set at startup: the mirror holds it before the engine
/// thread exists, so the first backlog item is already filtered.
pub fn spawn(
    store_file: PathBuf,
    journal_db: Option<PathBuf>,
    download_dir: PathBuf,
    blocked: HashSet<String>,
) -> Result<ReceiveEngine> {
    // Single-instance guard (#685), taken before the engine thread exists
    // so a second siggy fails fast with the actionable copy instead of
    // fighting this one over the websocket session. Held until exit.
    super::store::lock_store(&store_file)?;
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (blocked_tx, blocked_rx) = watch::channel(blocked);
    let (file_tx, file_rx) = mpsc::unbounded_channel();
    let silent = super::send::SilentActions::default();
    let working = silent.clone();
    let thread = EngineThread::spawn("siggy-native-receive", move || async move {
        // The send loop shares the LocalSet with the receive supervisor
        // (one engine thread, one Manager model each - plan KTD-8); it
        // exits on its own once the adapter's command sender is gone.
        let identities = Arc::new(Identities::open(&store_file));
        tokio::task::spawn_local(super::send::run_send_loop(
            store_file.clone(),
            command_rx,
            event_tx.clone(),
            identities.clone(),
            working,
        ));
        if let Some(siggy_db) = journal_db.clone() {
            tokio::task::spawn_local(copies::run_cleaner(store_file.clone(), siggy_db));
        }
        tokio::task::spawn_local(attachments::run_file_loop(
            store_file.clone(),
            download_dir.clone(),
            file_rx,
            event_tx.clone(),
            identities.clone(),
        ));
        run_supervisor(
            store_file,
            journal_db,
            download_dir,
            event_tx,
            status_tx,
            blocked_rx,
            identities,
        )
        .await;
    })?;
    Ok(ReceiveEngine {
        events: event_rx,
        status: status_rx,
        commands: command_tx,
        silent,
        files: file_tx,
        blocked: blocked_tx,
        thread: Some(thread),
    })
}

/// Same schedule as `ReconnectPolicy::backoff` (2s, 4s, ... capped 30s)
/// but with no attempt cap: the native engine self-heals indefinitely for
/// network-class failures instead of using the main loop's supervisor.
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.min(6)).min(30))
}

/// How often the keys of those shown as verified are looked at (#999).
const KEY_CHECK: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(super) enum SessionEnd {
    /// Retry after backoff (network-class, or the stream simply ended).
    Retry(String),
    /// Stop the engine and surface the message (auth/store class).
    Terminal(String),
}

async fn run_supervisor(
    store_file: PathBuf,
    journal_db: Option<PathBuf>,
    download_dir: PathBuf,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    status_tx: watch::Sender<EngineStatus>,
    blocked: watch::Receiver<HashSet<String>>,
    identities: Arc<Identities>,
) {
    let journal = match &journal_db {
        Some(path) => match JournalWriter::open(path) {
            Ok(writer) => Some(writer),
            Err(e) => {
                // Without a journal the KTD-2 contract is void; running
                // anyway would silently downgrade durability.
                let _ = status_tx.send(EngineStatus::Terminal(format!(
                    "native engine: cannot open receive journal: {e}"
                )));
                return;
            }
        },
        None => None,
    };

    let sinks = ItemSinks {
        journal: journal.as_ref(),
        events: &event_tx,
        copies: None,
    };
    let mut attempt: u32 = 0;
    loop {
        let end = run_session(
            &store_file,
            &download_dir,
            &sinks,
            &status_tx,
            &blocked,
            &identities,
            &mut attempt,
        )
        .await;
        if event_tx.is_closed() {
            // The adapter (and with it the app) is gone; nobody is
            // listening. Exit quietly.
            return;
        }
        match end {
            SessionEnd::Terminal(msg) => {
                debug_log::logf(format_args!("native receive terminal: {msg}"));
                let _ = status_tx.send(EngineStatus::Terminal(msg));
                return;
            }
            SessionEnd::Retry(detail) => {
                attempt += 1;
                debug_log::logf(format_args!(
                    "native receive retry (attempt {attempt}): {detail}"
                ));
                let _ = status_tx.send(EngineStatus::Reconnecting { attempt });
                tokio::time::sleep(backoff(attempt)).await;
            }
        }
    }
}

/// One stream lifetime: store open → manager → directory emission →
/// receive loop. Returns how it ended so the supervisor can decide
/// between backoff and termination.
async fn run_session(
    store_file: &std::path::Path,
    download_dir: &std::path::Path,
    sinks: &ItemSinks<'_>,
    status_tx: &watch::Sender<EngineStatus>,
    blocked: &watch::Receiver<HashSet<String>>,
    identities: &Arc<Identities>,
    attempt: &mut u32,
) -> SessionEnd {
    let event_tx = sinks.events;
    let Some(path) = store_file.to_str() else {
        return SessionEnd::Terminal("native store path is not valid UTF-8".into());
    };
    // Store-open failures are terminal: the file is local, retrying cannot
    // fix corruption, and `--check` / `--reset-account` own the recovery
    // copy (same classification as linking.rs's Corrupt).
    let store = match GuardedStore::open(path, identities.clone(), Use::Receiving).await {
        Ok(store) => store,
        Err(e) => {
            return SessionEnd::Terminal(format!(
                "native engine: cannot open account store (run --check; --reset-account recovers): {e}"
            ));
        }
    };
    let mut manager = match Manager::load_registered(store).await {
        Ok(manager) => manager,
        Err(e) => return classify_manager_error(e),
    };
    let own_id = manager.registration_data().service_ids.aci;
    let own_aci = own_id.to_string();
    let own_e164 = {
        use presage::libsignal_service::prelude::phonenumber::Mode;
        manager
            .registration_data()
            .phone_number
            .format()
            .mode(Mode::E164)
            .to_string()
    };

    // A cloned store handle for directory reads after `receive_messages`
    // mutably borrows the manager.
    let mut store_handle = manager.store().clone();

    // One-time repair of contact rows presage overwrote with profile names
    // before the #878 fix (U16 PR D); it must run before the directory,
    // or the damaged rows pass for contacts.
    let repair_marker = profiles::repair_marker(store_file);
    let repair = profiles::repair_first_sight_rows(&mut store_handle, &repair_marker).await;

    // Directory snapshot so conversations render with names immediately
    // (native twin of the startup listContacts/listGroups round-trip).
    let mut resolver = reload(&store_handle, own_id, &own_e164, identities, event_tx).await;

    // Lazily loaded second Manager for stickers' pictures (`get_attachment`
    // takes &self; the receive stream owns `manager` mutably) - a session
    // that never sees a sticker never pays for it.
    let mut sticker_manager: Option<Engine> = None;

    let sinks = &ItemSinks {
        copies: Some(&store_handle),
        ..*sinks
    };
    let mut fetch_sticker = async |item: &Received, events: &mut Vec<SignalEvent>| {
        let manager = &mut sticker_manager;
        attachments::fetch_sticker(events, item, manager, store_file, identities, download_dir)
            .await;
    };
    let recovered = recover(&own_aci, &mut resolver, blocked, sinks, &mut fetch_sticker);
    if let Err(end) = recovered.await {
        return end;
    }

    // Contacts and block flags come from the storage service (#777). Sync
    // at every session start, before receive, even on a store that has
    // contacts: a stale block flag makes presage drop and ack a sender's
    // messages (#895, see `session_start_sync`). Best-effort and bounded:
    // an error or a timeout is logged, the session goes on with the
    // directory above, and the next session start (or a FetchLatest)
    // tries again. Only a completed sync re-sends the directory.
    let has_contacts = resolver.has_synced_contacts(&own_aci);
    if session_start_sync(
        || manager.sync_from_storage_service(),
        store_file,
        repair,
        has_contacts,
        profiles::STORAGE_SYNC_TIMEOUT,
    )
    .await
    {
        resolver = reload(&store_handle, own_id, &own_e164, identities, event_tx).await;
    }

    // Profile fetches (U16 PR D) run beside the stream on their own
    // Manager clone, one at a time; results come back to the loop below.
    // Dropping `profile_jobs` at session end stops the worker.
    let (profile_jobs, profile_job_rx) = mpsc::unbounded_channel();
    let (profile_result_tx, mut profile_results) = mpsc::unbounded_channel();
    tokio::task::spawn_local(profiles::run_profile_worker(
        profiles::ManagerFetcher(manager.clone()),
        profile_job_rx,
        profile_result_tx,
        profiles::PROFILE_FETCH_PACE,
    ));
    let mut planner = ProfilePlanner::default();
    queue_profile_backfill(&mut planner, &mut resolver, &own_aci, &profile_jobs);

    let asking = manager.clone();
    let stream = match manager.receive_messages().await {
        Ok(stream) => stream,
        Err(e) => {
            if let Err(end) = announce(None, &store_handle, own_id, identities, sinks).await {
                return end;
            }
            let end = classify_manager_error(e);
            return after_failed_connect(end, asking.device_status(), DEVICE_STATUS_TIMEOUT).await;
        }
    };
    tokio::pin!(stream);
    *attempt = 0;
    let _ = status_tx.send(EngineStatus::Connected);

    // After a long absence many keys can have changed. Until everything that
    // waited is here, they are collected for one notice per chat.
    let mut caught_up = false;

    let mut key_check = tokio::time::interval(KEY_CHECK);
    key_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        // Also wake for profile-fetch results. `biased`: a ready stream
        // item always goes first. `next()` and `recv()` are cancel-safe,
        // so losing a race drops nothing: presage's in-flight envelope
        // (and its unsent ack) lives in the stream, not in `next()`.
        let next = tokio::select! {
            biased;
            item = stream.next() => item,
            Some(batch) = profile_results.recv() => {
                let updates = apply_profile_results(&mut resolver, batch, &own_aci);
                // Contacts first: a renamed fallback name is a contact
                // update, the rest are display-only profile names.
                for event in [
                    (!updates.contacts.is_empty())
                        .then_some(SignalEvent::ContactList(updates.contacts)),
                    (!updates.names.is_empty())
                        .then_some(SignalEvent::ProfileNames(updates.names)),
                ]
                .into_iter()
                .flatten()
                {
                    if event_tx
                        .send(EngineEvent {
                            journal_id: None,
                            event,
                        })
                        .is_err()
                    {
                        return SessionEnd::Terminal("event channel closed".into());
                    }
                }
                continue;
            }
            _ = key_check.tick() => {
                identities.check(&store_handle, own_id, event_tx).await;
                if caught_up
                    && let Err(end) = announce(None, &store_handle, own_id, identities, sinks).await
                {
                    return end;
                }
                continue;
            }
        };
        let Some(item) = next else { break };
        identities
            .before(&item, &store_handle, own_id, event_tx)
            .await;
        caught_up |= matches!(item, Received::QueueEmpty);
        if caught_up {
            let told = announce(Some(&item), &store_handle, own_id, identities, sinks);
            if let Err(end) = told.await {
                return end;
            }
        }
        let fetch_sticker = async |events: &mut Vec<SignalEvent>| {
            fetch_sticker(&item, events).await;
        };
        read_group_roles(&store_handle, &mut resolver, &item, &own_aci).await;
        let processed = process_item(&item, &own_aci, &resolver, blocked, sinks, fetch_sticker);
        let used = match processed.await {
            Ok(used) => used,
            Err(end) => return end,
        };
        // Also after an ignored item: whoever leaves a group says so when
        // they are no member any more.
        if is_directory_older(&store_handle, &resolver, &item, &own_aci).await {
            // presage synced from the storage service, or fetched the
            // changed group, before it yielded this item: re-read
            // what it wrote. Whether that sync worked, presage only
            // logs, so a pending #878 repair stays pending.
            resolver = reload(&store_handle, own_id, &own_e164, identities, event_tx).await;
            queue_profile_backfill(&mut planner, &mut resolver, &own_aci, &profile_jobs);
        }
        // Nor a profile fetch for a sender who is ignored.
        if used && let Some((aci, wire_key)) = profiles::profile_hint(&item, &own_aci) {
            let has_contact_name = resolver.has_contact_name(&aci);
            if let Some(job) = planner.plan(
                &aci,
                wire_key,
                &own_aci,
                has_contact_name,
                &mut resolver.profiles,
            ) {
                let _ = profile_jobs.send(job);
            }
        }
    }
    if let Err(end) = announce(None, &store_handle, own_id, identities, sinks).await {
        return end;
    }
    SessionEnd::Retry("receive stream ended".into())
}

/// siggy's storage-service sync at session start (#777, #895), bounded by
/// `timeout`. Returns whether it completed, i.e. whether the store's
/// contacts changed and the directory needs a reload.
///
/// It runs at every session start, contacts or not, because presage
/// drops *and acks* content from any thread its store marks blocked
/// (Signal-Android's `shouldIgnore` rule), and those flags only change on
/// a storage sync. presage's own syncs run at link time and on a
/// FetchLatest, and it only logs their failures; if one fails, a
/// phone-side unblock is missed and that person's messages are dropped
/// server-side, without a trace in siggy, until a later sync works.
/// Syncing before `receive_messages` means the backlog is filtered with
/// fresh flags.
///
/// The one skip: the first session right after a link, where presage has
/// just synced (`profiles::note_link_sync`), as long as that sync
/// evidently worked (the store has contacts) and no #878 repair waits for
/// one. An error or a timeout is logged and the session goes on: receive
/// must start regardless.
async fn session_start_sync<F, Fut, E>(
    sync: F,
    store_file: &std::path::Path,
    repair: profiles::Repair,
    has_contacts: bool,
    timeout: Duration,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
    let just_linked = profiles::take_link_sync(store_file, std::time::SystemTime::now());
    if just_linked && repair == profiles::Repair::Done && has_contacts {
        debug_log::log("storage sync skipped: presage synced at link time");
        return false;
    }
    profiles::run_storage_sync(sync(), &profiles::repair_marker(store_file), timeout).await
}

/// Whether a stream item is our own device's "fetch the latest storage
/// manifest" sync. presage has already synced from the storage service
/// when it yields one (#777), so the store holds the new contacts.
fn is_storage_manifest_fetch(item: &Received, own_aci: &str) -> bool {
    use presage::libsignal_service::content::ContentBody;
    use presage::libsignal_service::proto::sync_message::{Content, fetch_latest};
    let Received::Content(content) = item else {
        return false;
    };
    let ContentBody::SynchronizeMessage(sync) = &content.body else {
        return false;
    };
    content.metadata.sender.service_id_string() == own_aci
        && matches!(
            &sync.content,
            Some(Content::FetchLatest(fetch))
                if fetch.r#type() == fetch_latest::Type::StorageManifest
        )
}

/// The group that a message is in: a member's, or our own from another
/// device.
fn group_context(item: &Received) -> Option<&presage::libsignal_service::proto::GroupContextV2> {
    use presage::libsignal_service::content::ContentBody;
    use presage::libsignal_service::proto::sync_message::Content as SyncContent;
    let Received::Content(content) = item else {
        return None;
    };
    let message = match &content.body {
        ContentBody::DataMessage(message) => Some(message),
        ContentBody::SynchronizeMessage(sync) => match &sync.content {
            Some(SyncContent::Sent(sent)) => sent.message.as_ref(),
            _ => None,
        },
        _ => None,
    };
    message?.group_v2.as_ref()
}

/// Whether a stream item says that a group changed: a member's update, or
/// our own from another device.
fn is_group_change(item: &Received) -> bool {
    group_context(item)
        .and_then(|group| group.group_change.as_ref())
        .is_some_and(|change| !change.is_empty())
}

/// Whether presage has learned something about the item's group since siggy
/// last read the store. A message can also show that by its revision alone,
/// and then we may have been removed or added.
async fn has_group_moved(
    store: &SqliteStore,
    resolver: &StoreResolver,
    item: &Received,
    own_aci: &str,
) -> bool {
    let key = group_context(item).and_then(|group| group.master_key.as_deref());
    let Some(key) = key.and_then(|key| <[u8; 32]>::try_from(key).ok()) else {
        return false;
    };
    let known = resolver.groups.get(&key).copied();
    group_admin::state(store, key, own_aci).await != known
}

/// Whether the directory that the app has may be older than the store.
async fn is_directory_older(
    store: &SqliteStore,
    resolver: &StoreResolver,
    item: &Received,
    own_aci: &str,
) -> bool {
    is_storage_manifest_fetch(item, own_aci)
        || is_group_change(item)
        || has_group_moved(store, resolver, item, own_aci).await
}

/// Only one at a time: what was read from the store first has to get to the
/// app first, or an old list shows us in a group that we have left.
static RELOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Re-read contacts, groups and cached profiles from the store and send
/// the app the directory. Runs at session start, after every storage sync,
/// which rewrites contacts in the store, and after a group changed.
pub(super) async fn reload_directory(
    store: &SqliteStore,
    own_aci: &str,
    own_e164: &str,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) -> StoreResolver {
    let _turn = RELOAD.lock().await;
    let resolver = load_resolver(store, own_aci, own_e164).await;
    emit_blocked(store, &resolver, event_tx).await;
    emit_directory(store, &resolver, own_aci, own_e164, event_tx).await;
    resolver
}

/// [`reload_directory`], and who is verified (#999).
pub(super) async fn reload(
    store: &SqliteStore,
    own_aci: Uuid,
    own_e164: &str,
    identities: &Identities,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) -> StoreResolver {
    let resolver = reload_directory(store, &own_aci.to_string(), own_e164, event_tx).await;
    identities.send_list(store, own_aci, event_tx).await;
    resolver
}

/// Tell the app whom presage has as blocked (#895): the blocks made on the
/// phone, from the storage service. Before the contacts, so that nobody is
/// announced who is blocked. siggy never writes to this list, and its own
/// blocks are not on it. If it can't be read, the app keeps the last one.
async fn emit_blocked(
    store: &SqliteStore,
    resolver: &StoreResolver,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) {
    let threads = match store.blocked().await {
        Ok(threads) => threads,
        Err(e) => {
            debug_log::logf(format_args!("store block list read failed: {e}"));
            return;
        }
    };
    let blocked = |id: String| ListedChat {
        ids: vec![id],
        blocked: Some(true),
    };
    let (mut people, mut groups) = (Vec::new(), Vec::new());
    for thread in threads {
        match thread {
            Thread::Contact(service_id) => {
                people.push(blocked(resolver.peer_key(&service_id.service_id_string())));
            }
            Thread::Group(master_key) => {
                groups.extend(receive::derive_group_id(&master_key).map(blocked));
            }
        }
    }
    let _ = event_tx.send(EngineEvent {
        journal_id: None,
        event: SignalEvent::BlockList(BlockReport {
            people: Some(people),
            groups: Some(groups),
            asked_at: None,
        }),
    });
}

/// Before an item for a group is mapped, read from the store who is in that
/// group and who its admins are. Before presage yields the item it fetches
/// the group if the message names a newer revision than the stored one,
/// which is also when signal-cli does. The resolver's own snapshot can be
/// older than that.
async fn read_group_roles(
    store: &SqliteStore,
    resolver: &mut StoreResolver,
    item: &Received,
    own_aci: &str,
) {
    use presage::libsignal_service::groups_v2::Role;
    resolver.group_roles = None;
    let Some(master_key) = receive::sender_group(item, own_aci) else {
        return;
    };
    let Some(group_id) = receive::derive_group_id(&master_key) else {
        return;
    };
    match store.group(master_key).await {
        Ok(Some(group)) => {
            let members = group.members.iter();
            let is_admin = |role: &Role| *role == Role::Administrator;
            resolver.group_roles = Some(GroupRoles {
                group_id,
                is_admin: members
                    .map(|m| (m.aci.service_id_string(), is_admin(&m.role)))
                    .collect(),
            });
        }
        Ok(None) => debug_log::log("group message: its group isn't in the store"),
        Err(e) => debug_log::logf(format_args!("group message: store group read failed: {e}")),
    }
}

/// Queue a fetch for everyone the store knows a profile key for whose
/// cached profile (if any) is for an older key or missing: the members of
/// every group, strangers presage met, unnamed contacts. Already-cached
/// profiles cost nothing; each (person, key) is tried once per session.
fn queue_profile_backfill(
    planner: &mut ProfilePlanner,
    resolver: &mut StoreResolver,
    own_aci: &str,
    jobs: &mpsc::UnboundedSender<ProfileJob>,
) {
    for aci in resolver.profiles.acis() {
        let has_contact_name = resolver.has_contact_name(&aci);
        if let Some(job) = planner.plan(
            &aci,
            None,
            own_aci,
            has_contact_name,
            &mut resolver.profiles,
        ) {
            let _ = jobs.send(job);
        }
    }
}

/// Handle what presage has received and siggy hasn't stored, because it was
/// killed in between or couldn't write. The server doesn't send it again.
pub(super) async fn recover(
    own_aci: &str,
    resolver: &mut StoreResolver,
    blocked: &watch::Receiver<HashSet<String>>,
    sinks: &ItemSinks<'_>,
    mut fetch_sticker: impl AsyncFnMut(&Received, &mut Vec<SignalEvent>),
) -> Result<(), SessionEnd> {
    // Without a journal it wouldn't be stored now either.
    let (Some(store), Some(_)) = (sinks.copies, sinks.journal) else {
        return Ok(());
    };
    for content in copies::left(store).await {
        let item = Received::Content(Box::new(content));
        read_group_roles(store, resolver, &item, own_aci).await;
        let fetch_sticker = async |events: &mut Vec<SignalEvent>| {
            fetch_sticker(&item, events).await;
        };
        process_item(&item, own_aci, resolver, blocked, sinks, fetch_sticker).await?;
    }
    Ok(())
}

/// Where a stream item's results go: the KTD-2 journal and the app's
/// event queue.
#[derive(Clone, Copy)]
pub(super) struct ItemSinks<'a> {
    /// `None` when nothing is stored: siggy.db is in memory (incognito), or
    /// there is none yet.
    pub journal: Option<&'a JournalWriter>,
    pub events: &'a mpsc::UnboundedSender<EngineEvent>,
    /// The store where presage has put a copy of the item ([`copies`]).
    pub copies: Option<&'a SqliteStore>,
}

/// One stream item, start to finish: drop it if it comes from a blocked
/// conversation, else map it, journal it, fetch its sticker's picture
/// (`fetch_sticker`) and emit each event. Its files come later, when the app
/// asks for them. `Ok(false)` = dropped as blocked, `Ok(true)` = delivered.
/// `Err` ends the session (the app's event channel is gone).
pub(super) async fn process_item(
    item: &Received,
    own_aci: &str,
    resolver: &impl IdentityResolver,
    blocked: &watch::Receiver<HashSet<String>>,
    sinks: &ItemSinks<'_>,
    fetch_sticker: impl AsyncFnOnce(&mut Vec<SignalEvent>),
) -> Result<bool, SessionEnd> {
    let done = async |events: &[SignalEvent]| {
        if let Some(store) = sinks.copies {
            copies::done(store, item, events).await;
        }
    };
    // U16 PR C, signal-cli parity: traffic from a blocked contact or group
    // is ignored before it is mapped, so it is never journaled (no replay
    // can resurrect it). presage acked the envelope to the server before
    // yielding it, so it is gone for good - as on signal-cli. (Unlike
    // signal-cli, presage has already queued a delivery receipt for a
    // sealed-sender message: siggy's blocked set is not presage's, #777.)
    // The watch guard drops before any await.
    let is_blocked = receive::is_blocked(item, own_aci, resolver, &blocked.borrow());
    if is_blocked {
        debug_log::logf(format_args!(
            "native receive: ignoring an item from a blocked contact or group"
        ));
        done(&[]).await;
        return Ok(false);
    }
    if receive::is_outsider(item, own_aci, resolver) {
        debug_log::log("native receive: ignoring a group item, its sender is no member");
        done(&[]).await;
        return Ok(false);
    }
    let mut events = receive::map_received(item, own_aci, resolver);
    attachments::mark_missing(&mut events, item);
    // Before a sticker's picture is fetched, which can take a while: the
    // server has the ack already.
    let journaled: Vec<_> = events.iter().map(|event| journal(event, sinks)).collect();
    // What couldn't be written is tried again when the next session starts.
    if journaled.iter().all(Result::is_ok) {
        done(&events).await;
    }
    fetch_sticker(&mut events).await;
    for (event, journaled) in events.into_iter().zip(journaled) {
        let journal_id = journaled.ok().flatten();
        if let (Some(writer), Some(id), Some(fetched)) =
            (sinks.journal, journal_id, with_picture(&event))
            && let Err(e) = writer.update(id, &fetched)
        {
            debug_log::logf(format_args!("journal update failed: {e}"));
        }
        emit(event, journal_id, sinks)?;
    }
    Ok(true)
}

/// What the journal is to hold of a message once its sticker's picture is
/// here.
fn with_picture(event: &SignalEvent) -> Option<JournalEvent> {
    let (SignalEvent::MessageReceived(message) | SignalEvent::PollCreated { message, .. }) = event
    else {
        return None;
    };
    let fetched = message.attachments.iter().any(|a| a.local_path.is_some());
    fetched.then(|| JournalEvent::from_signal(event)).flatten()
}

/// Journal `event`, if it is of a kind that is, and hand it to the app.
fn deliver(event: SignalEvent, sinks: &ItemSinks<'_>) -> Result<(), SessionEnd> {
    let journal_id = journal(&event, sinks).ok().flatten();
    emit(event, journal_id, sinks)
}

/// The id of `event` in the journal. `None` if it is of a kind that isn't
/// journaled, or there is no journal.
fn journal(event: &SignalEvent, sinks: &ItemSinks<'_>) -> Result<Option<i64>> {
    // KTD-2 ordering: the journal append commits before this
    // iteration ends, i.e. before the next stream pull can ack
    // anything further. (This item's own envelope was acked just
    // before presage yielded it: the window `journal.rs` covers.)
    match (sinks.journal, JournalEvent::from_signal(event)) {
        (Some(writer), Some(journaled)) => match writer.append(&journaled) {
            Ok(id) => Ok(Some(id)),
            Err(e) => {
                // A failed append re-opens the ack window for this
                // one event; log loudly and still deliver rather
                // than dropping it on the floor.
                debug_log::logf(format_args!("journal append failed: {e}"));
                Err(e)
            }
        },
        _ => Ok(None),
    }
}

fn emit(
    event: SignalEvent,
    journal_id: Option<i64>,
    sinks: &ItemSinks<'_>,
) -> Result<(), SessionEnd> {
    let sent = sinks.events.send(EngineEvent { journal_id, event });
    sent.map_err(|_| SessionEnd::Terminal("event channel closed".into()))
}

/// Say in the chats whose safety number has changed since the last time
/// (#1012), all of them in one event. If `item` brought the new key, it says
/// so before that message.
pub(super) async fn announce(
    item: Option<&Received>,
    store: &SqliteStore,
    own_aci: Uuid,
    identities: &Identities,
    sinks: &ItemSinks<'_>,
) -> Result<(), SessionEnd> {
    let Some(mut news) = identities.news(store, own_aci).await else {
        return Ok(());
    };
    if let Some(Received::Content(content)) = item
        && let SignalEvent::KeysChanged { timestamp_ms, .. } = &mut news.event
    {
        // Not far back, where nobody would see it.
        let sent = content.metadata.client_timestamp.timestamp_millis();
        if (*timestamp_ms - 60_000..*timestamp_ms).contains(&sent) {
            *timestamp_ms = sent;
        }
    }
    deliver(news.event.clone(), sinks)?;
    identities.told(&news);
    Ok(())
}

/// Q4 default: auth/registration problems terminate with actionable copy;
/// everything else (websocket, IO, timeouts) is network-class and retries
/// forever.
fn classify_manager_error(e: presage::Error<presage_store_sqlite::SqliteStoreError>) -> SessionEnd {
    use presage::Error;
    match &e {
        Error::NotYetRegisteredError | Error::RelinkNecessary => SessionEnd::Terminal(format!(
            "native engine: this device is no longer linked ({e}); relink from the phone"
        )),
        Error::MissingKeyError(_) | Error::Store(_) => SessionEnd::Terminal(format!(
            "native engine: account store is unusable ({e}); --reset-account recovers"
        )),
        _ => SessionEnd::Retry(e.to_string()),
    }
}

/// The status bar has room for 60 characters. The data of the old link has to
/// go first: `--setup` alone takes the device for linked (`linking.rs`).
const UNLINKED: &str = "no longer linked: siggy --reset-account, then siggy --setup";
const OUTDATED: &str = "siggy is too old for Signal's server: update siggy";

/// How long to wait for the server's word on this device.
const DEVICE_STATUS_TIMEOUT: Duration = Duration::from_secs(10);

/// siggy couldn't connect. That is final if the server itself says that this
/// device is gone or that siggy is too old. Everything else, a proxy's 403
/// too, is a network error, for which `end` stays as it is.
async fn after_failed_connect<E: std::fmt::Display>(
    end: SessionEnd,
    ask: impl std::future::Future<Output = Result<Option<DeviceStatus>, E>>,
    patience: Duration,
) -> SessionEnd {
    if matches!(end, SessionEnd::Terminal(_)) {
        return end;
    }
    let status = match tokio::time::timeout(patience, ask).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => {
            debug_log::logf(format_args!("native receive: device status unknown: {e}"));
            None
        }
        Err(_) => None,
    };
    match status {
        Some(DeviceStatus::Unlinked) => SessionEnd::Terminal(UNLINKED.into()),
        Some(DeviceStatus::Outdated) => SessionEnd::Terminal(OUTDATED.into()),
        Some(DeviceStatus::Linked) | None => end,
    }
}

/// What a batch of fetched profiles changes in the app.
#[derive(Debug, Default, PartialEq)]
pub(super) struct ProfileUpdates {
    /// Display-only names for people who are not contacts.
    pub names: Vec<ProfileNameEntry>,
    /// Contacts whose storage name was only a fallback (their profile
    /// name or their number) and who now have a fresher profile name. A
    /// contact update, not a profile name: the app never lets a profile
    /// name replace a contact's name.
    pub contacts: Vec<Contact>,
}

/// Store-backed KTD-6 identity data: ACI uuid → (E.164, display name) for
/// synced contacts, plus profile names for everyone else (U16 PR D).
#[derive(Default)]
pub(super) struct StoreResolver {
    by_aci: HashMap<String, (Option<String>, Option<String>)>,
    /// Profile names. For people who are not contacts these never reach
    /// `name_for_aci`: the per-message sender name stays a contact name,
    /// which the app treats as "known contact" (message requests); their
    /// profile names reach the app only as display-only `ProfileNames`.
    pub(super) profiles: ProfileBook,
    /// Contacts whose storage-service name is only a fallback (#777):
    /// their bare number, or a copy of their profile name. Still contacts
    /// (they name in `by_aci`, so the app accepts them), but their name
    /// ranks like a profile name: the latest fetched profile name wins.
    fallback_named: HashSet<String>,
    /// The group that the item at hand is for ([`read_group_roles`]).
    group_roles: Option<GroupRoles>,
    /// By master key, as the app has them too.
    groups: HashMap<[u8; 32], GroupState>,
}

/// The members of a group (ACIs), and whether each is an admin.
struct GroupRoles {
    group_id: String,
    is_admin: HashMap<String, bool>,
}

impl StoreResolver {
    /// Whether the person has a contact name of their own (a nickname or
    /// a system name from the phone): profiles never override it and need
    /// no fetch for it.
    pub(super) fn has_contact_name(&self, aci: &str) -> bool {
        !self.fallback_named.contains(aci) && self.stored_name(aci).is_some()
    }

    /// The name the store gave a synced contact, fallback or not.
    fn stored_name(&self, aci: &str) -> Option<String> {
        self.by_aci.get(aci).and_then(|(_, name)| name.clone())
    }

    /// Whether the store holds any synced contact besides the own account
    /// (which the resolver always seeds).
    pub(super) fn has_synced_contacts(&self, own_aci: &str) -> bool {
        self.by_aci.keys().any(|aci| aci != own_aci)
    }

    /// KTD-6 key for a person: E.164 when known, else the ACI.
    fn peer_key(&self, aci: &str) -> String {
        self.number_for_aci(aci).unwrap_or_else(|| aci.to_string())
    }

    /// Display-only names for everyone with a profile name and no contact
    /// name: a contact name always wins.
    pub(super) fn profile_name_entries(&self, own_aci: &str) -> Vec<ProfileNameEntry> {
        self.profiles
            .named()
            .filter(|(aci, _)| *aci != own_aci && self.name_for_aci(aci).is_none())
            .map(|(aci, name)| ProfileNameEntry {
                id: self.peer_key(aci),
                uuid: aci.to_string(),
                name: name.to_string(),
            })
            .collect()
    }
}

/// Fold a worker batch into the resolver and return what the app should
/// learn: profile names for people who have no contact name.
pub(super) fn apply_profile_results(
    resolver: &mut StoreResolver,
    batch: Vec<ProfileResult>,
    own_aci: &str,
) -> ProfileUpdates {
    let mut updates = ProfileUpdates::default();
    for result in batch {
        let before = resolver.name_for_aci(&result.aci);
        resolver
            .profiles
            .record(&result.aci, result.key, result.name.clone());
        let Some(name) = result.name else { continue };
        if result.aci == own_aci {
            continue;
        }
        if resolver.fallback_named.contains(&result.aci) {
            if before.as_deref() != Some(name.as_str()) {
                updates.contacts.push(Contact {
                    number: resolver.number_for_aci(&result.aci),
                    name: Some(name),
                    uuid: Some(result.aci),
                    username: None,
                    expiration_timer: None,
                });
            }
        } else if before.is_none() {
            updates.names.push(ProfileNameEntry {
                id: resolver.peer_key(&result.aci),
                uuid: result.aci,
                name,
            });
        }
    }
    updates
}

impl IdentityResolver for StoreResolver {
    fn number_for_aci(&self, aci: &str) -> Option<String> {
        self.by_aci.get(aci).and_then(|(number, _)| number.clone())
    }

    /// A synced contact's name. For a storage fallback name, their latest
    /// profile name when one is known (it is what the fallback copied, or
    /// better than a bare number), else the fallback itself.
    fn name_for_aci(&self, aci: &str) -> Option<String> {
        let stored = self.stored_name(aci)?;
        if self.fallback_named.contains(aci)
            && let Some(profile) = self.profiles.name(aci)
        {
            return Some(profile.to_string());
        }
        Some(stored)
    }

    fn is_group_admin(&self, group_id: &str, aci: &str) -> bool {
        let group = self.group_roles.as_ref();
        group.is_some_and(|g| g.group_id == group_id && g.is_admin.get(aci) == Some(&true))
    }

    fn is_group_member(&self, group_id: &str, aci: &str) -> Option<bool> {
        let group = self.group_roles.as_ref()?;
        (group.group_id == group_id).then(|| group.is_admin.contains_key(aci))
    }
}

/// Whether a synced contact's stored name is only a storage-service
/// fallback (#777), not a nickname or system name from the phone: their
/// own number, or the very name their cached profile has. presage keeps
/// only the merged name (`Contact::from_contact_record`), so a system name
/// that happens to equal the profile name counts as a fallback too; that
/// only matters if the profile is renamed later.
fn is_fallback_name(name: &str, number: Option<&str>, profile_name: Option<&str>) -> bool {
    let name = name.trim();
    Some(name) == number || Some(name) == profile_name
}

/// Tier-3 finding (#642): the primary syncs the own account as a contact
/// entry WITHOUT a phone number (or not at all), so without this the
/// resolver keys self-conversations by uuid on receive while the send path
/// keys them by number - splitting Note to Self across two sidebar entries.
fn seed_own_identity(
    by_aci: &mut HashMap<String, (Option<String>, Option<String>)>,
    own_aci: &str,
    own_e164: &str,
) {
    let entry = by_aci.entry(own_aci.to_string()).or_insert((None, None));
    entry.0 = Some(own_e164.to_string());
}

/// Synced contacts into `by_aci`; everyone the store knows a profile key
/// for (presage's nameless first-sight rows, synced contacts, group
/// members) becomes a profile-name candidate (U16 PR D). Contacts are read
/// too, to tell a storage-service fallback name from a real contact name
/// (#777); a real contact name always wins over the profile.
pub(super) async fn load_resolver(
    store: &SqliteStore,
    own_aci: &str,
    own_e164: &str,
) -> StoreResolver {
    let mut by_aci = HashMap::new();
    let mut candidates: HashMap<String, Option<KeyBytes>> = HashMap::new();
    match store.contacts().await {
        Ok(contacts) => {
            for contact in contacts {
                let Ok(contact) = contact else { continue };
                let aci = contact.uuid.to_string();
                candidates.insert(aci.clone(), profiles::key_bytes(&contact.profile_key));
                // A first-sight row (no number, no name) is not a contact
                // (#878): it must not resolve, list or count as one.
                if profiles::is_synced_contact(&contact) {
                    by_aci.insert(aci, (contact_e164(&contact), non_empty(&contact.name)));
                }
            }
        }
        Err(e) => debug_log::logf(format_args!("store contacts read failed: {e}")),
    }
    let mut stored_groups = HashMap::new();
    match store.groups().await {
        Ok(groups) => {
            for (master_key, group) in groups.flatten() {
                let state = GroupState::of(store, master_key, &group, own_aci).await;
                stored_groups.insert(master_key, state);
                for member in &group.members {
                    let aci = member.aci.service_id_string();
                    candidates
                        .entry(aci)
                        .or_default()
                        .get_or_insert(member.profile_key.bytes);
                }
            }
        }
        Err(e) => debug_log::logf(format_args!("store groups read failed: {e}")),
    }
    candidates.remove(own_aci);
    seed_own_identity(&mut by_aci, own_aci, own_e164);
    let profiles = profiles::load_profile_book(store, candidates).await;
    let fallback_named = by_aci
        .iter()
        .filter(|(aci, (number, name))| {
            *aci != own_aci
                && name.as_deref().is_some_and(|name| {
                    is_fallback_name(name, number.as_deref(), profiles.name(aci))
                })
        })
        .map(|(aci, _)| aci.clone())
        .collect();
    StoreResolver {
        by_aci,
        profiles,
        fallback_named,
        group_roles: None,
        groups: stored_groups,
    }
}

/// KTD-6 format lock: numbers cross the boundary in E.164 exactly as
/// signal-cli renders them, never phonenumber's display formats.
pub(super) fn contact_e164(contact: &presage::model::contacts::Contact) -> Option<String> {
    use presage::libsignal_service::prelude::phonenumber::Mode;
    contact
        .phone_number
        .as_ref()
        .map(|p| p.format().mode(Mode::E164).to_string())
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Directory self entry (Tier-3 finding, #642): the app-level ContactList
/// handler needs the (own aci, own number) pair to fold a uuid-keyed Note
/// to Self conversation into the canonical E.164 key. The primary syncs
/// the own account as a contact WITHOUT a phone number, so fill the number
/// on the existing entry rather than skipping it; append when absent.
fn ensure_self_entry(contacts_out: &mut Vec<Contact>, own_aci: &str, own_e164: &str) {
    match contacts_out
        .iter_mut()
        .find(|c| c.uuid.as_deref() == Some(own_aci))
    {
        Some(own) => own.number = Some(own_e164.to_string()),
        None => contacts_out.push(Contact {
            number: Some(own_e164.to_string()),
            name: None,
            uuid: Some(own_aci.to_string()),
            username: None,
            expiration_timer: None,
        }),
    }
}

/// Emit ContactList + GroupList (then cached profile names) from the
/// store so `App` names conversations and populates mention maps. Not
/// journaled: re-emitted at every session start and after every
/// storage-service sync.
async fn emit_directory(
    store: &SqliteStore,
    resolver: &StoreResolver,
    own_aci: &str,
    own_e164: &str,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) {
    let mut contacts_out = Vec::new();
    if let Ok(contacts) = store.contacts().await {
        // Synced contacts only: the app auto-accepts message requests from
        // anyone named in a ContactList, and presage's nameless first-sight
        // row for a stranger is not a contact (#878, #873).
        for contact in contacts.flatten().filter(profiles::is_synced_contact) {
            let uuid = contact.uuid.to_string();
            contacts_out.push(Contact {
                number: contact_e164(&contact),
                // The resolver's name: a storage fallback name gives way
                // to a fresher profile name (#777).
                name: resolver.name_for_aci(&uuid),
                uuid: Some(uuid),
                // presage's contact model still has no username field
                // (checked at the #777 rev; a storage record's username
                // survives only as the last name fallback). Username
                // resolution stays a U12 send-path concern (#612
                // lookup_username).
                username: None,
                expiration_timer: None,
            });
        }
    }
    ensure_self_entry(&mut contacts_out, own_aci, own_e164);
    if !contacts_out.is_empty() {
        let _ = event_tx.send(EngineEvent {
            journal_id: None,
            event: SignalEvent::ContactList(contacts_out),
        });
    }

    let mut groups_out = Vec::new();
    match store.groups().await {
        Ok(groups) => {
            for entry in groups {
                let Ok((master_key, group)) = entry else {
                    continue;
                };
                let Some(id) = receive::derive_group_id(&master_key) else {
                    continue;
                };
                let mut members = Vec::new();
                let mut member_uuids = Vec::new();
                for member in &group.members {
                    let aci = member.aci.service_id_string();
                    // KTD-6 selection rule for the member roster too:
                    // E.164 when known, else the uuid string.
                    let key = resolver.number_for_aci(&aci).unwrap_or_else(|| aci.clone());
                    members.push(key.clone());
                    member_uuids.push((key, aci));
                }
                let state = GroupState::of(store, master_key, &group, own_aci).await;
                groups_out.push(Group {
                    id,
                    name: group.title.clone(),
                    members,
                    member_uuids,
                    // presage takes it from the group's state on the server,
                    // never from a message.
                    expiration_timer: Some(
                        group
                            .disappearing_messages_timer
                            .as_ref()
                            .map_or(0, |timer| i64::from(timer.duration)),
                    ),
                    is_member: state.are_in,
                });
            }
        }
        Err(e) => debug_log::logf(format_args!("store groups read failed: {e}")),
    }
    if !groups_out.is_empty() {
        let _ = event_tx.send(EngineEvent {
            journal_id: None,
            event: SignalEvent::GroupList(groups_out),
        });
    }

    // Cached profile names last, so contact names are already in place to
    // win over them (U16 PR D).
    let names = resolver.profile_name_entries(own_aci);
    if !names.is_empty() {
        let _ = event_tx.send(EngineEvent {
            journal_id: None,
            event: SignalEvent::ProfileNames(names),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_matches_reconnect_policy_schedule_without_a_cap() {
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(2), Duration::from_secs(4));
        assert_eq!(backoff(4), Duration::from_secs(16));
        assert_eq!(backoff(5), Duration::from_secs(30));
        // No attempt cap: hour-1000 still retries at the 30s ceiling.
        assert_eq!(backoff(100_000), Duration::from_secs(30));
    }

    /// Tier-3 live finding: the primary syncs the own account as a contact
    /// entry WITH NO phone number. The directory self entry must fill the
    /// number on that existing entry - a skip-if-present guard leaves
    /// number=None and the app-level re-key never fires (the second half
    /// of the Note to Self split, #642).
    #[test]
    fn self_entry_fills_the_number_on_an_existing_numberless_contact() {
        let mut contacts = vec![Contact {
            number: None,
            name: Some("John".to_string()),
            uuid: Some("self-aci".to_string()),
            username: None,
            expiration_timer: None,
        }];
        ensure_self_entry(&mut contacts, "self-aci", "+15551234567");
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].number.as_deref(), Some("+15551234567"));
        assert_eq!(contacts[0].name.as_deref(), Some("John"));
    }

    #[test]
    fn self_entry_is_appended_when_contacts_lack_the_own_account() {
        let mut contacts = Vec::new();
        ensure_self_entry(&mut contacts, "self-aci", "+15551234567");
        assert_eq!(contacts.len(), 1);
        assert_eq!(contacts[0].uuid.as_deref(), Some("self-aci"));
        assert_eq!(contacts[0].number.as_deref(), Some("+15551234567"));
    }

    /// Note to Self splits (Tier-3 finding, #642): the account's own ACI is
    /// never in the synced contact list, so an unseeded resolver keys
    /// self-conversations by uuid while the send path keys them by number.
    #[test]
    fn own_identity_seeds_the_resolver_even_with_no_contacts() {
        let mut by_aci = HashMap::new();
        seed_own_identity(&mut by_aci, "self-aci", "+15551234567");
        let resolver = StoreResolver {
            by_aci,
            ..Default::default()
        };
        assert_eq!(
            resolver.number_for_aci("self-aci").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(resolver.name_for_aci("self-aci"), None);
    }

    #[test]
    fn own_identity_seed_keeps_an_existing_contact_name() {
        let mut by_aci = HashMap::new();
        by_aci.insert("self-aci".to_string(), (None, Some("Me".to_string())));
        seed_own_identity(&mut by_aci, "self-aci", "+15551234567");
        let resolver = StoreResolver {
            by_aci,
            ..Default::default()
        };
        assert_eq!(
            resolver.number_for_aci("self-aci").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(resolver.name_for_aci("self-aci").as_deref(), Some("Me"));
    }

    #[test]
    fn resolver_applies_the_ktd6_selection_rule() {
        let mut by_aci = HashMap::new();
        by_aci.insert(
            "aaaa".to_string(),
            (Some("+15550001111".to_string()), Some("Ada".to_string())),
        );
        by_aci.insert("bbbb".to_string(), (None, None));
        let resolver = StoreResolver {
            by_aci,
            ..Default::default()
        };
        assert_eq!(
            resolver.number_for_aci("aaaa").as_deref(),
            Some("+15550001111")
        );
        assert_eq!(resolver.name_for_aci("aaaa").as_deref(), Some("Ada"));
        assert_eq!(resolver.number_for_aci("bbbb"), None);
        assert_eq!(resolver.number_for_aci("unknown"), None);
    }

    #[tokio::test]
    async fn terminal_manager_errors_are_classified_as_terminal() {
        let end = classify_manager_error(presage::Error::NotYetRegisteredError);
        assert!(matches!(end, SessionEnd::Terminal(msg) if msg.contains("relink")));
        let end = classify_manager_error(presage::Error::RelinkNecessary);
        assert!(matches!(end, SessionEnd::Terminal(_)));
    }

    #[tokio::test]
    async fn other_manager_errors_retry() {
        let io = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "socket died");
        let end = classify_manager_error(presage::Error::IoError(io));
        assert!(matches!(end, SessionEnd::Retry(_)));
    }

    const SOON: Duration = Duration::from_millis(50);

    fn no_network() -> SessionEnd {
        SessionEnd::Retry("403".into())
    }

    #[tokio::test]
    async fn an_unlinked_device_stops_and_says_how_to_link_again() {
        let gone = async { Ok::<_, String>(Some(DeviceStatus::Unlinked)) };
        let end = after_failed_connect(no_network(), gone, SOON).await;
        let SessionEnd::Terminal(text) = end else {
            panic!("{end:?}");
        };
        assert!(text.contains("no longer linked"), "{text}");
        assert!(text.contains("siggy --setup"), "{text}");
        assert!(text.len() <= 60, "the status bar cuts it off");
    }

    #[tokio::test]
    async fn an_outdated_siggy_stops_and_says_so() {
        let old = async { Ok::<_, String>(Some(DeviceStatus::Outdated)) };
        let end = after_failed_connect(no_network(), old, SOON).await;
        let SessionEnd::Terminal(text) = end else {
            panic!("{end:?}");
        };
        assert!(text.contains("update siggy"), "{text}");
        assert!(!text.contains("link"), "{text}");
        assert!(!text.contains("reset"), "{text}");
        assert!(text.len() <= 60, "the status bar cuts it off");
    }

    #[tokio::test]
    async fn without_the_servers_word_siggy_keeps_trying() {
        for answer in [Ok(None), Ok(Some(DeviceStatus::Linked)), Err("offline")] {
            let end = after_failed_connect(no_network(), async { answer }, SOON).await;
            assert!(matches!(end, SessionEnd::Retry(_)), "{answer:?}: {end:?}");
        }
        let silence = std::future::pending::<Result<_, String>>();
        let end = after_failed_connect(no_network(), silence, SOON).await;
        assert!(matches!(end, SessionEnd::Retry(_)), "{end:?}");
    }

    // --- stream items ---

    use presage::libsignal_service::content::{Content, ContentBody, Metadata};
    use presage::libsignal_service::prelude::Uuid;
    use presage::libsignal_service::proto;
    use presage::libsignal_service::protocol::{Aci, ServiceId};

    const OWN: &str = "8eb3dbda-7a9d-4344-8167-d037a7e2bbbd";
    const ALICE: &str = "9d0652a3-dcc3-4d11-975f-74d61598733f";
    const BOB: &str = "0f0f0f0f-1111-2222-3333-444444444444";

    fn item(sender: &str, ts: u64, body: impl Into<ContentBody>) -> Received {
        let aci = |s: &str| ServiceId::from(Aci::from(s.parse::<Uuid>().unwrap()));
        let metadata = Metadata {
            sender: aci(sender),
            destination: aci(OWN),
            sender_device: 1u32.try_into().unwrap(),
            pni_verified: None,
            client_timestamp: chrono::DateTime::from_timestamp_millis(ts as i64).unwrap(),
            server_timestamp: chrono::DateTime::from_timestamp_millis(ts as i64).unwrap(),
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            server_guid: None,
        };
        Received::Content(Box::new(Content::from_body(body, metadata)))
    }

    fn text(ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            body: Some("hi".into()),
            timestamp: Some(ts),
            ..Default::default()
        }
    }

    fn edit(ts: u64) -> proto::EditMessage {
        proto::EditMessage {
            target_sent_timestamp: Some(ts - 1),
            data_message: Some(text(ts)),
        }
    }

    fn uuid(s: &str) -> Uuid {
        s.parse().unwrap()
    }

    /// The same item as a sealed-sender envelope, which is what presage
    /// answers with a delivery receipt (Signal-Android's rule).
    fn sealed(item: Received) -> Received {
        let Received::Content(mut content) = item else {
            unreachable!("content items only");
        };
        content.metadata.needs_receipt = true;
        content.metadata.unidentified_sender = true;
        Received::Content(content)
    }

    /// presage sends delivery receipts itself since #777 (sealed-sender
    /// DataMessage and EditMessage, batched until the queue drains): siggy
    /// must not send its own as well, or every receipt goes out twice. The
    /// per-item pipeline has no way to the send loop any more (`ItemSinks`
    /// carries no command sender; before #777 this test saw siggy queue
    /// receipts for [1, 3] and [2]), and the send loop can only build read
    /// receipts (`outgoing::read_receipt`). Messages still arrive in full.
    #[tokio::test]
    async fn siggy_sends_no_delivery_receipts_of_its_own() {
        let mut rig = Rig::new(&[]);
        rig.feed(sealed(item(ALICE, 1, text(1)))).await;
        rig.feed(sealed(item(BOB, 2, edit(2)))).await;
        rig.feed(item(ALICE, 3, text(3))).await;
        rig.feed(Received::QueueEmpty).await;
        let events = rig.events();
        assert_eq!(events.len(), 3, "all delivered: {events:?}");
        assert_eq!(rig.journal_rows(), 3, "and journaled");
    }

    /// The server has the ack by the time the files are fetched, so a crash
    /// or a quit during a long download must not lose the message.
    #[tokio::test]
    async fn a_message_is_journaled_before_its_files_are_fetched() {
        fn path(db: &crate::db::Database) -> Option<String> {
            let rows = db.journal_pending().unwrap();
            let [(_, payload)] = &rows[..] else {
                panic!("one row: {rows:?}");
            };
            let journaled: JournalEvent = serde_json::from_str(payload).unwrap();
            let SignalEvent::MessageReceived(message) = journaled.into_signal() else {
                panic!("{payload}");
            };
            message.attachments[0].local_path.clone()
        }
        let mut rig = Rig::new(&[]);
        let mut message = text(1);
        message.attachments = vec![proto::AttachmentPointer {
            content_type: Some("image/jpeg".into()),
            ..Default::default()
        }];
        let sinks = ItemSinks {
            journal: Some(&rig.journal),
            events: &rig.event_tx,
            copies: None,
        };
        let outcome = process_item(
            &item(ALICE, 1, message),
            OWN,
            &rig.resolver,
            &rig.blocked_rx,
            &sinks,
            async |events: &mut Vec<SignalEvent>| {
                assert_eq!(path(&rig.db), None);
                let SignalEvent::MessageReceived(message) = &mut events[0] else {
                    panic!("{events:?}");
                };
                message.attachments[0].local_path = Some("/files/a.jpg".into());
            },
        )
        .await;
        assert!(outcome.is_ok());
        let kept = path(&rig.db);
        assert_eq!(kept.as_deref(), Some("/files/a.jpg"), "for a replay");
        assert_eq!(rig.events().len(), 1);
    }

    // --- U16 PR C: traffic from blocked conversations is dropped ---

    const ALICE_NUMBER: &str = "+15550001111";

    /// The per-item pipeline around a real journal (siggy.db schema on a
    /// temp file), with a hand-held event channel.
    struct Rig {
        _dir: tempfile::TempDir,
        db: crate::db::Database,
        journal: JournalWriter,
        event_tx: mpsc::UnboundedSender<EngineEvent>,
        event_rx: mpsc::UnboundedReceiver<EngineEvent>,
        blocked_tx: watch::Sender<HashSet<String>>,
        blocked_rx: watch::Receiver<HashSet<String>>,
        /// Alice's number is known; Bob is uuid-only.
        resolver: StoreResolver,
    }

    impl Rig {
        fn new(blocked: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("siggy-test.db");
            let db = crate::db::Database::open(&file).unwrap();
            let journal = JournalWriter::open(&file).unwrap();
            let (event_tx, event_rx) = mpsc::unbounded_channel();
            let (blocked_tx, blocked_rx) =
                watch::channel(blocked.iter().map(|s| s.to_string()).collect());
            let mut by_aci = HashMap::new();
            by_aci.insert(
                ALICE.to_string(),
                (Some(ALICE_NUMBER.to_string()), Some("Alice".to_string())),
            );
            Self {
                _dir: dir,
                db,
                journal,
                event_tx,
                event_rx,
                blocked_tx,
                blocked_rx,
                resolver: StoreResolver {
                    by_aci,
                    ..Default::default()
                },
            }
        }

        async fn feed(&mut self, item: Received) {
            let sinks = ItemSinks {
                journal: Some(&self.journal),
                events: &self.event_tx,
                copies: None,
            };
            let outcome = process_item(
                &item,
                OWN,
                &self.resolver,
                &self.blocked_rx,
                &sinks,
                async |_: &mut Vec<SignalEvent>| {},
            )
            .await;
            assert!(outcome.is_ok(), "event channel open");
        }

        /// Events handed to the app so far (sync boundaries left out).
        fn events(&mut self) -> Vec<SignalEvent> {
            let mut out = Vec::new();
            while let Ok(e) = self.event_rx.try_recv() {
                if !matches!(e.event, SignalEvent::SyncComplete) {
                    out.push(e.event);
                }
            }
            out
        }

        fn journal_rows(&self) -> usize {
            self.db.journal_pending().unwrap().len()
        }
    }

    const MASTER_KEY: [u8; 32] = [7u8; 32];

    fn group_id() -> String {
        receive::derive_group_id(&MASTER_KEY).unwrap()
    }

    fn in_group(mut dm: proto::DataMessage) -> proto::DataMessage {
        dm.group_v2 = Some(proto::GroupContextV2 {
            master_key: Some(MASTER_KEY.to_vec()),
            revision: Some(1),
            ..Default::default()
        });
        dm
    }

    fn reaction(ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            reaction: Some(proto::data_message::Reaction {
                emoji: Some("👍".into()),
                remove: Some(false),
                target_author_aci: Some(OWN.into()),
                target_sent_timestamp: Some(1),
                ..Default::default()
            }),
            timestamp: Some(ts),
            ..Default::default()
        }
    }

    fn remote_delete(ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            delete: Some(proto::data_message::Delete {
                target_sent_timestamp: Some(1),
            }),
            timestamp: Some(ts),
            ..Default::default()
        }
    }

    fn typing(group: Option<Vec<u8>>) -> proto::TypingMessage {
        proto::TypingMessage {
            timestamp: Some(1),
            action: Some(proto::typing_message::Action::Started as i32),
            group_id: group,
        }
    }

    fn group_identifier() -> Vec<u8> {
        super::super::outgoing::group_identifier(&group_id()).unwrap()
    }

    fn receipt() -> proto::ReceiptMessage {
        proto::ReceiptMessage {
            r#type: Some(proto::receipt_message::Type::Read as i32),
            timestamp: vec![1],
        }
    }

    /// Our own device's sent transcript of a message to `destination`.
    fn own_transcript(destination: &str, dm: proto::DataMessage) -> proto::SyncMessage {
        proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(destination.into()),
            timestamp: dm.timestamp,
            message: Some(dm),
            ..Default::default()
        })
    }

    /// signal-cli parity (`isMessageBlocked`): everything a blocked contact
    /// sends is ignored - messages, reactions, typing, edits, deletes,
    /// receipts, and their posts in groups nobody blocked - before it is
    /// mapped, so nothing reaches the app and nothing is journaled (no
    /// replay later). The conversation is keyed by the number the store
    /// knows (KTD-6). (The delivery receipt is presage's since #777, and
    /// presage doesn't know siggy's blocked set: see the module docs.)
    #[tokio::test]
    async fn blocked_contact_traffic_is_dropped_before_journal() {
        let mut rig = Rig::new(&[ALICE_NUMBER]);
        rig.feed(item(ALICE, 1, text(1))).await;
        rig.feed(item(ALICE, 2, reaction(2))).await;
        rig.feed(item(ALICE, 3, typing(None))).await;
        rig.feed(item(ALICE, 4, edit(4))).await;
        rig.feed(item(ALICE, 5, remote_delete(5))).await;
        rig.feed(item(ALICE, 6, receipt())).await;
        rig.feed(item(ALICE, 7, in_group(text(7)))).await;
        rig.feed(item(ALICE, 8, typing(Some(group_identifier()))))
            .await;

        assert!(rig.events().is_empty(), "nothing reaches the app");
        assert_eq!(rig.journal_rows(), 0, "nothing journaled, nothing replays");
    }

    /// A contact with no known number is blocked by its uuid key.
    #[tokio::test]
    async fn blocked_uuid_keyed_contact_is_dropped() {
        let mut rig = Rig::new(&[BOB]);
        rig.feed(item(BOB, 1, text(1))).await;
        rig.feed(item(BOB, 2, edit(2))).await;
        assert!(rig.events().is_empty());
        assert_eq!(rig.journal_rows(), 0);
    }

    /// Anything in a blocked group is dropped whoever sends it, while the
    /// same (unblocked) sender's 1:1 traffic still comes through.
    #[tokio::test]
    async fn anything_in_a_blocked_group_is_dropped() {
        let mut rig = Rig::new(&[&group_id()]);
        rig.feed(item(BOB, 1, in_group(text(1)))).await;
        rig.feed(item(BOB, 2, in_group(reaction(2)))).await;
        rig.feed(item(BOB, 3, typing(Some(group_identifier()))))
            .await;
        let mut group_edit = edit(4);
        group_edit.data_message = group_edit.data_message.map(in_group);
        rig.feed(item(BOB, 4, group_edit)).await;
        rig.feed(item(BOB, 5, in_group(remote_delete(5)))).await;
        assert!(rig.events().is_empty(), "group traffic dropped");
        assert_eq!(rig.journal_rows(), 0);

        rig.feed(item(BOB, 6, text(6))).await;
        let events = rig.events();
        assert!(
            matches!(&events[..], [SignalEvent::MessageReceived(m)] if m.source == BOB),
            "Bob's 1:1 message still arrives: {events:?}"
        );
        assert_eq!(rig.journal_rows(), 1);
    }

    /// Our own devices are never filtered: a transcript of what we sent to
    /// a blocked contact or group is still ours.
    #[tokio::test]
    async fn own_transcripts_to_blocked_conversations_still_arrive() {
        let mut rig = Rig::new(&[ALICE_NUMBER, &group_id()]);
        rig.feed(item(OWN, 1, own_transcript(ALICE, text(1)))).await;
        rig.feed(item(OWN, 2, own_transcript(ALICE, in_group(text(2)))))
            .await;
        let events = rig.events();
        let [
            SignalEvent::MessageReceived(to_alice),
            SignalEvent::MessageReceived(to_group),
        ] = &events[..]
        else {
            panic!("both transcripts arrive: {events:?}");
        };
        assert!(to_alice.is_outgoing && to_group.is_outgoing);
        assert_eq!(to_alice.destination.as_deref(), Some(ALICE_NUMBER));
        assert_eq!(to_group.group_id.as_deref(), Some(group_id().as_str()));
        assert_eq!(rig.journal_rows(), 2, "journaled like any other message");
    }

    /// The engine reads the mirrored set per item: unblocking restores
    /// delivery and journaling at once.
    #[tokio::test]
    async fn unblock_restores_delivery() {
        let mut rig = Rig::new(&[ALICE_NUMBER]);
        rig.feed(item(ALICE, 1, text(1))).await;
        assert!(rig.events().is_empty());

        rig.blocked_tx.send_replace(HashSet::new());
        rig.feed(item(ALICE, 2, text(2))).await;
        let events = rig.events();
        assert!(
            matches!(&events[..], [SignalEvent::MessageReceived(m)] if m.source == ALICE_NUMBER),
            "delivered after unblock: {events:?}"
        );
        assert_eq!(rig.journal_rows(), 1);
    }

    // --- sync messages are only valid from our own account ---

    /// The same item, addressed to our PNI instead of our ACI.
    fn to_our_pni(item: Received) -> Received {
        use presage::libsignal_service::protocol::Pni;
        let Received::Content(mut content) = item else {
            unreachable!("content items only");
        };
        content.metadata.destination = Pni::from(uuid(BOB)).into();
        Received::Content(content)
    }

    /// A transcript, read sync, delete-for-me and request response, as our
    /// own devices send them.
    fn sync_items(sender: &str) -> Vec<Received> {
        use proto::sync_message::delete_for_me::MessageDeletes;
        let delete_for_me = proto::SyncMessage::from(proto::sync_message::DeleteForMe {
            message_deletes: vec![MessageDeletes {
                conversation: Some(proto::ConversationIdentifier {
                    identifier: Some(proto::conversation_identifier::Identifier::ThreadServiceId(
                        ALICE.into(),
                    )),
                }),
                messages: vec![proto::AddressableMessage {
                    author: Some(proto::addressable_message::Author::AuthorServiceId(
                        ALICE.into(),
                    )),
                    sent_timestamp: Some(1),
                }],
            }],
            ..Default::default()
        });
        let read = proto::SyncMessage {
            read: vec![proto::sync_message::Read {
                sender_aci: Some(ALICE.into()),
                timestamp: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        };
        let request_response =
            proto::SyncMessage::from(proto::sync_message::MessageRequestResponse {
                thread_aci: Some(ALICE.into()),
                r#type: Some(proto::sync_message::message_request_response::Type::Accept as i32),
                ..Default::default()
            });
        vec![
            item(sender, 10, own_transcript(ALICE, text(10))),
            item(sender, 11, read),
            item(sender, 12, delete_for_me),
            item(sender, 13, request_response),
        ]
    }

    /// Sync messages from another account, here addressed to our PNI, never
    /// reach the app or the journal. (presage drops them before yielding
    /// since #777 too: libsignal-service on the PNI path and fork commit 4.
    /// This is siggy's own check behind those.)
    #[tokio::test]
    async fn sync_messages_from_another_account_are_dropped_before_journal() {
        let mut rig = Rig::new(&[]);
        for item in sync_items(ALICE) {
            rig.feed(to_our_pni(item)).await;
        }
        assert!(rig.events().is_empty(), "nothing reaches the app");
        assert_eq!(rig.journal_rows(), 0, "nothing journaled, nothing replays");
    }

    /// The same sync messages from our own account still arrive and are
    /// journaled (the request response is not mapped on receive yet).
    #[tokio::test]
    async fn sync_messages_from_our_own_account_still_arrive() {
        let mut rig = Rig::new(&[]);
        for item in sync_items(OWN) {
            rig.feed(item).await;
        }
        let events = rig.events();
        assert!(
            matches!(
                &events[..],
                [
                    SignalEvent::MessageReceived(m),
                    SignalEvent::ReadSyncReceived { .. },
                    SignalEvent::DeleteForMeReceived { .. },
                ] if m.is_outgoing
            ),
            "got {events:?}"
        );
        assert_eq!(rig.journal_rows(), 3);
    }

    /// A chat deleted on the phone (#860) is in the journal before the app
    /// has it, and only if our own account says so.
    #[tokio::test]
    async fn a_chat_delete_is_journaled_from_our_own_account_only() {
        use proto::addressable_message::Author;
        use proto::conversation_identifier::Identifier;
        use proto::sync_message::delete_for_me::{ConversationDelete, LocalOnlyConversationDelete};
        let alice = uuid(ALICE).as_bytes().to_vec();
        let chat = proto::ConversationIdentifier {
            identifier: Some(Identifier::ThreadServiceIdBinary(alice.clone())),
        };
        let sync = proto::SyncMessage::from(proto::sync_message::DeleteForMe {
            conversation_deletes: vec![ConversationDelete {
                conversation: Some(chat.clone()),
                most_recent_messages: vec![proto::AddressableMessage {
                    author: Some(Author::AuthorServiceIdBinary(alice)),
                    sent_timestamp: Some(1),
                }],
                is_full_delete: Some(true),
                ..Default::default()
            }],
            local_only_conversation_deletes: vec![LocalOnlyConversationDelete {
                conversation: Some(chat),
            }],
            ..Default::default()
        });

        let mut rig = Rig::new(&[]);
        rig.feed(item(ALICE, 12, sync.clone())).await;
        rig.feed(to_our_pni(item(ALICE, 12, sync.clone()))).await;
        assert!(rig.events().is_empty());
        assert_eq!(rig.journal_rows(), 0);

        rig.feed(item(OWN, 12, sync)).await;
        assert_eq!(rig.journal_rows(), 2);
        assert!(matches!(
            &rig.events()[..],
            [
                SignalEvent::ChatDeleteForMeReceived { .. },
                SignalEvent::LocalChatDeleteForMeReceived { .. },
            ]
        ));
    }

    // --- U16 PR D: profile names for non-contacts ---

    use super::super::profiles::{self, KeyBytes, ProfileResult, Repair, fixtures as fx};
    use crate::app::App;
    use crate::db::Database;
    use crate::signal::types::ProfileNameEntry;

    const CAROL: &str = "cccccccc-0000-4000-8000-000000000003";
    const ERIN: &str = "eeeeeeee-0000-4000-8000-000000000005";
    const ERIN_NUMBER: &str = "+15550005555";
    const OWN_NUMBER: &str = "+15550000000";
    const K1: KeyBytes = [1u8; 32];
    const K2: KeyBytes = [2u8; 32];
    const K3: KeyBytes = [3u8; 32];

    /// A session start's store: Alice is a synced contact (with a profile
    /// too), Bob a stranger presage met on first sight (nameless row,
    /// profile cached, #878), Carol a group member known only from the
    /// roster, Erin a synced contact with a number but no name.
    async fn profile_store(dir: &std::path::Path) -> SqliteStore {
        let mut store = fx::open_store(dir).await;
        fx::save_contact(
            &mut store,
            fx::contact(ALICE, Some(ALICE_NUMBER), "Alice", None),
        )
        .await;
        fx::save_profile(&mut store, ALICE, K1, "Alice Profile", None).await;
        fx::save_contact(&mut store, fx::contact(BOB, None, "", Some(K1))).await;
        fx::save_profile(&mut store, BOB, K1, "Bob", None).await;
        fx::save_profile(&mut store, CAROL, K2, "Carol", None).await;
        fx::save_group(
            &store,
            MASTER_KEY,
            "Crew",
            &[(ALICE, K1), (CAROL, K2), (OWN, K3)],
        )
        .await;
        fx::save_contact(&mut store, fx::contact(ERIN, Some(ERIN_NUMBER), "", None)).await;
        fx::save_profile(&mut store, ERIN, K3, "Erin", None).await;
        store
    }

    fn entry(id: &str, uuid: &str, name: &str) -> ProfileNameEntry {
        ProfileNameEntry {
            id: id.to_string(),
            uuid: uuid.to_string(),
            name: name.to_string(),
        }
    }

    async fn directory_events(store: &SqliteStore, resolver: &StoreResolver) -> Vec<SignalEvent> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        emit_directory(store, resolver, OWN, OWN_NUMBER, &tx).await;
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e.event);
        }
        out
    }

    fn app_on(dir: &std::path::Path) -> App {
        let db = Database::open(&dir.join("siggy.db")).unwrap();
        let mut app = App::new(OWN_NUMBER.to_string(), db, &dir.join("config.toml"));
        app.load_from_db().unwrap();
        app
    }

    fn deliver(app: &mut App, events: Vec<SignalEvent>) {
        for event in events {
            app.handle_signal_event(event);
        }
    }

    #[tokio::test]
    async fn the_resolver_keeps_first_sight_rows_out_and_reads_profile_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;

        assert_eq!(resolver.name_for_aci(ALICE).as_deref(), Some("Alice"));
        assert_eq!(
            resolver.name_for_aci(BOB),
            None,
            "a profile name never becomes a sender's contact name"
        );
        assert_eq!(resolver.number_for_aci(ERIN).as_deref(), Some(ERIN_NUMBER));
        let mut names = resolver.profile_name_entries(OWN);
        names.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            names,
            vec![
                entry(BOB, BOB, "Bob"),
                entry(CAROL, CAROL, "Carol"),
                entry(ERIN_NUMBER, ERIN, "Erin"),
            ],
            "Alice's contact name wins over her profile; Erin keys by number"
        );
    }

    /// The fresh-store contact-sync request was dead since the own-number
    /// seed (#672) made the resolver never empty. Strangers' nameless rows
    /// don't count as contacts either.
    #[tokio::test]
    async fn only_synced_contacts_other_than_self_count_as_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fx::open_store(dir.path()).await;
        fx::save_contact(&mut store, fx::contact(BOB, None, "", Some(K1))).await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        assert!(!resolver.has_synced_contacts(OWN));

        fx::save_contact(
            &mut store,
            fx::contact(ALICE, Some(ALICE_NUMBER), "Alice", None),
        )
        .await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        assert!(resolver.has_synced_contacts(OWN));
    }

    #[tokio::test]
    async fn the_directory_lists_synced_contacts_then_profile_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        let events = directory_events(&store, &resolver).await;
        let [
            SignalEvent::ContactList(contacts),
            SignalEvent::GroupList(groups),
            SignalEvent::ProfileNames(names),
        ] = &events[..]
        else {
            panic!("contacts, groups, profile names: {events:?}");
        };
        let mut uuids: Vec<&str> = contacts.iter().filter_map(|c| c.uuid.as_deref()).collect();
        uuids.sort();
        let mut expected = vec![ALICE, ERIN, OWN];
        expected.sort();
        assert_eq!(uuids, expected, "Bob's first-sight row is not a contact");
        assert_eq!(groups[0].member_uuids.len(), 3);
        assert_eq!(names.len(), 3);
    }

    /// A group's timer is the one presage has from the server. A member's
    /// message keeps its own.
    #[tokio::test]
    async fn a_groups_timer_comes_from_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        let mut app = app_on(dir.path());
        deliver(&mut app, directory_events(&store, &resolver).await);
        let mut message = in_group(text(1_000));
        message.expire_timer = Some(5);
        let timer = |app: &App| app.store.conversations[&group_id()].expiration_timer;
        assert_eq!(timer(&app), 300);
        let events = receive::map_received(&item(ALICE, 1_000, message), OWN, &resolver);
        deliver(&mut app, events);
        assert_eq!(timer(&app), 300);
        let row = app.store.conversations[&group_id()]
            .messages
            .last()
            .unwrap();
        assert_eq!(row.expires_in_seconds, 5);
    }

    fn admin_delete(ts: u64) -> proto::DataMessage {
        proto::DataMessage {
            admin_delete: Some(proto::data_message::AdminDelete {
                target_author_aci_binary: Some(uuid(CAROL).as_bytes().to_vec()),
                target_sent_timestamp: Some(1),
            }),
            timestamp: Some(ts),
            ..Default::default()
        }
    }

    /// Who may delete others' messages is read from the store with each
    /// admin delete, which presage updates before it yields a message:
    /// what held at the start of the session may not hold any more.
    #[tokio::test]
    async fn admin_deletes_count_from_the_groups_current_admins() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let mut resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        let members = [(ALICE, K1), (CAROL, K2), (OWN, K3)];
        for (admins, sender, allowed) in [
            (&[][..], ALICE, false),
            (&[ALICE, OWN], ALICE, true),
            (&[ALICE, OWN], CAROL, false),
            // Not in the group at all.
            (&[ALICE, OWN], BOB, false),
            // Alice was one until now.
            (&[CAROL], ALICE, false),
            (&[CAROL], CAROL, true),
            // Our own phone's transcript needs none.
            (&[], OWN, true),
        ] {
            fx::save_group_with_admins(&store, MASTER_KEY, "Crew", &members, admins).await;
            let delete = in_group(admin_delete(2));
            let item = match sender {
                OWN => item(OWN, 2, own_transcript(ALICE, delete)),
                _ => item(sender, 2, delete),
            };
            read_group_roles(&store, &mut resolver, &item, OWN).await;
            let events = receive::map_received(&item, OWN, &resolver);
            let case = format!("{sender} with {admins:?}");
            match &events[..] {
                [
                    SignalEvent::RemoteDeleteReceived {
                        conv_id, sender, ..
                    },
                ] => {
                    assert!(allowed, "{case}");
                    assert_eq!((conv_id, sender.as_str()), (&group_id(), CAROL));
                }
                [] => assert!(!allowed, "{case}"),
                other => panic!("{case}: {other:?}"),
            }
        }
    }

    /// A group that the store doesn't have has no admins, and what is known
    /// of one group says nothing about another.
    #[tokio::test]
    async fn an_admin_delete_in_an_unknown_group_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let mut resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        let members = [(ALICE, K1), (OWN, K3)];
        fx::save_group_with_admins(&store, MASTER_KEY, "Crew", &members, &[ALICE]).await;
        let known = item(ALICE, 2, in_group(admin_delete(2)));
        read_group_roles(&store, &mut resolver, &known, OWN).await;
        assert!(resolver.is_group_admin(&group_id(), ALICE));
        assert!(!resolver.is_group_admin("another group", ALICE));

        for key in [vec![8; 32], vec![7; 5], vec![]] {
            let mut delete = in_group(admin_delete(2));
            delete.group_v2.as_mut().unwrap().master_key = Some(key);
            let item = item(ALICE, 2, delete);
            read_group_roles(&store, &mut resolver, &item, OWN).await;
            assert!(receive::map_received(&item, OWN, &resolver).is_empty());
            assert!(!resolver.is_group_admin(&group_id(), ALICE), "forgotten");
        }
    }

    /// Only members write to a group, as with signal-cli. Who is one is read
    /// with each item, and a group that isn't stored yet hides nothing.
    #[tokio::test]
    async fn only_members_write_to_a_group() {
        let mut rig = Rig::new(&[]);
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let edit = |ts| proto::EditMessage {
            target_sent_timestamp: Some(1),
            data_message: Some(in_group(text(ts))),
        };
        let mut left = in_group(proto::DataMessage {
            timestamp: Some(9),
            ..Default::default()
        });
        left.group_v2.as_mut().unwrap().group_change = Some(vec![1]);
        assert!(is_group_change(&item(ALICE, 9, left)), "still seen as one");

        let all = [(ALICE, K1), (CAROL, K2), (OWN, K3)];
        // Members (`None`: the group isn't stored), and who gets through.
        for (members, expected) in [
            (None, [true, true]),
            (Some(&all[..]), [true, true]),
            (Some(&all[1..]), [false, true]),
            (Some(&all[..1]), [true, false]),
        ] {
            if let Some(members) = members {
                fx::save_group_with_admins(&store, MASTER_KEY, "Crew", members, &[]).await;
            }
            for (sender, expected) in [ALICE, CAROL].into_iter().zip(expected) {
                let items = [
                    item(sender, 2, in_group(text(2))),
                    item(sender, 3, in_group(reaction(3))),
                    item(sender, 4, edit(4)),
                ];
                for item in items {
                    read_group_roles(&store, &mut rig.resolver, &item, OWN).await;
                    rig.feed(item).await;
                }
                assert_eq!(
                    rig.events().len(),
                    if expected { 3 } else { 0 },
                    "{members:?}"
                );
                // Their own chat has nothing to do with the group.
                let direct = item(sender, 5, text(5));
                read_group_roles(&store, &mut rig.resolver, &direct, OWN).await;
                rig.feed(direct).await;
                assert_eq!(rig.events().len(), 1);
            }
        }
        // What we sent from the phone before we left is still ours.
        fx::save_group_with_admins(&store, MASTER_KEY, "Crew", &all[..1], &[]).await;
        let ours = item(OWN, 6, own_transcript(ALICE, in_group(text(6))));
        read_group_roles(&store, &mut rig.resolver, &ours, OWN).await;
        rig.feed(ours).await;
        assert_eq!(rig.events().len(), 1);
        assert_eq!(rig.journal_rows(), 27, "what is ignored isn't journaled");
    }

    /// Calls and the kinds of #999 are dropped with everything else from a
    /// blocked contact, before the journal.
    #[tokio::test]
    async fn a_blocked_contacts_calls_and_polls_are_dropped() {
        let ring = || proto::CallMessage {
            offer: Some(proto::call_message::Offer {
                id: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut poll = text(2);
        poll.poll_create = Some(proto::data_message::PollCreate {
            question: Some("?".into()),
            ..Default::default()
        });
        let mut rig = Rig::new(&[ALICE_NUMBER]);
        rig.feed(item(ALICE, 1, ring())).await;
        rig.feed(item(ALICE, 2, in_group(poll.clone()))).await;
        assert!(rig.events().is_empty());
        assert_eq!(rig.journal_rows(), 0);
        rig.feed(item(BOB, 1, ring())).await;
        rig.feed(item(BOB, 2, in_group(poll))).await;
        assert_eq!(rig.events().len(), 2);
        assert_eq!(rig.journal_rows(), 2);
    }

    /// presage has fetched a changed group by the time it yields the
    /// message that says so, and the supervisor reloads the directory.
    #[test]
    fn a_group_change_triggers_a_reload() {
        let changed = |ts| {
            let mut message = in_group(text(ts));
            message.group_v2.as_mut().unwrap().group_change = Some(vec![1]);
            message
        };
        assert!(is_group_change(&item(ALICE, 1, changed(1))));
        let ours = own_transcript(ALICE, changed(1));
        assert!(is_group_change(&item(OWN, 1, ours)));
        assert!(!is_group_change(&item(ALICE, 1, in_group(text(1)))));
        assert!(!is_group_change(&item(ALICE, 1, text(1))));
        assert!(!is_group_change(&Received::QueueEmpty));
    }

    /// A message whose revision made presage ask the server shows by itself
    /// that we were removed or added: nobody has to send an update for that.
    #[tokio::test]
    async fn a_group_that_moved_triggers_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let members = [(OWN, K3), (ALICE, K1)];
        fx::save_group(&store, MASTER_KEY, "Crew", &members).await;
        let theirs = item(ALICE, 1, in_group(text(1)));
        let ours = item(OWN, 2, own_transcript(ALICE, in_group(text(2))));
        for (marks, reloads) in [(false, false), (true, true), (true, false)] {
            let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
            if reloads {
                store.mark_group_left(MASTER_KEY).await.unwrap();
            }
            assert_eq!(store.is_group_left(MASTER_KEY).await.unwrap(), marks);
            for item in [&theirs, &ours] {
                let older = is_directory_older(&store, &resolver, item, OWN).await;
                assert_eq!(older, reloads);
            }
        }

        // We are in it again.
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        fx::save_group(&store, MASTER_KEY, "Crew", &members).await;
        assert!(is_directory_older(&store, &resolver, &theirs, OWN).await);

        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        for item in [item(ALICE, 3, text(3)), Received::QueueEmpty] {
            assert!(!is_directory_older(&store, &resolver, &item, OWN).await);
        }
    }

    /// #873's regression risk, end to end: a stranger's message request
    /// must survive a restart, whose directory is what used to accept it.
    #[tokio::test]
    async fn a_strangers_request_stays_a_request_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;

        let mut app = app_on(dir.path());
        deliver(&mut app, directory_events(&store, &resolver).await);
        let first = receive::map_received(&item(BOB, 1_000, text(1_000)), OWN, &resolver);
        deliver(&mut app, first);
        assert!(!app.store.conversations[BOB].accepted, "a request");
        assert_eq!(app.store.conversations[BOB].name, "Bob");
        assert_eq!(app.store.conversations[BOB].messages[0].sender, "Bob");
        drop(app);

        let mut restarted = app_on(dir.path());
        deliver(&mut restarted, directory_events(&store, &resolver).await);
        let conv = &restarted.store.conversations[BOB];
        assert!(!conv.accepted, "the restart's directory must not accept it");
        assert_eq!(conv.name, "Bob");
    }

    /// A store written before the #878 fix holds the stranger as a named,
    /// numberless contact: that row alone would accept the request at the
    /// next restart. The one-time repair runs before the directory.
    #[tokio::test]
    async fn a_pre_fix_store_is_repaired_before_the_directory_runs() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fx::open_store(dir.path()).await;
        fx::save_contact(
            &mut store,
            fx::contact(ALICE, Some(ALICE_NUMBER), "Alice", None),
        )
        .await;
        fx::save_contact(&mut store, fx::contact(BOB, None, "Bob Builder", Some(K1))).await;
        fx::note_profile_key(&mut store, BOB, K1).await;

        // The request, from before the upgrade (Bob was unknown then).
        let mut app = app_on(dir.path());
        let unknown = StoreResolver::default();
        deliver(
            &mut app,
            receive::map_received(&item(BOB, 1_000, text(1_000)), OWN, &unknown),
        );
        assert!(!app.store.conversations[BOB].accepted);
        drop(app);

        // Unrepaired, the damaged row passes for a contact and the
        // directory accepts the request: the bug this guards against.
        let damaged = load_resolver(&store, OWN, OWN_NUMBER).await;
        assert_eq!(damaged.name_for_aci(BOB).as_deref(), Some("Bob Builder"));
        let scratch = tempfile::tempdir().unwrap();
        std::fs::copy(dir.path().join("siggy.db"), scratch.path().join("siggy.db")).unwrap();
        let mut unrepaired = app_on(scratch.path());
        deliver(&mut unrepaired, directory_events(&store, &damaged).await);
        assert!(unrepaired.store.conversations[BOB].accepted, "the bug");

        let marker = profiles::repair_marker(&dir.path().join("store.sqlite"));
        assert_eq!(
            profiles::repair_first_sight_rows(&mut store, &marker).await,
            Repair::SyncNeeded
        );
        let resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        assert_eq!(resolver.name_for_aci(BOB), None);
        let mut restarted = app_on(dir.path());
        deliver(&mut restarted, directory_events(&store, &resolver).await);
        assert!(
            !restarted.store.conversations[BOB].accepted,
            "still a request"
        );
    }

    #[test]
    fn fetched_names_reach_the_app_for_non_contacts_only() {
        let mut by_aci = HashMap::new();
        by_aci.insert(
            ALICE.to_string(),
            (Some(ALICE_NUMBER.to_string()), Some("Alice".to_string())),
        );
        by_aci.insert(ERIN.to_string(), (Some(ERIN_NUMBER.to_string()), None));
        let mut resolver = StoreResolver {
            by_aci,
            ..Default::default()
        };
        let result = |aci: &str, name: Option<&str>| ProfileResult {
            aci: aci.to_string(),
            key: K1,
            name: name.map(str::to_string),
        };
        let updates = apply_profile_results(
            &mut resolver,
            vec![
                result(ALICE, Some("Alice Profile")),
                result(ERIN, Some("Erin")),
                result(BOB, Some("Bob")),
                result(CAROL, None),
                result(OWN, Some("Me")),
            ],
            OWN,
        );
        assert_eq!(
            updates.names,
            vec![entry(ERIN_NUMBER, ERIN, "Erin"), entry(BOB, BOB, "Bob")]
        );
        assert_eq!(updates.contacts, vec![], "no storage fallback names here");
        assert_eq!(resolver.profiles.name(BOB), Some("Bob"));
        let mut planner = profiles::ProfilePlanner::default();
        assert_eq!(
            planner.plan(CAROL, Some(K1), OWN, false, &mut resolver.profiles),
            None,
            "a nameless profile is still fetched: no refetch for the same key"
        );
    }

    // --- #777: contacts from the storage service ---

    const BOB_NUMBER: &str = "+15550002222";
    const CAROL_NUMBER: &str = "+15550003333";

    fn drain(rx: &mut mpsc::UnboundedReceiver<EngineEvent>) -> Vec<SignalEvent> {
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(e.event);
        }
        out
    }

    fn fetch_latest(kind: proto::sync_message::fetch_latest::Type) -> proto::SyncMessage {
        proto::SyncMessage::from(proto::sync_message::FetchLatest {
            r#type: Some(kind as i32),
        })
    }

    /// presage syncs from the storage service before it yields our own
    /// device's "fetch the latest storage manifest" sync: that item, and
    /// only that one, makes the supervisor reload the directory.
    #[test]
    fn only_our_own_storage_manifest_fetch_triggers_a_reload() {
        use proto::sync_message::fetch_latest::Type;
        assert!(is_storage_manifest_fetch(
            &item(OWN, 1, fetch_latest(Type::StorageManifest)),
            OWN
        ));
        assert!(!is_storage_manifest_fetch(
            &item(OWN, 1, fetch_latest(Type::LocalProfile)),
            OWN
        ));
        assert!(
            !is_storage_manifest_fetch(&item(ALICE, 1, fetch_latest(Type::StorageManifest)), OWN),
            "sync messages are only valid from our own account"
        );
        assert!(!is_storage_manifest_fetch(&item(OWN, 1, text(1)), OWN));
        assert!(!is_storage_manifest_fetch(&Received::QueueEmpty, OWN));
    }

    /// A storage sync (ours at session start, or presage's on FetchLatest)
    /// writes contacts into the store; the reload re-emits the directory,
    /// so a stranger the phone has since added gets their name and number
    /// and their message request is accepted.
    #[tokio::test]
    async fn a_reload_after_a_storage_sync_names_and_accepts_new_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fx::open_store(dir.path()).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = app_on(dir.path());

        let resolver = reload_directory(&store, OWN, OWN_NUMBER, &tx).await;
        deliver(&mut app, drain(&mut rx));
        deliver(
            &mut app,
            receive::map_received(&item(BOB, 1_000, text(1_000)), OWN, &resolver),
        );
        assert!(!app.store.conversations[BOB].accepted, "a request");

        // The phone adds Bob; the storage sync writes his record.
        fx::save_contact(
            &mut store,
            fx::contact(BOB, Some(BOB_NUMBER), "Bob Builder", Some(K1)),
        )
        .await;
        let resolver = reload_directory(&store, OWN, OWN_NUMBER, &tx).await;
        assert_eq!(resolver.name_for_aci(BOB).as_deref(), Some("Bob Builder"));
        assert_eq!(resolver.number_for_aci(BOB).as_deref(), Some(BOB_NUMBER));
        deliver(&mut app, drain(&mut rx));
        let conv = &app.store.conversations[BOB_NUMBER];
        assert!(conv.accepted, "a contact now");
        assert_eq!(conv.name, "Bob Builder");
    }

    /// Whom presage has as blocked after a storage sync (#895) shows in the
    /// app: contacts by number if known, strangers and nameless people by
    /// uuid, groups by their id. siggy's own block is neither in the report
    /// nor ended by it, and presage's store is only read.
    #[tokio::test]
    async fn a_reload_reports_whom_the_phone_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = profile_store(dir.path()).await;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = app_on(dir.path());
        app.store
            .get_or_create_conversation(ERIN_NUMBER, "Erin", false, &app.db);
        app.blocked.conversations.insert(ERIN_NUMBER.to_string());
        app.db.set_blocked(ERIN_NUMBER, true).unwrap();
        let contact = |aci: &str| {
            Thread::Contact(presage::libsignal_service::protocol::Aci::from(uuid(aci)).into())
        };
        let threads = [contact(ALICE), contact(BOB), Thread::Group(MASTER_KEY)];
        let group = group_id();
        let phones = [ALICE_NUMBER, BOB, &group];
        for blocked in [true, false] {
            for thread in &threads {
                store.set_blocked(thread, blocked).await.unwrap();
            }
            reload_directory(&store, OWN, OWN_NUMBER, &tx).await;
            let events = drain(&mut rx);
            let Some(SignalEvent::BlockList(report)) = events.first() else {
                panic!("the block list comes first: {events:?}");
            };
            // By the same ids as their conversations.
            let listed = report.people.iter().chain(&report.groups).flatten();
            let mut ids: Vec<&str> = listed.flat_map(|c| &c.ids).map(String::as_str).collect();
            ids.sort();
            let mut expected = if blocked { phones.to_vec() } else { vec![] };
            expected.sort();
            assert_eq!(ids, expected);
            deliver(&mut app, events);
            for id in phones {
                assert_eq!(app.is_blocked(id), blocked, "{id}");
            }
            assert!(app.is_blocked(ERIN_NUMBER), "ours stays");
            assert_eq!(
                app.db.load_blocked().unwrap().len(),
                1,
                "only ours is stored"
            );
        }
        assert!(store.blocked().await.unwrap().is_empty(), "never written");
    }

    /// A store that can't be read says nothing, which ends no block.
    #[tokio::test]
    async fn an_unreadable_block_list_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = profile_store(dir.path()).await;
        let path = dir.path().to_path_buf();
        let files = std::fs::read_dir(&path).unwrap().flatten();
        let file = files.map(|f| f.path()).find(|p| {
            rusqlite::Connection::open(p)
                .is_ok_and(|c| c.execute_batch("DROP TABLE blocked_contacts").is_ok())
        });
        assert!(file.is_some(), "found presage's store");
        let (tx, mut rx) = mpsc::unbounded_channel();
        reload_directory(&store, OWN, OWN_NUMBER, &tx).await;
        let events = drain(&mut rx);
        assert!(!events.is_empty(), "the rest of the directory");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, SignalEvent::BlockList(_)))
        );
    }

    /// Storage-service names fall back nickname → system name → profile
    /// name → number (presage's `Contact::from_contact_record`). Everyone
    /// in storage is a contact (accepted), but only a nickname or system
    /// name is a contact name: a bare-number fallback, or a copy of their
    /// cached profile name, is treated like a profile name, so a fetched
    /// profile keeps it current.
    #[tokio::test]
    async fn storage_fallback_names_are_accepted_but_rank_as_profile_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = fx::open_store(dir.path()).await;
        // Alice: a system name, different from her profile.
        fx::save_contact(
            &mut store,
            fx::contact(ALICE, Some(ALICE_NUMBER), "Alice", Some(K1)),
        )
        .await;
        fx::save_profile(&mut store, ALICE, K1, "Alice Profile", None).await;
        // Carol: no nickname or system name; storage gave her profile name.
        fx::save_contact(
            &mut store,
            fx::contact(CAROL, Some(CAROL_NUMBER), "Carol Jones", Some(K2)),
        )
        .await;
        fx::save_profile(&mut store, CAROL, K2, "Carol", Some("Jones")).await;
        // Erin: no name at all in storage, so presage fell back to her number.
        fx::save_contact(
            &mut store,
            fx::contact(ERIN, Some(ERIN_NUMBER), ERIN_NUMBER, Some(K3)),
        )
        .await;
        fx::note_profile_key(&mut store, ERIN, K3).await;

        let mut resolver = load_resolver(&store, OWN, OWN_NUMBER).await;
        assert!(resolver.has_contact_name(ALICE));
        assert!(!resolver.has_contact_name(CAROL), "a profile-name fallback");
        assert!(!resolver.has_contact_name(ERIN), "a number fallback");
        assert_eq!(resolver.name_for_aci(ALICE).as_deref(), Some("Alice"));
        assert_eq!(resolver.name_for_aci(CAROL).as_deref(), Some("Carol Jones"));
        assert_eq!(resolver.name_for_aci(ERIN).as_deref(), Some(ERIN_NUMBER));

        // Erin's profile is worth a fetch; Alice's contact name needs none,
        // Carol's cached profile is current.
        let mut planner = ProfilePlanner::default();
        let mut plan = |aci: &str, resolver: &mut StoreResolver| {
            let named = resolver.has_contact_name(aci);
            planner.plan(aci, None, OWN, named, &mut resolver.profiles)
        };
        assert_eq!(plan(ALICE, &mut resolver), None);
        assert_eq!(plan(CAROL, &mut resolver), None);
        assert_eq!(
            plan(ERIN, &mut resolver),
            Some(ProfileJob {
                aci: ERIN.to_string(),
                key: K3
            })
        );

        // Everyone in storage is accepted, under the name storage gave.
        let mut app = app_on(dir.path());
        deliver(&mut app, directory_events(&store, &resolver).await);
        for (aci, number) in [
            (ALICE, ALICE_NUMBER),
            (CAROL, CAROL_NUMBER),
            (ERIN, ERIN_NUMBER),
        ] {
            deliver(
                &mut app,
                receive::map_received(&item(aci, 1_000, text(1_000)), OWN, &resolver),
            );
            assert!(app.store.conversations[number].accepted, "{number}");
        }
        assert_eq!(app.store.conversations[CAROL_NUMBER].name, "Carol Jones");

        // Erin's fetched profile name replaces the number as a contact
        // update (the app ignores ProfileNames for contacts), and she
        // stays accepted. Alice's contact name never yields.
        let updates = apply_profile_results(
            &mut resolver,
            vec![
                ProfileResult {
                    aci: ERIN.to_string(),
                    key: K3,
                    name: Some("Erin".to_string()),
                },
                ProfileResult {
                    aci: ALICE.to_string(),
                    key: K1,
                    name: Some("Alice Profile".to_string()),
                },
            ],
            OWN,
        );
        assert_eq!(updates.names, vec![]);
        assert_eq!(
            updates.contacts,
            vec![Contact {
                number: Some(ERIN_NUMBER.to_string()),
                name: Some("Erin".to_string()),
                uuid: Some(ERIN.to_string()),
                username: None,
                expiration_timer: None,
            }]
        );
        assert_eq!(resolver.name_for_aci(ERIN).as_deref(), Some("Erin"));
        deliver(&mut app, vec![SignalEvent::ContactList(updates.contacts)]);
        let erin = &app.store.conversations[ERIN_NUMBER];
        assert_eq!(erin.name, "Erin");
        assert!(erin.accepted);
        assert_eq!(app.store.conversations[ALICE_NUMBER].name, "Alice");
    }

    // --- #895: the session-start storage sync always runs ---

    /// A sync closure that counts its calls and resolves to `outcome`.
    fn counted_sync(
        calls: &std::cell::Cell<u32>,
        outcome: Result<(), &'static str>,
    ) -> impl FnOnce() -> std::future::Ready<Result<(), &'static str>> {
        move || {
            calls.set(calls.get() + 1);
            std::future::ready(outcome)
        }
    }

    const LONG: Duration = Duration::from_secs(60);

    /// presage drops and acks content from threads its store marks
    /// blocked, and those flags only change on a storage sync. A store
    /// that already has contacts must still sync at every session start,
    /// or a phone-side unblock is missed and that person's messages are
    /// dropped server-side.
    #[tokio::test]
    async fn the_storage_sync_runs_at_every_session_start_with_contacts() {
        let dir = tempfile::tempdir().unwrap();
        let store_file = dir.path().join("store.sqlite");
        let mut store = fx::open_store(dir.path()).await;
        fx::save_contact(
            &mut store,
            fx::contact(ALICE, Some(ALICE_NUMBER), "Alice", None),
        )
        .await;
        let has_contacts = load_resolver(&store, OWN, OWN_NUMBER)
            .await
            .has_synced_contacts(OWN);
        assert!(has_contacts);

        let calls = std::cell::Cell::new(0);
        for start in 1..=2 {
            let synced = session_start_sync(
                counted_sync(&calls, Ok(())),
                &store_file,
                Repair::Done,
                has_contacts,
                LONG,
            )
            .await;
            assert!(synced, "session start {start}: a completed sync reloads");
            assert_eq!(calls.get(), start, "session start {start} synced");
        }

        // A failed sync is only logged: the session goes on, no reload.
        let synced = session_start_sync(
            counted_sync(&calls, Err("offline")),
            &store_file,
            Repair::Done,
            has_contacts,
            LONG,
        )
        .await;
        assert!(!synced);
        assert_eq!(calls.get(), 3);
    }

    /// Receive must start regardless: a hung sync is given up after the
    /// timeout and the session goes on without a reload.
    #[tokio::test]
    async fn a_hung_session_start_sync_times_out_and_the_session_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let store_file = dir.path().join("store.sqlite");
        let start = std::time::Instant::now();
        let synced = session_start_sync(
            std::future::pending::<Result<(), &'static str>>,
            &store_file,
            Repair::Done,
            true,
            Duration::from_millis(50),
        )
        .await;
        assert!(!synced, "timed out");
        assert!(start.elapsed() >= Duration::from_millis(50));
        assert!(start.elapsed() < LONG);
    }

    /// presage syncs from the storage service while linking. The first
    /// session start right after a link skips its own sync, once, when
    /// that sync evidently worked (the store has contacts) and no repair
    /// waits for one.
    #[tokio::test]
    async fn the_first_session_after_a_link_does_not_sync_again() {
        let dir = tempfile::tempdir().unwrap();
        let store_file = dir.path().join("store.sqlite");
        let calls = std::cell::Cell::new(0);

        profiles::note_link_sync(&store_file, std::time::SystemTime::now());
        let synced = session_start_sync(
            counted_sync(&calls, Ok(())),
            &store_file,
            Repair::Done,
            true,
            LONG,
        )
        .await;
        assert!(!synced, "nothing new to reload");
        assert_eq!(calls.get(), 0, "presage synced at link time");

        // The skip is one-time: the next session start (a reconnect, a
        // restart) syncs.
        assert!(
            session_start_sync(
                counted_sync(&calls, Ok(())),
                &store_file,
                Repair::Done,
                true,
                LONG
            )
            .await
        );
        assert_eq!(calls.get(), 1);
    }

    /// The link-time sync only stands in for ours when it evidently
    /// worked and no repair is pending: an empty store or a pending repair
    /// still syncs on the first session after a link.
    #[tokio::test]
    async fn after_a_link_an_empty_store_or_a_pending_repair_still_syncs() {
        let dir = tempfile::tempdir().unwrap();
        let store_file = dir.path().join("store.sqlite");
        let calls = std::cell::Cell::new(0);
        for (repair, has_contacts) in [(Repair::Done, false), (Repair::SyncNeeded, true)] {
            profiles::note_link_sync(&store_file, std::time::SystemTime::now());
            assert!(
                session_start_sync(
                    counted_sync(&calls, Ok(())),
                    &store_file,
                    repair,
                    has_contacts,
                    LONG,
                )
                .await
            );
        }
        assert_eq!(calls.get(), 2);
    }
}
