//! Signal event dispatch.
//!
//! [`handle_signal_event`] is the single entry point: it routes each
//! [`SignalEvent`] variant to a per-arm handler. Each handler updates
//! `App` state in place (in-memory conversations, read markers, etc.)
//! and persists side effects through the database.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use chrono::{DateTime, Utc};

use crate::app::{
    App, OverlayKind, PASTE_CLEANUP_DELAY_SECS, WireQuote, show_desktop_notification,
};
use crate::conversation_store::{
    Conversation, DirectTimer, DisplayMessage, OUTGOING_SENDER, PRE_904_UNKNOWN_SENDER_ID, Quote,
    db_warn, short_name,
};
use crate::db::{Database, PinChange, RowAuthor};
use crate::domain::Undo;
use crate::person_name::shown_name;
use crate::signal::types::{
    BlockReport, Contact, FileRef, Group, IdentityInfo, LinkPreview, Mention, MessageStatus,
    PollData, PollVote, ProfileNameEntry, Reaction, ReceiptKind, SendFailure, SendToken,
    SignalEvent, SignalMessage, Sticker, StyleType, TextStyle,
};

use super::revisions;

/// Convert a local file path to a file:/// URI (forward slashes, for terminal Ctrl+Click).
pub(crate) fn path_to_file_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

/// Actionable hint for a known class of signal-cli error (#530).
///
/// signal-cli surfaces low-level failures as `SignalEvent::Error` with cryptic
/// text (e.g. `getServerGuid(...) must not be null`) and emits them one per bad
/// envelope, so a burst of four flashes the raw exception four times and tells
/// the user nothing. This maps the recognized classes to one clear message;
/// the raw error always still goes to the debug log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SignalCliHint {
    /// signal-cli lacks a JSON-RPC method siggy called: the build is outdated.
    Outdated,
    /// signal-cli threw while processing an incoming envelope, so the message
    /// never reached siggy. Typically an outdated build or a drifted session.
    UnprocessableMessage,
}

impl SignalCliHint {
    /// Classify an error string, or `None` to fall back to showing it raw.
    pub(super) fn classify(err: &str) -> Option<Self> {
        if err.contains("Method not implemented") {
            return Some(Self::Outdated);
        }
        const MARKERS: &[&str] = &[
            "getServerGuid",
            "must not be null",
            "InvalidMessage",
            "ProtocolInvalidMessage",
            "No valid sessions",
            "InvalidKey",
        ];
        if MARKERS.iter().any(|m| err.contains(m)) {
            return Some(Self::UnprocessableMessage);
        }
        None
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Outdated => {
                "signal-cli looks outdated (missing a feature siggy uses); upgrade it to the latest version"
            }
            Self::UnprocessableMessage => {
                "signal-cli could not process an incoming message, so some messages may not appear; upgrade signal-cli, and re-link with --setup if it persists"
            }
        }
    }

    /// Per-session, per-category "already warned" flag so a burst shows the
    /// hint once rather than flickering it repeatedly.
    fn warned_flag(self) -> &'static std::sync::atomic::AtomicBool {
        use std::sync::atomic::AtomicBool;
        static OUTDATED: AtomicBool = AtomicBool::new(false);
        static UNPROCESSABLE: AtomicBool = AtomicBool::new(false);
        match self {
            Self::Outdated => &OUTDATED,
            Self::UnprocessableMessage => &UNPROCESSABLE,
        }
    }
}

/// Dispatch a `SignalEvent` from the signal-cli backend to the appropriate handler.
pub fn handle_signal_event(app: &mut App, event: SignalEvent) {
    match event {
        SignalEvent::MessageReceived(msg) => handle_message(app, msg, None),
        SignalEvent::ReceiptReceived {
            sender,
            receipt_type,
            timestamps,
        } => {
            handle_receipt(app, &sender, receipt_type, &timestamps);
        }
        SignalEvent::SendTimestamp { token, server_ts } => {
            handle_send_timestamp(app, &token, server_ts);
        }
        SignalEvent::SentPartly {
            token,
            server_ts,
            undelivered,
            total,
        } => {
            handle_send_timestamp(app, &token, server_ts);
            super::outcome::sent_partly(app, &undelivered, total);
        }
        SignalEvent::SendFailed { token, why } => handle_send_failed(app, &token, &why),
        SignalEvent::SendOverdue { token } => super::outcome::overdue(app, &token),
        SignalEvent::RequestFinished { token, error } => {
            if !super::profile::finish_save(app, &token, error.as_deref()) {
                super::undo::finish(app, &token, error.as_deref());
            }
        }
        SignalEvent::TypingIndicator {
            sender,
            sender_name,
            is_typing,
            group_id,
        } => {
            app.store
                .remember_envelope_name(&sender, sender_name.as_deref());
            // Key by group ID for group messages, sender phone for 1:1
            let conv_key = group_id.as_ref().unwrap_or(&sender).clone();
            if is_typing {
                app.typing
                    .indicators
                    .entry(conv_key)
                    .or_default()
                    .insert(sender.clone(), Instant::now());
            } else if let Some(senders) = app.typing.indicators.get_mut(&conv_key) {
                senders.remove(&sender);
                if senders.is_empty() {
                    app.typing.indicators.remove(&conv_key);
                }
            }
        }
        SignalEvent::ReactionReceived {
            conv_id,
            emoji,
            sender,
            sender_name,
            target_author,
            target_timestamp,
            is_remove,
        } => {
            app.store
                .remember_envelope_name(&sender, sender_name.as_deref());
            handle_reaction(
                app,
                &conv_id,
                &emoji,
                &sender,
                &target_author,
                target_timestamp,
                is_remove,
            );
        }
        edit @ SignalEvent::EditReceived { .. } => handle_edit_received(app, edit),
        SignalEvent::RemoteDeleteReceived {
            conv_id,
            sender,
            target_timestamp,
        } => {
            handle_remote_delete(app, &conv_id, &sender, target_timestamp);
        }
        SignalEvent::DeleteForMeReceived {
            conv_id,
            target_author,
            target_timestamp,
        } => {
            handle_delete_for_me(app, &conv_id, &target_author, target_timestamp);
        }
        SignalEvent::ChatDeleteForMeReceived {
            conv_id,
            recent,
            recent_lasting,
            is_full_delete,
        } => {
            super::chat_delete::handle(app, &conv_id, &recent, &recent_lasting, is_full_delete);
        }
        SignalEvent::LocalChatDeleteForMeReceived { conv_id } => {
            super::chat_delete::handle_local_only(app, &conv_id);
        }
        SignalEvent::PinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp,
            duration_seconds,
        } => {
            app.store
                .remember_envelope_name(&sender, sender_name.as_deref());
            let author = app.store.row_author(&target_author, &app.account);
            let target = revisions::original(app, Some(&conv_id), target_timestamp, Some(&author));
            let until_ms = pin_end(duration_seconds);
            let change = PinChange::Pin { until_ms };
            handle_pin_received(app, &conv_id, &sender, &target_author, target, change);
        }
        SignalEvent::UnpinReceived {
            conv_id,
            sender,
            sender_name,
            target_author,
            target_timestamp,
        } => {
            app.store
                .remember_envelope_name(&sender, sender_name.as_deref());
            let author = app.store.row_author(&target_author, &app.account);
            let target = revisions::original(app, Some(&conv_id), target_timestamp, Some(&author));
            let change = PinChange::Unpin;
            handle_pin_received(app, &conv_id, &sender, &target_author, target, change);
        }
        SignalEvent::PollCreated { message, poll_data } => {
            handle_message(app, message, Some(poll_data));
        }
        SignalEvent::PollVoteReceived {
            conv_id,
            target_timestamp,
            voter,
            voter_name,
            option_indexes,
            vote_count,
        } => {
            app.store
                .remember_envelope_name(&voter, voter_name.as_deref());
            let vote = PollVote {
                voter,
                voter_name,
                option_indexes,
                vote_count,
            };
            let poll = revisions::original(app, Some(&conv_id), target_timestamp, None);
            handle_poll_vote(app, &conv_id, poll, vote);
        }
        SignalEvent::PollTerminated {
            conv_id,
            sender,
            target_timestamp,
        } => {
            handle_poll_terminated(app, &conv_id, &sender, target_timestamp);
        }
        SignalEvent::Call {
            conv_id,
            call_id,
            step,
            timestamp_ms,
        } => super::calls::handle(app, conv_id, call_id, step, timestamp_ms),
        SignalEvent::SystemMessage {
            conv_id,
            is_group,
            body,
            timestamp,
            timestamp_ms,
        } => {
            // The 1:1 ones (missed call, safety number) come from the peer.
            ensure_system_event_conversation(app, &conv_id, is_group, false);
            // A group's say that it changed, and the list says how.
            app.pending.groups_refresh |= is_group;
            handle_system_message(app, &conv_id, &body, timestamp, timestamp_ms);
        }
        SignalEvent::ExpirationTimerChanged {
            conv_id,
            is_group,
            is_outgoing,
            seconds,
            body,
            timestamp,
            timestamp_ms,
        } => {
            ensure_system_event_conversation(app, &conv_id, is_group, is_outgoing);
            let body = if is_group {
                // Members change a group's timer on the server, not in a
                // message: only the group list knows it.
                app.pending.groups_refresh = true;
                "Group updated"
            } else {
                // A request honours the peer's timer too, as Signal does,
                // and as their messages' timer already does in
                // `accept_or_create_conversation`.
                set_direct_timer(app, &conv_id, seconds);
                &body
            };
            // Insert system message
            handle_system_message(app, &conv_id, body, timestamp, timestamp_ms);
        }
        SignalEvent::ReadSyncReceived { read_messages } => {
            handle_read_sync(app, read_messages);
        }
        SignalEvent::FileFetched { wanted, result } => {
            super::files::fetched(app, &wanted, result);
        }
        SignalEvent::ContactList(contacts) => handle_contact_list(app, contacts),
        SignalEvent::OwnProfile { token, fields } => super::profile::loaded(app, &token, fields),
        SignalEvent::ProfileNames(entries) => handle_profile_names(app, entries),
        SignalEvent::GroupList(groups) => handle_group_list(app, groups),
        SignalEvent::IdentityList(identities) => handle_identity_list(app, identities),
        SignalEvent::KeysChanged {
            people,
            groups,
            timestamp_ms,
        } => keys_changed(app, &people, &groups, timestamp_ms),
        SignalEvent::EngineVersion(version) => {
            crate::debug_log::logf(format_args!("signal-cli version {version}"));
            if let Some(warning) = crate::engine_version::warning(&version) {
                app.status_message = warning;
            }
        }
        SignalEvent::UserStatusList(statuses) => handle_user_status_list(app, statuses),
        SignalEvent::Error(ref err) => {
            crate::debug_log::logf(format_args!("signal event error: {err}"));
            // A getUserStatus RPC error means the pending /join @handle
            // resolution will never get a UserStatusList — clear the marker
            // so the join doesn't wedge on "Resolving..." (#612). The error
            // text itself lands in the status bar below.
            if err.starts_with("getUserStatus") {
                app.pending.username_resolve = None;
            }
            match SignalCliHint::classify(err) {
                Some(hint) => {
                    // Show the actionable hint once per session per category;
                    // signal-cli emits these in bursts, all kept in the log.
                    if !hint
                        .warned_flag()
                        .swap(true, std::sync::atomic::Ordering::Relaxed)
                    {
                        app.status_message = hint.message().to_string();
                    }
                }
                None => {
                    app.status_message = format!("error: {err}");
                }
            }
        }
        SignalEvent::Notice(text) => app.status_message = text,
        SignalEvent::SyncComplete => {
            // End-of-initial-sync (KTD-5, #640): flush the notification
            // digest, deferred read receipts, and viewport pin. The signal-cli
            // path emits this from the main loop's wall-clock heuristic; the
            // native backend will map presage's QueueEmpty to it.
            if app.sync.active {
                app.end_sync();
            }
        }
        SignalEvent::ContactsSynced => app.pending.contacts_refresh_now = true,
        SignalEvent::GroupsSynced => app.pending.groups_refresh_now = true,
        SignalEvent::BlockList(report) => handle_block_list(app, report),
        SignalEvent::BlocksSynced => {
            app.pending.contacts_refresh_now = true;
            app.pending.groups_refresh_now = true;
        }
        SignalEvent::Disconnected => {
            // The signal-cli child exited. Any in-flight sends were already
            // failed via SendFailed events emitted just before this one. Mark
            // disconnected immediately; the main loop's channel-closed path
            // fills in the detailed exit reason (#497).
            app.connected = false;
        }
    }
}

/// Incoming sender identity to fold into the contact lookup before applying
/// the message-request check.
struct ContactIdentity {
    source: String,
    source_uuid: Option<String>,
    source_name: Option<String>,
}

/// One pushable DisplayMessage worth of resolved data. A single incoming
/// `SignalMessage` produces one entry for the text body (if any) plus one entry
/// per attachment.
struct ResolvedEntry {
    body: String,
    image_path: Option<String>,
    mention_ranges: Vec<(usize, usize)>,
    style_ranges: Vec<(usize, usize, StyleType)>,
    quote: Option<Quote>,
    body_raw: Option<String>,
    mentions: Vec<Mention>,
    /// An attachment entry, not the text body (#866).
    is_attachment: bool,
    /// Its file isn't here yet, and this is how to find it (#1058).
    missing: Option<FileRef>,
}

/// Whether siggy shows a file of this type as a picture.
pub(super) fn is_shown_image(content_type: &str) -> bool {
    matches!(
        content_type,
        "image/jpeg" | "image/png" | "image/gif" | "image/webp"
    )
}

