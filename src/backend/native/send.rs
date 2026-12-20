//! Native send path (#642 U12, plan KTD-4).
//!
//! Sends run on the engine thread beside the receive supervisor: the
//! adapter's `dispatch` pushes a [`SendCommand`] over the engine's command
//! channel, the loop here resolves the recipient against the store (the
//! reverse of KTD-6's identity mapping) and drives
//! `Manager::send_message`. Each send runs as its own `spawn_local` task
//! with a cloned Manager, so a hung websocket never blocks later sends.
//!
//! Status semantics (KTD-4): the caller-chosen wire timestamp doubles as
//! the [`SendToken`], `Ok` synthesizes `SendTimestamp` (spike finding:
//! `Ok` means server-accepted), `Err` or a 30s timeout synthesizes
//! `SendFailed` - and a timed-out future is deliberately NOT dropped: a
//! late `Ok` still emits `SendTimestamp`, which upgrades the message
//! Failed → Sent through the dedicated status route (the #486 lesson).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use presage::libsignal_service::content::DataMessage;
use presage::libsignal_service::prelude::{Uuid, phonenumber};
use presage::libsignal_service::proto;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::sender::AttachmentSpec;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::manager::{Manager, Registered};
use presage::model::identity::OnNewIdentity;
use presage::store::ContentsStore;
use presage_store_sqlite::SqliteStore;
use tokio::sync::mpsc;

use crate::debug_log;
use crate::signal::types::{SendToken, SignalEvent, UserStatus};

use super::outgoing::{self, RichBody, WireRich};
use super::supervisor::EngineEvent;

/// KTD-4: native has no eventually-answering RPC peer; a hung websocket
/// must not leave messages in Sending forever.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// The adapter → engine send vocabulary (U12: 1:1 messages and username
/// resolution; U13 adds group sends; U14 attachments; U15 rich bodies).
pub enum SendCommand {
    Message {
        token: SendToken,
        /// Conversation key: E.164 or ACI uuid (KTD-6 formats).
        recipient: String,
        body: String,
        /// Wire timestamp, already uniqueness-adjusted by the adapter.
        timestamp_ms: u64,
        /// File to upload and link into the DataMessage; the body doubles
        /// as its caption (U14).
        attachment: Option<PathBuf>,
        /// Mentions, styles, quote and link preview (U15).
        rich: RichBody,
    },
    GroupMessage {
        token: SendToken,
        /// Base64 group id (KTD-6 format lock) - resolved back to the
        /// 32-byte master key against the store on the engine thread.
        group_id: String,
        body: String,
        /// Wire timestamp, already uniqueness-adjusted by the adapter.
        timestamp_ms: u64,
        /// File to upload and link into the DataMessage; the body doubles
        /// as its caption (U14).
        attachment: Option<PathBuf>,
        /// Mentions, styles, quote and link preview (U15).
        rich: RichBody,
    },
    ResolveUsername {
        username: String,
    },
    /// Emoji reaction or its removal, 1:1 or group (U15).
    Reaction(OutgoingReaction),
}

/// One outgoing reaction as the adapter hands it to the engine (U15).
/// Fire-and-forget like signal-cli's `sendReaction`: no send token, so it
/// never marks any message Sent or Failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingReaction {
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub conv_id: String,
    pub is_group: bool,
    pub emoji: String,
    /// Conversation key of the reacted-to message's author; the account's
    /// own number for the user's own messages.
    pub target_author: String,
    pub target_timestamp: u64,
    pub remove: bool,
    /// Wire timestamp, already uniqueness-adjusted by the adapter (KTD-4).
    pub timestamp_ms: u64,
}

/// How a conversation key converts back to a wire identity (the reverse of
/// the KTD-6 selection rule). Pure so it unit-tests without a store.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecipientKind {
    Aci(Uuid),
    Number(String),
}

pub(super) fn classify_recipient(key: &str) -> RecipientKind {
    match key.parse::<Uuid>() {
        Ok(uuid) => RecipientKind::Aci(uuid),
        Err(_) => RecipientKind::Number(key.to_string()),
    }
}

