//! Wire types shared between [`super::client`] and the binary's `app` module.
//!
//! Defines [`SignalEvent`] (the channel payload), [`SignalMessage`],
//! [`Contact`], [`Group`], JSON-RPC framing structs, and the per-message
//! status / trust / reaction value types.

use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Delivery/read status for outgoing messages.
/// Ordered so that PartialOrd gives natural upgrade semantics (only increase, never downgrade).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageStatus {
    Failed,    // send failed
    Sending,   // in transit to server
    Sent,      // server confirmed
    Delivered, // on recipient's device
    Read,      // read by recipient
    Viewed,    // viewed (voice/media)
}

impl MessageStatus {
    /// Failed or still on its way. Until the server has it, a message has
    /// only the time it was written here.
    pub fn is_unsent(self) -> bool {
        self <= MessageStatus::Sending
    }

    /// Convert to integer for DB storage.
    pub fn to_i32(self) -> i32 {
        match self {
            MessageStatus::Failed => 1,
            MessageStatus::Sending => 2,
            MessageStatus::Sent => 3,
            MessageStatus::Delivered => 4,
            MessageStatus::Read => 5,
            MessageStatus::Viewed => 6,
        }
    }

    /// Convert from DB integer. Returns None for 0 (incoming/no status).
    pub fn from_i32(v: i32) -> Option<Self> {
        match v {
            1 => Some(MessageStatus::Failed),
            2 => Some(MessageStatus::Sending),
            3 => Some(MessageStatus::Sent),
            4 => Some(MessageStatus::Delivered),
            5 => Some(MessageStatus::Read),
            6 => Some(MessageStatus::Viewed),
            _ => None,
        }
    }
}

/// Kind of delivery receipt from signal-cli. Replaces a stringly-typed
/// `receipt_type` whose conversion to [`MessageStatus`] had a silent
/// `_ => return` for any unrecognized value (#500): a casing or spelling drift
/// between the parser and the handler dropped receipts silently. The mapping to
/// `MessageStatus` is now total.
// Serde: journaled by the native receive path (#642 U11, KTD-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReceiptKind {
    Delivery,
    Read,
    Viewed,
}

impl ReceiptKind {
    /// The outgoing-message status this receipt upgrades to.
    pub fn status(self) -> MessageStatus {
        match self {
            Self::Delivery => MessageStatus::Delivered,
            Self::Read => MessageStatus::Read,
            Self::Viewed => MessageStatus::Viewed,
        }
    }

    /// Wire label, for logging and the older signal-cli `type` string field.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delivery => "DELIVERY",
            Self::Read => "READ",
            Self::Viewed => "VIEWED",
        }
    }

    /// Parse the older signal-cli `type` string (case-insensitive), or `None`
    /// for an unrecognized value.
    pub fn from_wire(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "DELIVERY" => Some(Self::Delivery),
            "READ" => Some(Self::Read),
            "VIEWED" => Some(Self::Viewed),
            _ => None,
        }
    }
}

/// Trust level for a contact's identity key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustLevel {
    Untrusted,
    TrustedUnverified,
    TrustedVerified,
}

impl TrustLevel {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        match s {
            "UNTRUSTED" => TrustLevel::Untrusted,
            "TRUSTED_VERIFIED" => TrustLevel::TrustedVerified,
            _ => TrustLevel::TrustedUnverified,
        }
    }
}

/// Identity key information for a contact.
#[derive(Debug, Clone)]
pub struct IdentityInfo {
    pub number: Option<String>,
    /// Only read by tests today; kept on the wire type for parity with
    /// signal-cli's identity payload.
    #[allow(dead_code)]
    pub uuid: Option<String>,
    pub fingerprint: String,
    pub safety_number: String,
    pub trust_level: TrustLevel,
    #[allow(dead_code)]
    pub added_timestamp: i64,
    /// Messages to them wait until the user confirms this key (#1012). Never
    /// so with signal-cli, which decides by itself.
    pub held: bool,
}

impl IdentityInfo {
    /// Whose identity it is: their number, else their uuid (#920).
    pub fn person(&self) -> Option<&str> {
        self.number.as_deref().or(self.uuid.as_deref())
    }
}

