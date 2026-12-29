//! Outgoing `DataMessage` construction (#643 U15).
//!
//! Pure: no store, no network. The adapter hands the engine a [`RichBody`]
//! in siggy's own vocabulary (conversation keys, the composer's UTF-16
//! offsets); the engine resolves the keys to ACIs against the store and
//! uploads any preview image, then [`resolve_rich`] and [`data_message`]
//! assemble the wire message. Edits (U15 PR 3) reuse the same builder for
//! `EditMessage.data_message` ([`edit_message`]). Reactions and remote
//! deletes build their own bodiless DataMessages ([`reaction_message`],
//! [`delete_message`]), and so do pins, votes and the ends of polls
//! ([`action_message`]) and new polls ([`poll_message`], #999); group sends of
//! any kind add the group context with
//! [`with_group_context`]. U16 adds the non-DataMessage bodies: typing
//! indicators ([`typing_message`]) and read receipts ([`read_receipt`];
//! delivery receipts are presage's own since #777). presage persists
//! outgoing receipts in its own thread store (siggy never reads it);
//! typing it skips. U16 PR B adds the
//! 1:1 timer change ([`expiration_timer_update`]) and the thread-timer
//! stamp edits need ([`with_thread_timer`]). U16 PR C adds the one
//! hand-built sync message, the message-request response for our own
//! devices ([`message_request_response`]).
//!
//! Offset semantics match the signal-cli adapter exactly: the composer
//! already substitutes U+FFFC for each mention and measures every range in
//! UTF-16 code units (`handlers::input::prepare_wire_text`), which is also
//! the unit `BodyRange` uses, so offsets pass through unchanged.

use std::path::Path;

use presage::libsignal_service::content::DataMessage;
use presage::libsignal_service::prelude::Uuid;
use presage::libsignal_service::proto;
use presage::libsignal_service::protocol::Aci;
use presage::libsignal_service::zkgroup::GroupMasterKeyBytes;

use crate::debug_log;
use crate::signal::types::{LinkPreview, SignalEvent, StyleType};

/// A quoted reply target, as the composer names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteRef {
    /// Wire timestamp of the quoted message (its Signal id).
    pub timestamp_ms: i64,
    /// Conversation key of the quoted author: E.164 or ACI uuid.
    pub author: String,
    pub body: String,
}

/// The rich parts of an outgoing message, before identity resolution.
#[derive(Debug, Clone, Default)]
pub struct RichBody {
    /// (UTF-16 offset of the U+FFFC placeholder, conversation key of the
    /// mentioned peer).
    pub mentions: Vec<(usize, String)>,
    /// UTF-16 (start, length, style) ranges.
    pub text_styles: Vec<(usize, usize, StyleType)>,
    pub quote: Option<QuoteRef>,
    /// Sender-generated link preview (#267).
    pub preview: Option<LinkPreview>,
}

impl RichBody {
    /// Gather the `SendRequest` fields. A quote needs all three parts, the
    /// same rule the signal-cli adapter applies.
    pub fn from_request(
        mentions: Vec<(usize, String)>,
        text_styles: Vec<(usize, usize, StyleType)>,
        preview: Option<LinkPreview>,
        quote: (Option<i64>, Option<String>, Option<String>),
    ) -> Self {
        let quote = match quote {
            (Some(timestamp_ms), Some(author), Some(body)) => Some(QuoteRef {
                timestamp_ms,
                author,
                body,
            }),
            _ => None,
        };
        Self {
            mentions,
            text_styles,
            quote,
            preview,
        }
    }

    /// Conversation keys that need an ACI, deduplicated, in first-seen
    /// order: mention targets, then the quote author.
    pub fn identity_keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = Vec::new();
        let mentioned = self.mentions.iter().map(|(_, key)| key.as_str());
        let quoted = self.quote.iter().map(|q| q.author.as_str());
        for key in mentioned.chain(quoted) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    /// Local file to upload as the preview thumbnail, when there is one.
    pub fn preview_image(&self) -> Option<&Path> {
        self.preview
            .as_ref()
            .and_then(|p| p.image_path.as_deref())
            .filter(|p| !p.is_empty())
            .map(Path::new)
    }
}

/// signal-cli's mention length: one U+FFFC placeholder (`"start:1:uuid"`).
const MENTION_LEN: u32 = 1;

fn wire_style(style: StyleType) -> proto::body_range::Style {
    use proto::body_range::Style;
    match style {
        StyleType::Bold => Style::Bold,
        StyleType::Italic => Style::Italic,
        StyleType::Strikethrough => Style::Strikethrough,
        StyleType::Monospace => Style::Monospace,
        StyleType::Spoiler => Style::Spoiler,
    }
}

/// The ACI string form the receive side reads back (`mention_aci`,
/// `author_aci`): the bare lowercase hyphenated uuid.
fn aci_string(uuid: Uuid) -> String {
    Aci::from(uuid).service_id_string()
}

fn log_unresolved(what: &str, key: &str) {
    debug_log::logf(format_args!(
        "native send: {what} dropped, no ACI for {}",
        debug_log::mask_phone(key)
    ));
}

/// The resolved wire fields a [`RichBody`] contributes to a `DataMessage`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WireRich {
    pub body_ranges: Vec<proto::BodyRange>,
    pub quote: Option<proto::data_message::Quote>,
    pub preview: Vec<proto::Preview>,
}

/// Resolve a [`RichBody`] to wire fields. `aci_for` maps a conversation key
/// to an ACI; a key it cannot map drops only its own mention range or the
/// quote, never the message. `preview_image` is the already-uploaded
/// thumbnail pointer, if any.
pub fn resolve_rich(
    rich: &RichBody,
    aci_for: impl Fn(&str) -> Option<Uuid>,
    preview_image: Option<proto::AttachmentPointer>,
) -> WireRich {
    use proto::body_range::AssociatedValue;

    let mentions = rich.mentions.iter().filter_map(|(start, key)| {
        let Some(aci) = aci_for(key) else {
            log_unresolved("mention", key);
            return None;
        };
        Some(proto::BodyRange {
            start: Some(u32::try_from(*start).ok()?),
            length: Some(MENTION_LEN),
            associated_value: Some(AssociatedValue::MentionAci(aci_string(aci))),
        })
    });
    let styles = rich.text_styles.iter().filter_map(|(start, len, style)| {
        Some(proto::BodyRange {
            start: Some(u32::try_from(*start).ok()?),
            length: Some(u32::try_from(*len).ok()?),
            associated_value: Some(AssociatedValue::Style(wire_style(*style) as i32)),
        })
    });
    let body_ranges = mentions.chain(styles).collect();

    let quote = rich.quote.as_ref().and_then(|q| {
        let Some(aci) = aci_for(&q.author) else {
            log_unresolved("quote", &q.author);
            return None;
        };
        Some(proto::data_message::Quote {
            id: Some(u64::try_from(q.timestamp_ms).ok()?),
            author_aci: Some(aci_string(aci)),
            text: Some(q.body.clone()),
            r#type: Some(proto::data_message::quote::Type::Normal as i32),
            ..Default::default()
        })
    });

    let preview = rich
        .preview
        .iter()
        .map(|p| proto::Preview {
            url: Some(p.url.clone()),
            title: p.title.clone(),
            description: p.description.clone(),
            image: preview_image.clone(),
            date: None,
        })
        .collect();

    WireRich {
        body_ranges,
        quote,
        preview,
    }
}

/// A plain (1:1) outgoing `DataMessage`; group sends add their `group_v2`
/// context on top (`send::group_data_message`).
pub fn data_message(
    body: String,
    timestamp_ms: u64,
    attachments: Vec<proto::AttachmentPointer>,
    rich: WireRich,
) -> DataMessage {
    DataMessage {
        body: Some(body),
        timestamp: Some(timestamp_ms),
        attachments,
        body_ranges: rich.body_ranges,
        quote: rich.quote,
        preview: rich.preview,
        ..Default::default()
    }
}

/// An outgoing reaction (U15 PR 2): `emoji` on (or, with `remove`, off)
/// the message `target_author_aci` sent at `target_sent_timestamp`. The
/// reaction rides its own DataMessage stamped with the send's wire
/// timestamp; it has no body.
pub fn reaction_message(
    emoji: &str,
    remove: bool,
    target_author_aci: Uuid,
    target_sent_timestamp: u64,
    timestamp_ms: u64,
) -> DataMessage {
    DataMessage {
        timestamp: Some(timestamp_ms),
        reaction: Some(proto::data_message::Reaction {
            emoji: Some(emoji.to_string()),
            remove: Some(remove),
            target_author_aci: Some(aci_string(target_author_aci)),
            target_sent_timestamp: Some(target_sent_timestamp),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// An edit of the revision sent at `target_sent_timestamp` (U15 PR 3):
/// the message itself, or its latest edit, as Signal Desktop does (#915).
/// `data_message` is the replacement body from
/// [`data_message`] (wire-stamped, rich fields resolved); for groups the
/// caller applies [`with_group_context`] to it first, because Signal
/// clients read `group_v2` from inside the edit's data message.
pub fn edit_message(target_sent_timestamp: u64, data_message: DataMessage) -> proto::EditMessage {
    proto::EditMessage {
        target_sent_timestamp: Some(target_sent_timestamp),
        data_message: Some(data_message),
    }
}

/// A pin, an unpin, a vote or the end of a poll (#999): each names a message
/// that is already there, and shows here before it is sent. The authors are
/// conversation keys (E.164 or ACI uuid). The constructors take what the app
/// asks for and refuse what the wire has no place for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Pin {
        author: String,
        target: u64,
        /// `None` pins for good.
        seconds: Option<u32>,
    },
    Unpin {
        author: String,
        target: u64,
    },
    Vote {
        /// The poll's author, not the voter.
        author: String,
        target: u64,
        options: Vec<u32>,
        count: u32,
    },
    EndPoll {
        target: u64,
    },
}

impl Action {
    /// `seconds` below 0 pins for good, as in signal-cli's `--pin-duration`.
    pub fn pin(author: String, target: i64, seconds: i64) -> Result<Self, &'static str> {
        let seconds = match seconds {
            ..0 => None,
            _ => Some(u32::try_from(seconds).map_err(|_| "invalid duration")?),
        };
        Ok(Self::Pin {
            author,
            target: action_target(target)?,
            seconds,
        })
    }

    pub fn unpin(author: String, target: i64) -> Result<Self, &'static str> {
        Ok(Self::Unpin {
            author,
            target: action_target(target)?,
        })
    }

    /// `options` are places in the poll's list, which has `option_count` of
    /// them if siggy has the poll at hand. No options takes a vote back.
    pub fn vote(
        author: String,
        target: i64,
        options: &[i64],
        count: i64,
        option_count: Option<usize>,
    ) -> Result<Self, &'static str> {
        let place = |&option: &i64| {
            u32::try_from(option)
                .ok()
                .filter(|&place| option_count.is_none_or(|n| (place as usize) < n))
                .ok_or("the poll has no such option")
        };
        Ok(Self::Vote {
            author,
            target: action_target(target)?,
            options: options.iter().map(place).collect::<Result<_, _>>()?,
            count: u32::try_from(count).map_err(|_| "invalid vote count")?,
        })
    }

    pub fn end_poll(target: i64) -> Result<Self, &'static str> {
        Ok(Self::EndPoll {
            target: action_target(target)?,
        })
    }

    /// The conversation key that needs an ACI, if any.
    pub fn author(&self) -> Option<&str> {
        match self {
            Self::Pin { author, .. } | Self::Unpin { author, .. } | Self::Vote { author, .. } => {
                Some(author)
            }
            Self::EndPoll { .. } => None,
        }
    }

    /// The event that the same action makes when another device of ours
    /// (`account`) does it.
    pub fn on_another_device(&self, conv_id: &str, account: &str) -> SignalEvent {
        let conv_id = conv_id.to_string();
        let us = account.to_string();
        // Back from the i64 it was made of.
        let signed = |target: u64| target as i64;
        match self {
            Self::Pin {
                author,
                target,
                seconds,
            } => SignalEvent::PinReceived {
                conv_id,
                sender: us,
                sender_name: None,
                target_author: author.clone(),
                target_timestamp: signed(*target),
                duration_seconds: seconds.map_or(-1, i64::from),
            },
            Self::Unpin { author, target } => SignalEvent::UnpinReceived {
                conv_id,
                sender: us,
                sender_name: None,
                target_author: author.clone(),
                target_timestamp: signed(*target),
            },
            Self::Vote {
                target,
                options,
                count,
                ..
            } => SignalEvent::PollVoteReceived {
                conv_id,
                target_timestamp: signed(*target),
                voter: us,
                voter_name: None,
                option_indexes: options.iter().copied().map(i64::from).collect(),
                vote_count: i64::from(*count),
            },
            Self::EndPoll { target } => SignalEvent::PollTerminated {
                conv_id,
                sender: us,
                target_timestamp: signed(*target),
            },
        }
    }
}

