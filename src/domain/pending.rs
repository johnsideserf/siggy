//! In-flight signal-cli work awaiting confirmation or dispatch.
//!
//! Tracks send RPCs awaiting a `SendTimestamp` response (`sends`),
//! receipts that arrived before their matching send (`receipts`), the
//! queued typing-stop request from conversation switches (`typing_stop`),
//! queued outgoing read receipts (`read_receipts`) and read syncs to our
//! own devices (`read_syncs`, #861). The queues are drained by the main
//! event loop.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::send::{InFlight, ReadReceipt, SendRequest, WaitingBlock};
use crate::conversation_store::DisplayMessage;
use crate::signal::types::{
    Mention, ReceiptKind, SendToken, SignalEvent, SignalMessage, StyleType,
};

/// A receipt that arrived before the message it targets: before the
/// `SendTimestamp` that rewrites the local timestamp to the server one, or
/// before the transcript of a message sent on the phone. Applied once a
/// message or edit of ours has that timestamp (#928).
pub struct BufferedReceipt {
    pub sender: String,
    pub receipt_type: ReceiptKind,
    /// Only the timestamps that have not matched yet.
    pub timestamps: Vec<i64>,
}

/// An engine process that was started but hasn't answered yet (#918). Until it
/// does, siggy is neither connected nor in an error state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineStart {
    /// The first start of this session.
    First,
    /// One of the `max` quick restarts after the engine stopped.
    Retry { attempt: u32, max: u32 },
    /// One of the restarts after those, which go on for as long as it takes.
    SlowRetry,
}

/// The text of a message, as [`DisplayMessage`] has it.
#[derive(Debug, Clone)]
pub struct MessageText {
    pub body: String,
    pub style_ranges: Vec<(usize, usize, StyleType)>,
    pub mention_ranges: Vec<(usize, usize)>,
    pub body_raw: Option<String>,
    pub mentions: Vec<Mention>,
    pub is_edited: bool,
}

impl MessageText {
    pub fn of(message: &DisplayMessage) -> Self {
        Self {
            body: message.body.clone(),
            style_ranges: message.style_ranges.clone(),
            mention_ranges: message.mention_ranges.clone(),
            body_raw: message.body_raw.clone(),
            mentions: message.mentions.clone(),
            is_edited: message.is_edited,
        }
    }

    /// Whether `message` still has this text. Its mentions may show other
    /// names by now.
    pub fn is_shown_by(&self, message: &DisplayMessage) -> bool {
        match (&self.body_raw, &message.body_raw) {
            (Some(sent), Some(shown)) => sent == shown && self.mentions == message.mentions,
            _ => self.body == message.body,
        }
    }

    pub fn put_back(&self, message: &mut DisplayMessage) {
        message.body = self.body.clone();
        message.style_ranges = self.style_ranges.clone();
        message.mention_ranges = self.mention_ranges.clone();
        message.body_raw = self.body_raw.clone();
        message.mentions = self.mentions.clone();
        message.is_edited = self.is_edited;
    }
}

/// An edit of ours that shows already, and what undoes it if it fails (#856).
#[derive(Debug, Clone)]
pub struct PendingEdit {
    /// The rowid of the edited message, and its own timestamp.
    pub row: i64,
    pub timestamp_ms: i64,
    pub before: MessageText,
    /// What it shows now.
    pub sent: MessageText,
    /// What was typed, with the mentions picked in it.
    pub typed: String,
    pub picks: Vec<(String, Option<String>)>,
}