/// Long-lived command loop, spawned on the supervisor's LocalSet. Loads
/// its own Manager lazily on the first send so a send-free session never
/// pays for it.
pub(super) async fn run_send_loop(
    store_file: PathBuf,
    mut commands: mpsc::UnboundedReceiver<SendCommand>,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let mut manager: Option<Manager<SqliteStore, Registered>> = None;
    while let Some(command) = commands.recv().await {
        let Some(manager) = ensure_manager(&mut manager, &store_file, &command, &event_tx).await
        else {
            continue;
        };
        match command {
            SendCommand::Message {
                token,
                recipient,
                body,
                timestamp_ms,
                attachment,
                rich,
            } => {
                // Per-send Manager clone: sends are independent tasks, and
                // one stuck 30s timeout must not serialize the rest.
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                let message = Outgoing {
                    body,
                    timestamp_ms,
                    attachment,
                    rich,
                };
                tokio::task::spawn_local(send_one(manager, token, recipient, message, event_tx));
            }
            SendCommand::GroupMessage {
                token,
                group_id,
                body,
                timestamp_ms,
                attachment,
                rich,
            } => {
                // Per-send Manager clone: same isolation as 1:1 - one
                // stuck 30s timeout must not serialize the rest.
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                let message = Outgoing {
                    body,
                    timestamp_ms,
                    attachment,
                    rich,
                };
                tokio::task::spawn_local(send_group_one(
                    manager, token, group_id, message, event_tx,
                ));
            }
            SendCommand::ResolveUsername { username } => {
                resolve_username(manager, &username, &event_tx).await;
            }
            SendCommand::Reaction(reaction) => {
                // Same per-send isolation as messages.
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_reaction(manager, reaction, event_tx));
            }
        }
    }
}

/// Load the send-side Manager on first use; on failure, fail the command
/// honestly (a Message gets its SendFailed, a lookup gets an unregistered
/// answer) instead of wedging.
async fn ensure_manager<'a>(
    slot: &'a mut Option<Manager<SqliteStore, Registered>>,
    store_file: &Path,
    command: &SendCommand,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) -> Option<&'a mut Manager<SqliteStore, Registered>> {
    if slot.is_none() {
        match load_manager(store_file).await {
            Ok(manager) => *slot = Some(manager),
            Err(e) => {
                debug_log::logf(format_args!("native send: manager load failed: {e}"));
                match command {
                    SendCommand::Message { token, .. }
                    | SendCommand::GroupMessage { token, .. } => {
                        emit(
                            event_tx,
                            SignalEvent::SendFailed {
                                token: token.clone(),
                            },
                        );
                    }
                    SendCommand::ResolveUsername { .. } => {
                        emit(
                            event_tx,
                            SignalEvent::Error(format!("Username lookup failed: {e}")),
                        );
                    }
                    SendCommand::Reaction(_) => {
                        emit(
                            event_tx,
                            SignalEvent::Error(format!("Reaction not sent: {e}")),
                        );
                    }
                }
                return None;
            }
        }
    }
    slot.as_mut()
}

pub(super) async fn load_manager(
    store_file: &Path,
) -> anyhow::Result<Manager<SqliteStore, Registered>> {
    // Already held via supervisor::spawn; kept so no store open bypasses
    // the single-instance guard (#685).
    super::store::lock_store(store_file)?;
    let path = store_file
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("native store path is not valid UTF-8"))?;
    let store = SqliteStore::open(path, OnNewIdentity::Trust).await?;
    Ok(Manager::load_registered(store).await?)
}

/// Upload spec for an outgoing file. The basename passes the shared
/// sanitizer (paste temp files and user paths are trusted less than they
/// look; parity with the receive side costs nothing).
pub(super) fn attachment_spec(path: &Path, len: usize) -> AttachmentSpec {
    let content_type = crate::signal::parse::helpers::ext_to_mime(path);
    let base = path.file_name().and_then(|n| n.to_str());
    let file_name = Some(crate::signal::parse::helpers::sanitize_attachment_name(
        base,
        "outgoing",
        &content_type,
    ));
    AttachmentSpec {
        content_type,
        length: len,
        file_name,
        preview: None,
        voice_note: None,
        borderless: None,
        width: None,
        height: None,
        caption: None,
        blur_hash: None,
    }
}

