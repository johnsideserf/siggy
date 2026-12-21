//! Receive supervisor (#642 U11 stage 2, plan KTD-2/KTD-5/KTD-6).
//!
//! Owns the long-lived engine thread: opens the account store, loads the
//! registered [`Manager`], emits the store's contact/group directory, then
//! consumes `receive_messages()` item by item - map, journal (KTD-2),
//! emit, and only then pull the next item. `QueueEmpty` maps to
//! [`SignalEvent::SyncComplete`] (KTD-5); the wall-clock sync heuristic
//! never runs natively. Each peer message is also acked with a delivery
//! receipt (U16, signal-cli's default), coalesced per sender and released
//! on `QueueEmpty` or after a short delay ([`DeliveryReceipts`]). Items
//! from blocked contacts and groups are dropped first, before any of that
//! (U16 PR C, against the set the adapter mirrors into
//! [`ReceiveEngine::blocked`]).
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
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt;
use presage::manager::{Manager, Registered};
use presage::model::identity::OnNewIdentity;
use presage::model::messages::Received;
use presage::store::ContentsStore;
use presage_store_sqlite::SqliteStore;
use tokio::sync::{mpsc, watch};

use crate::debug_log;
use crate::signal::types::{Contact, Group, ProfileNameEntry, SignalEvent};

use super::attachments;
use super::journal::{JournalEvent, JournalWriter};
use super::profiles::{self, KeyBytes, ProfileBook, ProfileJob, ProfilePlanner, ProfileResult};
use super::receive::{self, IdentityResolver};
use super::runtime::EngineThread;
use super::send::SendCommand;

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
    /// Test seam: a ReceiveEngine around hand-fed channels, no thread. The
    /// blocked-set mirror starts empty; tests read it back via `blocked`.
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
    let receipt_tx = command_tx.clone();
    let thread = EngineThread::spawn("siggy-native-receive", move || async move {
        // The send loop shares the LocalSet with the receive supervisor
        // (one engine thread, one Manager model each - plan KTD-8); it
        // exits on its own once both command senders are gone: the
        // adapter's, and the supervisor's delivery-receipt clone (U16).
        tokio::task::spawn_local(super::send::run_send_loop(
            store_file.clone(),
            command_rx,
            event_tx.clone(),
        ));
        // The supervisor feeds the same loop its delivery receipts (U16).
        run_supervisor(
            store_file,
            journal_db,
            download_dir,
            event_tx,
            status_tx,
            receipt_tx,
            blocked_rx,
        )
        .await;
    })?;
    Ok(ReceiveEngine {
        events: event_rx,
        status: status_rx,
        commands: command_tx,
        blocked: blocked_tx,
        thread: Some(thread),
    })
}

/// How long a pending delivery receipt waits for company before it goes
/// out on its own. The initial backlog flushes on `QueueEmpty` instead;
/// this bounds live traffic, which never sees another QueueEmpty.
const DELIVERY_RECEIPT_FLUSH: Duration = Duration::from_secs(1);

/// Outgoing delivery receipts (U16), coalesced per sender. signal-cli acks
/// every incoming message by default; native does the same here, batching
/// so a backlog burst sends one receipt per sender instead of one per
/// message. Journal replay never passes through here; a redelivered
/// envelope may ack twice, which receivers ignore.
#[derive(Default)]
pub(super) struct DeliveryReceipts {
    /// Senders in arrival order with their message timestamps.
    pending: Vec<(presage::libsignal_service::prelude::Uuid, Vec<u64>)>,
    /// Flush deadline, armed by the first pending receipt.
    deadline: Option<tokio::time::Instant>,
}