/// State for in-flight signal-cli work awaiting confirmation or dispatch.
#[derive(Default)]
pub struct PendingState {
    /// The engine start waiting for its first answer. Set by
    /// `Backend::startup` and the reconnect supervisor, which also clears it.
    pub engine_start: Option<EngineStart>,
    /// Pending sends: `SendToken -> (conv_id, local_timestamp_ms)`.
    ///
    /// Populated by `Backend::dispatch` on message send. Entries removed on
    /// `SendTimestamp` (success) or `SendFailed` (error). Used to correlate
    /// backend confirmations with local messages; the token is opaque to
    /// app state (KTD-4, #640).
    pub sends: HashMap<SendToken, (String, i64)>,
    /// Receipts that arrived before their message, oldest first.
    ///
    /// Populated by `handle_receipt()` for timestamps with no matching
    /// message yet, loaded or stored. In memory only; bounded by size.
    pub receipts: Vec<BufferedReceipt>,
    /// Incoming calls that ring, see `handlers::calls`.
    pub calls: Vec<crate::handlers::calls::RingingCall>,
    /// Stickers without a picture so far, see `handlers::stickers`.
    pub stickers: Vec<crate::handlers::stickers::WaitingSticker>,
    /// Queued typing-stop request from conversation switches.
    ///
    /// Drained by the main loop.
    pub typing_stop: Option<SendRequest>,
    /// Queued read receipts to dispatch. They wait here while the engine is
    /// down or hasn't said whom it blocks, see `App::take_read_receipts`.
    pub read_receipts: Vec<ReadReceipt>,
    /// Messages read here, to sync to our own devices (#861):
    /// `(author, timestamp)`. Not gated by `send_read_receipts`. Drained by
    /// the main loop through [`PendingState::take_read_sync_batches`].
    pub read_syncs: Vec<(String, i64)>,
    /// Reads from our other devices, `(author, timestamp)`, whose message
    /// is not stored (#914): it may still be on its way, so they wait here
    /// for it, oldest first. In memory only, at most
    /// [`Self::MAX_UNMATCHED_READS`]; see [`PendingState::keep_unmatched_read`].
    pub unmatched_reads: VecDeque<(String, i64)>,
    /// Ends of polls that are not stored, `(conv_id, sender,
    /// poll_timestamp)`, waiting for the poll like
    /// [`Self::unmatched_reads`], at most
    /// [`Self::MAX_UNMATCHED_POLL_ENDS`]. Whether the sender is the poll's
    /// author shows only when it is there. Early votes need no such place:
    /// they are stored by the poll's timestamp.
    pub unmatched_poll_ends: VecDeque<(String, String, i64)>,
    /// Edits and deletes that name no stored message or revision (#915),
    /// waiting for it like [`Self::unmatched_reads`], at most
    /// [`Self::MAX_EARLY_CHANGES`].
    pub early_changes: VecDeque<SignalEvent>,
    /// Our edits that are on their way (#915): their entry in
    /// [`Self::sends`] -> what it changed. The answer brings
    /// the edit's timestamp. Read it through [`Self::newest_edit_of`], as an
    /// edit that never went out leaves its entry here.
    pub edits: HashMap<(String, i64), PendingEdit>,
    /// Each request on its way whose outcome changes something here (#912),
    /// in the order they were sent. Filed by the backend's dispatch,
    /// removed by the request's `RequestFinished`.
    pub undos: Vec<InFlight>,
    /// Blocks and unblocks that wait for the answer to an earlier one of
    /// their chat, or for signal-cli to be back (#1020), one per chat. See
    /// `handlers::undo` and `Backend::send_waiting_blocks`.
    pub blocks: Vec<WaitingBlock>,
    /// Auto-replies queued by message triggers (#615), drained by the main
    /// loop into `Backend::dispatch` like any composer send.
    pub trigger_sends: Vec<SendRequest>,
    /// Messages in chats that aren't accepted, in case the next contact list
    /// says that their sender is a contact, and when they came (#972). See
    /// [`Self::keep_for_triggers`].
    pub trigger_waits: VecDeque<(Instant, SignalMessage)>,
    /// A new message request was created since the backend last took this
    /// (#887): the contact list may be stale (a contact added mid-session,
    /// or a first message that beat the startup list). The main loop hands
    /// it to `Backend::refresh_contacts_if_wanted`, which re-reads the
    /// list (signal-cli, debounced) or drops it; `handle_contact_list`
    /// then accepts any request whose sender turned out to be a contact.
    pub contacts_refresh: bool,
    /// The contacts have just changed: list them without the debounce, which
    /// is for guesses (#925).
    pub contacts_refresh_now: bool,
    /// A group changed, or siggy met one it has not listed: re-read the
    /// group list, which has each group's name, members and disappearing
    /// timer. The main loop hands it to `Backend::refresh_groups_if_wanted`.
    pub groups_refresh: bool,
    /// The same after our own change of a group. It doesn't wait for an
    /// earlier list, which may be from before the change and is dropped.
    pub groups_refresh_now: bool,
    /// Username awaiting getUserStatus resolution from `/join @handle`
    /// (lowercased, no `@`). Cleared when the `UserStatusList` response
    /// arrives (#612).
    pub username_resolve: Option<String>,
    /// What still keeps siggy from ending once the user has quit (#1042).
    pub quitting: crate::handlers::quit::Quitting,
}