/// Read + upload one attachment with the KTD-4 timeout; errors surface
/// as strings so the caller fails the send honestly.
async fn prepare_attachment(
    manager: &Manager<SqliteStore, Registered>,
    path: &Path,
) -> Result<proto::AttachmentPointer, String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let spec = attachment_spec(path, bytes.len());
    let uploads = tokio::time::timeout(
        SEND_TIMEOUT,
        manager.upload_attachments(vec![(spec, bytes)]),
    )
    .await
    .map_err(|_| "attachment upload timed out".to_string())?
    .map_err(|e| e.to_string())?;
    uploads
        .into_iter()
        .next()
        .ok_or_else(|| "upload returned no pointer".to_string())?
        .map_err(|e| e.to_string())
}

/// The message half of a send command, carried into its task.
struct Outgoing {
    body: String,
    timestamp_ms: u64,
    attachment: Option<PathBuf>,
    rich: RichBody,
}

/// Resolve a [`RichBody`]'s conversation keys to ACIs (the same lookup the
/// recipient goes through) and upload its preview thumbnail, then build
/// the wire fields. Never fails the send: an unresolvable key drops only
/// its own range or the quote, and a failed thumbnail upload drops only the
/// image (the preview keeps its text).
async fn wire_rich(manager: &Manager<SqliteStore, Registered>, rich: &RichBody) -> WireRich {
    let mut acis = HashMap::new();
    for key in rich.identity_keys() {
        if let Some(aci) = resolve_aci(manager, key).await {
            acis.insert(key.to_string(), aci);
        }
    }
    let preview_image = match rich.preview_image() {
        Some(path) => match prepare_attachment(manager, path).await {
            Ok(pointer) => Some(pointer),
            Err(e) => {
                debug_log::logf(format_args!(
                    "native send: preview image dropped, upload failed: {e}"
                ));
                None
            }
        },
        None => None,
    };
    outgoing::resolve_rich(rich, |key| acis.get(key).copied(), preview_image)
}

/// Upload the optional attachment; `Err` fails the send honestly.
async fn attachment_pointers(
    manager: &Manager<SqliteStore, Registered>,
    attachment: Option<&Path>,
) -> Result<Vec<proto::AttachmentPointer>, String> {
    match attachment {
        Some(path) => Ok(vec![prepare_attachment(manager, path).await?]),
        None => Ok(Vec::new()),
    }
}

/// One send, one task: resolve → send with the KTD-4 timeout contract.
async fn send_one(
    mut manager: Manager<SqliteStore, Registered>,
    token: SendToken,
    recipient_key: String,
    outgoing: Outgoing,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let Some(recipient) = resolve_recipient(&manager, &recipient_key).await else {
        debug_log::logf(format_args!(
            "native send: no wire identity for {}",
            debug_log::mask_phone(&recipient_key)
        ));
        emit(&event_tx, SignalEvent::SendFailed { token });
        return;
    };
    let attachments = match attachment_pointers(&manager, outgoing.attachment.as_deref()).await {
        Ok(pointers) => pointers,
        Err(e) => {
            debug_log::logf(format_args!("native send: attachment failed: {e}"));
            emit(&event_tx, SignalEvent::SendFailed { token });
            return;
        }
    };
    let rich = wire_rich(&manager, &outgoing.rich).await;
    let timestamp_ms = outgoing.timestamp_ms;
    let message = outgoing::data_message(outgoing.body, timestamp_ms, attachments, rich);

    drive_send(
        manager.send_message(recipient, message, timestamp_ms),
        token,
        timestamp_ms,
        event_tx,
    )
    .await;
}

