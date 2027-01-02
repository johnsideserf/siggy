//! Native in-process Signal engine (#642, plan U9-U12).
//!
//! U9 landed the skeleton (pinned presage tree, per-account store paths in
//! [`store`], the `!Send` runtime shim in [`runtime`]); U10 added device
//! linking and the store-backed link-state probe ([`linking`]); U11 adds
//! the receive path: the pure mapping layer ([`receive`]), the durable
//! journal ([`journal`], KTD-2), and the stream supervisor
//! ([`supervisor`]). U12 adds the send path ([`send`]), U13/U14 extend it
//! to groups and attachments, and U15 builds rich outgoing bodies in the
//! pure [`outgoing`] layer. U16 adds typing, receipts, timers, message
//! requests, and engine-side dropping of blocked traffic (blocks
//! themselves stay on this device: [`Backend::supports_block_sync`]). Pins
//! and polls (#999) are sent as well as received. Who is verified is kept on
//! this device ([`identities`]), and of the own profile only the about text
//! and emoji can be changed ([`own_profile`]).

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod action_tests;
pub mod attachments;
mod copies;
#[cfg(test)]
mod copy_tests;
mod delivery;
#[cfg(test)]
mod fake_wire;
#[cfg(test)]
mod file_tests;
mod group_admin;
#[cfg(test)]
mod group_tests;
mod guarded_store;
#[cfg(test)]
mod hold_tests;
mod identities;
#[cfg(test)]
mod identity_tests;
pub mod journal;
#[cfg(test)]
mod leave_tests;
pub mod linking;
pub mod outgoing;
#[cfg(test)]
mod own_key_tests;
mod own_profile;
pub mod profiles;
pub mod receive;
#[cfg(test)]
mod receive_parity_tests;
pub mod runtime;
pub mod send;
pub mod store;
pub mod supervisor;

use std::collections::HashSet;

use anyhow::Context as _;

use crate::app::{App, SendRequest};
use crate::config::Config;
use crate::debug_log;
use crate::domain::{GroupOp, ReadReceipt, Undo};
use crate::handlers::{self, undo};
use crate::signal::types::{
    FetchedFile, Group, IdentityInfo, LinkState, SendFailure, SendToken, SignalEvent,
};

use super::Backend;
use group_admin::GroupChange;
use outgoing::Action;
use supervisor::{EngineStatus, ReceiveEngine};

/// User-facing engine name (flow gap G7).
pub const ENGINE_NAME: &str = "native";

/// The native engine adapter: owns the receive supervisor's engine thread
/// once [`Backend::startup`] spawns it; sends route over the same thread's
/// command channel (U12).
pub struct NativeBackend {
    engine: Option<ReceiveEngine>,
    /// Last wire timestamp handed out (KTD-4): tokens must be strictly
    /// increasing and unique even for two sends inside one millisecond,
    /// both for `pending.sends` correlation and for Signal's own
    /// (sender, timestamp) message identity.
    last_wire_ts: i64,
    /// `/verify` has asked for the identities, and no answer came yet.
    listing: bool,
    files: FileRequests,
    /// The groups that the engine has listed as left.
    left_groups: HashSet<String>,
}

/// Which files the engine is asked for, and when (#1058).
#[derive(Default)]
struct FileRequests {
    /// Everything that waited on the server is here. Before that, files would
    /// only hold up the messages.
    caught_up: bool,
    /// The engine is at work on one.
    fetching: bool,
    /// When siggy last looked for one that is due.
    looked: Option<std::time::Instant>,
}

impl NativeBackend {
    pub fn new() -> Self {
        Self {
            engine: None,
            last_wire_ts: 0,
            listing: false,
            files: FileRequests::default(),
            left_groups: HashSet::new(),
        }
    }

    /// KTD-4 wire timestamp: now, bumped past the previous send when two
    /// land in the same millisecond. The caller-chosen value IS the wire
    /// timestamp natively, so the #480 local→server rewrite no-ops.
    fn next_wire_ts(&mut self) -> i64 {
        let now = chrono::Utc::now().timestamp_millis();
        let ts = now.max(self.last_wire_ts + 1);
        self.last_wire_ts = ts;
        ts
    }

    /// Hand the engine a command that it answers by its token.
    fn queue(
        &mut self,
        command: impl FnOnce(SendToken, u64) -> send::SendCommand,
    ) -> anyhow::Result<SendToken> {
        let wire_ts = self.next_wire_ts();
        let engine = self.engine.as_ref().context("not connected")?;
        let token = SendToken::new(wire_ts.to_string());
        let command = command(token.clone(), wire_ts as u64);
        anyhow::ensure!(engine.send_silent(command), "native engine stopped");
        Ok(token)
    }

    /// Create or change a group. Nothing shows here before the engine has
    /// answered.
    fn change_group(
        &mut self,
        app: &mut App,
        undo: Option<Undo>,
        change: anyhow::Result<GroupChange>,
    ) {
        let sent = change.and_then(|change| {
            self.queue(|token, _| send::SendCommand::ChangeGroup { token, change })
        });
        undo::settle(app, sent, undo);
    }

    /// Send a pin, an unpin, a vote or the end of a poll (#999). The app
    /// shows it already. As with signal-cli the engine answers every one, and
    /// `undo` waits for that; what can't go out has failed right away.
    fn dispatch_action(
        &mut self,
        app: &mut App,
        undo: Option<Undo>,
        conv_id: &str,
        is_group: bool,
        action: Result<Action, &'static str>,
    ) {
        let sent = action.map_err(anyhow::Error::msg).and_then(|action| {
            let again = action.on_another_device(conv_id, &app.account);
            self.queue(|token, timestamp_ms| {
                let kind = match &action {
                    Action::Pin { .. } => "pin",
                    Action::Unpin { .. } => "unpin",
                    Action::Vote { .. } => "vote",
                    Action::EndPoll { .. } => "poll end",
                };
                debug_log::logf(format_args!(
                    "native action {timestamp_ms}: {kind} conv={} group={is_group}",
                    debug_log::mask_phone(conv_id)
                ));
                send::SendCommand::Action(send::OutgoingAction {
                    token,
                    conv_id: conv_id.to_string(),
                    is_group,
                    action,
                    again: Box::new(again),
                    timestamp_ms,
                })
            })
        });
        undo::settle(app, sent, undo);
    }

    /// Publish the app's blocked set to the engine's receive filter (U16
    /// PR C) if it changed. Called on Block/Unblock and on every drain, so
    /// changes that bypass those requests (deleting a blocked conversation
    /// clears its block) reach the engine within a tick too. Equal sets
    /// publish nothing, so the engine is not woken every frame.
    ///
    /// Only siggy's own blocks. presage drops the chats that the phone
    /// blocks itself, and its flags are newer than siggy's copy of them
    /// ([`crate::domain::BlockState::remote`]): with that in the filter
    /// too, a message right after an unblock on the phone could be lost.
    fn mirror_blocked(&self, app: &App) {
        let Some(engine) = &self.engine else { return };
        engine.blocked.send_if_modified(|mirror| {
            if *mirror == app.blocked.conversations {
                false
            } else {
                mirror.clone_from(&app.blocked.conversations);
                true
            }
        });
    }

    /// Instance-free link-state probe, same signature as
    /// `SignalCliBackend::link_state` (plan U5, flow gap G1). Reads the
    /// account's store registration row (#642 U10); note this reflects
    /// LOCAL state - a device unlinked from the phone still reads Linked
    /// until the engine's next connection attempt fails (same caveat as
    /// signal-cli's probe).
    pub async fn link_state(config: &Config) -> LinkState {
        linking::link_state(config).await
    }
}

impl Default for NativeBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// KTD-2 crash recovery: replay journal rows the previous process
/// persisted but never confirmed, through the same pipeline live events
/// use. A row's effects and its deletion commit together
/// ([`apply_journaled`]), and the v16 entry_seq dedup index silences a
/// message that the server delivers again.
fn replay_journal(app: &mut App) {
    let rows = match app.db.journal_pending() {
        Ok(rows) => rows,
        Err(e) => {
            debug_log::logf(format_args!("journal replay: read failed: {e}"));
            return;
        }
    };
    if rows.is_empty() {
        return;
    }
    debug_log::logf(format_args!(
        "journal replay: {} event(s) from previous session",
        rows.len()
    ));
    for (id, payload) in rows {
        match serde_json::from_str::<journal::JournalEvent>(&payload) {
            Ok(event) => {
                apply_journaled(app, id, event.into_signal());
                continue;
            }
            // A row that survived a crash AND a version upgrade whose
            // schema drifted: log and drop (see journal.rs module docs for
            // why this residual window is accepted).
            Err(e) => debug_log::logf(format_args!(
                "journal replay: row {id} unparseable, dropping: {e}"
            )),
        }
        if let Err(e) = app.db.journal_delete(id) {
            debug_log::logf(format_args!("journal replay: delete {id} failed: {e}"));
        }
    }
}

/// Handle an event and delete its journal row in one transaction, so that a
/// crash leaves both or neither (#999). Applying an event twice isn't always
/// silent: a pin's row is stamped with the time it is handled, which the
/// dedup index can't recognise. The transaction is as short as the event's
/// own writes, so the engine thread's journal appends only wait for those.
fn apply_journaled(app: &mut App, id: i64, event: SignalEvent) {
    app.db.begin_batch();
    app.handle_signal_event(event);
    if let Err(e) = app.db.journal_delete(id) {
        debug_log::logf(format_args!("journal delete {id} failed: {e}"));
    }
    app.db.commit_batch();
}

/// A group list doesn't bring back the chat of a group we left: signal-cli's
/// can be old. What does is the "Group updated" that signal-cli reports when
/// we are added again. The engine has no such event, so this is from its
/// list. `left`: what earlier lists called left.
fn reopen_rejoined(app: &mut App, left: &mut HashSet<String>, groups: &[Group]) {
    for group in groups {
        if !group.is_member {
            left.insert(group.id.clone());
        } else if left.remove(&group.id) {
            let now = chrono::Utc::now();
            app.handle_signal_event(SignalEvent::SystemMessage {
                conv_id: group.id.clone(),
                is_group: true,
                body: "Group updated".to_string(),
                timestamp: now,
                timestamp_ms: now.timestamp_millis(),
            });
        }
    }
}

const RECONNECTING: &str = "native engine: reconnecting";

/// Reflect the supervisor's latest connection status into app state.
fn apply_status(app: &mut App, status: &EngineStatus) {
    match status {
        EngineStatus::Connecting => {
            app.startup_status = "Connecting to Signal...".to_string();
        }
        EngineStatus::Connected => {
            app.set_connected();
            app.connection_error = None;
        }
        EngineStatus::Reconnecting { attempt } => {
            app.connected = false;
            app.status_message = format!("{RECONNECTING} (attempt {attempt})...");
        }
        EngineStatus::Terminal(msg) => {
            app.connected = false;
            // Nothing reconnects any more.
            if app.status_message.starts_with(RECONNECTING) {
                app.status_message.clear();
            }
            app.connection_error = Some(msg.clone());
        }
    }
}

/// Reflect the engine's newest status if it wasn't shown yet. This asks the
/// value itself whether it is new: once the supervisor is gone, the
/// receiver's own `has_changed` gives only an error, also when the reason for
/// the stop is still unseen.
fn show_new_status(app: &mut App, engine: &mut ReceiveEngine) -> bool {
    let status = engine.status.borrow_and_update();
    if !status.has_changed() {
        return false;
    }
    apply_status(app, &status);
    true
}

/// Show who is trusted now (#999). A list can come at any time, because keys
/// change at any time, also while the user compares a number. What they then
/// confirm must be what they compared: the same person stays selected, and
/// with another number they are asked to compare again.
fn show_identities(app: &mut App, list: Vec<IdentityInfo>) {
    fn selected(app: &App) -> Option<(String, String)> {
        let identity = app.verify.identities.get(app.verify.index)?;
        Some((identity.person()?.into(), identity.safety_number.clone()))
    }
    let before = selected(app);
    app.handle_signal_event(SignalEvent::IdentityList(list));
    if let Some((person, _)) = &before {
        let mut shown = app.verify.identities.iter();
        if let Some(at) = shown.position(|i| i.person() == Some(person)) {
            app.verify.index = at;
        }
    }
    if app.verify.confirming && selected(app) != before {
        app.verify.confirming = false;
        app.status_message = "The safety number has changed: compare it again".to_string();
    }
}

const STOPPED: &str = "the native engine stopped";

/// The engine is gone and gave no reason.
pub(super) const CRASHED: &str = "native engine stopped unexpectedly";

