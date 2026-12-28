//! Blocked conversations, and whether the active backend can carry a block
//! to the user's other devices.
//!
//! The set is siggy's own (`blocked` table): siggy never imports the
//! phone's blocked list. On signal-cli a block is also sent to signal-cli,
//! which syncs it; the native engine cannot sync blocks yet (#643 U16), so
//! there a block stays on this device and the status copy says so.

use std::collections::HashSet;

#[derive(Default)]
pub struct BlockState {
    /// Conversations blocked on this device, keyed by conversation id
    /// (E.164, ACI uuid, or base64 group id).
    pub conversations: HashSet<String>,
    /// KTD-10 capability gate (#643 U16): true when the active backend
    /// cannot sync a block to the user's other devices (the native engine).
    /// `/block` and `/unblock` still apply locally; only the copy changes.
    pub sync_gated: bool,
}
