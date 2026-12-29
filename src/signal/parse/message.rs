//! Message-shaped parsers: incoming data messages, outgoing sync messages,
//! reactions (both directions), and edits. Shared body-extraction helpers
//! (`parse_common_message_fields`, `parse_data_payload_event`) live here
//! since they only run in this module's call chain.

use chrono::DateTime;

use crate::signal::types::*;

use super::envelope::{
    dropped_no_destination, dropped_no_sender, envelope_source, sent_destination,
};
use super::helpers::{
    first_str, format_expiration, parse_attachment, parse_link_previews, parse_mentions,
    parse_text_styles,
};
use super::poll::{parse_poll_create, parse_poll_terminate, parse_poll_vote};

pub(super) fn parse_data_message(
    envelope: &serde_json::Value,
    download_dir: &std::path::Path,
) -> Option<SignalEvent> {
    let data = match envelope.get("dataMessage") {
        Some(d) => d,
        None => {
            // Catch-all: envelope type we don't handle yet — surface it for diagnostics
            let keys: Vec<&str> = envelope
                .as_object()
                .map(|obj| obj.keys().map(|k| k.as_str()).collect())
                .unwrap_or_default();
            let interesting: Vec<&&str> = keys
                .iter()
                .filter(|k| {
                    !matches!(
                        **k,
                        "source"
                            | "sourceNumber"
                            | "sourceName"
                            | "sourceUuid"
                            | "sourceDevice"
                            | "timestamp"
                            | "serverReceivedTimestamp"
                            | "serverDeliveredTimestamp"
                            | "relay"
                            // siggy doesn't show stories.
                            | "storyMessage"
                    )
                })
                .collect();
            if !interesting.is_empty() {
                return Some(SignalEvent::Error(format!(
                    "unhandled envelope type: {}",
                    interesting
                        .iter()
                        .map(|k| **k)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            return None;
        }
    };

    // Reactions on incoming messages have a dedicated parser (sent-sync uses parse_reaction_sync).
    if let Some(reaction) = data.get("reaction") {
        let group_id = data
            .get("groupInfo")
            .and_then(|g| g.get("groupId"))
            .and_then(|v| v.as_str());
        return parse_reaction(envelope, reaction, group_id);
    }

    if let Some(poll_vote) = data.get("pollVote") {
        return parse_poll_vote(envelope, data, poll_vote, None);
    }
    if let Some(poll_terminate) = data.get("pollTerminate") {
        return parse_poll_terminate(envelope, data, poll_terminate, None);
    }
    // A poll is a message (#910): it takes the message path below.
    let poll_data = match data.get("pollCreate") {
        Some(poll_create) => Some(parse_poll_create(poll_create)?),
        None => None,
    };

    // Shared early-return events (pin, unpin, remoteDelete, expirationUpdate, group UPDATE).
    if poll_data.is_none()
        && let Some(handled) = parse_data_payload_event(envelope, data, None, false)
    {
        return handled;
    }

    // Decided before the body is parsed: that copies attachments to disk.
    let (source, source_name, source_uuid) = match envelope_source(envelope) {
        Some(source) => (
            source,
            envelope
                .get("sourceName")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            envelope
                .get("sourceUuid")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        ),
        // A group message from nobody is still a real message in a known
        // group (KTD-2): kept, with an empty sender, which the handler
        // shows as an unknown sender and never turns into a person.
        None if has_group_id(data) => (String::new(), None, None),
        // A 1:1 message from nobody has no conversation and nobody to reply to.
        None => return dropped_no_sender("1:1 message"),
    };
    let common = parse_common_message_fields(data, download_dir);

    let message = SignalMessage {
        source,
        source_name,
        source_uuid,
        timestamp: common.timestamp,
        body: common.body,
        attachments: common.attachments,
        group_id: common.group_id,
        group_name: common.group_name,
        is_outgoing: false,
        destination: None,
        mentions: common.mentions,
        text_styles: common.text_styles,
        quote: common.quote,
        expires_in_seconds: common.expires_in_seconds,
        previews: common.previews,
        missing_sticker: common.missing_sticker,
    };
    // It would only open an empty chat. In a group it still shows that siggy
    // doesn't know the group yet.
    if poll_data.is_none() && message.group_id.is_none() && is_empty_message(&message) {
        crate::debug_log::log("data message with nothing to show: dropped");
        return None;
    }
    Some(message_event(message, poll_data))
}

/// The event for `message`: a poll if it carries one, whose question then
/// is its text.
fn message_event(mut message: SignalMessage, poll_data: Option<PollData>) -> SignalEvent {
    let Some(poll_data) = poll_data else {
        return SignalEvent::MessageReceived(message);
    };
    message.body = Some(poll_data.message_body());
    // Offsets into the text just replaced.
    message.mentions.clear();
    message.text_styles.clear();
    SignalEvent::PollCreated { message, poll_data }
}

pub(super) fn parse_sent_sync(
    envelope: &serde_json::Value,
    sent: &serde_json::Value,
    download_dir: &std::path::Path,
) -> Option<SignalEvent> {
    // Checked once for every kind below: their last resort is the envelope's
    // source, which here is this account, so without a group or a recipient
    // the event would be filed under your own number (#485, #913).
    let destination = sent_destination(sent);
    if destination.is_none() && !has_group_id(sent) {
        return dropped_no_destination("sent 1:1 transcript");
    }

    // Reaction sync has its own parser (incoming uses parse_reaction).
    if let Some(reaction) = sent.get("reaction") {
        return parse_reaction_sync(envelope, sent, reaction, destination);
    }
    if let Some(poll_vote) = sent.get("pollVote") {
        return parse_poll_vote(envelope, sent, poll_vote, destination);
    }
    if let Some(poll_terminate) = sent.get("pollTerminate") {
        return parse_poll_terminate(envelope, sent, poll_terminate, destination);
    }
    let poll_data = match sent.get("pollCreate") {
        Some(poll_create) => Some(parse_poll_create(poll_create)?),
        None => None,
    };

    // Shared early-return events. Pass destination so conv_id falls back through
    // group_id -> destination -> sender (vs. group_id -> sender for receive).
    if poll_data.is_none()
        && let Some(handled) = parse_data_payload_event(envelope, sent, destination.clone(), true)
    {
        return handled;
    }

    // Our own transcript: it routes by group or destination, and the
    // handler records our account as its author, so it needs no source
    // (KTD-2: a source-less one is still our real message).
    let source = envelope_source(envelope).unwrap_or_default();
    let common = parse_common_message_fields(sent, download_dir);

    let message = SignalMessage {
        source,
        source_name: None,
        source_uuid: None,
        timestamp: common.timestamp,
        body: common.body,
        attachments: common.attachments,
        group_id: common.group_id,
        group_name: common.group_name,
        is_outgoing: true,
        destination,
        mentions: common.mentions,
        text_styles: common.text_styles,
        quote: common.quote,
        expires_in_seconds: common.expires_in_seconds,
        previews: common.previews,
        missing_sticker: common.missing_sticker,
    };
    Some(message_event(message, poll_data))
}

/// Whether a `dataMessage` / `sentMessage` payload names its group. The
/// same test [`parse_common_message_fields`] uses for `group_id`.
fn has_group_id(data: &serde_json::Value) -> bool {
    data.get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str())
        .is_some()
}

/// Fields extracted from the body of a `dataMessage` / `sentMessage` payload.
/// Identical between incoming and outgoing-sync; the wrapping function adds
/// variant-specific fields (source/source_name vs. destination/is_outgoing).
struct CommonMessageFields {
    body: Option<String>,
    attachments: Vec<crate::signal::types::Attachment>,
    previews: Vec<crate::signal::types::LinkPreview>,
    missing_sticker: Option<Sticker>,
    group_id: Option<String>,
    group_name: Option<String>,
    mentions: Vec<Mention>,
    text_styles: Vec<TextStyle>,
    quote: Option<(i64, String, String)>,
    expires_in_seconds: i64,
    timestamp: DateTime<chrono::Utc>,
}

/// What a message without text holds, if siggy can only name it (#922).
fn described_content(data: &serde_json::Value) -> Option<String> {
    // The sender chose it all, so it stays on one line and in its brackets.
    let clean = |text: &str| {
        let text = text.replace(['[', ']'], " ");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    if let Some(contacts) = data.get("contacts").and_then(|v| v.as_array()) {
        let described = contacts.iter().map(|contact| {
            let mut parts = vec![shared_contact_name(contact)];
            for kind in ["phone", "email"] {
                let values = contact.get(kind).and_then(|v| v.as_array());
                let values = values.into_iter().flatten();
                parts.extend(values.filter_map(|v| first_str(v, &["value"]).map(str::to_string)));
            }
            let parts: Vec<String> = parts.iter().map(|p| clean(p)).collect();
            let known: Vec<&str> = parts.iter().map(String::as_str).collect();
            match known.iter().any(|part| !part.is_empty()) {
                true => {
                    let known: Vec<_> = known.into_iter().filter(|p| !p.is_empty()).collect();
                    format!("[Contact: {}]", known.join(", "))
                }
                false => "[Contact]".to_string(),
            }
        });
        let described: Vec<String> = described.collect();
        if !described.is_empty() {
            return Some(described.join("\n"));
        }
    }
    if let Some(payment) = data.get("payment").filter(|v| !v.is_null()) {
        let note = clean(first_str(payment, &["note"]).unwrap_or_default());
        return Some(if note.is_empty() {
            "[Payment]".to_string()
        } else {
            format!("[Payment: {note}]")
        });
    }
    let unknown = unknown_content(data);
    if unknown.is_empty() {
        return None;
    }
    crate::debug_log::logf(format_args!("unsupported message: {}", unknown.join(", ")));
    Some("[Unsupported message]".to_string())
}

fn shared_contact_name(contact: &serde_json::Value) -> String {
    let name = |keys: &[&str]| {
        let name = contact.get("name");
        let parts = keys.iter().filter_map(|key| first_str(name?, &[key]));
        parts.collect::<Vec<_>>().join(" ")
    };
    let full = name(&["prefix", "given", "middle", "family", "suffix"]);
    [full, name(&["nickname"])]
        .into_iter()
        .find(|name| !name.is_empty())
        .or_else(|| first_str(contact, &["organization"]).map(str::to_string))
        .unwrap_or_default()
}

/// The keys of a data message that a newer signal-cli has added and that say
/// something. The known ones are those of `JsonDataMessage` 0.14.10, and of a
/// `JsonSyncDataMessage`, which has a destination too.
fn unknown_content(data: &serde_json::Value) -> Vec<&str> {
    const KNOWN: &[&str] = &[
        "timestamp",
        "message",
        "expiresInSeconds",
        "isExpirationUpdate",
        "viewOnce",
        "groupCallUpdate",
        "isEndSession",
        "isProfileKeyUpdate",
        "hasProfileKey",
        "reaction",
        "quote",
        "payment",
        "mentions",
        "previews",
        "attachments",
        "sticker",
        "remoteDelete",
        "contacts",
        "pollCreate",
        "pollVote",
        "pollTerminate",
        "textStyles",
        "groupInfo",
        "storyContext",
        "pinMessage",
        "unpinMessage",
        "adminDelete",
        "destination",
        "destinationNumber",
        "destinationUuid",
        "editMessage",
    ];
    // Only a structure can be content: a new flag or number describes a
    // message that has none of its own, like `isProfileKeyUpdate`.
    let says_something = |value: &serde_json::Value| match value {
        serde_json::Value::Array(items) => !items.is_empty(),
        serde_json::Value::Object(fields) => !fields.is_empty(),
        _ => false,
    };
    let fields = data.as_object().into_iter().flatten();
    fields
        .filter(|(key, value)| !KNOWN.contains(&key.as_str()) && says_something(value))
        .map(|(key, _)| key.as_str())
        .collect()
}

/// Whether there is anything to show. A new profile key or an ended session
/// also arrives as a data message (#922).
fn is_empty_message(message: &SignalMessage) -> bool {
    message.body.as_deref().unwrap_or_default().is_empty()
        && message.attachments.is_empty()
        && message.previews.is_empty()
}

fn parse_common_message_fields(
    data: &serde_json::Value,
    download_dir: &std::path::Path,
) -> CommonMessageFields {
    let timestamp_ms = data.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);
    let timestamp = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_default();

    // Stickers render as inline images when signal-cli has the pack cached
    // locally (#610); otherwise fall back to the [Sticker: emoji] placeholder.
    let sticker = data.get("sticker").filter(|v| !v.is_null());
    let sticker = sticker.map(|sticker| Sticker {
        // Nothing on disk goes by this id if it is missing.
        pack_id: first_str(sticker, &["packId"])
            .unwrap_or_default()
            .to_string(),
        id: sticker
            .get("stickerId")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1),
        emoji: first_str(sticker, &["emoji"]).map(str::to_string),
    });
    let sticker_attachment = sticker.as_ref().and_then(|sticker| {
        Some(crate::signal::types::Attachment {
            id: format!("sticker:{}:{}", sticker.pack_id, sticker.id),
            content_type: "image/webp".to_string(),
            filename: Some(sticker.name()),
            local_path: Some(super::helpers::sticker_local_path(sticker)?),
            // signal-cli's own sticker cache, never ours to delete.
            created_by_siggy: false,
        })
    });
    let mut missing_sticker = sticker.filter(|_| sticker_attachment.is_none());
    let sticker_body = missing_sticker.as_ref().map(Sticker::placeholder);

    let mut body = data
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or(sticker_body)
        .or_else(|| described_content(data));

    let group_id = data
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let group_name = data
        .get("groupInfo")
        .and_then(|g| g.get("groupName"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let mut attachments: Vec<crate::signal::types::Attachment> = data
        .get("attachments")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                // The whole of a long text, which `message` has already.
                .filter(|a| {
                    let kind = a.get("contentType").and_then(|v| v.as_str());
                    kind != Some("text/x-signal-plain") || body.is_none()
                })
                .filter_map(|a| parse_attachment(a, download_dir))
                .collect()
        })
        .unwrap_or_default();
    // A locally cached sticker joins the attachments so the existing image
    // pipeline (halfblock / native protocols) renders it (#610). Placed
    // before the view-once check so ephemeral stickers stay suppressed.
    attachments.extend(sticker_attachment);

    let mut previews = parse_link_previews(data, download_dir);

    // View-once messages: replace content with placeholder.
    if data
        .get("viewOnce")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        body = Some("[View-once message]".to_string());
        attachments = Vec::new();
        previews = Vec::new();
        missing_sticker = None;
    }

    let mentions = parse_mentions(data);
    let text_styles = parse_text_styles(data);

    // Strip U+FFFC mention placeholders from quote text.
    let quote = data.get("quote").and_then(|q| {
        let q_ts = q.get("id").and_then(|v| v.as_i64())?;
        let q_author = first_str(q, &["authorNumber", "authorUuid"])?.to_string();
        let q_body = q
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .replace('\u{FFFC}', "")
            .to_string();
        Some((q_ts, q_author, q_body))
    });
    // A reply to a story, which siggy doesn't have, looks like any other reply.
    let quote = quote.or_else(|| {
        let story = data.get("storyContext")?;
        let author = first_str(story, &["authorNumber", "authorUuid"])?;
        let sent = story.get("sentTimestamp").and_then(|v| v.as_i64())?;
        Some((sent, author.to_string(), "Story".to_string()))
    });

    let expires_in_seconds = data
        .get("expiresInSeconds")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);

    CommonMessageFields {
        body,
        attachments,
        previews,
        missing_sticker,
        group_id,
        group_name,
        mentions,
        text_styles,
        quote,
        expires_in_seconds,
        timestamp,
    }
}