/// The body of an attachment row, with a link to the file at `path` if it is
/// here.
pub(super) fn attachment_body(content_type: &str, label: &str, path: Option<&str>) -> String {
    let link = path
        .map(|p| format!("({})", path_to_file_uri(p)))
        .unwrap_or_default();
    if is_shown_image(content_type) {
        format!("[image: {label}]{link}")
    } else if crate::audio::is_audio(content_type) {
        // Voice notes / audio: a play affordance instead of a generic
        // attachment label. `o` (open) plays it inline (#199), and the
        // label carries the duration when the file is Ogg Opus (#618).
        let duration = path
            .and_then(|p| crate::audio::ogg_opus_duration(Path::new(p)))
            .map(|d| format!(" {}", crate::audio::format_mmss(d)))
            .unwrap_or_default();
        format!("[voice \u{25b6} {label}{duration}]{link}")
    } else {
        format!("[attachment: {label}]{link}")
    }
}

/// An incoming `SignalMessage` after all pure-read resolution: identity, body
/// resolution, mention/style decoding, quote lookup, per-attachment body
/// strings. Built by [`resolve_incoming`] (no mutation) and consumed by
/// [`push_resolved`] and [`apply_notification_policy`].
struct ResolvedMessage {
    conv_id: String,
    conv_name: String,
    is_group: bool,
    is_outgoing: bool,
    sender_display: String,
    sender_id: String,
    timestamp: DateTime<Utc>,
    msg_ts_ms: i64,
    msg_status: Option<MessageStatus>,
    msg_expires_in: i64,
    msg_expiration_start: i64,
    /// See [`SignalMessage::missing_sticker`].
    missing_sticker: Option<Sticker>,
    /// One entry per DisplayMessage to append: text body first (if any),
    /// then one entry per attachment, in push order.
    entries: Vec<ResolvedEntry>,
    /// Raw body + mentions for `upsert_message_mentions` so the display body
    /// can be re-resolved when the contact/group list later fills in UUIDs.
    /// `None` when the message had no mentions.
    raw_body_for_mentions_db: Option<(String, Vec<Mention>)>,
    /// First link preview attached to this message, if any.
    preview: Option<LinkPreview>,
    /// Files siggy copied into the download dir for this message (attachments
    /// and link-preview images whose parse set the created-by-siggy flag).
    /// Recorded as provenance when the message is new (#787).
    created_files: Vec<String>,
    /// Wire-format quote fields, for DB persistence via `on_message_added`.
    wire_quote: WireQuote,
    /// The poll, when the message is one (#910).
    poll_data: Option<PollData>,
    /// Original message body used as the desktop-notification preview string.
    /// Read only by [`apply_notification_policy`] when the OS notification fires.
    notification_preview_body: Option<String>,
    /// Source identity to fold into profile_names / uuid_to_name after the
    /// conversation is created. Only set for incoming messages.
    source_to_remember: Option<ContactIdentity>,
}

/// The name `msg`'s envelope has for its sender, as siggy shows it.
fn shown_source_name(msg: &SignalMessage) -> Option<String> {
    shown_name(msg.source_name.as_deref()?, &msg.source)
}

/// Pure read-only resolution of an incoming `SignalMessage`. Returns `None`
/// for outgoing 1:1 messages with no destination (can't be routed).
fn resolve_incoming(app: &App, msg: &SignalMessage) -> Option<ResolvedMessage> {
    let conv_id = if let Some(ref gid) = msg.group_id {
        gid.clone()
    } else if msg.is_outgoing {
        // Outgoing 1:1 — conversation is keyed by recipient
        let Some(destination) = &msg.destination else {
            crate::debug_log::log("sent 1:1 message with no destination: dropped");
            return None;
        };
        destination.clone()
    } else if msg.source.is_empty() {
        // An incoming 1:1 from nobody has no conversation (#896): the
        // parser drops these, and an empty id must never become one.
        crate::debug_log::log("1:1 message with no sender: dropped");
        return None;
    } else {
        msg.source.clone()
    };

    let is_group = msg.group_id.is_some();
    // A group message whose envelope named nobody (#896 follow-up): kept,
    // from an unknown sender, with the empty id that already marks an
    // author siggy cannot name. Never a contact or a cached name.
    let unknown_sender = !msg.is_outgoing && msg.source.is_empty();
    let source_name = shown_source_name(msg);

    // Conversation name: prefer message metadata, then the contact (else
    // profile, U16 PR D) name, then raw ID. For groups, source_name is the
    // sender (not the group), so skip it.
    let conv_name = msg
        .group_name
        .as_deref()
        .or(if is_group {
            None
        } else {
            source_name.as_deref()
        })
        .or_else(|| app.store.person_name(&conv_id))
        .unwrap_or(&conv_id)
        .to_string();

    let sender_display = if msg.is_outgoing {
        OUTGOING_SENDER.to_string()
    } else if unknown_sender {
        crate::conversation_store::UNKNOWN_SENDER.to_string()
    } else {
        source_name
            .as_deref()
            .or_else(|| app.store.person_name(&msg.source))
            .map(str::to_string)
            .unwrap_or_else(|| short_name(&msg.source))
    };

    let sender_id = if msg.is_outgoing {
        app.account.clone()
    } else {
        msg.source.clone()
    };

    let msg_ts_ms = msg.timestamp.timestamp_millis();
    // Outgoing synced messages already have a server timestamp; incoming messages have no status.
    let msg_status = if msg.is_outgoing {
        Some(MessageStatus::Sent)
    } else {
        None
    };

    // Disappearing-messages: extract expiration metadata.
    let msg_expires_in = msg.expires_in_seconds;
    let msg_expiration_start = if msg_expires_in > 0 {
        // For received messages, start countdown now; for sent sync, use message timestamp.
        if msg.is_outgoing {
            msg_ts_ms
        } else {
            Utc::now().timestamp_millis()
        }
    } else {
        0
    };

    let resolved_body = msg
        .body
        .as_ref()
        .map(|body| app.store.resolve_mentions(body, &msg.mentions));
    let resolved_styles = resolved_body
        .as_ref()
        .map(|(resolved, _)| {
            app.store
                .resolve_text_styles(resolved, &msg.text_styles, &msg.mentions)
        })
        .unwrap_or_default();

    // Resolve quote from wire format
    let msg_quote = msg.quote.as_ref().map(|(ts, author_phone, body)| {
        let author_display = app.store.quote_author(author_phone, &app.account);
        let body = crate::attachment_path::quote_text(body).to_string();
        (
            Quote {
                author: author_display,
                body: body.clone(),
                timestamp_ms: *ts,
                author_id: author_phone.clone(),
            },
            author_phone.clone(),
            body,
            *ts,
        )
    });
    let display_quote = msg_quote.as_ref().map(|(q, _, _, _)| q.clone());
    let wire_quote = WireQuote {
        author: msg_quote.as_ref().map(|(_, a, _, _)| a.clone()),
        body: msg_quote.as_ref().map(|(_, _, b, _)| b.clone()),
        timestamp: msg_quote.as_ref().map(|(_, _, _, t)| *t),
    };

    let had_mentions = !msg.mentions.is_empty();
    let mut entries: Vec<ResolvedEntry> = Vec::new();

    // Text body entry (if present).
    if let Some((resolved, ranges)) = resolved_body {
        let raw_body_for_msg = if had_mentions { msg.body.clone() } else { None };
        let mentions_for_msg = if had_mentions {
            msg.mentions.clone()
        } else {
            Vec::new()
        };
        entries.push(ResolvedEntry {
            body: resolved,
            image_path: None,
            mention_ranges: ranges,
            style_ranges: resolved_styles,
            quote: display_quote,
            body_raw: raw_body_for_msg,
            mentions: mentions_for_msg,
            is_attachment: false,
            missing: None,
        });
    }

    // Attachment entries.
    for att in &msg.attachments {
        let label = att.filename.as_deref().unwrap_or(&att.content_type);
        let path = att.local_path.as_deref();
        // Rendering is deferred to `App::ensure_active_images`, which
        // decodes on a blocking thread once the message is on screen
        // (#762): decoding here froze the UI during photo-heavy syncs.
        entries.push(ResolvedEntry {
            body: attachment_body(&att.content_type, label, path),
            image_path: att
                .local_path
                .clone()
                .filter(|_| is_shown_image(&att.content_type)),
            mention_ranges: Vec::new(),
            style_ranges: Vec::new(),
            quote: None,
            body_raw: None,
            mentions: Vec::new(),
            is_attachment: true,
            missing: att.missing.clone().filter(|_| path.is_none()),
        });
    }

    // A reply without text: the quote goes with the first file, where a restart
    // shows it too (#931).
    if let Some(first) = entries.first_mut().filter(|entry| entry.is_attachment) {
        first.quote = msg_quote.as_ref().map(|(quote, ..)| quote.clone());
    }

    let raw_body_for_mentions_db = if had_mentions {
        msg.body
            .as_ref()
            .map(|raw| (raw.clone(), msg.mentions.clone()))
    } else {
        None
    };

    let source_to_remember = if !msg.is_outgoing && !unknown_sender {
        Some(ContactIdentity {
            source: msg.source.clone(),
            source_uuid: msg.source_uuid.clone(),
            source_name,
        })
    } else {
        None
    };

    Some(ResolvedMessage {
        conv_id,
        conv_name,
        is_group,
        is_outgoing: msg.is_outgoing,
        sender_display,
        sender_id,
        timestamp: msg.timestamp,
        msg_ts_ms,
        msg_status,
        msg_expires_in,
        msg_expiration_start,
        entries,
        raw_body_for_mentions_db,
        preview: msg.previews.first().cloned(),
        created_files: msg
            .attachments
            .iter()
            .filter(|a| a.created_by_siggy)
            .filter_map(|a| a.local_path.clone())
            .chain(
                msg.previews
                    .iter()
                    .filter(|p| p.image_created_by_siggy)
                    .filter_map(|p| p.image_path.clone()),
            )
            .collect(),
        wire_quote,
        poll_data: None,
        missing_sticker: msg.missing_sticker.clone(),
        notification_preview_body: msg.body.clone(),
        source_to_remember,
    })
}

/// Apply mutations for an incoming message: sync-burst tracking, conversation
/// creation, append each entry, persist mention rows, attach link preview, and
/// update the read marker for the active conversation. The corresponding bell /
/// unread / desktop-notification side effects are handled by
/// [`apply_notification_policy`].
///
/// Returns the final accepted-state of the conversation so the caller can pass
/// the same snapshot to `apply_notification_policy` without re-reading the
/// store (nothing else mutates `accepted` after this point).
/// Returns `(conv_accepted, any_new)`: `any_new` is false when every entry
/// of the message was a replayed duplicate (#640 U6), in which case all
/// newness-driven side effects (sidebar reorder, extras persistence, read
/// state, notification, triggers) are skipped.
fn push_resolved(app: &mut App, r: &ResolvedMessage, is_active: bool) -> (bool, bool) {
    track_sync_progress(app, r);
    remember_sender_identity(app, r);

    let conv_accepted = accept_or_create_conversation(app, r);
    let any_new = append_entries(app, r);
    if !any_new {
        return (conv_accepted, false);
    }
    refresh_sidebar_after_move(app, &r.conv_id);
    persist_message_extras(app, r);
    show_early_reactions(app, r);
    super::stickers::wait_for(app, r.missing_sticker.as_ref(), &r.conv_id, r.msg_ts_ms);

    if is_active {
        update_active_read_state(app, r, conv_accepted);
    }
    (conv_accepted, true)
}

/// Show the reactions that arrived before their message (#931).
fn show_early_reactions(app: &mut App, r: &ResolvedMessage) {
    let Some(conv) = app.store.conversations.get_mut(&r.conv_id) else {
        return;
    };
    let rows = &mut conv.messages;
    let start = rows.partition_point(|m| m.timestamp_ms < r.msg_ts_ms);
    let end = rows.partition_point(|m| m.timestamp_ms <= r.msg_ts_ms);
    app.db.attach_reactions(&r.conv_id, &mut rows[start..end]);
    if rows[start..end].iter().any(|m| !m.reactions.is_empty()) {
        app.store.resolve_stored_names(&app.account);
    }
}

/// Move this conversation to the top of the sidebar order. If the sidebar
/// filter is open, re-run the filter so the moved entry appears at its new
/// position instead of vanishing until the user types another character.
fn refresh_sidebar_after_move(app: &mut App, conv_id: &str) {
    if app.store.move_conversation_to_top(conv_id) && app.is_overlay(OverlayKind::SidebarFilter) {
        app.refresh_sidebar_filter();
    }
}

/// While a sync burst is active, bump the visible counter and capture a
/// viewport pin against the message at the bottom of the active conversation
/// BEFORE the new message appends. The pin holds that anchor at its original
/// screen position so the user does not get scroll-jumped during the burst
/// (see #394).
fn track_sync_progress(app: &mut App, r: &ResolvedMessage) {
    if !app.sync.active {
        return;
    }
    app.sync.message_count += 1;
    app.sync.last_message_time = Some(Instant::now());
    app.maybe_capture_sync_pin(&r.conv_id);
}

/// Cache the sender's display name (and UUID -> name mapping when present) so
/// later events from the same sender resolve correctly even before the contact
/// list fills in.
///
/// Display-only (#887): the envelope name goes to `profile_names`, so it
/// cannot decide `accept_or_create_conversation`'s message-request check.
/// signal-cli's `sourceName` is a stranger's profile name as readily as a
/// contact's name. A contact whose first message beats the contact list at
/// startup is a request until `handle_contact_list` accepts it.
fn remember_sender_identity(app: &mut App, r: &ResolvedMessage) {
    let Some(identity) = &r.source_to_remember else {
        return;
    };
    app.store
        .remember_envelope_name(&identity.source, identity.source_name.as_deref());
    if let (Some(uuid), Some(name)) = (&identity.source_uuid, &identity.source_name) {
        app.store
            .uuid_to_name
            .entry(uuid.clone())
            .or_insert_with(|| name.clone());
    }
}

