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
use crate::handlers;
use crate::input;
use crate::link;
use crate::signal::client::SignalClient;
use crate::signal::types::{LinkState, SignalEvent};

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

/// User-facing reason for a signal-cli disconnect: its last stderr line if
/// any, else its exit status, else a generic message.
fn disconnect_message(stderr: &str, exit_info: Option<Option<i32>>) -> String {
    if let Some(last_line) = stderr.lines().last().filter(|l| !l.is_empty()) {
        format!("signal-cli: {last_line}")
    } else if let Some(code) = exit_info {
        match code {
            Some(c) => format!("signal-cli exited with code {c}"),
            None => "signal-cli killed by signal".to_string(),
        }
    } else {
        "signal-cli disconnected".to_string()
    }
}

/// Record a disconnect on `app`. Only the first reason sticks.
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
}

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
        }
    }

    /// `listContacts`, recorded as the gate's latest refresh.
    async fn list_contacts_at(&mut self, now: Instant) {
        let id = self.client.list_contacts().await.ok();
        self.contact_refresh.record(id, now);
    }

    /// [`Backend::refresh_contacts_if_wanted`] at a given time (testable).
    async fn refresh_contacts_at(&mut self, app: &mut App, now: Instant) {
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
    /// linked. Byte-identical relocation of `run_main_flow`'s old inline
    /// `wait_for_ready` + stderr debug log; only the *inference* moved here -
    /// the raw process plumbing (`wait_for_ready`, stderr capture) stays on
    /// [`SignalClient`]. This sniff can only distinguish "exited early" from
    /// "still running", so it never reports [`LinkState::Corrupt`].
    pub async fn startup_link_state(client: &mut SignalClient) -> LinkState {
        if client.wait_for_ready(Duration::from_millis(500)).await {
            LinkState::Linked
        } else {
            let stderr = client.stderr_output();
            debug_log::logf(format_args!(
                "signal-cli exited early during startup, stderr: {stderr}"
            ));
            LinkState::Unlinked
        }
    }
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
                        app.status_message = format!("send error: {e}");
                        // The request never reached signal-cli, so no SendFailed event
                        // will ever arrive - mark the optimistic message Failed here
                        // or it stays in Sending forever (#486).
                        handlers::signal::mark_send_failed(app, &recipient, local_ts_ms);
                        // RPC failed to send - delete temp file immediately (signal-cli never saw it)
                        for path in &attachments {
                            if path.starts_with(&app.paste_temp_path) {
                                let _ = std::fs::remove_file(path);
                            }
                        }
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
            } => {
                if let Err(e) = self
                    .client
                    .send_reaction(
                        &conv_id,
                        is_group,
                        &emoji,
                        &target_author,
                        target_timestamp,
                        remove,
                    )
                    .await
                {
                    app.status_message = format!("reaction error: {e}");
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
                        app.status_message = format!("edit error: {e}");
                    }
                }
            }
            SendRequest::RemoteDelete {
                recipient,
                is_group,
                target_timestamp,
            } => {
                if let Err(e) = self
                    .client
                    .send_remote_delete(&recipient, is_group, target_timestamp)
                    .await
                {
                    app.status_message = format!("delete error: {e}");
                }
            }
            SendRequest::Typing {
                recipient,
                is_group,
                stop,
            } => {
                let _ = self.client.send_typing(&recipient, is_group, stop).await;
            }
            SendRequest::ReadReceipt {
                recipient,
                timestamps,
            } => {
                if let Err(e) = self.client.send_read_receipt(&recipient, &timestamps).await {
                    debug_log::logf(format_args!("read receipt error: {e}"));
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
                let result = if is_group {
                    self.client
                        .send_update_group_expiration(&conv_id, seconds)
                        .await
                } else {
                    self.client
                        .send_update_contact_expiration(&conv_id, seconds)
                        .await
                };
                app.status_message = match result {
                    Err(e) => format!("expiration error: {e}"),
                    Ok(_) => input::disappearing_status(seconds),
                };
            }
            SendRequest::CreateGroup { name } => match self.client.create_group(&name, &[]).await {
                Err(e) => {
                    app.status_message = format!("create group error: {e}");
                }
                _ => {
                    app.status_message = format!("Created group \"{}\"", name);
                    let _ = self.client.list_groups().await;
                }
            },
            SendRequest::AddGroupMembers { group_id, members } => {
                match self.client.add_group_members(&group_id, &members).await {
                    Err(e) => {
                        app.status_message = format!("add member error: {e}");
                    }
                    _ => {
                        let names: Vec<String> = members
                            .iter()
                            .map(|m| {
                                app.store
                                    .person_name(m)
                                    .map(str::to_string)
                                    .unwrap_or_else(|| m.clone())
                            })
                            .collect();
                        app.status_message = format!("Added {}", names.join(", "));
                        let _ = self.client.list_groups().await;
                    }
                }
            }
            SendRequest::RemoveGroupMembers { group_id, members } => {
                match self.client.remove_group_members(&group_id, &members).await {
                    Err(e) => {
                        app.status_message = format!("remove member error: {e}");
                    }
                    _ => {
                        let names: Vec<String> = members
                            .iter()
                            .map(|m| {
                                app.store
                                    .person_name(m)
                                    .map(str::to_string)
                                    .unwrap_or_else(|| m.clone())
                            })
                            .collect();
                        app.status_message = format!("Removed {}", names.join(", "));
                        let _ = self.client.list_groups().await;
                    }
                }
            }
            SendRequest::RenameGroup { group_id, name } => {
                match self.client.rename_group(&group_id, &name).await {
                    Err(e) => {
                        app.status_message = format!("rename group error: {e}");
                    }
                    _ => {
                        // Update locally for instant visual feedback
                        if let Some(conv) = app.store.conversations.get_mut(&group_id) {
                            conv.name = name.clone();
                        }
                        app.store
                            .contact_names
                            .insert(group_id.clone(), name.clone());
                        app.status_message = format!("Renamed group to \"{}\"", name);
                        let _ = self.client.list_groups().await;
                    }
                }
            }
            SendRequest::LeaveGroup { group_id } => match self.client.quit_group(&group_id).await {
                Err(e) => {
                    app.status_message = format!("leave group error: {e}");
                }
                _ => {
                    let name = app
                        .store
                        .conversations
                        .get(&group_id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| group_id.clone());
                    app.store.conversations.remove(&group_id);
                    app.store.conversation_order.retain(|id| id != &group_id);
                    app.store.groups.remove(&group_id);
                    if app.active_conversation.as_ref() == Some(&group_id) {
                        app.active_conversation = None;
                    }
                    app.status_message = format!("Left group \"{}\"", name);
                }
            },
            SendRequest::Block {
                recipient,
                is_group,
            } => {
                if let Err(e) = self.client.block_contact(&recipient, is_group).await {
                    app.status_message = format!("block error: {e}");
                }
            }
            SendRequest::Unblock {
                recipient,
                is_group,
            } => {
                if let Err(e) = self.client.unblock_contact(&recipient, is_group).await {
                    app.status_message = format!("unblock error: {e}");
                }
            }
            SendRequest::Pin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
                pin_duration,
            } => {
                if let Err(e) = self
                    .client
                    .send_pin_message(
                        &recipient,
                        is_group,
                        &target_author,
                        target_timestamp,
                        pin_duration,
                    )
                    .await
                {
                    app.status_message = format!("pin error: {e}");
                }
            }
            SendRequest::Unpin {
                recipient,
                is_group,
                target_author,
                target_timestamp,
            } => {
                if let Err(e) = self
                    .client
                    .send_unpin_message(&recipient, is_group, &target_author, target_timestamp)
                    .await
                {
                    app.status_message = format!("unpin error: {e}");
                }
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
            } => {
                if let Err(e) = self
                    .client
                    .send_poll_vote(
                        &recipient,
                        is_group,
                        &poll_author,
                        poll_timestamp,
                        &option_indexes,
                        vote_count,
                    )
                    .await
                {
                    app.status_message = format!("vote error: {e}");
                }
            }
            SendRequest::PollTerminate {
                recipient,
                is_group,
                poll_timestamp,
            } => {
                if let Err(e) = self
                    .client
                    .send_poll_terminate(&recipient, is_group, poll_timestamp)
                    .await
                {
                    app.status_message = format!("end poll error: {e}");
                }
            }
            SendRequest::MessageRequestResponse {
                recipient,
                is_group,
                response_type,
            } => {
                match self
                    .client
                    .send_message_request_response(&recipient, is_group, &response_type)
                    .await
                {
                    Err(e) => {
                        app.status_message = format!("message request error: {e}");
                    }
                    _ => {
                        app.status_message = input::message_request_status(&response_type);
                    }
                }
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
            SendRequest::UpdateProfile {
                given_name,
                family_name,
                about,
                about_emoji,
            } => {
                match self
                    .client
                    .update_profile(&given_name, &family_name, &about, &about_emoji)
                    .await
                {
                    Err(e) => {
                        app.status_message = format!("profile error: {e}");
                    }
                    _ => {
                        app.status_message = "Profile updated".to_string();
                    }
                }
            }
        }
    }

    async fn startup(&mut self, app: &mut App) {
        app.set_connected();

        // Purge messages that expired while the app was closed
        app.sweep_expired_messages();

        // Ask primary device to sync contacts/groups, then fetch them (best-effort)
        app.startup_status = "Syncing with primary device...".to_string();
        let _ = self.client.send_sync_request().await;
        app.startup_status = "Loading contacts...".to_string();
        self.list_contacts_at(Instant::now()).await;
        app.startup_status = "Loading groups...".to_string();
        let _ = self.client.list_groups().await;
        app.startup_status = "Loading identities...".to_string();
        let _ = self.client.list_identities().await;
    }

    fn drain_events(&mut self, app: &mut App) -> bool {
        let outcome = drain_budgeted(&mut self.client.event_rx, app, DrainBudget::DEFAULT);
        if outcome.disconnected {
            self.record_disconnect(app);
        }
        outcome.handled > 0
    }

    fn has_pending_events(&self) -> bool {
        !self.client.event_rx.is_empty()
    }

    fn supports_reconnect(&self) -> bool {
        true
    }

    /// Attempt to respawn signal-cli and swap it in behind the existing `&mut`
    /// borrow. Returns true on success. The previous client's child is already
    /// dead (that is why we are reconnecting), so dropping it here is safe (#497).
    async fn try_reconnect(&mut self, config: &Config) -> bool {
        match SignalClient::spawn(config).await {
            Ok(client) => {
                *self.client = client;
                true
            }
            Err(e) => {
                debug_log::logf(format_args!("reconnect spawn failed: {e}"));
                false
            }
        }
    }

    async fn resync_after_reconnect(&mut self) {
        let _ = self.client.send_sync_request().await;
        self.list_contacts_at(Instant::now()).await;
        let _ = self.client.list_groups().await;
        let _ = self.client.list_identities().await;
    }

    /// #887: re-read the contact list when a new message request appears,
    /// so `handle_contact_list` accepts it if the sender is a contact after
    /// all (added mid-session, or their first message beat the startup
    /// listing). Debounced by [`ContactRefreshGate`].
    async fn refresh_contacts_if_wanted(&mut self, app: &mut App) {
        self.refresh_contacts_at(app, Instant::now()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::signal::types::SignalMessage;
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

    fn line_count(wire: &mut mpsc::Receiver<String>) -> usize {
        let mut n = 0;
        while wire.try_recv().is_ok() {
            n += 1;
        }
        n
    }
}