/// Most messages one read sync names (#861).
pub const READ_SYNC_BATCH: usize = 500;

impl PendingState {
    /// Most entries [`Self::unmatched_reads`] holds (#914).
    pub const MAX_UNMATCHED_READS: usize = 500;

    /// Most entries [`Self::trigger_waits`] holds.
    pub const MAX_TRIGGER_WAITS: usize = 100;

    /// How long one waits. The contact list is read again within a minute of
    /// a new request. Nobody expects an automatic answer much later.
    pub const TRIGGER_WAIT: Duration = Duration::from_secs(120);

    /// Keep a message whose sender may turn out to be a contact.
    pub fn keep_for_triggers(&mut self, msg: SignalMessage) {
        self.trigger_waits
            .retain(|(since, _)| since.elapsed() < Self::TRIGGER_WAIT);
        if self.trigger_waits.len() >= Self::MAX_TRIGGER_WAITS {
            self.trigger_waits.pop_front();
        }
        self.trigger_waits.push_back((Instant::now(), msg));
    }

    /// Take the kept messages of a sender, in the order they came.
    pub fn take_for_triggers(&mut self, sender: impl Fn(&str) -> bool) -> Vec<SignalMessage> {
        let (taken, kept): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.trigger_waits)
            .into_iter()
            .filter(|(since, _)| since.elapsed() < Self::TRIGGER_WAIT)
            .partition(|(_, msg)| sender(&msg.source));
        self.trigger_waits = kept;
        taken.into_iter().map(|(_, msg)| msg).collect()
    }

    /// Keep a read whose message is not stored yet, dropping the oldest
    /// one when full.
    pub fn keep_unmatched_read(&mut self, author: String, timestamp: i64) {
        let entry = (author, timestamp);
        if self.unmatched_reads.contains(&entry) {
            return;
        }
        if self.unmatched_reads.len() >= Self::MAX_UNMATCHED_READS {
            self.unmatched_reads.pop_front();
            crate::debug_log::log("read_sync: too many reads without a message, oldest dropped");
        }
        self.unmatched_reads.push_back(entry);
    }

    /// Take the kept reads of messages sent at `timestamp`, whoever sent
    /// them.
    pub fn take_unmatched_reads_at(&mut self, timestamp: i64) -> Vec<(String, i64)> {
        let mut taken = Vec::new();
        self.unmatched_reads.retain(|entry| {
            let keep = entry.1 != timestamp;
            if !keep {
                taken.push(entry.clone());
            }
            keep
        });
        taken
    }

    /// Most entries [`Self::unmatched_poll_ends`] holds.
    pub const MAX_UNMATCHED_POLL_ENDS: usize = 100;

    /// Keep `sender`'s end of a poll that is not stored yet, dropping the
    /// oldest one when full.
    pub fn keep_poll_end(&mut self, conv_id: &str, sender: &str, poll_timestamp: i64) {
        let entry = (conv_id.to_string(), sender.to_string(), poll_timestamp);
        if self.unmatched_poll_ends.contains(&entry) {
            return;
        }
        if self.unmatched_poll_ends.len() >= Self::MAX_UNMATCHED_POLL_ENDS {
            self.unmatched_poll_ends.pop_front();
            crate::debug_log::log("poll end: too many without a poll, oldest dropped");
        }
        self.unmatched_poll_ends.push_back(entry);
    }

    /// Take the kept ends of this poll: who sent them.
    pub fn take_poll_ends(&mut self, conv_id: &str, poll_timestamp: i64) -> Vec<String> {
        let mut senders = Vec::new();
        self.unmatched_poll_ends.retain(|(conv, sender, ts)| {
            let keep = conv != conv_id || *ts != poll_timestamp;
            if !keep {
                senders.push(sender.clone());
            }
            keep
        });
        senders
    }

    /// Most entries [`Self::early_changes`] holds.
    pub const MAX_EARLY_CHANGES: usize = 100;

    /// Keep an edit or delete until what it names arrives, dropping the
    /// oldest one when full.
    pub fn keep_early_change(&mut self, change: SignalEvent) {
        if self.early_changes.len() >= Self::MAX_EARLY_CHANGES {
            self.early_changes.pop_front();
            crate::debug_log::log("edits and deletes: too many without a message, oldest dropped");
        }
        self.early_changes.push_back(change);
    }

    /// Take the kept edits and deletes that name `timestamp` in this
    /// conversation, in the order they came.
    pub fn take_early_changes(&mut self, conv_id: &str, timestamp: i64) -> Vec<SignalEvent> {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.early_changes)
            .into_iter()
            .partition(|change| match change {
                SignalEvent::EditReceived {
                    conv_id: conv,
                    target_timestamp,
                    ..
                }
                | SignalEvent::RemoteDeleteReceived {
                    conv_id: conv,
                    target_timestamp,
                    ..
                } => conv == conv_id && *target_timestamp == timestamp,
                _ => false,
            });
        self.early_changes = kept.into();
        taken
    }

    /// Our edit sent at `local_ts_ms` is on its way.
    pub fn track_edit(&mut self, conv_id: &str, local_ts_ms: i64, edit: PendingEdit) {
        let sends = &self.sends;
        self.edits
            .retain(|edit, _| sends.values().any(|send| send == edit));
        self.edits.insert((conv_id.to_string(), local_ts_ms), edit);
    }

    /// The conversation `from` is `to` now, as its number became known. What
    /// is on its way has to find its message there.
    pub fn rekey(&mut self, from: &str, to: &str) {
        let follow = |conv_id: &mut String| {
            if conv_id == from {
                *conv_id = to.to_string();
            }
        };
        self.sends
            .values_mut()
            .for_each(|(conv_id, _)| follow(conv_id));
        for ((mut conv_id, at), edit) in std::mem::take(&mut self.edits) {
            follow(&mut conv_id);
            self.edits.insert((conv_id, at), edit);
        }
        self.undos
            .iter_mut()
            .filter_map(|request| request.undo.conv_id_mut())
            .for_each(follow);
        self.blocks
            .iter_mut()
            .for_each(|block| follow(&mut block.conv_id));
        self.unmatched_poll_ends
            .iter_mut()
            .for_each(|(conv_id, _, _)| follow(conv_id));
        self.calls
            .iter_mut()
            .for_each(|call| follow(&mut call.conv_id));
        self.stickers
            .iter_mut()
            .for_each(|sticker| follow(&mut sticker.conv_id));
        for change in &mut self.early_changes {
            if let SignalEvent::EditReceived { conv_id, .. }
            | SignalEvent::RemoteDeleteReceived { conv_id, .. } = change
            {
                follow(conv_id);
            }
        }
    }

    /// When the newest edit of a message that is still on its way was made
    /// here.
    pub fn newest_edit_of(&self, message_rowid: i64) -> Option<i64> {
        self.sends
            .values()
            .filter(|send| {
                let edit = self.edits.get(*send);
                edit.is_some_and(|edit| edit.row == message_rowid)
            })
            .map(|(_, local_ts_ms)| *local_ts_ms)
            .max()
    }

    /// Drain the queued read syncs into `ReadSync` requests of at most
    /// [`READ_SYNC_BATCH`] messages each, in queue order.
    pub fn take_read_sync_batches(&mut self) -> Vec<SendRequest> {
        std::mem::take(&mut self.read_syncs)
            .chunks(READ_SYNC_BATCH)
            .map(|chunk| SendRequest::ReadSync {
                messages: chunk.to_vec(),
            })
            .collect()
    }
}