/// Ensure a conversation row exists for this message; mark it unaccepted if
/// it is a new 1:1 from a sender who is not in the contact list (which the
/// UI renders as a message-request prompt). Only a new conversation is
/// classified: an existing one keeps its stored `accepted`.
///
/// Also keep a 1:1 chat's disappearing-message timer in sync with the
/// message's, as Signal does for a message with something in it. A group's
/// timer belongs to the group (`handle_group_list`), whatever time to live a
/// member gave their message; one that differs, or a group siggy has not
/// listed, only means that the list may be out of date.
///
/// Returns the post-mutation `accepted` value -- this is the canonical
/// snapshot consumers (read-receipt gate, notification policy) should use.
fn accept_or_create_conversation(app: &mut App, r: &ResolvedMessage) -> bool {
    let accepted = get_or_create_gated(app, &r.conv_id, &r.conv_name, r.is_group, r.is_outgoing);

    if !r.is_group {
        if !r.entries.is_empty() {
            set_direct_timer(app, &r.conv_id, r.msg_expires_in);
        }
    } else if !app.store.groups.contains_key(&r.conv_id)
        || app.store.conversations[&r.conv_id].expiration_timer != r.msg_expires_in
    {
        app.pending.groups_refresh = true;
    }

    accepted
}

/// A message says that the timer of the 1:1 chat `conv_id` is `seconds`.
fn set_direct_timer(app: &mut App, conv_id: &str, seconds: i64) {
    app.store.direct_timers.insert(
        conv_id.to_string(),
        DirectTimer {
            seconds,
            is_live: true,
        },
    );
    set_expiration_timer(app, conv_id, seconds);
}

/// Set the disappearing-message timer new messages in `conv_id` get.
fn set_expiration_timer(app: &mut App, conv_id: &str, seconds: i64) {
    if let Some(conv) = app.store.conversations.get_mut(conv_id)
        && conv.expiration_timer != seconds
    {
        conv.expiration_timer = seconds;
        app.db_warn_visible(
            app.db.update_expiration_timer(conv_id, seconds),
            "update_expiration_timer",
        );
    }
}

/// The message-request gate (#887), for every wire event that may create
/// a conversation (#892): ensure `conv_id` exists, and if this call
/// creates it as a 1:1 that is not our own (`is_outgoing`) with a peer
/// who is not in the contact list, store it as a request. Only a new
/// conversation is classified: an existing one keeps its stored
/// `accepted`, whatever the event.
///
/// Returns the conversation's `accepted`.
fn get_or_create_gated(
    app: &mut App,
    conv_id: &str,
    conv_name: &str,
    is_group: bool,
    is_outgoing: bool,
) -> bool {
    // Detect "first event in this conversation" BEFORE creation.
    let is_new = !app.store.conversations.contains_key(conv_id);

    app.store
        .get_or_create_conversation(conv_id, conv_name, is_group, &app.db);

    // `contact_names` holds the contact list (plus group names) only;
    // envelope and profile names live in `profile_names` (#887).
    let is_unaccepted_request =
        is_new && !is_outgoing && !is_group && !app.store.contact_names.contains_key(conv_id);
    if is_unaccepted_request {
        if let Some(conv) = app.store.conversations.get_mut(conv_id) {
            conv.accepted = false;
        }
        app.db_warn_visible(app.db.update_accepted(conv_id, false), "update_accepted");
        // The contact list may be stale: ask the backend to re-read it, so
        // a sender who is a contact after all gets accepted (#887).
        app.pending.contacts_refresh = true;
    }

    app.store
        .conversations
        .get(conv_id)
        .map(|c| c.accepted)
        .unwrap_or(true)
}

/// Ensure the conversation a wire system event (timer update, missed
/// call, safety number, group update) lands in exists, through the
/// request gate (#892): a stranger's first such event opens a request,
/// as their first message would. An existing conversation keeps its
/// kind as stored.
fn ensure_system_event_conversation(
    app: &mut App,
    conv_id: &str,
    is_group: bool,
    is_outgoing: bool,
) {
    let is_group = app
        .store
        .conversations
        .get(conv_id)
        .map_or(is_group, |c| c.is_group);
    let conv_name = app
        .store
        .person_name(conv_id)
        .map(str::to_string)
        .unwrap_or_else(|| conv_id.to_string());
    get_or_create_gated(app, conv_id, &conv_name, is_group, is_outgoing);
}

/// Append each `ResolvedEntry` as a `DisplayMessage` in push order. Two
/// "first-entry only" fields are carried in `take()`-shaped locals so they
/// land on the body row (or, when there is no body, the first attachment
/// row) and not on subsequent attachment entries:
/// - `poll_data`: the poll, if the message is one.
/// - `entry_wire_quote`: the message's quote payload, which historically
///   got copy-persisted to every attachment row and produced duplicate
///   quote rendering on reload.
///
/// Returns true when at least one entry was newly persisted (not a replay).
fn append_entries(app: &mut App, r: &ResolvedMessage) -> bool {
    let mut poll_data = r.poll_data.clone();
    let mut entry_wire_quote = Some(r.wire_quote.clone());
    let mut any_new = false;

    for (entry_seq, entry) in r.entries.iter().enumerate() {
        let display = DisplayMessage {
            sender: r.sender_display.clone(),
            timestamp: r.timestamp,
            body: entry.body.clone(),
            is_system: false,
            image_lines: None,
            image_path: entry.image_path.clone(),
            status: r.msg_status,
            timestamp_ms: r.msg_ts_ms,
            reactions: Vec::new(),
            mention_ranges: entry.mention_ranges.clone(),
            style_ranges: entry.style_ranges.clone(),
            body_raw: entry.body_raw.clone(),
            mentions: entry.mentions.clone(),
            quote: entry.quote.clone(),
            is_edited: false,
            is_deleted: false,
            is_pinned: false,
            sender_id: r.sender_id.clone(),
            is_attachment: entry.is_attachment,
            expires_in_seconds: r.msg_expires_in,
            expiration_start_ms: r.msg_expiration_start,
            poll_data: poll_data.take(),
            poll_votes: Vec::new(),
            preview: None,
            preview_image_lines: None,
            preview_image_path: None,
            image_dims: None,
            preview_image_dims: None,
        };
        let wq = entry_wire_quote.take().unwrap_or_default();
        if app
            .on_message_added(&r.conv_id, display, wq, entry_seq as i64)
            .is_some()
        {
            any_new = true;
            if let Some(file) = &entry.missing {
                let seq = entry_seq as i64;
                app.db_warn_visible(
                    app.db
                        .record_missing_file(&r.conv_id, r.msg_ts_ms, &r.sender_id, seq, file),
                    "record_missing_file",
                );
            }
        }
    }
    any_new
}

/// Persist the artifacts that hang off a message but live outside the
/// per-entry rows: raw body + mention ranges (so the display body can be
/// re-resolved when the contact list later fills in unknown UUIDs), the
/// poll, and the first link preview (decoded and attached to the body row,
/// with the preview row itself written to the DB).
fn persist_message_extras(app: &mut App, r: &ResolvedMessage) {
    let author = if r.is_outgoing {
        RowAuthor::Me
    } else {
        RowAuthor::Ids(vec![r.sender_id.clone()])
    };
    if let Some(poll_data) = &r.poll_data {
        app.db_warn_visible(
            app.db
                .upsert_poll_data(&r.conv_id, r.msg_ts_ms, &author, poll_data),
            "upsert_poll_data",
        );
        apply_early_poll_events(app, &r.conv_id, r.msg_ts_ms);
    }
    // Provenance (#787): only reached for a newly persisted message, never a
    // replay. First owner of a path wins.
    if !r.created_files.is_empty() {
        db_warn(
            app.db
                .record_attachment_files(&r.conv_id, r.msg_ts_ms, &r.created_files),
            "record_attachment_files",
        );
    }
    if let Some((raw, mentions)) = &r.raw_body_for_mentions_db {
        // The text row just stored under this sender_id, not its
        // attachment rows or a same-ms message from someone else (#866).
        let author = RowAuthor::Ids(vec![r.sender_id.clone()]);
        db_warn(
            app.db
                .upsert_message_mentions(&r.conv_id, r.msg_ts_ms, &author, raw, mentions),
            "upsert_message_mentions",
        );
    }

    let Some(preview) = &r.preview else {
        return;
    };

    // The text row, whatever it says, and not another member's (#872).
    if let Some(conv) = app.store.conversations.get_mut(&r.conv_id)
        && let Some(dm) = conv.message_rows_mut(r.msg_ts_ms, &author, true).last()
    {
        // The preview image itself is rendered in the background by
        // `App::ensure_active_images` (#762); only record its path here.
        let img_path = if app.image.show_link_previews
            && app.image.image_mode != crate::domain::ImageMode::None
        {
            preview.image_path.clone()
        } else {
            None
        };
        dm.preview = Some(preview.clone());
        dm.preview_image_lines = None;
        dm.preview_image_path = img_path;
    }
    db_warn(
        app.db
            .upsert_link_preview(&r.conv_id, r.msg_ts_ms, &author, preview),
        "upsert_link_preview",
    );
}

/// For a message in the currently-active conversation: queue a read sync to
/// our own devices (#861) and a read receipt (both skipped during sync and
/// for outgoing messages; the receipt also when the conv is unaccepted or
/// the contact is blocked), advance the in-memory read marker, and
/// persist the on-disk read marker so reloads see the new position.
fn update_active_read_state(app: &mut App, r: &ResolvedMessage, conv_accepted: bool) {
    // Everything here is gated on !sync.active, including the on-disk
    // marker: persisting it mid-burst marks messages the user never saw as
    // read if the app dies before end_sync reconciles (#484). end_sync's
    // mark_read persists the marker once the burst completes.
    if !app.sync.active {
        if !r.is_outgoing {
            // Our own devices learn of every read (#861); the contact only
            // when the receipt gates allow it.
            app.queue_single_read_sync(&r.sender_id, r.msg_ts_ms);
            if conv_accepted && !app.is_blocked(&r.conv_id) {
                app.queue_single_read_receipt(&r.conv_id, &r.sender_id, r.msg_ts_ms);
            }
        }
        if let Some(conv) = app.store.conversations.get(&r.conv_id) {
            app.store
                .last_read_index
                .insert(r.conv_id.clone(), conv.messages.len());
        }
        if let Ok(Some(rowid)) = app.db.last_message_rowid(&r.conv_id) {
            db_warn(
                app.db.save_read_marker(&r.conv_id, rowid),
                "save_read_marker",
            );
        }
    }
}

/// Apply notification side effects for an incoming message that is NOT in
/// the active conversation: bump unread, ring the bell, fire desktop
/// notification, or buffer for the post-sync digest if a sync burst is
/// running. Outgoing messages and messages in the active conversation are
/// silently ignored.
fn apply_notification_policy(
    app: &mut App,
    r: &ResolvedMessage,
    is_active: bool,
    conv_accepted: bool,
) {
    if is_active || r.is_outgoing {
        return;
    }

    if let Some(c) = app.store.conversations.get_mut(&r.conv_id) {
        c.unread += 1;
    }
    notify_new_messages(
        app,
        &NewMessages {
            conv_id: &r.conv_id,
            is_group: r.is_group,
            sender_display: &r.sender_display,
            preview_body: r.notification_preview_body.as_deref().unwrap_or(""),
            count: 1,
        },
        conv_accepted,
    );
}

/// What one new-message notification is about: `count` incoming messages
/// in one conversation, the newest from `sender_display`.
struct NewMessages<'a> {
    conv_id: &'a str,
    is_group: bool,
    sender_display: &'a str,
    preview_body: &'a str,
    count: usize,
}

/// The new-message notification rules, shared by a regular incoming
/// message and a request the contact list promotes (#887): nothing for a
/// request, a muted or a blocked conversation; during the sync burst the
/// messages count toward the post-sync digest; otherwise the bell (if
/// that conversation type notifies) and one desktop notification.
fn notify_new_messages(app: &mut App, m: &NewMessages, conv_accepted: bool) {
    let is_muted = app.is_muted_at(m.conv_id, Utc::now());
    let not_muted_or_blocked = conv_accepted && !is_muted && !app.is_blocked(m.conv_id);
    let type_enabled = if m.is_group {
        app.notifications.notify_group
    } else {
        app.notifications.notify_direct
    };

    if app.sync.active {
        if type_enabled && not_muted_or_blocked {
            *app.sync
                .suppressed_notifications
                .entry(m.conv_id.to_string())
                .or_insert(0) += m.count;
        }
        return;
    }

    if type_enabled && not_muted_or_blocked && !app.lock.hides_activity() {
        app.notifications.pending_bell = true;
    }
    if app.notifications.desktop_notifications && not_muted_or_blocked && !app.lock.hides_activity()
    {
        let notif_group = if m.is_group {
            app.store
                .conversations
                .get(m.conv_id)
                .map(|c| c.name.clone())
        } else {
            None
        };
        show_desktop_notification(
            m.sender_display,
            m.preview_body,
            m.is_group,
            notif_group.as_deref(),
            app.notifications.notification_preview,
        );
    }
}