/// Match the shared early-return event types from a `dataMessage` /
/// `sentMessage` payload: pinMessage, unpinMessage, remoteDelete,
/// adminDelete, isExpirationUpdate, and group UPDATE-without-body.
///
/// `destination` is the precomputed `sent_destination` for the sync path
/// (or `None` for the receive path). It is inserted into the conv_id
/// fallback chain between `group_id` and `sender`, matching the pre-refactor
/// behaviour of parse_sent_sync.
///
/// `is_outgoing` is true on the sync path (our own sent transcript). It
/// cannot be read off `destination`: a group transcript has none (#892).
///
/// `None`: the payload is none of these kinds, so the caller parses it as
/// a message. `Some(None)`: it is one of them and was dropped (no sender
/// to attribute it to, or no group to update), so the caller must stop
/// too rather than turn it into an empty message.
fn parse_data_payload_event(
    envelope: &serde_json::Value,
    data: &serde_json::Value,
    destination: Option<String>,
    is_outgoing: bool,
) -> Option<Option<SignalEvent>> {
    let group_id = data
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str());

    let resolve_conv_id = |sender: &str| -> String {
        group_id
            .map(|g| g.to_string())
            .or_else(|| destination.clone())
            .unwrap_or_else(|| sender.to_string())
    };
    // Pin, unpin and delete record who did them, so none survives an
    // envelope that names nobody, group or not.
    let sender = envelope_source(envelope);

    if let Some(pin) = data.get("pinMessage") {
        let target_author = pin
            .get("targetAuthor")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let target_timestamp = pin
            .get("targetSentTimestamp")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let Some(sender) = sender else {
            return Some(dropped_no_sender("pin"));
        };
        let sender_name = envelope
            .get("sourceName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        return Some(Some(SignalEvent::PinReceived {
            conv_id: resolve_conv_id(&sender),
            sender,
            sender_name,
            target_author,
            target_timestamp,
            duration_seconds: pin
                .get("pinDurationSeconds")
                .and_then(|v| v.as_i64())
                .unwrap_or(-1),
        }));
    }

    if let Some(unpin) = data.get("unpinMessage") {
        let target_author = unpin
            .get("targetAuthor")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let target_timestamp = unpin
            .get("targetSentTimestamp")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let Some(sender) = sender else {
            return Some(dropped_no_sender("unpin"));
        };
        let sender_name = envelope
            .get("sourceName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        return Some(Some(SignalEvent::UnpinReceived {
            conv_id: resolve_conv_id(&sender),
            sender,
            sender_name,
            target_author,
            target_timestamp,
        }));
    }

    if let Some(remote_delete) = data.get("remoteDelete") {
        let target_timestamp = remote_delete.get("timestamp").and_then(|v| v.as_i64())?;
        let Some(sender) = sender else {
            return Some(dropped_no_sender("remote delete"));
        };
        return Some(Some(SignalEvent::RemoteDeleteReceived {
            conv_id: resolve_conv_id(&sender),
            sender,
            target_timestamp,
        }));
    }

    // A group admin removed a member's message. signal-cli has checked that
    // the sender is an admin, so the delete counts as the author's own (#921).
    if let Some(admin_delete) = data.get("adminDelete") {
        // signal-cli before 0.14.9 writes only `targetSentTimestamp`.
        let target_timestamp = ["targetTimestamp", "targetSentTimestamp"]
            .iter()
            .find_map(|key| admin_delete.get(key).and_then(|v| v.as_i64()))?;
        if sender.is_none() {
            return Some(dropped_no_sender("admin delete"));
        }
        // Only groups have admins, and only the named author's message goes.
        let (Some(conv_id), Some(author)) = (
            group_id,
            first_str(admin_delete, &["targetAuthorNumber", "targetAuthorUuid"]),
        ) else {
            crate::debug_log::logf(format_args!(
                "admin delete with no group or author: dropped"
            ));
            return Some(None);
        };
        return Some(Some(SignalEvent::RemoteDeleteReceived {
            conv_id: conv_id.to_string(),
            sender: author.to_string(),
            target_timestamp,
        }));
    }

    if data
        .get("isExpirationUpdate")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        // A timer change names no author: a group or our own transcript's
        // destination is enough, and only a 1:1 one needs the sender.
        let Some(conv_id) = group_id
            .map(str::to_string)
            .or_else(|| destination.clone())
            .or(sender)
        else {
            return Some(dropped_no_sender("1:1 timer change"));
        };
        let seconds = data
            .get("expiresInSeconds")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let timestamp_ms = data.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);
        let timestamp = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_default();
        return Some(Some(SignalEvent::ExpirationTimerChanged {
            conv_id,
            is_group: group_id.is_some(),
            is_outgoing,
            seconds,
            body: format_expiration(seconds),
            timestamp,
            timestamp_ms,
        }));
    }

    // Group update with no body/reaction/remoteDelete -> system message.
    // conv_id here always comes from the group_id directly (never sender or
    // destination) since we are inside the groupInfo branch.
    if let Some(group_info) = data.get("groupInfo") {
        let group_type = group_info
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if group_type == "UPDATE"
            && data.get("message").and_then(|v| v.as_str()).is_none()
            && data.get("reaction").is_none()
            && data.get("remoteDelete").is_none()
        {
            // No group named, no group to update: never one called "unknown".
            let Some(conv_id) = group_info
                .get("groupId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                crate::debug_log::log("group update with no group id: dropped");
                return Some(None);
            };
            let timestamp_ms = data.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);
            let timestamp = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_default();
            return Some(Some(SignalEvent::SystemMessage {
                conv_id,
                is_group: true,
                body: "Group updated".to_string(),
                timestamp,
                timestamp_ms,
            }));
        }
    }

    None
}

