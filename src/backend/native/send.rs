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
//! `Ok` means server-accepted), `SentPartly` if a group message missed
//! someone ([`delivery`], #1008), `Err` or a 30s timeout synthesizes
//! `SendFailed` - and a timed-out future is deliberately NOT dropped: a
//! late `Ok` still emits `SendTimestamp`, which upgrades the message
//! Failed → Sent through the dedicated status route (the #486 lesson).
//!
//! U16 adds the silent sends: typing indicators (serialized through one
//! queue so a STOP never overtakes its START) and read receipts. None is
//! tracked; the outcome only reaches the debug log (`drive_silent`).
//! Delivery receipts are not sent from here: presage sends them itself
//! from its receive loop (#777). U16 PR B adds the
//! 1:1 disappearing-timer change (fire-and-forget like reactions, failures
//! reported) and stamps edits with the thread's stored timer, which
//! presage leaves off EditMessages.
//!
//! Pins, unpins, votes and poll ends (#999) show before they are sent, so
//! each is answered with one `RequestFinished`, which undoes it if it failed.

use std::collections::HashMap;
use std::future::ready;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::FutureExt as _;
use presage::libsignal_service::content::{ContentBody, DataMessage};
use presage::libsignal_service::prelude::{Uuid, phonenumber};
use presage::libsignal_service::proto;
use presage::libsignal_service::protocol::{Aci, ServiceId};
use presage::libsignal_service::sender::AttachmentSpec;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;
use presage::store::{ContentsStore, Thread};
use presage_store_sqlite::SqliteStore;
use tokio::sync::mpsc;

use crate::debug_log;
use crate::signal::types::{SendFailure, SendToken, SignalEvent, UserStatus};

use super::delivery::{self, Missed, to_anyone};
#[cfg(not(test))]
use super::delivery::{Results, SendError};
use super::group_admin;
use super::guarded_store::{self, Engine, Sending, Use};
use super::identities::{Held, Identities};
use super::outgoing::{self, Action, Poll, RichBody, WireRich};
use super::own_profile;
use super::supervisor::EngineEvent;

/// KTD-4: native has no eventually-answering RPC peer; a hung websocket
/// must not leave messages in Sending forever.
pub(super) const SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// What a `/verify` that failed says.
pub(super) fn not_listed(why: &str) -> String {
    format!("Identities not loaded: {why}")
}

/// Where messages leave siggy. Test builds have their own ([`fake_wire`]), so
/// that no test can reach Signal, whatever it breaks.
#[cfg(not(test))]
pub(super) mod wire {
    use presage::manager::{GroupEdit, Untold};

    use super::*;

    pub(in super::super) use presage::manager::GroupUpdate;

    pub(in super::super) fn is_stored(update: &GroupUpdate) -> bool {
        update.is_stored()
    }

    fn why(error: presage::Error<presage_store_sqlite::SqliteStoreError>) -> String {
        match error {
            // Without "group not changed", which the answer says already.
            presage::Error::GroupChange(why) => why.to_string(),
            error => error.to_string(),
        }
    }

    pub(in super::super) async fn create_group(
        manager: Engine,
        name: String,
    ) -> Result<GroupUpdate, String> {
        manager.create_group(&name).await.map_err(why)
    }

    pub(in super::super) async fn change_group(
        manager: Engine,
        group: GroupMasterKeyBytes,
        edit: GroupEdit,
    ) -> Result<Option<GroupUpdate>, String> {
        manager.change_group(group, edit).await.map_err(why)
    }

    pub(in super::super) async fn announce(mut manager: Engine, update: GroupUpdate) -> Untold {
        manager.announce_group_update(update).await
    }

    pub(super) async fn person(
        manager: &mut Engine,
        to: ServiceId,
        message: ContentBody,
        timestamp_ms: u64,
    ) -> Result<(), SendError> {
        let sent = manager.send_message(to, message, timestamp_ms).await;
        sent.map(drop)
    }

    pub(super) async fn group(
        manager: &mut Engine,
        to: &GroupMasterKeyBytes,
        message: ContentBody,
        timestamp_ms: u64,
    ) -> Result<Results<()>, SendError> {
        let sent = manager.send_message_to_group_with_results(to, message, timestamp_ms);
        let (_, results) = sent.await?;
        let results = results.into_iter();
        Ok(results.map(|(id, sent)| (id, sent.map(drop))).collect())
    }

    pub(super) async fn upload(
        manager: &Engine,
        file: (AttachmentSpec, Vec<u8>),
    ) -> Result<proto::AttachmentPointer, String> {
        let uploads = manager.upload_attachments(vec![file]).await;
        let first = uploads.map_err(|e| e.to_string())?.into_iter().next();
        first
            .ok_or_else(|| "upload returned no pointer".to_string())?
            .map_err(|e| e.to_string())
    }
}
#[cfg(test)]
pub(super) use super::fake_wire as wire;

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
    /// Edit of an own message, 1:1 or group (U15).
    Edit(OutgoingEdit),
    /// Remote delete ("delete for everyone") of an own message (U15).
    RemoteDelete(OutgoingDelete),
    /// Pin, unpin, vote or end of a poll, 1:1 or group (#999).
    Action(OutgoingAction),
    /// New poll, 1:1 or group (#999).
    PollCreate(OutgoingPoll),
    /// Typing START/STOP, 1:1 or group (U16). Sent one at a time through
    /// the typing queue so a STOP never overtakes its START.
    Typing(OutgoingTyping),
    /// Read receipt for one sender's messages (U16), queued by the app only
    /// when `send_read_receipts` is on.
    ReadReceipt {
        /// The messages' author: conversation key (E.164 or ACI uuid).
        sender: String,
        /// Wire timestamps of the messages read.
        timestamps: Vec<u64>,
        /// Wire timestamp of the receipt itself, uniqueness-adjusted.
        timestamp_ms: u64,
    },
    /// Read sync to our own devices (#861): which messages were read here,
    /// so the phone clears them too. Queued by the app whatever
    /// `send_read_receipts` says (it goes to us, not to the contacts).
    ReadSync {
        /// `(author, timestamp)` per message read: the author as a
        /// conversation key (E.164 or ACI uuid), the message's wire
        /// timestamp.
        messages: Vec<(String, u64)>,
        /// Wire timestamp of the sync itself, uniqueness-adjusted.
        timestamp_ms: u64,
    },
    /// 1:1 disappearing-message timer change (U16). A group's is a
    /// [`ChangeGroup`](Self::ChangeGroup).
    ExpirationTimer(OutgoingTimer),
    /// Accept or delete a message request (U16 PR C): a sync message to our
    /// own devices so the phone mirrors the choice.
    MessageRequestResponse(OutgoingRequestResponse),
    /// Everyone's identity key and trust (#999), with the safety numbers of
    /// `people` (conversation keys), who are on the screen. Answered by one
    /// `IdentityList` or `Error`.
    ListIdentities {
        people: Vec<String>,
    },
    /// The user compared `safety_number` with `recipient` (conversation key):
    /// their key is verified, on this device (#999). Sends nothing. Answered
    /// by one `RequestFinished`.
    TrustIdentity {
        token: SendToken,
        recipient: String,
        safety_number: String,
    },
    /// Send to `people` without comparing (#1012): each by conversation key,
    /// with the key that was shown. Sends nothing. Answered by one
    /// `RequestFinished`.
    SendAnyway {
        token: SendToken,
        people: Vec<(String, String)>,
    },
    /// Our own profile (#999). Answered by one `OwnProfile`, or by a
    /// `RequestFinished` with the error.
    LoadProfile {
        token: SendToken,
    },
    /// Change the about text and emoji in our own profile (#999). Answered by
    /// one `RequestFinished`.
    UpdateAbout {
        token: SendToken,
        change: own_profile::AboutChange,
    },
    /// Create or change a group (#999). Answered by one `RequestFinished`
    /// when the server has decided, and maybe a `Notice` after it.
    ChangeGroup {
        token: SendToken,
        change: group_admin::GroupChange,
    },
}

impl SendCommand {
    /// Something the user did whose success no event reports, or that goes on
    /// after it is reported.
    fn is_silent_action(&self) -> bool {
        matches!(
            self,
            Self::UpdateAbout { .. }
                | Self::ChangeGroup { .. }
                | Self::Reaction(_)
                | Self::RemoteDelete(_)
                | Self::ExpirationTimer(_)
                | Self::MessageRequestResponse(_)
        )
    }
}

/// How many silent actions aren't done yet, so that siggy doesn't end before
/// they are (#1042). Shared by the adapter, which counts them as it queues
/// them, and the send loop.
#[derive(Clone, Default)]
pub struct SilentActions(Arc<AtomicUsize>);

impl SilentActions {
    pub fn are_on_their_way(&self) -> bool {
        self.0.load(Ordering::SeqCst) > 0
    }