impl DeliveryReceipts {
    /// Note one stream item. Returns the batch to send when the item is
    /// `QueueEmpty` (end of the backlog), else nothing.
    pub(super) fn observe(
        &mut self,
        item: &Received,
        own_aci: &str,
    ) -> Vec<(presage::libsignal_service::prelude::Uuid, Vec<u64>)> {
        if matches!(item, Received::QueueEmpty) {
            return self.take();
        }
        if let Some((sender, ts)) = delivery_receipt_target(item, own_aci) {
            match self.pending.iter_mut().find(|(s, _)| *s == sender) {
                Some((_, timestamps)) => {
                    if !timestamps.contains(&ts) {
                        timestamps.push(ts);
                    }
                }
                None => self.pending.push((sender, vec![ts])),
            }
            self.deadline
                .get_or_insert_with(|| tokio::time::Instant::now() + DELIVERY_RECEIPT_FLUSH);
        }
        Vec::new()
    }

    /// When the pending batch must go out, if there is one.
    pub(super) fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline
    }

    /// Release and clear the pending batch.
    pub(super) fn take(&mut self) -> Vec<(presage::libsignal_service::prelude::Uuid, Vec<u64>)> {
        self.deadline = None;
        std::mem::take(&mut self.pending)
    }
}

/// The (sender, message timestamp) a delivery receipt acks, for a peer's
/// own DataMessage or EditMessage only: never sync transcripts or our own
/// devices' traffic, never typing or receipts (acking a receipt would
/// ping-pong), never PNI-addressed senders.
fn delivery_receipt_target(
    item: &Received,
    own_aci: &str,
) -> Option<(presage::libsignal_service::prelude::Uuid, u64)> {
    use presage::libsignal_service::content::ContentBody;
    use presage::libsignal_service::protocol::ServiceId;
    let Received::Content(content) = item else {
        return None;
    };
    if !matches!(
        content.body,
        ContentBody::DataMessage(_) | ContentBody::EditMessage(_)
    ) {
        return None;
    }
    let ServiceId::Aci(aci) = content.metadata.sender else {
        return None;
    };
    let sender: presage::libsignal_service::prelude::Uuid = aci.into();
    if sender.to_string() == own_aci {
        return None;
    }
    let ts = u64::try_from(content.metadata.timestamp.timestamp_millis()).ok()?;
    Some((sender, ts))
}

/// Hand a released batch to the send loop.
fn flush_delivery_receipts(
    batch: Vec<(presage::libsignal_service::prelude::Uuid, Vec<u64>)>,
    commands: &mpsc::UnboundedSender<SendCommand>,
) {
    for (sender, timestamps) in batch {
        if commands
            .send(SendCommand::DeliveryReceipt { sender, timestamps })
            .is_err()
        {
            debug_log::logf(format_args!("delivery receipts: send loop gone"));
            return;
        }
    }
}

/// Same schedule as `ReconnectPolicy::backoff` (2s, 4s, ... capped 30s)
/// but with no attempt cap: the native engine self-heals indefinitely for
/// network-class failures instead of using the main loop's supervisor.
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.min(6)).min(30))
}