/// A message from the wire; `poll_data` when it is a poll (#910).
fn handle_message(app: &mut App, msg: SignalMessage, poll_data: Option<PollData>) {
    let Some(mut resolved) = resolve_incoming(app, &msg) else {
        return;
    };
    resolved.poll_data = poll_data;
    let is_active = app
        .active_conversation
        .as_ref()
        .map(|a| a == &resolved.conv_id)
        .unwrap_or(false);
    let (conv_accepted, any_new) = push_resolved(app, &resolved, is_active);
    // A fully-replayed message (every row already persisted, #640 U6) fires
    // no notification and no triggers: its side effects ran the first time.
    if any_new {
        let read_elsewhere =
            !resolved.is_outgoing && apply_kept_reads(app, &resolved.conv_id, resolved.msg_ts_ms);
        if !read_elsewhere {
            apply_notification_policy(app, &resolved, is_active, conv_accepted);
        }
        revisions::apply_early_changes(app, &resolved.conv_id, resolved.msg_ts_ms);
        if resolved.is_outgoing {
            apply_kept_receipts(app, resolved.msg_ts_ms);
        }
        evaluate_triggers(app, &msg, &resolved, conv_accepted);
    }
}

/// Run the message through the trigger engine (#615). Replies queue on
/// `pending.trigger_sends` (drained into the normal send path by the main
/// loop); `run` actions spawn immediately, fire-and-forget.
///
/// A contact's first message can arrive before the contact list, and then
/// looks like a stranger's. Rules that this matters to wait a while for the
/// list (#972).
fn evaluate_triggers(
    app: &mut App,
    msg: &SignalMessage,
    resolved: &ResolvedMessage,
    accepted: bool,
) {
    if app.triggers.rule_count() == 0 {
        return;
    }
    if !accepted && !resolved.is_group {
        app.pending.keep_for_triggers(msg.clone());
    }
    run_triggers(
        app,
        msg,
        &resolved.conv_id,
        &resolved.conv_name,
        resolved.is_group,
        Turn::First { accepted },
    );
}

/// When [`run_triggers`] sees a message.
enum Turn {
    First {
        accepted: bool,
    },
    /// Its chat has just been accepted.
    Late,
}

/// The contact list says that `conv_id` is a contact: run the rules that
/// waited for that on the messages that just came in.
fn run_late_triggers(app: &mut App, conv_id: &str) {
    let store = &app.store;
    let late = app
        .pending
        .take_for_triggers(|sender| store.same_account(sender, conv_id));
    let Some(conv_name) = store.conversations.get(conv_id).map(|c| c.name.clone()) else {
        return;
    };
    for msg in late {
        run_triggers(app, &msg, conv_id, &conv_name, false, Turn::Late);
    }
}

fn run_triggers(
    app: &mut App,
    msg: &SignalMessage,
    conv_id: &str,
    conv_name: &str,
    is_group: bool,
    turn: Turn,
) {
    if app.is_blocked(conv_id) {
        return;
    }
    // Its sender deleted it, and the delete came first.
    let author = app.store.row_author(&msg.source, &app.account);
    let conv = app.store.conversations.get_mut(conv_id);
    if conv.is_some_and(|conv| {
        conv.message_rows_mut(msg.timestamp.timestamp_millis(), &author, false)
            .any(|m| m.is_deleted)
    }) {
        return;
    }
    let Some(body) = msg.body.as_deref().filter(|b| !b.is_empty()) else {
        return;
    };
    let sender_name = shown_source_name(msg);
    let ctx = crate::trigger::MessageContext {
        body,
        sender_id: &msg.source,
        sender_name: sender_name.as_deref(),
        conv_id,
        conv_name,
        is_group,
        is_outgoing: msg.is_outgoing,
        accepted: !matches!(turn, Turn::First { accepted: false }),
        timestamp_ms: msg.timestamp.timestamp_millis(),
    };
    let now = std::time::Instant::now();
    let actions = match turn {
        Turn::First { .. } => app.triggers.evaluate(&ctx, now),
        Turn::Late => app.triggers.evaluate_late(&ctx, now),
    };
    for action in actions {
        match action {
            crate::trigger::TriggerAction::Reply {
                conv_id,
                is_group,
                text,
            } => queue_trigger_reply(app, conv_id, is_group, text),
            crate::trigger::TriggerAction::Run { argv, stdin_json } => {
                if let Err(e) = crate::trigger::execute_run(&argv, stdin_json) {
                    app.status_message = format!("trigger run failed: {e}");
                    crate::debug_log::logf(format_args!("trigger run {argv:?} failed: {e}"));
                }
            }
        }
    }
}

/// Locally echo a trigger auto-reply and queue its send. Mirrors the plain
/// path of `send_text` (no markup, mentions, or attachments).
fn queue_trigger_reply(app: &mut App, conv_id: String, is_group: bool, text: String) {
    let now = Utc::now();
    let local_ts_ms = now.timestamp_millis();
    let out_expires = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.expiration_timer)
        .unwrap_or(0);
    let echo = DisplayMessage {
        sender: "you".to_string(),
        timestamp: now,
        body: text.clone(),
        is_system: false,
        image_lines: None,
        image_path: None,
        status: Some(MessageStatus::Sending),
        timestamp_ms: local_ts_ms,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: app.account.clone(),
        is_attachment: false,
        expires_in_seconds: out_expires,
        expiration_start_ms: if out_expires > 0 { local_ts_ms } else { 0 },
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    };
    app.on_message_added(&conv_id, echo, WireQuote::default(), 0);
    app.pending
        .trigger_sends
        .push(crate::app::SendRequest::Message {
            recipient: conv_id,
            body: text,
            is_group,
            local_ts_ms,
            mentions: Vec::new(),
            text_styles: Vec::new(),
            attachment: None,
            preview: None,
            quote_timestamp: None,
            quote_author: None,
            quote_body: None,
        });
}

/// Append a system row to an existing conversation. It creates none (a
/// missing conversation gets no row): a wire event creates its
/// conversation first, through the request gate
/// ([`ensure_system_event_conversation`], #892), and the local callers
/// (pin, unpin) act on a conversation that exists.
pub(super) fn handle_system_message(
    app: &mut App,
    conv_id: &str,
    body: &str,
    timestamp: DateTime<Utc>,
    timestamp_ms: i64,
) {
    let msg = DisplayMessage {
        sender: String::new(),
        timestamp,
        body: body.to_string(),
        is_system: true,
        image_lines: None,
        image_path: None,
        status: None,
        timestamp_ms,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: String::new(),
        is_attachment: false,
        expires_in_seconds: 0,
        expiration_start_ms: 0,
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    };
    app.on_message_added(conv_id, msg, WireQuote::default(), 0);
}

fn handle_reaction(
    app: &mut App,
    conv_id: &str,
    emoji: &str,
    sender: &str,
    target_author: &str,
    target_timestamp: i64,
    is_remove: bool,
) {
    let author = app.store.row_author(target_author, &app.account);
    let target_timestamp = revisions::original(app, Some(conv_id), target_timestamp, Some(&author));
    // Find the message in memory and update reactions.
    // Pre-resolve names to avoid borrow conflict with app.store.conversations.
    let account = &app.account;
    let target_display = app.store.person_name(target_author).map(str::to_string);
    let target_ids = app.store.account_ids(target_author);
    let is_self = sender == app.account;
    // Our own reactions (synced from another device) use the same sender key
    // as a reaction sent from here (`prepare_reaction_send_emoji`), so one
    // reaction per user holds across devices (#854).
    let db_sender = if is_self { OUTGOING_SENDER } else { sender };
    let sender_ids = if is_self {
        vec![OUTGOING_SENDER.to_string()]
    } else {
        app.store.account_ids(sender)
    };
    let sender_display = if is_self {
        OUTGOING_SENDER.to_string()
    } else {
        app.store
            .person_name(sender)
            .map(str::to_string)
            .unwrap_or_else(|| sender.to_string())
    };
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        // The message's last row, as after a restart.
        let found = conv.rows_at(target_timestamp).rev().find(|&idx| {
            let m = &conv.messages[idx];
            if m.is_outgoing() {
                target_author == account.as_str()
            } else if m.sender_id.is_empty() {
                // An old row has only the name.
                m.sender == target_author || target_display.as_deref() == Some(m.sender.as_str())
            } else {
                target_ids.contains(&m.sender_id)
            }
        });
        if let Some(msg) = found.map(|idx| &mut conv.messages[idx]) {
            if msg.is_deleted {
                return;
            }
            // One reaction per person, whatever they are called.
            if is_remove {
                msg.reactions.retain(|r| !sender_ids.contains(&r.sender_id));
            } else {
                let theirs = |r: &&mut Reaction| sender_ids.contains(&r.sender_id);
                if let Some(existing) = msg.reactions.iter_mut().find(theirs) {
                    existing.emoji = emoji.to_string();
                } else {
                    msg.reactions.push(Reaction {
                        emoji: emoji.to_string(),
                        sender: sender_display,
                        sender_id: db_sender.to_string(),
                    });
                }
            }
        }
    }

    // Persist to DB regardless of whether message is in memory.
    if is_self {
        super::undo::changed_elsewhere(app, |undo, store| {
            if let Undo::Reaction {
                conv_id: conv,
                target_author: author,
                target_timestamp: ts,
                previous,
            } = undo
                && conv == conv_id
                && *ts == target_timestamp
                && store.same_account(author, target_author)
            {
                *previous = (!is_remove).then(|| emoji.to_string());
            }
        });
    }
    if is_remove {
        app.db_warn_visible(
            app.db
                .remove_reaction(conv_id, target_timestamp, target_author, db_sender),
            "remove_reaction",
        );
    } else {
        app.db_warn_visible(
            app.db
                .upsert_reaction(conv_id, target_timestamp, target_author, db_sender, emoji),
            "upsert_reaction",
        );
    }
    if is_self {
        // Drop a row stored under our account number before #854, so it
        // can't come back beside the one above on reload.
        app.db_warn_visible(
            app.db
                .remove_reaction(conv_id, target_timestamp, target_author, sender),
            "remove_reaction",
        );
    }
}

/// Whether `sender` is the author of the message at `target_timestamp` and
/// may therefore edit or remote-delete it. The Signal server does not
/// enforce author-match on edit/delete envelopes; official clients verify
/// client-side, and skipping the check lets any conversation member rewrite
/// or delete someone else's message locally (#482). Two group members can
/// send in the same millisecond, so it asks whether ANY message at the
/// timestamp is the sender's (#866); the mutation then touches only that
/// sender's rows. Checks the in-memory rows first, falling back to the DB
/// for messages outside the loaded page; a message found nowhere yields
/// false (nothing to mutate).
fn sender_may_mutate(app: &App, conv_id: &str, target_timestamp: i64, sender: &str) -> bool {
    let authored_by_sender = |msg_sender: &str, msg_sender_id: &str, outgoing: bool| {
        if outgoing {
            // Only this account (sync from another of our devices) may
            // touch our own messages.
            return sender == app.account;
        }
        // A message whose envelope named nobody (#896 follow-up, and rows
        // stored before #904 under the made-up id "unknown"): no one can
        // prove authorship, and the placeholder is not anyone's name or id.
        if crate::conversation_store::is_unknown_sender(msg_sender, msg_sender_id) {
            return false;
        }
        // Incoming message: the mutating sender must be its author, matched
        // by wire id only. Display names are user-chosen and not unique, so
        // a same-name group member must not pass (#862).
        if !msg_sender_id.is_empty() {
            return app.store.same_account(msg_sender_id, sender);
        }
        // Rows from before the sender_id column (schema v6), and demo data,
        // carry only the display name. In a group it must be one person's
        // only, or anyone could take that name and change the row (#906).
        let author = app.store.legacy_author_id(conv_id, msg_sender);
        msg_sender == sender || author.is_some_and(|id| app.store.same_account(&id, sender))
    };
    let in_memory = app.store.conversations.get(conv_id).is_some_and(|conv| {
        conv.messages.iter().any(|m| {
            m.timestamp_ms == target_timestamp
                && !m.is_system
                && authored_by_sender(&m.sender, &m.sender_id, m.is_outgoing())
        })
    });
    in_memory
        || app
            .db
            .message_authors(conv_id, target_timestamp)
            .unwrap_or_default()
            .iter()
            .any(|(s, id, outgoing)| authored_by_sender(s, id, *outgoing))
}

/// What an edit or remote delete is aimed at.
enum MutationTarget {
    /// The sender's own message, under this timestamp.
    Own(i64),
    /// A message by someone else.
    NotTheirs,
    /// No stored message, nor a known edit of one.
    NotStored,
}

/// The message an edit or remote delete from `sender` changes (#915), if
/// they may ([`sender_may_mutate`]).
fn mutation_target(app: &App, conv_id: &str, timestamp: i64, sender: &str) -> MutationTarget {
    let author = app.store.row_author(sender, &app.account);
    let original = revisions::original(app, Some(conv_id), timestamp, Some(&author));
    if sender_may_mutate(app, conv_id, original, sender) {
        return MutationTarget::Own(original);
    }
    let anyones = revisions::original(app, Some(conv_id), timestamp, None);
    let loaded = app.store.conversations.get(conv_id).is_some_and(|conv| {
        conv.messages
            .iter()
            .any(|m| m.timestamp_ms == anyones && !m.is_system)
    });
    if loaded
        || app
            .db
            .message_authors(conv_id, anyones)
            .is_ok_and(|authors| !authors.is_empty())
    {
        MutationTarget::NotTheirs
    } else {
        MutationTarget::NotStored
    }
}