    pub(super) fn count(&self, command: &SendCommand) {
        if command.is_silent_action() {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Lives as long as the engine works on `command`.
    fn work_on(&self, command: &SendCommand) -> Option<SilentAction> {
        command
            .is_silent_action()
            .then(|| SilentAction(self.0.clone()))
    }
}

/// Held by whatever carries out a silent action, until that ends. What it
/// reports is queued before.
pub(super) struct SilentAction(Arc<AtomicUsize>);

impl Drop for SilentAction {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The responses siggy offers to a message request: the two signal-cli's
/// `sendMessageRequestResponse --type` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestResponse {
    Accept,
    Delete,
}

impl RequestResponse {
    /// The app's `response_type` string (`"accept"` / `"delete"`).
    pub fn parse(response_type: &str) -> Option<Self> {
        match response_type {
            "accept" => Some(Self::Accept),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    fn wire(self) -> proto::sync_message::message_request_response::Type {
        use proto::sync_message::message_request_response::Type;
        match self {
            Self::Accept => Type::Accept,
            Self::Delete => Type::Delete,
        }
    }
}

/// One outgoing message-request response (U16 PR C). Fire-and-forget like
/// signal-cli's `sendMessageRequestResponse`: the app already accepted or
/// deleted the conversation locally, nothing is rolled back, and a failure
/// only reaches the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingRequestResponse {
    /// The requesting peer's conversation key (E.164 or ACI uuid), or with
    /// `is_group` the base64 group id.
    pub recipient: String,
    pub is_group: bool,
    pub response: RequestResponse,
    /// Wire timestamp, already uniqueness-adjusted by the adapter.
    pub timestamp_ms: u64,
}

/// One outgoing 1:1 timer change (U16). Fire-and-forget like signal-cli's
/// `updateContact --expiration`: the app already set the local timer and
/// the DB, nothing is rolled back, and a failure only reaches the status
/// bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingTimer {
    /// Conversation key (E.164 or ACI uuid).
    pub recipient: String,
    /// New timer in seconds; 0 turns disappearing messages off.
    pub seconds: u32,
    /// Wire timestamp, already uniqueness-adjusted by the adapter.
    pub timestamp_ms: u64,
}

/// One outgoing typing indicator (U16). Fire-and-forget and silent:
/// success and failure only reach the debug log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingTyping {
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub conv_id: String,
    pub is_group: bool,
    /// STOPPED rather than STARTED.
    pub stop: bool,
    /// Wire timestamp, already uniqueness-adjusted by the adapter.
    pub timestamp_ms: u64,
}

/// One outgoing edit as the adapter hands it to the engine (U15). Tracked
/// by its wire-timestamp token exactly like signal-cli tracks the edit's
/// `send` RPC id (same `pending.sends` entry, same KTD-4 SendTimestamp /
/// SendFailed / late-Ok contract as messages).
#[derive(Debug, Clone)]
pub struct OutgoingEdit {
    pub token: SendToken,
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub recipient: String,
    pub is_group: bool,
    /// Wire timestamp of the message being edited: its latest revision's
    /// (#915).
    pub target_timestamp: u64,
    /// Replacement body (composer wire form: mention placeholders, markup
    /// stripped).
    pub body: String,
    /// Mentions, styles and the original quote; edits carry no preview.
    pub rich: RichBody,
    /// Wire timestamp of the edit itself, already uniqueness-adjusted.
    pub timestamp_ms: u64,
}

/// One outgoing remote delete (U15). Fire-and-forget like signal-cli's
/// `remoteDelete`: no send token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingDelete {
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub recipient: String,
    pub is_group: bool,
    /// Wire timestamp of the message to delete.
    pub target_timestamp: u64,
    /// Wire timestamp of the delete itself, already uniqueness-adjusted.
    pub timestamp_ms: u64,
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
    /// Our reaction from before, for when this one is held.
    pub previous: Option<String>,
    /// Wire timestamp, already uniqueness-adjusted by the adapter (KTD-4).
    pub timestamp_ms: u64,
}

/// One pin, unpin, vote or end of a poll (#999). It shows here already, and
/// `token` names what undoes it (`PendingState::undos`), so every path must
/// end in one `RequestFinished`.
#[derive(Debug, Clone)]
pub struct OutgoingAction {
    pub token: SendToken,
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub conv_id: String,
    pub is_group: bool,
    pub action: Action,
    /// Does it again, for when it goes out after it was undone.
    pub again: Box<SignalEvent>,
    /// Wire timestamp, already uniqueness-adjusted by the adapter.
    pub timestamp_ms: u64,
}

/// One new poll (#999), tracked by its token like a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingPoll {
    pub token: SendToken,
    /// Conversation key (E.164 or ACI uuid), or with `is_group` the base64
    /// group id.
    pub recipient: String,
    pub is_group: bool,
    pub poll: Poll,
    /// Wire timestamp, already uniqueness-adjusted by the adapter.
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
    identities: Arc<Identities>,
    silent: SilentActions,
) {
    let mut manager: Option<Engine> = None;
    // Started with the first typing command (it needs the Manager).
    let mut typing_queue: Option<mpsc::UnboundedSender<OutgoingTyping>> = None;
    let group_turn = group_admin::Turn::default();
    while let Some(command) = commands.recv().await {
        let on_its_way = silent.work_on(&command);
        let Some(manager) =
            ensure_manager(&mut manager, &store_file, &identities, &command, &event_tx).await
        else {
            continue;
        };
        // Our phone may have changed our profile key: the manager that
        // receives has taken and saved it (`own_key_tests`).
        if let Err(e) = manager.reload_profile_key().await {
            debug_log::logf(format_args!("native send: profile key read failed: {e}"));
        }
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
                // Its own task: a lookup that hangs must not keep the
                // requests behind it from being answered.
                let mut manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(async move {
                    resolve_username(&mut manager, &username, &event_tx).await;
                });
            }
            SendCommand::Reaction(reaction) => {
                // Same per-send isolation as messages.
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_reaction(manager, reaction, event_tx, on_its_way));
            }
            SendCommand::Edit(edit) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_edit(manager, edit, event_tx));
            }
            SendCommand::RemoteDelete(delete) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_delete(manager, delete, event_tx, on_its_way));
            }
            SendCommand::Action(action) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_action(manager, action, event_tx));
            }
            SendCommand::PollCreate(poll) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_poll(manager, poll, event_tx));
            }
            SendCommand::Typing(typing) => {
                let queue = typing_queue.get_or_insert_with(|| {
                    let (tx, rx) = mpsc::unbounded_channel();
                    let manager = manager.clone();
                    tokio::task::spawn_local(run_typing_queue(rx, move |t| {
                        send_typing(manager.clone(), t)
                    }));
                    tx
                });
                if queue.send(typing).is_err() {
                    debug_log::logf(format_args!("native typing: queue gone"));
                }
            }
            SendCommand::ReadReceipt {
                sender,
                timestamps,
                timestamp_ms,
            } => {
                let manager = manager.clone();
                tokio::task::spawn_local(send_read_receipt(
                    manager,
                    sender,
                    timestamps,
                    timestamp_ms,
                ));
            }
            SendCommand::ReadSync {
                messages,
                timestamp_ms,
            } => {
                let manager = manager.clone();
                tokio::task::spawn_local(send_read_sync(manager, messages, timestamp_ms));
            }
            SendCommand::ExpirationTimer(timer) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_expiration_timer(
                    manager, timer, event_tx, on_its_way,
                ));
            }
            SendCommand::MessageRequestResponse(response) => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(send_request_response(
                    manager, response, event_tx, on_its_way,
                ));
            }
            SendCommand::ListIdentities { people } => {
                let (manager, identities) = (manager.clone(), identities.clone());
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(async move {
                    identities.look_at(people);
                    let own_aci = manager.registration_data().service_ids.aci;
                    let list = identities.list(manager.store(), own_aci);
                    let answer = match answered_within(list, SEND_TIMEOUT).await {
                        Ok(list) => SignalEvent::IdentityList(list),
                        Err(why) => SignalEvent::Error(not_listed(&why)),
                    };
                    emit(&event_tx, answer);
                });
            }
            SendCommand::TrustIdentity {
                token,
                recipient,
                safety_number,
            } => {
                let (manager, identities) = (manager.clone(), identities.clone());
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(async move {
                    let (store, own_aci) =
                        (manager.store(), manager.registration_data().service_ids.aci);
                    let trust = identities.trust(store, own_aci, &recipient, &safety_number);
                    let answer = answered_within(trust, SEND_TIMEOUT).await;
                    debug_log::logf(format_args!("native verification: ok={}", answer.is_ok()));
                    // Also if it failed: maybe the number has changed.
                    let list = identities.send_list(store, own_aci, &event_tx);
                    let _ = tokio::time::timeout(SEND_TIMEOUT, list).await;
                    finish_action(&event_tx, &token, answer.err());
                });
            }
            SendCommand::SendAnyway { token, people } => {
                let (manager, identities) = (manager.clone(), identities.clone());
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(async move {
                    let (store, own_aci) = (manager.store(), own_aci(&manager));
                    let accept = identities.send_anyway(store, own_aci, &people);
                    let answer = answered_within(accept, SEND_TIMEOUT).await;
                    debug_log::logf(format_args!("native send anyway: ok={}", answer.is_ok()));
                    // Also if it failed: maybe the number has changed.
                    let list = identities.send_list(store, own_aci, &event_tx);
                    let _ = tokio::time::timeout(SEND_TIMEOUT, list).await;
                    finish_action(&event_tx, &token, answer.err());
                });
            }
            SendCommand::LoadProfile { token } => {
                let manager = manager.clone();
                let event_tx = event_tx.clone();
                tokio::task::spawn_local(async move {
                    let whose = (own_aci(&manager), manager.profile_key());
                    let store = SqliteStore::clone(manager.store());
                    let fetch = move || own_profile::retrieve(manager);
                    own_profile::answer(store, whose, fetch, token, &event_tx, SEND_TIMEOUT).await;
                });
            }
            SendCommand::UpdateAbout { token, change } => {
                own_profile::start_change(manager, change, token, &event_tx, on_its_way);
            }
            SendCommand::ChangeGroup { token, change } => {
                group_admin::start(manager, change, token, &group_turn, &event_tx, on_its_way);
            }
        }
    }
}