/// The engine is gone, and what it was asked is unanswered.
fn fail_unanswered(app: &mut App) {
    handlers::outcome::fail_unanswered(app, STOPPED);
    if app.profile.save.take().is_some() {
        handlers::profile::save_failed(app, STOPPED);
    }
    if app.profile.load.take().is_some() {
        app.status_message = own_profile::not_loaded(STOPPED);
    }
}

/// A request can't go out: undo what it changed here, and say why.
fn not_sent(app: &mut App, undo: Option<Undo>, status: String) {
    if let Some(undo) = undo {
        undo::revert(app, undo);
    }
    app.status_message = status;
}

/// How often to look for a missing file that is due.
const FILE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// How long after its message a file is fetched: Signal's servers don't keep
/// it longer.
const FILE_DAYS: i64 = 45;

impl NativeBackend {
    /// Ask the engine for the next missing file, one at a time. Returns
    /// whether there is something new to draw.
    fn request_file(&mut self, app: &mut App) -> bool {
        let Some(engine) = &self.engine else {
            return false;
        };
        let looked = self.files.looked;
        if !self.files.caught_up
            || self.files.fetching
            || !app.connected
            || looked.is_some_and(|at| at.elapsed() < FILE_INTERVAL)
        {
            return false;
        }
        self.files.looked = Some(std::time::Instant::now());
        let now_ms = chrono::Utc::now().timestamp_millis();
        let wanted = match app.db.next_missing_file(now_ms) {
            Ok(Some(wanted)) => wanted,
            Ok(None) => return false,
            Err(e) => {
                debug_log::logf(format_args!("next_missing_file failed: {e}"));
                return false;
            }
        };
        let age = now_ms.saturating_sub(wanted.file.timestamp_ms);
        if age > chrono::Duration::days(FILE_DAYS).num_milliseconds() {
            let result = FetchedFile::Gone;
            app.handle_signal_event(SignalEvent::FileFetched { wanted, result });
            self.files.looked = None;
            return true;
        }
        self.files.fetching = engine.files.send(wanted).is_ok();
        false
    }

    /// Handle the events that wait in the engine's queue. Returns whether
    /// there is something new to draw.
    fn handle_queued(&mut self, app: &mut App) -> bool {
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        let mut changed = false;

        // Deliberately no batch around the loop (plan U6 topology): the engine
        // thread commits a journal append between every stream pull, and a
        // long-held main-thread batch transaction would stall those appends
        // exactly when traffic is heaviest. Native drains commit per
        // event; the batching optimization (#489) stays signal-cli-internal.
        loop {
            match engine.events.try_recv() {
                Ok(engine_event) => {
                    match (engine_event.journal_id, engine_event.event) {
                        (Some(id), event) => apply_journaled(app, id, event),
                        (None, SignalEvent::IdentityList(list)) => {
                            self.listing = false;
                            show_identities(app, list);
                        }
                        (None, event) => {
                            if matches!(&event, SignalEvent::Error(e) if e.starts_with(&send::not_listed("")))
                            {
                                self.listing = false;
                            }
                            if matches!(&event, SignalEvent::RequestFinished { token, .. }
                                if app.profile.load.as_ref() == Some(token))
                            {
                                app.profile.load = None;
                            }
                            match &event {
                                SignalEvent::SyncComplete => {
                                    self.files.caught_up = true;
                                    if let Err(e) = app.db.retry_missing_files() {
                                        debug_log::logf(format_args!(
                                            "retry_missing_files failed: {e}"
                                        ));
                                    }
                                }
                                SignalEvent::FileFetched { .. } => {
                                    self.files.fetching = false;
                                    self.files.looked = None;
                                }
                                SignalEvent::GroupList(groups) => {
                                    reopen_rejoined(app, &mut self.left_groups, groups);
                                }
                                _ => {}
                            }
                            app.handle_signal_event(event);
                        }
                    }
                    changed = true;
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    // The supervisor may have sent its reason after this
                    // tick read the status.
                    changed |= show_new_status(app, engine);
                    // Gone without a reason: it panicked.
                    if app.connection_error.is_none() {
                        apply_status(app, &EngineStatus::Terminal(CRASHED.to_string()));
                        changed = true;
                    }
                    fail_unanswered(app);
                    if std::mem::take(&mut self.listing) {
                        app.status_message = send::not_listed(STOPPED);
                    }
                    break;
                }
                Err(_) => break,
            }
        }
        changed
    }
}

