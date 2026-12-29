//! Top-level envelope dispatch: routes signal-cli notifications to the
//! appropriate parser based on the envelope shape (dataMessage,
//! syncMessage, typingMessage, receiptMessage, etc).

use chrono::DateTime;

use crate::signal::types::*;

use super::helpers::first_str;
use super::message::{parse_data_message, parse_edit_message, parse_sent_sync};

pub fn parse_signal_event(
    resp: &JsonRpcResponse,
    download_dir: &std::path::Path,
) -> Option<SignalEvent> {
    // signal-cli sends notifications as JSON-RPC requests with a method field
    let method = resp.method.as_deref()?;
    let params = resp.params.as_ref()?;

    match method {
        "receive" => parse_receive_event(params, download_dir),
        _ => None,
    }
}

/// Extract the canonical sender identifier from a signal-cli envelope.
/// Prefers `sourceNumber` (phone), falls back to `sourceUuid` for contacts
/// with phone-number privacy enabled. Returning a phone or UUID means
/// conversations keyed off this identifier route through signal-cli's
/// recipient field correctly (it accepts both formats). (#315)
///
/// `None` when the envelope names nobody (signal-cli writes the source
/// fields as null then). There is deliberately no placeholder: a made-up
/// id became a conversation and a contact called "unknown" (#896). Each
/// caller decides what an event without a sender means, and most drop it.
pub(super) fn envelope_source(envelope: &serde_json::Value) -> Option<String> {
    first_str(envelope, &["sourceNumber", "sourceUuid"]).map(str::to_string)
}

/// Drop an event that needs a sender the envelope does not name, with one
/// debug-log line naming the event kind only (no ids, no content).
pub(super) fn dropped_no_sender<T>(kind: &str) -> Option<T> {
    crate::debug_log::logf(format_args!("{kind} with no sender: dropped"));
    None
}

/// Extract the canonical destination identifier from a sent (sync) message:
/// the number, else the uuid, exactly as [`envelope_source`] keys the same
/// person's incoming messages, so both land in one conversation (#913).
/// The deprecated `destination` is not read: it repeats one of the two, or
/// holds an id no incoming message is keyed by (`PNI:...`). Returns None
/// for group sends or messages with no resolvable recipient.
pub(super) fn sent_destination(sent: &serde_json::Value) -> Option<String> {
    first_str(sent, &["destinationNumber", "destinationUuid"]).map(str::to_string)
}

/// Drop our own 1:1 transcript that names no recipient, with one PII-free
/// log line. The envelope's source is this account, so it must never stand
/// in for the recipient (#913).
pub(super) fn dropped_no_destination<T>(kind: &str) -> Option<T> {
    crate::debug_log::logf(format_args!("{kind} with no destination: dropped"));
    None
}