fn handle_edit_received(app: &mut App, edit: SignalEvent) {
    let SignalEvent::EditReceived {
        conv_id,
        sender,
        sender_name,
        target_timestamp,
        new_body,
        mentions,
        text_styles,
        new_timestamp,
        is_outgoing: _,
    } = &edit
    else {
        return;
    };
    app.store
        .remember_envelope_name(sender, sender_name.as_deref());
    let target_timestamp = match mutation_target(app, conv_id, *target_timestamp, sender) {
        MutationTarget::Own(original) => original,
        MutationTarget::NotTheirs => {
            crate::debug_log::logf(format_args!(
                "edit ignored: its sender did not write the message: ts={target_timestamp}"
            ));
            return;
        }
        MutationTarget::NotStored => {
            crate::debug_log::logf(format_args!(
                "edit: no such message, kept for later: ts={target_timestamp}"
            ));
            app.pending.keep_early_change(edit);
            return;
        }
    };
    let author = app.store.row_author(sender, &app.account);
    let row = app.db.revised_row(conv_id, target_timestamp, &author);
    let mut row = row.unwrap_or_else(|e| {
        crate::debug_log::logf(format_args!("revised_row: {e}"));
        None
    });
    // Our own edit on its way counts from when it was made here.
    let is_newest = row.is_none_or(|row| {
        app.db
            .is_newest_revision(row, *new_timestamp)
            .unwrap_or(true)
            && app.pending.newest_edit_of(row) < Some(*new_timestamp)
    });
    if is_newest {
        let stored = row.and_then(|row| app.db.edited_row(row).ok());
        let label = match &stored {
            // The caption of a file sent from here is on the file's row, and
            // stays behind the file's name (#875).
            Some(old) if author == RowAuthor::Me && !old.is_attachment => {
                super::input::outgoing_attachment_prefix(&old.body, None)
            }
            _ => None,
        };
        match &stored {
            Some(old) if new_body.is_empty() && !old.has_attachment && label.is_none() => {
                crate::debug_log::logf(format_args!(
                    "edit ignored: it would leave nothing: ts={target_timestamp}"
                ));
                return;
            }
            // A file sent without text gets its caption later (#880).
            Some(old) if old.is_attachment && !new_body.is_empty() => {
                row = app
                    .add_caption_row(conv_id, target_timestamp, &author)
                    .or(row);
            }
            _ => {}
        }
        show_edit(
            app,
            conv_id,
            target_timestamp,
            &author,
            &behind_label(label, new_body, mentions, text_styles),
        );
    } else {
        crate::debug_log::logf(format_args!(
            "edit: message deleted, or already at this revision or a newer one: ts={target_timestamp}"
        ));
    }
    // After the text: if siggy stops in between, a redelivered edit must
    // not count as applied.
    if let Some(row) = row {
        revisions::record(app, conv_id, row, *new_timestamp);
    }
}

/// The text of an edit with its mentions and styles, behind a file's `label`
/// if there is one.
fn behind_label(
    label: Option<&str>,
    text: &str,
    mentions: &[Mention],
    styles: &[TextStyle],
) -> (String, Vec<Mention>, Vec<TextStyle>) {
    let (mut mentions, mut styles) = (mentions.to_vec(), styles.to_vec());
    let Some(label) = label else {
        return (text.to_string(), mentions, styles);
    };
    if text.is_empty() {
        return (label.to_string(), mentions, styles);
    }
    // They count UTF-16 units.
    let shift = label.encode_utf16().count() + 1;
    mentions.iter_mut().for_each(|m| m.start += shift);
    styles.iter_mut().for_each(|s| s.start += shift);
    (format!("{label} {text}"), mentions, styles)
}

/// Replace the text of `author`'s message with an edit's.
fn show_edit(
    app: &mut App,
    conv_id: &str,
    target_timestamp: i64,
    author: &RowAuthor,
    (new_body, mentions, text_styles): &(String, Vec<Mention>, Vec<TextStyle>),
) {
    // The new body's mentions and styles resolve exactly as a new
    // message's do (#868). Its styles replace the old ones, which must not
    // land on the new text (#852); its raw body + mentions replace the old
    // ones, so a mention rebuild re-resolves the edit, not the text it
    // replaced, and an edit without mentions clears them (#867).
    let (body, mention_ranges) = app.store.resolve_mentions(new_body, mentions);
    let style_ranges = app.store.resolve_text_styles(&body, text_styles, mentions);
    let raw = (!mentions.is_empty()).then_some((new_body.as_str(), mentions.as_slice()));
    // Only the text row of the sender's message changes: not its attachment
    // rows, nor another member's message in the same millisecond (#866).
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in conv.message_rows_mut(target_timestamp, author, true) {
            m.body = body.clone();
            m.mention_ranges = mention_ranges.clone();
            m.style_ranges = style_ranges.clone();
            m.body_raw = raw.map(|(b, _)| b.to_string());
            m.mentions = raw.map(|(_, ms)| ms.to_vec()).unwrap_or_default();
            m.is_edited = true;
        }
    }
    app.db_warn_visible(
        app.db
            .update_message_body(conv_id, target_timestamp, author, &body, &style_ranges, raw),
        "update_message_body",
    );
}

fn handle_remote_delete(app: &mut App, conv_id: &str, sender: &str, target_timestamp: i64) {
    let target_timestamp = match mutation_target(app, conv_id, target_timestamp, sender) {
        MutationTarget::Own(original) => original,
        MutationTarget::NotTheirs => {
            crate::debug_log::logf(format_args!(
                "delete ignored: its sender did not write the message: ts={target_timestamp}"
            ));
            return;
        }
        MutationTarget::NotStored => {
            crate::debug_log::logf(format_args!(
                "delete: no such message, kept for later: ts={target_timestamp}"
            ));
            app.pending
                .keep_early_change(SignalEvent::RemoteDeleteReceived {
                    conv_id: conv_id.to_string(),
                    sender: sender.to_string(),
                    target_timestamp,
                });
            return;
        }
    };
    // The sender's message only: another member's message in the same
    // millisecond stays (#866).
    let author = app.store.row_author(sender, &app.account);
    // Evict the cached thumbnails of every image the message showed (#788),
    // before its paths are wiped below. Our own cache, so always safe, even
    // for an original siggy doesn't own (e.g. an outgoing photo).
    let mut image_paths = Vec::new();
    if let Some(conv) = app.store.conversations.get(conv_id) {
        for m in conv
            .messages
            .iter()
            .filter(|m| m.timestamp_ms == target_timestamp && author.owns(m, false))
        {
            crate::thumb_cache::message_image_paths(m, &mut image_paths);
        }
    }
    app.evict_thumbs_for(&image_paths);
    match app.db.message_file_ref_rows(conv_id, target_timestamp) {
        Ok(rows) => app.evict_thumbs_for_rows(&rows),
        Err(e) => crate::debug_log::logf(format_args!("message_file_ref_rows: {e}")),
    }
    // One message is several rows sharing its timestamp (text body + one per
    // attachment): mark them all, not just the first match.
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in conv.message_rows_mut(target_timestamp, &author, false) {
            m.tombstone();
        }
    }
    app.db_warn_visible(
        app.db
            .mark_message_deleted(conv_id, target_timestamp, &author),
        "mark_message_deleted",
    );
    // The sender deleted the message, so the files siggy copied for it go
    // too (#787). Candidates come only from provenance, never from the
    // (sender-controlled) bodies.
    match app.db.take_attachment_files(conv_id, target_timestamp) {
        Ok(candidates) => app.remove_attachment_files(candidates),
        Err(e) => crate::debug_log::logf(format_args!("take_attachment_files: {e}")),
    }
}

/// "Delete for me" from another of our devices (#860): exactly siggy's own
/// local delete (`keys::delete_message_locally`: every row of the message
/// tombstoned in memory and in the DB), but only on an exact match. The
/// sync is acked before it is applied (KTD-2), so it must never widen: no
/// conversation is created, and nothing is deleted unless `target_author`
/// has a message at `target_timestamp` in `conv_id`.
fn handle_delete_for_me(app: &mut App, conv_id: &str, target_author: &str, target_timestamp: i64) {
    let author = app.store.row_author(target_author, &app.account);
    let target_timestamp = revisions::original(app, Some(conv_id), target_timestamp, Some(&author));
    if !delete_for_me_matches_exactly(app, conv_id, target_timestamp, &author) {
        crate::debug_log::logf(format_args!(
            "delete-for-me: no exact match, nothing deleted: conv={} ts={target_timestamp}",
            crate::debug_log::mask_phone(conv_id)
        ));
        return;
    }
    super::keys::delete_message_locally(app, conv_id, target_timestamp, &author);
}

/// Whether `author` has a message at `target_timestamp` in `conv_id`, and
/// the delete would touch only that author's rows. Checked against the DB,
/// which holds every row (the loaded page may not). A row with no stored
/// sender id (pre-schema-v6) matches any author in `RowAuthor`'s update
/// SQL, so one at that timestamp makes the target ambiguous: refuse.
pub(super) fn delete_for_me_matches_exactly(
    app: &App,
    conv_id: &str,
    target_timestamp: i64,
    author: &RowAuthor,
) -> bool {
    let rows = match app.db.message_authors(conv_id, target_timestamp) {
        Ok(rows) => rows,
        Err(e) => {
            crate::debug_log::logf(format_args!("delete-for-me: message_authors: {e}"));
            return false;
        }
    };
    if rows.iter().any(|(_, sender_id, _)| sender_id.is_empty()) {
        return false;
    }
    rows.iter().any(|(_, sender_id, outgoing)| match author {
        RowAuthor::Me => *outgoing,
        RowAuthor::Ids(ids) => !*outgoing && ids.contains(sender_id),
    })
}

/// Pin or unpin `author`'s message at `timestamp`: every row of it (text and
/// attachments), in memory as in the DB.
pub(super) fn set_pinned(
    app: &mut App,
    conv_id: &str,
    timestamp: i64,
    author: &RowAuthor,
    change: PinChange,
) {
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in conv.message_rows_mut(timestamp, author, false) {
            m.is_pinned = change != PinChange::Unpin;
        }
    }
    app.db_warn_visible(
        app.db
            .set_message_pinned(conv_id, timestamp, author, change),
        "set_message_pinned",
    );
}

/// When a pin made now for `seconds` ends. -1 means never, and signal-cli
/// says 0 if the pin names neither an end nor that it has none.
pub(super) fn pin_end(seconds: i64) -> Option<i64> {
    let now_ms = Utc::now().timestamp_millis();
    (seconds > 0).then(|| now_ms.saturating_add(seconds.saturating_mul(1000)))
}

/// Whose rows at `timestamp` a pin of `target_author`'s message changes: the
/// author's. If siggy doesn't know them by that id yet, those of the only
/// person with a message at that time.
fn pinned_author(app: &App, conv_id: &str, target_author: &str, timestamp: i64) -> RowAuthor {
    let author = app.store.row_author(target_author, &app.account);
    let stored = app.db.message_authors(conv_id, timestamp);
    match stored.unwrap_or_default().as_slice() {
        [(_, sender_id, false)] if author != RowAuthor::Me => {
            RowAuthor::Ids(vec![sender_id.clone()])
        }
        _ => author,
    }
}

fn handle_pin_received(
    app: &mut App,
    conv_id: &str,
    sender: &str,
    target_author: &str,
    target_timestamp: i64,
    change: PinChange,
) {
    // A pin targets a message, so without a conversation there is nothing
    // to pin, and no conversation to create (#887; the system row below
    // creates none either since #892).
    if !app.store.conversations.contains_key(conv_id) {
        return;
    }
    let author = pinned_author(app, conv_id, target_author, target_timestamp);
    set_pinned(app, conv_id, target_timestamp, &author, change);
    let pinned = change != PinChange::Unpin;
    super::undo::changed_elsewhere(app, |undo, store| {
        if let Undo::Pin {
            conv_id: conv,
            target_author: author,
            target_timestamp: ts,
            previous,
            ..
        } = undo
            && conv == conv_id
            && *ts == target_timestamp
            && store.same_account(author, target_author)
        {
            *previous = pinned;
        }
    });
    // Insert system message — resolve sender to display name
    let sender_display = if sender == app.account {
        "you".to_string()
    } else {
        app.store
            .person_name(sender)
            .map(str::to_string)
            .unwrap_or_else(|| sender.to_string())
    };
    let action = if pinned { "pinned" } else { "unpinned" };
    let body = format!("{sender_display} {action} a message");
    let now = Utc::now();
    let now_ms = now.timestamp_millis();
    handle_system_message(app, conv_id, &body, now, now_ms);
}

/// Apply what arrived before the poll at `timestamp` was stored under that
/// timestamp: its votes (already in the DB) and its author's end.
fn apply_early_poll_events(app: &mut App, conv_id: &str, timestamp: i64) {
    match app.db.load_poll_votes(conv_id, timestamp) {
        Ok(votes) => {
            if let Some(conv) = app.store.conversations.get_mut(conv_id)
                && let Some(msg) = conv.poll_at_mut(timestamp)
            {
                msg.poll_votes = votes;
            }
        }
        Err(e) => crate::debug_log::logf(format_args!("load_poll_votes: {e}")),
    }
    for sender in app.pending.take_poll_ends(conv_id, timestamp) {
        end_poll_of(app, conv_id, &sender, timestamp);
    }
}

/// Try the kept poll ends that name `timestamp` again, now that it is known
/// as an edit's (#915). They may still name a poll that is to come.
pub(super) fn apply_kept_poll_ends(app: &mut App, conv_id: &str, timestamp: i64) {
    for sender in app.pending.take_poll_ends(conv_id, timestamp) {
        handle_poll_terminated(app, conv_id, &sender, timestamp);
    }
}