/// KTD-4 driving shared by 1:1 and group sends: `Ok` -> `SendTimestamp`,
/// `Err` or 30s timeout -> `SendFailed` - and a timed-out future keeps
/// driving so a late `Ok` still upgrades Failed -> Sent exactly once via
/// the dedicated status route (#486).
async fn drive_send<F, E>(
    send: F,
    token: SendToken,
    timestamp_ms: u64,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) where
    F: std::future::Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
    tokio::pin!(send);
    tokio::select! {
        result = &mut send => match result {
            // Spike finding (#639 question 2): Ok means server-accepted;
            // the local timestamp IS the wire timestamp, so the #480
            // rewrite dance no-ops.
            Ok(()) => emit(&event_tx, SignalEvent::SendTimestamp {
                token,
                server_ts: timestamp_ms as i64,
            }),
            Err(e) => {
                debug_log::logf(format_args!("native send failed: {e}"));
                emit(&event_tx, SignalEvent::SendFailed { token });
            }
        },
        _ = tokio::time::sleep(SEND_TIMEOUT) => {
            // KTD-4: report the timeout, but keep driving the future - a
            // late Ok upgrades Failed → Sent exactly once via the
            // dedicated status route (#486).
            emit(&event_tx, SignalEvent::SendFailed { token: token.clone() });
            match send.await {
                Ok(()) => emit(&event_tx, SignalEvent::SendTimestamp {
                    token,
                    server_ts: timestamp_ms as i64,
                }),
                Err(e) => debug_log::logf(format_args!(
                    "native send failed after timeout: {e}"
                )),
            }
        }
    }
}

/// Match a canonical base64 group id back to its master key, paired with
/// the stored revision the caller needs for `group_v2`. Pure so it
/// unit-tests without a store; derivation is deterministic.
pub(super) fn find_group(
    groups: impl IntoIterator<Item = (GroupMasterKeyBytes, u32)>,
    group_id: &str,
) -> Option<(GroupMasterKeyBytes, u32)> {
    groups.into_iter().find(|(master_key, _)| {
        super::receive::derive_group_id(master_key).as_deref() == Some(group_id)
    })
}

async fn resolve_group(
    manager: &Manager<SqliteStore, Registered>,
    group_id: &str,
) -> Option<(GroupMasterKeyBytes, u32)> {
    let groups = match manager.store().groups().await {
        Ok(groups) => groups,
        Err(e) => {
            debug_log::logf(format_args!("native group send: groups read failed: {e}"));
            return None;
        }
    };
    find_group(
        groups
            .flatten()
            .map(|(master_key, group)| (master_key, group.revision)),
        group_id,
    )
}

/// Outgoing group DataMessage: the shared builder plus the group context.
/// presage's send_message_to_group fans the content body out to members
/// as-is, so the group_v2 context must be set here or recipients render
/// the message as a 1:1 (final-review finding, #643).
fn group_data_message(
    body: String,
    timestamp_ms: u64,
    master_key: &GroupMasterKeyBytes,
    revision: u32,
    attachments: Vec<proto::AttachmentPointer>,
    rich: WireRich,
) -> DataMessage {
    outgoing::with_group_context(
        outgoing::data_message(body, timestamp_ms, attachments, rich),
        master_key,
        revision,
    )
}

/// One group send, one task: resolve the master key and revision, then
/// the same KTD-4 contract as 1:1.
async fn send_group_one(
    mut manager: Manager<SqliteStore, Registered>,
    token: SendToken,
    group_id: String,
    outgoing: Outgoing,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let Some((master_key, revision)) = resolve_group(&manager, &group_id).await else {
        debug_log::logf(format_args!(
            "native group send: no master key for group {group_id}"
        ));
        emit(&event_tx, SignalEvent::SendFailed { token });
        return;
    };
    let attachments = match attachment_pointers(&manager, outgoing.attachment.as_deref()).await {
        Ok(pointers) => pointers,
        Err(e) => {
            debug_log::logf(format_args!("native group send: attachment failed: {e}"));
            emit(&event_tx, SignalEvent::SendFailed { token });
            return;
        }
    };
    let rich = wire_rich(&manager, &outgoing.rich).await;
    let timestamp_ms = outgoing.timestamp_ms;
    let message = group_data_message(
        outgoing.body,
        timestamp_ms,
        &master_key,
        revision,
        attachments,
        rich,
    );
    drive_send(
        manager.send_message_to_group(&master_key, message, timestamp_ms),
        token,
        timestamp_ms,
        event_tx,
    )
    .await;
}