fn parse_receive_event(
    params: &serde_json::Value,
    download_dir: &std::path::Path,
) -> Option<SignalEvent> {
    // signal-cli reports exceptions for messages it can't parse (e.g. 1:1 sent sync)
    if let Some(exc) = params.get("exception") {
        let msg = exc
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        if msg.contains("SyncMessage missing destination") {
            return None; // Known signal-cli bug — silently ignore
        }
        // Safety number change → system message instead of generic error
        let exc_type = exc.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if exc_type == "UntrustedIdentityException" {
            let envelope = params.get("envelope");
            let sender = envelope.and_then(envelope_source).or_else(|| {
                exc.get("sender")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            });
            // Nobody to file it under: no conversation is invented (#896).
            let Some(conv_id) = sender else {
                return dropped_no_sender("safety-number change");
            };
            let timestamp_ms = envelope
                .and_then(|e| e.get("timestamp"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let timestamp = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_default();
            return Some(SignalEvent::SystemMessage {
                conv_id,
                is_group: false,
                body: "\u{26A0} Safety number changed".to_string(),
                timestamp,
                timestamp_ms,
            });
        }
        return Some(SignalEvent::Error(format!("signal-cli: {msg}")));
    }

    let envelope = params.get("envelope")?;

    if envelope.get("typingMessage").is_some() {
        return parse_typing_indicator(envelope);
    }
    if envelope.get("receiptMessage").is_some() {
        return parse_receipt_message(envelope);
    }
    if let Some(call) = envelope.get("callMessage") {
        return parse_call(envelope, call);
    }
    // Check for editMessage (top-level envelope field) before dataMessage
    if let Some(edit_msg) = envelope.get("editMessage") {
        return parse_edit_message(envelope, edit_msg, false, None);
    }

    if let Some(sync) = envelope.get("syncMessage") {
        if let Some(sent) = sync.get("sentMessage") {
            // Check for edit in sync
            if let Some(edit_msg) = sent.get("editMessage") {
                let dest = sent_destination(sent);
                return parse_edit_message(envelope, edit_msg, true, dest.as_deref());
            }
            return parse_sent_sync(envelope, sent, download_dir);
        }
        if let Some(event) = parse_read_sync(sync) {
            return Some(event);
        }
        // The phone's block list (#895), which signal-cli has stored by now.
        // It only adds blocks from it (IncomingMessageHandler), so its own
        // lists are what counts.
        if ["blockedNumbers", "blockedGroupIds"]
            .iter()
            .any(|key| sync.get(key).is_some_and(|v| v.is_array()))
        {
            return Some(SignalEvent::BlocksSynced);
        }
        return match sync.get("type").and_then(|v| v.as_str()) {
            Some("CONTACTS_SYNC") => Some(SignalEvent::ContactsSynced),
            Some("GROUPS_SYNC") => Some(SignalEvent::GroupsSynced),
            _ => None,
        };
    }

    parse_data_message(envelope, download_dir)
}

/// A step of an incoming call. Answers, ICE candidates and busy signals are
/// about calls that this device makes.
fn parse_call(envelope: &serde_json::Value, call: &serde_json::Value) -> Option<SignalEvent> {
    let (message, step) = if let Some(offer) = call.get("offerMessage") {
        let is_video = offer.get("type").and_then(|v| v.as_str()) == Some("VIDEO_CALL");
        (offer, CallStep::Offer { is_video })
    } else {
        // `HangupMessage.Type`. The caller's NORMAL one ends the call; the
        // others tell our remaining devices what one of them did.
        let hangup = call.get("hangupMessage")?;
        let step = match hangup.get("type").and_then(|v| v.as_str()) {
            Some("ACCEPTED") => CallStep::Answered,
            Some("DECLINED" | "BUSY") => CallStep::Declined,
            _ => CallStep::HungUp,
        };
        (hangup, step)
    };
    // A call's conversation is the caller's: none without one (#896).
    let Some(conv_id) = envelope_source(envelope) else {
        return dropped_no_sender("call");
    };
    // An unsigned 64-bit number, negative for some in signal-cli 0.14.0.
    let call_id = message.get("id")?.to_string();
    Some(SignalEvent::Call {
        conv_id,
        call_id,
        step,
        timestamp_ms: envelope.get("timestamp").and_then(|v| v.as_i64())?,
    })
}

fn parse_read_sync(sync: &serde_json::Value) -> Option<SignalEvent> {
    let read_messages = sync.get("readMessages")?.as_array()?;
    if read_messages.is_empty() {
        return None;
    }
    let entries: Vec<(String, i64)> = read_messages
        .iter()
        .filter_map(|entry| {
            let sender = entry.get("sender").and_then(|v| v.as_str())?.to_string();
            let timestamp = entry.get("timestamp").and_then(|v| v.as_i64())?;
            Some((sender, timestamp))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    Some(SignalEvent::ReadSyncReceived {
        read_messages: entries,
    })
}

fn parse_typing_indicator(envelope: &serde_json::Value) -> Option<SignalEvent> {
    let typing = envelope.get("typingMessage")?;
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("typing indicator");
    };
    let sender_name = envelope
        .get("sourceName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let is_typing = typing
        .get("action")
        .and_then(|v| v.as_str())
        .map(|a| a == "STARTED")
        .unwrap_or(false);
    let group_id = typing
        .get("groupId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Some(SignalEvent::TypingIndicator {
        sender,
        sender_name,
        is_typing,
        group_id,
    })
}

fn parse_receipt_message(envelope: &serde_json::Value) -> Option<SignalEvent> {
    let receipt = envelope.get("receiptMessage")?;
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("receipt");
    };
    // signal-cli uses boolean fields: isDelivery, isRead, isViewed.
    let bool_field = |k: &str| receipt.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    let receipt_type = if bool_field("isRead") {
        ReceiptKind::Read
    } else if bool_field("isViewed") {
        ReceiptKind::Viewed
    } else if bool_field("isDelivery") {
        ReceiptKind::Delivery
    } else {
        // Fallback: the "type" string field on older signal-cli. An
        // unrecognized value yields no event rather than a dropped UNKNOWN.
        ReceiptKind::from_wire(receipt.get("type").and_then(|v| v.as_str())?)?
    };
    let timestamps: Vec<i64> = receipt
        .get("timestamps")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default();
    Some(SignalEvent::ReceiptReceived {
        sender,
        receipt_type,
        timestamps,
    })
}