fn parse_reaction(
    envelope: &serde_json::Value,
    reaction: &serde_json::Value,
    group_id: Option<&str>,
) -> Option<SignalEvent> {
    let emoji = reaction.get("emoji").and_then(|v| v.as_str())?.to_string();
    let target_author = reaction
        .get("targetAuthor")
        .and_then(|v| v.as_str())?
        .to_string();
    let target_timestamp = reaction
        .get("targetSentTimestamp")
        .and_then(|v| v.as_i64())?;
    let is_remove = reaction
        .get("isRemove")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // A reaction is its author's, in a group as much as 1:1.
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("reaction");
    };
    let sender_name = envelope
        .get("sourceName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let conv_id = group_id
        .map(|g| g.to_string())
        .unwrap_or_else(|| sender.clone());

    Some(SignalEvent::ReactionReceived {
        conv_id,
        emoji,
        sender,
        sender_name,
        target_author,
        target_timestamp,
        is_remove,
    })
}

pub(super) fn parse_reaction_sync(
    envelope: &serde_json::Value,
    sent: &serde_json::Value,
    reaction: &serde_json::Value,
    destination: Option<String>,
) -> Option<SignalEvent> {
    let emoji = reaction.get("emoji").and_then(|v| v.as_str())?.to_string();
    let target_author = reaction
        .get("targetAuthor")
        .and_then(|v| v.as_str())?
        .to_string();
    let target_timestamp = reaction
        .get("targetSentTimestamp")
        .and_then(|v| v.as_i64())?;
    let is_remove = reaction
        .get("isRemove")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // The reaction is recorded as its author's (ours, on this path).
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("sent reaction");
    };

    let group_id = sent
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str());

    let Some(conv_id) = group_id.map(|g| g.to_string()).or(destination) else {
        return dropped_no_destination("sent reaction");
    };

    Some(SignalEvent::ReactionReceived {
        conv_id,
        emoji,
        sender,
        sender_name: None,
        target_author,
        target_timestamp,
        is_remove,
    })
}