/// The timestamp that names the message something is done to. The receiving
/// side drops one without it (`receive::target_timestamp`).
fn action_target(timestamp: i64) -> Result<u64, &'static str> {
    u64::try_from(timestamp)
        .ok()
        .filter(|&ts| ts > 0)
        .ok_or("invalid target message")
}

/// What a client must know to show polls: `ProtocolVersion.POLLS` in the
/// pinned SignalService.proto. Pins have no version there, so they set none.
/// presage puts 0 on every 1:1 DataMessage (`Manager::send_message`), so only
/// groups get this.
const POLLS_VERSION: u32 = proto::data_message::ProtocolVersion::Polls as u32;

/// The message that carries `action`, with the fields signal-cli fills
/// (`ManagerImpl.sendPinMessage`, `sendUnpinMessage`, `sendPollVoteMessage`,
/// `sendPollTerminateMessage`). `aci_for` maps a conversation key to an ACI;
/// without one for the author there is no message. The author has only a
/// binary field on the wire.
pub fn action_message(
    action: &Action,
    aci_for: impl Fn(&str) -> Option<Uuid>,
    timestamp_ms: u64,
) -> Result<DataMessage, &'static str> {
    use proto::data_message::pin_message::PinDuration;
    use proto::data_message::{PinMessage, PollTerminate, PollVote, UnpinMessage};

    let aci = |author: &str| {
        aci_for(author)
            .map(|aci| Some(aci.as_bytes().to_vec()))
            .ok_or("no Signal identity for the message's author")
    };
    let mut message = DataMessage {
        timestamp: Some(timestamp_ms),
        ..Default::default()
    };
    match action {
        Action::Pin {
            author,
            target,
            seconds,
        } => {
            message.pin_message = Some(PinMessage {
                target_author_aci_binary: aci(author)?,
                target_sent_timestamp: Some(*target),
                pin_duration: Some(match seconds {
                    Some(seconds) => PinDuration::PinDurationSeconds(*seconds),
                    None => PinDuration::PinDurationForever(true),
                }),
            });
        }
        Action::Unpin { author, target } => {
            message.unpin_message = Some(UnpinMessage {
                target_author_aci_binary: aci(author)?,
                target_sent_timestamp: Some(*target),
            });
        }
        Action::Vote {
            author,
            target,
            options,
            count,
        } => {
            message.required_protocol_version = Some(POLLS_VERSION);
            message.poll_vote = Some(PollVote {
                target_author_aci_binary: aci(author)?,
                target_sent_timestamp: Some(*target),
                option_indexes: options.clone(),
                vote_count: Some(*count),
            });
        }
        Action::EndPoll { target } => {
            message.required_protocol_version = Some(POLLS_VERSION);
            message.poll_terminate = Some(PollTerminate {
                target_sent_timestamp: Some(*target),
            });
        }
    }
    Ok(message)
}

/// A new poll, as `/poll` makes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Poll {
    pub question: String,
    pub options: Vec<String>,
    pub allow_multiple: bool,
}

impl Poll {
    /// signal-cli's limits, in its words (`SendPollCreateCommand`). Java
    /// counts in UTF-16 units.
    pub fn check(&self) -> Result<(), String> {
        const MAX_QUESTION: usize = 200;
        const MAX_OPTION: usize = 100;
        const MAX_OPTIONS: usize = 10;
        let length = |text: &str| text.encode_utf16().count();
        if self.question.trim().is_empty() {
            return Err("Poll question must not be empty".to_string());
        }
        if length(&self.question) > MAX_QUESTION {
            return Err(format!(
                "Poll question exceeds the maximum length of {MAX_QUESTION} characters"
            ));
        }
        if self.options.len() < 2 {
            return Err("Poll needs at least two options".to_string());
        }
        if self.options.len() > MAX_OPTIONS {
            return Err(format!("Poll cannot have more than {MAX_OPTIONS} options"));
        }
        for option in &self.options {
            if option.is_empty() {
                return Err("Poll options must not be empty".to_string());
            }
            if length(option) > MAX_OPTION {
                return Err(format!(
                    "Poll option \"{option}\" exceeds the maximum length of {MAX_OPTION} characters"
                ));
            }
        }
        Ok(())
    }
}

/// A new poll of ours (`ManagerImpl.sendPollCreateMessage`). It has no body.
pub fn poll_message(poll: Poll, timestamp_ms: u64) -> DataMessage {
    DataMessage {
        timestamp: Some(timestamp_ms),
        required_protocol_version: Some(POLLS_VERSION),
        poll_create: Some(proto::data_message::PollCreate {
            question: Some(poll.question),
            allow_multiple: Some(poll.allow_multiple),
            options: poll.options,
        }),
        ..Default::default()
    }
}

/// A remote delete ("delete for everyone") of the message sent at
/// `target_sent_timestamp`, stamped with the send's wire timestamp.
pub fn delete_message(target_sent_timestamp: u64, timestamp_ms: u64) -> DataMessage {
    DataMessage {
        timestamp: Some(timestamp_ms),
        delete: Some(proto::data_message::Delete {
            target_sent_timestamp: Some(target_sent_timestamp),
        }),
        ..Default::default()
    }
}

/// A typing indicator (U16): STARTED, or STOPPED with `stop`. 1:1 sends
/// carry no `group_id`; group sends carry the 32-byte group IDENTIFIER
/// ([`group_identifier`]), never the master key. It is a bare
/// `TypingMessage`, not a DataMessage, so it takes no `group_v2` context
/// and presage neither stamps a timer on it nor stores it.
pub fn typing_message(
    stop: bool,
    timestamp_ms: u64,
    group_id: Option<Vec<u8>>,
) -> proto::TypingMessage {
    use proto::typing_message::Action;
    let action = if stop {
        Action::Stopped
    } else {
        Action::Started
    };
    proto::TypingMessage {
        timestamp: Some(timestamp_ms),
        action: Some(action as i32),
        group_id,
    }
}

/// siggy's base64 group conversation id → the 32-byte group identifier
/// typing messages carry (the reverse of `receive::derive_group_id`'s
/// encoding step; the receive side's typing mapping reads it back the same
/// way). `None` for anything that is not base64 of exactly 32 bytes.
pub fn group_identifier(group_id: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(group_id)
        .ok()?;
    (bytes.len() == 32).then_some(bytes)
}

/// A read receipt (U16) for the messages a peer sent at `timestamps`.
/// Receipts go 1:1 to the message's author, also for group messages.
/// Read receipts only: presage sends delivery receipts itself since #777,
/// so siggy has no way to build one (it would go out twice). Note:
/// presage's `send_message` persists outgoing `ReceiptMessage`s in its own
/// thread store (`save_message`); siggy never reads that table, so the
/// only cost is slow store growth.
pub fn read_receipt(timestamps: Vec<u64>) -> proto::ReceiptMessage {
    proto::ReceiptMessage {
        r#type: Some(proto::receipt_message::Type::Read as i32),
        timestamp: timestamps,
    }
}

/// A 1:1 disappearing-timer change (U16): the EXPIRATION_TIMER_UPDATE flag
/// plus the new timer, stamped with the send's wire timestamp. Off is an
/// explicit `Some(0)`: presage reads `None` as "fill in the thread's stored
/// timer". The version is left to presage, which sends stored + 1 for any
/// explicit timer (`restore_thread_timer`) and writes the new pair back to
/// the peer's `Contact` row. Groups cannot use this: a v2 group's timer
/// changes only through a GroupChange (group admin).
pub fn expiration_timer_update(seconds: u32, timestamp_ms: u64) -> DataMessage {
    DataMessage {
        flags: Some(proto::data_message::Flags::ExpirationTimerUpdate as u32),
        expire_timer: Some(seconds),
        timestamp: Some(timestamp_ms),
        ..Default::default()
    }
}

/// Stamp an edit's replacement body with the thread's stored timer
/// `(seconds, version)` (U16). presage stamps bare DataMessages itself but
/// not the one inside an EditMessage, so without this an edit in a
/// disappearing chat would not disappear. The version is the STORED one,
/// not + 1, so receivers do not read the edit as a timer change. No
/// running timer (0, or no stored row) leaves both fields unset.
pub fn with_thread_timer(message: DataMessage, stored: Option<(u32, u32)>) -> DataMessage {
    match stored {
        Some((seconds, version)) if seconds > 0 => DataMessage {
            expire_timer: Some(seconds),
            expire_timer_version: Some(version),
            ..message
        },
        _ => message,
    }
}

/// The thread a message-request response answers (U16 PR C).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestThread {
    /// A 1:1 thread, by the peer's ACI.
    Aci(Uuid),
    /// A group thread, by its 32-byte group identifier.
    Group(Vec<u8>),
}