/// One reaction, one task (U15). Mirrors signal-cli's fire-and-forget
/// `sendReaction`: the app already applied the reaction locally and in the
/// DB before dispatch, nothing is rolled back, and a failure surfaces only
/// as an `Error` event (status bar), like signal-cli's RPC error path.
async fn send_reaction(
    mut manager: Manager<SqliteStore, Registered>,
    reaction: OutgoingReaction,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let Some(target_aci) = resolve_aci(&manager, &reaction.target_author).await else {
        debug_log::logf(format_args!(
            "native reaction: no ACI for target author {}",
            debug_log::mask_phone(&reaction.target_author)
        ));
        reaction_failed(&event_tx, "no Signal identity for the message's author");
        return;
    };
    let message = outgoing::reaction_message(
        &reaction.emoji,
        reaction.remove,
        target_aci,
        reaction.target_timestamp,
        reaction.timestamp_ms,
    );
    let ts = reaction.timestamp_ms;
    if reaction.is_group {
        let Some((master_key, revision)) = resolve_group(&manager, &reaction.conv_id).await else {
            debug_log::logf(format_args!(
                "native reaction: no master key for group {}",
                debug_log::mask_phone(&reaction.conv_id)
            ));
            reaction_failed(&event_tx, "group not found");
            return;
        };
        let message = outgoing::with_group_context(message, &master_key, revision);
        drive_reaction(
            manager.send_message_to_group(&master_key, message, ts),
            &event_tx,
        )
        .await;
    } else {
        let Some(recipient) = resolve_recipient(&manager, &reaction.conv_id).await else {
            debug_log::logf(format_args!(
                "native reaction: no wire identity for {}",
                debug_log::mask_phone(&reaction.conv_id)
            ));
            reaction_failed(&event_tx, "no Signal identity for this conversation");
            return;
        };
        drive_reaction(manager.send_message(recipient, message, ts), &event_tx).await;
    }
}

fn reaction_failed(event_tx: &mpsc::UnboundedSender<EngineEvent>, why: &str) {
    emit(
        event_tx,
        SignalEvent::Error(format!("Reaction not sent: {why}")),
    );
}

/// Drive a reaction send with the KTD-4 timeout. Success is silent (no
/// token to confirm); `Err` reports in the status bar; a timeout reports
/// that delivery is unconfirmed and keeps driving, logging the late result.
async fn drive_reaction<F, E>(send: F, event_tx: &mpsc::UnboundedSender<EngineEvent>)
where
    F: std::future::Future<Output = Result<(), E>>,
    E: std::fmt::Display,
{
    tokio::pin!(send);
    tokio::select! {
        result = &mut send => match result {
            Ok(()) => debug_log::logf(format_args!("native reaction sent")),
            Err(e) => {
                debug_log::logf(format_args!("native reaction failed: {e}"));
                reaction_failed(event_tx, &e.to_string());
            }
        },
        _ = tokio::time::sleep(SEND_TIMEOUT) => {
            emit(
                event_tx,
                SignalEvent::Error(
                    "Reaction not confirmed after 30s; it may still be delivered".to_string(),
                ),
            );
            match send.await {
                Ok(()) => debug_log::logf(format_args!("native reaction sent after timeout")),
                Err(e) => debug_log::logf(format_args!(
                    "native reaction failed after timeout: {e}"
                )),
            }
        }
    }
}

/// Conversation key → wire ServiceId (reverse KTD-6): uuid keys convert
/// directly; E.164 keys resolve through the store's contact sync. An
/// unresolvable number means contact sync has not supplied it yet - the
/// send fails rather than guessing.
/// Note to Self (Tier-3 finding, #642): the account's own number never
/// appears in the synced contact list, so it must resolve from the
/// registration data before the contacts walk gets a chance to fail it.
pub(super) fn own_aci_for_number(number: &str, own_e164: &str, own_aci: Uuid) -> Option<Uuid> {
    (number == own_e164).then_some(own_aci)
}

async fn resolve_recipient(
    manager: &Manager<SqliteStore, Registered>,
    key: &str,
) -> Option<ServiceId> {
    resolve_aci(manager, key)
        .await
        .map(|uuid| Aci::from(uuid).into())
}