/// A single emoji reaction on a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reaction {
    pub emoji: String,
    /// Display name of the person who reacted.
    pub sender: String,
    /// Who reacted, as the reactions table has it: their wire id, or
    /// `OUTGOING_SENDER` for this account.
    pub sender_id: String,
}

/// Poll data attached to a poll-create message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollData {
    pub question: String,
    pub options: Vec<PollOption>,
    pub allow_multiple: bool,
    pub closed: bool,
}

impl PollData {
    /// The body of the message row that shows the poll: a poll has no text
    /// of its own on the wire.
    pub fn message_body(&self) -> String {
        format!("\u{1F4CA} {}", self.question)
    }
}

/// A single option in a poll.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollOption {
    pub id: i64,
    pub text: String,
}

/// A vote on a poll from a specific user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PollVote {
    pub voter: String,
    pub voter_name: Option<String>,
    /// The choices; empty for a vote taken back.
    pub option_indexes: Vec<i64>,
    /// Goes up with each vote the person casts on this poll, from 1; the
    /// vote with the highest count is the one that holds.
    pub vote_count: i64,
}

/// Opaque, backend-neutral correlation token for an in-flight send (KTD-4 in
/// the native-backend plan, #640). Under the signal-cli backend it wraps the
/// JSON-RPC request id; the native backend will use the wire timestamp. App
/// state only stores and compares tokens, never inspects their contents.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SendToken(String);

impl SendToken {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl std::fmt::Display for SendToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Registration/link state of the local account as reported by the active
/// backend (boundary contract R4/KTD-3 in the native-backend plan, #640).
/// Replaces process-behavior inferences (child-exit sniffing, stderr
/// regexes) as the backends implement `link_state()` in later Phase 1 units.
// Vocabulary-only until the Backend trait lands (#640 U4/U5); the bin target
// has no consumer yet, only the lib surface.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Account data present and registered as a linked device.
    Linked,
    /// No usable local account data; linking is required.
    Unlinked,
    /// Local account data exists but is unusable (server rejects the
    /// registration, store corrupt); relink or reset required.
    Corrupt,
}

/// Typed connection-lifecycle notification from the active backend (KTD-3).
/// The signal-cli adapter today surfaces only the terminal case (via
/// [`SignalEvent::Disconnected`]); richer variants are emitted once the
/// backend trait owns the connection lifecycle (#640 units U4/U5).
// Vocabulary-only until the Backend trait lands (#640 U4/U5); the bin target
// has no consumer yet, only the lib surface.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionEvent {
    /// The backend established (or re-established) its transport.
    Connected,
    /// The backend lost its transport and will not recover on its own.
    Disconnected,
    /// The backend is attempting recovery (1-based attempt counter).
    Reconnecting { attempt: u32 },
}

/// The editable parts of a Signal profile, in the order the profile editor
/// shows them: given name, family name, about, about emoji. Empty means unset.
pub type ProfileFields = [String; 4];

/// New values for [`ProfileFields`]. `None` leaves a field as it is, and an
/// empty one clears it.
pub type ProfileChanges = [Option<String>; 4];

/// What happened to an incoming call. Only its caller says so.
// Serde: journaled by the native receive path (#999).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallStep {
    /// It rings.
    Offer {
        is_video: bool,
    },
    /// The caller hung up.
    HungUp,
    /// Another of our devices answered it, or turned it down.
    Answered,
    Declined,
}

