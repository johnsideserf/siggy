//! Receive supervisor (#642 U11 stage 2, plan KTD-2/KTD-5/KTD-6).
//!
//! Owns the long-lived engine thread: opens the account store, loads the
//! registered [`Manager`], emits the store's contact/group directory, then
//! consumes `receive_messages()` item by item - map, journal (KTD-2),
//! emit, and only then pull the next item. `QueueEmpty` maps to
//! [`SignalEvent::SyncComplete`] (KTD-5); the wall-clock sync heuristic
//! never runs natively. Each peer message is also acked with a delivery
//! receipt (U16, signal-cli's default), coalesced per sender and released
//! on `QueueEmpty` or after a short delay ([`DeliveryReceipts`]).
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

use std::collections::HashMap;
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
use crate::signal::types::{Contact, Group, SignalEvent};

use super::attachments;
use super::journal::{JournalEvent, JournalWriter};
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
    /// `None` only in tests that fake the channels; production always
    /// carries the thread handle so the supervisor outlives frames.
    #[allow(dead_code)]
    thread: Option<EngineThread<()>>,
}

impl ReceiveEngine {
    /// Test seam: a ReceiveEngine around hand-fed channels, no thread.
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
            thread: None,
        }
    }
}

/// Spawn the supervisor on its engine thread. `journal_db` is siggy.db's
/// path (None disables journaling - in-memory test DBs only; production
/// callers always pass it, this is not a soft-degrade switch).
pub fn spawn(
    store_file: PathBuf,
    journal_db: Option<PathBuf>,
    download_dir: PathBuf,
) -> Result<ReceiveEngine> {
    // Single-instance guard (#685), taken before the engine thread exists
    // so a second siggy fails fast with the actionable copy instead of
    // fighting this one over the websocket session. Held until exit.
    super::store::lock_store(&store_file)?;
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
    let (command_tx, command_rx) = mpsc::unbounded_channel();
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
        )
        .await;
    })?;
    Ok(ReceiveEngine {
        events: event_rx,
        status: status_rx,
        commands: command_tx,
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

    let mut attempt: u32 = 0;
    loop {
        let end = run_session(
            &store_file,
            journal.as_ref(),
            &download_dir,
            &event_tx,
            &status_tx,
            &commands,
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
    journal: Option<&JournalWriter>,
    download_dir: &std::path::Path,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    status_tx: &watch::Sender<EngineStatus>,
    commands: &mpsc::UnboundedSender<SendCommand>,
    attempt: &mut u32,
) -> SessionEnd {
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
    let store_handle = manager.store().clone();
    let mut resolver = load_resolver(&store_handle, &own_aci, &own_e164).await;

    // Spike finding: contact sync is NOT automatic on a linked device. On
    // a fresh store, ask the primary for it (best-effort; the payload
    // arrives as Received::Contacts below).
    if resolver.by_aci.is_empty()
        && let Err(e) = manager.request_contacts().await
    {
        debug_log::logf(format_args!("request_contacts failed: {e}"));
    }

    // Directory snapshot so conversations render with names immediately
    // (native twin of the startup listContacts/listGroups round-trip).
    emit_directory(&store_handle, &resolver, &own_aci, &own_e164, event_tx).await;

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
        // While delivery receipts are pending, also wake at their flush
        // deadline. `biased`: a ready stream item always goes first, so a
        // backlog burst keeps coalescing until QueueEmpty. `next()` is
        // cancel-safe, so losing the race to the timer drops no item.
        let next = match receipts.deadline() {
            None => stream.next().await,
            Some(deadline) => tokio::select! {
                biased;
                item = stream.next() => item,
                _ = tokio::time::sleep_until(deadline) => {
                    flush_delivery_receipts(receipts.take(), commands);
                    continue;
                }
            },
        };
        let Some(item) = next else { break };
        if matches!(item, Received::Contacts) {
            // Payload landed in the store; refresh the resolver and
            // re-emit the directory so late contact sync names existing
            // conversations (KTD-6; the uuid→E164 re-key is stage 3).
            resolver = load_resolver(&store_handle, &own_aci, &own_e164).await;
            emit_directory(&store_handle, &resolver, &own_aci, &own_e164, event_tx).await;
            continue;
        }
        let mut events = receive::map_received(&item, &own_aci, &resolver);
        attachments::hydrate(
            &mut events,
            &item,
            &mut attachments_manager,
            store_file,
            download_dir,
        )
        .await;
        for event in events {
            // KTD-2 ordering: the journal append commits before this
            // iteration ends, i.e. before the next stream pull can ack
            // anything further.
            let journal_id = match (journal, JournalEvent::from_signal(&event)) {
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
            if event_tx.send(EngineEvent { journal_id, event }).is_err() {
                return SessionEnd::Terminal("event channel closed".into());
            }
        }
        // Ack only after the message is journaled and handed on (U16).
        flush_delivery_receipts(receipts.observe(&item, &own_aci), commands);
    }
    flush_delivery_receipts(receipts.take(), commands);
    SessionEnd::Retry("receive stream ended".into())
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

/// Store-backed KTD-6 identity data: ACI uuid → (E.164, display name).
#[derive(Default)]
pub(super) struct StoreResolver {
    by_aci: HashMap<String, (Option<String>, Option<String>)>,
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

async fn load_resolver(store: &SqliteStore, own_aci: &str, own_e164: &str) -> StoreResolver {
    let mut by_aci = HashMap::new();
    match store.contacts().await {
        Ok(contacts) => {
            for contact in contacts {
                let Ok(contact) = contact else { continue };
                by_aci.insert(
                    contact.uuid.to_string(),
                    (contact_e164(&contact), non_empty(&contact.name)),
                );
            }
        }
        Err(e) => debug_log::logf(format_args!("store contacts read failed: {e}")),
    }
    seed_own_identity(&mut by_aci, own_aci, own_e164);
    StoreResolver { by_aci }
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
        for contact in contacts.flatten() {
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
        let resolver = StoreResolver { by_aci };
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
        let resolver = StoreResolver { by_aci };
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
        let resolver = StoreResolver { by_aci };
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
}
