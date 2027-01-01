//! signal-cli adapter (plan KTD-1, #640): the [`Backend`] impl that drives
//! the existing [`SignalClient`] JSON-RPC bridge.
//!
//! Ownership: the adapter borrows the client rather than owning it. The
//! caller (`run_main_flow`) owns the `SignalClient` because it must outlive
//! the main loop (shutdown happens after `run_app` returns), and the adapter
//! is just the seam the loop talks through. signal-cli wire quirks
//! (bare-string vs array recipients, rpc-id correlation) stay inside
//! [`SignalClient`] and `signal/parse/`; this module only routes.

use std::time::{Duration, Instant};

use crate::app::{self, App, SendRequest};
use crate::config::Config;
use crate::debug_log;
use crate::domain::{EngineStart, ReadReceipt};
use crate::handlers::{self, undo};
use crate::link;
use crate::signal::client::SignalClient;
use crate::signal::types::{LinkState, SendFailure, SignalEvent};

use super::Backend;

/// User-facing engine name (flow gap G7). Also exposed instance-free as
/// [`super::ACTIVE_ENGINE_NAME`] for surfaces that run before any backend
/// exists (`--check`).
pub const ENGINE_NAME: &str = "signal-cli";

/// Most events one [`drain_budgeted`] call handles before yielding back to
/// the main loop (#769). Keeps a sync backlog from starving key handling and
/// redraws; the rest is picked up on the next loop iteration.
const DRAIN_MAX_EVENTS: usize = 500;

/// Wall-clock budget for one [`drain_budgeted`] call (#769). Half a 60 Hz
/// frame: long enough to amortise the batch commit, short enough that a
/// keypress during sync is handled without a visible stall.
const DRAIN_MAX_TIME: Duration = Duration::from_millis(8);

/// Per-call limits for [`drain_budgeted`]. Whichever runs out first ends the
/// call.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DrainBudget {
    pub max_events: usize,
    /// `None` means no time limit.
    pub max_time: Option<Duration>,
}

impl DrainBudget {
    /// The budget the main loop drains with.
    pub(crate) const DEFAULT: Self = Self {
        max_events: DRAIN_MAX_EVENTS,
        max_time: Some(DRAIN_MAX_TIME),
    };
}

/// What one [`drain_budgeted`] call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrainOutcome {
    /// Events handed to `App::handle_signal_event`.
    pub handled: usize,
    /// The channel is empty and its sender is gone (signal-cli exited).
    pub disconnected: bool,
}

/// Drain up to `budget` worth of events from `rx` into `app`, without
/// blocking.
///
/// All DB writes of one call share a single transaction (#489), but the
/// transaction is only opened once the first event has actually arrived, so
/// an idle loop tick touches no SQLite state (#769). Stops at the event or
/// time limit, at an empty channel, or at disconnect; the caller decides what
/// a disconnect means.
pub(crate) fn drain_budgeted(
    rx: &mut tokio::sync::mpsc::Receiver<SignalEvent>,
    app: &mut App,
    budget: DrainBudget,
) -> DrainOutcome {
    use tokio::sync::mpsc::error::TryRecvError;

    let started = Instant::now();
    let mut outcome = DrainOutcome {
        handled: 0,
        disconnected: false,
    };
    // Budget checks run between events, so every call with a non-empty
    // queue makes progress even on a zero budget.
    while outcome.handled == 0
        || (outcome.handled < budget.max_events
            && budget.max_time.is_none_or(|t| started.elapsed() < t))
    {
        match rx.try_recv() {
            Ok(ev) => {
                if outcome.handled == 0 {
                    app.db.begin_batch();
                }
                app.handle_signal_event(ev);
                outcome.handled += 1;
            }
            Err(TryRecvError::Disconnected) => {
                outcome.disconnected = true;
                break;
            }
            Err(TryRecvError::Empty) => break,
        }
    }
    if outcome.handled > 0 {
        app.db.commit_batch();
    }
    outcome
}

/// Whether a stderr line can be the reason for an exit. signal-cli prints the
/// reason as plain text or as an ERROR log line. Java's warnings, less severe
/// log lines and stack traces also go to stderr, some of them after it.
fn is_exit_reason(line: &str) -> bool {
    const NOISE: [&str; 8] = [
        "at ",
        "... ",
        "Caused by:",
        "Suppressed:",
        "WARN",
        "INFO",
        "DEBUG",
        "TRACE",
    ];
    !line.is_empty() && !NOISE.iter().any(|start| line.starts_with(start))
}

/// User-facing reason for a signal-cli disconnect: the last stderr line that
/// gives one, else its exit status, else a generic message. Without control
/// characters, and with phone numbers masked: signal-cli names the account.
pub(super) fn disconnect_message(stderr: &str, exit_info: Option<Option<i32>>) -> String {
    let reason = stderr
        .lines()
        .rev()
        .map(|line| {
            debug_log::strip_control_chars(line, false)
                .trim()
                .to_string()
        })
        .find(|line| is_exit_reason(line));
    if let Some(reason) = reason {
        format!("signal-cli: {}", debug_log::mask_phones_in(&reason))
    } else if let Some(code) = exit_info {
        match code {
            Some(c) => format!("signal-cli exited with code {c}"),
            None => "signal-cli killed by signal".to_string(),
        }
    } else {
        "signal-cli disconnected".to_string()
    }
}

/// Record a disconnect on `app`. Only the first reason of each process
/// sticks: a restart clears it (`backend::reconnect`).
fn apply_disconnect(app: &mut App, msg: String) {
    if app.connection_error.is_some() {
        return;
    }
    debug_log::logf(format_args!("disconnect: {msg}"));
    app.connection_error = Some(msg);
    app.connected = false;
}

pub struct SignalCliBackend<'a> {
    client: &'a mut SignalClient,
    contact_refresh: ContactRefreshGate,
    /// When the last `listGroups` went out, and its RPC id.
    group_refresh: Option<(Instant, Option<String>)>,
    /// Read receipts signal-cli may not have answered, by RPC id (#946).
    receipts: Vec<(String, ReadReceipt)>,
}

/// Shortest gap between two `listGroups` calls that events ask for. Short,
/// because a group's timer should show soon after somebody changed it.
const GROUP_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// Shortest gap between two `listContacts` calls (#887). Matches the
/// pending-request TTL, so a refresh still unanswered this long is lost.
const CONTACT_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

/// Debounce for the contact-list refresh a new message request asks for
/// (#887): at most one `listContacts` in flight and at most one per
/// [`CONTACT_REFRESH_INTERVAL`]. The startup and reconnect listings count.
#[derive(Default)]
struct ContactRefreshGate {
    /// When the last `listContacts` went out.
    last_sent: Option<Instant>,
    /// Its RPC id, to tell whether signal-cli has answered yet.
    in_flight: Option<String>,
}

enum RefreshDecision {
    /// Send `listContacts` now.
    Send,
    /// A listing is in flight: its reply runs `handle_contact_list`, which
    /// sweeps every unaccepted conversation, this one included.
    Join,
    /// The last listing was answered under a minute ago: keep the want
    /// and send once the interval has passed, for all requests since.
    Wait,
}

impl ContactRefreshGate {
    fn decide(&self, now: Instant, in_flight: bool) -> RefreshDecision {
        let recent = self
            .last_sent
            .is_some_and(|sent| now.saturating_duration_since(sent) < CONTACT_REFRESH_INTERVAL);
        match (recent, in_flight) {
            (false, _) => RefreshDecision::Send,
            (true, true) => RefreshDecision::Join,
            (true, false) => RefreshDecision::Wait,
        }
    }

    fn record(&mut self, id: Option<String>, now: Instant) {
        self.last_sent = Some(now);
        self.in_flight = id;
    }
}

impl<'a> SignalCliBackend<'a> {
    pub fn new(client: &'a mut SignalClient) -> Self {
        Self {
            client,
            contact_refresh: ContactRefreshGate::default(),
            group_refresh: None,
            receipts: Vec::new(),
        }
    }

    /// `listGroups`, recorded as the latest one.
    async fn list_groups_at(&mut self, now: Instant) {
        let id = self.client.list_groups().await.ok();
        self.group_refresh = Some((now, id));
    }

    /// [`Backend::refresh_groups_if_wanted`] at a given time (testable). A
    /// list still on its way may be from before the change, so the want
    /// outlasts it, unless its answer is lost ([`CONTACT_REFRESH_INTERVAL`]).
    /// Our own change is shown right away.
    async fn refresh_groups_at(&mut self, app: &mut App, now: Instant) {
        let at_once = std::mem::take(&mut app.pending.groups_refresh_now);
        if !app.pending.groups_refresh && !at_once {
            return;
        }
        if let Some((sent, id)) = &self.group_refresh
            && !at_once
        {
            let unanswered = id
                .as_deref()
                .is_some_and(|id| self.client.is_request_pending(id));
            let gap = if unanswered {
                CONTACT_REFRESH_INTERVAL
            } else {
                GROUP_REFRESH_INTERVAL
            };
            if now.saturating_duration_since(*sent) < gap {
                return;
            }
        }
        self.list_groups_at(now).await;
        app.pending.groups_refresh = false;
    }

    /// `listContacts`, recorded as the gate's latest refresh.
    async fn list_contacts_at(&mut self, now: Instant) {
        let id = self.client.list_contacts().await.ok();
        self.contact_refresh.record(id, now);
    }

    /// [`Backend::refresh_contacts_if_wanted`] at a given time (testable).
    async fn refresh_contacts_at(&mut self, app: &mut App, now: Instant) {
        if std::mem::take(&mut app.pending.contacts_refresh_now) {
            self.list_contacts_at(now).await;
            app.pending.contacts_refresh = false;
            return;
        }
        if !app.pending.contacts_refresh {
            return;
        }
        let in_flight = self
            .contact_refresh
            .in_flight
            .as_deref()
            .is_some_and(|id| self.client.is_request_pending(id));
        match self.contact_refresh.decide(now, in_flight) {
            RefreshDecision::Send => {
                debug_log::log("contact refresh: new message request, listing contacts");
                self.list_contacts_at(now).await;
                app.pending.contacts_refresh = false;
            }
            RefreshDecision::Join => app.pending.contacts_refresh = false,
            RefreshDecision::Wait => {}
        }
    }