/// `voter`'s stored vote on a poll, which need not be loaded.
fn stored_poll_vote(
    app: &App,
    conv_id: &str,
    poll_timestamp: i64,
    voter: &str,
) -> Option<PollVote> {
    match app.db.load_poll_votes(conv_id, poll_timestamp) {
        Ok(votes) => votes.into_iter().find(|v| v.voter == voter),
        Err(e) => {
            crate::debug_log::logf(format_args!("load_poll_votes: {e}"));
            None
        }
    }
}

/// Our own vote on a poll, cast here or on another device.
pub(super) fn own_poll_vote(app: &App, conv_id: &str, poll_timestamp: i64) -> Option<PollVote> {
    stored_poll_vote(app, conv_id, poll_timestamp, &app.account)
}

/// A vote from the wire. One with a lower count than the stored vote is an
/// older vote that arrived late.
fn handle_poll_vote(app: &mut App, conv_id: &str, poll_timestamp: i64, vote: PollVote) {
    let stored = stored_poll_vote(app, conv_id, poll_timestamp, &vote.voter);
    let shows = stored.is_none_or(|s| s.vote_count <= vote.vote_count);
    if vote.voter == app.account {
        // From another device. Votes on their way from here fall back to
        // it, unless it is older than what they fall back to already.
        let mut older_only = !shows;
        super::undo::changed_elsewhere(app, |undo, _| {
            if let Undo::PollVote {
                conv_id: conv,
                poll_timestamp: ts,
                sent,
                previous,
            } = undo
                && conv == conv_id
                && *ts == poll_timestamp
                && (shows
                    || older_only
                        && vote.vote_count < sent.vote_count
                        && previous
                            .as_ref()
                            .is_none_or(|p| p.vote_count <= vote.vote_count))
            {
                *previous = Some(vote.clone());
                older_only = false;
            }
        });
    }
    if shows {
        store_poll_vote(app, conv_id, poll_timestamp, vote);
    }
}

/// Set a person's vote on a poll, in memory and in the DB. The poll itself
/// may not be stored yet ([`apply_early_poll_events`]).
pub(super) fn store_poll_vote(app: &mut App, conv_id: &str, poll_timestamp: i64, vote: PollVote) {
    app.db_warn_visible(
        app.db.upsert_poll_vote(conv_id, poll_timestamp, &vote),
        "upsert_poll_vote",
    );
    if let Some(conv) = app.store.conversations.get_mut(conv_id)
        && let Some(msg) = conv.poll_at_mut(poll_timestamp)
    {
        match msg.poll_votes.iter_mut().find(|v| v.voter == vote.voter) {
            Some(existing) => *existing = vote,
            None => msg.poll_votes.push(vote),
        }
    }
}

/// End `author`'s poll, or open it again. Returns false if none is stored
/// there.
pub(crate) fn set_poll_closed(
    app: &mut App,
    conv_id: &str,
    timestamp: i64,
    author: &RowAuthor,
    closed: bool,
) -> bool {
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for msg in conv.message_rows_mut(timestamp, author, false) {
            if let Some(poll) = &mut msg.poll_data {
                poll.closed = closed;
            }
        }
    }
    let stored = app.db.set_poll_closed(conv_id, timestamp, author, closed);
    let missing = matches!(stored, Ok(false));
    app.db_warn_visible(stored, "set_poll_closed");
    !missing
}

/// End `sender`'s poll that `target_timestamp` names, by any revision (#915).
/// Only its author ends a poll, as with edits and deletes. Returns false if
/// no such poll of theirs is stored.
fn end_poll_of(app: &mut App, conv_id: &str, sender: &str, target_timestamp: i64) -> bool {
    let author = app.store.row_author(sender, &app.account);
    let target_timestamp = revisions::original(app, Some(conv_id), target_timestamp, Some(&author));
    if !sender_may_mutate(app, conv_id, target_timestamp, sender)
        || !set_poll_closed(app, conv_id, target_timestamp, &author, true)
    {
        return false;
    }
    if author == RowAuthor::Me {
        // From another device: an end on its way from here falls back to it.
        super::undo::changed_elsewhere(app, |undo, _| {
            if let Undo::PollEnd {
                conv_id: conv,
                poll_timestamp,
                previous,
            } = undo
                && conv == conv_id
                && *poll_timestamp == target_timestamp
            {
                *previous = true;
            }
        });
    }
    true
}

fn handle_poll_terminated(app: &mut App, conv_id: &str, sender: &str, target_timestamp: i64) {
    if !end_poll_of(app, conv_id, sender, target_timestamp) {
        crate::debug_log::logf(format_args!(
            "poll end: no poll of the sender's stored, kept for later: ts={target_timestamp}"
        ));
        app.pending.keep_poll_end(conv_id, sender, target_timestamp);
    }
}

/// Where the message a read sync names is stored (#914).
enum ReadTarget {
    /// The one conversation that holds it.
    Conversation(String),
    /// Several conversations hold a message it could be.
    Ambiguous,
    /// No conversation does.
    NotStored,
}

/// The conversation holding `sender`'s incoming message of `timestamp`. A
/// read sync names no conversation, and one person writes in several, so
/// only a stored message says which was read.
///
/// The DB holds every message, the loaded pages only the newest, so it
/// alone is asked: a rival in either would make the answer ambiguous.
fn find_read_target(app: &App, sender: &str, timestamp: i64) -> ReadTarget {
    let rows = match app.db.incoming_messages_at(timestamp) {
        Ok(rows) => rows,
        Err(e) => {
            crate::debug_log::logf(format_args!("read_sync: incoming_messages_at: {e}"));
            return ReadTarget::NotStored;
        }
    };
    // Best evidence first: the row's stored id is the very one synced; it
    // is the person's other id, or the row has none and is in their 1:1;
    // the row has none and is in a group, where it could be anyone's.
    let mut tiers: [Vec<String>; 3] = Default::default();
    for (conv_id, is_group, sender_id) in rows {
        let unnamed = sender_id.is_empty() || sender_id == PRE_904_UNKNOWN_SENDER_ID;
        let tier = if unnamed && is_group {
            2
        } else if unnamed {
            if !app.store.same_account(&conv_id, sender) {
                continue;
            }
            1
        } else if sender_id == sender {
            0
        } else if app.store.same_account(&sender_id, sender) {
            1
        } else {
            continue;
        };
        if !tiers[tier].contains(&conv_id) {
            tiers[tier].push(conv_id);
        }
    }
    match tiers.into_iter().find(|t| !t.is_empty()) {
        None => ReadTarget::NotStored,
        Some(mut found) if found.len() == 1 => ReadTarget::Conversation(found.remove(0)),
        Some(_) => ReadTarget::Ambiguous,
    }
}

/// Messages read on another of our devices, `(sender, timestamp)`: mark the
/// conversation holding each one read up to it. A read whose message is not
/// stored marks nothing, least of all the sender's 1:1 (#914): it is kept
/// for when the message arrives ([`apply_kept_reads`]).
///
/// Returns the conversations that hold one of the messages.
fn handle_read_sync(app: &mut App, read_messages: Vec<(String, i64)>) -> HashSet<String> {
    let mut max_ts_per_conv: HashMap<String, i64> = HashMap::new();
    for (sender, timestamp) in read_messages {
        // Not a real time; rows from before the column (schema v3) hold 0.
        if timestamp <= 0 {
            continue;
        }
        // Phones also say that our own messages were seen, when someone reacts
        // to one. Those are never unread, and waiting for one to come in would
        // be in vain.
        if app.store.same_account(&sender, &app.account) {
            continue;
        }
        let author = app.store.row_author(&sender, &app.account);
        let original = revisions::original(app, None, timestamp, Some(&author));
        match find_read_target(app, &sender, original) {
            ReadTarget::Conversation(conv_id) => {
                let max_ts = max_ts_per_conv.entry(conv_id).or_insert(original);
                *max_ts = (*max_ts).max(original);
            }
            ReadTarget::Ambiguous => crate::debug_log::logf(format_args!(
                "read_sync: several chats match, none marked: ts={timestamp}"
            )),
            ReadTarget::NotStored => {
                crate::debug_log::logf(format_args!(
                    "read_sync: message not stored, kept for later: ts={timestamp}"
                ));
                app.pending.keep_unmatched_read(sender, timestamp);
            }
        }
    }

    for (conv_id, max_ts) in &max_ts_per_conv {
        // The stored marker decides: it covers messages outside the loaded
        // page, and a restart shows what it says.
        let advanced = app.db.advance_read_marker(conv_id, *max_ts);
        let moved = matches!(advanced, Ok(true));
        db_warn(advanced, "advance_read_marker");
        if !moved {
            continue;
        }
        if let Some(conv) = app.store.conversations.get(conv_id) {
            // The first loaded message newer than the last one read.
            let read_to = conv.messages.partition_point(|m| m.timestamp_ms <= *max_ts);
            let index = app
                .store
                .last_read_index
                .entry(conv_id.clone())
                .or_insert(0);
            *index = (*index).max(read_to);
        }
        refresh_unread(app, conv_id);
    }
    max_ts_per_conv.into_keys().collect()
}

/// Set a conversation's unread badge to what its stored read marker says.
/// The open conversation has none.
fn refresh_unread(app: &mut App, conv_id: &str) {
    if app.active_conversation.as_deref() == Some(conv_id) {
        return;
    }
    match app.db.unread_count(conv_id) {
        Ok(unread) => {
            if let Some(conv) = app.store.conversations.get_mut(conv_id) {
                conv.unread = unread;
            }
        }
        Err(e) => crate::debug_log::logf(format_args!("read_sync: unread_count: {e}")),
    }
}

/// Apply the reads kept for a message sent at `timestamp`, now that one is
/// stored in `conv_id` (#914). Returns whether that message was one of
/// them: then its badge is already up to date, and it was seen on another
/// device, so it announces nothing.
pub(super) fn apply_kept_reads(app: &mut App, conv_id: &str, timestamp: i64) -> bool {
    let reads = app.pending.take_unmatched_reads_at(timestamp);
    if reads.is_empty() || !handle_read_sync(app, reads).contains(conv_id) {
        return false;
    }
    refresh_unread(app, conv_id);
    true
}

/// Try every kept read again: a contact or group list may just have paired
/// the number a read names with the uuid its message is stored under.
fn retry_kept_reads(app: &mut App) {
    let reads = std::mem::take(&mut app.pending.unmatched_reads);
    if !reads.is_empty() {
        handle_read_sync(app, reads.into());
    }
}

/// Handle a getUserStatus response: complete a pending `/join @handle`
/// username resolution (#612). Responses with no pending join are ignored —
/// nothing else issues getUserStatus. A response arriving while a join is
/// pending always terminates the pending state, so the UI can never wedge on
/// "Resolving..." (only one getUserStatus is ever in flight).
fn handle_user_status_list(app: &mut App, statuses: Vec<crate::signal::types::UserStatus>) {
    let Some(pending) = app.pending.username_resolve.clone() else {
        return;
    };
    app.pending.username_resolve = None;

    // Tolerate signal-cli echoing the queried recipient with the u: prefix.
    let status = statuses.iter().find(|s| {
        s.recipient
            .trim_start_matches("u:")
            .eq_ignore_ascii_case(&pending)
            || s.username
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&pending))
    });
    let Some(status) = status else {
        app.status_message = format!("Username lookup failed for @{pending}");
        return;
    };

    let (true, Some(uuid)) = (status.registered, status.uuid.as_deref()) else {
        app.status_message = format!("No Signal account found for @{pending}");
        return;
    };
    let handle = status.username.clone().unwrap_or_else(|| pending.clone());
    // The resolved account may already be a phone-keyed contact whose
    // username simply wasn't in the local contact list — reuse that key, or
    // incoming messages (keyed by sourceNumber) would land in a parallel,
    // uuid-keyed conversation.
    let key = app
        .store
        .number_to_uuid
        .iter()
        // Someone met before their number was known also has an entry
        // under the uuid itself.
        .find(|(number, u)| u.as_str() == uuid && number.as_str() != uuid)
        .map(|(number, _)| number.clone())
        .unwrap_or_else(|| uuid.to_string());
    // Remember the resolution so future /join hits skip the round-trip
    app.store.usernames.insert(key.clone(), handle.clone());
    app.store.username_to_id.insert(handle.to_lowercase(), key);
    // Re-join through the username path, which now resolves locally and
    // creates the conversation under the right key with the right name.
    app.join_conversation(&format!("@{handle}"));
}

/// A 1:1 request the contact list just accepted (#887) gets what its
/// messages were denied while it was a request. A request is one from its
/// creation, so that is every incoming message in it.
///
/// - Open: the user saw them, so no notification; the read receipts that
///   were withheld go out now (same gates as any receipt). Messages that
///   arrived during the sync burst are left to `end_sync`, as for any
///   open conversation; only those already marked read are sent here.
/// - Not open, with unread messages: one new-message notification for
///   them all, through the regular rules, naming the newest. During the
///   sync burst they join the post-sync digest instead, as a contact's
///   backlog messages do.
fn catch_up_promoted_request(app: &mut App, conv_id: &str) {
    if app.active_conversation.as_deref() == Some(conv_id) {
        let read_to = app.store.last_read_index.get(conv_id).copied().unwrap_or(0);
        app.queue_withheld_read_receipts(conv_id, read_to);
        return;
    }
    let Some(conv) = app.store.conversations.get(conv_id) else {
        return;
    };
    if conv.unread == 0 {
        return;
    }
    // The newest incoming message, by its body row: a message with
    // attachments is a body row plus one row per attachment, and the
    // regular notification previews the body (empty when there is none).
    let incoming = |m: &&DisplayMessage| !m.is_outgoing() && !m.is_system && !m.is_deleted;
    let Some(newest) = conv.messages.iter().rev().find(incoming) else {
        return;
    };
    let preview = conv
        .messages
        .iter()
        .rev()
        .filter(incoming)
        .take_while(|m| m.timestamp_ms == newest.timestamp_ms && m.sender_id == newest.sender_id)
        .find(|m| !m.is_attachment)
        .map(|m| m.body.clone())
        .unwrap_or_default();
    let sender = newest.sender.clone();
    let count = conv.unread;
    notify_new_messages(
        app,
        &NewMessages {
            conv_id,
            is_group: false,
            sender_display: &sender,
            preview_body: &preview,
            count,
        },
        true,
    );
}

