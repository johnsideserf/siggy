//! Outgoing-request value type.
//!
//! [`SendRequest`] is the message the input/overlay handlers hand back to the
//! main loop, which routes each variant through the active backend
//! (`Backend::dispatch` in `src/backend/`). It is pure data with no `App`
//! coupling, so it lives in `domain` as a leaf type that `app`, `handlers`,
//! and the main loop import from.

use std::path::PathBuf;

use crate::signal::types::{LinkPreview, PollVote, ProfileChanges, StyleType};

/// What a request changed here before it went out, with the value to put
/// back if it fails (#912). The request carries it; the backend's dispatch
/// files it in `PendingState::undos` under the request's token, or undoes
/// it at once when the request can't go out (`handlers::undo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    /// Our vote on the poll at `poll_timestamp`: `sent` replaced `previous`.
    PollVote {
        conv_id: String,
        poll_timestamp: i64,
        sent: PollVote,
        previous: Option<PollVote>,
    },
}

/// A request from the UI to the main loop to send something.
// Under the native feature the adapter routes messages, username lookup,
// reactions, edits and remote deletes (U12-U15), but the U16+ tail is still
// capability-gated, so field-read analysis flags those variants' payloads.
// Drop the allow when the vocabulary is fully routed.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
pub enum SendRequest {
    Message {
        recipient: String,
        body: String,
        is_group: bool,
        local_ts_ms: i64,
        mentions: Vec<(usize, String)>,
        /// UTF-16 (start, length, style) ranges for signal-cli's textStyle param.
        text_styles: Vec<(usize, usize, StyleType)>,
        attachment: Option<PathBuf>,
        /// Sender-generated link preview from /preview (#267).
        preview: Option<LinkPreview>,
        quote_timestamp: Option<i64>,
        quote_author: Option<String>,
        quote_body: Option<String>,
    },
    Reaction {
        conv_id: String,
        emoji: String,
        is_group: bool,
        target_author: String,
        target_timestamp: i64,
        remove: bool,
    },
    Edit {
        recipient: String,
        body: String,
        is_group: bool,
        edit_timestamp: i64,
        local_ts_ms: i64,
        mentions: Vec<(usize, String)>,
        /// UTF-16 (start, length, style) ranges for signal-cli's textStyle param.
        text_styles: Vec<(usize, usize, StyleType)>,
        quote_timestamp: Option<i64>,
        quote_author: Option<String>,
        quote_body: Option<String>,
    },
    RemoteDelete {
        recipient: String,
        is_group: bool,
        target_timestamp: i64,
    },
    Typing {
        recipient: String,
        is_group: bool,
        stop: bool,
    },
    ReadReceipt {
        recipient: String,
        timestamps: Vec<i64>,
    },
    /// Tell our own other devices which messages were read here (#861):
    /// `(author, timestamp)` per message, the author as a conversation key
    /// (E.164 or ACI uuid). Queued whenever messages are read, regardless
    /// of `send_read_receipts`: it goes to us, never to the contact.
    ReadSync {
        messages: Vec<(String, i64)>,
    },
    UpdateExpiration {
        conv_id: String,
        is_group: bool,
        seconds: i64,
    },
    CreateGroup {
        name: String,
    },
    AddGroupMembers {
        group_id: String,
        members: Vec<String>,
    },
    RemoveGroupMembers {
        group_id: String,
        members: Vec<String>,
    },
    RenameGroup {
        group_id: String,
        name: String,
    },
    LeaveGroup {
        group_id: String,
    },
    MessageRequestResponse {
        recipient: String,
        is_group: bool,
        response_type: String,
    },
    Block {
        recipient: String,
        is_group: bool,
    },
    Unblock {
        recipient: String,
        is_group: bool,
    },
    Pin {
        recipient: String,
        is_group: bool,
        target_author: String,
        target_timestamp: i64,
        pin_duration: i64,
    },
    Unpin {
        recipient: String,
        is_group: bool,
        target_author: String,
        target_timestamp: i64,
    },
    PollCreate {
        recipient: String,
        is_group: bool,
        question: String,
        options: Vec<String>,
        allow_multiple: bool,
        local_ts_ms: i64,
    },
    PollVote {
        recipient: String,
        is_group: bool,
        poll_author: String,
        poll_timestamp: i64,
        option_indexes: Vec<i64>,
        vote_count: i64,
        undo: Undo,
    },
    PollTerminate {
        recipient: String,
        is_group: bool,
        poll_timestamp: i64,
    },
    ListIdentities,
    /// Resolve a Signal username (`name.123`, no `@`) to an account uuid via
    /// getUserStatus, for `/join @handle` on unknown handles (#612).
    ResolveUsername {
        username: String,
    },
    TrustIdentity {
        recipient: String,
        safety_number: String,
    },
    /// Ask for our own profile, for the profile editor (#917).
    LoadProfile,
    UpdateProfile {
        changes: ProfileChanges,
    },
}

impl SendRequest {
    /// How to undo what the request already changed here, for a backend
    /// that can't send it.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    pub fn into_undo(self) -> Option<Undo> {
        match self {
            SendRequest::PollVote { undo, .. } => Some(undo),
            _ => None,
        }
    }

    /// Short human-readable name of the operation, for capability copy
    /// ("native engine: reactions not implemented yet") when a backend
    /// cannot route a variant (KTD-10 honest-gaps rule, #642 U12).
    pub fn kind_name(&self) -> &'static str {
        match self {
            SendRequest::Message { .. } => "messages",
            SendRequest::Reaction { .. } => "reactions",
            SendRequest::Edit { .. } => "edits",
            SendRequest::RemoteDelete { .. } => "deletes",
            SendRequest::Typing { .. } => "typing indicators",
            SendRequest::ReadReceipt { .. } => "read receipts",
            SendRequest::ReadSync { .. } => "read syncs",
            SendRequest::UpdateExpiration { .. } => "disappearing-message timers",
            SendRequest::CreateGroup { .. }
            | SendRequest::AddGroupMembers { .. }
            | SendRequest::RemoveGroupMembers { .. }
            | SendRequest::RenameGroup { .. }
            | SendRequest::LeaveGroup { .. } => "group management",
            SendRequest::MessageRequestResponse { .. } => "message requests",
            SendRequest::Block { .. } | SendRequest::Unblock { .. } => "blocking",
            SendRequest::Pin { .. } | SendRequest::Unpin { .. } => "pins",
            SendRequest::PollCreate { .. }
            | SendRequest::PollVote { .. }
            | SendRequest::PollTerminate { .. } => "polls",
            SendRequest::ListIdentities => "identity listing",
            SendRequest::ResolveUsername { .. } => "username lookup",
            SendRequest::TrustIdentity { .. } => "identity trust",
            SendRequest::LoadProfile | SendRequest::UpdateProfile { .. } => "profile updates",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercised here (default lane) because only the native adapter's
    /// capability copy consumes it in production code paths.
    #[test]
    fn kind_names_cover_the_vocabulary_families() {
        assert_eq!(SendRequest::ListIdentities.kind_name(), "identity listing");
        assert_eq!(
            SendRequest::Reaction {
                conv_id: String::new(),
                emoji: String::new(),
                is_group: false,
                target_author: String::new(),
                target_timestamp: 0,
                remove: false,
            }
            .kind_name(),
            "reactions"
        );
        assert_eq!(
            SendRequest::LeaveGroup {
                group_id: String::new()
            }
            .kind_name(),
            "group management"
        );
    }
}