    /// The event channel closed: record why on `app.connection_error` (once)
    /// and mark the app disconnected, preferring signal-cli's last stderr
    /// line, then its exit status.
    fn record_disconnect(&mut self, app: &mut App) {
        if app.connection_error.is_some() {
            return;
        }
        let stderr = self.client.stderr_output();
        let exit_info = self.client.try_child_exit();
        apply_disconnect(app, disconnect_message(&stderr, exit_info));
    }

    /// Probe whether the configured account is registered as a linked device
    /// (plan U5, flow gap G1, #640). Spawns a one-shot `signal-cli
    /// listContacts` and reads its exit code - the same probe the wizard's
    /// linking step has always used. An associated fn rather than a trait
    /// method because every caller (`--check`, the setup wizard) runs before
    /// any engine instance or connection exists; see the [`Backend`] docs for
    /// the convention. U10 adds the native twin (open store, inspect
    /// registration state).
    pub async fn link_state(config: &Config) -> LinkState {
        link_state_from_probe(link::check_account_registered(config).await)
    }

    /// Registration sniff on a freshly spawned jsonRpc child (plan U5, flow
    /// gap G1, #640): signal-cli exits within milliseconds when the account
    /// is not registered, so a child still alive after 500ms is treated as
    /// linked. [`early_exit_link_state`] judges one that exited. The raw
    /// process plumbing (`wait_for_ready`, stderr capture) stays on
    /// [`SignalClient`]. Never reports [`LinkState::Corrupt`].
    pub async fn startup_link_state(client: &mut SignalClient) -> LinkState {
        if client.wait_for_ready(Duration::from_millis(500)).await {
            LinkState::Linked
        } else {
            let stderr = client.stderr_output();
            debug_log::logf(format_args!(
                "signal-cli exited early during startup, stderr: {stderr}"
            ));
            early_exit_link_state(&stderr)
        }
    }
}

/// What it means that signal-cli exited right after its start, by its stderr.
///
/// Its account check needs the network, so offline it fails at once. It only
/// runs for an account that is registered here, so that is no reason to link
/// again: the app starts, and the reconnect supervisor takes over (#918).
/// The check also fails when the phone has unlinked this device.
fn early_exit_link_state(stderr: &str) -> LinkState {
    let check_failed = stderr.contains("Error while checking account");
    if check_failed && !says_link_is_gone(stderr) {
        LinkState::Linked
    } else {
        LinkState::Unlinked
    }
}

/// Whether signal-cli says that this device is not linked (any more). Every
/// other failure, like no network or no Java, says nothing about the link.
pub(crate) fn says_link_is_gone(stderr: &str) -> bool {
    const TEXTS: [&str; 4] = [
        "Authorization failed",
        "relinking required",
        "Account without ACI",
        "is not registered",
    ];
    TEXTS.iter().any(|text| stderr.contains(text))
}

/// Map the registration probe's outcome to a [`LinkState`]. Free function so
/// tests can inject probe results without spawning signal-cli (plan U5 test
/// scenarios). A probe that could not run cannot prove a link, so a spawn
/// failure maps to `Unlinked` - matching the wizard's old
/// `check_account_registered(..).unwrap_or(false)` exactly; `--check` reports
/// a missing binary separately before this is consulted.
pub(crate) fn link_state_from_probe(registered: anyhow::Result<bool>) -> LinkState {
    match registered {
        Ok(true) => LinkState::Linked,
        Ok(false) | Err(_) => LinkState::Unlinked,
    }
}