/// A message-request response for our own devices (U16 PR C): a
/// SyncMessage carrying only the response and `padding`. Mirrors
/// libsignal-service's `send_message_request_response`, which presage
/// leaves unreachable: a 1:1 thread is named by ACI in both the legacy
/// string and the 16-byte binary form, a group by its identifier. Sent to
/// our own ACI, so the phone applies the same accept or delete.
pub fn message_request_response(
    thread: &RequestThread,
    kind: proto::sync_message::message_request_response::Type,
    padding: Vec<u8>,
) -> proto::SyncMessage {
    let (thread_aci, thread_aci_binary, group_id) = match thread {
        RequestThread::Aci(aci) => (Some(aci.to_string()), Some(aci.as_bytes().to_vec()), None),
        RequestThread::Group(identifier) => (None, None, Some(identifier.clone())),
    };
    proto::SyncMessage {
        content: Some(proto::sync_message::Content::MessageRequestResponse(
            proto::sync_message::MessageRequestResponse {
                thread_aci,
                thread_aci_binary,
                group_id,
                r#type: Some(kind as i32),
            },
        )),
        padding: Some(padding),
        ..Default::default()
    }
}

/// A read sync for our own devices (#861): one `Read` per message read
/// here, naming its author by ACI in both the legacy string and the
/// 16-byte binary form (as [`message_request_response`] names a thread;
/// libsignal-service's `Read::parse_sender_aci` reads either), plus
/// `padding`. Sent to our own ACI, so the phone marks the same messages
/// read. signal-cli builds the same message from each read receipt it
/// sends (`SyncHelper.sendSyncReceiptMessage`).
pub fn read_sync(reads: &[(Uuid, u64)], padding: Vec<u8>) -> proto::SyncMessage {
    proto::SyncMessage {
        read: reads
            .iter()
            .map(|(aci, ts)| proto::sync_message::Read {
                sender_aci: Some(aci.to_string()),
                timestamp: Some(*ts),
                sender_aci_binary: Some(aci.as_bytes().to_vec()),
            })
            .collect(),
        padding: Some(padding),
        ..Default::default()
    }
}