/// Conversation key → ACI: the lookup behind both recipients and the
/// identities inside a rich body (mention targets, quote authors, U15).
async fn resolve_aci(manager: &Manager<SqliteStore, Registered>, key: &str) -> Option<Uuid> {
    match classify_recipient(key) {
        RecipientKind::Aci(uuid) => Some(uuid),
        RecipientKind::Number(number) => {
            let data = manager.registration_data();
            let own_e164 = data
                .phone_number
                .format()
                .mode(phonenumber::Mode::E164)
                .to_string();
            if let Some(own) = own_aci_for_number(&number, &own_e164, data.service_ids.aci) {
                return Some(own);
            }
            let contacts = match manager.store().contacts().await {
                Ok(contacts) => contacts,
                Err(e) => {
                    debug_log::logf(format_args!("native send: contacts read failed: {e}"));
                    return None;
                }
            };
            for contact in contacts.flatten() {
                if super::supervisor::contact_e164(&contact).as_deref() == Some(number.as_str()) {
                    return Some(contact.uuid);
                }
            }
            None
        }
    }
}

/// `/join @handle` resolution (#612): the native twin of signal-cli's
/// getUserStatus round-trip, answered from `lookup_username`. The reply
/// mirrors signal-cli's `u:`-prefixed recipient echo so
/// `handle_user_status_list` matches it unchanged.
async fn resolve_username(
    manager: &mut Manager<SqliteStore, Registered>,
    username: &str,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) {
    let status = match manager.lookup_username(username).await {
        Ok(found) => UserStatus {
            recipient: format!("u:{username}"),
            username: Some(username.to_string()),
            uuid: found.map(|aci| aci.service_id_string()),
            registered: found.is_some(),
        },
        Err(e) => {
            emit(
                event_tx,
                SignalEvent::Error(format!("Username lookup failed: {e}")),
            );
            return;
        }
    };
    emit(event_tx, SignalEvent::UserStatusList(vec![status]));
}