pub(super) fn parse_edit_message(
    envelope: &serde_json::Value,
    edit_msg: &serde_json::Value,
    is_outgoing: bool,
    destination: Option<&str>,
) -> Option<SignalEvent> {
    let target_timestamp = edit_msg
        .get("targetSentTimestamp")
        .and_then(|v| v.as_i64())?;
    let data = edit_msg.get("dataMessage")?;
    // Null when the edit takes a caption away (#880).
    let new_body = data
        .get("message")?
        .as_str()
        .unwrap_or_default()
        .to_string();
    let new_timestamp = data.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);

    // The handler lets an edit touch only its sender's own rows (#866),
    // so an edit from nobody has nothing it may change.
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("edit");
    };
    let sender_name = envelope
        .get("sourceName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let group_id = data
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str());

    let Some(conv_id) = group_id.map(|g| g.to_string()).or_else(|| {
        if is_outgoing {
            // For outgoing sync edits, use destination (recipient) as conv_id
            destination.map(|d| d.to_string())
        } else {
            Some(sender.clone())
        }
    }) else {
        return dropped_no_destination("sent edit");
    };

    Some(SignalEvent::EditReceived {
        conv_id,
        sender,
        sender_name,
        target_timestamp,
        new_body,
        // The edit's dataMessage has a plain message's shape (#868).
        mentions: parse_mentions(data),
        text_styles: parse_text_styles(data),
        new_timestamp,
        is_outgoing,
    })
}