/// Random sync padding, 1..=512 bytes like `SyncMessage::with_padding`
/// (whose rand version siggy does not depend on). Length-hiding only; the
/// bytes come from v4 uuids, which use the OS CSPRNG.
pub fn sync_padding() -> Vec<u8> {
    let seed = uuid::Uuid::new_v4().as_u128();
    let len = 1 + (seed % 512) as usize;
    let mut padding = Vec::with_capacity(len + 16);
    while padding.len() < len {
        padding.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    padding.truncate(len);
    padding
}

/// Layer a group's `group_v2` context over any outgoing DataMessage.
/// presage fans group sends out to members as-is, so without this the
/// members' clients file the message (reaction, delete, or an edit's inner
/// data message) under a 1:1 thread.
pub fn with_group_context(
    message: DataMessage,
    master_key: &GroupMasterKeyBytes,
    revision: u32,
) -> DataMessage {
    DataMessage {
        group_v2: Some(proto::GroupContextV2 {
            master_key: Some(master_key.to_vec()),
            revision: Some(revision),
            ..Default::default()
        }),
        ..message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::native::receive::{IdentityResolver, map_received};
    use crate::db::Database;
    use crate::signal::types::{SignalEvent, SignalMessage};
    use chrono::DateTime;
    use presage::libsignal_service::content::{Content, ContentBody, Metadata};
    use presage::libsignal_service::protocol::{Aci, ServiceId};
    use presage::model::messages::Received;
    use proto::body_range::{AssociatedValue, Style};

    const ALICE_NUMBER: &str = "+15551234567";
    const ALICE_ACI: &str = "abcdef12-3456-7890-abcd-ef1234567890";
    const BOB_NUMBER: &str = "+15559876543";
    const BOB_ACI: &str = "0f0f0f0f-1111-2222-3333-444444444444";
    /// The account's own identity, as the U2 fixtures spell it.
    const OWN_ACI: &str = "99999999-8888-7777-6666-555555555555";
    const ACCOUNT: &str = "+15550000000";
    const TS: u64 = 1_700_000_000_000;

    /// The store as the engine would see it: Bob's number is known, nobody
    /// else's.
    fn aci_for(key: &str) -> Option<Uuid> {
        match key {
            BOB_NUMBER => Some(BOB_ACI.parse().unwrap()),
            ALICE_NUMBER => Some(ALICE_ACI.parse().unwrap()),
            other => other.parse().ok(),
        }
    }

    fn mention(start: u32, aci: &str) -> proto::BodyRange {
        proto::BodyRange {
            start: Some(start),
            length: Some(1),
            associated_value: Some(AssociatedValue::MentionAci(aci.to_string())),
        }
    }

    fn style(start: u32, length: u32, style: Style) -> proto::BodyRange {
        proto::BodyRange {
            start: Some(start),
            length: Some(length),
            associated_value: Some(AssociatedValue::Style(style as i32)),
        }
    }

    fn utf16_at(body: &str, offset: usize) -> Option<u16> {
        body.encode_utf16().nth(offset)
    }

    // --- RichBody gathering ---

    #[test]
    fn from_request_keeps_every_rich_field() {
        let preview = LinkPreview {
            url: "https://example.com".into(),
            title: Some("Example".into()),
            description: None,
            image_path: None,
            image_created_by_siggy: false,
        };
        let rich = RichBody::from_request(
            vec![(4, BOB_ACI.to_string())],
            vec![(0, 3, StyleType::Bold)],
            Some(preview),
            (Some(42), Some(BOB_NUMBER.into()), Some("orig".into())),
        );
        assert_eq!(rich.mentions, vec![(4, BOB_ACI.to_string())]);
        assert_eq!(rich.text_styles, vec![(0, 3, StyleType::Bold)]);
        assert_eq!(
            rich.preview.map(|p| p.url).as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            rich.quote,
            Some(QuoteRef {
                timestamp_ms: 42,
                author: BOB_NUMBER.into(),
                body: "orig".into(),
            })
        );
    }

    #[test]
    fn from_request_needs_all_three_quote_parts() {
        let rich =
            RichBody::from_request(vec![], vec![], None, (Some(42), None, Some("orig".into())));
        assert!(rich.quote.is_none(), "same rule as the signal-cli adapter");
    }

    #[test]
    fn identity_keys_dedup_mentions_then_quote_author() {
        let rich = RichBody {
            mentions: vec![
                (0, BOB_ACI.into()),
                (2, ALICE_NUMBER.into()),
                (4, BOB_ACI.into()),
            ],
            quote: Some(QuoteRef {
                timestamp_ms: 1,
                author: ALICE_NUMBER.into(),
                body: String::new(),
            }),
            ..Default::default()
        };
        assert_eq!(rich.identity_keys(), vec![BOB_ACI, ALICE_NUMBER]);
    }

    #[test]
    fn preview_image_is_the_local_thumbnail_path() {
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com".into(),
                title: None,
                description: None,
                image_path: Some("/dl/thumb.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        assert_eq!(rich.preview_image(), Some(Path::new("/dl/thumb.jpg")));
        assert_eq!(RichBody::default().preview_image(), None);
    }

    // --- builder: mentions ---

    #[test]
    fn ascii_mention_carries_offset_and_aci() {
        let body = "hey \u{FFFC} there";
        let rich = RichBody {
            mentions: vec![(4, BOB_ACI.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(wire.body_ranges, vec![mention(4, BOB_ACI)]);
        assert_eq!(utf16_at(body, 4), Some(0xFFFC));
    }

    /// Emoji and other non-BMP chars are two UTF-16 units but four UTF-8
    /// bytes: the range must count UTF-16 units, or Signal clients put the
    /// mention on the wrong character.
    #[test]
    fn mention_after_non_bmp_chars_keeps_utf16_offset() {
        let body = "👋🏽 é \u{FFFC}!";
        let utf16_offset = body.encode_utf16().position(|u| u == 0xFFFC).unwrap();
        let byte_offset = body.find('\u{FFFC}').unwrap();
        assert_ne!(
            utf16_offset, byte_offset,
            "fixture must tell the units apart"
        );

        let rich = RichBody {
            mentions: vec![(utf16_offset, BOB_ACI.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(
            wire.body_ranges,
            vec![mention(utf16_offset as u32, BOB_ACI)]
        );
        let dm = data_message(body.to_string(), TS, vec![], wire);
        let start = dm.body_ranges[0].start.unwrap() as usize;
        assert_eq!(utf16_at(dm.body.as_deref().unwrap(), start), Some(0xFFFC));
    }

    #[test]
    fn e164_mention_key_resolves_through_the_store() {
        let rich = RichBody {
            mentions: vec![(0, BOB_NUMBER.into())],
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, None);
        assert_eq!(wire.body_ranges, vec![mention(0, BOB_ACI)]);
    }

    // --- builder: styles ---

    #[test]
    fn every_style_type_maps_to_its_body_range_style() {
        let cases = [
            (StyleType::Bold, Style::Bold),
            (StyleType::Italic, Style::Italic),
            (StyleType::Strikethrough, Style::Strikethrough),
            (StyleType::Monospace, Style::Monospace),
            (StyleType::Spoiler, Style::Spoiler),
        ];
        for (siggy, wire_style) in cases {
            let rich = RichBody {
                text_styles: vec![(3, 5, siggy)],
                ..Default::default()
            };
            let wire = resolve_rich(&rich, aci_for, None);
            assert_eq!(wire.body_ranges, vec![style(3, 5, wire_style)], "{siggy:?}");
        }
    }

    #[test]
    fn mentions_and_styles_share_body_ranges() {
        let rich = RichBody {
            mentions: vec![(6, BOB_ACI.into())],
            text_styles: vec![(0, 5, StyleType::Bold)],
            ..Default::default()
        };
        let dm = data_message(
            "hello \u{FFFC}".into(),
            TS,
            vec![],
            resolve_rich(&rich, aci_for, None),
        );
        assert_eq!(
            dm.body_ranges,
            vec![mention(6, BOB_ACI), style(0, 5, Style::Bold)]
        );
        assert_eq!(dm.body.as_deref(), Some("hello \u{FFFC}"));
        assert_eq!(dm.timestamp, Some(TS));
    }

    // --- builder: quote ---

    #[test]
    fn quote_carries_id_author_aci_and_text() {
        let rich = RichBody {
            quote: Some(QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: BOB_NUMBER.into(),
                body: "original text".into(),
            }),
            ..Default::default()
        };
        let quote = resolve_rich(&rich, aci_for, None)
            .quote
            .expect("quote resolved");
        assert_eq!(quote.id, Some(1_699_999_990_000));
        assert_eq!(quote.author_aci.as_deref(), Some(BOB_ACI));
        assert_eq!(quote.text.as_deref(), Some("original text"));
        assert_eq!(
            quote.r#type,
            Some(proto::data_message::quote::Type::Normal as i32)
        );
    }

    // --- builder: preview ---

    #[test]
    fn preview_carries_url_title_description_and_image() {
        let pointer = proto::AttachmentPointer {
            content_type: Some("image/jpeg".into()),
            ..Default::default()
        };
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com/article".into(),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image_path: Some("/dl/thumb.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        let wire = resolve_rich(&rich, aci_for, Some(pointer.clone()));
        assert_eq!(
            wire.preview,
            vec![proto::Preview {
                url: Some("https://example.com/article".into()),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image: Some(pointer),
                date: None,
            }]
        );
    }

    #[test]
    fn preview_without_image_keeps_its_text_fields() {
        let rich = RichBody {
            preview: Some(LinkPreview {
                url: "https://example.com".into(),
                title: Some("Example".into()),
                description: None,
                image_path: Some("/dl/upload-failed.jpg".into()),
                image_created_by_siggy: false,
            }),
            ..Default::default()
        };
        let preview = resolve_rich(&rich, aci_for, None).preview;
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].url.as_deref(), Some("https://example.com"));
        assert_eq!(preview[0].title.as_deref(), Some("Example"));
        assert!(preview[0].image.is_none());
    }

    // --- builder: unresolvable identities ---

    #[test]
    fn unresolvable_mention_and_quote_author_drop_alone() {
        let body = "\u{FFFC} and \u{FFFC} bold";
        let rich = RichBody {
            mentions: vec![(0, "+15550000404".into()), (6, BOB_ACI.into())],
            text_styles: vec![(8, 4, StyleType::Bold)],
            quote: Some(QuoteRef {
                timestamp_ms: 7,
                author: "+15550000404".into(),
                body: "lost".into(),
            }),
            ..Default::default()
        };
        let dm = data_message(body.into(), TS, vec![], resolve_rich(&rich, aci_for, None));
        assert_eq!(dm.body.as_deref(), Some(body), "text survives untouched");
        assert_eq!(
            dm.body_ranges,
            vec![mention(6, BOB_ACI), style(8, 4, Style::Bold)],
            "only the unresolvable mention is dropped"
        );
        assert!(
            dm.quote.is_none(),
            "unresolvable quote author drops the quote"
        );
    }

    #[test]
    fn plain_body_builds_a_plain_data_message() {
        let dm = data_message("hi".into(), TS, vec![], WireRich::default());
        assert_eq!(dm.body.as_deref(), Some("hi"));
        assert!(dm.body_ranges.is_empty());
        assert!(dm.quote.is_none());
        assert!(dm.preview.is_empty());
    }

    // --- round trip: send builder -> native receive == signal-cli parse ---

    /// The receive-side resolver as production seeds it: synced contacts
    /// plus the account's own ACI → own number (supervisor's
    /// `seed_own_identity`).
    struct Contacts;

    impl IdentityResolver for Contacts {
        fn number_for_aci(&self, aci: &str) -> Option<String> {
            match aci {
                ALICE_ACI => Some(ALICE_NUMBER.into()),
                BOB_ACI => Some(BOB_NUMBER.into()),
                OWN_ACI => Some(ACCOUNT.into()),
                _ => None,
            }
        }
        fn name_for_aci(&self, aci: &str) -> Option<String> {
            (aci == ALICE_ACI).then(|| "Alice".to_string())
        }
    }

    fn uuid(s: &str) -> Uuid {
        s.parse().unwrap()
    }

    /// Wrap a content body as if `sender_aci`'s device sent it to us, and
    /// run it through the native receive mapping.
    fn receive_from(sender_aci: &str, body: ContentBody, ts: u64) -> Vec<SignalEvent> {
        let metadata = Metadata {
            sender: ServiceId::from(Aci::from(uuid(sender_aci))),
            destination: Aci::from(uuid(OWN_ACI)).into(),
            sender_device: 1u32.try_into().unwrap(),
            pni_verified: None,
            client_timestamp: DateTime::from_timestamp_millis(ts as i64).unwrap(),
            server_timestamp: DateTime::from_timestamp_millis(ts as i64).unwrap(),
            needs_receipt: false,
            unidentified_sender: false,
            was_plaintext: false,
            server_guid: None,
        };
        let content = Content::from_body(body, metadata);
        map_received(&Received::Content(Box::new(content)), OWN_ACI, &Contacts)
    }

    /// What Alice's device sends us, built by the native send builder.
    fn native_message(body: &str, rich: &RichBody) -> SignalMessage {
        let dm = data_message(body.into(), TS, vec![], resolve_rich(rich, aci_for, None));
        let events = receive_from(ALICE_ACI, ContentBody::DataMessage(dm), TS);
        match events.into_iter().next() {
            Some(SignalEvent::MessageReceived(m)) => m,
            other => panic!("expected MessageReceived, got {other:?}"),
        }
    }

    /// The same message as signal-cli renders it (U2 golden frame shape:
    /// quote author by number, mentions by uuid, textStyles, previews).
    fn signal_cli_message() -> SignalMessage {
        let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000000000,"dataMessage":{"timestamp":1700000000000,"message":"👋 hey \uFFFC, look at this","expiresInSeconds":0,"viewOnce":false,"mentions":[{"name":"+15559876543","number":"+15559876543","uuid":"0f0f0f0f-1111-2222-3333-444444444444","start":7,"length":1}],"textStyles":[{"style":"BOLD","start":10,"length":4},{"style":"SPOILER","start":18,"length":4}],"quote":{"id":1699999990000,"author":"+15559876543","authorNumber":"+15559876543","authorUuid":"0f0f0f0f-1111-2222-3333-444444444444","text":"original text"},"previews":[{"url":"https://example.com/article","title":"Example Article","description":"An interesting article"}]}},"account":"+15550000000","subscription":0}}"#;
        let resp: crate::signal::types::JsonRpcResponse = serde_json::from_str(frame).unwrap();
        match crate::signal::parse::parse_signal_event(&resp, Path::new("/nonexistent")) {
            Some(SignalEvent::MessageReceived(m)) => m,
            other => panic!("expected MessageReceived, got {other:?}"),
        }
    }

    /// UTF-16: the emoji is two units, so the mention sits at 7 (byte 9),
    /// "look" at 10..14 and "this" at 18..22.
    const ROUND_TRIP_BODY: &str = "👋 hey \u{FFFC}, look at this";

    fn round_trip_rich() -> RichBody {
        RichBody {
            // The quote author arrives as an E.164 key (reply to a peer
            // keyed by number), the mention as the ACI the composer holds.
            mentions: vec![(7, BOB_ACI.into())],
            text_styles: vec![(10, 4, StyleType::Bold), (18, 4, StyleType::Spoiler)],
            quote: Some(QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: BOB_NUMBER.into(),
                body: "original text".into(),
            }),
            preview: Some(LinkPreview {
                url: "https://example.com/article".into(),
                title: Some("Example Article".into()),
                description: Some("An interesting article".into()),
                image_path: None,
                image_created_by_siggy: false,
            }),
        }
    }

    type Rendered = (
        Option<String>,
        Vec<(usize, usize, String)>,
        Vec<(usize, usize, StyleType)>,
        Option<(i64, String, String)>,
        Vec<(String, Option<String>, Option<String>)>,
    );

    fn rendered(m: &SignalMessage) -> Rendered {
        (
            m.body.clone(),
            m.mentions
                .iter()
                .map(|x| (x.start, x.length, x.uuid.clone()))
                .collect(),
            m.text_styles
                .iter()
                .map(|s| (s.start, s.length, s.style))
                .collect(),
            m.quote.clone(),
            m.previews
                .iter()
                .map(|p| (p.url.clone(), p.title.clone(), p.description.clone()))
                .collect(),
        )
    }

    #[test]
    fn round_trip_matches_the_signal_cli_parse() {
        let native = native_message(ROUND_TRIP_BODY, &round_trip_rich());
        let cli = signal_cli_message();
        assert_eq!(rendered(&native), rendered(&cli));
        // And the U2 expectations themselves: quote author keyed by number.
        assert_eq!(
            native.quote,
            Some((
                1_699_999_990_000,
                BOB_NUMBER.to_string(),
                "original text".to_string()
            ))
        );
        assert_eq!(native.mentions[0].uuid, BOB_ACI);
    }

    /// Insert through the app's event path, then reload via a fresh App's
    /// `load_from_db`, the way a restart sees it. Returns (live, reloaded).
    fn reload(msg: SignalMessage) -> (crate::app::DisplayMessage, crate::app::DisplayMessage) {
        let dir = crate::test_support::test_tempdir();
        let db_path = dir.join("siggy.db");
        let config_path = dir.join("config.toml");
        let mut app = crate::app::App::new(
            ACCOUNT.into(),
            Database::open(&db_path).unwrap(),
            &config_path,
        );
        app.handle_signal_event(SignalEvent::MessageReceived(msg));
        let live = app.store.conversations[ALICE_NUMBER]
            .messages
            .last()
            .expect("message handled")
            .clone();
        drop(app);
        let mut fresh = crate::app::App::new(
            ACCOUNT.into(),
            Database::open(&db_path).unwrap(),
            &config_path,
        );
        fresh.load_from_db().unwrap();
        let reloaded = fresh.store.conversations[ALICE_NUMBER]
            .messages
            .last()
            .expect("message persisted")
            .clone();
        (live, reloaded)
    }

    fn persisted(m: &crate::app::DisplayMessage) -> String {
        format!(
            "{:?}",
            (
                &m.body,
                &m.body_raw,
                m.mentions
                    .iter()
                    .map(|x| (x.start, x.length, &x.uuid))
                    .collect::<Vec<_>>(),
                &m.mention_ranges,
                &m.style_ranges,
                m.quote
                    .as_ref()
                    .map(|q| (&q.author, &q.body, q.timestamp_ms, &q.author_id)),
                m.preview
                    .as_ref()
                    .map(|p| (&p.url, &p.title, &p.description)),
            )
        )
    }

    #[test]
    fn round_trip_survives_db_reload_like_signal_cli() {
        let (native_live, native) = reload(native_message(ROUND_TRIP_BODY, &round_trip_rich()));
        let (cli_live, cli) = reload(signal_cli_message());
        // Live rows: styles and mention highlights render identically.
        assert_eq!(persisted(&native_live), persisted(&cli_live));
        assert_eq!(native_live.style_ranges.len(), 2, "styles rendered");
        assert_eq!(native_live.mention_ranges.len(), 1, "mention rendered");
        // After a restart, styles come back exactly as they rendered live
        // (#852), identically for both engines.
        assert_eq!(persisted(&native), persisted(&cli));
        assert_eq!(native.style_ranges, native_live.style_ranges);
        assert_eq!(cli.style_ranges, cli_live.style_ranges);
        assert!(native.quote.is_some(), "quote persisted");
        assert_eq!(native.mentions.len(), 1, "mention persisted");
        assert!(native.preview.is_some(), "preview persisted");
    }

    // --- reactions (U15 PR 2): builder ---

    const MY_MSG_TS: u64 = 1_700_000_020_000;
    const BOB_MSG_TS: u64 = 1_700_000_010_000;

    #[test]
    fn reaction_message_carries_emoji_target_and_wire_timestamp() {
        let dm = reaction_message("👍", false, uuid(BOB_ACI), BOB_MSG_TS, TS);
        let reaction = dm.reaction.as_ref().expect("reaction set");
        assert_eq!(reaction.emoji.as_deref(), Some("👍"));
        assert_eq!(reaction.remove, Some(false));
        assert_eq!(reaction.target_author_aci.as_deref(), Some(BOB_ACI));
        assert_eq!(reaction.target_sent_timestamp, Some(BOB_MSG_TS));
        assert_eq!(dm.timestamp, Some(TS), "stamped with the send's wire ts");
        assert!(dm.body.is_none(), "a reaction carries no body");
        assert!(dm.group_v2.is_none());
    }

    #[test]
    fn unreact_sets_the_remove_flag_and_keeps_the_emoji() {
        // Signal clients name the emoji being removed; receivers match on
        // (sender, target), so the emoji must still be present.
        let dm = reaction_message("❤️", true, uuid(BOB_ACI), BOB_MSG_TS, TS);
        let reaction = dm.reaction.expect("reaction set");
        assert_eq!(reaction.remove, Some(true));
        assert_eq!(reaction.emoji.as_deref(), Some("❤️"));
    }

    #[test]
    fn reaction_to_own_message_targets_own_aci() {
        let dm = reaction_message("👍", false, uuid(OWN_ACI), MY_MSG_TS, TS);
        assert_eq!(
            dm.reaction.and_then(|r| r.target_author_aci).as_deref(),
            Some(OWN_ACI)
        );
    }

    #[test]
    fn group_reaction_carries_group_context() {
        let mk: GroupMasterKeyBytes = [3u8; 32];
        let dm = with_group_context(
            reaction_message("👍", false, uuid(BOB_ACI), BOB_MSG_TS, TS),
            &mk,
            9,
        );
        let ctx = dm.group_v2.as_ref().expect("group_v2 set");
        assert_eq!(ctx.master_key.as_deref(), Some(&mk[..]));
        assert_eq!(ctx.revision, Some(9));
        let reaction = dm.reaction.expect("reaction survives the group layer");
        assert_eq!(reaction.target_author_aci.as_deref(), Some(BOB_ACI));
        assert_eq!(dm.timestamp, Some(TS));
    }

    // --- reactions: round trip vs the U2 signal-cli fixtures ---

    /// U2 `golden_reaction_incoming`: Alice reacts 👍 to the account's own
    /// message.
    const CLI_ALICE_REACTS: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000050000,"dataMessage":{"timestamp":1700000050000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15550000000","targetAuthorNumber":"+15550000000","targetAuthorUuid":"99999999-8888-7777-6666-555555555555","targetSentTimestamp":1700000020000,"isRemove":false}}},"account":"+15550000000","subscription":0}}"#;
    /// The same frame with `isRemove: true` (Alice takes it back).
    const CLI_ALICE_UNREACTS: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000052000,"dataMessage":{"timestamp":1700000052000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15550000000","targetAuthorNumber":"+15550000000","targetAuthorUuid":"99999999-8888-7777-6666-555555555555","targetSentTimestamp":1700000020000,"isRemove":true}}},"account":"+15550000000","subscription":0}}"#;
    /// U2 `golden_reaction_sent_sync`: the account reacts ❤️ to Bob's
    /// message from another of its devices - exactly the transcript a
    /// native reaction send produces on the account's other devices.
    const CLI_OWN_REACTS: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000051000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000051000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"❤️","targetAuthor":"+15559876543","targetSentTimestamp":1700000010000,"isRemove":false}}}},"account":"+15550000000","subscription":0}}"#;
    const CLI_OWN_UNREACTS: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000053000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000053000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"❤️","targetAuthor":"+15559876543","targetSentTimestamp":1700000010000,"isRemove":true}}}},"account":"+15550000000","subscription":0}}"#;

    fn parse_cli(frame: &str) -> SignalEvent {
        let resp: crate::signal::types::JsonRpcResponse = serde_json::from_str(frame).unwrap();
        crate::signal::parse::parse_signal_event(&resp, Path::new("/nonexistent"))
            .expect("frame produces an event")
    }

    fn only(events: Vec<SignalEvent>) -> SignalEvent {
        let mut events = events.into_iter();
        let event = events.next().expect("one event");
        assert!(events.next().is_none(), "exactly one event");
        event
    }

    /// Alice's device sending a reaction the native builder made.
    fn native_alice_reaction(remove: bool, ts: u64) -> SignalEvent {
        let dm = reaction_message("👍", remove, uuid(OWN_ACI), MY_MSG_TS, ts);
        only(receive_from(ALICE_ACI, ContentBody::DataMessage(dm), ts))
    }

    /// The sync transcript of the account's own native reaction send.
    fn native_own_reaction(remove: bool, ts: u64) -> SignalEvent {
        let sync = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(BOB_ACI.to_string()),
            timestamp: Some(ts),
            message: Some(reaction_message(
                "❤️",
                remove,
                uuid(BOB_ACI),
                BOB_MSG_TS,
                ts,
            )),
            ..Default::default()
        });
        only(receive_from(
            OWN_ACI,
            ContentBody::SynchronizeMessage(sync),
            ts,
        ))
    }

    /// One engine's view: an app on a file DB, seeded with the target
    /// message, fed reaction/edit/delete events through the production
    /// event path.
    struct World {
        app: crate::app::App,
        db_path: std::path::PathBuf,
        config_path: std::path::PathBuf,
    }

    type ReactionRows = Vec<(i64, String, String, String)>;

    impl World {
        fn new(seed: SignalMessage) -> Self {
            let dir = crate::test_support::test_tempdir();
            let db_path = dir.join("siggy.db");
            let config_path = dir.join("config.toml");
            let mut app = crate::app::App::new(
                ACCOUNT.into(),
                Database::open(&db_path).unwrap(),
                &config_path,
            );
            app.handle_signal_event(SignalEvent::MessageReceived(seed));
            Self {
                app,
                db_path,
                config_path,
            }
        }

        fn apply(&mut self, event: SignalEvent) {
            self.app.handle_signal_event(event);
        }

        fn db_rows(&self, conv: &str) -> ReactionRows {
            let mut rows = self.app.db.load_reactions(conv).unwrap();
            rows.sort();
            rows
        }

        fn reactions_on(app: &crate::app::App, conv: &str, ts: u64) -> Vec<(String, String)> {
            app.store.conversations[conv]
                .messages
                .iter()
                .find(|m| m.timestamp_ms == ts as i64)
                .expect("target message present")
                .reactions
                .iter()
                .map(|r| (r.emoji.clone(), r.sender.clone()))
                .collect()
        }

        fn live(&self, conv: &str, ts: u64) -> Vec<(String, String)> {
            Self::reactions_on(&self.app, conv, ts)
        }

        /// What a restart shows: a fresh App's `load_from_db` on the same
        /// file.
        fn reloaded(&self, conv: &str, ts: u64) -> Vec<(String, String)> {
            let mut fresh = crate::app::App::new(
                ACCOUNT.into(),
                Database::open(&self.db_path).unwrap(),
                &self.config_path,
            );
            fresh.load_from_db().unwrap();
            Self::reactions_on(&fresh, conv, ts)
        }

        fn snapshot(&self, conv: &str, ts: u64) -> String {
            format!(
                "{:?}",
                (
                    self.db_rows(conv),
                    self.live(conv, ts),
                    self.reloaded(conv, ts)
                )
            )
        }
    }

    fn my_message_to_alice() -> SignalMessage {
        SignalMessage {
            source: ACCOUNT.into(),
            source_uuid: Some(OWN_ACI.into()),
            timestamp: DateTime::from_timestamp_millis(MY_MSG_TS as i64).unwrap(),
            body: Some("my message".into()),
            is_outgoing: true,
            destination: Some(ALICE_NUMBER.into()),
            ..Default::default()
        }
    }

    fn bobs_message() -> SignalMessage {
        SignalMessage {
            source: BOB_NUMBER.into(),
            source_uuid: Some(BOB_ACI.into()),
            timestamp: DateTime::from_timestamp_millis(BOB_MSG_TS as i64).unwrap(),
            body: Some("bob's message".into()),
            ..Default::default()
        }
    }

    /// Reacting to the account's OWN message (the common case): the target
    /// author must come back as the account number, the U2 expectation,
    /// or the reaction never attaches to the outgoing message.
    #[test]
    fn reaction_to_own_message_round_trips_like_signal_cli() {
        let mut native = World::new(my_message_to_alice());
        let mut cli = World::new(my_message_to_alice());

        let native_event = native_alice_reaction(false, 1_700_000_050_000);
        let cli_event = parse_cli(CLI_ALICE_REACTS);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);
        assert_eq!(
            native.snapshot(ALICE_NUMBER, MY_MSG_TS),
            cli.snapshot(ALICE_NUMBER, MY_MSG_TS)
        );
        assert_eq!(
            native.db_rows(ALICE_NUMBER),
            vec![(
                MY_MSG_TS as i64,
                ACCOUNT.to_string(),
                "👍".to_string(),
                ALICE_NUMBER.to_string()
            )],
            "U2: target author is the account number"
        );
        assert_eq!(native.live(ALICE_NUMBER, MY_MSG_TS).len(), 1);
        assert_eq!(native.reloaded(ALICE_NUMBER, MY_MSG_TS).len(), 1);

        let native_event = native_alice_reaction(true, 1_700_000_052_000);
        let cli_event = parse_cli(CLI_ALICE_UNREACTS);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);
        assert_eq!(
            native.snapshot(ALICE_NUMBER, MY_MSG_TS),
            cli.snapshot(ALICE_NUMBER, MY_MSG_TS)
        );
        assert!(native.db_rows(ALICE_NUMBER).is_empty());
        assert!(native.live(ALICE_NUMBER, MY_MSG_TS).is_empty());
        assert!(native.reloaded(ALICE_NUMBER, MY_MSG_TS).is_empty());
    }

    /// The account's own reaction as its other devices see the native
    /// send's sync transcript, against U2 `golden_reaction_sent_sync`.
    #[test]
    fn own_reaction_sync_round_trips_like_signal_cli() {
        let mut native = World::new(bobs_message());
        let mut cli = World::new(bobs_message());

        let native_event = native_own_reaction(false, 1_700_000_051_000);
        let cli_event = parse_cli(CLI_OWN_REACTS);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);
        assert_eq!(
            native.snapshot(BOB_NUMBER, BOB_MSG_TS),
            cli.snapshot(BOB_NUMBER, BOB_MSG_TS)
        );
        // Our own reaction is stored under the same sender key a reaction
        // sent from this device uses (#854), not the account number.
        assert_eq!(
            native.db_rows(BOB_NUMBER),
            vec![(
                BOB_MSG_TS as i64,
                BOB_NUMBER.to_string(),
                "❤️".to_string(),
                crate::conversation_store::OUTGOING_SENDER.to_string()
            )]
        );
        assert_eq!(native.reloaded(BOB_NUMBER, BOB_MSG_TS).len(), 1);

        let native_event = native_own_reaction(true, 1_700_000_053_000);
        let cli_event = parse_cli(CLI_OWN_UNREACTS);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);
        assert_eq!(
            native.snapshot(BOB_NUMBER, BOB_MSG_TS),
            cli.snapshot(BOB_NUMBER, BOB_MSG_TS)
        );
        assert!(native.db_rows(BOB_NUMBER).is_empty());
        assert!(native.reloaded(BOB_NUMBER, BOB_MSG_TS).is_empty());
    }

    // --- edits and remote deletes (U15 PR 3): builders ---

    const ALICE_MSG_TS: u64 = 1_700_000_010_000;

    #[test]
    fn edit_message_wraps_target_and_the_rich_replacement_body() {
        let rich = RichBody {
            mentions: vec![(4, BOB_ACI.into())],
            text_styles: vec![(0, 3, StyleType::Bold)],
            quote: Some(QuoteRef {
                timestamp_ms: 1_699_999_990_000,
                author: BOB_NUMBER.into(),
                body: "original text".into(),
            }),
            ..Default::default()
        };
        let inner = data_message(
            "new \u{FFFC}".into(),
            TS,
            vec![],
            resolve_rich(&rich, aci_for, None),
        );
        let edit = edit_message(MY_MSG_TS, inner.clone());
        assert_eq!(
            edit.target_sent_timestamp,
            Some(MY_MSG_TS),
            "targets the revision it was given"
        );
        let dm = edit.data_message.expect("replacement body set");
        assert_eq!(dm, inner);
        assert_eq!(dm.body.as_deref(), Some("new \u{FFFC}"));
        assert_eq!(dm.timestamp, Some(TS), "stamped with the edit's wire ts");
        assert_eq!(
            dm.body_ranges,
            vec![mention(4, BOB_ACI), style(0, 3, Style::Bold)]
        );
        assert_eq!(
            dm.quote.and_then(|q| q.author_aci).as_deref(),
            Some(BOB_ACI)
        );
    }

    /// Signal clients read the group of an edit from the edit's inner data
    /// message (and so does the native receive mapping).
    #[test]
    fn group_edit_carries_group_context_inside_its_data_message() {
        let mk: GroupMasterKeyBytes = [5u8; 32];
        let inner = with_group_context(
            data_message("fixed".into(), TS, vec![], WireRich::default()),
            &mk,
            11,
        );
        let edit = edit_message(MY_MSG_TS, inner);
        let ctx = edit
            .data_message
            .as_ref()
            .and_then(|dm| dm.group_v2.as_ref())
            .expect("group_v2 inside the edit's data message");
        assert_eq!(ctx.master_key.as_deref(), Some(&mk[..]));
        assert_eq!(ctx.revision, Some(11));
    }

    #[test]
    fn delete_message_carries_target_and_wire_timestamp() {
        let dm = delete_message(MY_MSG_TS, TS);
        assert_eq!(
            dm.delete,
            Some(proto::data_message::Delete {
                target_sent_timestamp: Some(MY_MSG_TS),
            })
        );
        assert_eq!(dm.timestamp, Some(TS));
        assert!(dm.body.is_none(), "a delete carries no body");
        assert!(dm.group_v2.is_none());
    }

    #[test]
    fn group_delete_carries_group_context() {
        let mk: GroupMasterKeyBytes = [6u8; 32];
        let dm = with_group_context(delete_message(MY_MSG_TS, TS), &mk, 2);
        assert!(dm.delete.is_some());
        assert_eq!(
            dm.group_v2.and_then(|g| g.master_key).as_deref(),
            Some(&mk[..])
        );
    }

    /// Group edits and deletes land in the group conversation on the
    /// receiving side, not in a 1:1 keyed by the sender.
    #[test]
    fn group_edit_and_delete_map_to_the_group_conversation() {
        let mk: GroupMasterKeyBytes = [5u8; 32];
        let group_id = crate::backend::native::receive::derive_group_id(&mk).unwrap();

        let inner = with_group_context(
            data_message("fixed".into(), TS, vec![], WireRich::default()),
            &mk,
            11,
        );
        let edit = edit_message(ALICE_MSG_TS, inner);
        let event = only(receive_from(ALICE_ACI, ContentBody::EditMessage(edit), TS));
        assert!(
            matches!(&event, SignalEvent::EditReceived { conv_id, .. } if *conv_id == group_id),
            "got {event:?}"
        );

        let delete = with_group_context(delete_message(ALICE_MSG_TS, TS), &mk, 11);
        let event = only(receive_from(
            ALICE_ACI,
            ContentBody::DataMessage(delete),
            TS,
        ));
        assert!(
            matches!(&event, SignalEvent::RemoteDeleteReceived { conv_id, .. } if *conv_id == group_id),
            "got {event:?}"
        );
    }

    // --- edits and remote deletes: round trip vs the U2 fixtures ---

    /// U2 `golden_edit_incoming`: Alice edits her message.
    const CLI_ALICE_EDITS: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000060000,"editMessage":{"targetSentTimestamp":1700000010000,"dataMessage":{"timestamp":1700000060000,"message":"fixed typo","expiresInSeconds":0,"viewOnce":false}}},"account":"+15550000000","subscription":0}}"#;
    /// U2 `golden_edit_sent_sync`: the account edits its own message to Bob
    /// from another device - the transcript a native edit send produces on
    /// the account's other devices.
    const CLI_OWN_EDIT_SYNC: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000061000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000061000,"expiresInSeconds":0,"viewOnce":false,"editMessage":{"targetSentTimestamp":1700000020000,"dataMessage":{"timestamp":1700000061000,"message":"edited from phone","expiresInSeconds":0,"viewOnce":false}}}}},"account":"+15550000000","subscription":0}}"#;
    /// U2 `golden_remote_delete_incoming`: Alice deletes her message.
    const CLI_ALICE_DELETES: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000070000,"dataMessage":{"timestamp":1700000070000,"expiresInSeconds":0,"viewOnce":false,"remoteDelete":{"timestamp":1700000010000}}},"account":"+15550000000","subscription":0}}"#;

    fn alices_message() -> SignalMessage {
        SignalMessage {
            source: ALICE_NUMBER.into(),
            source_name: Some("Alice".into()),
            source_uuid: Some(ALICE_ACI.into()),
            timestamp: DateTime::from_timestamp_millis(ALICE_MSG_TS as i64).unwrap(),
            body: Some("fixd typo".into()),
            ..Default::default()
        }
    }

    fn my_message_to_bob() -> SignalMessage {
        SignalMessage {
            source: ACCOUNT.into(),
            source_uuid: Some(OWN_ACI.into()),
            timestamp: DateTime::from_timestamp_millis(MY_MSG_TS as i64).unwrap(),
            body: Some("before the edit".into()),
            is_outgoing: true,
            destination: Some(BOB_NUMBER.into()),
            ..Default::default()
        }
    }

    impl World {
        fn message_state(app: &crate::app::App, conv: &str, ts: u64) -> (String, bool, bool) {
            let m = app.store.conversations[conv]
                .messages
                .iter()
                .find(|m| m.timestamp_ms == ts as i64)
                .expect("target message present");
            (m.body.clone(), m.is_edited, m.is_deleted)
        }

        /// (live, reloaded) body / edited / deleted of the target message.
        fn message_snapshot(
            &self,
            conv: &str,
            ts: u64,
        ) -> ((String, bool, bool), (String, bool, bool)) {
            let mut fresh = crate::app::App::new(
                ACCOUNT.into(),
                Database::open(&self.db_path).unwrap(),
                &self.config_path,
            );
            fresh.load_from_db().unwrap();
            (
                Self::message_state(&self.app, conv, ts),
                Self::message_state(&fresh, conv, ts),
            )
        }
    }

    /// A peer's view of our native edit: the U2 incoming-edit expectations.
    #[test]
    fn edit_round_trips_like_signal_cli() {
        let mut native = World::new(alices_message());
        let mut cli = World::new(alices_message());

        let inner = data_message(
            "fixed typo".into(),
            1_700_000_060_000,
            vec![],
            WireRich::default(),
        );
        let native_event = only(receive_from(
            ALICE_ACI,
            ContentBody::EditMessage(edit_message(ALICE_MSG_TS, inner)),
            1_700_000_060_000,
        ));
        let cli_event = parse_cli(CLI_ALICE_EDITS);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);

        let snapshot = native.message_snapshot(ALICE_NUMBER, ALICE_MSG_TS);
        assert_eq!(snapshot, cli.message_snapshot(ALICE_NUMBER, ALICE_MSG_TS));
        let expected = ("fixed typo".to_string(), true, false);
        assert_eq!(snapshot.0, expected, "live: body rewritten, marked edited");
        assert_eq!(
            snapshot.1, expected,
            "reload: body rewritten, marked edited"
        );
    }

    /// Our own device's view of a native edit (sync transcript) against U2
    /// `golden_edit_sent_sync`.
    #[test]
    fn own_edit_sync_round_trips_like_signal_cli() {
        let mut native = World::new(my_message_to_bob());
        let mut cli = World::new(my_message_to_bob());

        let ts = 1_700_000_061_000;
        let inner = data_message("edited from phone".into(), ts, vec![], WireRich::default());
        let sync = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(BOB_ACI.to_string()),
            timestamp: Some(ts),
            edit_message: Some(edit_message(MY_MSG_TS, inner)),
            ..Default::default()
        });
        let native_event = only(receive_from(
            OWN_ACI,
            ContentBody::SynchronizeMessage(sync),
            ts,
        ));
        let cli_event = parse_cli(CLI_OWN_EDIT_SYNC);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);

        let snapshot = native.message_snapshot(BOB_NUMBER, MY_MSG_TS);
        assert_eq!(snapshot, cli.message_snapshot(BOB_NUMBER, MY_MSG_TS));
        let expected = ("edited from phone".to_string(), true, false);
        assert_eq!(snapshot.0, expected);
        assert_eq!(snapshot.1, expected);
    }

    /// A peer's view of our native remote delete: the U2 incoming-delete
    /// expectations, tombstoned live and after reload.
    #[test]
    fn remote_delete_round_trips_like_signal_cli() {
        let mut native = World::new(alices_message());
        let mut cli = World::new(alices_message());

        let ts = 1_700_000_070_000;
        let native_event = only(receive_from(
            ALICE_ACI,
            ContentBody::DataMessage(delete_message(ALICE_MSG_TS, ts)),
            ts,
        ));
        let cli_event = parse_cli(CLI_ALICE_DELETES);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);

        let snapshot = native.message_snapshot(ALICE_NUMBER, ALICE_MSG_TS);
        assert_eq!(snapshot, cli.message_snapshot(ALICE_NUMBER, ALICE_MSG_TS));
        assert!(snapshot.0.2, "live: tombstoned");
        assert!(snapshot.1.2, "reload: tombstoned");
        assert_ne!(snapshot.1.0, "fixd typo", "original body gone");
    }

    // --- U16: typing and receipts ---

    #[test]
    fn typing_message_1to1_start_and_stop() {
        use proto::typing_message::Action;
        let start = typing_message(false, TS, None);
        assert_eq!(start.timestamp, Some(TS));
        assert_eq!(start.action, Some(Action::Started as i32));
        assert_eq!(start.group_id, None);

        let stop = typing_message(true, TS + 1, None);
        assert_eq!(stop.timestamp, Some(TS + 1));
        assert_eq!(stop.action, Some(Action::Stopped as i32));
        assert_eq!(stop.group_id, None);
    }

    /// A peer's view of our 1:1 typing: siggy's own receive mapping reads
    /// START/STOP back as a typing indicator with no group.
    #[test]
    fn typing_message_round_trips_as_a_typing_indicator() {
        for (stop, typing) in [(false, true), (true, false)] {
            let event = only(receive_from(
                ALICE_ACI,
                typing_message(stop, TS, None).into(),
                TS,
            ));
            let SignalEvent::TypingIndicator {
                is_typing,
                group_id,
                ..
            } = event
            else {
                panic!("expected TypingIndicator, got {event:?}");
            };
            assert_eq!(is_typing, typing);
            assert_eq!(group_id, None);
        }
    }

    /// Group typing carries the 32-byte group IDENTIFIER (what siggy's
    /// base64 group id encodes), never the master key, and rides a bare
    /// TypingMessage: no DataMessage, so no group_v2 context.
    #[test]
    fn group_typing_carries_the_group_identifier_and_no_group_context() {
        let master_key: GroupMasterKeyBytes = [7u8; 32];
        let conv_id = crate::backend::native::receive::derive_group_id(&master_key).unwrap();
        let identifier = group_identifier(&conv_id).expect("base64 group id decodes");
        assert_eq!(identifier.len(), 32);
        assert_ne!(
            identifier,
            master_key.to_vec(),
            "identifier, not master key"
        );

        let tm = typing_message(false, TS, Some(identifier.clone()));
        assert_eq!(tm.group_id.as_deref(), Some(&identifier[..]));
        let body: ContentBody = tm.into();
        assert!(
            matches!(body, ContentBody::TypingMessage(_)),
            "typing must not be wrapped in a DataMessage: {body:?}"
        );

        // Members map it back to the same conversation.
        let event = only(receive_from(ALICE_ACI, body, TS));
        let SignalEvent::TypingIndicator { group_id, .. } = event else {
            panic!("expected TypingIndicator, got {event:?}");
        };
        assert_eq!(group_id.as_deref(), Some(conv_id.as_str()));
    }

    #[test]
    fn group_identifier_rejects_malformed_ids() {
        assert_eq!(group_identifier("not base64!"), None);
        // Valid base64, wrong length.
        assert_eq!(group_identifier("Z3JvdXBpZA=="), None);
    }

    /// The only receipt siggy builds is a read receipt: presage sends the
    /// delivery receipts (#777), and a second one from siggy would double
    /// every receipt on the sender's phone.
    #[test]
    fn the_only_receipt_siggy_builds_is_a_read_receipt() {
        use proto::receipt_message::Type;
        let read = read_receipt(vec![TS, TS + 5]);
        assert_eq!(read.r#type, Some(Type::Read as i32));
        assert_eq!(read.timestamp, vec![TS, TS + 5]);
    }

    /// A peer's view of our read receipt: the same ReceiptReceived the
    /// status ladder consumes.
    #[test]
    fn read_receipt_round_trips_as_receipt_received() {
        let rm = read_receipt(vec![TS, TS + 5]);
        let event = only(receive_from(ALICE_ACI, rm.into(), TS + 10));
        let SignalEvent::ReceiptReceived {
            receipt_type,
            timestamps,
            ..
        } = event
        else {
            panic!("expected ReceiptReceived, got {event:?}");
        };
        assert_eq!(receipt_type, crate::signal::types::ReceiptKind::Read);
        assert_eq!(timestamps, vec![TS as i64, TS as i64 + 5]);
    }

    // --- U16 PR B: disappearing-message timers ---

    #[test]
    fn expiration_timer_update_sets_flag_timer_and_wire_timestamp() {
        let dm = expiration_timer_update(3600, TS);
        assert_eq!(
            dm.flags,
            Some(proto::data_message::Flags::ExpirationTimerUpdate as u32)
        );
        assert_eq!(dm.expire_timer, Some(3600));
        assert_eq!(dm.timestamp, Some(TS), "stamped with the send's wire ts");
        assert!(dm.body.is_none(), "a timer change carries no body");
        assert!(dm.group_v2.is_none(), "1:1 only: groups need a GroupChange");
        // presage owns the version: an explicit timer makes it bump the
        // stored version by one (restore_thread_timer), marking a change.
        assert_eq!(dm.expire_timer_version, None);
    }

    /// Off is an explicit `Some(0)`, never `None`: presage reads `None` as
    /// "fill in the thread's stored timer", which would resend the old one.
    #[test]
    fn expiration_timer_off_is_an_explicit_zero() {
        let dm = expiration_timer_update(0, TS);
        assert_eq!(dm.expire_timer, Some(0));
        assert_eq!(
            dm.flags,
            Some(proto::data_message::Flags::ExpirationTimerUpdate as u32)
        );
    }

    /// Edits carry the thread timer at the STORED version (not +1, which
    /// would read as a timer change) - presage only stamps a bare
    /// DataMessage, never the one inside an EditMessage.
    #[test]
    fn edit_body_is_stamped_with_the_stored_thread_timer() {
        let inner = data_message("fixed".into(), TS, vec![], WireRich::default());
        let stamped = with_thread_timer(inner.clone(), Some((3600, 4)));
        assert_eq!(stamped.expire_timer, Some(3600));
        assert_eq!(stamped.expire_timer_version, Some(4), "stored, not +1");
        assert_eq!(stamped.flags, None, "not a timer-change message");
        assert_eq!(
            DataMessage {
                expire_timer: None,
                expire_timer_version: None,
                ..stamped
            },
            inner,
            "nothing else changes"
        );
    }

    #[test]
    fn edit_body_without_a_running_timer_is_left_unstamped() {
        let inner = data_message("fixed".into(), TS, vec![], WireRich::default());
        for stored in [Some((0, 3)), None] {
            let dm = with_thread_timer(inner.clone(), stored);
            assert_eq!(dm.expire_timer, None, "{stored:?}");
            assert_eq!(dm.expire_timer_version, None, "{stored:?}");
            assert_eq!(dm, inner, "{stored:?}");
        }
    }

    /// The stamp survives the edit wrapper and a group context, and the
    /// receiving side still reads it as an edit (not a timer change).
    #[test]
    fn stamped_group_edit_keeps_timer_inside_the_edit() {
        let mk: GroupMasterKeyBytes = [5u8; 32];
        let inner = with_group_context(
            with_thread_timer(
                data_message("fixed".into(), TS, vec![], WireRich::default()),
                Some((86_400, 2)),
            ),
            &mk,
            11,
        );
        let edit = edit_message(ALICE_MSG_TS, inner);
        let dm = edit.data_message.as_ref().unwrap();
        assert_eq!(dm.expire_timer, Some(86_400));
        assert_eq!(dm.expire_timer_version, Some(2));
        assert!(dm.group_v2.is_some());
        let event = only(receive_from(ALICE_ACI, ContentBody::EditMessage(edit), TS));
        assert!(
            matches!(event, SignalEvent::EditReceived { .. }),
            "got {event:?}"
        );
    }

    // --- timers: round trip vs the signal-cli parse ---
    //
    // U2 has no golden frame for a timer change, so these frames are built
    // in the U2 envelope shape from the signal-cli parser's own contract
    // (`isExpirationUpdate` + `expiresInSeconds`, parse::tests
    // `parse_expiration`).

    /// Alice sets the timer to one hour.
    const CLI_ALICE_TIMER_1H: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000090000,"dataMessage":{"timestamp":1700000090000,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false}},"account":"+15550000000","subscription":0}}"#;
    /// Alice turns it off.
    const CLI_ALICE_TIMER_OFF: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000091000,"dataMessage":{"timestamp":1700000091000,"expiresInSeconds":0,"isExpirationUpdate":true,"viewOnce":false}},"account":"+15550000000","subscription":0}}"#;
    /// The account sets one week on its chat with Bob from another device:
    /// the transcript a native timer send produces on our other devices.
    const CLI_OWN_TIMER_SYNC: &str = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000092000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000092000,"expiresInSeconds":604800,"isExpirationUpdate":true,"viewOnce":false}}},"account":"+15550000000","subscription":0}}"#;

    impl World {
        /// (live timer, DB timer, reloaded timer, live system rows,
        /// reloaded system rows) for one conversation.
        fn timer_snapshot(&self, conv: &str) -> String {
            let system_rows = |app: &crate::app::App| -> Vec<(i64, String)> {
                app.store.conversations[conv]
                    .messages
                    .iter()
                    .filter(|m| m.is_system)
                    .map(|m| (m.timestamp_ms, m.body.clone()))
                    .collect()
            };
            let db_timer = self
                .app
                .db
                .load_conversations(0)
                .unwrap()
                .into_iter()
                .find(|c| c.id == conv)
                .map(|c| c.expiration_timer);
            let mut fresh = crate::app::App::new(
                ACCOUNT.into(),
                Database::open(&self.db_path).unwrap(),
                &self.config_path,
            );
            fresh.load_from_db().unwrap();
            format!(
                "{:?}",
                (
                    self.app.store.conversations[conv].expiration_timer,
                    db_timer,
                    fresh.store.conversations[conv].expiration_timer,
                    system_rows(&self.app),
                    system_rows(&fresh),
                )
            )
        }
    }

    /// A peer's view of our native timer change: the same event, timer and
    /// system row (live, in the DB, after a reload) as signal-cli's parse.
    #[test]
    fn timer_update_round_trips_like_signal_cli() {
        let mut native = World::new(alices_message());
        let mut cli = World::new(alices_message());

        for (seconds, ts, frame, copy) in [
            (
                3600,
                1_700_000_090_000,
                CLI_ALICE_TIMER_1H,
                "Disappearing messages set to 1 hour",
            ),
            (
                0,
                1_700_000_091_000,
                CLI_ALICE_TIMER_OFF,
                "Disappearing messages disabled",
            ),
        ] {
            let native_event = only(receive_from(
                ALICE_ACI,
                ContentBody::DataMessage(expiration_timer_update(seconds, ts)),
                ts,
            ));
            let cli_event = parse_cli(frame);
            assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
            let SignalEvent::ExpirationTimerChanged {
                conv_id,
                seconds: got,
                body,
                timestamp_ms,
                ..
            } = &native_event
            else {
                panic!("expected ExpirationTimerChanged, got {native_event:?}");
            };
            assert_eq!(conv_id, ALICE_NUMBER);
            assert_eq!(*got, i64::from(seconds));
            assert_eq!(body, copy);
            assert_eq!(*timestamp_ms, ts as i64);

            native.apply(native_event);
            cli.apply(cli_event);
            assert_eq!(
                native.timer_snapshot(ALICE_NUMBER),
                cli.timer_snapshot(ALICE_NUMBER)
            );
            assert_eq!(
                native.app.store.conversations[ALICE_NUMBER].expiration_timer,
                i64::from(seconds)
            );
        }
        let rows = native.timer_snapshot(ALICE_NUMBER);
        assert!(
            rows.contains("set to 1 hour") && rows.contains("disabled"),
            "both system rows, live and reloaded: {rows}"
        );
    }

    /// Our other devices' view of a native timer change (sync transcript).
    #[test]
    fn own_timer_sync_round_trips_like_signal_cli() {
        let mut native = World::new(bobs_message());
        let mut cli = World::new(bobs_message());

        let ts = 1_700_000_092_000;
        let sync = proto::SyncMessage::from(proto::sync_message::Sent {
            destination_service_id: Some(BOB_ACI.to_string()),
            timestamp: Some(ts),
            message: Some(expiration_timer_update(604_800, ts)),
            ..Default::default()
        });
        let native_event = only(receive_from(
            OWN_ACI,
            ContentBody::SynchronizeMessage(sync),
            ts,
        ));
        let cli_event = parse_cli(CLI_OWN_TIMER_SYNC);
        assert_eq!(format!("{native_event:?}"), format!("{cli_event:?}"));
        native.apply(native_event);
        cli.apply(cli_event);
        assert_eq!(
            native.timer_snapshot(BOB_NUMBER),
            cli.timer_snapshot(BOB_NUMBER)
        );
        assert_eq!(
            native.app.store.conversations[BOB_NUMBER].expiration_timer,
            604_800
        );
    }

    // --- U16 PR C: message-request responses ---

    use proto::sync_message::message_request_response::Type as RequestType;

    /// The response a sync carries, if that is what it carries.
    fn response_in(
        sync: &proto::SyncMessage,
    ) -> Option<&proto::sync_message::MessageRequestResponse> {
        match &sync.content {
            Some(proto::sync_message::Content::MessageRequestResponse(mrr)) => Some(mrr),
            _ => None,
        }
    }

    /// 1:1 accept: a SyncMessage carrying only the response (and padding),
    /// naming the thread by ACI in both the legacy string and the 16-byte
    /// binary form, exactly as libsignal-service's own (unreachable)
    /// `send_message_request_response` builds it.
    #[test]
    fn accept_names_the_thread_by_aci_string_and_binary() {
        let alice = uuid(ALICE_ACI);
        let sync =
            message_request_response(&RequestThread::Aci(alice), RequestType::Accept, vec![9; 7]);
        assert_eq!(
            response_in(&sync),
            Some(&proto::sync_message::MessageRequestResponse {
                thread_aci: Some(ALICE_ACI.to_string()),
                thread_aci_binary: Some(alice.as_bytes().to_vec()),
                group_id: None,
                r#type: Some(RequestType::Accept as i32),
            })
        );
        assert_eq!(sync.padding, Some(vec![9; 7]));
        assert_eq!(
            proto::SyncMessage {
                content: None,
                padding: None,
                ..sync
            },
            proto::SyncMessage::default(),
            "nothing else rides the sync"
        );
    }

    #[test]
    fn delete_carries_the_delete_type() {
        let sync = message_request_response(
            &RequestThread::Aci(uuid(BOB_ACI)),
            RequestType::Delete,
            vec![1],
        );
        let mrr = response_in(&sync).expect("response set");
        assert_eq!(mrr.r#type, Some(RequestType::Delete as i32));
        assert_eq!(mrr.thread_aci.as_deref(), Some(BOB_ACI));
        assert_eq!(mrr.group_id, None);
    }

    /// Group branch (unreachable in siggy today: groups never become
    /// message requests): the 32-byte group identifier, no ACI.
    #[test]
    fn group_response_names_the_thread_by_group_identifier() {
        let conv_id = crate::backend::native::receive::derive_group_id(&[7u8; 32]).unwrap();
        let identifier = group_identifier(&conv_id).expect("32-byte identifier");
        let sync = message_request_response(
            &RequestThread::Group(identifier.clone()),
            RequestType::Accept,
            vec![1],
        );
        let mrr = response_in(&sync).expect("response set");
        assert_eq!(mrr.group_id, Some(identifier));
        assert_eq!(mrr.thread_aci, None);
        assert_eq!(mrr.thread_aci_binary, None);
        assert_eq!(mrr.r#type, Some(RequestType::Accept as i32));
    }

    /// Same padding shape as `SyncMessage::with_padding`: 1..=512 bytes.
    #[test]
    fn sync_padding_is_between_1_and_512_bytes() {
        for _ in 0..200 {
            let len = sync_padding().len();
            assert!((1..=512).contains(&len), "padding length {len}");
        }
    }

    // --- #861: read sync to our own devices ---

    /// One `Read` per message, naming its author by ACI in both the legacy
    /// string and the 16-byte binary form (libsignal-service's own
    /// `parse_sender_aci` reads either), plus padding and nothing else.
    #[test]
    fn read_sync_names_each_author_by_aci_string_and_binary() {
        let alice = uuid(ALICE_ACI);
        let bob = uuid(BOB_ACI);
        let sync = read_sync(&[(alice, 11), (bob, 12), (alice, 13)], vec![4; 3]);
        let read = |aci: Uuid, ts: u64| proto::sync_message::Read {
            sender_aci: Some(aci.to_string()),
            timestamp: Some(ts),
            sender_aci_binary: Some(aci.as_bytes().to_vec()),
        };
        assert_eq!(
            sync.read,
            vec![read(alice, 11), read(bob, 12), read(alice, 13)]
        );
        assert_eq!(sync.read[0].parse_sender_aci(), Some(Aci::from(alice)));
        assert_eq!(sync.padding, Some(vec![4; 3]));
        assert_eq!(
            proto::SyncMessage {
                read: vec![],
                padding: None,
                ..sync
            },
            proto::SyncMessage::default(),
            "nothing else rides the sync"
        );
    }

    /// The phone's read sync maps back to the same (sender, timestamp)
    /// pairs the app sent, so another siggy linked to the same account
    /// applies it like any phone read.
    #[test]
    fn read_sync_maps_back_to_the_pairs_it_names() {
        let sync = read_sync(&[(uuid(ALICE_ACI), ALICE_MSG_TS)], vec![1]);
        let events = receive_from(OWN_ACI, ContentBody::SynchronizeMessage(sync), TS);
        let [SignalEvent::ReadSyncReceived { read_messages }] = &events[..] else {
            panic!("expected ReadSyncReceived, got {events:?}");
        };
        assert_eq!(read_messages.len(), 1);
        assert_eq!(read_messages[0].1, ALICE_MSG_TS as i64);
    }

    /// The response reaches our other devices only (sent to our own ACI);
    /// when it echoes back to this device the receive mapping ignores it,
    /// so the double delivery (Phase A §0 quirk) is harmless here too.
    #[test]
    fn own_response_echo_maps_to_nothing() {
        let sync = message_request_response(
            &RequestThread::Aci(uuid(ALICE_ACI)),
            RequestType::Accept,
            vec![1],
        );
        assert!(receive_from(OWN_ACI, ContentBody::SynchronizeMessage(sync), TS).is_empty());
    }

    // --- #999: pins and polls ---

    /// Protobuf fields one after another, a person being their 16 bytes.
    fn wire(message: &DataMessage) -> Vec<u8> {
        use presage::libsignal_service::prelude::ProtobufMessage as _;
        message.encode_to_vec()
    }

    fn bytes(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    /// What `ManagerImpl.sendPinMessage` and its siblings hand to Signal's
    /// library: author and timestamp of the message, the options and the
    /// count of a vote, seconds or "forever" for a pin (anything below 0).
    /// 300 is `AC 02`, a day of seconds `80 A3 05`.
    #[test]
    fn actions_are_these_bytes() {
        let bob = uuid(BOB_ACI);
        let bob = bob.as_bytes().as_slice();
        let by_number = || BOB_NUMBER.to_string();
        let cases = [
            (
                Action::pin(by_number(), 300, 86_400),
                bytes(&[
                    &[0x38, 1, 0xDA, 1, 25, 0x0A, 16],
                    bob,
                    &[0x10, 0xAC, 2, 0x18, 0x80, 0xA3, 5],
                ]),
            ),
            (
                Action::pin(BOB_ACI.to_string(), 300, -1),
                bytes(&[
                    &[0x38, 1, 0xDA, 1, 23, 0x0A, 16],
                    bob,
                    &[0x10, 0xAC, 2, 0x20, 1],
                ]),
            ),
            (
                Action::pin(by_number(), 300, 0),
                bytes(&[
                    &[0x38, 1, 0xDA, 1, 23, 0x0A, 16],
                    bob,
                    &[0x10, 0xAC, 2, 0x18, 0],
                ]),
            ),
            (
                Action::unpin(by_number(), 300),
                bytes(&[&[0x38, 1, 0xE2, 1, 21, 0x0A, 16], bob, &[0x10, 0xAC, 2]]),
            ),
            (
                Action::vote(by_number(), 300, &[0, 2], 3, Some(3)),
                bytes(&[
                    &[0x38, 1, 0x60, 8, 0xD2, 1, 27, 0x0A, 16],
                    bob,
                    &[0x10, 0xAC, 2, 0x18, 0, 0x18, 2, 0x20, 3],
                ]),
            ),
            (
                Action::end_poll(300),
                bytes(&[&[0x38, 1, 0x60, 8, 0xCA, 1, 3, 0x08, 0xAC, 2]]),
            ),
        ];
        for (action, expected) in cases {
            let action = action.unwrap();
            let message = action_message(&action, aci_for, 1).unwrap();
            assert_eq!(wire(&message), expected, "{action:?}");
        }
    }

    /// As `ManagerImpl.sendPollCreateMessage`: no body.
    #[test]
    fn a_poll_is_these_bytes() {
        for allow_multiple in [true, false] {
            let poll = Poll {
                question: "Q?".into(),
                options: vec!["a".into(), "bc".into()],
                allow_multiple,
            };
            let expected = bytes(&[
                &[0x38, 1, 0x60, 8, 0xC2, 1, 13, 0x0A, 2],
                b"Q?",
                &[0x10, allow_multiple.into(), 0x1A, 1],
                b"a",
                &[0x1A, 2],
                b"bc",
            ]);
            assert_eq!(wire(&poll_message(poll, 1)), expected);
        }
    }

    #[test]
    fn an_action_without_its_author_is_no_message() {
        let unknown = || "+15559990404".to_string();
        for action in [
            Action::pin(unknown(), 300, -1),
            Action::unpin(unknown(), 300),
            Action::vote(unknown(), 300, &[0], 1, None),
        ] {
            let action = action.unwrap();
            assert_eq!(action.author(), Some("+15559990404"));
            assert!(action_message(&action, aci_for, 1).is_err(), "{action:?}");
        }
        assert_eq!(Action::end_poll(300).unwrap().author(), None);
    }

    /// An empty vote takes the vote back; signal-cli sends it too. Without
    /// the poll at hand its options can't be checked.
    #[test]
    fn a_vote_is_for_options_the_poll_has() {
        let vote = |options: &[i64], count| Action::vote("a".into(), 300, options, 1, count);
        assert!(vote(&[], Some(2)).is_ok());
        assert!(vote(&[1], Some(2)).is_ok());
        assert!(vote(&[2], Some(2)).is_err());
        assert!(vote(&[2], None).is_ok());
        assert!(vote(&[-1], None).is_err());
    }
}