/// Events received from signal-cli
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum SignalEvent {
    MessageReceived(SignalMessage),
    ReceiptReceived {
        sender: String,
        receipt_type: ReceiptKind,
        timestamps: Vec<i64>,
    },
    SendTimestamp {
        token: SendToken,
        server_ts: i64,
    },
    /// Sent, but not to everyone: `undelivered` of `total` people.
    SentPartly {
        token: SendToken,
        server_ts: i64,
        undelivered: Vec<Undelivered>,
        total: usize,
    },
    SendFailed {
        token: SendToken,
        why: SendFailure,
    },
    /// No outcome yet, and it has taken too long. One of the others follows
    /// (#1006).
    // Only the native engine keeps waiting for an answer.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    SendOverdue {
        token: SendToken,
    },
    /// The outcome of a request that changes something here
    /// (`PendingState::undos`, #912): `error` says why it failed.
    RequestFinished {
        token: SendToken,
        error: Option<String>,
    },
    /// A step of an incoming 1:1 call (#923).
    Call {
        conv_id: String,
        call_id: String,
        step: CallStep,
        timestamp_ms: i64,
    },
    TypingIndicator {
        sender: String,
        sender_name: Option<String>,
        is_typing: bool,
        group_id: Option<String>,
    },
    ReactionReceived {
        conv_id: String,
        emoji: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
        is_remove: bool,
    },
    EditReceived {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_timestamp: i64,
        new_body: String,
        /// The edited body's mentions and text styles, UTF-16 offsets into
        /// `new_body`, as `SignalMessage` carries them (#868).
        mentions: Vec<Mention>,
        text_styles: Vec<TextStyle>,
        #[allow(dead_code)]
        new_timestamp: i64,
        #[allow(dead_code)]
        is_outgoing: bool,
    },
    /// A message was deleted for everyone, by its author or by a group admin.
    RemoteDeleteReceived {
        conv_id: String,
        /// The author of the deleted message, also when an admin deleted it.
        #[allow(dead_code)]
        sender: String,
        target_timestamp: i64,
    },
    /// "Delete for me" on another of our devices (SyncMessage.deleteForMe,
    /// #860): delete `target_author`'s message at `target_timestamp` in
    /// `conv_id` here too, as siggy's own local delete does. Keys use the
    /// conversation formats (E.164 or ACI uuid; base64 group id); our own
    /// messages carry our account as the author. Native only: signal-cli
    /// 0.14.10 does not expose it.
    DeleteForMeReceived {
        conv_id: String,
        target_author: String,
        target_timestamp: i64,
    },
    /// A chat deleted, or its history cleared, on another of our devices
    /// (deleteForMe.conversationDeletes, #860). The messages in the lists
    /// are the newest ones it had, as `(author, timestamp)` with the same
    /// keys as [`Self::DeleteForMeReceived`]: everything up to them goes,
    /// anything newer stays. Native only.
    ChatDeleteForMeReceived {
        conv_id: String,
        /// `mostRecentMessages`.
        recent: Vec<(String, i64)>,
        /// `mostRecentNonExpiringMessages`, for when those in `recent` have
        /// all disappeared here.
        recent_lasting: Vec<(String, i64)>,
        /// `isFullDelete`: the chat itself was deleted, not only cleared.
        is_full_delete: bool,
    },
    /// The same for a chat that had no messages there, only notices of that
    /// device's own (deleteForMe.localOnlyConversationDeletes).
    LocalChatDeleteForMeReceived {
        conv_id: String,
    },
    PinReceived {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
        /// How long it lasts; -1 for good.
        duration_seconds: i64,
    },
    UnpinReceived {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
    },
    /// A poll someone sent, or one of ours from another device. It is a
    /// message like any other (#910): `message` is the row that shows it,
    /// with [`PollData::message_body`] as its body.
    PollCreated {
        message: SignalMessage,
        poll_data: PollData,
    },
    PollVoteReceived {
        conv_id: String,
        target_timestamp: i64,
        voter: String,
        voter_name: Option<String>,
        option_indexes: Vec<i64>,
        vote_count: i64,
    },
    PollTerminated {
        conv_id: String,
        /// Who ended it. Only the poll's author can.
        sender: String,
        target_timestamp: i64,
    },
    /// A system row from the wire (signal-cli only: missed call, safety
    /// number change, group update). The 1:1 ones come from the peer.
    SystemMessage {
        conv_id: String,
        /// `conv_id` is a group: the request gate (#887) skips it, and a
        /// missing conversation is created as a group (#892).
        is_group: bool,
        body: String,
        timestamp: DateTime<Utc>,
        timestamp_ms: i64,
    },
    ExpirationTimerChanged {
        conv_id: String,
        /// `conv_id` is a group (#892).
        is_group: bool,
        /// Our own change (a sync transcript from another device), not
        /// the peer's: a missing 1:1 it creates is accepted, not a
        /// request (#892).
        is_outgoing: bool,
        seconds: i64,
        body: String,
        timestamp: DateTime<Utc>,
        timestamp_ms: i64,
    },
    ReadSyncReceived {
        read_messages: Vec<(String, i64)>,
    },
    /// The engine is done with a file it was asked for (#1058, native only).
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    FileFetched {
        wanted: MissingFile,
        result: FetchedFile,
    },
    ContactList(Vec<Contact>),
    /// Our own profile, as asked for by the request `token` (#917). Not sent
    /// when the profile is unknown.
    OwnProfile {
        token: SendToken,
        fields: ProfileFields,
    },
    /// Profile names for non-contacts (native only, U16 PR D). Never
    /// journaled: re-emitted from the store at every session start.
    ProfileNames(Vec<ProfileNameEntry>),
    GroupList(Vec<Group>),
    IdentityList(Vec<IdentityInfo>),
    /// These people have another safety number than before (#1012, native
    /// only). Says so in the chats that exist, and makes no new one.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    KeysChanged {
        /// By conversation id, as `Undelivered::person`.
        people: Vec<String>,
        /// The groups they share with us, each with those of them in it.
        groups: Vec<(String, Vec<String>)>,
        timestamp_ms: i64,
    },
    /// The version signal-cli says it is.
    EngineVersion(String),
    /// getUserStatus response: registration status per queried recipient,
    /// used for username → uuid resolution (#612).
    UserStatusList(Vec<UserStatus>),
    Error(String),
    /// Something the user should know that is no failure. Only shown.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    Notice(String),
    /// The initial sync burst has ended (boundary contract KTD-5 in the
    /// native-backend plan, #640). Emitted by the signal-cli path when its
    /// wall-clock quiet-period heuristic fires; the native backend will map
    /// presage's `QueueEmpty` to it. Consumed by `App::end_sync()`:
    /// notification digest, deferred read receipts, and viewport unpinning
    /// all key off this event.
    SyncComplete,
    /// The phone sent its contact list, or its group list, and the engine
    /// has stored it: time to list them again (#925).
    ContactsSynced,
    GroupsSynced,
    /// Whom the engine blocks (#895). Comes before the list it was read
    /// from, so that nobody it names is announced first.
    BlockList(BlockReport),
    /// The phone sent its block list, and the engine has stored it: time to
    /// list contacts and groups again.
    BlocksSynced,
    /// The signal-cli stdout reader reached EOF (the child exited). Emitted
    /// explicitly so the app can mark itself disconnected and fail any in-flight
    /// sends, instead of relying solely on the mpsc channel closing (#497).
    Disconnected,
}