/// Whom the engine blocks (#895). What it says about a chat that siggy has
/// stored as blocked goes for that block too.
fn handle_block_list(app: &mut App, report: BlockReport) {
    let on_their_way = super::undo::blocks_on_their_way(app);
    let store = &app.store;
    let same = |a: &str, b: &str| store.same_account(a, b);
    for id in app.blocked.apply(report, &on_their_way, same) {
        app.db_warn_visible(app.db.set_blocked(&id, false), "set_blocked");
    }
}

fn handle_contact_list(app: &mut App, contacts: Vec<Contact>) {
    app.loading = false;
    app.startup_status.clear();
    if app.status_message == crate::backend::reconnect::SLOW_SYNC_HINT {
        app.status_message.clear();
    }
    for contact in contacts {
        // Conversation/map key: phone number, else uuid for username-only
        // contacts (#612). Entries with neither are dropped at parse time.
        let Some(key) = contact.key().map(|k| k.to_string()) else {
            continue;
        };
        let name = contact.name.as_deref().and_then(|n| shown_name(n, &key));
        // KTD-6 race repair (#642 U11 stage 3): a message that arrived
        // before this sync created a uuid-keyed conversation; the number
        // is now known, so fold it into the canonical E.164 key before
        // the name update below, or history splits across two sidebar
        // entries. Both backends benefit; the native engine hits this
        // whenever a message beats the storage-service contact sync.
        if let Some(ref uuid) = contact.uuid
            && contact.number.is_some()
            && uuid != &key
            && app.store.conversations.contains_key(uuid.as_str())
        {
            let display = name.clone().unwrap_or_else(|| key.clone());
            let was_active = |slot: &Option<String>| slot.as_deref() == Some(uuid.as_str());
            let active = was_active(&app.active_conversation);
            let prev_active = was_active(&app.prev_active_conversation);
            let on_screen = active || app.active_conversation.as_ref() == Some(&key);
            let focused = app.focused_target();
            let grows = on_screen && app.store.conversations.contains_key(&key);
            app.store.rekey_conversation(&app.db, uuid, &key, &display);
            app.pending.rekey(uuid, &key);
            let first_unread = App::first_unread(&app.store.conversations[&key]);
            app.store.last_read_index.insert(key.clone(), first_unread);
            if let Some(mute) = app.muted_conversations.remove(uuid) {
                let kept = app.muted_conversations.get(&key).copied();
                app.apply_mute(&key, Some(kept.map_or(mute, |kept| kept.longer(mute))));
            }
            if app.blocked.rekey(uuid, &key) {
                app.db_warn_visible(app.db.set_blocked(&key, true), "set_blocked");
            }
            if active {
                app.active_conversation = Some(key.clone());
            }
            // The two lists are one now: old indexes name other messages.
            app.scroll.positions.remove(&key);
            if on_screen {
                app.scroll.jump_stack.clear();
                app.scroll.focused_index = app
                    .store
                    .conversations
                    .get(&key)
                    .and_then(|conv| focused?.find(&conv.messages));
            }
            if prev_active {
                app.prev_active_conversation = Some(key.clone());
            }
            // These asked about a chat with less in it.
            let asks = [
                OverlayKind::DeleteConversationConfirm,
                OverlayKind::MessageRequest,
            ];
            if grows && asks.into_iter().any(|kind| app.is_overlay(kind)) {
                app.close_overlay();
                app.status_message =
                    format!("Another chat with {display} was merged into this one");
            }
        }
        // Store name in lookup for future message resolution. A username-only
        // contact with no profile name still gets a displayable identity: the
        // @handle (#612).
        if let Some(ref name) = name {
            app.store.contact_names.insert(key.clone(), name.clone());
        } else if contact.number.is_none()
            && let Some(ref username) = contact.username
        {
            // Fallback identity only — never downgrade a name learned from an
            // earlier sync (phone contacts keep theirs the same way).
            app.store
                .contact_names
                .entry(key.clone())
                .or_insert_with(|| format!("@{username}"));
        }
        // Username maps: key → handle for display, handle → key for /join (#612)
        if let Some(ref username) = contact.username {
            app.store.usernames.insert(key.clone(), username.clone());
            app.store
                .username_to_id
                .insert(username.to_lowercase(), key.clone());
        }
        // Build UUID maps for @mention resolution
        if let Some(ref uuid) = contact.uuid {
            if let Some(ref name) = name {
                app.store.uuid_to_name.insert(uuid.clone(), name.clone());
            }
            if let Some(ref number) = contact.number {
                app.store
                    .number_to_uuid
                    .insert(number.clone(), uuid.clone());
            }
        }
        // Also for a chat that is opened later. What messages say since
        // siggy started is newer.
        let is_live = |timer: &DirectTimer| timer.is_live;
        if let Some(seconds) = contact.expiration_timer
            && !app.store.direct_timers.get(&key).is_some_and(is_live)
        {
            let timer = DirectTimer {
                seconds,
                is_live: false,
            };
            app.store.direct_timers.insert(key.clone(), timer);
            set_expiration_timer(app, &key, seconds);
        }
        // Update name on existing conversations only — don't create new ones
        if let Some(conv) = app.store.conversations.get_mut(&key)
            && let Some(ref contact_name) = name
            && conv.name != *contact_name
        {
            conv.name = contact_name.clone();
            db_warn(
                app.db.upsert_conversation(&key, contact_name, false),
                "upsert_conversation",
            );
        }
    }
    // Before a promoted request announces its unread messages below.
    retry_kept_reads(app);
    // Auto-accept unaccepted 1:1 conversations whose sender is now a known contact
    let to_accept: Vec<String> = app
        .store
        .conversations
        .iter()
        .filter(|(_, c)| !c.accepted && !c.is_group && app.store.contact_names.contains_key(&c.id))
        .map(|(id, _)| id.clone())
        .collect();
    for id in to_accept {
        if let Some(conv) = app.store.conversations.get_mut(&id) {
            conv.accepted = true;
            db_warn(app.db.update_accepted(&id, true), "update_accepted");
            catch_up_promoted_request(app, &id);
            run_late_triggers(app, &id);
        }
    }

    // Re-resolve reaction senders: DB stores phone numbers but display
    // needs contact names (or "you" for own reactions).
    app.store.resolve_stored_names(&app.account);

    // Re-resolve @mention display bodies: messages that arrived before the
    // contact list may have fallen back to truncated UUIDs. (#283)
    app.store.rebuild_mention_display(&app.db);
}

/// Profile names for non-contacts (native backend, U16 PR D, #643).
///
/// Display-only by design: they name 1:1 conversations, sender rows and
/// mentions, but never enter `contact_names`, so a message request from a
/// stranger stays a request (`accept_or_create_conversation` and the
/// `ContactList` auto-accept key off contact names only). A contact name
/// always wins: nothing here replaces a name that did not come from a
/// fallback or an earlier profile name.
fn handle_profile_names(app: &mut App, entries: Vec<ProfileNameEntry>) {
    let mut relabels: Vec<(String, Vec<String>, String)> = Vec::new();
    for entry in entries {
        let Some(name) = shown_name(entry.name.trim(), &entry.id) else {
            continue;
        };
        let previous = app
            .store
            .profile_names
            .insert(entry.id.clone(), name.clone());
        if previous.as_deref() == Some(name.as_str()) {
            continue;
        }
        if app.store.contact_names.contains_key(&entry.id) {
            // The contact name already labels everything; keep the
            // profile name only as a fallback should that ever go away.
            continue;
        }
        // Labels this name may replace: what a nameless person was shown
        // as (raw id, uuid fragment) and the profile name it supersedes.
        let mut stale = vec![entry.id.clone(), short_name(&entry.id)];
        stale.extend(previous);

        if app
            .store
            .uuid_to_name
            .get(&entry.uuid)
            .is_none_or(|current| stale.contains(current))
        {
            app.store
                .uuid_to_name
                .insert(entry.uuid.clone(), name.clone());
        }
        if let Some(conv) = app.store.conversations.get_mut(&entry.id)
            && !conv.is_group
            && (conv.name.is_empty() || stale.contains(&conv.name))
        {
            conv.name = name.clone();
            db_warn(
                app.db.upsert_conversation(&entry.id, &name, false),
                "upsert_conversation",
            );
        }
        for conv in app.store.conversations.values_mut() {
            for msg in conv.messages.iter_mut() {
                if !msg.is_system && msg.sender_id == entry.id && stale.contains(&msg.sender) {
                    msg.sender = name.clone();
                }
            }
        }
        relabels.push((entry.id, stale, name));
    }
    if relabels.is_empty() {
        return;
    }
    db_warn(app.db.relabel_senders(&relabels), "relabel_senders");
    app.store.resolve_stored_names(&app.account);
    app.store.rebuild_mention_display(&app.db);
}

/// We are not in `group` any more, or never were. An old chat keeps its
/// messages, but goes to the archive if we have left since siggy last knew us
/// in it (#924).
fn left_group(app: &mut App, group: &Group) {
    let was_member = app.store.groups.remove(&group.id).is_some();
    let is_open = app.active_conversation.as_ref() == Some(&group.id);
    let Some(conv) = app.store.conversations.get_mut(&group.id) else {
        return;
    };
    if conv.messages.is_empty() && !is_open {
        // Older versions opened a chat for every listed group.
        app.store.conversations.remove(&group.id);
        app.store.conversation_order.retain(|id| id != &group.id);
        db_warn(app.db.delete_conversation(&group.id), "delete_conversation");
        return;
    }
    if !group.name.is_empty() {
        conv.name = group.name.clone();
    }
    if was_member && !conv.archived {
        conv.archived = true;
        app.status_message = format!("You are no longer in \"{}\", chat archived", conv.name);
        db_warn(app.db.set_archived(&group.id, true), "set_archived");
    }
}

fn handle_group_list(app: &mut App, groups: Vec<Group>) {
    for group in groups {
        if app.store.closed_groups.contains(&group.id)
            && !app.store.conversations.contains_key(&group.id)
        {
            continue;
        }
        if !group.is_member {
            left_group(app, &group);
            continue;
        }
        // Store name in lookup for future message resolution
        if !group.name.is_empty() {
            app.store
                .contact_names
                .insert(group.id.clone(), group.name.clone());
        }
        // Store UUID↔phone mappings from group members
        for (phone, uuid) in &group.member_uuids {
            app.store
                .number_to_uuid
                .entry(phone.clone())
                .or_insert_with(|| uuid.clone());
        }
        // Populate UUID->name from group members (phone->uuid + phone->name)
        for (phone, uuid) in &group.member_uuids {
            if let Some(name) = app.store.person_name(phone).map(str::to_string)
                && !name.is_empty()
            {
                app.store.uuid_to_name.entry(uuid.clone()).or_insert(name);
            }
        }
        // Store group for @mention member lookup
        app.store.groups.insert(group.id.clone(), group.clone());
        // Groups are always "active" (you're a member), so create conversations
        let conv = app
            .store
            .get_or_create_conversation(&group.id, &group.name, true, &app.db);
        if !group.name.is_empty() && conv.name != group.name {
            conv.name = group.name.clone();
            db_warn(
                app.db.upsert_conversation(&group.id, &group.name, true),
                "upsert_conversation",
            );
        }
        // Before #892 a group's timer or system event could create its
        // conversation as a 1:1, and an existing row keeps its kind (#897).
        // The group list knows better. Groups are never message requests
        // (the gate in `get_or_create_gated` skips them), so a request the
        // wrong kind made is accepted with it.
        if !conv.is_group {
            conv.is_group = true;
            db_warn(app.db.mark_group(&group.id), "mark_group");
            if !conv.accepted {
                conv.accepted = true;
                db_warn(app.db.update_accepted(&group.id, true), "update_accepted");
            }
        }
        if let Some(seconds) = group.expiration_timer {
            set_expiration_timer(app, &group.id, seconds);
        }
    }
    retry_kept_reads(app);
    // Re-resolve reaction senders with any new names from group members.
    app.store.resolve_stored_names(&app.account);

    // Re-resolve @mention display bodies: group member names may now fill
    // in UUIDs that weren't known at message-receipt time. (#283)
    app.store.rebuild_mention_display(&app.db);
}