fn emit(event_tx: &mpsc::UnboundedSender<EngineEvent>, event: SignalEvent) {
    let _ = event_tx.send(EngineEvent {
        journal_id: None,
        event,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Note to Self (Tier-3 finding, #642): the account's own number never
    /// appears in the synced contact list, so the contacts walk alone fails
    /// every send-to-self. The own-number check must answer first.
    #[test]
    fn own_number_resolves_to_own_aci_without_contacts() {
        let own_aci: Uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap();
        assert_eq!(
            own_aci_for_number("+15551234567", "+15551234567", own_aci),
            Some(own_aci)
        );
    }

    #[test]
    fn other_numbers_fall_through_to_the_contacts_walk() {
        let own_aci: Uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap();
        assert_eq!(
            own_aci_for_number("+15559999999", "+15551234567", own_aci),
            None
        );
    }

    #[test]
    fn uuid_keys_classify_as_aci() {
        let uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        assert_eq!(
            classify_recipient(uuid),
            RecipientKind::Aci(uuid.parse().unwrap())
        );
    }

    #[test]
    fn e164_keys_classify_as_number() {
        assert_eq!(
            classify_recipient("+15551234567"),
            RecipientKind::Number("+15551234567".into())
        );
    }

    #[test]
    fn group_ids_and_garbage_fall_through_as_numbers() {
        // A base64 group id is not a uuid; classification never panics on
        // arbitrary keys (the dispatch layer gates groups before this).
        assert!(matches!(
            classify_recipient("Z3JvdXBpZGdyb3VwaWRncm91cGlkZ3JvdXBpZA=="),
            RecipientKind::Number(_)
        ));
    }

    /// The base64 group id -> master key mapping is a search, not an
    /// inverse: derivation is one-way, so the engine walks the store's
    /// groups and matches on the derived id (#643 U13). The matched
    /// revision comes back alongside the key.
    #[test]
    fn group_master_key_found_by_derived_id() {
        let target: GroupMasterKeyBytes = [7u8; 32];
        let decoy: GroupMasterKeyBytes = [9u8; 32];
        let id = super::super::receive::derive_group_id(&target).unwrap();
        assert_eq!(
            find_group([(decoy, 1), (target, 42)], &id),
            Some((target, 42))
        );
    }

    #[test]
    fn unknown_group_id_resolves_no_master_key() {
        let known: GroupMasterKeyBytes = [7u8; 32];
        assert_eq!(find_group([(known, 1)], "bm90LWEta25vd24taWQ="), None);
    }

    #[test]
    fn attachment_spec_derives_type_and_sanitized_name() {
        let spec = attachment_spec(
            std::path::Path::new("/tmp/pics/../holiday photo.JPG"),
            12345,
        );
        assert_eq!(spec.content_type, "image/jpeg");
        assert_eq!(spec.length, 12345);
        let name = spec.file_name.expect("file name set");
        assert!(!name.contains('/') && !name.contains(".."));
        assert!(name.contains("holiday"));
    }

    /// Final-review finding (#643): presage fans the content body out
    /// as-is, so an outgoing group message without group_v2 renders as a
    /// 1:1 on members' devices.
    #[test]
    fn group_data_message_carries_group_context() {
        let mk: GroupMasterKeyBytes = [7u8; 32];
        let dm = group_data_message(
            "hi".to_string(),
            1_700_000_000_000,
            &mk,
            42,
            Vec::new(),
            WireRich::default(),
        );
        let ctx = dm.group_v2.expect("group_v2 must be set");
        assert_eq!(ctx.master_key.as_deref(), Some(&mk[..]));
        assert_eq!(ctx.revision, Some(42));
        assert_eq!(dm.body.as_deref(), Some("hi"));
        assert_eq!(dm.timestamp, Some(1_700_000_000_000));
        assert!(dm.attachments.is_empty());
    }

    /// U14: an uploaded pointer must ride the group DataMessage itself -
    /// presage fans the body out as-is, so anything not on the message is
    /// silently dropped.
    #[test]
    fn group_data_message_carries_attachment_pointers() {
        let mk: GroupMasterKeyBytes = [7u8; 32];
        let pointer = proto::AttachmentPointer {
            content_type: Some("image/png".to_string()),
            ..Default::default()
        };
        let dm = group_data_message(
            "caption".to_string(),
            1_700_000_000_000,
            &mk,
            42,
            vec![pointer.clone()],
            WireRich::default(),
        );
        assert_eq!(dm.attachments, vec![pointer]);
    }

    /// U15 reactions are fire-and-forget like signal-cli's sendReaction:
    /// success emits nothing (no token, so no Sent/Failed status flips).
    #[tokio::test]
    async fn reaction_success_is_silent() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        drive_reaction(async { Ok::<(), String>(()) }, &tx).await;
        assert!(rx.try_recv().is_err(), "no event for a delivered reaction");
    }

    /// A failed reaction reports in the status bar (signal-cli's RPC-error
    /// path also lands as an Error event) and never as SendFailed.
    #[tokio::test]
    async fn reaction_failure_reports_an_error_not_a_send_failure() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        drive_reaction(async { Err::<(), String>("rate limited".into()) }, &tx).await;
        let event = rx.try_recv().expect("failure reported").event;
        assert!(
            matches!(&event, SignalEvent::Error(msg) if msg == "Reaction not sent: rate limited"),
            "got {event:?}"
        );
        assert!(rx.try_recv().is_err(), "exactly one event");
    }

    /// U15: mentions, styles, quote and preview ride group sends too - the
    /// group builder layers group_v2 over the shared one, it does not
    /// replace it.
    #[test]
    fn group_data_message_carries_rich_fields() {
        let mk: GroupMasterKeyBytes = [7u8; 32];
        let rich = WireRich {
            body_ranges: vec![proto::BodyRange {
                start: Some(0),
                length: Some(1),
                associated_value: Some(proto::body_range::AssociatedValue::MentionAci(
                    "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".to_string(),
                )),
            }],
            quote: Some(proto::data_message::Quote {
                id: Some(5),
                ..Default::default()
            }),
            preview: vec![proto::Preview {
                url: Some("https://example.com".to_string()),
                ..Default::default()
            }],
        };
        let dm = group_data_message(
            "\u{FFFC} hi".to_string(),
            1_700_000_000_000,
            &mk,
            42,
            Vec::new(),
            rich.clone(),
        );
        assert_eq!(dm.body_ranges, rich.body_ranges);
        assert_eq!(dm.quote, rich.quote);
        assert_eq!(dm.preview, rich.preview);
        assert!(dm.group_v2.is_some());
    }
}