impl SignalEvent {
    /// Format this event for debug logging with PII redacted.
    pub fn redacted_summary(&self) -> String {
        use crate::debug_log::{mask_body, mask_phone};
        match self {
            Self::MessageReceived(msg) => format!(
                "MessageReceived(from={}, body={}, attachments={}, group={})",
                mask_phone(&msg.source),
                msg.body.as_deref().map_or("[none]".to_string(), mask_body),
                msg.attachments.len(),
                msg.group_id.is_some(),
            ),
            Self::ReceiptReceived {
                sender,
                receipt_type,
                timestamps,
            } => format!(
                "ReceiptReceived({} from={}, count={})",
                receipt_type.as_str(),
                mask_phone(sender),
                timestamps.len(),
            ),
            Self::SendTimestamp { token, server_ts } => {
                format!("SendTimestamp(token={token}, ts={server_ts})",)
            }
            Self::SentPartly {
                token,
                undelivered,
                total,
                ..
            } => format!(
                "SentPartly(token={token}, undelivered={} of {total})",
                undelivered.len()
            ),
            Self::SendFailed { token, .. } => format!("SendFailed(token={token})"),
            Self::SendOverdue { token } => format!("SendOverdue(token={token})"),
            Self::Call { step, .. } => format!("Call({step:?})"),
            Self::RequestFinished { token, error } => {
                format!("RequestFinished(token={token}, ok={})", error.is_none())
            }
            Self::TypingIndicator {
                sender, is_typing, ..
            } => format!(
                "TypingIndicator(from={}, typing={is_typing})",
                mask_phone(sender),
            ),
            Self::ReactionReceived {
                conv_id,
                emoji,
                sender,
                target_timestamp,
                is_remove,
                ..
            } => format!(
                "ReactionReceived(conv={}, from={}, emoji={emoji}, target_ts={target_timestamp}, remove={is_remove})",
                mask_phone(conv_id),
                mask_phone(sender),
            ),
            Self::EditReceived {
                conv_id,
                target_timestamp,
                new_body,
                ..
            } => format!(
                "EditReceived(conv={}, target_ts={target_timestamp}, body={})",
                mask_phone(conv_id),
                mask_body(new_body),
            ),
            Self::RemoteDeleteReceived {
                conv_id,
                target_timestamp,
                ..
            } => format!(
                "RemoteDeleteReceived(conv={}, target_ts={target_timestamp})",
                mask_phone(conv_id),
            ),
            Self::DeleteForMeReceived {
                conv_id,
                target_author,
                target_timestamp,
            } => format!(
                "DeleteForMeReceived(conv={}, author={}, target_ts={target_timestamp})",
                mask_phone(conv_id),
                mask_phone(target_author),
            ),
            Self::ChatDeleteForMeReceived {
                recent,
                recent_lasting,
                is_full_delete,
                ..
            } => format!(
                "ChatDeleteForMeReceived(recent={}, lasting={}, full={is_full_delete})",
                recent.len(),
                recent_lasting.len(),
            ),
            Self::LocalChatDeleteForMeReceived { .. } => "LocalChatDeleteForMeReceived".to_string(),
            Self::PinReceived {
                conv_id,
                target_timestamp,
                ..
            } => format!(
                "PinReceived(conv={}, target_ts={target_timestamp})",
                mask_phone(conv_id),
            ),
            Self::UnpinReceived {
                conv_id,
                target_timestamp,
                ..
            } => format!(
                "UnpinReceived(conv={}, target_ts={target_timestamp})",
                mask_phone(conv_id),
            ),
            Self::PollCreated { message, .. } => format!(
                "PollCreated(from={}, group={}, ts={})",
                mask_phone(&message.source),
                message.group_id.is_some(),
                message.timestamp.timestamp_millis(),
            ),
            Self::PollVoteReceived {
                conv_id,
                target_timestamp,
                voter,
                ..
            } => format!(
                "PollVoteReceived(conv={}, target_ts={target_timestamp}, voter={})",
                mask_phone(conv_id),
                mask_phone(voter),
            ),
            Self::PollTerminated {
                conv_id,
                sender,
                target_timestamp,
            } => format!(
                "PollTerminated(conv={}, sender={}, target_ts={target_timestamp})",
                mask_phone(conv_id),
                mask_phone(sender),
            ),
            Self::SystemMessage { conv_id, body, .. } => format!(
                "SystemMessage(conv={}, body={})",
                mask_phone(conv_id),
                mask_body(body),
            ),
            Self::ExpirationTimerChanged {
                conv_id, seconds, ..
            } => format!(
                "ExpirationTimerChanged(conv={}, seconds={seconds})",
                mask_phone(conv_id),
            ),
            Self::ReadSyncReceived { read_messages } => {
                format!("ReadSyncReceived(count={})", read_messages.len(),)
            }
            Self::FileFetched { result, .. } => {
                let result = match result {
                    FetchedFile::Here { .. } => "here",
                    FetchedFile::Failed => "failed",
                    FetchedFile::Gone => "gone",
                    FetchedFile::Damaged => "damaged",
                };
                format!("FileFetched({result})")
            }
            Self::ContactList(contacts) => format!("ContactList(count={})", contacts.len()),
            Self::OwnProfile { token, .. } => format!("OwnProfile(token={token})"),
            Self::ProfileNames(names) => format!("ProfileNames(count={})", names.len()),
            Self::GroupList(groups) => format!("GroupList(count={})", groups.len()),
            Self::IdentityList(ids) => format!("IdentityList(count={})", ids.len()),
            Self::KeysChanged { people, groups, .. } => format!(
                "KeysChanged(people={}, groups={})",
                people.len(),
                groups.len()
            ),
            Self::EngineVersion(version) => format!("EngineVersion({version})"),
            Self::UserStatusList(statuses) => {
                format!("UserStatusList(count={})", statuses.len())
            }
            Self::Error(e) => format!("Error({e})"),
            Self::Notice(text) => format!("Notice({text})"),
            Self::SyncComplete => "SyncComplete".to_string(),
            Self::ContactsSynced => "ContactsSynced".to_string(),
            Self::GroupsSynced => "GroupsSynced".to_string(),
            Self::BlockList(report) => format!("BlockList(count={})", report.blocked_count()),
            Self::BlocksSynced => "BlocksSynced".to_string(),
            Self::Disconnected => "Disconnected".to_string(),
        }
    }
}