enum SessionEnd {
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
    commands: mpsc::UnboundedSender<SendCommand>,
    blocked: watch::Receiver<HashSet<String>>,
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
        commands: &commands,
    };
    let mut attempt: u32 = 0;
    loop {
        let end = run_session(
            &store_file,
            &download_dir,
            &sinks,
            &status_tx,
            &blocked,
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
    attempt: &mut u32,
) -> SessionEnd {
    let event_tx = sinks.events;
    let Some(path) = store_file.to_str() else {
        return SessionEnd::Terminal("native store path is not valid UTF-8".into());
    };
    // Store-open failures are terminal: the file is local, retrying cannot
    // fix corruption, and `--check` / `--reset-account` own the recovery
    // copy (same classification as linking.rs's Corrupt).
    let store = match SqliteStore::open(path, OnNewIdentity::Trust).await {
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
    let own_aci = manager.registration_data().service_ids.aci.to_string();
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
    let mut resolver = load_resolver(&store_handle, &own_aci, &own_e164).await;

    // Spike finding: contact sync is NOT automatic on a linked device. Ask
    // the primary for it (best-effort; the payload arrives as
    // Received::Contacts below) on a store with no synced contacts, and
    // while a repair waits for the real names and numbers. One sync
    // message to our own devices; cheap, and harmless when unanswered.
    if (repair == profiles::Repair::SyncNeeded || !resolver.has_synced_contacts(&own_aci))
        && let Err(e) = manager.request_contacts().await
    {
        debug_log::logf(format_args!("request_contacts failed: {e}"));
    }

    // Directory snapshot so conversations render with names immediately
    // (native twin of the startup listContacts/listGroups round-trip).
    emit_directory(&store_handle, &resolver, &own_aci, &own_e164, event_tx).await;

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

    let stream = match manager.receive_messages().await {
        Ok(stream) => stream,
        Err(e) => return classify_manager_error(e),
    };
    tokio::pin!(stream);
    *attempt = 0;
    let _ = status_tx.send(EngineStatus::Connected);

    // Lazily loaded second Manager for attachment fetches (`get_attachment`
    // takes &self; the receive stream owns `manager` mutably) - a
    // receive-only session that never sees an attachment pointer never
    // pays for it.
    let mut attachments_manager: Option<Manager<SqliteStore, Registered>> = None;
    let mut receipts = DeliveryReceipts::default();

    loop {
        // Also wake at the delivery-receipt flush deadline while receipts
        // are pending, and for profile-fetch results. `biased`: a ready
        // stream item always goes first, so a backlog burst keeps
        // coalescing until QueueEmpty. `next()` and `recv()` are
        // cancel-safe, so losing a race drops nothing.
        let next = tokio::select! {
            biased;
            item = stream.next() => item,
            () = deadline_or_never(receipts.deadline()) => {
                flush_delivery_receipts(receipts.take(), sinks.commands);
                continue;
            }
            Some(batch) = profile_results.recv() => {
                let names = apply_profile_results(&mut resolver, batch, &own_aci);
                if !names.is_empty()
                    && event_tx
                        .send(EngineEvent {
                            journal_id: None,
                            event: SignalEvent::ProfileNames(names),
                        })
                        .is_err()
                {
                    return SessionEnd::Terminal("event channel closed".into());
                }
                continue;
            }
        };
        let Some(item) = next else { break };
        if matches!(item, Received::Contacts) {
            // Payload landed in the store; refresh the resolver and
            // re-emit the directory so late contact sync names existing
            // conversations (KTD-6; the uuid→E164 re-key is stage 3).
            profiles::mark_repair_done(&repair_marker);
            resolver = load_resolver(&store_handle, &own_aci, &own_e164).await;
            emit_directory(&store_handle, &resolver, &own_aci, &own_e164, event_tx).await;
            queue_profile_backfill(&mut planner, &mut resolver, &own_aci, &profile_jobs);
            continue;
        }
        let hydrate = async |events: &mut Vec<SignalEvent>| {
            attachments::hydrate(
                events,
                &item,
                &mut attachments_manager,
                store_file,
                download_dir,
            )
            .await;
        };
        match process_item(
            &item,
            &own_aci,
            &resolver,
            blocked,
            &mut receipts,
            sinks,
            hydrate,
        )
        .await
        {
            Err(end) => return end,
            // Dropped (blocked): no profile fetch for them either.
            Ok(false) => {}
            Ok(true) => {
                if let Some((aci, wire_key)) = profiles::profile_hint(&item, &own_aci) {
                    let has_contact_name = resolver.name_for_aci(&aci).is_some();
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
        }
    }
    flush_delivery_receipts(receipts.take(), sinks.commands);
    SessionEnd::Retry("receive stream ended".into())
}

/// Resolves at `deadline`, or never when there is none.
async fn deadline_or_never(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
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
        let has_contact_name = resolver.name_for_aci(&aci).is_some();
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

/// Where a stream item's results go: the KTD-2 journal, the app's event
/// queue, and the send loop (delivery receipts).
pub(super) struct ItemSinks<'a> {
    /// `None` when journaling is unavailable (in-memory DB in tests).
    pub journal: Option<&'a JournalWriter>,
    pub events: &'a mpsc::UnboundedSender<EngineEvent>,
    pub commands: &'a mpsc::UnboundedSender<SendCommand>,
}

/// One stream item, start to finish: drop it if it comes from a blocked
/// conversation, else map it, fetch its attachments (`hydrate`), journal
/// and emit each event, and only then note it for a delivery receipt.
/// `Ok(false)` = dropped as blocked, `Ok(true)` = delivered. `Err` ends the
/// session (the app's event channel is gone).
async fn process_item(
    item: &Received,
    own_aci: &str,
    resolver: &impl IdentityResolver,
    blocked: &watch::Receiver<HashSet<String>>,
    receipts: &mut DeliveryReceipts,
    sinks: &ItemSinks<'_>,
    hydrate: impl AsyncFnOnce(&mut Vec<SignalEvent>),
) -> Result<bool, SessionEnd> {
    // U16 PR C, signal-cli parity: traffic from a blocked contact or group
    // is ignored before it is mapped, so it is never journaled (no replay
    // can resurrect it) and never acked with a delivery receipt. Pulling
    // the next item acks this envelope to the server, so it is gone for
    // good - as on signal-cli. The watch guard drops before any await.
    if receive::is_blocked(item, own_aci, resolver, &blocked.borrow()) {
        debug_log::logf(format_args!(
            "native receive: ignoring an item from a blocked contact or group"
        ));
        return Ok(false);
    }
    let mut events = receive::map_received(item, own_aci, resolver);
    hydrate(&mut events).await;
    for event in events {
        // KTD-2 ordering: the journal append commits before this
        // iteration ends, i.e. before the next stream pull can ack
        // anything further.
        let journal_id = match (sinks.journal, JournalEvent::from_signal(&event)) {
            (Some(writer), Some(journaled)) => match writer.append(&journaled) {
                Ok(id) => Some(id),
                Err(e) => {
                    // A failed append re-opens the ack window for this
                    // one event; log loudly and still deliver rather
                    // than dropping it on the floor.
                    debug_log::logf(format_args!("journal append failed: {e}"));
                    None
                }
            },
            _ => None,
        };
        if sinks
            .events
            .send(EngineEvent { journal_id, event })
            .is_err()
        {
            return Err(SessionEnd::Terminal("event channel closed".into()));
        }
    }
    // Ack only after the message is journaled and handed on (U16).
    flush_delivery_receipts(receipts.observe(item, own_aci), sinks.commands);
    Ok(true)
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

/// Store-backed KTD-6 identity data: ACI uuid → (E.164, display name) for
/// synced contacts, plus profile names for everyone else (U16 PR D).
#[derive(Default)]
pub(super) struct StoreResolver {
    by_aci: HashMap<String, (Option<String>, Option<String>)>,
    /// Profile names. Never consulted by `name_for_aci`: the per-message
    /// sender name stays a contact name, which the app treats as "known
    /// contact" (message requests); profile names reach the app only as
    /// display-only `ProfileNames`.
    pub(super) profiles: ProfileBook,
}

impl StoreResolver {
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
) -> Vec<ProfileNameEntry> {
    let mut entries = Vec::new();
    for result in batch {
        resolver
            .profiles
            .record(&result.aci, result.key, result.name.clone());
        if let Some(name) = result.name
            && result.aci != own_aci
            && resolver.name_for_aci(&result.aci).is_none()
        {
            entries.push(ProfileNameEntry {
                id: resolver.peer_key(&result.aci),
                uuid: result.aci,
                name,
            });
        }
    }
    entries
}

impl IdentityResolver for StoreResolver {
    fn number_for_aci(&self, aci: &str) -> Option<String> {
        self.by_aci.get(aci).and_then(|(number, _)| number.clone())
    }

    fn name_for_aci(&self, aci: &str) -> Option<String> {
        self.by_aci.get(aci).and_then(|(_, name)| name.clone())
    }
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

/// Synced contacts into `by_aci`; everyone else the store knows a profile
/// key for (presage's nameless first-sight rows, synced contacts without a
/// name, group members) becomes a profile-name candidate (U16 PR D).
async fn load_resolver(store: &SqliteStore, own_aci: &str, own_e164: &str) -> StoreResolver {
    let mut by_aci = HashMap::new();
    let mut candidates: HashMap<String, Option<KeyBytes>> = HashMap::new();
    match store.contacts().await {
        Ok(contacts) => {
            for contact in contacts {
                let Ok(contact) = contact else { continue };
                let aci = contact.uuid.to_string();
                let name = non_empty(&contact.name);
                if name.is_none() {
                    candidates.insert(aci.clone(), profiles::key_bytes(&contact.profile_key));
                }
                // A first-sight row (no number, no name) is not a contact
                // (#878): it must not resolve, list or count as one.
                if profiles::is_synced_contact(&contact) {
                    by_aci.insert(aci, (contact_e164(&contact), name));
                }
            }
        }
        Err(e) => debug_log::logf(format_args!("store contacts read failed: {e}")),
    }
    match store.groups().await {
        Ok(groups) => {
            for (_, group) in groups.flatten() {
                for member in &group.members {
                    let aci = member.aci.service_id_string();
                    if by_aci.get(&aci).is_some_and(|(_, name)| name.is_some()) {
                        continue;
                    }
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
    StoreResolver { by_aci, profiles }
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

/// Emit ContactList + GroupList from the store so `App` names
/// conversations and populates mention maps. Not journaled: re-emitted at
/// every session start and on every Contacts sync.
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
        }),
    }
}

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
            contacts_out.push(Contact {
                number: contact_e164(&contact),
                name: non_empty(&contact.name),
                uuid: Some(contact.uuid.to_string()),
                // presage's contact model has no username field at the
                // pinned rev; username resolution stays a U12 send-path
                // concern (#612 lookup_username).
                username: None,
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
                groups_out.push(Group {
                    id,
                    name: group.title.clone(),
                    members,
                    member_uuids,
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

    // --- U16: outgoing delivery receipts ---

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
            timestamp: chrono::DateTime::from_timestamp_millis(ts as i64).unwrap(),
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

    /// A backlog burst acks with ONE receipt per sender listing every
    /// message timestamp (edits included), released when the queue
    /// drains - not one envelope per message.
    #[test]
    fn burst_coalesces_to_one_receipt_per_sender_on_queue_empty() {
        let mut receipts = DeliveryReceipts::default();
        assert!(receipts.observe(&item(ALICE, 1, text(1)), OWN).is_empty());
        assert!(receipts.observe(&item(BOB, 2, text(2)), OWN).is_empty());
        assert!(receipts.observe(&item(ALICE, 3, edit(3)), OWN).is_empty());
        // A redelivered duplicate acks once.
        assert!(receipts.observe(&item(ALICE, 1, text(1)), OWN).is_empty());

        let flushed = receipts.observe(&Received::QueueEmpty, OWN);
        assert_eq!(
            flushed,
            vec![(uuid(ALICE), vec![1, 3]), (uuid(BOB), vec![2])],
            "one coalesced receipt per sender, in arrival order"
        );
        assert!(receipts.deadline().is_none(), "flushed batch is cleared");
        assert!(receipts.observe(&Received::QueueEmpty, OWN).is_empty());
    }

    /// Only a peer's own messages are acked: never our sync transcripts or
    /// our own devices' messages, never typing or receipts (acking a
    /// receipt would ping-pong forever), never contact syncs.
    #[test]
    fn sync_self_typing_and_receipt_items_are_not_acked() {
        let mut receipts = DeliveryReceipts::default();
        let sync = proto::SyncMessage {
            sent: Some(proto::sync_message::Sent {
                message: Some(text(10)),
                timestamp: Some(10),
                ..Default::default()
            }),
            ..Default::default()
        };
        let typing = proto::TypingMessage {
            timestamp: Some(12),
            action: Some(proto::typing_message::Action::Started as i32),
            group_id: None,
        };
        let receipt = proto::ReceiptMessage {
            r#type: Some(proto::receipt_message::Type::Delivery as i32),
            timestamp: vec![1],
        };
        for received in [
            item(OWN, 10, sync),
            item(OWN, 11, text(11)),
            item(ALICE, 12, typing),
            item(ALICE, 13, receipt),
            Received::Contacts,
        ] {
            assert!(receipts.observe(&received, OWN).is_empty());
        }
        assert!(receipts.deadline().is_none(), "nothing pending");
        assert!(receipts.observe(&Received::QueueEmpty, OWN).is_empty());
    }

    /// Live traffic after the backlog never sees another QueueEmpty: the
    /// first pending receipt arms a short flush deadline, and `take`
    /// releases the batch when it fires.
    #[test]
    fn pending_receipts_arm_a_flush_deadline() {
        let mut receipts = DeliveryReceipts::default();
        assert!(receipts.deadline().is_none());
        let before = tokio::time::Instant::now();
        receipts.observe(&item(ALICE, 1, text(1)), OWN);
        let deadline = receipts.deadline().expect("armed by the first receipt");
        assert!(deadline >= before + DELIVERY_RECEIPT_FLUSH);
        receipts.observe(&item(ALICE, 2, text(2)), OWN);
        assert_eq!(
            receipts.deadline(),
            Some(deadline),
            "later receipts join the batch without pushing the deadline"
        );
        assert_eq!(receipts.take(), vec![(uuid(ALICE), vec![1, 2])]);
        assert!(receipts.deadline().is_none());
    }

    // --- U16 PR C: traffic from blocked conversations is dropped ---

    const ALICE_NUMBER: &str = "+15550001111";

    /// The per-item pipeline around a real journal (siggy.db schema on a
    /// temp file), with hand-held event and command channels.
    struct Rig {
        _dir: tempfile::TempDir,
        db: crate::db::Database,
        journal: JournalWriter,
        event_tx: mpsc::UnboundedSender<EngineEvent>,
        event_rx: mpsc::UnboundedReceiver<EngineEvent>,
        command_tx: mpsc::UnboundedSender<SendCommand>,
        command_rx: mpsc::UnboundedReceiver<SendCommand>,
        blocked_tx: watch::Sender<HashSet<String>>,
        blocked_rx: watch::Receiver<HashSet<String>>,
        receipts: DeliveryReceipts,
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
            let (command_tx, command_rx) = mpsc::unbounded_channel();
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
                command_tx,
                command_rx,
                blocked_tx,
                blocked_rx,
                receipts: DeliveryReceipts::default(),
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
                commands: &self.command_tx,
            };
            let outcome = process_item(
                &item,
                OWN,
                &self.resolver,
                &self.blocked_rx,
                &mut self.receipts,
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

        /// End the backlog and collect the delivery receipts it releases.
        async fn delivery_receipts(&mut self) -> Vec<(Uuid, Vec<u64>)> {
            self.feed(Received::QueueEmpty).await;
            let mut out = Vec::new();
            while let Ok(command) = self.command_rx.try_recv() {
                if let SendCommand::DeliveryReceipt { sender, timestamps } = command {
                    out.push((sender, timestamps));
                }
            }
            out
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
        proto::SyncMessage {
            sent: Some(proto::sync_message::Sent {
                destination_service_id: Some(destination.into()),
                timestamp: dm.timestamp,
                message: Some(dm),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// signal-cli parity (`isMessageBlocked`): everything a blocked contact
    /// sends is ignored - messages, reactions, typing, edits, deletes,
    /// receipts, and their posts in groups nobody blocked - before it is
    /// mapped, so nothing reaches the app, nothing is journaled (no replay
    /// later), and no delivery receipt acks it. The conversation is keyed by
    /// the number the store knows (KTD-6).
    #[tokio::test]
    async fn blocked_contact_traffic_is_dropped_before_journal_and_ack() {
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
        assert_eq!(rig.delivery_receipts().await, vec![], "nothing acked");
    }

    /// A contact with no known number is blocked by its uuid key.
    #[tokio::test]
    async fn blocked_uuid_keyed_contact_is_dropped() {
        let mut rig = Rig::new(&[BOB]);
        rig.feed(item(BOB, 1, text(1))).await;
        rig.feed(item(BOB, 2, edit(2))).await;
        assert!(rig.events().is_empty());
        assert_eq!(rig.journal_rows(), 0);
        assert_eq!(rig.delivery_receipts().await, vec![]);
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
        assert_eq!(
            rig.delivery_receipts().await,
            vec![(uuid(BOB), vec![6])],
            "only the 1:1 message is acked"
        );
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
    /// delivery, journaling and the delivery receipt at once.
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
        assert_eq!(rig.delivery_receipts().await, vec![(uuid(ALICE), vec![2])]);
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
        let delete_for_me = proto::SyncMessage {
            delete_for_me: Some(proto::sync_message::DeleteForMe {
                message_deletes: vec![MessageDeletes {
                    conversation: Some(proto::ConversationIdentifier {
                        identifier: Some(
                            proto::conversation_identifier::Identifier::ThreadServiceId(
                                ALICE.into(),
                            ),
                        ),
                    }),
                    messages: vec![proto::AddressableMessage {
                        author: Some(proto::addressable_message::Author::AuthorServiceId(
                            ALICE.into(),
                        )),
                        sent_timestamp: Some(1),
                    }],
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        let read = proto::SyncMessage {
            read: vec![proto::sync_message::Read {
                sender_aci: Some(ALICE.into()),
                timestamp: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        };
        let request_response = proto::SyncMessage {
            message_request_response: Some(proto::sync_message::MessageRequestResponse {
                thread_aci: Some(ALICE.into()),
                r#type: Some(proto::sync_message::message_request_response::Type::Accept as i32),
                ..Default::default()
            }),
            ..Default::default()
        };
        vec![
            item(sender, 10, own_transcript(ALICE, text(10))),
            item(sender, 11, read),
            item(sender, 12, delete_for_me),
            item(sender, 13, request_response),
        ]
    }

    /// Sync messages from another account, here addressed to our PNI, never
    /// reach the app or the journal, and are never acked.
    #[tokio::test]
    async fn sync_messages_from_another_account_are_dropped_before_journal() {
        let mut rig = Rig::new(&[]);
        for item in sync_items(ALICE) {
            rig.feed(to_our_pni(item)).await;
        }
        assert!(rig.events().is_empty(), "nothing reaches the app");
        assert_eq!(rig.journal_rows(), 0, "nothing journaled, nothing replays");
        assert_eq!(rig.delivery_receipts().await, vec![], "nothing acked");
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
        let entries = apply_profile_results(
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
            entries,
            vec![entry(ERIN_NUMBER, ERIN, "Erin"), entry(BOB, BOB, "Bob")]
        );
        assert_eq!(resolver.profiles.name(BOB), Some("Bob"));
        let mut planner = profiles::ProfilePlanner::default();
        assert_eq!(
            planner.plan(CAROL, Some(K1), OWN, false, &mut resolver.profiles),
            None,
            "a nameless profile is still fetched: no refetch for the same key"
        );
    }
}