fn handle_identity_list(app: &mut App, identities: Vec<IdentityInfo>) {
    // Populate the trust level cache
    app.identity_trust.clear();
    for id in &identities {
        if let Some(person) = id.person() {
            app.identity_trust
                .insert(person.to_string(), id.trust_level);
        }
    }
    // If verify overlay is open, refresh the displayed identities
    let asked = |app: &App| -> Vec<_> {
        let held = super::keys::held_in_overlay(app).into_iter();
        held.map(|id| (id.person().map(str::to_string), id.fingerprint.clone()))
            .collect()
    };
    let before = asked(app);
    if app.is_overlay(OverlayKind::Verify)
        && let Some(ref conv_id) = app.active_conversation
    {
        let conv_id = conv_id.clone();
        let is_group = app
            .store
            .conversations
            .get(&conv_id)
            .map(|c| c.is_group)
            .unwrap_or(false);
        if is_group {
            if let Some(group) = app.store.groups.get(&conv_id) {
                let members: HashSet<&str> = group.members.iter().map(|s| s.as_str()).collect();
                app.verify.identities = identities
                    .iter()
                    .filter(|id| id.person().is_some_and(|p| members.contains(p)))
                    .cloned()
                    .collect();
            }
        } else {
            app.verify.identities = identities
                .iter()
                .filter(|id| id.person() == Some(conv_id.as_str()))
                .cloned()
                .collect();
        }
        // Clamp index
        if !app.verify.identities.is_empty() && app.verify.index >= app.verify.identities.len() {
            app.verify.index = app.verify.identities.len() - 1;
        }
    }
    if asked(app) != before {
        // The question was about other keys.
        app.verify.sending_anyway = false;
    }
}

/// What the notice says, as from signal-cli.
const NUMBER_CHANGED: &str = "\u{26A0} Safety number changed";
/// Most people that the notice in a group names.
const MAX_NAMED: usize = 5;

/// Say so in the chats that exist: one line each, however many people it is
/// (#1012).
fn keys_changed(
    app: &mut App,
    people: &[String],
    groups: &[(String, Vec<String>)],
    timestamp_ms: i64,
) {
    let mut notices: Vec<(&String, String)> = people
        .iter()
        .map(|id| (id, NUMBER_CHANGED.to_string()))
        .collect();
    for (group, changed) in groups {
        let names = changed.iter().take(MAX_NAMED);
        let names: Vec<&str> = names
            .map(|id| app.store.person_name(id).unwrap_or(id))
            .collect();
        let mut text = match changed.len() {
            1 => format!("{NUMBER_CHANGED}: "),
            _ => "\u{26A0} Safety numbers changed: ".to_string(),
        };
        text.push_str(&names.join(", "));
        if changed.len() > MAX_NAMED {
            text.push_str(&format!(" and {} more", changed.len() - MAX_NAMED));
        }
        notices.push((group, text));
    }
    let timestamp = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_else(Utc::now);
    for (id, text) in notices {
        let Some(chat) = app.store.conversations.get(id) else {
            continue;
        };
        // The engine tells it again if siggy ended in the middle of it.
        let mut messages = chat.messages.iter();
        if messages.any(|m| m.is_system && m.timestamp_ms == timestamp_ms && m.body == text) {
            continue;
        }
        handle_system_message(app, id, &text, timestamp, timestamp_ms);
    }
}

fn handle_send_timestamp(app: &mut App, token: &crate::signal::types::SendToken, server_ts: i64) {
    // Schedule any paste temp file for deletion after the delay (signal-cli has confirmed send)
    if let Some((path, _)) = app.pending_paste_cleanups.remove(token) {
        app.pending_paste_cleanups.insert(
            token.clone(),
            (
                path,
                Instant::now() + std::time::Duration::from_secs(PASTE_CLEANUP_DELAY_SECS),
            ),
        );
    }
    if let Some((conv_id, local_ts)) = app.pending.sends.remove(token) {
        crate::debug_log::logf(format_args!(
            "send confirmed: conv={} local_ts={local_ts} server_ts={server_ts}",
            crate::debug_log::mask_phone(&conv_id)
        ));
        let effective_ts = if server_ts != 0 { server_ts } else { local_ts };
        // An edit of ours changes no row's timestamp; it adds a revision.
        let edited_row = app.pending.edits.remove(&(conv_id.clone(), local_ts));
        if let Some(edit) = &edited_row {
            revisions::record(app, &conv_id, edit.row, server_ts);
        }
        let mut found = false;
        if edited_row.is_none()
            && let Some(conv) = app.store.conversations.get_mut(&conv_id)
        {
            // Find the outgoing message with matching local timestamp
            if let Some(idx) = conv.find_sent_idx(local_ts) {
                // Rewrite AND re-position: the server timestamp is typically
                // later than the local one, so mutating in place can leave
                // the vec unsorted, and every later find_msg_idx binary
                // search (receipts, reactions, edits, the next
                // SendTimestamp) then misses (#480).
                let mut msg = conv.messages.remove(idx);
                msg.timestamp_ms = effective_ts;
                // A resent message may have been written long before.
                if let Some(sent) = chrono::DateTime::from_timestamp_millis(effective_ts) {
                    msg.timestamp = sent;
                }
                msg.status = Some(MessageStatus::Sent);
                let new_idx = conv
                    .messages
                    .partition_point(|m| m.timestamp_ms <= effective_ts);
                conv.messages.insert(new_idx, msg);
                let active = app.active_conversation.as_ref() == Some(&conv_id);
                app.scroll.follow(&conv_id, active, |i| {
                    if i == idx {
                        return Some(new_idx);
                    }
                    let i = i - usize::from(i > idx);
                    Some(i + usize::from(i >= new_idx))
                });
                found = true;
            }
        }
        if found {
            // An edit of it that is being typed goes to the same message.
            if let Some(edit) = &mut app.editing_message
                && edit.conv_id == conv_id
                && edit.timestamp_ms == local_ts
            {
                edit.timestamp_ms = effective_ts;
            }
            // So does anything else that is open on it (#944).
            let reply = app.reply_target.as_mut().map(|(_, _, target)| target);
            let opened = [&mut app.scroll.opened_on, &mut app.scroll.dd_on];
            for target in opened.into_iter().flatten().chain(reply) {
                target.sent(&conv_id, local_ts, effective_ts);
            }
            // Update the DB row's timestamp_ms from local → server
            app.db_warn_visible(
                app.db.update_message_timestamp_ms(
                    &conv_id,
                    local_ts,
                    effective_ts,
                    MessageStatus::Sent.to_i32(),
                ),
                "update_message_timestamp_ms",
            );
            // Votes on a poll of ours name the timestamp it only has now.
            let is_poll = app
                .store
                .conversations
                .get_mut(&conv_id)
                .is_some_and(|conv| conv.poll_at_mut(effective_ts).is_some());
            if is_poll {
                apply_early_poll_events(app, &conv_id, effective_ts);
            }
            revisions::apply_early_changes(app, &conv_id, effective_ts);
        }

        // A receipt can arrive before this SendTimestamp.
        apply_kept_receipts(app, effective_ts);
    }
}

fn handle_send_failed(app: &mut App, token: &SendToken, why: &SendFailure) {
    // A pasted image stays until siggy exits, so it can be sent again (#812).
    app.pending_paste_cleanups.remove(token);
    if let Some((conv_id, local_ts)) = app.pending.sends.remove(token) {
        super::outcome::failed(app, &conv_id, local_ts, why);
    }
}

/// Mark an outgoing message Failed in memory and in the DB. Shared by the
/// RPC SendFailed path above and by the backend dispatch local-failure path
/// (stdin channel closed before the request ever reached signal-cli, #486).
pub(crate) fn mark_send_failed(app: &mut App, conv_id: &str, local_ts: i64) {
    let mut found = false;
    if let Some(conv) = app.store.conversations.get_mut(conv_id)
        && let Some(idx) = conv.find_sent_idx(local_ts)
    {
        conv.messages[idx].status = Some(MessageStatus::Failed);
        found = true;
    }
    if found {
        // Not update_message_status: its monotonic guard rejects the
        // Sending -> Failed transition (Failed sorts below Sending).
        app.db_warn_visible(
            app.db.mark_message_failed(conv_id, local_ts),
            "mark_message_failed",
        );
    }
}

/// Try to upgrade an outgoing message's status in a single conversation: every
/// row of ours at `ts`, as in the DB. One that isn't sent yet has only its
/// local time, so it is only meant if there is no other. Returns true if
/// there is one.
fn try_upgrade_receipt(
    db: &Database,
    conv_id: &str,
    conv: &mut Conversation,
    ts: i64,
    new_status: MessageStatus,
) -> bool {
    let (mut found, mut upgraded) = (false, false);
    let rows = conv.rows_at(ts);
    let rows = &mut conv.messages[rows];
    let is_unsent = |m: &DisplayMessage| m.status.is_some_and(MessageStatus::is_unsent);
    let one_is_sent = rows.iter().any(|m| m.is_outgoing() && !is_unsent(m));
    for msg in rows.iter_mut().filter(|m| m.is_outgoing()) {
        if one_is_sent && is_unsent(msg) {
            continue;
        }
        found = true;
        if msg.status.is_some_and(|current| new_status > current) {
            msg.status = Some(new_status);
            upgraded = true;
        }
    }
    if upgraded {
        db_warn(
            db.update_message_status(conv_id, ts, new_status.to_i32()),
            "update_message_status",
        );
    }
    found
}

/// Hard cap on the receipt buffer; the oldest entry is dropped when full.
const MAX_BUFFERED_RECEIPTS: usize = 500;

/// Apply a receipt, per timestamp: try the 1:1 conversation keyed by the
/// receipt sender first, then scan all conversations (group receipts come
/// from a member but the conv is keyed by group ID), then the messages that
/// are only stored, because they are older than the loaded page (#928).
/// Returns the timestamps that matched nothing.
fn apply_receipt(
    app: &mut App,
    sender: &str,
    new_status: MessageStatus,
    timestamps: &[i64],
) -> Vec<i64> {
    let mut unmatched = Vec::new();
    let sender_conv = sender.to_string();
    for &named in timestamps {
        let ts = revisions::original(app, None, named, Some(&RowAuthor::Me));
        let mut matched = false;
        if let Some(conv) = app.store.conversations.get_mut(&sender_conv) {
            matched = try_upgrade_receipt(&app.db, &sender_conv, conv, ts, new_status);
        }
        if !matched {
            for (cid, conv) in &mut app.store.conversations {
                if try_upgrade_receipt(&app.db, cid, conv, ts, new_status) {
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            matched = app
                .db
                .update_outgoing_status_any_conv(ts, new_status.to_i32())
                .unwrap_or_else(|e| {
                    db_warn::<()>(Err(e), "update_outgoing_status_any_conv");
                    false
                });
        }
        if !matched {
            unmatched.push(named);
        }
    }
    unmatched
}

/// Apply the buffered receipts for our message or edit sent at `timestamp`,
/// now that it is known: we sent it here, or on the phone (#915, #928).
pub(super) fn apply_kept_receipts(app: &mut App, timestamp: i64) {
    let mut kept = std::mem::take(&mut app.pending.receipts);
    for receipt in &mut kept {
        if receipt.timestamps.contains(&timestamp) {
            let status = receipt.receipt_type.status();
            let unmatched = apply_receipt(app, &receipt.sender, status, &[timestamp]);
            if unmatched.is_empty() {
                receipt.timestamps.retain(|&ts| ts != timestamp);
            }
        }
    }
    kept.retain(|receipt| !receipt.timestamps.is_empty());
    app.pending.receipts = kept;
}

/// Keep the unmatched timestamps of a receipt until their message is known.
fn buffer_receipt(app: &mut App, sender: &str, receipt_type: ReceiptKind, timestamps: Vec<i64>) {
    if app.pending.receipts.len() >= MAX_BUFFERED_RECEIPTS {
        app.pending.receipts.remove(0);
        crate::debug_log::log("receipt: too many without a message, oldest dropped");
    }
    app.pending.receipts.push(crate::domain::BufferedReceipt {
        sender: sender.to_string(),
        receipt_type,
        timestamps,
    });
}

fn handle_receipt(app: &mut App, sender: &str, receipt_type: ReceiptKind, timestamps: &[i64]) {
    let new_status = receipt_type.status();

    let unmatched = apply_receipt(app, sender, new_status, timestamps);

    if unmatched.is_empty() {
        crate::debug_log::logf(format_args!(
            "receipt: {} from {} -> {new_status:?}",
            receipt_type.as_str(),
            crate::debug_log::mask_phone(sender)
        ));
    } else {
        // The receipt may predate the SendTimestamp that assigns the server
        // timestamp, or the transcript of a message sent on the phone;
        // buffer ONLY the unmatched timestamps for replay. (The
        // old per-event flag dropped unmatched timestamps whenever any
        // sibling timestamp in the same event matched, #484.)
        crate::debug_log::logf(format_args!(
            "receipt: buffering {} unmatched {} ts from {}",
            unmatched.len(),
            receipt_type.as_str(),
            crate::debug_log::mask_phone(sender)
        ));
        buffer_receipt(app, sender, receipt_type, unmatched);
    }
}

#[cfg(test)]
mod tests {
    use super::SignalCliHint;

    // #530: the exact errors from the bug report classify into actionable hints.
    #[test]
    fn classifies_outdated_signal_cli() {
        assert_eq!(
            SignalCliHint::classify("sendTypingIndicator: Method not implemented"),
            Some(SignalCliHint::Outdated)
        );
    }

    #[test]
    fn classifies_unprocessable_message() {
        assert_eq!(
            SignalCliHint::classify("signal-cli: getServerGuid(...) must not be null"),
            Some(SignalCliHint::UnprocessableMessage)
        );
    }

    #[test]
    fn classifies_decrypt_failures_as_unprocessable() {
        for err in [
            "signal-cli: No valid sessions",
            "signal-cli: ProtocolInvalidMessageException",
            "signal-cli: InvalidKeyException",
        ] {
            assert_eq!(
                SignalCliHint::classify(err),
                Some(SignalCliHint::UnprocessableMessage),
                "expected UnprocessableMessage for {err:?}"
            );
        }
    }

    #[test]
    fn generic_errors_fall_through_to_raw() {
        assert_eq!(SignalCliHint::classify("connection lost"), None);
        assert_eq!(SignalCliHint::classify("some other thing"), None);
    }
}