/// A message from Signal
// Serde: journaled by the native receive path (#642 U11, KTD-2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalMessage {
    pub source: String,
    pub source_name: Option<String>,
    pub source_uuid: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub body: Option<String>,
    pub attachments: Vec<Attachment>,
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub is_outgoing: bool,
    /// For outgoing 1:1 messages (sync), the recipient number
    pub destination: Option<String>,
    /// Body range mentions from signal-cli (for resolving U+FFFC placeholders)
    pub mentions: Vec<Mention>,
    /// Text style ranges from signal-cli (bold, italic, etc.)
    pub text_styles: Vec<TextStyle>,
    /// Quoted reply context: (timestamp_ms, author_phone, body)
    pub quote: Option<(i64, String, String)>,
    /// Disappearing message timer (seconds, 0 = no expiration)
    pub expires_in_seconds: i64,
    /// Link previews attached to this message
    pub previews: Vec<LinkPreview>,
    /// The sticker, if signal-cli has yet to download its pack: that starts
    /// with the first sticker from it (#931).
    #[serde(skip)]
    pub missing_sticker: Option<Sticker>,
}

/// A sticker of a pack that signal-cli keeps on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sticker {
    pub pack_id: String,
    pub id: i64,
    pub emoji: Option<String>,
}

impl Sticker {
    /// Shown while its picture isn't there.
    pub fn placeholder(&self) -> String {
        match &self.emoji {
            Some(emoji) => format!("[Sticker: {emoji}]"),
            None => "[Sticker]".to_string(),
        }
    }