/// Serialized typing sends (U16): one at a time, in command order, so a
/// STOP never overtakes the START before it (a per-send task would let a
/// fast STOP land first and leave the peer showing "typing"). Ends when
/// the send loop drops the sender.
pub(super) async fn run_typing_queue<F, Fut>(
    mut queue: mpsc::UnboundedReceiver<OutgoingTyping>,
    mut send: F,
) where
    F: FnMut(OutgoingTyping) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    while let Some(typing) = queue.recv().await {
        send(typing).await;
    }
}

/// One typing indicator. Silent by agreement: typing failures are
/// frequent offline and not actionable, so they only reach the debug log.
async fn send_typing(mut manager: Engine, typing: OutgoingTyping) {
    let ts = typing.timestamp_ms;
    if typing.is_group {
        let (master_key, _) = match resolve_group(&manager, &typing.conv_id).await {
            Ok(group) => group,
            Err(why) => {
                debug_log::logf(format_args!("native typing: {why}"));
                return;
            }
        };
        let Some(identifier) = outgoing::group_identifier(&typing.conv_id) else {
            debug_log::logf(format_args!("native typing: malformed group id"));
            return;
        };
        // Nobody waits for it, so it isn't worth a word.
        let to = Destination::Group(master_key);
        if check_held(&manager, &to).await.is_err() {
            return;
        }
        let message = outgoing::typing_message(typing.stop, ts, Some(identifier));
        drive_silent(
            wire::group(&mut manager, &master_key, message.into(), ts),
            "typing",
            SEND_TIMEOUT,
        )
        .await;
    } else {
        let Some(recipient) = resolve_aci(&manager, &typing.conv_id).await else {
            debug_log::logf(format_args!(
                "native typing: no wire identity for {}",
                debug_log::mask_phone(&typing.conv_id)
            ));
            return;
        };
        if typing_to_self(recipient, manager.registration_data().service_ids.aci) {
            debug_log::logf(format_args!("native typing: skipped for own account"));
            return;
        }
        let to = Destination::Person(Aci::from(recipient).into());
        if check_held(&manager, &to).await.is_err() {
            return;
        }
        let message = outgoing::typing_message(typing.stop, ts, None);
        drive_silent(
            wire::person(
                &mut manager,
                Aci::from(recipient).into(),
                message.into(),
                ts,
            ),
            "typing",
            SEND_TIMEOUT,
        )
        .await;
    }
}

/// Whether a 1:1 typing indicator would go to our own account (Note to
/// Self, keyed by own number or own ACI). Skipped: there is no other
/// recipient device for a non-sync message, so libsignal fails it with
/// "no messages were encrypted", and official clients never send it.
pub(super) fn typing_to_self(recipient: Uuid, own_aci: Uuid) -> bool {
    recipient == own_aci
}

/// One read receipt, 1:1 to the messages' author (also for group
/// messages). Failures only reach the debug log, like the signal-cli
/// adapter's handling of `sendReceipt`.
async fn send_read_receipt(
    mut manager: Engine,
    sender: String,
    timestamps: Vec<u64>,
    timestamp_ms: u64,
) {
    let Some(recipient) = resolve_recipient(&manager, &sender).await else {
        debug_log::logf(format_args!(
            "native read receipt: no wire identity for {}",
            debug_log::mask_phone(&sender)
        ));
        return;
    };
    let to = Destination::Person(recipient);
    if check_held(&manager, &to).await.is_err() {
        return;
    }
    let message = outgoing::read_receipt(timestamps);
    drive_silent(
        wire::person(&mut manager, recipient, message.into(), timestamp_ms),
        "read receipt",
        SEND_TIMEOUT,
    )
    .await;
}

/// One read sync to our own devices (#861), hand-built like the
/// message-request sync because presage leaves libsignal-service's sync
/// sender out of reach. Each author resolves to an ACI the way a receipt's
/// recipient does; one that does not resolve drops only its own entries
/// (debug log). Silent like receipts: a lost read sync only leaves the
/// phone's unread badge up.
async fn send_read_sync(mut manager: Engine, messages: Vec<(String, u64)>, timestamp_ms: u64) {
    let mut acis: HashMap<String, Option<Uuid>> = HashMap::new();
    let mut reads = Vec::with_capacity(messages.len());
    for (author, ts) in messages {
        if !acis.contains_key(&author) {
            let aci = resolve_aci(&manager, &author).await;
            if aci.is_none() {
                debug_log::logf(format_args!(
                    "native read sync: no wire identity for {}",
                    debug_log::mask_phone(&author)
                ));
            }
            acis.insert(author.clone(), aci);
        }
        if let Some(Some(aci)) = acis.get(&author) {
            reads.push((*aci, ts));
        }
    }
    if reads.is_empty() {
        return;
    }
    let own_aci = manager.registration_data().service_ids.aci;
    let sync = outgoing::read_sync(&reads, outgoing::sync_padding());
    drive_silent(
        wire::person(
            &mut manager,
            Aci::from(own_aci).into(),
            ContentBody::SynchronizeMessage(sync),
            timestamp_ms,
        ),
        "read sync",
        SEND_TIMEOUT,
    )
    .await;
}

/// Drive a silent send (typing, receipts): the outcome only reaches the
/// debug log, and a send hung past `timeout` is dropped - a stale typing
/// indicator or receipt is worth nothing, and the typing queue must not
/// wedge behind it. The success value (presage returns the sent Content)
/// is not needed.
pub(super) async fn drive_silent<F, T, E>(send: F, what: &str, timeout: Duration)
where
    F: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    match tokio::time::timeout(timeout, send).await {
        Ok(Ok(_)) => debug_log::logf(format_args!("native {what} sent")),
        Ok(Err(e)) => debug_log::logf(format_args!(
            "native {what} failed: {}",
            without_ids(&e.to_string())
        )),
        Err(_) => debug_log::logf(format_args!(
            "native {what} timed out after {}s",
            timeout.as_secs()
        )),
    }
}