impl Backend for NativeBackend {
    fn display_name(&self) -> &'static str {
        ENGINE_NAME
    }

    /// The others are still to be built (#999).
    fn supports_group_op(&self, op: GroupOp) -> bool {
        match op {
            GroupOp::Create | GroupOp::Rename | GroupOp::Timer | GroupOp::Leave => true,
            GroupOp::AddMember | GroupOp::RemoveMember => false,
        }
    }

    /// No safe block sync (U16 PR C, OPTION 1): the storage service is
    /// read-only to presage, and `SyncMessage.Blocked` replaces the whole
    /// list - which would unblock everything blocked on the phone. Blocks
    /// stay on this device; the engine drops blocked traffic itself (see
    /// [`supervisor`]). Since #777 presage also keeps the phone's blocked
    /// flags from the storage service and silently drops traffic from
    /// those contacts and groups before siggy sees it. The app shows them
    /// as blocked (#895); siggy's own block list is not written there.
    fn supports_block_sync(&self) -> bool {
        false
    }

    /// What was verified here stays on this device ([`identities`]).
    fn supports_verified_sync(&self) -> bool {
        false
    }

    /// Only the about text and emoji can be changed ([`own_profile`]).
    fn supports_profile_name_update(&self) -> bool {
        false
    }

    /// U12: 1:1 messages and username resolution route over the engine
    /// thread's command channel; U13: groups now route as well; U14:
    /// attachments ride the same commands; U15: rich bodies (mentions,
    /// styles, quotes, link previews) too; reactions and remote deletes
    /// route as fire-and-forget commands and edits as token-tracked ones,
    /// matching what the signal-cli adapter does for each. U16: typing and
    /// read receipts route as silent fire-and-forget commands (debug log
    /// only), 1:1 disappearing timers as a reported fire-and-forget one
    /// (a group's goes the way of its other changes), message-request
    /// responses as a reported fire-and-forget sync to our own devices.
    /// Block and unblock send nothing (they stay on this device, app copy
    /// says so) and only update the engine's receive filter. #999: a new poll is a tracked
    /// send, and pins, unpins, votes and poll ends are undone if the engine
    /// says that they failed ([`NativeBackend::dispatch_action`]).
    /// `/verify` needs only the store, and `/profile` can't change the name.
    /// A group is changed once the server says so ([`group_admin`]). What
    /// [`Backend::supports_group_op`] denies never gets to the engine, and
    /// says that (KTD-10 spirit).
    async fn dispatch(&mut self, app: &mut App, req: SendRequest) {
        // For the kinds before #999 the engine reports no outcome that could
        // be waited for: a change is applied once it is queued, and undone if
        // it can't be (#916).
        let undo = undo::of(app, &req);
        if let Some(op) = req.group_op().filter(|op| !self.supports_group_op(*op)) {
            return not_sent(app, undo, op.unsupported());
        }
        match req {
            SendRequest::Message {
                recipient,
                body,
                is_group,
                local_ts_ms,
                mentions,
                text_styles,
                attachment,
                preview,
                quote_timestamp,
                quote_author,
                quote_body,
            } => {
                if self.engine.is_none() {
                    app.status_message = "native engine: not connected".to_string();
                    handlers::signal::mark_send_failed(app, &recipient, local_ts_ms);
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                let token = crate::signal::types::SendToken::new(wire_ts.to_string());
                debug_log::logf(format_args!(
                    "native send: to={} group={is_group} wire_ts={wire_ts} local_ts={local_ts_ms}",
                    debug_log::mask_phone(&recipient)
                ));
                app.pending
                    .sends
                    .insert(token.clone(), (recipient.clone(), local_ts_ms));
                let attachment_path = attachment.clone();
                let rich = outgoing::RichBody::from_request(
                    mentions,
                    text_styles,
                    preview,
                    (quote_timestamp, quote_author, quote_body),
                );
                let command = if is_group {
                    send::SendCommand::GroupMessage {
                        token: token.clone(),
                        group_id: recipient.clone(),
                        body,
                        timestamp_ms: wire_ts as u64,
                        attachment,
                        rich,
                    }
                } else {
                    send::SendCommand::Message {
                        token: token.clone(),
                        recipient: recipient.clone(),
                        body,
                        timestamp_ms: wire_ts as u64,
                        attachment,
                        rich,
                    }
                };
                if engine.commands.send(command).is_err() {
                    // Engine thread gone: no SendFailed event will ever
                    // arrive, mark it here (#486 lesson).
                    app.pending.sends.remove(&token);
                    app.status_message = "native engine: send failed (engine stopped)".to_string();
                    handlers::signal::mark_send_failed(app, &recipient, local_ts_ms);
                } else if let Some(path) = attachment_path {
                    // Paste-cleanup parity with the signal-cli adapter: a
                    // paste temp file is deleted after send confirmation;
                    // the sentinel keeps it alive until then.
                    if path.starts_with(&app.paste_temp_path) {
                        let sentinel = std::time::Instant::now()
                            + std::time::Duration::from_secs(
                                crate::app::PASTE_CLEANUP_SENTINEL_SECS,
                            );
                        app.pending_paste_cleanups
                            .insert(token.clone(), (path, sentinel));
                    }
                }
            }
            SendRequest::Reaction {
                conv_id,
                emoji,
                is_group,
                target_author,
                target_timestamp,
                remove,
                previous,
            } => {
                // The app already applied the reaction locally and in the
                // DB (prepare_reaction_send_emoji). Fire-and-forget: no
                // pending send token, and a failure in the engine only
                // reaches the status bar.
                let Ok(target_timestamp) = u64::try_from(target_timestamp) else {
                    let status = "Reaction not sent: invalid target message";
                    return not_sent(app, undo, status.to_string());
                };
                if self.engine.is_none() {
                    let status = "Reaction not sent: not connected";
                    return not_sent(app, undo, status.to_string());
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                debug_log::logf(format_args!(
                    "native reaction: conv={} group={is_group} remove={remove} wire_ts={wire_ts}",
                    debug_log::mask_phone(&conv_id)
                ));
                let command = send::SendCommand::Reaction(send::OutgoingReaction {
                    previous,
                    conv_id,
                    is_group,
                    emoji,
                    target_author,
                    target_timestamp,
                    remove,
                    timestamp_ms: wire_ts as u64,
                });
                if !engine.send_silent(command) {
                    let status = "Reaction not sent: native engine stopped";
                    not_sent(app, undo, status.to_string());
                }
            }
            SendRequest::Edit {
                recipient,
                body,
                is_group,
                edit_timestamp,
                local_ts_ms,
                mentions,
                text_styles,
                quote_timestamp,
                quote_author,
                quote_body,
            } => {
                // The app already rewrote the body locally and in the DB
                // (try_send_edit). Tracking mirrors signal-cli, which sends
                // an edit as a `send` RPC and registers its id with
                // (recipient, local_ts_ms); here the wire timestamp is the
                // token (KTD-4).
                let Ok(target_timestamp) = u64::try_from(edit_timestamp) else {
                    let why = crate::signal::types::SendFailure {
                        error: Some("invalid target message".to_string()),
                        ..Default::default()
                    };
                    handlers::outcome::edit_failed(app, &recipient, local_ts_ms, &why);
                    return;
                };
                if self.engine.is_none() {
                    let why = crate::signal::types::SendFailure {
                        error: Some("not connected".to_string()),
                        ..Default::default()
                    };
                    handlers::outcome::edit_failed(app, &recipient, local_ts_ms, &why);
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                let token = crate::signal::types::SendToken::new(wire_ts.to_string());
                debug_log::logf(format_args!(
                    "native edit: to={} group={is_group} target={edit_timestamp} wire_ts={wire_ts}",
                    debug_log::mask_phone(&recipient)
                ));
                app.pending
                    .sends
                    .insert(token.clone(), (recipient.clone(), local_ts_ms));
                let rich = outgoing::RichBody::from_request(
                    mentions,
                    text_styles,
                    None,
                    (quote_timestamp, quote_author, quote_body),
                );
                let command = send::SendCommand::Edit(send::OutgoingEdit {
                    token: token.clone(),
                    recipient: recipient.clone(),
                    is_group,
                    target_timestamp,
                    body,
                    rich,
                    timestamp_ms: wire_ts as u64,
                });
                if engine.commands.send(command).is_err() {
                    app.pending.sends.remove(&token);
                    let why = crate::signal::types::SendFailure {
                        error: Some("native engine stopped".to_string()),
                        ..Default::default()
                    };
                    handlers::outcome::edit_failed(app, &recipient, local_ts_ms, &why);
                }
            }
            SendRequest::RemoteDelete {
                recipient,
                is_group,
                target_timestamp,
            } => {
                // Fire-and-forget: no pending send token, failures in the
                // engine reach the status bar. The message is deleted here
                // once the request is queued.
                let Ok(target_timestamp) = u64::try_from(target_timestamp) else {
                    app.status_message = "Delete not sent: invalid target message".to_string();
                    return;
                };
                if self.engine.is_none() {
                    app.status_message = "Delete not sent: not connected".to_string();
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                debug_log::logf(format_args!(
                    "native delete: to={} group={is_group} target={target_timestamp} wire_ts={wire_ts}",
                    debug_log::mask_phone(&recipient)
                ));
                let command = send::SendCommand::RemoteDelete(send::OutgoingDelete {
                    recipient,
                    is_group,
                    target_timestamp,
                    timestamp_ms: wire_ts as u64,
                });
                if !engine.send_silent(command) {
                    app.status_message = "Delete not sent: native engine stopped".to_string();
                } else if let Some(undo) = undo {
                    undo::apply(app, undo);
                }
            }
            SendRequest::Typing {
                recipient,
                is_group,
                stop,
            } => {
                // Silent by agreement (U16): typing fires on every typing
                // burst, failures are frequent offline and not actionable.
                // Not connected / engine gone: drop it quietly.
                if self.engine.is_none() {
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                let command = send::SendCommand::Typing(send::OutgoingTyping {
                    conv_id: recipient,
                    is_group,
                    stop,
                    timestamp_ms: wire_ts as u64,
                });
                if engine.commands.send(command).is_err() {
                    debug_log::logf(format_args!("native typing: engine stopped"));
                }
            }
            SendRequest::ReadReceipt(ReadReceipt {
                recipient,
                timestamps,
                ..
            }) => {
                // Like the signal-cli adapter's sendReceipt: no tracking,
                // failures reach the debug log only. `send_read_receipts`
                // was already honored app-side before this was queued.
                let timestamps: Vec<u64> = timestamps
                    .into_iter()
                    .filter_map(|ts| u64::try_from(ts).ok())
                    .collect();
                if timestamps.is_empty() {
                    return;
                }
                if self.engine.is_none() {
                    debug_log::logf(format_args!("native read receipt: not connected"));
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                let command = send::SendCommand::ReadReceipt {
                    sender: recipient,
                    timestamps,
                    timestamp_ms: wire_ts as u64,
                };
                if engine.commands.send(command).is_err() {
                    debug_log::logf(format_args!("native read receipt: engine stopped"));
                }
            }
            SendRequest::ReadSync { messages } => {
                // #861: one sync per batch to our own devices. Silent like
                // receipts. Unlike signal-cli (whose sendReceipt carries
                // the sync, so it only syncs when receipts are on), this
                // also runs with send_read_receipts off.
                let messages: Vec<(String, u64)> = messages
                    .into_iter()
                    .filter_map(|(author, ts)| Some((author, u64::try_from(ts).ok()?)))
                    .collect();
                if messages.is_empty() {
                    return;
                }
                if self.engine.is_none() {
                    debug_log::logf(format_args!("native read sync: not connected"));
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                let command = send::SendCommand::ReadSync {
                    messages,
                    timestamp_ms: wire_ts as u64,
                };
                if engine.commands.send(command).is_err() {
                    debug_log::logf(format_args!("native read sync: engine stopped"));
                }
            }
            SendRequest::UpdateExpiration {
                conv_id,
                is_group,
                seconds,
            } => {
                if is_group {
                    let group_id = conv_id;
                    let change = u32::try_from(seconds)
                        .map(|seconds| GroupChange::Timer { group_id, seconds })
                        .context("invalid duration");
                    return self.change_group(app, undo, change);
                }
                // Fire-and-forget: the timer changes here, with its status,
                // once the request is queued, and a failure in the engine
                // only reaches the status bar.
                let Ok(wire_seconds) = u32::try_from(seconds) else {
                    app.status_message =
                        "Disappearing timer not sent: invalid duration".to_string();
                    return;
                };
                if self.engine.is_none() {
                    app.status_message = "Disappearing timer not sent: not connected".to_string();
                    return;
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                debug_log::logf(format_args!(
                    "native timer: to={} seconds={wire_seconds} wire_ts={wire_ts}",
                    debug_log::mask_phone(&conv_id)
                ));
                let command = send::SendCommand::ExpirationTimer(send::OutgoingTimer {
                    recipient: conv_id,
                    seconds: wire_seconds,
                    timestamp_ms: wire_ts as u64,
                });
                if !engine.send_silent(command) {
                    app.status_message =
                        "Disappearing timer not sent: native engine stopped".to_string();
                } else if let Some(undo) = undo {
                    undo::succeed(app, undo);
                }
            }
            SendRequest::MessageRequestResponse {
                recipient,
                is_group,
                response_type,
            } => {
                // The app already accepted or deleted the conversation
                // locally; fire-and-forget with the optimistic status once
                // queued, failures in the engine reach the status bar.
                let what = send::MESSAGE_REQUEST_RESPONSE;
                let Some(response) = send::RequestResponse::parse(&response_type) else {
                    app.status_message =
                        format!("{what} not sent: unsupported response '{response_type}'");
                    return;
                };
                if self.engine.is_none() {
                    return not_sent(app, undo, format!("{what} not sent: not connected"));
                }
                let wire_ts = self.next_wire_ts();
                let engine = self.engine.as_ref().expect("checked above");
                debug_log::logf(format_args!(
                    "native request response: {response_type} for {} group={is_group} wire_ts={wire_ts}",
                    debug_log::mask_phone(&recipient)
                ));
                let command =
                    send::SendCommand::MessageRequestResponse(send::OutgoingRequestResponse {
                        recipient,
                        is_group,
                        response,
                        timestamp_ms: wire_ts as u64,
                    });
                if !engine.send_silent(command) {
                    not_sent(app, undo, format!("{what} not sent: native engine stopped"));
                } else if let Some(undo) = undo {
                    undo::succeed(app, undo);
                }
            }
            SendRequest::Block { .. } | SendRequest::Unblock { .. } => {
                // OPTION 1 (#643 decisions): no wire call at all - never
                // SyncMessage.Blocked (a full-list replace would unblock
                // everything blocked on the phone), no MRR BLOCK. The app
                // already applied the change locally and set the
                // this-device-only copy; all that is left is the engine's
                // receive filter.
                self.mirror_blocked(app);
            }
            SendRequest::ResolveUsername { username } => match &self.engine {
                Some(engine) => {
                    if engine
                        .commands
                        .send(send::SendCommand::ResolveUsername { username })
                        .is_err()
                    {
                        app.pending.username_resolve = None;
                        app.status_message =
                            "Username lookup failed: native engine stopped".to_string();
                    }
                }
                None => {
                    app.pending.username_resolve = None;
                    app.status_message = "Username lookup failed: not connected".to_string();
                }
            },
            SendRequest::Pin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
                pin_duration,
            } => {
                let action = Action::pin(target_author, target_timestamp, pin_duration);
                self.dispatch_action(app, undo, &recipient, is_group, action);
            }
            SendRequest::Unpin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
            } => {
                let action = Action::unpin(target_author, target_timestamp);
                self.dispatch_action(app, undo, &recipient, is_group, action);
            }
            SendRequest::PollVote {
                recipient,
                is_group,
                poll_author,
                poll_timestamp,
                option_indexes,
                vote_count,
                undo: _,
            } => {
                let conv = app.store.conversations.get_mut(&recipient);
                let options = conv
                    .and_then(|conv| conv.poll_at_mut(poll_timestamp)?.poll_data.as_ref())
                    .map(|poll| poll.options.len());
                let action = Action::vote(
                    poll_author,
                    poll_timestamp,
                    &option_indexes,
                    vote_count,
                    options,
                );
                self.dispatch_action(app, undo, &recipient, is_group, action);
            }
            SendRequest::PollTerminate {
                recipient,
                is_group,
                poll_timestamp,
            } => {
                let action = Action::end_poll(poll_timestamp);
                self.dispatch_action(app, undo, &recipient, is_group, action);
            }
            SendRequest::PollCreate {
                recipient,
                is_group,
                question,
                options,
                allow_multiple,
                local_ts_ms,
            } => {
                let poll = outgoing::Poll {
                    question,
                    options,
                    allow_multiple,
                };
                if let Err(e) = poll.check() {
                    let why = SendFailure {
                        error: Some(e),
                        ..Default::default()
                    };
                    handlers::outcome::failed(app, &recipient, local_ts_ms, &why);
                    return;
                }
                let sent = self.queue(|token, timestamp_ms| {
                    debug_log::logf(format_args!(
                        "native poll: to={} group={is_group} wire_ts={timestamp_ms} \
                         local_ts={local_ts_ms}",
                        debug_log::mask_phone(&recipient)
                    ));
                    send::SendCommand::PollCreate(send::OutgoingPoll {
                        token,
                        recipient: recipient.clone(),
                        is_group,
                        poll,
                        timestamp_ms,
                    })
                });
                match sent {
                    Ok(token) => {
                        app.pending.sends.insert(token, (recipient, local_ts_ms));
                    }
                    Err(e) => {
                        app.status_message = format!("poll error: {e}");
                        handlers::signal::mark_send_failed(app, &recipient, local_ts_ms);
                    }
                }
            }
            SendRequest::ListIdentities => {
                // Whose numbers will be on the screen: the open chat's.
                let chat = app.active_conversation.as_ref();
                let group = chat.and_then(|id| app.store.groups.get(id));
                let people = match group {
                    Some(group) => group.members.clone(),
                    None => chat.cloned().into_iter().collect(),
                };
                match self.queue(|_, _| send::SendCommand::ListIdentities { people }) {
                    Ok(_) => self.listing = true,
                    Err(e) => app.status_message = send::not_listed(&e.to_string()),
                }
            }
            SendRequest::TrustIdentity {
                recipient,
                safety_number,
            } => {
                let name = app.store.person_name(&recipient).unwrap_or(&recipient);
                let undo = Undo::Report {
                    waiting: Some(format!("Verifying {name}...")),
                    done: format!("Verified {name} on this device only (your phone isn't told)"),
                    failed: format!("{name} not verified"),
                    changes_group: false,
                };
                let sent = self.queue(|token, _| send::SendCommand::TrustIdentity {
                    token,
                    recipient,
                    safety_number,
                });
                undo::settle(app, sent, Some(undo));
            }
            SendRequest::SendAnyway { people } => {
                let names: Vec<&str> = people
                    .iter()
                    .map(|(id, _)| app.store.person_name(id).unwrap_or(id))
                    .collect();
                let names = names.join(", ");
                let undo = Undo::Report {
                    waiting: None,
                    done: format!(
                        "You can send to {names} until the number changes again. \
                         Resend what failed from its action menu"
                    ),
                    failed: format!("Still held for {names}"),
                    changes_group: false,
                };
                let sent = self.queue(|token, _| send::SendCommand::SendAnyway { token, people });
                undo::settle(app, sent, Some(undo));
            }
            SendRequest::LoadProfile => {
                match self.queue(|token, _| send::SendCommand::LoadProfile { token }) {
                    Ok(token) => app.profile.load = Some(token),
                    Err(e) => app.status_message = own_profile::not_loaded(&e.to_string()),
                }
            }
            SendRequest::UpdateProfile { changes } => {
                let change = own_profile::AboutChange::from_changes(changes);
                let sent = change.map_err(anyhow::Error::msg).and_then(|change| {
                    self.queue(|token, _| send::SendCommand::UpdateAbout { token, change })
                });
                match sent {
                    Ok(token) => app.profile.save = Some(token),
                    Err(e) => handlers::profile::save_failed(app, &e.to_string()),
                }
            }
            SendRequest::CreateGroup { name } => {
                self.change_group(app, undo, Ok(GroupChange::Create { name }));
            }
            SendRequest::RenameGroup { group_id, name } => {
                self.change_group(app, undo, Ok(GroupChange::Rename { group_id, name }));
            }
            SendRequest::LeaveGroup { group_id } => {
                self.change_group(app, undo, Ok(GroupChange::Leave { group_id }));
            }
            other => {
                let reason = format!(
                    "native engine: {} not implemented yet (#642)",
                    other.kind_name()
                );
                not_sent(app, undo, reason);
            }
        }
    }

    async fn startup(&mut self, app: &mut App) {
        // Replay before the supervisor spawns so recovered rows cannot
        // interleave with fresh appends.
        replay_journal(app);

        app.sweep_expired_messages();

        // G5: loading ends with the store load - the DB read (before
        // startup) plus the replay above. There is no RPC round-trip to
        // wait for; the notification-suppressing sync window still runs
        // until QueueEmpty maps to SyncComplete (KTD-5).
        app.loading = false;

        if !store::account_data_exists(&app.account) {
            // Unreachable in the normal flow (the linking gate in main.rs
            // runs first); honest copy instead of a phantom engine if a
            // store vanishes between the gate and here.
            app.connected = false;
            app.connection_error =
                Some("native engine: no linked account store; restart siggy to link".to_string());
            return;
        }

        let journal_db = app.db.path();
        if journal_db.is_none() {
            // In-memory DBs exist only in tests; production siggy.db is
            // always file-backed.
            debug_log::logf(format_args!(
                "native startup: in-memory DB, journaling disabled"
            ));
        }
        match supervisor::spawn(
            store::store_file(&app.account),
            journal_db,
            app.media.download_dir.clone(),
            app.blocked.conversations.clone(),
        ) {
            Ok(engine) => {
                self.engine = Some(engine);
                app.startup_status = "Connecting to Signal...".to_string();
            }
            Err(e) => {
                app.connected = false;
                app.connection_error = Some(format!("native engine failed to start: {e}"));
            }
        }
    }

    fn drain_events(&mut self, app: &mut App) -> bool {
        self.mirror_blocked(app);
        let Some(engine) = self.engine.as_mut() else {
            return false;
        };
        let mut changed = show_new_status(app, engine);
        changed |= self.handle_queued(app);
        changed |= self.request_file(app);
        changed
    }

    /// Reactions, deletes, timers and answers to message requests: only
    /// their failures are reported.
    fn has_silent_requests(&self) -> bool {
        let engine = self.engine.as_ref();
        engine.is_some_and(|engine| engine.silent.are_on_their_way())
    }

    /// The supervisor self-heals on its own thread (indefinite capped
    /// backoff for network-class errors, plan Q4); the main loop's
    /// reconnect machinery belongs to signal-cli's child-process model.
    fn supports_reconnect(&self) -> bool {
        false
    }

    async fn try_reconnect(&mut self, _config: &Config) -> Result<(), String> {
        Err("the native engine reconnects by itself".to_string())
    }

    async fn resync_after_reconnect(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::journal::{JournalEvent, JournalWriter};
    use super::supervisor::{EngineEvent, EngineStatus, ReceiveEngine};
    use super::*;
    use crate::db::Database;
    use crate::signal::types::{SignalEvent, SignalMessage};
    use tokio::sync::{mpsc, watch};

    fn file_backed_app(dir: &std::path::Path) -> App {
        let db = Database::open(&dir.join("siggy-test.db")).unwrap();
        App::new("+10000000000".to_string(), db, &dir.join("config.toml"))
    }

    fn incoming_message() -> SignalMessage {
        SignalMessage {
            source: "+15550001111".into(),
            source_name: Some("Ada".into()),
            source_uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
            timestamp: chrono::DateTime::from_timestamp_millis(1_700_000_000_123).unwrap(),
            body: Some("hello".into()),
            ..Default::default()
        }
    }

    /// Hand-fed channel triple around a test ReceiveEngine: (event sender,
    /// status sender, command receiver, backend).
    fn engine_backend() -> (
        mpsc::UnboundedSender<EngineEvent>,
        watch::Sender<EngineStatus>,
        mpsc::UnboundedReceiver<send::SendCommand>,
        NativeBackend,
    ) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, command_tx));
        (event_tx, status_tx, command_rx, backend)
    }

    fn message_req(recipient: &str, body: &str, local_ts_ms: i64) -> SendRequest {
        SendRequest::Message {
            recipient: recipient.into(),
            body: body.into(),
            is_group: false,
            local_ts_ms,
            mentions: vec![],
            text_styles: vec![],
            attachment: None,
            preview: None,
            quote_timestamp: None,
            quote_author: None,
            quote_body: None,
        }
    }

    fn message_count(app: &App, conv_id: &str) -> usize {
        app.store
            .conversations
            .get(conv_id)
            .map(|c| c.messages.len())
            .unwrap_or(0)
    }

    /// The KTD-2 recovery leg: journaled rows replay through the normal
    /// pipeline on startup, and a replayed row whose effects already
    /// committed is silenced by the v16 dedup index.
    #[tokio::test]
    async fn startup_replays_journal_and_dedups_double_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let db_path = app.db.path().unwrap();

        // The same message journaled twice = the crash-between-commit-and-
        // delete window plus the redelivered envelope, worst case.
        let writer = JournalWriter::open(&db_path).unwrap();
        let event = SignalEvent::MessageReceived(incoming_message());
        let journaled = JournalEvent::from_signal(&event).unwrap();
        writer.append(&journaled).unwrap();
        writer.append(&journaled).unwrap();

        let mut backend = NativeBackend::new();
        backend.startup(&mut app).await;

        assert_eq!(
            message_count(&app, "+15550001111"),
            1,
            "duplicate journal rows must collapse to one message"
        );
        assert!(
            app.db.journal_pending().unwrap().is_empty(),
            "replayed rows are deleted"
        );
        assert!(!app.loading, "G5: loading clears on store load");
        // No native store for this account: honest terminal copy, no engine.
        assert!(app.connection_error.is_some());
        assert!(backend.engine.is_none());
    }

    /// #860: a chat deleted on the phone, delivered several times around a
    /// crash. The message after it stays, and so does the chat.
    #[tokio::test]
    async fn a_replayed_chat_delete_keeps_the_newer_message() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let first = incoming_message();
        let chat = first.source.clone();
        let sent = first.timestamp.timestamp_millis();
        let delete = SignalEvent::ChatDeleteForMeReceived {
            conv_id: chat.clone(),
            recent: vec![(chat.clone(), sent)],
            recent_lasting: vec![],
            is_full_delete: true,
        };
        let newer = SignalMessage {
            timestamp: chrono::DateTime::from_timestamp_millis(sent + 1).unwrap(),
            body: Some("newer".into()),
            ..incoming_message()
        };
        let writer = JournalWriter::open(&app.db.path().unwrap()).unwrap();
        let first = SignalEvent::MessageReceived(first);
        let newer = SignalEvent::MessageReceived(newer);
        for event in [&first, &delete, &delete, &newer, &delete] {
            let journaled = JournalEvent::from_signal(event).expect("journaled");
            writer.append(&journaled).unwrap();
        }

        NativeBackend::new().startup(&mut app).await;

        assert!(app.db.journal_pending().unwrap().is_empty());
        let mut restarted = file_backed_app(dir.path());
        restarted.load_from_db().unwrap();
        for app in [&app, &restarted] {
            let messages = &app.store.conversations[&chat].messages;
            let bodies: Vec<_> = messages.iter().map(|m| m.body.as_str()).collect();
            assert_eq!(bodies, ["newer"]);
        }
    }

    #[tokio::test]
    async fn startup_with_unparseable_journal_row_drops_it_and_continues() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let db_path = app.db.path().unwrap();

        let writer = JournalWriter::open(&db_path).unwrap();
        writer
            .append(
                &JournalEvent::from_signal(&SignalEvent::MessageReceived(incoming_message()))
                    .unwrap(),
            )
            .unwrap();
        // Simulate version skew: a second row whose payload no current
        // variant matches (as if written by a different build).
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO native_journal (payload) VALUES ('{\"FutureVariant\":{}}')",
            [],
        )
        .unwrap();
        drop(conn);

        let mut backend = NativeBackend::new();
        backend.startup(&mut app).await;

        assert_eq!(message_count(&app, "+15550001111"), 1);
        assert!(
            app.db.journal_pending().unwrap().is_empty(),
            "unparseable rows are dropped, not wedged"
        );
    }

    /// Live drain: handle the event, then delete its journal row - and no
    /// batching wraps the loop (autocommit visibility is what the engine
    /// thread's busy_timeout relies on).
    #[tokio::test]
    async fn drain_handles_event_then_deletes_journal_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let db_path = app.db.path().unwrap();

        let writer = JournalWriter::open(&db_path).unwrap();
        let event = SignalEvent::MessageReceived(incoming_message());
        let id = writer
            .append(&JournalEvent::from_signal(&event).unwrap())
            .unwrap();

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (_status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
        let (_command_tx, _command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, _command_tx));

        event_tx
            .send(EngineEvent {
                journal_id: Some(id),
                event,
            })
            .unwrap();

        assert!(backend.drain_events(&mut app));
        assert_eq!(message_count(&app, "+15550001111"), 1);
        assert!(
            app.db.journal_pending().unwrap().is_empty(),
            "journal row deleted after the event was handled"
        );
    }

    #[tokio::test]
    async fn drain_reflects_engine_status_transitions() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());

        let (_event_tx, event_rx) = mpsc::unbounded_channel();
        let (status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
        let (_command_tx, _command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, _command_tx));

        status_tx.send(EngineStatus::Connected).unwrap();
        assert!(backend.drain_events(&mut app));
        assert!(app.connected);
        assert!(app.connection_error.is_none());

        status_tx
            .send(EngineStatus::Reconnecting { attempt: 3 })
            .unwrap();
        backend.drain_events(&mut app);
        assert!(!app.connected);
        assert!(app.status_message.contains("attempt 3"));

        status_tx
            .send(EngineStatus::Terminal("relink needed".into()))
            .unwrap();
        backend.drain_events(&mut app);
        assert!(!app.connected);
        assert_eq!(app.connection_error.as_deref(), Some("relink needed"));
    }

    #[tokio::test]
    async fn drain_reports_supervisor_death_without_terminal_status() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        app.connected = true;

        let (event_tx, event_rx) = mpsc::unbounded_channel::<EngineEvent>();
        let (_status_tx, status_rx) = watch::channel(EngineStatus::Connected);
        let (_command_tx, _command_rx) = mpsc::unbounded_channel();
        let mut backend = NativeBackend::new();
        backend.engine = Some(ReceiveEngine::for_test(event_rx, status_rx, _command_tx));
        drop(event_tx); // supervisor panicked: channel closes with no Terminal

        backend.drain_events(&mut app);
        assert!(!app.connected);
        assert_eq!(
            app.connection_error.as_deref(),
            Some("native engine stopped unexpectedly")
        );
    }

    /// The supervisor can send its reason and exit between two ticks. The
    /// reason must still arrive, and so must the messages before it.
    #[tokio::test]
    async fn the_reason_arrives_after_the_engine_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (event_tx, status_tx, command_rx, mut backend) = engine_backend();
        status_tx
            .send(EngineStatus::Reconnecting { attempt: 1 })
            .unwrap();
        backend.drain_events(&mut app);
        assert!(app.status_message.contains("reconnecting"));

        let message = incoming_message();
        let chat = message.source.clone();
        let event = SignalEvent::MessageReceived(message);
        let journal_id = None;
        event_tx.send(EngineEvent { journal_id, event }).unwrap();
        status_tx
            .send(EngineStatus::Terminal("relink needed".into()))
            .unwrap();
        drop((event_tx, status_tx, command_rx));

        assert!(backend.drain_events(&mut app));
        assert_eq!(app.connection_error.as_deref(), Some("relink needed"));
        assert!(!app.connected);
        assert_eq!(message_count(&app, &chat), 1);
        assert!(
            !app.status_message.contains("reconnecting"),
            "{}",
            app.status_message
        );
        // Later ticks keep the reason.
        backend.drain_events(&mut app);
        assert_eq!(app.connection_error.as_deref(), Some("relink needed"));
    }

    /// The same, but the engine exits after this tick has read the status
    /// and before it reads the queue.
    #[tokio::test]
    async fn the_reason_arrives_if_the_engine_exits_during_a_tick() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (event_tx, status_tx, command_rx, mut backend) = engine_backend();
        assert!(!show_new_status(&mut app, backend.engine.as_mut().unwrap()));

        let message = incoming_message();
        let chat = message.source.clone();
        let event = SignalEvent::MessageReceived(message);
        let journal_id = None;
        event_tx.send(EngineEvent { journal_id, event }).unwrap();
        status_tx
            .send(EngineStatus::Terminal("relink needed".into()))
            .unwrap();
        drop((event_tx, status_tx, command_rx));

        assert!(backend.handle_queued(&mut app));
        assert_eq!(app.connection_error.as_deref(), Some("relink needed"));
        assert_eq!(message_count(&app, &chat), 1);
    }

    /// A panic while reconnecting: no reason comes, and nothing reconnects.
    #[tokio::test]
    async fn a_crash_while_reconnecting_shows_only_the_crash() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (event_tx, status_tx, command_rx, mut backend) = engine_backend();
        status_tx
            .send(EngineStatus::Reconnecting { attempt: 1 })
            .unwrap();
        backend.drain_events(&mut app);
        drop((event_tx, status_tx, command_rx));

        assert!(backend.drain_events(&mut app), "the error must be drawn");
        assert_eq!(
            app.connection_error.as_deref(),
            Some("native engine stopped unexpectedly")
        );
        assert_eq!(app.status_message, "");
    }

    #[tokio::test]
    async fn drain_without_engine_is_a_quiet_noop() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        assert!(!backend.drain_events(&mut app));
    }

    /// A vote that didn't go out must not stay on screen as if it had (#912).
    #[tokio::test]
    async fn a_vote_without_an_engine_is_undone() {
        use crate::signal::types::{PollData, PollOption};
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        let poll_data = PollData {
            question: "Lunch?".to_string(),
            options: vec![PollOption {
                id: 0,
                text: "yes".to_string(),
            }],
            allow_multiple: false,
            closed: false,
        };
        let message = incoming_message();
        let (conv_id, ts) = (message.source.clone(), message.timestamp.timestamp_millis());
        app.handle_signal_event(SignalEvent::PollCreated { message, poll_data });
        app.active_conversation = Some(conv_id.clone());
        app.scroll.focused_index = Some(0);
        app.execute_action_by_hint(crate::app::ActionMenuHint::Vote);
        app.poll_vote.selections = vec![true];
        let vote = app.handle_poll_vote_key(crossterm::event::KeyCode::Enter);
        assert_eq!(app.db.load_poll_votes(&conv_id, ts).unwrap().len(), 1);

        backend.dispatch(&mut app, vote.expect("a vote")).await;

        assert!(app.db.load_poll_votes(&conv_id, ts).unwrap().is_empty());
        let conv = &app.store.conversations[&conv_id];
        assert!(conv.messages[0].poll_votes.is_empty());
        assert_eq!(
            app.status_message,
            "Vote not sent, so it was undone: not connected"
        );
    }

    /// This engine can't change the name yet. Even if the editor isn't told
    /// so, as `main` does (#999), Save says it and doesn't throw the text away
    /// (#917).
    #[tokio::test]
    async fn the_profile_editor_says_that_this_engine_cannot_save_a_name() {
        use crossterm::event::KeyCode;
        let reason = handlers::profile::NAME_READ_ONLY;
        let refusal = format!("Profile update failed: {reason}");
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        app.input.buffer = "/profile".to_string();
        let load = app.handle_input().expect("a request for the profile");
        backend.dispatch(&mut app, load).await;
        let asked = command_rx.try_recv();
        assert!(matches!(asked, Ok(send::SendCommand::LoadProfile { .. })));

        app.status_message.clear();
        let keys = [KeyCode::Enter, KeyCode::Char('A'), KeyCode::Enter];
        for key in keys.into_iter().chain([KeyCode::Down; 4]) {
            assert!(app.handle_profile_key(key).is_none());
        }
        for _ in 0..2 {
            let save = app.handle_profile_key(KeyCode::Enter).expect("a save");
            backend.dispatch(&mut app, save).await;
            assert_eq!(app.status_message, refusal);
            assert!(app.is_overlay(crate::app::OverlayKind::Profile));
        }
        assert!(command_rx.try_recv().is_err());
    }

    // --- U12 dispatch: send routing (KTD-4) ---

    #[tokio::test]
    async fn dispatch_routes_sends_with_strictly_increasing_wire_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        // Two sends in (almost certainly) the same millisecond: KTD-4
        // demands distinct, strictly increasing wire timestamps anyway.
        backend
            .dispatch(&mut app, message_req("+15550001111", "one", 111))
            .await;
        backend
            .dispatch(&mut app, message_req("+15550001111", "two", 222))
            .await;

        let first = match command_rx.try_recv().unwrap() {
            send::SendCommand::Message {
                token,
                body,
                timestamp_ms,
                ..
            } => {
                assert_eq!(body, "one");
                assert_eq!(token.to_string(), timestamp_ms.to_string());
                timestamp_ms
            }
            _ => panic!("expected Message command"),
        };
        let second = match command_rx.try_recv().unwrap() {
            send::SendCommand::Message { timestamp_ms, .. } => timestamp_ms,
            _ => panic!("expected Message command"),
        };
        assert!(
            second > first,
            "wire timestamps must be strictly increasing: {first} then {second}"
        );
        assert_eq!(
            app.pending.sends.len(),
            2,
            "both sends registered for confirmation correlation"
        );
    }

    #[tokio::test]
    async fn dispatch_routes_group_messages_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        let mut group = message_req("Z3JvdXBpZA==", "hi group", 1);
        if let SendRequest::Message { is_group, .. } = &mut group {
            *is_group = true;
        }
        backend.dispatch(&mut app, group).await;

        let command = command_rx
            .try_recv()
            .expect("group send reaches the engine");
        let send::SendCommand::GroupMessage { group_id, body, .. } = command else {
            panic!("expected GroupMessage command");
        };
        assert_eq!(group_id, "Z3JvdXBpZA==");
        assert_eq!(body, "hi group");
        assert_eq!(
            app.pending.sends.len(),
            1,
            "group send registered for confirmation correlation"
        );
    }

    #[tokio::test]
    async fn dispatch_routes_attachments_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        let mut with_attachment = message_req("+15550001111", "caption", 1);
        if let SendRequest::Message { attachment, .. } = &mut with_attachment {
            *attachment = Some(std::path::PathBuf::from("/tmp/x.png"));
        }
        backend.dispatch(&mut app, with_attachment).await;
        let send::SendCommand::Message {
            attachment, body, ..
        } = command_rx
            .try_recv()
            .expect("attachment send reaches the engine")
        else {
            panic!("expected Message command");
        };
        assert_eq!(
            attachment.as_deref(),
            Some(std::path::Path::new("/tmp/x.png"))
        );
        assert_eq!(body, "caption");

        let mut group = message_req("Z3JvdXBpZA==", "hi", 2);
        if let SendRequest::Message {
            is_group,
            attachment,
            ..
        } = &mut group
        {
            *is_group = true;
            *attachment = Some(std::path::PathBuf::from("/tmp/y.jpg"));
        }
        backend.dispatch(&mut app, group).await;
        let send::SendCommand::GroupMessage { attachment, .. } = command_rx
            .try_recv()
            .expect("group attachment reaches the engine")
        else {
            panic!("expected GroupMessage command");
        };
        assert_eq!(
            attachment.as_deref(),
            Some(std::path::Path::new("/tmp/y.jpg"))
        );
        assert_eq!(app.pending.sends.len(), 2);
    }

    const BOB_ACI: &str = "0f0f0f0f-1111-2222-3333-444444444444";

    fn rich_req(recipient: &str, is_group_flag: bool) -> SendRequest {
        let mut req = message_req(recipient, "hey \u{FFFC} look", 1);
        if let SendRequest::Message {
            is_group,
            mentions,
            text_styles,
            preview,
            quote_timestamp,
            quote_author,
            quote_body,
            ..
        } = &mut req
        {
            *is_group = is_group_flag;
            *mentions = vec![(4, BOB_ACI.into())];
            *text_styles = vec![(6, 4, crate::signal::types::StyleType::Italic)];
            *preview = Some(crate::signal::types::LinkPreview {
                url: "https://example.com".into(),
                title: Some("Example".into()),
                description: Some("desc".into()),
                image_path: None,
                image_created_by_siggy: false,
            });
            *quote_timestamp = Some(1_699_999_990_000);
            *quote_author = Some("+15559876543".into());
            *quote_body = Some("original".into());
        }
        req
    }

    fn assert_rich_carried(rich: &outgoing::RichBody) {
        assert_eq!(rich.mentions, vec![(4, BOB_ACI.to_string())]);
        assert_eq!(
            rich.text_styles,
            vec![(6, 4, crate::signal::types::StyleType::Italic)]
        );
        assert_eq!(
            rich.quote,
            Some(outgoing::QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: "+15559876543".into(),
                body: "original".into(),
            })
        );
        let preview = rich.preview.as_ref().expect("preview carried");
        assert_eq!(preview.url, "https://example.com");
        assert_eq!(preview.title.as_deref(), Some("Example"));
        assert_eq!(preview.description.as_deref(), Some("desc"));
    }

    /// U15: mentions, styles, quote and preview are no longer dropped at
    /// the adapter boundary - they reach the engine command channel.
    #[tokio::test]
    async fn dispatch_carries_rich_fields_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        backend
            .dispatch(&mut app, rich_req("+15550001111", false))
            .await;
        let send::SendCommand::Message { rich, body, .. } = command_rx.try_recv().unwrap() else {
            panic!("expected Message command");
        };
        assert_eq!(body, "hey \u{FFFC} look");
        assert_rich_carried(&rich);

        backend
            .dispatch(&mut app, rich_req("Z3JvdXBpZA==", true))
            .await;
        let send::SendCommand::GroupMessage { rich, .. } = command_rx.try_recv().unwrap() else {
            panic!("expected GroupMessage command");
        };
        assert_rich_carried(&rich);
    }

    /// Composer → engine, end to end: the mention offset and style range
    /// the composer computes (UTF-16, emoji before them) land on the
    /// placeholder and the styled word in the DataMessage the builder
    /// makes from the command.
    #[tokio::test]
    async fn composer_rich_text_reaches_the_wire_at_utf16_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        app.store
            .get_or_create_conversation("+15550001111", "Bob", false, &app.db);
        app.active_conversation = Some("+15550001111".to_string());
        app.autocomplete.pending_mentions = vec![("Bob".to_string(), Some(BOB_ACI.to_string()))];
        app.input.buffer = "👋🏽 hi @Bob *look*".to_string();
        app.input.cursor = app.input.buffer.len();

        let req = app.handle_input().expect("composer produced a send");
        backend.dispatch(&mut app, req).await;
        let send::SendCommand::Message {
            body,
            rich,
            timestamp_ms,
            ..
        } = command_rx.try_recv().unwrap()
        else {
            panic!("expected Message command");
        };

        let wire = outgoing::resolve_rich(&rich, |key| key.parse().ok(), None);
        let dm = outgoing::data_message(body, timestamp_ms, vec![], wire);
        let units: Vec<u16> = dm.body.as_deref().unwrap().encode_utf16().collect();
        let [mention, style] = &dm.body_ranges[..] else {
            panic!("expected one mention and one style: {:?}", dm.body_ranges);
        };
        let at = |r: &presage::libsignal_service::proto::BodyRange| {
            let start = r.start.unwrap() as usize;
            String::from_utf16(&units[start..start + r.length.unwrap() as usize]).unwrap()
        };
        assert_eq!(at(mention), "\u{FFFC}");
        assert_eq!(
            mention.associated_value,
            Some(
                presage::libsignal_service::proto::body_range::AssociatedValue::MentionAci(
                    BOB_ACI.to_string()
                )
            )
        );
        assert_eq!(at(style), "look");
    }

    #[tokio::test]
    async fn dispatch_with_dead_engine_thread_fails_the_send_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
        drop(command_rx); // engine thread died

        backend
            .dispatch(&mut app, message_req("+15550001111", "hi", 1))
            .await;
        assert!(
            app.pending.sends.is_empty(),
            "no confirmation will ever arrive; the pending entry must not leak"
        );
        assert!(app.status_message.contains("engine stopped"));
    }

    #[tokio::test]
    async fn dispatch_without_engine_reports_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        backend
            .dispatch(&mut app, message_req("+15550001111", "hi", 1))
            .await;
        assert_eq!(app.status_message, "native engine: not connected");
    }

    #[tokio::test]
    async fn dispatch_routes_username_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        backend
            .dispatch(
                &mut app,
                SendRequest::ResolveUsername {
                    username: "ada.42".into(),
                },
            )
            .await;
        assert!(matches!(
            command_rx.try_recv().unwrap(),
            send::SendCommand::ResolveUsername { username } if username == "ada.42"
        ));
    }

    // --- U16: typing and read receipts ---

    fn typing_req(recipient: &str, is_group: bool, stop: bool) -> SendRequest {
        SendRequest::Typing {
            recipient: recipient.into(),
            is_group,
            stop,
        }
    }

    /// Typing routes to the engine for 1:1 and groups, START before STOP
    /// with increasing wire timestamps, and never touches the status bar
    /// (it used to hit the unrouted arm twice per typing burst).
    #[tokio::test]
    async fn dispatch_routes_typing_to_the_engine_silently() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();

        backend
            .dispatch(&mut app, typing_req("+15550001111", false, false))
            .await;
        backend
            .dispatch(&mut app, typing_req("+15550001111", false, true))
            .await;
        backend
            .dispatch(&mut app, typing_req("Z3JvdXBpZA==", true, false))
            .await;

        let mut sent = Vec::new();
        while let Ok(command) = command_rx.try_recv() {
            let send::SendCommand::Typing(t) = command else {
                panic!("expected Typing command");
            };
            sent.push(t);
        }
        let [start, stop, group] = &sent[..] else {
            panic!("expected three typing commands, got {}", sent.len());
        };
        assert_eq!(
            (start.conv_id.as_str(), start.is_group, start.stop),
            ("+15550001111", false, false)
        );
        assert_eq!(
            (stop.conv_id.as_str(), stop.is_group, stop.stop),
            ("+15550001111", false, true)
        );
        assert_eq!(
            (group.conv_id.as_str(), group.is_group, group.stop),
            ("Z3JvdXBpZA==", true, false)
        );
        assert!(start.timestamp_ms < stop.timestamp_ms);
        assert!(stop.timestamp_ms < group.timestamp_ms);
        assert_eq!(app.status_message, status_before, "typing is silent");
        assert!(app.pending.sends.is_empty(), "typing is not token-tracked");
    }

    /// Not connected or engine gone: typing is dropped silently, never a
    /// status line per keystroke burst.
    #[tokio::test]
    async fn typing_without_a_live_engine_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let status_before = app.status_message.clone();

        let mut no_engine = NativeBackend::new();
        no_engine
            .dispatch(&mut app, typing_req("+15550001111", false, false))
            .await;
        assert_eq!(app.status_message, status_before);

        let (_event_tx, _status_tx, command_rx, mut dead) = engine_backend();
        drop(command_rx); // engine thread died
        dead.dispatch(&mut app, typing_req("Z3JvdXBpZA==", true, true))
            .await;
        assert_eq!(app.status_message, status_before);
    }

    /// Read receipts route per sender with the message timestamps; like the
    /// signal-cli adapter, failures never reach the status bar.
    #[tokio::test]
    async fn dispatch_routes_read_receipts_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();

        backend
            .dispatch(
                &mut app,
                SendRequest::ReadReceipt(ReadReceipt {
                    recipient: "+15550001111".into(),
                    timestamps: vec![1_700_000_000_005, 1_700_000_000_006],
                    conv_id: String::new(),
                }),
            )
            .await;
        let send::SendCommand::ReadReceipt {
            sender, timestamps, ..
        } = command_rx.try_recv().expect("receipt reaches the engine")
        else {
            panic!("expected ReadReceipt command");
        };
        assert_eq!(sender, "+15550001111");
        assert_eq!(timestamps, vec![1_700_000_000_005, 1_700_000_000_006]);
        assert_eq!(app.status_message, status_before);

        // No engine / dead engine: dropped with a debug log only.
        let mut no_engine = NativeBackend::new();
        no_engine
            .dispatch(
                &mut app,
                SendRequest::ReadReceipt(ReadReceipt {
                    recipient: "+15550001111".into(),
                    timestamps: vec![1],
                    conv_id: String::new(),
                }),
            )
            .await;
        drop(command_rx);
        backend
            .dispatch(
                &mut app,
                SendRequest::ReadReceipt(ReadReceipt {
                    recipient: "+15550001111".into(),
                    timestamps: vec![1],
                    conv_id: String::new(),
                }),
            )
            .await;
        assert_eq!(app.status_message, status_before);
    }

    /// #861: read syncs route to the engine as one command per batch, with
    /// the (sender, timestamp) pairs as the app named them. Silent like
    /// receipts: nothing reaches the status bar, with or without an engine.
    #[tokio::test]
    async fn dispatch_routes_read_syncs_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();
        let sync = |messages: Vec<(&str, i64)>| SendRequest::ReadSync {
            messages: messages
                .into_iter()
                .map(|(sender, ts)| (sender.to_string(), ts))
                .collect(),
        };

        backend
            .dispatch(
                &mut app,
                sync(vec![
                    ("+15550001111", 1_700_000_000_005),
                    ("Z", -1),
                    ("aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee", 1_700_000_000_006),
                ]),
            )
            .await;
        let send::SendCommand::ReadSync { messages, .. } =
            command_rx.try_recv().expect("read sync reaches the engine")
        else {
            panic!("expected ReadSync command");
        };
        assert_eq!(
            messages,
            vec![
                ("+15550001111".to_string(), 1_700_000_000_005),
                (
                    "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".to_string(),
                    1_700_000_000_006
                ),
            ],
            "a negative timestamp names no message and is dropped"
        );
        assert!(command_rx.try_recv().is_err(), "one command per batch");

        // Nothing addressable: no command at all.
        backend.dispatch(&mut app, sync(vec![("Z", -1)])).await;
        backend.dispatch(&mut app, sync(vec![])).await;
        assert!(command_rx.try_recv().is_err());

        // No engine / dead engine: dropped with a debug log only.
        let mut no_engine = NativeBackend::new();
        no_engine
            .dispatch(&mut app, sync(vec![("+15550001111", 1)]))
            .await;
        drop(command_rx);
        backend
            .dispatch(&mut app, sync(vec![("+15550001111", 1)]))
            .await;
        assert_eq!(app.status_message, status_before);
    }

    /// #484 under native: the local timestamp is not the wire one, and the
    /// engine only confirms (SendTimestamp) after presage's send returns -
    /// which includes a store write and a websocket open AFTER the network
    /// send. A fast phone's delivery receipt can beat it. The receipt
    /// buffers, replays on the confirm, and the message is Delivered live
    /// and after a reload.
    #[tokio::test]
    async fn receipt_before_native_send_confirm_buffers_then_delivers() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("siggy-test.db");
        let config_path = dir.path().join("config.toml");
        let conv = "+15550001111";
        let mut app = file_backed_app(dir.path());
        let (event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        app.store
            .get_or_create_conversation(conv, "Ada", false, &app.db);
        app.active_conversation = Some(conv.to_string());
        app.input.buffer = "hello".to_string();
        app.input.cursor = app.input.buffer.len();
        // Local and wire timestamps can coincide inside one millisecond;
        // push the wire clock ahead so the race is deterministic.
        backend.last_wire_ts = chrono::Utc::now().timestamp_millis() + 60_000;

        let req = app.handle_input().expect("composer produced a send");
        backend.dispatch(&mut app, req).await;
        let send::SendCommand::Message {
            token,
            timestamp_ms: wire,
            ..
        } = command_rx.try_recv().unwrap()
        else {
            panic!("expected Message command");
        };
        let local_ts = app.store.conversations[conv]
            .messages
            .last()
            .unwrap()
            .timestamp_ms;
        assert_ne!(local_ts, wire as i64, "the race needs local != wire");

        let feed = |event| {
            event_tx
                .send(EngineEvent {
                    journal_id: None,
                    event,
                })
                .unwrap()
        };

        // Receipt first (receive stream)...
        feed(SignalEvent::ReceiptReceived {
            sender: conv.to_string(),
            receipt_type: crate::signal::types::ReceiptKind::Delivery,
            timestamps: vec![wire as i64],
        });
        backend.drain_events(&mut app);
        assert_eq!(
            app.store.conversations[conv]
                .messages
                .last()
                .unwrap()
                .status,
            Some(crate::signal::types::MessageStatus::Sending),
            "receipt cannot match before the confirm"
        );
        assert_eq!(app.pending.receipts.len(), 1, "receipt buffered");

        // ...confirm second (send task).
        feed(SignalEvent::SendTimestamp {
            token,
            server_ts: wire as i64,
        });
        backend.drain_events(&mut app);

        let live = app.store.conversations[conv].messages.last().unwrap();
        assert_eq!(live.timestamp_ms, wire as i64);
        assert_eq!(
            live.status,
            Some(crate::signal::types::MessageStatus::Delivered),
            "buffered receipt replayed on the confirm"
        );
        assert!(app.pending.receipts.is_empty());
        drop(app);

        let mut fresh = App::new(
            "+10000000000".to_string(),
            Database::open(&db_path).unwrap(),
            &config_path,
        );
        fresh.load_from_db().unwrap();
        let reloaded = fresh.store.conversations[conv].messages.last().unwrap();
        assert_eq!(reloaded.timestamp_ms, wire as i64);
        assert_eq!(
            reloaded.status,
            Some(crate::signal::types::MessageStatus::Delivered),
            "Delivered survives a reload"
        );
    }

    // --- U16 PR B: disappearing-message timers ---

    fn timer_req(conv_id: &str, is_group: bool, seconds: i64) -> SendRequest {
        SendRequest::UpdateExpiration {
            conv_id: conv_id.into(),
            is_group,
            seconds,
        }
    }

    /// 1:1 timer changes route to the engine on the shared KTD-4 clock,
    /// untracked (fire-and-forget), with signal-cli's optimistic copy.
    #[tokio::test]
    async fn dispatch_routes_1to1_timer_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        backend
            .dispatch(&mut app, timer_req("+15550001111", false, 3600))
            .await;
        let send::SendCommand::ExpirationTimer(set) = command_rx.try_recv().unwrap() else {
            panic!("expected ExpirationTimer command");
        };
        assert_eq!(
            set,
            send::OutgoingTimer {
                recipient: "+15550001111".into(),
                seconds: 3600,
                timestamp_ms: set.timestamp_ms,
            }
        );
        assert_eq!(app.status_message, "Disappearing messages set to 1h");

        backend
            .dispatch(&mut app, timer_req(BOB_ACI, false, 0))
            .await;
        let send::SendCommand::ExpirationTimer(off) = command_rx.try_recv().unwrap() else {
            panic!("expected ExpirationTimer command");
        };
        assert_eq!(off.recipient, BOB_ACI);
        assert_eq!(off.seconds, 0, "off goes out as an explicit zero");
        assert!(off.timestamp_ms > set.timestamp_ms, "KTD-4 clock");
        assert_eq!(app.status_message, "Disappearing messages disabled");
        assert!(app.pending.sends.is_empty(), "no send token");
    }

    #[tokio::test]
    async fn timer_without_engine_reports_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        backend
            .dispatch(&mut app, timer_req("+15550001111", false, 3600))
            .await;
        assert_eq!(
            app.status_message,
            "Disappearing timer not sent: not connected"
        );
    }

    #[tokio::test]
    async fn timer_with_dead_engine_thread_reports_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
        drop(command_rx);
        backend
            .dispatch(&mut app, timer_req("+15550001111", false, 3600))
            .await;
        assert_eq!(
            app.status_message,
            "Disappearing timer not sent: native engine stopped"
        );
    }

    /// A timer the wire field cannot hold is refused, not truncated.
    #[tokio::test]
    async fn out_of_range_timer_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        backend
            .dispatch(
                &mut app,
                timer_req("+15550001111", false, i64::from(u32::MAX) + 1),
            )
            .await;
        assert!(command_rx.try_recv().is_err(), "nothing reaches the engine");
        assert_eq!(
            app.status_message,
            "Disappearing timer not sent: invalid duration"
        );
    }

    /// A message can't change a group's timer, so it goes as a group change.
    #[tokio::test]
    async fn a_group_timer_is_a_group_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        backend
            .dispatch(&mut app, timer_req("Z3JvdXBpZA==", true, 3600))
            .await;
        assert!(matches!(
            command_rx.try_recv().unwrap(),
            send::SendCommand::ChangeGroup {
                change: GroupChange::Timer { group_id, seconds: 3600 },
                ..
            } if group_id == "Z3JvdXBpZA=="
        ));
        assert!(command_rx.try_recv().is_err());
        backend
            .dispatch(&mut app, timer_req("Z3JvdXBpZA==", true, -1))
            .await;
        assert!(command_rx.try_recv().is_err());
        let status = "Disappearing messages not changed: invalid duration";
        assert_eq!(app.status_message, status);
    }

    /// Composer → engine: `/disappearing 1h` on a 1:1 reaches the engine,
    /// and sets the local timer once it is queued.
    #[tokio::test]
    async fn composer_timer_command_reaches_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        app.group_menu.unsupported = backend.unsupported_group_ops();
        let conv = "+15550001111";
        app.store
            .get_or_create_conversation(conv, "Ada", false, &app.db);
        app.active_conversation = Some(conv.to_string());
        app.input.buffer = "/disappearing 1h".to_string();
        app.input.cursor = app.input.buffer.len();

        let req = app.handle_input().expect("timer request");
        backend.dispatch(&mut app, req).await;
        assert_eq!(app.store.conversations[conv].expiration_timer, 3600);
        let send::SendCommand::ExpirationTimer(timer) = command_rx.try_recv().unwrap() else {
            panic!("expected ExpirationTimer command");
        };
        assert_eq!((timer.recipient.as_str(), timer.seconds), (conv, 3600));
        assert_eq!(app.status_message, "Disappearing messages set to 1h");
    }

    // --- U16 PR C: message requests and blocking ---

    fn request_req(recipient: &str, is_group: bool, response_type: &str) -> SendRequest {
        SendRequest::MessageRequestResponse {
            recipient: recipient.into(),
            is_group,
            response_type: response_type.into(),
        }
    }

    fn next_request_response(
        command_rx: &mut mpsc::UnboundedReceiver<send::SendCommand>,
    ) -> send::OutgoingRequestResponse {
        match command_rx.try_recv().expect("command reaches the engine") {
            send::SendCommand::MessageRequestResponse(r) => r,
            _ => panic!("expected MessageRequestResponse command"),
        }
    }

    /// Accept and delete route to the engine untracked, on the KTD-4
    /// clock, with signal-cli's optimistic copy once queued. The group
    /// branch routes too (unreachable from the app today).
    #[tokio::test]
    async fn dispatch_routes_message_request_responses_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();

        backend
            .dispatch(&mut app, request_req("+15550001111", false, "accept"))
            .await;
        let accept = next_request_response(&mut command_rx);
        assert_eq!(
            accept,
            send::OutgoingRequestResponse {
                recipient: "+15550001111".into(),
                is_group: false,
                response: send::RequestResponse::Accept,
                timestamp_ms: accept.timestamp_ms,
            }
        );
        assert_eq!(app.status_message, "Message request accepted");

        backend
            .dispatch(&mut app, request_req(BOB_ACI, false, "delete"))
            .await;
        let delete = next_request_response(&mut command_rx);
        assert_eq!(delete.recipient, BOB_ACI);
        assert_eq!(delete.response, send::RequestResponse::Delete);
        assert!(delete.timestamp_ms > accept.timestamp_ms, "KTD-4 clock");
        assert_eq!(app.status_message, "Message request deleted");

        backend
            .dispatch(&mut app, request_req("Z3JvdXBpZA==", true, "accept"))
            .await;
        let group = next_request_response(&mut command_rx);
        assert!(group.is_group);
        assert_eq!(group.recipient, "Z3JvdXBpZA==");
        assert!(app.pending.sends.is_empty(), "no send token");
    }

    /// Every way a response can fail to go out says so in the status bar,
    /// never with the success copy.
    #[tokio::test]
    async fn message_request_response_failures_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());

        let mut no_engine = NativeBackend::new();
        no_engine
            .dispatch(&mut app, request_req("+15550001111", false, "accept"))
            .await;
        assert_eq!(
            app.status_message,
            "Message request response not sent: not connected"
        );

        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        backend
            .dispatch(&mut app, request_req("+15550001111", false, "block"))
            .await;
        assert!(command_rx.try_recv().is_err(), "nothing reaches the engine");
        assert_eq!(
            app.status_message,
            "Message request response not sent: unsupported response 'block'"
        );

        drop(command_rx); // engine thread died
        backend
            .dispatch(&mut app, request_req("+15550001111", false, "delete"))
            .await;
        assert_eq!(
            app.status_message,
            "Message request response not sent: native engine stopped"
        );
    }

    /// The engine's copy of the blocked set.
    fn mirrored(backend: &NativeBackend) -> std::collections::HashSet<String> {
        backend.engine.as_ref().unwrap().blocked.borrow().clone()
    }

    /// OPTION 1 (#643 decisions): block and unblock never touch the wire
    /// (no SyncMessage.Blocked, no MRR BLOCK) and leave the app's
    /// this-device-only copy alone; they only republish the blocked set to
    /// the engine's receive filter.
    #[tokio::test]
    async fn block_and_unblock_send_nothing_and_mirror_the_set() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let block = || SendRequest::Block {
            recipient: "+15550001111".into(),
            is_group: false,
            previous: false,
        };

        // handle_input already applied the block and set the copy.
        app.blocked.conversations.insert("+15550001111".into());
        app.status_message = "blocked Ada on this device only".into();
        backend.dispatch(&mut app, block()).await;
        assert!(command_rx.try_recv().is_err(), "no wire call");
        assert_eq!(app.status_message, "blocked Ada on this device only");
        assert_eq!(mirrored(&backend), app.blocked.conversations);

        app.blocked.conversations.clear();
        backend
            .dispatch(
                &mut app,
                SendRequest::Unblock {
                    recipient: "+15550001111".into(),
                    is_group: false,
                },
            )
            .await;
        assert!(command_rx.try_recv().is_err(), "no wire call");
        assert!(mirrored(&backend).is_empty(), "unblock reaches the filter");

        // Not connected: still no copy overwrite, nothing to mirror into.
        let mut no_engine = NativeBackend::new();
        app.status_message = "unblocked Ada on this device only".into();
        no_engine.dispatch(&mut app, block()).await;
        assert_eq!(app.status_message, "unblocked Ada on this device only");
    }

    /// Composer → engine: `/block` on native blocks locally with the
    /// honest copy, sends nothing, and reaches the receive filter.
    #[tokio::test]
    async fn composer_block_on_native_is_local_with_honest_copy() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        assert!(!backend.supports_block_sync());
        app.blocked.sync_gated = !backend.supports_block_sync();
        let conv = "+15550001111";
        app.store
            .get_or_create_conversation(conv, "Ada", false, &app.db);
        app.active_conversation = Some(conv.to_string());
        app.input.buffer = "/block".to_string();
        app.input.cursor = app.input.buffer.len();

        let req = app.handle_input().expect("block request");
        backend.dispatch(&mut app, req).await;
        assert!(command_rx.try_recv().is_err(), "no wire call");
        assert_eq!(
            app.status_message,
            "blocked Ada on this device only - the native engine can't sync blocks to your phone yet (#643)"
        );
        assert!(app.blocked.conversations.contains(conv));
        assert!(mirrored(&backend).contains(conv));
    }

    /// The set loaded from the DB reaches the engine (spawn takes it; the
    /// drain reconciles it too), and so does any later change that bypasses
    /// Block/Unblock - deleting a blocked conversation drops it from the
    /// app's set without a request.
    #[tokio::test]
    async fn drain_mirrors_the_blocked_set_from_startup_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        for (id, is_group) in [("+15550001111", false), ("Z3JvdXBpZA==", true)] {
            app.db.upsert_conversation(id, id, is_group).unwrap();
            app.db.set_blocked(id, true).unwrap();
        }
        app.load_from_db().unwrap();
        assert_eq!(app.blocked.conversations.len(), 2, "loaded from the DB");
        let (_event_tx, _status_tx, _command_rx, mut backend) = engine_backend();

        backend.drain_events(&mut app);
        assert_eq!(mirrored(&backend), app.blocked.conversations);

        // An unchanged set does not wake the engine.
        let watcher = backend.engine.as_ref().unwrap().blocked.subscribe();
        backend.drain_events(&mut app);
        assert!(!watcher.has_changed().unwrap(), "no republish when equal");

        app.blocked.conversations.remove("Z3JvdXBpZA==");
        backend.drain_events(&mut app);
        assert!(watcher.has_changed().unwrap());
        assert_eq!(
            mirrored(&backend),
            ["+15550001111".to_string()].into_iter().collect()
        );
    }

    /// The phone's blocks stay out of the engine's filter (#895): presage
    /// drops those chats itself, by flags that are fresher than siggy's copy.
    #[tokio::test]
    async fn the_phones_blocks_are_not_mirrored() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let phone = crate::signal::types::ListedChat {
            ids: vec!["+12025550101".to_string()],
            blocked: Some(true),
        };
        let report = crate::signal::types::BlockReport {
            people: Some(vec![phone]),
            groups: Some(vec![]),
            asked_at: None,
        };
        let sent = event_tx.send(supervisor::EngineEvent {
            journal_id: None,
            event: SignalEvent::BlockList(report),
        });
        assert!(sent.is_ok());
        backend.drain_events(&mut app);
        assert!(app.is_blocked("+12025550101"));
        app.blocked.conversations.insert("+12025550102".to_string());
        backend.drain_events(&mut app);
        assert_eq!(mirrored(&backend), app.blocked.conversations);
        assert_eq!(app.blocked.conversations.len(), 1);
        assert!(command_rx.try_recv().is_err(), "nothing is sent");
    }

    /// The engine reports the blocks before it says that it is connected, so
    /// no receipt has to wait (#1020). Without a report (the store can't be
    /// read) they wait.
    #[tokio::test]
    async fn receipts_go_out_once_connected_if_the_blocks_are_known() {
        for reported in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = file_backed_app(dir.path());
            let (event_tx, status_tx, _command_rx, mut backend) = engine_backend();
            app.queue_single_read_receipt("a chat", "a friend", 1);
            if reported {
                let report = crate::signal::types::BlockReport {
                    people: Some(vec![]),
                    groups: Some(vec![]),
                    asked_at: None,
                };
                let sent = event_tx.send(supervisor::EngineEvent {
                    journal_id: None,
                    event: SignalEvent::BlockList(report),
                });
                assert!(sent.is_ok());
            }
            backend.drain_events(&mut app);
            assert!(app.take_read_receipts().is_empty(), "not connected");
            status_tx.send(EngineStatus::Connected).unwrap();
            backend.drain_events(&mut app);
            assert_eq!(app.take_read_receipts().len(), usize::from(reported));
        }
    }

    // --- U15 PR 2: reactions ---

    fn reaction_req(conv_id: &str, is_group: bool, remove: bool) -> SendRequest {
        SendRequest::Reaction {
            conv_id: conv_id.into(),
            emoji: "👍".into(),
            is_group,
            target_author: "+15559876543".into(),
            target_timestamp: 1_700_000_010_000,
            remove,
            previous: None,
        }
    }

    #[tokio::test]
    async fn dispatch_routes_reactions_to_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();

        backend
            .dispatch(&mut app, reaction_req("+15550001111", false, false))
            .await;
        let send::SendCommand::Reaction(first) = command_rx.try_recv().unwrap() else {
            panic!("expected Reaction command");
        };
        assert_eq!(
            first,
            send::OutgoingReaction {
                previous: None,
                conv_id: "+15550001111".into(),
                is_group: false,
                emoji: "👍".into(),
                target_author: "+15559876543".into(),
                target_timestamp: 1_700_000_010_000,
                remove: false,
                timestamp_ms: first.timestamp_ms,
            }
        );

        backend
            .dispatch(&mut app, reaction_req("Z3JvdXBpZA==", true, true))
            .await;
        let send::SendCommand::Reaction(second) = command_rx.try_recv().unwrap() else {
            panic!("expected Reaction command");
        };
        assert_eq!(second.conv_id, "Z3JvdXBpZA==");
        assert!(second.is_group);
        assert!(second.remove);
        assert!(
            second.timestamp_ms > first.timestamp_ms,
            "reactions take wire timestamps from the same KTD-4 clock"
        );

        assert!(
            app.pending.sends.is_empty(),
            "a reaction registers no send token (no Sent/Failed flips)"
        );
        assert_eq!(
            app.status_message, status_before,
            "no capability copy: reactions are routed now"
        );
    }

    /// #916: what the engine gets shows here, and what never leaves (no
    /// engine, a dead one, or not implemented) is undone or never done.
    #[tokio::test]
    async fn actions_that_never_leave_change_nothing_here() {
        use crate::app::ActionMenuHint;
        use crossterm::event::KeyCode;

        const ADA: &str = "+15550001111";
        const TS: i64 = 1_700_000_010_000;
        type Act = fn(&mut App) -> Option<SendRequest>;
        let acts: [(&str, bool, Act); 5] = [
            ("react", true, |app| app.prepare_reaction_send_emoji("👍")),
            ("delete", true, |app| {
                app.open_overlay(crate::app::OverlayKind::DeleteConfirm);
                app.handle_delete_confirm_key(KeyCode::Char('y'))
            }),
            ("timer", true, |app| {
                app.input.buffer = "/disappearing 1h".to_string();
                app.handle_input()
            }),
            ("accept", true, |app| {
                app.handle_message_request_key(KeyCode::Char('a'))
            }),
            ("pin", true, |app| {
                app.execute_action_by_hint(ActionMenuHint::PinToggle);
                app.handle_pin_duration_key(KeyCode::Enter)
            }),
        ];
        let state = |app: &App| format!("{:#?}", app.store.conversations[ADA]);
        for (name, routed, act) in acts {
            for engine_works in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let mut app = file_backed_app(dir.path());
                app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
                    source: ADA.to_string(),
                    timestamp: chrono::DateTime::from_timestamp_millis(TS - 1).unwrap(),
                    body: Some("hello".to_string()),
                    ..Default::default()
                }));
                app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
                    source: "+10000000000".to_string(),
                    destination: Some(ADA.to_string()),
                    is_outgoing: true,
                    timestamp: chrono::DateTime::from_timestamp_millis(TS).unwrap(),
                    body: Some("mine".to_string()),
                    ..Default::default()
                }));
                app.active_conversation = Some(ADA.to_string());
                let before = state(&app);
                let request = act(&mut app).unwrap_or_else(|| panic!("{name}: a request"));

                let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
                if engine_works {
                    backend.dispatch(&mut app, request).await;
                } else {
                    drop(command_rx);
                    backend.dispatch(&mut app, request).await;
                }
                let changed = state(&app) != before;
                assert_eq!(changed, routed && engine_works, "{name}, {engine_works}");
            }
        }
    }

    /// The reaction timestamps share the message clock: a reaction and a
    /// message sent in the same millisecond still get distinct wire ids.
    #[tokio::test]
    async fn reactions_and_messages_share_the_wire_clock() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        backend
            .dispatch(&mut app, message_req("+15550001111", "hi", 1))
            .await;
        backend
            .dispatch(&mut app, reaction_req("+15550001111", false, false))
            .await;
        let send::SendCommand::Message { timestamp_ms, .. } = command_rx.try_recv().unwrap() else {
            panic!("expected Message command");
        };
        let send::SendCommand::Reaction(reaction) = command_rx.try_recv().unwrap() else {
            panic!("expected Reaction command");
        };
        assert!(reaction.timestamp_ms > timestamp_ms);
    }

    #[tokio::test]
    async fn reaction_with_dead_engine_thread_reports_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
        drop(command_rx); // engine thread died

        backend
            .dispatch(&mut app, reaction_req("+15550001111", false, false))
            .await;
        assert_eq!(
            app.status_message,
            "Reaction not sent: native engine stopped"
        );
        assert!(app.pending.sends.is_empty());
    }

    #[tokio::test]
    async fn reaction_without_engine_reports_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        backend
            .dispatch(&mut app, reaction_req("+15550001111", false, false))
            .await;
        assert_eq!(app.status_message, "Reaction not sent: not connected");
    }

    // --- U15 PR 3: edits and remote deletes ---

    fn edit_req(recipient: &str, is_group: bool) -> SendRequest {
        SendRequest::Edit {
            recipient: recipient.into(),
            body: "fixed \u{FFFC}".into(),
            is_group,
            edit_timestamp: 1_700_000_010_000,
            local_ts_ms: 1_700_000_060_000,
            mentions: vec![(6, BOB_ACI.into())],
            text_styles: vec![(0, 5, crate::signal::types::StyleType::Bold)],
            quote_timestamp: Some(1_699_999_990_000),
            quote_author: Some("+15559876543".into()),
            quote_body: Some("original".into()),
        }
    }

    fn delete_req(recipient: &str, is_group: bool) -> SendRequest {
        SendRequest::RemoteDelete {
            recipient: recipient.into(),
            is_group,
            target_timestamp: 1_700_000_010_000,
        }
    }

    /// Edits are tracked exactly like signal-cli tracks the edit's `send`
    /// RPC: a pending entry (recipient, local_ts_ms) under the send token,
    /// here the wire timestamp (KTD-4).
    #[tokio::test]
    async fn dispatch_routes_edits_to_the_engine_with_a_send_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();

        backend
            .dispatch(&mut app, edit_req("+15550001111", false))
            .await;
        let send::SendCommand::Edit(edit) = command_rx.try_recv().unwrap() else {
            panic!("expected Edit command");
        };
        assert_eq!(edit.recipient, "+15550001111");
        assert!(!edit.is_group);
        assert_eq!(edit.target_timestamp, 1_700_000_010_000);
        assert_eq!(edit.body, "fixed \u{FFFC}");
        assert_eq!(edit.token.to_string(), edit.timestamp_ms.to_string());
        assert_eq!(edit.rich.mentions, vec![(6, BOB_ACI.to_string())]);
        assert_eq!(
            edit.rich.text_styles,
            vec![(0, 5, crate::signal::types::StyleType::Bold)]
        );
        assert_eq!(
            edit.rich.quote.as_ref().map(|q| q.timestamp_ms),
            Some(1_699_999_990_000)
        );
        assert!(edit.rich.preview.is_none(), "edits carry no preview");
        assert_eq!(
            app.pending.sends.get(&edit.token),
            Some(&("+15550001111".to_string(), 1_700_000_060_000)),
            "same pending entry signal-cli registers for an edit"
        );
        assert_eq!(app.status_message, status_before, "no capability copy");

        backend
            .dispatch(&mut app, edit_req("Z3JvdXBpZA==", true))
            .await;
        let send::SendCommand::Edit(group_edit) = command_rx.try_recv().unwrap() else {
            panic!("expected Edit command");
        };
        assert!(group_edit.is_group);
        assert_eq!(group_edit.recipient, "Z3JvdXBpZA==");
        assert!(group_edit.timestamp_ms > edit.timestamp_ms, "KTD-4 clock");
        assert_eq!(app.pending.sends.len(), 2);
    }

    #[tokio::test]
    async fn edit_with_dead_engine_thread_reports_and_drops_its_pending_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
        drop(command_rx);

        backend
            .dispatch(&mut app, edit_req("+15550001111", false))
            .await;
        assert_eq!(app.status_message, "Edit not sent: native engine stopped");
        assert!(
            app.pending.sends.is_empty(),
            "no confirmation will ever arrive; the entry must not leak"
        );
    }

    #[tokio::test]
    async fn edit_without_engine_reports_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        backend
            .dispatch(&mut app, edit_req("+15550001111", false))
            .await;
        assert_eq!(app.status_message, "Edit not sent: not connected");
        assert!(app.pending.sends.is_empty());
    }

    /// Composer → engine for an edit of an own, already-confirmed message,
    /// then both engine outcomes, as on signal-cli: the edited row keeps its
    /// timestamp and Sent status, and a failed edit is undone (#856).
    #[tokio::test]
    async fn edit_outcomes_are_like_signal_cli() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let conv = "+15550001111";
        app.store
            .get_or_create_conversation(conv, "Bob", false, &app.db);
        app.active_conversation = Some(conv.to_string());
        app.input.buffer = "helo".to_string();
        app.input.cursor = app.input.buffer.len();
        let req = app.handle_input().expect("message send");
        backend.dispatch(&mut app, req).await;
        let send::SendCommand::Message { token, .. } = command_rx.try_recv().unwrap() else {
            panic!("expected Message command");
        };
        let original_ts: i64 = token.to_string().parse().unwrap();
        app.handle_signal_event(SignalEvent::SendTimestamp {
            token,
            server_ts: original_ts,
        });

        // Each edit names the latest revision that went out (#915).
        let mut latest_ts = original_ts;
        let mut shown = "helo".to_string();
        for outcome in ["failed", "confirmed", "failed", "failed"] {
            app.editing_message = Some(crate::app::EditTarget {
                timestamp_ms: original_ts,
                conv_id: conv.to_string(),
                original: String::new(),
            });
            app.input.buffer = format!("hello ({outcome})");
            app.input.cursor = app.input.buffer.len();
            let req = app.handle_input().expect("edit send");
            backend.dispatch(&mut app, req).await;
            let send::SendCommand::Edit(edit) = command_rx.try_recv().unwrap() else {
                panic!("expected Edit command");
            };
            assert_eq!(edit.target_timestamp as i64, latest_ts, "{outcome}");
            let event = if outcome == "confirmed" {
                latest_ts = edit.timestamp_ms as i64;
                shown = "hello (confirmed)".to_string();
                SignalEvent::SendTimestamp {
                    token: edit.token.clone(),
                    server_ts: edit.timestamp_ms as i64,
                }
            } else {
                SignalEvent::SendFailed {
                    token: edit.token.clone(),
                    why: Default::default(),
                }
            };
            app.handle_signal_event(event);

            assert!(app.pending.sends.is_empty(), "{outcome}: entry cleared");
            let msg = app.store.conversations[conv].messages.last().unwrap();
            assert_eq!(msg.timestamp_ms, original_ts, "{outcome}: id unchanged");
            assert_eq!(msg.body, shown);
            assert_eq!(msg.is_edited, latest_ts != original_ts);
            assert_eq!(
                msg.status,
                Some(crate::signal::types::MessageStatus::Sent),
                "{outcome}: status untouched"
            );
        }
    }

    /// Remote deletes are fire-and-forget like signal-cli's remoteDelete.
    #[tokio::test]
    async fn dispatch_routes_remote_deletes_without_a_send_token() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        let status_before = app.status_message.clone();

        backend
            .dispatch(&mut app, delete_req("+15550001111", false))
            .await;
        let send::SendCommand::RemoteDelete(first) = command_rx.try_recv().unwrap() else {
            panic!("expected RemoteDelete command");
        };
        assert_eq!(
            first,
            send::OutgoingDelete {
                recipient: "+15550001111".into(),
                is_group: false,
                target_timestamp: 1_700_000_010_000,
                timestamp_ms: first.timestamp_ms,
            }
        );

        backend
            .dispatch(&mut app, delete_req("Z3JvdXBpZA==", true))
            .await;
        let send::SendCommand::RemoteDelete(second) = command_rx.try_recv().unwrap() else {
            panic!("expected RemoteDelete command");
        };
        assert!(second.is_group);
        assert!(second.timestamp_ms > first.timestamp_ms, "KTD-4 clock");
        assert!(app.pending.sends.is_empty(), "no send token");
        assert_eq!(app.status_message, status_before, "no capability copy");
    }

    #[tokio::test]
    async fn remote_delete_with_dead_engine_thread_reports_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, command_rx, mut backend) = engine_backend();
        drop(command_rx);
        backend
            .dispatch(&mut app, delete_req("+15550001111", false))
            .await;
        assert_eq!(app.status_message, "Delete not sent: native engine stopped");
    }

    #[tokio::test]
    async fn remote_delete_without_engine_reports_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let mut backend = NativeBackend::new();
        backend
            .dispatch(&mut app, delete_req("+15550001111", false))
            .await;
        assert_eq!(app.status_message, "Delete not sent: not connected");
    }

    /// Reacting to MY OWN message: the app names the target author by the
    /// account number, and that key takes the engine's own-number branch
    /// (own contacts never list the account itself, Tier-3 #642).
    #[tokio::test]
    async fn reaction_to_own_message_targets_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = file_backed_app(dir.path());
        let (_event_tx, _status_tx, mut command_rx, mut backend) = engine_backend();
        app.store
            .get_or_create_conversation("+15550001111", "Bob", false, &app.db);
        app.active_conversation = Some("+15550001111".to_string());
        app.input.buffer = "my own message".to_string();
        app.input.cursor = app.input.buffer.len();
        let message = app.handle_input().expect("composer produced a send");
        backend.dispatch(&mut app, message).await;
        let _ = command_rx.try_recv().unwrap(); // the message itself
        let conv = app.store.conversations.get_mut("+15550001111").unwrap();
        conv.messages[0].status = Some(crate::signal::types::MessageStatus::Sent);

        let req = app
            .prepare_reaction_send_emoji("👍")
            .expect("reaction request for the focused (own) message");
        backend.dispatch(&mut app, req).await;
        let send::SendCommand::Reaction(reaction) = command_rx.try_recv().unwrap() else {
            panic!("expected Reaction command");
        };
        assert_eq!(reaction.target_author, app.account);
        let own_aci: presage::libsignal_service::prelude::Uuid =
            "99999999-8888-7777-6666-555555555555".parse().unwrap();
        assert_eq!(
            send::own_aci_for_number(&reaction.target_author, &app.account, own_aci),
            Some(own_aci),
            "own-message reactions resolve through the own-number branch"
        );
    }
}