    /// The name of its picture.
    pub fn name(&self) -> String {
        match &self.emoji {
            Some(emoji) => format!("sticker {emoji}"),
            None => "sticker".to_string(),
        }
    }
}

impl SignalMessage {
    /// The event for this message: a poll if it carries one, whose question
    /// then is its text.
    pub fn into_event(mut self, poll_data: Option<PollData>) -> SignalEvent {
        let Some(poll_data) = poll_data else {
            return SignalEvent::MessageReceived(self);
        };
        self.body = Some(poll_data.message_body());
        // Offsets into the text just replaced.
        self.mentions.clear();
        self.text_styles.clear();
        SignalEvent::PollCreated {
            message: self,
            poll_data,
        }
    }
}

impl Default for SignalMessage {
    /// Empty-but-valid message. Used by tests via struct-update syntax:
    /// `SignalMessage { body: Some("hi".into()), source: "+1".into(), ..Default::default() }`.
    /// Production parsers fill every field explicitly via `parse_common_message_fields`.
    fn default() -> Self {
        Self {
            source: String::new(),
            source_name: None,
            source_uuid: None,
            timestamp: DateTime::<Utc>::from_timestamp(0, 0).unwrap_or_default(),
            body: None,
            attachments: Vec::new(),
            group_id: None,
            group_name: None,
            is_outgoing: false,
            destination: None,
            mentions: Vec::new(),
            text_styles: Vec::new(),
            quote: None,
            expires_in_seconds: 0,
            previews: Vec::new(),
            missing_sticker: None,
        }
    }
}