/// Load the send-side Manager on first use; on failure, fail the command
/// honestly (a Message gets its SendFailed, a lookup gets an unregistered
/// answer) instead of wedging.
async fn ensure_manager<'a>(
    slot: &'a mut Option<Engine>,
    store_file: &Path,
    identities: &Arc<Identities>,
    command: &SendCommand,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) -> Option<&'a mut Engine> {
    if slot.is_none() {
        match load_manager(store_file, identities.clone()).await {
            Ok(manager) => *slot = Some(manager),
            Err(e) => {
                debug_log::logf(format_args!("native send: manager load failed: {e}"));
                match command {
                    SendCommand::Message { token, .. }
                    | SendCommand::GroupMessage { token, .. }
                    | SendCommand::Edit(OutgoingEdit { token, .. })
                    | SendCommand::PollCreate(OutgoingPoll { token, .. }) => {
                        fail_send(event_tx, token.clone(), &e.to_string());
                    }
                    SendCommand::RemoteDelete(_) => {
                        emit(
                            event_tx,
                            SignalEvent::Error(format!("Delete not sent: {e}")),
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
                    SendCommand::ExpirationTimer(_) => {
                        emit(
                            event_tx,
                            SignalEvent::Error(format!("{EXPIRATION_TIMER} not sent: {e}")),
                        );
                    }
                    SendCommand::MessageRequestResponse(_) => {
                        not_sent(event_tx, MESSAGE_REQUEST_RESPONSE, &e.to_string());
                    }
                    SendCommand::Action(OutgoingAction { token, .. }) => {
                        finish_action(event_tx, token, Some(e.to_string()));
                    }
                    // Silent sends stay silent: the debug line above is
                    // their only trace.
                    SendCommand::Typing(_)
                    | SendCommand::ReadReceipt { .. }
                    | SendCommand::ReadSync { .. } => {}
                    SendCommand::ListIdentities { .. } => {
                        let text = not_listed(&e.to_string());
                        emit(event_tx, SignalEvent::Error(text));
                    }
                    SendCommand::TrustIdentity { token, .. }
                    | SendCommand::SendAnyway { token, .. }
                    | SendCommand::ChangeGroup { token, .. }
                    | SendCommand::UpdateAbout { token, .. } => {
                        finish_action(event_tx, token, Some(e.to_string()));
                    }
                    SendCommand::LoadProfile { token } => {
                        let why = own_profile::not_loaded(&e.to_string());
                        finish_action(event_tx, token, Some(why));
                    }
                }
                return None;
            }
        }
    }
    slot.as_mut()
}

/// A manager that only sends what [`Identities`] lets it.
pub(super) async fn load_manager(
    store_file: &Path,
    identities: Arc<Identities>,
) -> anyhow::Result<Engine> {
    // Already held via supervisor::spawn; kept so no store open bypasses
    // the single-instance guard (#685).
    super::store::lock_store(store_file)?;
    guarded_store::open_engine(store_file, identities, Use::Sending).await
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
    manager: &Engine,
    path: &Path,
) -> Result<proto::AttachmentPointer, String> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let spec = attachment_spec(path, bytes.len());
    let upload = wire::upload(manager, (spec, bytes));
    let uploaded = tokio::time::timeout(SEND_TIMEOUT, upload).await;
    uploaded.unwrap_or_else(|_| Err("attachment upload timed out".to_string()))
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
async fn wire_rich(manager: &Engine, rich: &RichBody) -> WireRich {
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
    manager: &Engine,
    attachment: Option<&Path>,
) -> Result<Vec<proto::AttachmentPointer>, String> {
    match attachment {
        Some(path) => Ok(vec![prepare_attachment(manager, path).await?]),
        None => Ok(Vec::new()),
    }
}

/// One send, one task: resolve → send with the KTD-4 timeout contract.
async fn send_one(
    mut manager: Engine,
    token: SendToken,
    recipient_key: String,
    outgoing: Outgoing,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let ts = outgoing.timestamp_ms;
    let Some(recipient) = resolve_recipient(&manager, &recipient_key).await else {
        debug_log::logf(format_args!(
            "native send: no wire identity for {}",
            debug_log::mask_phone(&recipient_key)
        ));
        fail_send(&event_tx, token, NO_PERSON);
        return;
    };
    let to = Destination::Person(recipient);
    if let Err(held) = check_held(&manager, &to).await {
        drive_send(ready(Err::<(), _>(held)), token, ts, event_tx).await;
        return;
    }
    let attachments = match attachment_pointers(&manager, outgoing.attachment.as_deref()).await {
        Ok(pointers) => pointers,
        Err(e) => {
            debug_log::logf(format_args!("native send: attachment failed: {e}"));
            fail_send(&event_tx, token, &e);
            return;
        }
    };
    let rich = wire_rich(&manager, &outgoing.rich).await;
    let timestamp_ms = outgoing.timestamp_ms;
    let message = outgoing::data_message(outgoing.body, timestamp_ms, attachments, rich);

    let send = send_to(&mut manager, to, &recipient_key, message, timestamp_ms);
    drive_send(send, token, timestamp_ms, event_tx).await;
}

/// A message, edit or poll that never went out.
fn fail_send(event_tx: &mpsc::UnboundedSender<EngineEvent>, token: SendToken, why: &str) {
    let why = SendFailure {
        error: Some(why.to_string()),
        ..Default::default()
    };
    emit(event_tx, SignalEvent::SendFailed { token, why });
}

/// KTD-4 driving shared by 1:1 and group sends: `Ok` -> `SendTimestamp`,
/// `Err` -> `SentPartly` if someone got it (#1008), else `SendFailed`. After
/// 30 s without either it says `SendOverdue` and keeps driving, so the
/// outcome still follows, however late (#1006).
async fn drive_send<F, T, E>(
    send: F,
    token: SendToken,
    timestamp_ms: u64,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) where
    F: std::future::Future<Output = Result<T, E>>,
    E: Into<Missed>,
{
    drive_send_within(SEND_TIMEOUT, send, token, timestamp_ms, event_tx).await;
}

pub(super) async fn drive_send_within<F, T, E>(
    timeout: Duration,
    send: F,
    token: SendToken,
    timestamp_ms: u64,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) where
    F: std::future::Future<Output = Result<T, E>>,
    E: Into<Missed>,
{
    tokio::pin!(send);
    let result = match tokio::time::timeout(timeout, &mut send).await {
        Ok(result) => result,
        Err(_) => {
            debug_log::logf(format_args!("native send {timestamp_ms}: overdue"));
            let token = token.clone();
            emit(&event_tx, SignalEvent::SendOverdue { token });
            send.await
        }
    };
    match result {
        // Spike finding (#639 question 2): Ok means server-accepted;
        // the local timestamp IS the wire timestamp, so the #480
        // rewrite dance no-ops. (The sent Content presage returns
        // since #481 is not needed.)
        Ok(_) => {
            let server_ts = timestamp_ms as i64;
            emit(&event_tx, SignalEvent::SendTimestamp { token, server_ts });
        }
        Err(e) => match e.into() {
            Missed::Some { undelivered, total } => {
                let problems: Vec<_> = undelivered.iter().map(|missed| missed.problem).collect();
                debug_log::logf(format_args!(
                    "native send {timestamp_ms}: not delivered to {} of {total}: {problems:?}",
                    problems.len()
                ));
                let event = SignalEvent::SentPartly {
                    token,
                    server_ts: timestamp_ms as i64,
                    undelivered,
                    total,
                };
                emit(&event_tx, event);
            }
            Missed::Everyone(why) => {
                debug_log::logf(format_args!(
                    "native send {timestamp_ms} failed: {}",
                    without_ids(why.error.as_deref().unwrap_or_default())
                ));
                emit(&event_tx, SignalEvent::SendFailed { token, why });
            }
        },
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

/// Find a stored group by its id. We may have left it: see [`resolve_group`].
pub(super) async fn stored_group(
    manager: &Engine,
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

/// The group that something is sent to. Only if we are in it: presage would
/// send to its members all the same.
async fn resolve_group(
    manager: &Engine,
    group_id: &str,
) -> Result<(GroupMasterKeyBytes, u32), &'static str> {
    let (master_key, revision) = stored_group(manager, group_id).await.ok_or(NO_GROUP)?;
    let own_aci = own_aci(manager).to_string();
    match group_admin::state(manager.store(), master_key, &own_aci).await {
        Some(state) if !state.are_in => Err(NOT_IN_GROUP),
        _ => Ok((master_key, revision)),
    }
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
    mut manager: Engine,
    token: SendToken,
    group_id: String,
    outgoing: Outgoing,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let (master_key, revision) = match resolve_group(&manager, &group_id).await {
        Ok(group) => group,
        Err(why) => {
            debug_log::logf(format_args!(
                "native group send: {}: {why}",
                debug_log::mask_phone(&group_id)
            ));
            fail_send(&event_tx, token, why);
            return;
        }
    };
    let to = Destination::Group(master_key);
    if let Err(held) = check_held(&manager, &to).await {
        let ts = outgoing.timestamp_ms;
        drive_send(ready(Err::<(), _>(held)), token, ts, event_tx).await;
        return;
    }
    let attachments = match attachment_pointers(&manager, outgoing.attachment.as_deref()).await {
        Ok(pointers) => pointers,
        Err(e) => {
            debug_log::logf(format_args!("native group send: attachment failed: {e}"));
            fail_send(&event_tx, token, &e);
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
    let send = send_to(&mut manager, to, &group_id, message, timestamp_ms);
    drive_send(send, token, timestamp_ms, event_tx).await;
}

/// One reaction, one task (U15). Mirrors signal-cli's fire-and-forget
/// `sendReaction`: the app already applied the reaction locally and in the
/// DB before dispatch, nothing is rolled back, and a failure surfaces only
/// as an `Error` event (status bar), like signal-cli's RPC error path.
async fn send_reaction(
    mut manager: Engine,
    reaction: OutgoingReaction,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    _on_its_way: Option<SilentAction>,
) {
    let Some(target_aci) = resolve_aci(&manager, &reaction.target_author).await else {
        debug_log::logf(format_args!(
            "native reaction: no ACI for target author {}",
            debug_log::mask_phone(&reaction.target_author)
        ));
        not_sent(
            &event_tx,
            REACTION,
            "no Signal identity for the message's author",
        );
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
    let own = own_number(&manager);
    if reaction.is_group {
        let (master_key, revision) = match resolve_group(&manager, &reaction.conv_id).await {
            Ok(group) => group,
            Err(why) => {
                debug_log::logf(format_args!(
                    "native reaction: {}: {why}",
                    debug_log::mask_phone(&reaction.conv_id)
                ));
                not_sent(&event_tx, REACTION, why);
                return;
            }
        };
        let message = outgoing::with_group_context(message, &master_key, revision);
        let to = Destination::Group(master_key);
        let send = send_to(&mut manager, to, &reaction.conv_id, message, ts);
        let send = send.map(|sent| put_back_if_held(sent, &reaction, own, &event_tx));
        drive_fire_and_forget(send, REACTION, &event_tx).await;
    } else {
        let Some(recipient) = resolve_recipient(&manager, &reaction.conv_id).await else {
            debug_log::logf(format_args!(
                "native reaction: no wire identity for {}",
                debug_log::mask_phone(&reaction.conv_id)
            ));
            not_sent(&event_tx, REACTION, NO_PERSON);
            return;
        };
        let to = Destination::Person(recipient);
        let send = send_to(&mut manager, to, &reaction.conv_id, message, ts);
        let send = send.map(|sent| put_back_if_held(sent, &reaction, own, &event_tx));
        drive_fire_and_forget(send, REACTION, &event_tx).await;
    }
}

/// A held reaction shows here already, so the one from before comes back
/// (#1012). `own` is our number.
fn put_back_if_held(
    sent: Result<(), Missed>,
    reaction: &OutgoingReaction,
    own: String,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) -> Result<(), String> {
    if delivery::is_held(&sent) {
        let previous = reaction.previous.clone();
        let back = SignalEvent::ReactionReceived {
            conv_id: reaction.conv_id.clone(),
            is_remove: previous.is_none(),
            emoji: previous.unwrap_or_else(|| reaction.emoji.clone()),
            sender: own,
            sender_name: None,
            target_author: reaction.target_author.clone(),
            target_timestamp: reaction.target_timestamp as i64,
        };
        emit(event_tx, back);
    }
    to_anyone(sent)
}

/// Why something can't be addressed.
const NO_PERSON: &str = "no Signal identity for this conversation";
const NO_GROUP: &str = "group not found";
const NOT_IN_GROUP: &str = "you are not a member of this group";

/// Status-bar names of the fire-and-forget operations.
const REACTION: &str = "Reaction";
const DELETE: &str = "Delete";
const EXPIRATION_TIMER: &str = "Disappearing timer";
pub(super) const MESSAGE_REQUEST_RESPONSE: &str = "Message request response";

/// Report a fire-and-forget operation that did not go out.
fn not_sent(event_tx: &mpsc::UnboundedSender<EngineEvent>, what: &str, why: &str) {
    emit(
        event_tx,
        SignalEvent::Error(format!("{what} not sent: {why}")),
    );
}

/// Drive a fire-and-forget send (reactions, remote deletes) with the KTD-4
/// timeout. Success is silent (no token to confirm); `Err` reports in the
/// status bar; a timeout reports that delivery is unconfirmed and keeps
/// driving, logging the late result.
async fn drive_fire_and_forget<F, T, E>(
    send: F,
    what: &str,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
) where
    F: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    tokio::pin!(send);
    tokio::select! {
        result = &mut send => match result {
            Ok(_) => debug_log::logf(format_args!("native {what} sent")),
            Err(e) => {
                let e = without_ids(&e.to_string());
                debug_log::logf(format_args!("native {what} failed: {e}"));
                not_sent(event_tx, what, &e);
            }
        },
        _ = tokio::time::sleep(SEND_TIMEOUT) => {
            emit(
                event_tx,
                SignalEvent::Error(format!(
                    "{what} not confirmed after 30s; it may still be delivered"
                )),
            );
            match send.await {
                Ok(_) => debug_log::logf(format_args!("native {what} sent after timeout")),
                Err(e) => debug_log::logf(format_args!(
                    "native {what} failed after timeout: {}",
                    without_ids(&e.to_string())
                )),
            }
        }
    }
}

/// One edit, one task (U15). Mirrors signal-cli, which sends an edit as a
/// tracked `send` RPC: the app already rewrote the body locally and in the
/// DB, the edit's token is in `pending.sends`, and the outcome arrives as
/// SendTimestamp / SendFailed under the KTD-4 contract (`drive_send`).
async fn send_edit(
    mut manager: Engine,
    edit: OutgoingEdit,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let token = edit.token.clone();
    let ts = edit.timestamp_ms;
    let rich = wire_rich(&manager, &edit.rich).await;
    let inner = outgoing::data_message(edit.body, ts, Vec::new(), rich);
    if edit.is_group {
        let (master_key, revision) = match resolve_group(&manager, &edit.recipient).await {
            Ok(group) => group,
            Err(why) => {
                debug_log::logf(format_args!(
                    "native edit: {}: {why}",
                    debug_log::mask_phone(&edit.recipient)
                ));
                fail_send(&event_tx, token, why);
                return;
            }
        };
        // group_v2 goes INSIDE the edit's data message (Signal clients and
        // the native receive mapping read it there), and so does the
        // thread timer, which presage does not stamp on edits.
        let stored = thread_timer(&manager, &Thread::Group(master_key)).await;
        let inner = outgoing::with_group_context(
            outgoing::with_thread_timer(inner, stored),
            &master_key,
            revision,
        );
        let message = outgoing::edit_message(edit.target_timestamp, inner);
        let to = Destination::Group(master_key);
        let send = send_to(&mut manager, to, &edit.recipient, message, ts);
        drive_send(send, token, ts, event_tx).await;
    } else {
        let Some(recipient) = resolve_recipient(&manager, &edit.recipient).await else {
            debug_log::logf(format_args!(
                "native edit: no wire identity for {}",
                debug_log::mask_phone(&edit.recipient)
            ));
            fail_send(&event_tx, token, NO_PERSON);
            return;
        };
        let stored = thread_timer(&manager, &Thread::Contact(recipient)).await;
        let inner = outgoing::with_thread_timer(inner, stored);
        let message = outgoing::edit_message(edit.target_timestamp, inner);
        let to = Destination::Person(recipient);
        let send = send_to(&mut manager, to, &edit.recipient, message, ts);
        drive_send(send, token, ts, event_tx).await;
    }
}

/// One remote delete, one task (U15). Mirrors signal-cli's fire-and-forget
/// `remoteDelete`: the app already tombstoned the message locally and in
/// the DB, nothing is rolled back, and a failure surfaces only as an
/// `Error` event (status bar).
async fn send_delete(
    mut manager: Engine,
    delete: OutgoingDelete,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    _on_its_way: Option<SilentAction>,
) {
    let ts = delete.timestamp_ms;
    let message = outgoing::delete_message(delete.target_timestamp, ts);
    if delete.is_group {
        let (master_key, revision) = match resolve_group(&manager, &delete.recipient).await {
            Ok(group) => group,
            Err(why) => {
                debug_log::logf(format_args!(
                    "native delete: {}: {why}",
                    debug_log::mask_phone(&delete.recipient)
                ));
                not_sent(&event_tx, DELETE, why);
                return;
            }
        };
        let message = outgoing::with_group_context(message, &master_key, revision);
        let to = Destination::Group(master_key);
        let send = send_harmless(&mut manager, to, &delete.recipient, message, ts);
        drive_fire_and_forget(send.map(to_anyone), DELETE, &event_tx).await;
    } else {
        let Some(recipient) = resolve_recipient(&manager, &delete.recipient).await else {
            debug_log::logf(format_args!(
                "native delete: no wire identity for {}",
                debug_log::mask_phone(&delete.recipient)
            ));
            not_sent(&event_tx, DELETE, NO_PERSON);
            return;
        };
        let to = Destination::Person(recipient);
        let send = send_harmless(&mut manager, to, &delete.recipient, message, ts);
        drive_fire_and_forget(send.map(to_anyone), DELETE, &event_tx).await;
    }
}

/// Who gets a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    Person(ServiceId),
    Group(GroupMasterKeyBytes),
}

/// Find who gets `message`, and add the group to it if it is for one.
async fn address(
    manager: &Engine,
    conv_id: &str,
    is_group: bool,
    message: DataMessage,
) -> Result<(Destination, DataMessage), &'static str> {
    if is_group {
        let (master_key, revision) = resolve_group(manager, conv_id).await?;
        let message = outgoing::with_group_context(message, &master_key, revision);
        return Ok((Destination::Group(master_key), message));
    }
    let recipient = resolve_recipient(manager, conv_id).await.ok_or(NO_PERSON)?;
    Ok((Destination::Person(recipient), message))
}

/// The message for `outgoing` and who gets it, from the store alone.
pub(super) async fn prepare_action(
    manager: &Engine,
    outgoing: &OutgoingAction,
) -> Result<(Destination, DataMessage), &'static str> {
    let author = match outgoing.action.author() {
        Some(key) => resolve_aci(manager, key).await,
        None => None,
    };
    let message = outgoing::action_message(&outgoing.action, |_| author, outgoing.timestamp_ms)?;
    address(manager, &outgoing.conv_id, outgoing.is_group, message).await
}

/// Like [`prepare_action`], for a poll.
pub(super) async fn prepare_poll(
    manager: &Engine,
    outgoing: &OutgoingPoll,
) -> Result<(Destination, DataMessage), &'static str> {
    let message = outgoing::poll_message(outgoing.poll.clone(), outgoing.timestamp_ms);
    address(manager, &outgoing.recipient, outgoing.is_group, message).await
}

/// Our number, as the app has it.
fn own_number(manager: &Engine) -> String {
    let number = &manager.registration_data().phone_number;
    number.format().mode(phonenumber::Mode::E164).to_string()
}

fn own_aci(manager: &Engine) -> Uuid {
    manager.registration_data().service_ids.aci
}

/// Refuse a message to someone whose messages are held (#1012), before
/// anything leaves. The store refuses too, if a key changes from here on
/// ([`guarded_store`]).
async fn check_held(manager: &Engine, to: &Destination) -> Result<(), Missed> {
    let store = manager.store();
    let people = match to {
        Destination::Person(id) => vec![id.raw_uuid()],
        Destination::Group(key) => match store.group(*key).await {
            Ok(group) => {
                let members = group.into_iter().flat_map(|group| group.members);
                members.map(|member| Uuid::from(member.aci)).collect()
            }
            Err(e) => {
                let e = without_ids(&e.to_string());
                debug_log::logf(format_args!("native send: group read failed: {e}"));
                let error = Some("the group's members can't be read".to_string());
                let undelivered = Vec::new();
                return Err(Missed::Everyone(SendFailure { error, undelivered }));
            }
        },
    };
    let held = store.identities().held(store, own_aci(manager), &people);
    let held = held.await;
    if held.is_empty() {
        return Ok(());
    }
    debug_log::logf(format_args!("native send: held for {} people", held.len()));
    Err(delivery::held(store, &held).await)
}

/// Send `message` to `destination`, whose conversation key is `conv_id`, if
/// it isn't held.
async fn send_to(
    manager: &mut Engine,
    destination: Destination,
    conv_id: &str,
    message: impl Into<ContentBody>,
    timestamp_ms: u64,
) -> Result<(), Missed> {
    check_held(manager, &destination).await?;
    let sending = Arc::new(Sending::default());
    let send = send_now(manager, destination, conv_id, message, timestamp_ms);
    let sent = sending.run(send).await;
    let refused = sending.refused();
    match sent {
        // The first error presage met can be about somebody else.
        Err(Missed::Everyone(_)) if !refused.is_empty() => {
            debug_log::log("native send: held, a key changed meanwhile");
            let held: Vec<_> = refused.iter().map(|aci| (*aci, Held::Changed)).collect();
            Err(delivery::held(manager.store(), &held).await)
        }
        sent => sent,
    }
}

/// [`send_to`] for what has no content in it, like a delete: it goes to
/// everybody.
async fn send_harmless(
    manager: &mut Engine,
    destination: Destination,
    conv_id: &str,
    message: impl Into<ContentBody>,
    timestamp_ms: u64,
) -> Result<(), Missed> {
    let sending = Arc::new(Sending::harmless());
    let send = send_now(manager, destination, conv_id, message, timestamp_ms);
    sending.run(send).await
}

async fn send_now(
    manager: &mut Engine,
    destination: Destination,
    conv_id: &str,
    message: impl Into<ContentBody>,
    timestamp_ms: u64,
) -> Result<(), Missed> {
    match destination {
        Destination::Person(id) => {
            let sent = wire::person(manager, id, message.into(), timestamp_ms).await;
            delivery::to_person(sent, conv_id)
        }
        Destination::Group(key) => {
            let sent = wire::group(manager, &key, message.into(), timestamp_ms).await;
            delivery::to_group(manager.store(), sent).await
        }
    }
}

/// One pin, unpin, vote or end of a poll, one task (#999).
async fn send_action(
    mut manager: Engine,
    outgoing: OutgoingAction,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let ts = outgoing.timestamp_ms;
    match prepare_action(&manager, &outgoing).await {
        Ok((destination, message)) => {
            let conv_id = outgoing.conv_id.clone();
            let send = send_to(&mut manager, destination, &conv_id, message, ts);
            drive_action(send.map(to_anyone), outgoing, &event_tx, SEND_TIMEOUT).await;
        }
        Err(why) => {
            debug_log::logf(format_args!("native action {ts}: {why}"));
            finish_action(&event_tx, &outgoing.token, Some(why.to_string()));
        }
    }
}

/// One new poll, one task (#999), tracked like a message.
async fn send_poll(
    mut manager: Engine,
    outgoing: OutgoingPoll,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
) {
    let ts = outgoing.timestamp_ms;
    match prepare_poll(&manager, &outgoing).await {
        Ok((destination, message)) => {
            let send = send_to(&mut manager, destination, &outgoing.recipient, message, ts);
            drive_send(send, outgoing.token, ts, event_tx).await;
        }
        Err(why) => {
            debug_log::logf(format_args!("native poll {ts}: {why}"));
            fail_send(&event_tx, outgoing.token, why);
        }
    }
}

/// The outcome of `work`, which changes nothing anywhere else: after `timeout`
/// it is given up.
pub(super) async fn answered_within<T>(
    work: impl std::future::Future<Output = Result<T, String>>,
    timeout: Duration,
) -> Result<T, String> {
    let answer = tokio::time::timeout(timeout, work).await;
    answer.unwrap_or_else(|_| Err(format!("no answer after {}s", timeout.as_secs())))
}

/// Answer the request `token`, which settles its undo.
pub(super) fn finish_action(
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    token: &SendToken,
    error: Option<String>,
) {
    let token = token.clone();
    emit(event_tx, SignalEvent::RequestFinished { token, error });
}

/// Drive the send of an action that already shows here: its outcome is the
/// request's answer, as signal-cli's reply is. After `timeout` it counts as
/// failed and is undone, but the send goes on, like a message's
/// ([`drive_send`]). If it goes out after all, everyone else sees it, so it is
/// done here again.
pub(super) async fn drive_action<F, T, E>(
    send: F,
    outgoing: OutgoingAction,
    event_tx: &mpsc::UnboundedSender<EngineEvent>,
    timeout: Duration,
) where
    F: std::future::Future<Output = Result<T, E>>,
    E: std::fmt::Display,
{
    let ts = outgoing.timestamp_ms;
    tokio::pin!(send);
    match tokio::time::timeout(timeout, &mut send).await {
        Ok(result) => {
            let error = result.err().map(|e| without_ids(&e.to_string()));
            match &error {
                None => debug_log::logf(format_args!("native action {ts} sent")),
                Some(e) => debug_log::logf(format_args!("native action {ts} failed: {e}")),
            }
            finish_action(event_tx, &outgoing.token, error);
        }
        Err(_) => {
            let error = format!(
                "no confirmation after {}s, it may still go out",
                timeout.as_secs()
            );
            debug_log::logf(format_args!("native action {ts}: {error}"));
            finish_action(event_tx, &outgoing.token, Some(error));
            match send.await {
                Ok(_) => {
                    debug_log::logf(format_args!("native action {ts} sent after timeout"));
                    emit(event_tx, *outgoing.again);
                }
                Err(e) => debug_log::logf(format_args!(
                    "native action {ts} failed after timeout: {}",
                    without_ids(&e.to_string())
                )),
            }
        }
    }
}

/// `text` without the people in it: presage's errors name them by uuid.
pub(super) fn without_ids(text: &str) -> String {
    let in_id = |c: char| c.is_ascii_hexdigit() || c == '-';
    let parts = text.split_inclusive(|c| !in_id(c)).map(|part| {
        let id = part.trim_end_matches(|c| !in_id(c));
        match id.parse::<Uuid>() {
            Ok(_) => part.replace(id, "[id]"),
            Err(_) => part.to_string(),
        }
    });
    debug_log::mask_phones_in(&parts.collect::<String>())
}

/// The thread's stored disappearing timer as presage keeps it:
/// `(seconds, version)`. presage stamps it on every outgoing bare
/// DataMessage itself (`restore_thread_timer`) but not inside an
/// EditMessage, so edits read it here. A failed read stamps nothing, the
/// same as presage's own `unwrap_or_default`.
async fn thread_timer(manager: &Engine, thread: &Thread) -> Option<(u32, u32)> {
    match manager.store().expire_timer(thread).await {
        Ok(stored) => stored,
        Err(e) => {
            debug_log::logf(format_args!("native send: thread timer read failed: {e}"));
            None
        }
    }
}

/// One 1:1 disappearing-timer change, one task (U16). Mirrors signal-cli's
/// `updateContact --expiration`: the app already set the local timer and
/// the DB and showed the optimistic status, nothing is rolled back, and a
/// failure surfaces only as an `Error` event (status bar).
///
/// presage does the version bookkeeping: an explicit `expire_timer` makes
/// it send stored version + 1 and write the new (timer, version) back to
/// the thread's `Contact` row after the send. Known edge (Phase A, not
/// fixed): with no presage `Contact` row for the peer that write-back is a
/// no-op, so later messages go out without the new timer.
async fn send_expiration_timer(
    mut manager: Engine,
    timer: OutgoingTimer,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    _on_its_way: Option<SilentAction>,
) {
    let Some(recipient) = resolve_recipient(&manager, &timer.recipient).await else {
        debug_log::logf(format_args!(
            "native timer: no wire identity for {}",
            debug_log::mask_phone(&timer.recipient)
        ));
        not_sent(&event_tx, EXPIRATION_TIMER, NO_PERSON);
        return;
    };
    let ts = timer.timestamp_ms;
    let message = outgoing::expiration_timer_update(timer.seconds, ts);
    let to = Destination::Person(recipient);
    let send = send_to(&mut manager, to, &timer.recipient, message, ts);
    drive_fire_and_forget(send.map(to_anyone), EXPIRATION_TIMER, &event_tx).await;
}

/// One message-request response, one task (U16 PR C). Mirrors signal-cli's
/// fire-and-forget `sendMessageRequestResponse`: the app already accepted
/// or deleted the conversation and showed the optimistic status, nothing
/// is rolled back, and a failure surfaces only as an `Error` event.
///
/// libsignal-service's own `send_message_request_response` is out of reach
/// (presage keeps its MessageSender private), so the sync is built by hand
/// and sent to our own ACI. It must go out once: the phone notes each accept
/// it gets in the chat. No explicit profile-key update on accept: presage
/// puts our profile key on every outgoing DataMessage, so the peer gets it
/// with our first reply.
async fn send_request_response(
    mut manager: Engine,
    response: OutgoingRequestResponse,
    event_tx: mpsc::UnboundedSender<EngineEvent>,
    _on_its_way: Option<SilentAction>,
) {
    let thread = if response.is_group {
        let Some(identifier) = outgoing::group_identifier(&response.recipient) else {
            debug_log::logf(format_args!("native request response: malformed group id"));
            not_sent(&event_tx, MESSAGE_REQUEST_RESPONSE, "invalid group id");
            return;
        };
        outgoing::RequestThread::Group(identifier)
    } else {
        let Some(aci) = resolve_aci(&manager, &response.recipient).await else {
            debug_log::logf(format_args!(
                "native request response: no wire identity for {}",
                debug_log::mask_phone(&response.recipient)
            ));
            not_sent(&event_tx, MESSAGE_REQUEST_RESPONSE, NO_PERSON);
            return;
        };
        outgoing::RequestThread::Aci(aci)
    };
    let own_aci = manager.registration_data().service_ids.aci;
    let ts = response.timestamp_ms;
    let sync = outgoing::message_request_response(
        &thread,
        response.response.wire(),
        outgoing::sync_padding(),
    );
    drive_fire_and_forget(
        wire::person(
            &mut manager,
            Aci::from(own_aci).into(),
            ContentBody::SynchronizeMessage(sync),
            ts,
        ),
        MESSAGE_REQUEST_RESPONSE,
        &event_tx,
    )
    .await;
}

/// Conversation key → wire ServiceId (reverse KTD-6): uuid keys convert
/// directly; E.164 keys resolve through the store's contacts (from the
/// storage service since #777). An unresolvable number means no sync has
/// supplied it yet - the send fails rather than guessing.
/// Note to Self (Tier-3 finding, #642): the account's own number never
/// appears in the synced contact list, so it must resolve from the
/// registration data before the contacts walk gets a chance to fail it.
pub(super) fn own_aci_for_number(number: &str, own_e164: &str, own_aci: Uuid) -> Option<Uuid> {
    (number == own_e164).then_some(own_aci)
}

async fn resolve_recipient(manager: &Engine, key: &str) -> Option<ServiceId> {
    resolve_aci(manager, key)
        .await
        .map(|uuid| Aci::from(uuid).into())
}

/// Conversation key → ACI: the lookup behind both recipients and the
/// identities inside a rich body (mention targets, quote authors, U15).
async fn resolve_aci(manager: &Engine, key: &str) -> Option<Uuid> {
    match classify_recipient(key) {
        RecipientKind::Aci(uuid) => Some(uuid),
        RecipientKind::Number(number) => {
            let data = manager.registration_data();
            let own_e164 = own_number(manager);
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
    manager: &mut Engine,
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

pub(super) fn emit(event_tx: &mpsc::UnboundedSender<EngineEvent>, event: SignalEvent) {
    let _ = event_tx.send(EngineEvent {
        journal_id: None,
        event,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::types::{SendProblem, Undelivered};
    use presage::libsignal_service::sender::MessageSenderError;

    impl From<&str> for Missed {
        fn from(error: &str) -> Self {
            Missed::from(error.to_string())
        }
    }

    impl From<String> for Missed {
        fn from(error: String) -> Self {
            let error = Some(error);
            let undelivered = Vec::new();
            Missed::Everyone(SendFailure { error, undelivered })
        }
    }

    fn missed_one() -> Vec<Undelivered> {
        vec![Undelivered {
            person: Some("a".to_string()),
            problem: SendProblem::Network,
        }]
    }

    fn missed_one_of_two() -> Missed {
        Missed::Some {
            undelivered: missed_one(),
            total: 2,
        }
    }

    /// #1008: what someone got is sent, and the event says whom it missed.
    /// It takes the same way when it is late (#1006).
    #[tokio::test]
    async fn a_send_that_missed_someone_is_partly_sent() {
        let quick = Duration::from_millis(5);
        for late in [false, true] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let token = SendToken::new("5".to_string());
            let send = async {
                if late {
                    tokio::time::sleep(quick * 10).await;
                }
                Err::<(), _>(missed_one_of_two())
            };
            drive_send_within(quick, send, token.clone(), 5, tx).await;
            if late {
                let first = rx.try_recv().unwrap().event;
                assert!(matches!(first, SignalEvent::SendOverdue { .. }));
            }
            let event = rx.try_recv().unwrap().event;
            let SignalEvent::SentPartly {
                token: named,
                server_ts,
                undelivered,
                total,
            } = event
            else {
                panic!("got {event:?}");
            };
            assert_eq!((named, server_ts, total), (token, 5, 2));
            assert_eq!(undelivered, missed_one());
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn a_failed_send_says_why() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let failure = || SendFailure {
            error: Some("offline".to_string()),
            undelivered: missed_one(),
        };
        let send = async { Err::<(), _>(Missed::Everyone(failure())) };
        drive_send(send, SendToken::new("5".to_string()), 5, tx).await;
        let event = rx.try_recv().unwrap().event;
        let SignalEvent::SendFailed { why, .. } = event else {
            panic!("got {event:?}");
        };
        assert_eq!(why, failure());
    }

    /// Someone has it, so it is as silent as one that everyone got.
    #[tokio::test]
    async fn a_reaction_or_delete_that_missed_someone_is_no_failure() {
        for what in [REACTION, DELETE] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let send = async { Err(missed_one_of_two()) };
            drive_fire_and_forget(send.map(to_anyone), what, &tx).await;
            assert!(rx.try_recv().is_err(), "{what}");
        }
    }

    /// presage names people in its errors, and the status bar shows them.
    #[tokio::test]
    async fn a_failed_reaction_shows_no_uuid() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let id = "abcdef12-3456-7890-abcd-ef1234567890";
        let send = async { Err::<(), _>(format!("not <ACI:{id}>")) };
        drive_fire_and_forget(send, REACTION, &tx).await;
        let event = rx.try_recv().unwrap().event;
        assert!(
            matches!(&event, SignalEvent::Error(text) if text == "Reaction not sent: not <ACI:[id]>"),
            "got {event:?}"
        );
    }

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
        drive_fire_and_forget(async { Ok::<(), String>(()) }, REACTION, &tx).await;
        assert!(rx.try_recv().is_err(), "no event for a delivered reaction");
    }

    /// U15 remote deletes share the fire-and-forget contract, named in the
    /// status copy.
    #[tokio::test]
    async fn delete_failure_reports_an_error_not_a_send_failure() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        drive_fire_and_forget(async { Err::<(), String>("offline".into()) }, DELETE, &tx).await;
        let event = rx.try_recv().expect("failure reported").event;
        assert!(
            matches!(&event, SignalEvent::Error(msg) if msg == "Delete not sent: offline"),
            "got {event:?}"
        );
        assert!(rx.try_recv().is_err(), "exactly one event");
    }

    /// U15 edits ride the message token path (signal-cli tracks the edit's
    /// `send` RPC id): Ok confirms the token with the wire timestamp, Err
    /// fails it - never a status-bar Error.
    #[tokio::test]
    async fn edit_outcomes_use_the_send_token_contract() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let token = SendToken::new("1700000060000".to_string());
        drive_send(
            async { Ok::<(), String>(()) },
            token.clone(),
            1_700_000_060_000,
            tx.clone(),
        )
        .await;
        assert!(matches!(
            rx.try_recv().unwrap().event,
            SignalEvent::SendTimestamp { token: t, server_ts: 1_700_000_060_000 } if t == token
        ));
        drive_send(
            async { Err::<(), String>("rejected".into()) },
            token.clone(),
            1_700_000_060_000,
            tx,
        )
        .await;
        assert!(matches!(
            rx.try_recv().unwrap().event,
            SignalEvent::SendFailed { token: t, .. } if t == token
        ));
    }

    /// #1006: a slow send is reported, and its outcome follows.
    #[tokio::test]
    async fn an_overdue_send_still_reports_its_outcome() {
        for outcome in [Ok(()), Err("offline")] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let (answer, answered) = tokio::sync::oneshot::channel();
            let token = SendToken::new("5".to_string());
            let send = async { answered.await.unwrap() };
            let driven = drive_send_within(Duration::from_millis(5), send, token.clone(), 5, tx);
            let watch = async {
                let first = rx.recv().await.unwrap().event;
                assert!(matches!(first, SignalEvent::SendOverdue { token: t } if t == token));
                assert!(rx.try_recv().is_err());
                answer.send(outcome).unwrap();
                rx.recv().await.unwrap().event
            };
            let ((), last) = tokio::join!(driven, watch);
            match outcome {
                Ok(()) => assert!(matches!(
                    last,
                    SignalEvent::SendTimestamp { server_ts: 5, .. }
                )),
                Err(_) => assert!(matches!(last, SignalEvent::SendFailed { .. })),
            }
        }
    }

    /// presage's sends return the sent Content since #481 (#777): any
    /// success value confirms the token, and is otherwise ignored.
    #[tokio::test]
    async fn a_send_returning_the_sent_content_still_confirms() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let token = SendToken::new("1700000060000".to_string());
        drive_send(
            async { Ok::<_, String>("the sent content") },
            token.clone(),
            1_700_000_060_000,
            tx.clone(),
        )
        .await;
        assert!(matches!(
            rx.try_recv().unwrap().event,
            SignalEvent::SendTimestamp { token: t, .. } if t == token
        ));
        drive_fire_and_forget(async { Ok::<_, String>(42u8) }, REACTION, &tx).await;
        drive_silent(async { Ok::<_, String>(42u8) }, "typing", SEND_TIMEOUT).await;
        assert!(rx.try_recv().is_err(), "silent successes emit nothing");
    }

    /// A failed reaction reports in the status bar (signal-cli's RPC-error
    /// path also lands as an Error event) and never as SendFailed.
    #[tokio::test]
    async fn reaction_failure_reports_an_error_not_a_send_failure() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        drive_fire_and_forget(
            async { Err::<(), String>("rate limited".into()) },
            REACTION,
            &tx,
        )
        .await;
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

    // --- U16 PR C: message-request responses ---

    /// The app's two response strings map to the two wire types; anything
    /// else is refused rather than guessed.
    #[test]
    fn request_responses_parse_from_the_app_strings() {
        use proto::sync_message::message_request_response::Type;
        assert_eq!(
            RequestResponse::parse("accept"),
            Some(RequestResponse::Accept)
        );
        assert_eq!(
            RequestResponse::parse("delete"),
            Some(RequestResponse::Delete)
        );
        assert_eq!(RequestResponse::parse("block"), None);
        assert_eq!(RequestResponse::Accept.wire(), Type::Accept);
        assert_eq!(RequestResponse::Delete.wire(), Type::Delete);
    }

    /// A response that fails reports honestly with the agreed copy, never
    /// as a SendFailed; a delivered one is silent (the optimistic status
    /// was already shown on enqueue).
    #[tokio::test]
    async fn request_response_outcomes_report_like_signal_cli() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        drive_fire_and_forget(
            async { Ok::<(), String>(()) },
            MESSAGE_REQUEST_RESPONSE,
            &tx,
        )
        .await;
        assert!(rx.try_recv().is_err(), "success is silent");

        drive_fire_and_forget(
            async { Err::<(), String>("offline".into()) },
            MESSAGE_REQUEST_RESPONSE,
            &tx,
        )
        .await;
        let event = rx.try_recv().expect("failure reported").event;
        assert!(
            matches!(&event, SignalEvent::Error(msg) if msg == "Message request response not sent: offline"),
            "got {event:?}"
        );
    }

    // --- U16: typing queue ---

    fn typing(stop: bool, timestamp_ms: u64) -> OutgoingTyping {
        OutgoingTyping {
            conv_id: "+15550001111".into(),
            is_group: false,
            stop,
            timestamp_ms,
        }
    }

    /// A STOP must never overtake its START: with one task per send (the
    /// U15 pattern) a slow START lands after a fast STOP and the peer shows
    /// "typing" until their own timeout. The queue sends one at a time, in
    /// command order, even when the earlier send is the slower one.
    #[tokio::test]
    async fn typing_start_then_stop_are_sent_in_order() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(typing(false, 1)).unwrap();
        tx.send(typing(true, 2)).unwrap();
        tx.send(typing(false, 3)).unwrap();
        drop(tx); // queue drains, then ends

        let log: Rc<RefCell<Vec<(&'static str, u64)>>> = Rc::default();
        let sink = log.clone();
        run_typing_queue(rx, move |t: OutgoingTyping| {
            let sink = sink.clone();
            async move {
                let what = if t.stop { "stop" } else { "start" };
                sink.borrow_mut().push((what, t.timestamp_ms));
                if !t.stop {
                    // A START that takes longer than the STOP behind it.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                sink.borrow_mut().push(("done", t.timestamp_ms));
            }
        })
        .await;

        assert_eq!(
            *log.borrow(),
            vec![
                ("start", 1),
                ("done", 1),
                ("stop", 2),
                ("done", 2),
                ("start", 3),
                ("done", 3),
            ],
            "each typing send completes before the next begins"
        );
    }

    /// Note to Self (live finding, U16 PR A): typing to our own account has
    /// no other recipient device, so libsignal fails it with "no messages
    /// were encrypted" - and official clients never send it. Both ways a
    /// 1:1 key can name us (own number, own ACI) must skip; a peer sends.
    #[test]
    fn typing_to_own_account_is_skipped_but_a_peer_still_sends() {
        let own_aci: Uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".parse().unwrap();
        let own_e164 = "+15551234567";

        // Own number: resolves through the registration data to own ACI.
        let via_number = own_aci_for_number(own_e164, own_e164, own_aci).unwrap();
        assert!(typing_to_self(via_number, own_aci), "own number skips");

        // Own ACI as the conversation key (uuid-keyed Note to Self).
        let RecipientKind::Aci(via_uuid) = classify_recipient(&own_aci.to_string()) else {
            panic!("uuid key classifies as ACI");
        };
        assert!(typing_to_self(via_uuid, own_aci), "own ACI skips");

        // A peer, by uuid key.
        let peer: Uuid = "0f0f0f0f-1111-2222-3333-444444444444".parse().unwrap();
        let RecipientKind::Aci(via_peer) = classify_recipient(&peer.to_string()) else {
            panic!("uuid key classifies as ACI");
        };
        assert!(!typing_to_self(via_peer, own_aci), "a peer still sends");
    }

    /// Typing and receipt sends are silent (debug log only, the adapter's
    /// choice for receipts and the agreed one for typing): success, failure
    /// and timeout alike emit no event, so nothing reaches the status bar.
    #[tokio::test]
    async fn silent_sends_finish_on_every_outcome() {
        let quick = Duration::from_millis(10);
        drive_silent(async { Ok::<(), String>(()) }, "typing", quick).await;
        drive_silent(
            async { Err::<(), String>("offline".into()) },
            "read receipt",
            quick,
        )
        .await;
        // A hung send gives up at its timeout instead of wedging the
        // typing queue behind it (production passes the KTD-4 30s).
        drive_silent(
            std::future::pending::<Result<(), String>>(),
            "typing",
            quick,
        )
        .await;
    }

    // --- #999: pins and polls ---

    fn unpin(timestamp_ms: u64) -> OutgoingAction {
        let action = Action::Unpin {
            author: "a".into(),
            target: 300,
        };
        OutgoingAction {
            token: SendToken::new(timestamp_ms.to_string()),
            conv_id: "a".into(),
            is_group: false,
            action,
            again: Box::new(SignalEvent::Error("again".into())),
            timestamp_ms,
        }
    }

    /// One answer, whatever happens. A send that is still on its way counts
    /// as failed after the timeout; if it goes out after all, the action
    /// shows again.
    #[tokio::test]
    async fn an_action_always_gets_its_answer() {
        let quick = Duration::from_millis(10);
        let slow = Duration::from_millis(50);
        let cases = [
            (Duration::ZERO, Ok(()), None, false),
            (Duration::ZERO, Err("offline"), Some("offline"), false),
            (
                Duration::ZERO,
                Err("not <ACI:abcdef12-3456-7890-abcd-ef1234567890>"),
                Some("not <ACI:[id]>"),
                false,
            ),
            (slow, Ok(()), Some("no confirmation"), true),
            (slow, Err("offline"), Some("no confirmation"), false),
        ];
        for (takes, result, said, again) in cases {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let send = async {
                tokio::time::sleep(takes).await;
                result
            };
            drive_action(send, unpin(7), &tx, quick).await;
            let event = rx.try_recv().expect("an answer").event;
            let SignalEvent::RequestFinished { token, error } = event else {
                panic!("got {event:?}");
            };
            assert_eq!(token, SendToken::new("7".to_string()));
            assert_eq!(error.is_some(), said.is_some(), "{error:?}");
            assert!(error.unwrap_or_default().contains(said.unwrap_or_default()));
            let late = rx.try_recv().ok().map(|e| e.event);
            assert_eq!(late.is_some(), again, "{late:?}");
            assert!(rx.try_recv().is_err(), "nothing else");
        }
    }

    /// presage names people in its errors, which go to the log.
    #[test]
    fn errors_name_nobody() {
        let error = MessageSenderError::NotFound {
            service_id: Aci::from(Uuid::from_u128(0xabc)).into(),
        };
        let text = without_ids(&error.to_string());
        assert!(text.starts_with("Recipient not found: "), "{text}");
        assert!(!text.contains("0000"), "{text}");
        assert_eq!(
            without_ids("no +15551234567, cafe-bar added 2 of 3"),
            "no +1***...567, cafe-bar added 2 of 3"
        );
    }
}
