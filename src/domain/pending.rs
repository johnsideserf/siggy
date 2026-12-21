//! In-flight signal-cli work awaiting confirmation or dispatch.
//!
//! Tracks send RPCs awaiting a `SendTimestamp` response (`sends`),
//! receipts that arrived before their matching send (`receipts`), the
//! queued typing-stop request from conversation switches (`typing_stop`),
//! queued outgoing read receipts (`read_receipts`) and read syncs to our
//! own devices (`read_syncs`, #861). The queues are drained by the main
//! event loop.

use std::collections::HashMap;

use super::send::SendRequest;
use crate::signal::types::{ReceiptKind, SendToken};

/// A receipt that arrived before the message it targets was matchable
/// (typically before the `SendTimestamp` that rewrites the local timestamp
/// to the server one). Replayed after each subsequent `SendTimestamp`;
/// `attempts` counts failed replays so an entry that can never match is
/// eventually resolved against the DB and dropped instead of re-buffering
/// forever (#484).
pub struct BufferedReceipt {
    pub sender: String,
    pub receipt_type: ReceiptKind,
    /// Only the timestamps that have not matched yet.
    pub timestamps: Vec<i64>,
    pub attempts: u8,
}

/// State for in-flight signal-cli work awaiting confirmation or dispatch.
#[derive(Default)]
pub struct PendingState {
    /// Pending sends: `SendToken -> (conv_id, local_timestamp_ms)`.
    ///
    /// Populated by `Backend::dispatch` on message send. Entries removed on
    /// `SendTimestamp` (success) or `SendFailed` (error). Used to correlate
    /// backend confirmations with local messages; the token is opaque to
    /// app state (KTD-4, #640).
    pub sends: HashMap<SendToken, (String, i64)>,
    /// Receipts that arrived before their matching `SendTimestamp`.
    ///
    /// Populated by `handle_receipt()` for timestamps with no matching
    /// message yet. Replayed after each `SendTimestamp`; bounded by attempt
    /// count and buffer size with a direct-DB fallback (#484).
    pub receipts: Vec<BufferedReceipt>,
    /// Queued typing-stop request from conversation switches.
    ///
    /// Drained by the main loop.
    pub typing_stop: Option<SendRequest>,
    /// Queued read receipts to dispatch: `(recipient_phone, timestamps)`.
    pub read_receipts: Vec<(String, Vec<i64>)>,
    /// Messages read here, to sync to our own devices (#861):
    /// `(author, timestamp)`. Not gated by `send_read_receipts`. Drained by
    /// the main loop through [`PendingState::take_read_sync_batches`].
    pub read_syncs: Vec<(String, i64)>,
    /// Auto-replies queued by message triggers (#615), drained by the main
    /// loop into `Backend::dispatch` like any composer send.
    pub trigger_sends: Vec<SendRequest>,
    /// A new message request was created since the backend last took this
    /// (#887): the contact list may be stale (a contact added mid-session,
    /// or a first message that beat the startup list). The main loop hands
    /// it to `Backend::refresh_contacts_if_wanted`, which re-reads the
    /// list (signal-cli, debounced) or drops it; `handle_contact_list`
    /// then accepts any request whose sender turned out to be a contact.
    pub contacts_refresh: bool,
    /// Username awaiting getUserStatus resolution from `/join @handle`
    /// (lowercased, no `@`). Cleared when the `UserStatusList` response
    /// arrives (#612).
    pub username_resolve: Option<String>,
}

/// Most messages one read sync names (#861).
pub const READ_SYNC_BATCH: usize = 500;

impl PendingState {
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