/// Link preview metadata attached to a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image_path: Option<String>,
    /// True only when siggy itself copied `image_path` into the download
    /// dir while parsing this message (see `Attachment::created_by_siggy`).
    /// Only such a file may later be deleted with the message (#787).
    /// Parse-time only: never written to or read from the DB's
    /// `link_preview` JSON (provenance lives in `attachment_files`).
    #[serde(skip)]
    pub image_created_by_siggy: bool,
}

/// An attachment on a message
// Serde: journaled by the native receive path (#642 U11, KTD-2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    #[allow(dead_code)]
    pub id: String,
    pub content_type: String,
    pub filename: Option<String>,
    pub local_path: Option<String>,
    /// True only when siggy copied the file to `local_path` (in the
    /// download dir) while parsing THIS message. False when an existing
    /// file was reused, when the copy failed and `local_path` points at the
    /// source, or when there is no file. Provenance for #787: only files
    /// siggy created for a message are deleted with it, so a sender cannot
    /// aim a deletion at a file that was already there.
    /// Journaled, so that a replay knows it too. Entries from before #1058
    /// don't have it, and then the file stays.
    #[serde(default)]
    pub created_by_siggy: bool,
    /// How the native engine finds the file while it isn't here (#1058).
    #[serde(default)]
    pub missing: Option<FileRef>,
}

/// Which file of which message in presage's store (#1058). Only that store
/// has the keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// The ACI of the account that sent the envelope: ours, for what we sent
    /// from another device.
    pub sender: String,
    /// The envelope's.
    pub timestamp_ms: i64,
    /// Among all attachments of the message, shown or not.
    pub position: usize,
}

/// A row of the table `missing_files`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingFile {
    pub message_rowid: i64,
    pub file: FileRef,
}

/// What came of trying to fetch a [`MissingFile`].
#[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchedFile {
    /// Complete, as a temporary file of siggy's in the download directory.
    Here {
        temp: std::path::PathBuf,
        /// What to save it as, sanitized.
        name: String,
        id: String,
        content_type: String,
    },
    /// Not this time: the network, the server or this computer.
    Failed,
    /// Nobody has it any more.
    Gone,
    Damaged,
}

/// JSON-RPC request to signal-cli
#[derive(Debug, Serialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    pub method: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

/// JSON-RPC response from signal-cli
#[derive(Debug, Deserialize)]
pub struct JsonRpcResponse {
    #[allow(dead_code)]
    pub jsonrpc: String,
    pub id: Option<String>,
    pub result: Option<serde_json::Value>,
    pub error: Option<JsonRpcError>,
    pub method: Option<String>,
    pub params: Option<serde_json::Value>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    /// A send that reached nobody has its `response` here.
    #[serde(default)]
    pub data: Option<serde_json::Value>,
}

/// Why a message didn't reach someone (signal-cli's
/// `JsonSendMessageResult.Type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendProblem {
    /// Their safety number changed and has to be trusted first.
    Identity,
    /// siggy can't tell whether they are verified, so it holds the message
    /// (#1012).
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    Unknown,
    RateLimit,
    /// Signal asks for a captcha.
    Captcha,
    Network,
    Unregistered,
    Other,
}

/// Someone a message didn't reach. `person` is their number, else uuid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undelivered {
    pub person: Option<String>,
    pub problem: SendProblem,
}

/// Why a send failed, as far as the engine says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendFailure {
    pub error: Option<String>,
    pub undelivered: Vec<Undelivered>,
}

/// A body range mention from signal-cli's bodyRanges array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub start: usize,  // UTF-16 offset in body
    pub length: usize, // Always 1 (U+FFFC)
    pub uuid: String,  // ACI UUID of mentioned user
}

/// A text style range from signal-cli's textStyles/bodyRanges array.
// Serde: journaled by the native receive path (#642 U11, KTD-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextStyle {
    pub start: usize,  // UTF-16 offset in body
    pub length: usize, // UTF-16 length
    pub style: StyleType,
}