impl Backend for SignalCliBackend<'_> {
    fn display_name(&self) -> &'static str {
        ENGINE_NAME
    }

    /// Dispatch a SendRequest to signal-cli.
    async fn dispatch(&mut self, app: &mut App, req: SendRequest) {
        let undo = undo::of(app, &req);
        if undo.as_ref().is_some_and(|undo| undo::must_wait(app, undo)) {
            return;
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
                let attachments: Vec<std::path::PathBuf> = attachment.into_iter().collect();
                let quote = match (quote_author, quote_timestamp, quote_body) {
                    (Some(author), Some(ts), Some(body_text)) => Some((author, ts, body_text)),
                    _ => None,
                };
                let att_refs: Vec<&std::path::Path> =
                    attachments.iter().map(|p| p.as_path()).collect();
                match self
                    .client
                    .send_message(
                        &recipient,
                        &body,
                        is_group,
                        &mentions,
                        &text_styles,
                        &att_refs,
                        preview.as_ref(),
                        quote.as_ref().map(|(a, t, b)| (a.as_str(), *t, b.as_str())),
                    )
                    .await
                {
                    Ok(token) => {
                        debug_log::logf(format_args!(
                            "send: to={} ts={local_ts_ms}",
                            debug_log::mask_phone(&recipient)
                        ));
                        app.pending
                            .sends
                            .insert(token.clone(), (recipient.to_string(), local_ts_ms));
                        // Register any paste temp file for deferred deletion. The actual delete is
                        // triggered after send confirmation; this sentinel keeps it alive until then.
                        // Only one paste attachment per send is expected; break after the first match.
                        for path in &attachments {
                            if path.starts_with(&app.paste_temp_path) {
                                let sentinel = Instant::now()
                                    + Duration::from_secs(app::PASTE_CLEANUP_SENTINEL_SECS);
                                app.pending_paste_cleanups
                                    .insert(token.clone(), (path.clone(), sentinel));
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        // The request never reached signal-cli, so no SendFailed event
                        // will ever arrive - mark the optimistic message Failed here
                        // or it stays in Sending forever (#486).
                        let why = SendFailure {
                            error: Some(e.to_string()),
                            ..Default::default()
                        };
                        handlers::outcome::failed(app, &recipient, local_ts_ms, &why);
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
                previous: _,
            } => {
                let sent = self
                    .client
                    .send_reaction(
                        &conv_id,
                        is_group,
                        &emoji,
                        &target_author,
                        target_timestamp,
                        remove,
                    )
                    .await;
                undo::settle(app, sent, undo);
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
                let quote = match (quote_author, quote_timestamp, quote_body) {
                    (Some(author), Some(ts), Some(body_text)) => Some((author, ts, body_text)),
                    _ => None,
                };
                match self
                    .client
                    .send_edit_message(
                        &recipient,
                        &body,
                        is_group,
                        edit_timestamp,
                        &mentions,
                        &text_styles,
                        quote.as_ref().map(|(a, t, b)| (a.as_str(), *t, b.as_str())),
                    )
                    .await
                {
                    Ok(token) => {
                        debug_log::logf(format_args!(
                            "edit: to={} ts={edit_timestamp}",
                            debug_log::mask_phone(&recipient)
                        ));
                        app.pending
                            .sends
                            .insert(token, (recipient.to_string(), local_ts_ms));
                    }
                    Err(e) => {
                        let why = SendFailure {
                            error: Some(e.to_string()),
                            ..Default::default()
                        };
                        handlers::outcome::edit_failed(app, &recipient, local_ts_ms, &why);
                    }
                }
            }
            SendRequest::RemoteDelete {
                recipient,
                is_group,
                target_timestamp,
            } => {
                let sent = self
                    .client
                    .send_remote_delete(&recipient, is_group, target_timestamp)
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::Typing {
                recipient,
                is_group,
                stop,
            } => {
                let _ = self.client.send_typing(&recipient, is_group, stop).await;
            }
            SendRequest::ReadReceipt(receipt) => {
                let client = &*self.client;
                self.receipts
                    .retain(|(id, _)| client.is_request_pending(id));
                match client
                    .send_read_receipt(&receipt.recipient, &receipt.timestamps)
                    .await
                {
                    Ok(id) => self.receipts.push((id, receipt)),
                    Err(e) => {
                        debug_log::logf(format_args!("read receipt waits: {e}"));
                        app.pending.read_receipts.push(receipt);
                    }
                }
            }
            SendRequest::ReadSync { messages } => {
                // signal-cli 0.14.10 has no RPC that sends only a read sync.
                // Its sendReceipt already syncs every read it is asked to
                // receipt to our devices (ManagerImpl.sendReceiptMessage),
                // so with send_read_receipts on the phone already hears of
                // these reads; with it off there is no way to tell it
                // without also sending the receipt (#861).
                debug_log::logf(format_args!(
                    "read sync: {} message(s) not sent, signal-cli has no read-sync RPC",
                    messages.len()
                ));
            }
            SendRequest::UpdateExpiration {
                conv_id,
                is_group,
                seconds,
            } => {
                let sent = if is_group {
                    self.client
                        .send_update_group_expiration(&conv_id, seconds)
                        .await
                } else {
                    self.client
                        .send_update_contact_expiration(&conv_id, seconds)
                        .await
                };
                undo::settle(app, sent, undo);
            }
            SendRequest::CreateGroup { name } => {
                // Once a group change is done, `handlers::undo` asks for the
                // group list. One sent now could be from before it.
                let sent = self.client.create_group(&name, &[]).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::AddGroupMembers { group_id, members } => {
                let sent = self.client.add_group_members(&group_id, &members).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::RemoveGroupMembers { group_id, members } => {
                let sent = self.client.remove_group_members(&group_id, &members).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::RenameGroup { group_id, name } => {
                let sent = self.client.rename_group(&group_id, &name).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::LeaveGroup { group_id } => {
                let sent = self.client.quit_group(&group_id).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::Block {
                recipient,
                is_group,
                ..
            } => {
                let sent = self.client.block_contact(&recipient, is_group).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::Unblock {
                recipient,
                is_group,
            } => {
                let sent = self.client.unblock_contact(&recipient, is_group).await;
                undo::settle(app, sent, undo);
            }
            SendRequest::Pin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
                pin_duration,
            } => {
                let sent = self
                    .client
                    .send_pin_message(
                        &recipient,
                        is_group,
                        &target_author,
                        target_timestamp,
                        pin_duration,
                    )
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::Unpin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
            } => {
                let sent = self
                    .client
                    .send_unpin_message(&recipient, is_group, &target_author, target_timestamp)
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::PollCreate {
                recipient,
                is_group,
                question,
                options,
                allow_multiple,
                local_ts_ms,
            } => {
                match self
                    .client
                    .send_poll_create(&recipient, is_group, &question, &options, allow_multiple)
                    .await
                {
                    Ok(token) => {
                        app.pending.sends.insert(token, (recipient, local_ts_ms));
                    }
                    Err(e) => {
                        app.status_message = format!("poll error: {e}");
                        handlers::signal::mark_send_failed(app, &recipient, local_ts_ms);
                    }
                }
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
                let sent = self
                    .client
                    .send_poll_vote(
                        &recipient,
                        is_group,
                        &poll_author,
                        poll_timestamp,
                        &option_indexes,
                        vote_count,
                    )
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::PollTerminate {
                recipient,
                is_group,
                poll_timestamp,
            } => {
                let sent = self
                    .client
                    .send_poll_terminate(&recipient, is_group, poll_timestamp)
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::MessageRequestResponse {
                recipient,
                is_group,
                response_type,
            } => {
                let sent = self
                    .client
                    .send_message_request_response(&recipient, is_group, &response_type)
                    .await;
                undo::settle(app, sent, undo);
            }
            SendRequest::ListIdentities => {
                let _ = self.client.list_identities().await;
            }
            SendRequest::ResolveUsername { username } => {
                if let Err(e) = self.client.get_user_status(&username).await {
                    app.pending.username_resolve = None;
                    app.status_message = format!("Username lookup failed: {e}");
                }
            }
            SendRequest::TrustIdentity {
                recipient,
                safety_number,
            } => {
                match self.client.trust_identity(&recipient, &safety_number).await {
                    Err(e) => {
                        app.status_message = format!("trust error: {e}");
                    }
                    _ => {
                        app.status_message = format!(
                            "Verified {}",
                            app.store.person_name(&recipient).unwrap_or(&recipient)
                        );
                        // Re-fetch identities to update trust levels
                        let _ = self.client.list_identities().await;
                    }
                }
            }
            // It never holds anybody (`IdentityInfo::held`).
            SendRequest::SendAnyway { .. } => {}
            // Without an answer the editor shows the fields as unchanged.
            SendRequest::LoadProfile => {
                app.profile.load = self.client.load_own_profile().await.ok();
            }
            SendRequest::UpdateProfile { changes } => {
                match self.client.update_profile(&changes).await {
                    Ok(token) => app.profile.save = Some(token),
                    Err(e) => handlers::profile::save_failed(app, &e.to_string()),
                }
            }
        }
    }

    async fn startup(&mut self, app: &mut App) {
        // signal-cli was started, but takes seconds to load the account and
        // may exit at that. The reconnect supervisor marks it connected once
        // it answers (#918).
        app.pending.engine_start = Some(EngineStart::First);
        app.status_message.clear();

        // Purge messages that expired while the app was closed
        app.sweep_expired_messages();

        // Ask primary device to sync contacts/groups, then fetch them (best-effort)
        app.startup_status = "Syncing with primary device...".to_string();
        let _ = self.client.send_sync_request().await;
        app.startup_status = "Loading contacts...".to_string();
        self.list_contacts_at(Instant::now()).await;
        app.startup_status = "Loading groups...".to_string();
        self.list_groups_at(Instant::now()).await;
        app.startup_status = "Loading identities...".to_string();
        let _ = self.client.list_identities().await;
        let _ = self.client.version().await;
    }

    fn drain_events(&mut self, app: &mut App) -> bool {
        let outcome = drain_budgeted(&mut self.client.event_rx, app, DrainBudget::DEFAULT);
        if outcome.disconnected {
            self.record_disconnect(app);
            // Normally nothing: the reader has settled every request, and
            // later ones are refused. This is for a reader that broke off.
            undo::fail_all(app, "signal-cli stopped");
            for (id, receipt) in std::mem::take(&mut self.receipts) {
                if self.client.is_request_pending(&id) {
                    app.pending.read_receipts.push(receipt);
                }
            }
        }
        outcome.handled > 0
    }

    fn has_pending_events(&self) -> bool {
        !self.client.event_rx.is_empty()
    }

    /// A verification: siggy says it worked as soon as it is written.
    fn has_silent_requests(&self) -> bool {
        self.client.awaits_reply_to("trust")
    }

    fn supports_reconnect(&self) -> bool {
        true
    }

    /// Attempt to respawn signal-cli and swap it in behind the existing `&mut`
    /// borrow. The previous client's child is already dead (that is why we are
    /// reconnecting), so dropping it here is safe (#497).
    async fn try_reconnect(&mut self, config: &Config) -> Result<(), String> {
        match SignalClient::spawn(config).await {
            Ok(client) => {
                *self.client = client;
                Ok(())
            }
            Err(e) => {
                debug_log::logf(format_args!("reconnect spawn failed: {e:#}"));
                Err(format!(
                    "{ENGINE_NAME} can't be started: {}",
                    e.root_cause()
                ))
            }
        }
    }

    fn has_answered(&self) -> bool {
        self.client.has_answered()
    }

    async fn resync_after_reconnect(&mut self) {
        let _ = self.client.send_sync_request().await;
        self.list_contacts_at(Instant::now()).await;
        self.list_groups_at(Instant::now()).await;
        let _ = self.client.list_identities().await;
    }

    /// #887: re-read the contact list when a new message request appears,
    /// so `handle_contact_list` accepts it if the sender is a contact after
    /// all (added mid-session, or their first message beat the startup
    /// listing). Debounced by [`ContactRefreshGate`].
    async fn refresh_contacts_if_wanted(&mut self, app: &mut App) {
        self.refresh_contacts_at(app, Instant::now()).await;
    }

    async fn refresh_groups_if_wanted(&mut self, app: &mut App) {
        self.refresh_groups_at(app, Instant::now()).await;
    }

    /// Only while connected: what outlasted an exit must not go to a
    /// signal-cli that may exit at its account check.
    async fn send_waiting_blocks(&mut self, app: &mut App) {
        while app.connected
            && let Some(block) = undo::take_waiting_block(app)
        {
            let (conv_id, is_group) = (&block.conv_id, block.is_group);
            let sent = if block.blocked {
                self.client.block_contact(conv_id, is_group).await
            } else {
                self.client.unblock_contact(conv_id, is_group).await
            };
            if sent.is_err() {
                // It has exited, and siggy is about to hear of it.
                app.pending.blocks.push(block);
                return;
            }
            undo::settle(app, sent, Some(block.into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::OverlayKind;
    use crate::db::{Database, RowAuthor};
    use crate::signal::types::{MessageStatus, PollData, PollOption, SignalMessage};
    use crossterm::event::KeyCode;
    use rstest::rstest;
    use tokio::sync::mpsc;

    fn test_app() -> App {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config_path);
        app.set_connected();
        app
    }

    /// Message `i` from `+1555000000{i % 3}`, with a strictly increasing
    /// timestamp so DB order equals send order.
    fn message(i: usize) -> SignalEvent {
        SignalEvent::MessageReceived(SignalMessage {
            source: format!("+1555000000{}", i % 3),
            timestamp: chrono::DateTime::from_timestamp_millis(1_700_000_000_000 + i as i64)
                .unwrap(),
            body: Some(format!("msg {i}")),
            ..Default::default()
        })
    }

    /// Bodies stored in the DB for every test conversation, in send order.
    fn stored_bodies(app: &App) -> Vec<String> {
        let mut rows: Vec<(i64, String)> = (0..3)
            .flat_map(|c| {
                app.db
                    .load_messages_page(&format!("+1555000000{c}"), 10_000, 0)
                    .unwrap()
            })
            .map(|m| (m.timestamp_ms, m.body))
            .collect();
        rows.sort();
        rows.into_iter().map(|(_, b)| b).collect()
    }

    const SMALL_BUDGET: DrainBudget = DrainBudget {
        max_events: 10,
        max_time: None,
    };

    #[test]
    fn budgeted_drain_stops_early_and_preserves_order() {
        let mut app = test_app();
        let (tx, mut rx) = mpsc::channel(100);
        for i in 0..25 {
            tx.try_send(message(i)).unwrap();
        }

        let first = drain_budgeted(&mut rx, &mut app, SMALL_BUDGET);
        assert_eq!(first.handled, 10);
        assert!(!first.disconnected);
        assert!(!rx.is_empty(), "a budgeted drain must leave the backlog");
        assert!(!app.db.in_transaction(), "each call commits its batch");
        let expected: Vec<String> = (0..10).map(|i| format!("msg {i}")).collect();
        assert_eq!(stored_bodies(&app), expected);

        let mut calls = 1;
        while !rx.is_empty() {
            drain_budgeted(&mut rx, &mut app, SMALL_BUDGET);
            calls += 1;
        }
        assert_eq!(calls, 3);
        assert_eq!(app.db.batches_begun(), 3, "one transaction per call");
        let expected: Vec<String> = (0..25).map(|i| format!("msg {i}")).collect();
        assert_eq!(stored_bodies(&app), expected);
    }

    #[test]
    fn zero_time_budget_still_makes_progress() {
        let mut app = test_app();
        let (tx, mut rx) = mpsc::channel(10);
        tx.try_send(message(0)).unwrap();
        tx.try_send(message(1)).unwrap();
        let budget = DrainBudget {
            max_events: usize::MAX,
            max_time: Some(Duration::ZERO),
        };
        let out = drain_budgeted(&mut rx, &mut app, budget);
        assert_eq!(out.handled, 1, "an expired clock still handles one event");
    }

    #[test]
    fn empty_drain_opens_no_transaction() {
        let mut app = test_app();
        let (_tx, mut rx) = mpsc::channel::<SignalEvent>(10);
        let before = app.db.batches_begun();
        let out = drain_budgeted(&mut rx, &mut app, DrainBudget::DEFAULT);
        assert_eq!(out.handled, 0);
        assert!(!out.disconnected);
        assert_eq!(app.db.batches_begun(), before, "idle tick must not BEGIN");
        assert!(!app.db.in_transaction());
    }

    #[test]
    fn disconnected_channel_reports_disconnect_after_backlog() {
        let mut app = test_app();
        let (tx, mut rx) = mpsc::channel(10);
        tx.try_send(message(0)).unwrap();
        drop(tx);

        let out = drain_budgeted(&mut rx, &mut app, DrainBudget::DEFAULT);
        assert_eq!(
            out,
            DrainOutcome {
                handled: 1,
                disconnected: true
            }
        );
        assert!(!app.db.in_transaction());

        // The same path drain_events takes on disconnect.
        apply_disconnect(&mut app, disconnect_message("", Some(Some(1))));
        assert_eq!(
            app.connection_error.as_deref(),
            Some("signal-cli exited with code 1")
        );
        assert!(!app.connected);

        // A later disconnect keeps the first reason.
        let again = drain_budgeted(&mut rx, &mut app, DrainBudget::DEFAULT);
        assert!(again.disconnected);
        apply_disconnect(&mut app, disconnect_message("boom", None));
        assert_eq!(
            app.connection_error.as_deref(),
            Some("signal-cli exited with code 1")
        );
    }

    #[test]
    fn disconnect_message_prefers_stderr_then_exit_status() {
        assert_eq!(
            disconnect_message("warn\nfatal: bad\n", Some(Some(2))),
            "signal-cli: fatal: bad"
        );
        assert_eq!(
            disconnect_message("", Some(Some(2))),
            "signal-cli exited with code 2"
        );
        assert_eq!(
            disconnect_message("", Some(None)),
            "signal-cli killed by signal"
        );
        assert_eq!(disconnect_message("", None), "signal-cli disconnected");
    }

    /// #918: the reason is shown on screen, so it is the last line that says
    /// something, without control characters or phone numbers.
    #[test]
    fn disconnect_message_shows_a_clean_meaningful_line() {
        for (stderr, expected) in [
            (
                "Error while checking account +12025550100: Connection closed!\n\n",
                "signal-cli: Error while checking account +1***...100: Connection closed!",
            ),
            (
                "WARNING: Use --enable-native-access=ALL-UNNAMED to avoid a warning\n\
                 Config file is in use by another instance\n\
                 INFO  Shutdown - bye\n",
                "signal-cli: Config file is in use by another instance",
            ),
            (
                "java.lang.IllegalStateException: broken store\n\
                 \tat org.asamk.signal.App.init(App.java:1)\n\
                 \t... 12 more\n",
                "signal-cli: java.lang.IllegalStateException: broken store",
            ),
            ("\u{1b}]0;title\u{7}bad\r\n", "signal-cli: ]0;titlebad"),
            // Nothing meaningful: the exit code says more.
            (
                "WARNING: A restricted method in java.lang.System has been called\n",
                "signal-cli exited with code 3",
            ),
        ] {
            assert_eq!(disconnect_message(stderr, Some(Some(3))), expected);
        }
    }

    /// #918: the process was started, but may still exit at its account check.
    #[tokio::test]
    async fn startup_waits_for_an_answer_before_calling_it_connected() {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config_path);
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);

        backend.startup(&mut app).await;

        assert!(!app.connected);
        assert_eq!(app.pending.engine_start, Some(EngineStart::First));
        assert_eq!(app.connection_error, None);
        assert_eq!(app.status_message, "", "no notice either");
        assert!(methods(&mut wire).contains(&"listContacts".to_string()));
    }

    /// #946: signal-cli stops. What it hasn't answered goes out again, and
    /// so does what it could not be asked any more.
    #[tokio::test]
    async fn unanswered_read_receipts_go_back_to_the_queue() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let receipt = |ts| {
            SendRequest::ReadReceipt(ReadReceipt {
                recipient: "+15550001111".into(),
                timestamps: vec![ts],
                conv_id: "a group".into(),
            })
        };
        let mut ids = Vec::new();
        let mut backend = SignalCliBackend::new(&mut client);
        for ts in [1, 2] {
            backend.dispatch(&mut app, receipt(ts)).await;
            let line: serde_json::Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
            ids.push(line["id"].as_str().unwrap().to_string());
        }
        assert!(app.pending.read_receipts.is_empty());

        backend.client.answer_for_test(&ids[0]);
        let events = backend.client.exit_for_test();
        assert!(events.is_empty(), "nothing to tell the user: {events:?}");
        backend.client.end_for_test();
        backend.dispatch(&mut app, receipt(3)).await;
        backend.client.event_rx.close();
        for _ in 0..2 {
            backend.drain_events(&mut app);
        }
        let queued: Vec<_> = app
            .pending
            .read_receipts
            .iter()
            .map(|r| (r.timestamps[0], &r.conv_id[..]))
            .collect();
        assert_eq!(queued, [(3, "a group"), (2, "a group")]);
    }

    /// Siggy says "Verified" once the request is written, so only the
    /// request itself tells that it isn't done (#1042). Receipts and lists
    /// aren't waited for.
    #[tokio::test]
    async fn quitting_waits_for_a_verification_only() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("me");
        let mut backend = SignalCliBackend::new(&mut client);
        let receipt = ReadReceipt {
            recipient: "a friend".into(),
            timestamps: vec![1],
            conv_id: "a friend".into(),
        };
        let trust = SendRequest::TrustIdentity {
            recipient: "a friend".into(),
            safety_number: "0000".into(),
        };
        backend
            .dispatch(&mut app, SendRequest::ReadReceipt(receipt))
            .await;
        backend
            .dispatch(&mut app, SendRequest::ListIdentities)
            .await;
        assert!(!backend.has_silent_requests());
        while wire.try_recv().is_ok() {}

        backend.dispatch(&mut app, trust).await;
        assert!(backend.has_silent_requests());
        let line: serde_json::Value = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
        assert_eq!(line["method"], "trust");
        backend.client.answer_for_test(line["id"].as_str().unwrap());
        assert!(!backend.has_silent_requests());
    }

    /// #918: typed while signal-cli is down. The in-flight sends were failed
    /// when it exited; nothing would ever fail one that is added later.
    #[tokio::test]
    async fn a_message_sent_while_signal_cli_is_down_fails_at_once() {
        let mut app = test_app();
        let alice = "+15550001111";
        app.store
            .get_or_create_conversation(alice, "Alice", false, &app.db);
        app.active_conversation = Some(alice.to_string());
        app.input.buffer = "hello?".to_string();
        let req = app.handle_input().expect("a send");
        let (mut client, _wire) = SignalClient::for_test("+10000000000");
        client.end_for_test();
        let mut backend = SignalCliBackend::new(&mut client);

        backend.dispatch(&mut app, req).await;

        let message = &app.store.conversations[alice].messages[0];
        assert_eq!(message.status, Some(MessageStatus::Failed));
        assert!(app.pending.sends.is_empty());
        assert_eq!(
            app.status_message,
            "Message not sent: signal-cli is not running"
        );
    }

    /// #918: why it can't be started, short enough for the status bar.
    #[tokio::test]
    async fn a_missing_signal_cli_is_named_as_the_reason() {
        let missing = crate::test_support::test_tempdir().join("signal-cli");
        let config = Config {
            signal_cli_path: missing.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let (mut client, _wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let reason = backend.try_reconnect(&config).await.unwrap_err();
        assert!(
            reason.starts_with("signal-cli can't be started: "),
            "{reason}"
        );
        assert!(!reason.contains(&config.signal_cli_path), "{reason}");
    }

    /// #918: the account check needs the network, and only runs for an account
    /// that is linked here. So offline is no reason to link again.
    #[test]
    fn an_early_exit_means_unlinked_unless_only_the_account_check_failed() {
        for (stderr, expected) in [
            (
                "Error while checking account +12025550100: chat.signal.org",
                LinkState::Linked,
            ),
            (
                "Error while checking account +12025550100: [401] Authorization failed!",
                LinkState::Unlinked,
            ),
            (
                "Error while checking account +12025550100: Missing PNI identity key, relinking required",
                LinkState::Unlinked,
            ),
            (
                "Error while checking account +12025550100: Account without ACI",
                LinkState::Unlinked,
            ),
            ("User +12025550100 is not registered.", LinkState::Unlinked),
            ("", LinkState::Unlinked),
        ] {
            assert_eq!(early_exit_link_state(stderr), expected, "{stderr}");
        }
    }

    /// Mocked-probe mapping (plan U5 test scenarios): `link_state()`
    /// delegates to this, so these pin `--check`'s registration input
    /// without spawning signal-cli.
    #[test]
    fn link_state_from_probe_maps_registration_outcomes() {
        assert_eq!(link_state_from_probe(Ok(true)), LinkState::Linked);
        assert_eq!(link_state_from_probe(Ok(false)), LinkState::Unlinked);
        // A probe that could not run cannot prove a link (fails toward
        // relinking, like the wizard's old unwrap_or(false)).
        assert_eq!(
            link_state_from_probe(Err(anyhow::anyhow!("spawn failed"))),
            LinkState::Unlinked
        );
    }

    /// #643 U16 leaves signal-cli alone: it still syncs blocks, so `/block`
    /// keeps its plain copy and the adapter still sends the `block` and
    /// `unblock` RPCs, with no status overwrite on success.
    #[tokio::test]
    async fn block_and_unblock_still_reach_signal_cli() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        assert!(backend.supports_block_sync());
        app.status_message = "blocked Alice".to_string();

        for (req, method) in [
            (
                SendRequest::Block {
                    recipient: "+15550001111".into(),
                    is_group: false,
                    previous: false,
                },
                "block",
            ),
            (
                SendRequest::Unblock {
                    recipient: "Z3JvdXBpZA==".into(),
                    is_group: true,
                },
                "unblock",
            ),
        ] {
            backend.dispatch(&mut app, req).await;
            let line: serde_json::Value =
                serde_json::from_str(&wire.try_recv().expect("RPC written")).unwrap();
            assert_eq!(line["method"], method);
        }
        assert_eq!(line_count(&mut wire), 0, "one RPC per request");
        assert_eq!(app.status_message, "blocked Alice", "no overwrite");
    }

    /// #861: signal-cli 0.14.10 has no RPC that sends a read sync on its
    /// own; its `sendReceipt` already syncs the read to our devices along
    /// with the receipt (ManagerImpl.sendReceiptMessage). So a ReadSync is
    /// a no-op here: no RPC (which would also send a receipt), no status.
    #[tokio::test]
    async fn read_sync_sends_nothing_to_signal_cli() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        app.status_message = "connected".to_string();

        backend
            .dispatch(
                &mut app,
                SendRequest::ReadSync {
                    messages: vec![("+15550001111".into(), 1_700_000_000_000)],
                },
            )
            .await;

        assert_eq!(line_count(&mut wire), 0, "no RPC for a read sync");
        assert_eq!(app.status_message, "connected");
    }

    // --- #887: a new message request re-reads the contact list ---

    /// The methods of the RPC lines written so far, draining them.
    fn methods(wire: &mut mpsc::Receiver<String>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(line) = wire.try_recv() {
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            out.push(v["method"].as_str().unwrap_or_default().to_string());
        }
        out
    }

    /// Answer the listContacts RPC written as `line`, as signal-cli's reply
    /// would, so that refresh is no longer in flight.
    fn answer_list_contacts(client: &SignalClient, line: &str) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["method"], "listContacts");
        client.answer_for_test(v["id"].as_str().unwrap());
    }

    #[tokio::test]
    async fn a_new_request_triggers_one_contact_refresh() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let t0 = Instant::now();

        app.pending.contacts_refresh = true;
        backend.refresh_contacts_at(&mut app, t0).await;
        assert_eq!(methods(&mut wire), vec!["listContacts"]);
        assert!(!app.pending.contacts_refresh, "the want is spent");

        // Nothing wanted: nothing sent, however much later.
        backend
            .refresh_contacts_at(&mut app, t0 + Duration::from_secs(600))
            .await;
        assert!(methods(&mut wire).is_empty());
    }

    /// #925: the phone's list has arrived. The one asked for at the start may
    /// be from before it, answered or not.
    #[tokio::test]
    async fn synced_contacts_are_listed_at_once() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let t0 = Instant::now();
        backend.list_contacts_at(t0).await;
        app.handle_signal_event(SignalEvent::ContactsSynced);
        backend.refresh_contacts_at(&mut app, t0).await;
        backend.refresh_contacts_at(&mut app, t0).await;
        assert_eq!(methods(&mut wire), ["listContacts", "listContacts"]);
    }

    #[tokio::test]
    async fn a_second_request_within_60s_waits_and_coalesces() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let t0 = Instant::now();
        app.pending.contacts_refresh = true;
        backend.refresh_contacts_at(&mut app, t0).await;
        let first = wire.try_recv().expect("first refresh");
        answer_list_contacts(backend.client, &first);

        // Two more requests inside the window: no RPC, the want is kept.
        for secs in [10, 30] {
            app.pending.contacts_refresh = true;
            backend
                .refresh_contacts_at(&mut app, t0 + Duration::from_secs(secs))
                .await;
            assert!(methods(&mut wire).is_empty(), "at most one per 60 s");
            assert!(app.pending.contacts_refresh, "deferred, not dropped");
        }

        // Once the window has passed: one refresh covers both.
        backend
            .refresh_contacts_at(&mut app, t0 + Duration::from_secs(61))
            .await;
        assert_eq!(methods(&mut wire), vec!["listContacts"]);
        assert!(!app.pending.contacts_refresh);
    }

    /// A request that lands while a refresh is unanswered joins it: that
    /// reply's contact list sweeps every unaccepted conversation.
    #[tokio::test]
    async fn a_request_during_an_in_flight_refresh_joins_it() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let t0 = Instant::now();
        app.pending.contacts_refresh = true;
        backend.refresh_contacts_at(&mut app, t0).await;
        assert_eq!(methods(&mut wire), vec!["listContacts"]);

        app.pending.contacts_refresh = true;
        backend
            .refresh_contacts_at(&mut app, t0 + Duration::from_secs(5))
            .await;
        assert!(methods(&mut wire).is_empty(), "one refresh in flight");
        assert!(!app.pending.contacts_refresh, "coalesced into it");
    }

    /// The startup listContacts counts as the first refresh, so the burst
    /// of requests a restart replays does not list contacts twice.
    #[tokio::test]
    async fn the_startup_listing_counts_as_a_refresh() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        backend.startup(&mut app).await;
        let startup = methods(&mut wire);
        assert_eq!(
            startup.iter().filter(|m| *m == "listContacts").count(),
            1,
            "{startup:?}"
        );

        app.pending.contacts_refresh = true;
        backend.refresh_contacts_if_wanted(&mut app).await;
        assert!(methods(&mut wire).is_empty());
        assert!(!app.pending.contacts_refresh);
    }

    // --- A changed group re-reads the group list ---

    /// One list in flight, one per interval. A change that comes while a
    /// list is on its way gets a list of its own.
    #[tokio::test]
    async fn a_changed_group_lists_groups_again() {
        let mut app = test_app();
        let (mut client, mut wire) = SignalClient::for_test("+10000000000");
        let mut backend = SignalCliBackend::new(&mut client);
        let t0 = Instant::now();
        let at = |secs| t0 + Duration::from_secs(secs);
        backend.refresh_groups_at(&mut app, t0).await;
        assert!(methods(&mut wire).is_empty(), "nothing wanted");

        app.pending.groups_refresh = true;
        backend.refresh_groups_at(&mut app, t0).await;
        let line = wire.try_recv().expect("a list");
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], "listGroups");
        assert!(!app.pending.groups_refresh);

        app.pending.groups_refresh = true;
        backend.refresh_groups_at(&mut app, at(30)).await;
        assert!(methods(&mut wire).is_empty(), "one list in flight");
        backend
            .client
            .answer_for_test(request["id"].as_str().unwrap());
        backend.refresh_groups_at(&mut app, at(4)).await;
        assert!(methods(&mut wire).is_empty(), "the last one was just sent");
        backend.refresh_groups_at(&mut app, at(5)).await;
        assert_eq!(methods(&mut wire), vec!["listGroups"]);
        assert!(!app.pending.groups_refresh);

        // An answer that never came doesn't stop the next one for good.
        app.pending.groups_refresh = true;
        backend.refresh_groups_at(&mut app, at(65)).await;
        assert_eq!(methods(&mut wire), vec!["listGroups"]);

        // Our own change waits for nothing, and its list is the last word.
        app.pending.groups_refresh = true;
        app.pending.groups_refresh_now = true;
        backend.refresh_groups_at(&mut app, at(66)).await;
        assert_eq!(methods(&mut wire), vec!["listGroups"]);
        backend.refresh_groups_at(&mut app, at(200)).await;
        assert!(methods(&mut wire).is_empty(), "nothing more wanted");
    }

    // --- #912: poll votes, from the vote overlay to signal-cli's answer ---

    const ME_912: &str = "+10000000000";
    const ALICE_912: &str = "+15551234567";
    const CAROL_UUID_912: &str = "c0c0c0c0-1111-2222-3333-444444444444";
    const GROUP_912: &str = "dGVzdGdyb3VwaWQ=";
    const POLL_912: i64 = 1_700_000_000_000;

    /// An app over the DB file at `path`, as a (re)start loads it.
    fn app_at_912(path: &std::path::Path) -> App {
        let db = Database::open(path).unwrap();
        let mut app = App::new(ME_912.to_string(), db, &path.with_file_name("config.toml"));
        app.load_from_db().unwrap();
        app.set_connected();
        app
    }

    fn db_path_912() -> std::path::PathBuf {
        crate::test_support::test_tempdir().join("siggy-test.db")
    }

    /// `author`'s poll at [`POLL_912`] in the chat `conv_id`, stored.
    fn seed_poll_912(app: &mut App, author: &str, conv_id: &str) {
        let is_outgoing = author == ME_912;
        let is_group = conv_id == GROUP_912;
        app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
            source: author.to_string(),
            timestamp: chrono::DateTime::from_timestamp_millis(POLL_912).unwrap(),
            body: Some("Lunch?".to_string()),
            group_id: is_group.then(|| conv_id.to_string()),
            is_outgoing,
            destination: (is_outgoing && !is_group).then(|| conv_id.to_string()),
            ..Default::default()
        }));
        let option = |id: i64, text: &str| PollOption {
            id,
            text: text.to_string(),
        };
        let poll = PollData {
            question: "Lunch?".to_string(),
            options: vec![option(0, "Pizza"), option(1, "Sushi"), option(2, "Tacos")],
            allow_multiple: true,
            closed: false,
        };
        let author = if is_outgoing {
            RowAuthor::Me
        } else {
            RowAuthor::Ids(vec![author.to_string()])
        };
        app.db
            .upsert_poll_data(conv_id, POLL_912, &author, &poll)
            .unwrap();
        let conv = app.store.conversations.get_mut(conv_id).unwrap();
        conv.messages.last_mut().unwrap().poll_data = Some(poll);
    }

    /// Vote for `options` through the action menu and the overlay.
    fn pick_912(app: &mut App, conv_id: &str, options: &[usize]) -> Option<SendRequest> {
        app.active_conversation = Some(conv_id.to_string());
        app.scroll.focused_index = app.store.conversations[conv_id].find_msg_idx(POLL_912);
        let menu = app.execute_action_by_hint(crate::app::ActionMenuHint::Vote);
        assert!(menu.is_none());
        // The menu opens with our current vote ticked.
        for option in 0..app.poll_vote.selections.len() {
            if app.poll_vote.selections[option] != options.contains(&option) {
                app.poll_vote.index = option;
                app.handle_poll_vote_key(KeyCode::Char(' '));
            }
        }
        app.handle_poll_vote_key(KeyCode::Enter)
    }

    /// Vote and dispatch it. Returns the request line written to signal-cli.
    async fn vote_912(
        backend: &mut SignalCliBackend<'_>,
        wire: &mut mpsc::Receiver<String>,
        app: &mut App,
        conv_id: &str,
        options: &[usize],
    ) -> serde_json::Value {
        let req = pick_912(app, conv_id, options).expect("a vote to send");
        backend.dispatch(app, req).await;
        let line = serde_json::from_str(&wire.try_recv().expect("RPC written")).unwrap();
        assert!(wire.try_recv().is_err(), "one RPC per vote");
        line
    }

    /// signal-cli answers `request`: with `error`, or with a send result.
    fn answer_912(
        backend: &SignalCliBackend<'_>,
        app: &mut App,
        request: &serde_json::Value,
        error: Option<&str>,
    ) {
        let mut reply = serde_json::json!({ "jsonrpc": "2.0", "id": request["id"] });
        match error {
            Some(message) => {
                reply["error"] =
                    serde_json::json!({ "code": -32603, "message": message, "data": null });
            }
            None => reply["result"] = serde_json::json!({ "timestamp": 1, "results": [] }),
        }
        if let Some(event) = backend.client.read_line_for_test(&reply.to_string()) {
            app.handle_signal_event(event);
        }
    }

    /// Our vote made on the phone, as its transcript arrives.
    fn phone_votes_912(app: &mut App, conv_id: &str, options: &[i64], count: i64) {
        app.handle_signal_event(SignalEvent::PollVoteReceived {
            conv_id: conv_id.to_string(),
            target_timestamp: POLL_912,
            voter: ME_912.to_string(),
            voter_name: Some("Me".to_string()),
            option_indexes: options.to_vec(),
            vote_count: count,
        });
    }

    /// Our vote on the poll is `expected`, live and after a restart.
    fn assert_own_vote_912(
        app: &App,
        path: &std::path::Path,
        conv_id: &str,
        expected: Option<&[i64]>,
    ) {
        for (when, app) in [("live", app), ("after restart", &app_at_912(path))] {
            let conv = &app.store.conversations[conv_id];
            let votes = &conv.messages[conv.find_msg_idx(POLL_912).unwrap()].poll_votes;
            let own: Vec<&[i64]> = votes.iter().map(|v| v.option_indexes.as_slice()).collect();
            assert_eq!(own, Vec::from_iter(expected), "{when}");
        }
    }

    /// The whole request, so nothing signal-cli requires can go missing: it
    /// throws without a `voteCount` (SendPollVoteCommand).
    #[rstest]
    #[case::their_poll(ALICE_912, ALICE_912)]
    #[case::own_poll(ME_912, ALICE_912)]
    #[case::group_member(ALICE_912, GROUP_912)]
    #[case::own_poll_in_group(ME_912, GROUP_912)]
    #[case::uuid_only(CAROL_UUID_912, CAROL_UUID_912)]
    #[case::uuid_only_in_group(CAROL_UUID_912, GROUP_912)]
    #[tokio::test]
    async fn a_vote_sends_every_param(#[case] author: &str, #[case] conv_id: &str) {
        let mut app = app_at_912(&db_path_912());
        seed_poll_912(&mut app, author, conv_id);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);

        let line = vote_912(&mut backend, &mut wire, &mut app, conv_id, &[0, 2]).await;

        assert_eq!(line["method"], "sendPollVote");
        let mut expected = serde_json::json!({
            "account": ME_912, "pollAuthor": author, "pollTimestamp": POLL_912,
            "option": [0, 2], "voteCount": 1,
        });
        if conv_id == GROUP_912 {
            expected["groupId"] = conv_id.into();
        } else {
            expected["recipient"] = serde_json::json!([conv_id]);
        }
        assert_eq!(line["params"], expected);
    }

    /// Other clients drop a vote whose count is not above the last one.
    #[tokio::test]
    async fn every_new_vote_raises_the_count() {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        let mut counts = Vec::new();

        for option in [0, 1] {
            let line = vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[option]).await;
            counts.push(line["params"]["voteCount"].clone());
            answer_912(&backend, &mut app, &line, None);
        }
        assert_own_vote_912(&app, &path, ALICE_912, Some(&[1]));
        assert!(app.pending.undos.is_empty(), "answered, nothing to undo");

        let mut app = app_at_912(&path);
        let line = vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[2]).await;
        counts.push(line["params"]["voteCount"].clone());

        // The phone voted too; an older one of its votes arrives late.
        phone_votes_912(&mut app, ALICE_912, &[0], 7);
        phone_votes_912(&mut app, ALICE_912, &[1], 5);
        assert_own_vote_912(&app, &path, ALICE_912, Some(&[0]));
        let mut app = app_at_912(&path);
        let line = vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[2]).await;
        counts.push(line["params"]["voteCount"].clone());

        assert_eq!(counts, [1, 2, 3, 8]);
    }

    /// A failed vote puts the previous one back and says so. Its count is
    /// spent: the request may have reached someone before it failed.
    #[rstest]
    #[tokio::test]
    async fn a_failed_vote_is_undone(
        #[values(ALICE_912, GROUP_912)] conv_id: &str,
        #[values(false, true)] voted_before: bool,
    ) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, conv_id);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        let before: Option<&[i64]> = voted_before.then_some(&[0]);
        if voted_before {
            let line = vote_912(&mut backend, &mut wire, &mut app, conv_id, &[0]).await;
            answer_912(&backend, &mut app, &line, None);
        }

        let line = vote_912(&mut backend, &mut wire, &mut app, conv_id, &[1]).await;
        assert_own_vote_912(&app, &path, conv_id, Some(&[1]));
        answer_912(&backend, &mut app, &line, Some("Failed to send message"));

        assert_own_vote_912(&app, &path, conv_id, before);
        assert_eq!(
            app.status_message,
            "Vote not sent, so it was undone: Failed to send message"
        );
        let failed = line["params"]["voteCount"].as_i64().unwrap();
        let line = vote_912(&mut backend, &mut wire, &mut app, conv_id, &[1]).await;
        assert_eq!(line["params"]["voteCount"], failed + 1);
    }

    /// Two votes on the way at once; signal-cli answers in any order.
    #[rstest]
    #[case::first_fails([(0, false), (1, true)], Some(2))]
    #[case::first_fails_last([(1, true), (0, false)], Some(2))]
    #[case::second_fails([(0, true), (1, false)], Some(1))]
    #[case::second_fails_first([(1, false), (0, true)], Some(1))]
    #[case::both_fail([(0, false), (1, false)], None)]
    #[case::both_fail_reversed([(1, false), (0, false)], None)]
    #[tokio::test]
    async fn overlapping_votes_undo_only_what_failed(
        #[case] answers: [(usize, bool); 2],
        #[case] expected: Option<i64>,
    ) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        let mut lines = Vec::new();
        for option in [1, 2] {
            lines.push(vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[option]).await);
        }
        for (vote, ok) in answers {
            answer_912(&backend, &mut app, &lines[vote], (!ok).then_some("boom"));
        }
        let expected = expected.as_ref().map(std::slice::from_ref);
        assert_own_vote_912(&app, &path, ALICE_912, expected);
    }

    /// A vote from the phone that arrives while ours is on its way is not
    /// lost when ours fails, whichever of the two is newer.
    #[rstest]
    #[case::newer(3)]
    #[case::older(2)]
    #[tokio::test]
    async fn a_failed_vote_keeps_the_phones(#[case] phone_count: i64) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        // Counts 1 and 2 are spent here, so the vote on its way has 3.
        phone_votes_912(&mut app, ALICE_912, &[0], 1);
        let line = vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[1]).await;
        answer_912(&backend, &mut app, &line, Some("boom"));
        let line = vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[1]).await;
        assert_eq!(line["params"]["voteCount"], 3);

        phone_votes_912(&mut app, ALICE_912, &[2], phone_count);
        answer_912(&backend, &mut app, &line, Some("boom"));

        assert_own_vote_912(&app, &path, ALICE_912, Some(&[2]));
    }

    /// #918: signal-cli has exited, but its stdin still takes lines. With a
    /// vote `in_flight`, neither may stay.
    #[rstest]
    #[tokio::test]
    async fn a_vote_cast_while_signal_cli_is_down_is_undone(
        #[values(false, true)] in_flight: bool,
    ) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        if in_flight {
            vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[1]).await;
        }
        backend.client.end_for_test();

        let req = pick_912(&mut app, ALICE_912, &[2]).unwrap();
        backend.dispatch(&mut app, req).await;
        assert_eq!(
            app.status_message,
            "Vote not sent, so it was undone: signal-cli is not running"
        );
        let shown: Option<&[i64]> = in_flight.then_some(&[1]);
        assert_own_vote_912(&app, &path, ALICE_912, shown);

        for event in backend.client.exit_for_test() {
            app.handle_signal_event(event);
        }
        assert_own_vote_912(&app, &path, ALICE_912, None);
        assert!(app.pending.undos.is_empty());
    }

    /// An executable that stands in for signal-cli.
    #[cfg(unix)]
    fn script(body: &str) -> Config {
        use std::os::unix::fs::PermissionsExt;
        let path = crate::test_support::test_tempdir().join("signal-cli");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        Config {
            signal_cli_path: path.to_string_lossy().into_owned(),
            ..Default::default()
        }
    }

    /// `try_reconnect`, again if another test is just starting a process: that
    /// one can briefly hold our script open for writing ("text file busy").
    #[cfg(unix)]
    async fn reconnect_to(backend: &mut SignalCliBackend<'_>, config: &Config) {
        for _ in 0..100 {
            match backend.try_reconnect(config).await {
                Ok(()) => return,
                Err(e) if e.contains("busy") => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(e) => panic!("{e}"),
            }
        }
        panic!("still busy");
    }

    /// #918: a vote for the restarted signal-cli, which takes the request and
    /// then answers it or exits.
    #[cfg(unix)]
    #[rstest]
    #[case::answers(
        r#"read -r line
        id=${line#*'"id":"'}
        echo "{\"jsonrpc\":\"2.0\",\"result\":{},\"id\":\"${id%%'"'*}\"}"
        read -r line"#,
        Some(1)
    )]
    #[case::exits("read -r line; exit 3", None)]
    #[tokio::test]
    async fn a_vote_cast_while_signal_cli_restarts_is_sent_or_undone(
        #[case] signal_cli: &str,
        #[case] expected: Option<i64>,
    ) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, _wire) = SignalClient::for_test(ME_912);
        client.end_for_test();
        let mut backend = SignalCliBackend::new(&mut client);
        reconnect_to(&mut backend, &script(signal_cli)).await;

        assert!(!backend.has_answered());
        let req = pick_912(&mut app, ALICE_912, &[1]).unwrap();
        backend.dispatch(&mut app, req).await;
        assert_own_vote_912(&app, &path, ALICE_912, Some(&[1]));

        let deadline = Instant::now() + Duration::from_secs(10);
        while !app.pending.undos.is_empty() {
            assert!(Instant::now() < deadline, "the vote was never settled");
            tokio::time::sleep(Duration::from_millis(5)).await;
            backend.drain_events(&mut app);
        }
        assert_eq!(backend.has_answered(), expected.is_some());
        let expected = expected.as_ref().map(std::slice::from_ref);
        assert_own_vote_912(&app, &path, ALICE_912, expected);
    }

    #[rstest]
    #[tokio::test]
    async fn a_vote_is_undone_when_signal_cli_is_gone(#[values(false, true)] before_send: bool) {
        let path = db_path_912();
        let mut app = app_at_912(&path);
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        let (mut client, mut wire) = SignalClient::for_test(ME_912);
        let mut backend = SignalCliBackend::new(&mut client);
        if before_send {
            drop(wire);
            let req = pick_912(&mut app, ALICE_912, &[1]).unwrap();
            backend.dispatch(&mut app, req).await;
        } else {
            vote_912(&mut backend, &mut wire, &mut app, ALICE_912, &[1]).await;
            for event in backend.client.exit_for_test() {
                app.handle_signal_event(event);
            }
        }
        assert_own_vote_912(&app, &path, ALICE_912, None);
        assert!(
            app.status_message
                .starts_with("Vote not sent, so it was undone: "),
            "got {:?}",
            app.status_message
        );
    }

    /// Until the server has a poll it has no timestamp to vote on.
    #[rstest]
    #[case::sending(MessageStatus::Sending, "can't vote: this poll is still being sent")]
    #[case::failed(MessageStatus::Failed, "can't vote: this poll was never sent")]
    fn a_poll_that_was_not_sent_takes_no_vote(
        #[case] status: MessageStatus,
        #[case] refusal: &str,
    ) {
        let mut app = app_at_912(&db_path_912());
        seed_poll_912(&mut app, ME_912, ALICE_912);
        let conv = app.store.conversations.get_mut(ALICE_912).unwrap();
        conv.messages[0].status = Some(status);
        assert!(pick_912(&mut app, ALICE_912, &[0]).is_none());
        assert_eq!(app.status_message, refusal);
        assert!(!app.has_overlay());
    }

    #[test]
    fn submitting_no_choice_sends_nothing() {
        let mut app = app_at_912(&db_path_912());
        seed_poll_912(&mut app, ALICE_912, ALICE_912);
        assert!(pick_912(&mut app, ALICE_912, &[]).is_none());
        let conv = &app.store.conversations[ALICE_912];
        assert!(conv.messages[0].poll_votes.is_empty());
    }

    // --- #917: /profile sends only what the user changed ---

    const GIVEN: usize = 0;
    const FAMILY: usize = 1;
    const ABOUT: usize = 2;
    const EMOJI: usize = 3;
    const SAVE: usize = 4;

    /// siggy with `/profile` just opened, and signal-cli's end of the wire.
    struct Profile917 {
        app: App,
        client: SignalClient,
        wire: mpsc::Receiver<String>,
        /// The request for our own profile that opening it wrote.
        load: serde_json::Value,
    }

    impl Profile917 {
        async fn open() -> Self {
            let (client, wire) = SignalClient::for_test(ME_912);
            let mut profile = Self {
                app: test_app(),
                client,
                wire,
                load: serde_json::Value::Null,
            };
            profile.reopen().await;
            profile
        }

        /// Opened, and signal-cli has answered with a full profile.
        async fn open_loaded() -> Self {
            let mut profile = Self::open().await;
            profile.answer_load(own_profile_917(
                "Ann",
                Some("Example"),
                Some("Climbing"),
                Some("🧗"),
            ));
            profile
        }

        async fn reopen(&mut self) {
            self.app.input.buffer = "/profile".to_string();
            let req = self.app.handle_input();
            self.dispatch(req).await;
            assert!(self.is_open());
            let mut requests = self.requests();
            assert_eq!(requests.len(), 1, "one request, for our own profile");
            self.load = requests.remove(0);
        }

        async fn dispatch(&mut self, req: Option<SendRequest>) {
            if let Some(req) = req {
                SignalCliBackend::new(&mut self.client)
                    .dispatch(&mut self.app, req)
                    .await;
            }
        }

        async fn press(&mut self, code: KeyCode) {
            let req = self.app.handle_profile_key(code);
            self.dispatch(req).await;
        }

        async fn go_to(&mut self, row: usize) {
            for _ in 0..SAVE {
                self.press(KeyCode::Up).await;
            }
            for _ in 0..row {
                self.press(KeyCode::Down).await;
            }
        }

        /// Open `field` for editing and replace its text, without confirming.
        async fn type_over(&mut self, field: usize, text: &str) {
            self.go_to(field).await;
            self.press(KeyCode::Enter).await;
            for _ in 0..20 {
                self.press(KeyCode::Backspace).await;
            }
            for c in text.chars() {
                self.press(KeyCode::Char(c)).await;
            }
        }

        async fn edit(&mut self, field: usize, text: &str) {
            self.type_over(field, text).await;
            self.press(KeyCode::Enter).await;
        }

        async fn clear(&mut self, field: usize) {
            self.go_to(field).await;
            self.press(KeyCode::Char('x')).await;
        }

        /// Press Save. Returns the requests that wrote.
        async fn save(&mut self) -> Vec<serde_json::Value> {
            self.go_to(SAVE).await;
            self.press(KeyCode::Enter).await;
            self.requests()
        }

        /// Press Save. Returns the params of the one updateProfile, without
        /// our account.
        async fn saved_params(&mut self) -> serde_json::Value {
            let requests = self.save().await;
            assert_eq!(requests.len(), 1, "one request per save");
            assert_eq!(requests[0]["method"], "updateProfile");
            let mut params = requests[0]["params"].clone();
            assert_eq!(params["account"], ME_912);
            params.as_object_mut().unwrap().remove("account");
            params
        }

        fn requests(&mut self) -> Vec<serde_json::Value> {
            let mut lines = Vec::new();
            while let Ok(line) = self.wire.try_recv() {
                lines.push(serde_json::from_str(&line).unwrap());
            }
            lines
        }

        /// signal-cli answers `request` with `key` ("result" or "error").
        fn answer(&mut self, request: &serde_json::Value, key: &str, value: serde_json::Value) {
            let reply = serde_json::json!({ "jsonrpc": "2.0", "id": request["id"], key: value });
            if let Some(event) = self.client.read_line_for_test(&reply.to_string()) {
                self.app.handle_signal_event(event);
            }
        }

        fn answer_load(&mut self, result: serde_json::Value) {
            let load = self.load.clone();
            self.answer(&load, "result", result);
        }

        fn is_open(&self) -> bool {
            self.app.is_overlay(OverlayKind::Profile)
        }

        /// The four values on screen.
        fn shown(&mut self) -> [String; 4] {
            let screen = ratatui::backend::TestBackend::new(100, 40);
            let mut terminal = ratatui::Terminal::new(screen).unwrap();
            terminal
                .draw(|frame| crate::ui::draw(frame, &mut self.app))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let rows: Vec<String> = (0..40)
                .map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            ["Given name ", "Family name ", "About   ", "About emoji "].map(|label| {
                let (_, rest) = rows.iter().find_map(|row| row.split_once(label)).unwrap();
                rest.split('│').next().unwrap().trim().to_string()
            })
        }
    }

    /// signal-cli's answer about our own account (ListContactsCommand).
    fn own_profile_917(
        given_name: &str,
        family_name: Option<&str>,
        about: Option<&str>,
        about_emoji: Option<&str>,
    ) -> serde_json::Value {
        serde_json::json!([{
            "number": ME_912, "uuid": null, "name": null, "profileSharing": false,
            "profile": {
                "lastUpdateTimestamp": 1, "givenName": given_name, "familyName": family_name,
                "about": about, "aboutEmoji": about_emoji, "hasAvatar": false, "badges": [],
            },
        }])
    }

    /// listContacts leaves our own account out unless it is asked for with
    /// `allRecipients`: it may not count as a contact.
    #[tokio::test]
    async fn opening_the_profile_asks_for_our_own() {
        let mut profile = Profile917::open().await;
        assert_eq!(profile.load["method"], "listContacts");
        assert_eq!(
            profile.load["params"],
            serde_json::json!({ "account": ME_912, "recipient": [ME_912], "allRecipients": true })
        );
        assert_eq!(profile.shown(), ["(unchanged)"; 4], "still loading");

        profile.answer_load(own_profile_917("Ann", Some("Example"), None, Some("")));
        assert_eq!(profile.shown(), ["Ann", "Example", "(empty)", "(empty)"]);
        assert!(profile.app.store.conversations.is_empty(), "no chat for it");
    }

    /// signal-cli reports a profile it could not fetch as one with no
    /// values. Every real profile has a given name.
    #[rstest]
    #[case::unknown_account("result", serde_json::json!([]))]
    #[case::no_profile("result", serde_json::json!([{ "number": ME_912, "profile": null }]))]
    #[case::never_fetched("result", serde_json::json!([{
        "number": ME_912,
        "profile": { "givenName": null, "familyName": null, "about": null, "aboutEmoji": null },
    }]))]
    #[case::error("error", serde_json::json!({ "code": -32603, "message": "boom", "data": null }))]
    #[tokio::test]
    async fn an_unavailable_profile_is_not_shown_as_empty(
        #[case] key: &str,
        #[case] value: serde_json::Value,
    ) {
        let mut profile = Profile917::open().await;
        let load = profile.load.clone();
        profile.answer(&load, key, value);
        assert_eq!(profile.shown(), ["(unchanged)"; 4]);
        profile.edit(GIVEN, "Robin").await;
        assert_eq!(
            profile.saved_params().await,
            serde_json::json!({ "givenName": "Robin" })
        );
    }

    /// The whole request each time: signal-cli keeps a field that is left
    /// out and clears one that is "" (ProfileHelper.setProfile).
    #[rstest]
    #[case::given(&[(GIVEN, "Robin")], serde_json::json!({ "givenName": "Robin" }))]
    #[case::family(&[(FAMILY, "Doe")], serde_json::json!({ "familyName": "Doe" }))]
    #[case::about(&[(ABOUT, "Sailing")], serde_json::json!({ "about": "Sailing" }))]
    #[case::emoji(&[(EMOJI, "⛵")], serde_json::json!({ "aboutEmoji": "⛵" }))]
    #[case::two(
        &[(FAMILY, "Doe"), (EMOJI, "⛵")],
        serde_json::json!({ "familyName": "Doe", "aboutEmoji": "⛵" })
    )]
    #[case::all(
        &[(GIVEN, "Robin"), (FAMILY, "Doe"), (ABOUT, "Sailing"), (EMOJI, "⛵")],
        serde_json::json!({
            "givenName": "Robin", "familyName": "Doe", "about": "Sailing", "aboutEmoji": "⛵",
        })
    )]
    #[tokio::test]
    async fn only_changed_fields_are_sent(
        #[case] edits: &[(usize, &str)],
        #[case] expected: serde_json::Value,
        #[values(false, true)] loaded: bool,
    ) {
        let mut profile = if loaded {
            Profile917::open_loaded().await
        } else {
            Profile917::open().await
        };
        for (field, text) in edits {
            profile.edit(*field, text).await;
        }
        assert_eq!(profile.saved_params().await, expected);
    }

    #[tokio::test]
    async fn emptying_a_known_field_clears_it() {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(FAMILY, "").await;
        assert_eq!(profile.shown()[FAMILY], "(will be cleared)");
        assert_eq!(
            profile.saved_params().await,
            serde_json::json!({ "familyName": "" })
        );
    }

    /// Without the current value an empty input could mean "clear" or
    /// "never mind", so clearing has a key of its own.
    #[rstest]
    #[tokio::test]
    async fn x_clears_a_field_even_if_the_profile_is_unknown(#[values(false, true)] loaded: bool) {
        let mut profile = if loaded {
            Profile917::open_loaded().await
        } else {
            Profile917::open().await
        };
        let before = profile.shown();
        profile.clear(ABOUT).await;
        assert_eq!(profile.shown()[ABOUT], "(will be cleared)");
        profile.clear(ABOUT).await;
        assert_eq!(profile.shown(), before, "x again takes it back");

        profile.clear(ABOUT).await;
        profile.clear(EMOJI).await;
        assert_eq!(
            profile.saved_params().await,
            serde_json::json!({ "about": "", "aboutEmoji": "" })
        );
    }

    #[tokio::test]
    async fn saving_without_a_change_sends_nothing() {
        for loaded in [false, true] {
            let mut profile = if loaded {
                Profile917::open_loaded().await
            } else {
                Profile917::open().await
            };
            let before = profile.shown();
            // Looked at, typed and taken back, and retyped as it was.
            profile.go_to(ABOUT).await;
            profile.press(KeyCode::Enter).await;
            profile.press(KeyCode::Enter).await;
            profile.type_over(FAMILY, "Doe").await;
            profile.press(KeyCode::Esc).await;
            if loaded {
                profile.edit(FAMILY, "Doe").await;
                profile.edit(FAMILY, "Example").await;
            } else {
                profile.edit(FAMILY, "Doe").await;
                profile.edit(FAMILY, "").await;
            }
            assert_eq!(profile.shown(), before);

            assert_eq!(profile.save().await, Vec::<serde_json::Value>::new());
            assert_eq!(profile.app.status_message, "Nothing to change");
        }
    }

    /// Signal profiles need a given name. signal-cli would upload "".
    #[tokio::test]
    async fn an_empty_given_name_is_refused() {
        let mut profile = Profile917::open_loaded().await;
        for text in ["", "  "] {
            profile.app.status_message.clear();
            profile.edit(GIVEN, text).await;
            assert_eq!(profile.app.status_message, "The given name can't be empty");
            profile.press(KeyCode::Esc).await;
            assert_eq!(profile.shown()[GIVEN], "Ann");
        }
        profile.app.status_message.clear();
        profile.clear(GIVEN).await;
        assert_eq!(profile.app.status_message, "The given name can't be empty");
        assert_eq!(profile.save().await, Vec::<serde_json::Value>::new());
    }

    #[tokio::test]
    async fn a_late_profile_does_not_overwrite_what_the_user_types() {
        let mut profile = Profile917::open().await;
        profile.edit(FAMILY, "Doe").await;
        profile.clear(EMOJI).await;
        profile.type_over(ABOUT, "Sai").await;

        profile.answer_load(own_profile_917(
            "Ann",
            Some("Example"),
            Some("Climbing"),
            Some("🧗"),
        ));
        assert_eq!(profile.shown(), ["Ann", "Doe", "Sai█", "(will be cleared)"]);

        for c in "ling".chars() {
            profile.press(KeyCode::Char(c)).await;
        }
        profile.press(KeyCode::Enter).await;
        assert_eq!(
            profile.saved_params().await,
            serde_json::json!({ "familyName": "Doe", "about": "Sailing", "aboutEmoji": "" })
        );
    }

    /// A loaded text can be wider than the editor. What is typed goes to its
    /// end, so that is the part to show.
    #[tokio::test]
    async fn editing_a_long_text_shows_its_end() {
        let mut profile = Profile917::open().await;
        let about = format!("{} 🧗 the end", "Climbing ".repeat(10));
        profile.answer_load(own_profile_917("Ann", None, Some(&about), None));
        let shown = profile.shown()[ABOUT].clone();
        assert!(shown.starts_with("Climbing "), "got {shown:?}");
        profile.go_to(ABOUT).await;
        profile.press(KeyCode::Enter).await;
        let shown = profile.shown()[ABOUT].clone();
        assert!(shown.ends_with("the end█"), "got {shown:?}");
    }

    /// The input was empty because the value was unknown, not because the
    /// user emptied it.
    #[tokio::test]
    async fn a_late_profile_does_not_turn_an_untouched_input_into_a_clear() {
        let mut profile = Profile917::open().await;
        profile.go_to(ABOUT).await;
        profile.press(KeyCode::Enter).await;
        profile.answer_load(own_profile_917("Ann", None, Some("Climbing"), None));
        profile.press(KeyCode::Enter).await;
        assert_eq!(profile.shown()[ABOUT], "Climbing");
        assert_eq!(profile.save().await, Vec::<serde_json::Value>::new());
    }

    /// An answer to an earlier `/profile` can be older than a save since.
    #[tokio::test]
    async fn only_the_latest_load_counts() {
        let mut profile = Profile917::open().await;
        let earlier = profile.load.clone();
        profile.press(KeyCode::Esc).await;
        profile.reopen().await;
        profile.answer(&earlier, "result", own_profile_917("Old", None, None, None));
        assert_eq!(profile.shown(), ["(unchanged)"; 4]);
        profile.answer_load(own_profile_917("Ann", None, None, None));
        assert_eq!(profile.shown()[GIVEN], "Ann");
    }

    #[tokio::test]
    async fn a_profile_is_updated_once_signal_cli_says_so() {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(GIVEN, "Robin").await;
        let request = profile.save().await.remove(0);
        assert_ne!(profile.app.status_message, "Profile updated");
        assert!(profile.is_open());
        assert_eq!(
            profile.save().await,
            Vec::<serde_json::Value>::new(),
            "already on its way"
        );

        profile.answer(&request, "result", serde_json::json!({}));
        assert_eq!(profile.app.status_message, "Profile updated");
        assert!(!profile.is_open());

        profile.reopen().await;
        assert_eq!(profile.shown(), ["(unchanged)"; 4], "the edits are done");
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Failure917 {
        ErrorReply,
        Exit,
        NotRunning,
    }

    #[rstest]
    #[tokio::test]
    async fn a_failed_update_keeps_what_the_user_typed(
        #[values(Failure917::ErrorReply, Failure917::Exit, Failure917::NotRunning)]
        failure: Failure917,
    ) {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(GIVEN, "Robin").await;
        profile.clear(ABOUT).await;
        if failure == Failure917::NotRunning {
            profile.wire.close();
        }
        let requests = profile.save().await;
        match failure {
            Failure917::ErrorReply => profile.answer(
                &requests[0],
                "error",
                serde_json::json!({ "code": -3, "message": "Update profile error: x", "data": null }),
            ),
            Failure917::Exit => {
                for event in profile.client.exit_for_test() {
                    profile.app.handle_signal_event(event);
                }
            }
            Failure917::NotRunning => {}
        }
        let status = &profile.app.status_message;
        assert!(
            status.starts_with("Profile update failed: "),
            "got {status:?}"
        );
        assert!(profile.is_open());
        assert_eq!(
            profile.shown(),
            ["Robin", "Example", "(will be cleared)", "🧗"]
        );
        if failure == Failure917::ErrorReply {
            assert_eq!(
                profile.saved_params().await,
                serde_json::json!({ "givenName": "Robin", "about": "" }),
                "Save again retries"
            );
        }
    }

    /// Discarding drops the edits, unless they are being saved: that can still
    /// fail.
    #[tokio::test]
    async fn closing_the_profile_while_it_saves_keeps_a_failed_edit() {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(GIVEN, "Robin").await;
        let request = profile.save().await.remove(0);
        profile.press(KeyCode::Esc).await;
        assert!(!profile.is_open());
        profile.answer(
            &request,
            "error",
            serde_json::json!({ "code": -3, "message": "offline", "data": null }),
        );
        assert_eq!(
            profile.app.status_message,
            "Profile update failed: offline (/profile to retry)"
        );
        profile.reopen().await;
        assert_eq!(profile.shown()[GIVEN], "Robin");

        profile.press(KeyCode::Esc).await;
        assert!(profile.is_open(), "asks first");
        profile.press(KeyCode::Esc).await;
        profile.reopen().await;
        assert_eq!(profile.shown()[GIVEN], "(unchanged)");
    }

    /// Esc with unsaved changes asks first. Only Enter saves them, and any
    /// key but Esc keeps them.
    #[tokio::test]
    async fn closing_the_profile_asks_about_unsaved_changes() {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(ABOUT, "Sailing").await;
        profile.press(KeyCode::Esc).await;
        assert!(profile.is_open());

        // `x` would clear the field, but it only answers the question.
        profile.press(KeyCode::Char('x')).await;
        assert!(profile.is_open());
        assert_eq!(profile.shown()[ABOUT], "Sailing");
        assert_eq!(profile.requests(), Vec::<serde_json::Value>::new());

        profile.press(KeyCode::Esc).await;
        profile.press(KeyCode::Enter).await;
        let requests = profile.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["params"]["about"], "Sailing");
        profile.answer(&requests[0], "result", serde_json::json!({}));
        assert!(!profile.is_open());
    }

    /// Text typed and put back as it was is no change to ask about.
    #[tokio::test]
    async fn closing_an_unchanged_profile_does_not_ask() {
        let mut profile = Profile917::open_loaded().await;
        profile.edit(FAMILY, "Doe").await;
        profile.edit(FAMILY, "Example").await;
        profile.press(KeyCode::Esc).await;
        assert!(!profile.is_open());
    }

    fn line_count(wire: &mut mpsc::Receiver<String>) -> usize {
        let mut n = 0;
        while wire.try_recv().is_ok() {
            n += 1;
        }
        n
    }
}
