//! Outgoing-request value type.
//!
//! [`SendRequest`] is the message the input/overlay handlers hand back to the
//! main loop, which routes each variant through the active backend
//! (`Backend::dispatch` in `src/backend/`). It is pure data with no `App`
//! coupling, so it lives in `domain` as a leaf type that `app`, `handlers`,
//! and the main loop import from.

use std::path::PathBuf;
use std::time::Instant;

use crate::signal::types::{LinkPreview, PollVote, ProfileChanges, SendToken, StyleType};

/// A read receipt for messages of one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadReceipt {
    pub recipient: String,
    pub timestamps: Vec<i64>,
    /// The chat they were read in. In a group the recipient is only the
    /// sender, so this is what tells that the group is blocked (#1020). If
    /// the chat has moved to a number since, this is its old id, which
    /// `App::is_blocked` takes as well.
    pub conv_id: String,
}

/// What a request means for this device, for when its outcome is known
/// (#912, #916). `handlers::undo` makes it from the request and settles it.
///
/// A message is named by its own timestamp here, while the request names
/// its latest revision (#915).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    // Shown at once. `previous` is what to put back on a failure.
    /// Our vote on the poll at `poll_timestamp`: `sent` replaced `previous`.
    PollVote {
        conv_id: String,
        poll_timestamp: i64,
        sent: PollVote,
        previous: Option<PollVote>,
    },
    Reaction {
        conv_id: String,
        target_author: String,
        target_timestamp: i64,
        previous: Option<String>,
    },
    Pin {
        conv_id: String,
        target_author: String,
        target_timestamp: i64,
        pinned: bool,
        previous: bool,
    },
    PollEnd {
        conv_id: String,
        poll_timestamp: i64,
        /// Whether it had ended before.
        previous: bool,
    },
    Block {
        conv_id: String,
        is_group: bool,
        blocked: bool,
        /// Whether it was on siggy's own list before (#895).
        previous: bool,
    },
    /// A message request.
    Accept {
        conv_id: String,
    },

    // Done once the request has worked, so a failure changes nothing.
    /// Our message at `target_timestamp`, for everyone.
    Delete {
        conv_id: String,
        target_timestamp: i64,
    },
    Timer {
        conv_id: String,
        is_group: bool,
        seconds: i64,
        /// When it was asked for (ms).
        since: i64,
    },
    Rename {
        group_id: String,
        name: String,
    },
    Leave {
        group_id: String,
    },
    /// Changes nothing here: only what to say.
    Report {
        waiting: Option<String>,
        done: String,
        failed: String,
        /// Whether it changes a group, so that only a new group list shows
        /// the result.
        changes_group: bool,
    },
}

impl Undo {
    /// The 1:1 or group it is about, unless only a group can be.
    pub fn conv_id_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::PollVote { conv_id, .. }
            | Self::Reaction { conv_id, .. }
            | Self::Pin { conv_id, .. }
            | Self::PollEnd { conv_id, .. }
            | Self::Block { conv_id, .. }
            | Self::Accept { conv_id }
            | Self::Delete { conv_id, .. }
            | Self::Timer { conv_id, .. } => Some(conv_id),
            Self::Rename { .. } | Self::Leave { .. } | Self::Report { .. } => None,
        }
    }
}

/// A request on its way whose outcome matters here.
pub struct InFlight {
    pub token: SendToken,
    pub undo: Undo,
    /// A later change of the same thing has worked: this one's outcome no
    /// longer shows.
    pub superseded: bool,
    /// When it was sent.
    pub since: Instant,
}

/// The last `/block` or `/unblock` in a chat, while an earlier one is on its
/// way (#1020). It shows already.
pub struct WaitingBlock {
    pub conv_id: String,
    pub is_group: bool,
    pub blocked: bool,
    /// Whether the chat is on siggy's own list again if this one fails.
    pub previous: bool,
    /// A block went out beside an unblock, and nobody knows which was done
    /// last. So this goes out after both, whatever they say.
    pub always: bool,
}

impl From<WaitingBlock> for Undo {
    fn from(block: WaitingBlock) -> Self {
        Self::Block {
            conv_id: block.conv_id,
            is_group: block.is_group,
            blocked: block.blocked,
            previous: block.previous,
        }
    }
}

/// A request from the UI to the main loop to send something.
// The native adapter can't route all of the group administration yet, so
// field-read analysis flags those variants' payloads.
// Drop the allow when the vocabulary is fully routed.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
#[cfg_attr(test, derive(Debug))]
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
        /// Our reaction this one replaced or removed.
        previous: Option<String>,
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
    ReadReceipt(ReadReceipt),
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
        /// Whether this id was on siggy's own list before.
        previous: bool,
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
    /// Messages may go to these people although nobody compared their new
    /// number (#1012, native only): each by conversation id, with the
    /// `IdentityInfo::fingerprint` that was on the screen.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    SendAnyway {
        people: Vec<(String, String)>,
    },
    /// Ask for our own profile, for the profile editor (#917).
    LoadProfile,
    UpdateProfile {
        changes: ProfileChanges,
    },
}

/// A way to change a group. An engine may support only some of them (#999).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupOp {
    Create,
    Rename,
    Timer,
    AddMember,
    RemoveMember,
    Leave,
}

impl GroupOp {
    pub const ALL: [Self; 6] = [
        Self::Create,
        Self::Rename,
        Self::Timer,
        Self::AddMember,
        Self::RemoveMember,
        Self::Leave,
    ];

    /// What the user is told where the engine doesn't support it.
    pub fn unsupported(self) -> String {
        let what = match self {
            Self::Create => "creating a group",
            Self::Rename => "renaming a group",
            Self::Timer => "group disappearing timer",
            Self::AddMember => "adding a member",
            Self::RemoveMember => "removing a member",
            Self::Leave => "leaving a group",
        };
        format!("{what}: not supported by the native engine yet (#999)")
    }
}

impl SendRequest {
    /// How this changes a group, if it does.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    pub fn group_op(&self) -> Option<GroupOp> {
        Some(match self {
            Self::CreateGroup { .. } => GroupOp::Create,
            Self::RenameGroup { .. } => GroupOp::Rename,
            Self::UpdateExpiration { is_group: true, .. } => GroupOp::Timer,
            Self::AddGroupMembers { .. } => GroupOp::AddMember,
            Self::RemoveGroupMembers { .. } => GroupOp::RemoveMember,
            Self::LeaveGroup { .. } => GroupOp::Leave,
            _ => return None,
        })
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
            SendRequest::ReadReceipt(_) => "read receipts",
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
            SendRequest::TrustIdentity { .. } | SendRequest::SendAnyway { .. } => "identity trust",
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
                previous: None,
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