/// Type of text styling applied to a range.
// Serde: journaled by the native receive path (#642 U11, KTD-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StyleType {
    Bold,
    Italic,
    Strikethrough,
    Monospace,
    Spoiler,
}

impl StyleType {
    /// The style name signal-cli uses in `textStyle` range strings
    /// ("start:length:STYLE"), the inverse of `parse_text_styles`.
    pub fn wire_name(self) -> &'static str {
        match self {
            StyleType::Bold => "BOLD",
            StyleType::Italic => "ITALIC",
            StyleType::Strikethrough => "STRIKETHROUGH",
            StyleType::Monospace => "MONOSPACE",
            StyleType::Spoiler => "SPOILER",
        }
    }
}

/// A contact from the contact list. Every entry makes its person a known
/// contact (their 1:1 is never a message request), so backends emit only
/// real contacts here (#887).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    /// E.164 phone number. `None` for username-only contacts
    /// (phone-number-privacy users) — those carry a uuid instead (#612).
    pub number: Option<String>,
    /// Display name: the contact-assigned name (nickname, else contact
    /// name), else, on signal-cli, the profile name of a contact the user
    /// shares their profile with.
    pub name: Option<String>,
    pub uuid: Option<String>,
    /// Signal username with discriminator (e.g. `alice.42`), without `@` (#612).
    pub username: Option<String>,
    /// The chat's disappearing-message timer in seconds, 0 when off. `None`
    /// if the list doesn't say.
    pub expiration_timer: Option<i64>,
}

impl Contact {
    /// Stable conversation/map key for this contact: phone number when
    /// present, else the ACI uuid. `None` only for malformed entries.
    pub fn key(&self) -> Option<&str> {
        self.number.as_deref().or(self.uuid.as_deref())
    }
}

/// What the engine says about who is blocked (#895). `None` for a kind of
/// chat the report is not about.
#[derive(Debug, Clone, Default)]
pub struct BlockReport {
    pub people: Option<Vec<ListedChat>>,
    pub groups: Option<Vec<ListedChat>>,
    /// When signal-cli was asked for the list. It answers in any order, so
    /// the list may be from before a block that was answered since.
    pub asked_at: Option<Instant>,
}

/// One person or group in a [`BlockReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedChat {
    /// Every id the engine has for them: a person's number and uuid.
    pub ids: Vec<String>,
    /// `None` if the engine doesn't say.
    pub blocked: Option<bool>,
}

impl BlockReport {
    pub fn blocked_count(&self) -> usize {
        let listed = self.people.iter().chain(&self.groups).flatten();
        listed.filter(|chat| chat.blocked == Some(true)).count()
    }
}

/// A Signal profile name for someone who is not a synced contact (U16 PR
/// D, #643): group members and message-request senders. Display-only: it
/// names the conversation and the sender's rows, but unlike a contact
/// name it never makes the person a known contact, so a request stays a
/// request. Only the native backend produces these. signal-cli names such
/// people in `sourceName`, which lands in the same display-only
/// `profile_names` map (#887).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileNameEntry {
    /// Conversation/map key in KTD-6 form: E.164 when known, else the ACI.
    pub id: String,
    /// The ACI uuid, for mention resolution.
    pub uuid: String,
    pub name: String,
}

/// One entry of a getUserStatus response (#612). `recipient` echoes the
/// queried identifier (for usernames, without the `u:` prefix); `uuid` is
/// present only when the account is registered.
#[derive(Debug, Clone)]
pub struct UserStatus {
    pub recipient: String,
    pub username: Option<String>,
    pub uuid: Option<String>,
    pub registered: bool,
}

/// Group info from signal-cli
#[derive(Debug, Clone)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// Phone numbers of group members
    pub members: Vec<String>,
    /// (phone, uuid) pairs for members where UUID is known
    pub member_uuids: Vec<(String, String)>,
    /// The group's disappearing-message timer in seconds, 0 when off. `None`
    /// if the list doesn't say, or was asked for before the timer changed.
    pub expiration_timer: Option<i64>,
    /// Whether we are in it. signal-cli also lists groups we have left.
    pub is_member: bool,
}
