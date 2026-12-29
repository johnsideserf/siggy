//! U2 characterization fixtures: golden signal-cli JSON-RPC frames.
//!
//! Each test embeds one complete JSON-RPC frame as a raw string literal,
//! exactly as signal-cli emits it on stdout (one frame per line in
//! production), deserializes it with `serde_json::from_str::<JsonRpcResponse>`,
//! and pushes it through the real entry points: [`parse_signal_event`] for
//! method notifications and [`parse_rpc_result`] for correlated RPC results
//! (the correlation map in `signal::client` supplies the method name, which
//! the helpers here mirror). Assertions lock the CURRENT signal-cli
//! backend's observable behavior field by field.
//!
//! These tests are the regression gate for the #640 backend-boundary
//! refactor (plan: docs/superpowers/plans/2026-07-07-native-backend-presage-plan.md,
//! unit U2). They MAY NOT be weakened, loosened, or deleted to make a
//! refactor pass: if one fails, the refactor changed observable behavior
//! and the refactor is what must change.
//!
//! Fallback wire shapes (profileName -> contactName -> name priority,
//! bodyRanges mentions, bare-string group members, the older receipt "type"
//! string field) are already covered by the tests in `super::tests`; the
//! goldens here pin the primary modern signal-cli 0.13/0.14 shape.

use super::*;
use crate::signal::types::*;

const ALICE_NUMBER: &str = "+15551234567";
const ALICE_UUID: &str = "abcdef12-3456-7890-abcd-ef1234567890";
const BOB_NUMBER: &str = "+15559876543";
const BOB_UUID: &str = "0f0f0f0f-1111-2222-3333-444444444444";
const ACCOUNT: &str = "+15550000000";
/// Base64 group id as signal-cli renders it, trailing "=" padding included.
const GROUP_ID: &str = "dGVzdGdyb3VwaWQ=";

/// Deserialize a raw stdout frame and route it as a notification, the way
/// `signal::client::handle_stdout_line` does for frames without a pending id.
fn parse_notification(frame: &str) -> SignalEvent {
    let resp: JsonRpcResponse = serde_json::from_str(frame).expect("valid JSON-RPC frame");
    assert_eq!(resp.jsonrpc, "2.0");
    assert_eq!(resp.method.as_deref(), Some("receive"));
    parse_signal_event(&resp, std::path::Path::new("/tmp")).expect("frame produces an event")
}

/// Deserialize a raw stdout frame and route it as a correlated RPC result.
/// The method name comes from the `pending_requests` correlation map in
/// production; tests supply it directly, mirroring `handle_stdout_line`.
fn parse_correlated(frame: &str, method: &str) -> SignalEvent {
    let resp: JsonRpcResponse = serde_json::from_str(frame).expect("valid JSON-RPC frame");
    assert_eq!(resp.jsonrpc, "2.0");
    assert!(
        resp.method.is_none(),
        "correlated RPC results carry no method field"
    );
    let result = resp.result.as_ref().expect("result field present");
    parse_rpc_result(method, result, resp.id.as_deref()).expect("result produces an event")
}

// --- Notifications (method: "receive") ---

// Pins: incoming 1:1 dataMessage with body, quote, attachment, and
// expiresInSeconds maps onto SignalMessage field by field.
#[test]
fn golden_incoming_1to1_data_message_full() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000000000,"serverReceivedTimestamp":1700000000050,"serverDeliveredTimestamp":1700000000100,"dataMessage":{"timestamp":1700000000000,"message":"check this out","expiresInSeconds":3600,"viewOnce":false,"quote":{"id":1699999990000,"author":"+15559876543","authorNumber":"+15559876543","authorUuid":"0f0f0f0f-1111-2222-3333-444444444444","text":"original text"},"attachments":[{"contentType":"image/jpeg","filename":"photo.jpg","id":"4374172498791931559","size":42842,"width":1280,"height":960,"uploadTimestamp":1699999999500}]}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert_eq!(msg.source, ALICE_NUMBER);
            assert_eq!(msg.source_name.as_deref(), Some("Alice"));
            assert_eq!(msg.source_uuid.as_deref(), Some(ALICE_UUID));
            assert_eq!(msg.timestamp.timestamp_millis(), 1700000000000);
            assert_eq!(msg.body.as_deref(), Some("check this out"));
            assert_eq!(msg.expires_in_seconds, 3600);
            assert_eq!(
                msg.quote,
                Some((
                    1699999990000,
                    BOB_NUMBER.to_string(),
                    "original text".to_string()
                ))
            );
            assert_eq!(msg.attachments.len(), 1);
            assert_eq!(msg.attachments[0].id, "4374172498791931559");
            assert_eq!(msg.attachments[0].content_type, "image/jpeg");
            assert_eq!(msg.attachments[0].filename.as_deref(), Some("photo.jpg"));
            // local_path depends on files present on the host; not asserted.
            assert!(!msg.is_outgoing);
            assert_eq!(msg.destination, None);
            assert_eq!(msg.group_id, None);
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins: incoming group dataMessage keys on the base64 groupId and carries
// the group name from groupInfo.
#[test]
fn golden_incoming_group_data_message() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000010000,"dataMessage":{"timestamp":1700000010000,"message":"hello group","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert_eq!(msg.group_id.as_deref(), Some(GROUP_ID));
            assert_eq!(msg.group_name.as_deref(), Some("Test Group"));
            assert_eq!(msg.source, ALICE_NUMBER);
            assert_eq!(msg.body.as_deref(), Some("hello group"));
            assert!(!msg.is_outgoing);
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins: 1:1 sent-sync (syncMessage.sentMessage) becomes an outgoing
// MessageReceived routed to destinationNumber.
#[test]
fn golden_sent_sync_1to1() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000020000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000020000,"message":"outbound hello","expiresInSeconds":0,"viewOnce":false}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert!(msg.is_outgoing);
            assert_eq!(msg.destination.as_deref(), Some(BOB_NUMBER));
            assert_eq!(msg.source, ACCOUNT);
            assert_eq!(msg.source_name, None);
            assert_eq!(msg.body.as_deref(), Some("outbound hello"));
            assert_eq!(msg.timestamp.timestamp_millis(), 1700000020000);
            assert_eq!(msg.group_id, None);
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins: group sent-sync carries the base64 group id and no 1:1 destination.
#[test]
fn golden_sent_sync_group() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000021000,"syncMessage":{"sentMessage":{"timestamp":1700000021000,"message":"outbound to group","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","type":"DELIVER"}}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert!(msg.is_outgoing);
            assert_eq!(msg.group_id.as_deref(), Some(GROUP_ID));
            assert_eq!(msg.destination, None);
            assert_eq!(msg.source, ACCOUNT);
            assert_eq!(msg.body.as_deref(), Some("outbound to group"));
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins: receipts are boolean fields (isDelivery / isRead / isViewed), NOT a
// "type" string; a delivery receipt maps to ReceiptKind::Delivery.
#[test]
fn golden_receipt_delivery_booleans() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15559876543","sourceNumber":"+15559876543","sourceUuid":"0f0f0f0f-1111-2222-3333-444444444444","sourceDevice":3,"timestamp":1700000030000,"receiptMessage":{"when":1700000030000,"isDelivery":true,"isRead":false,"isViewed":false,"timestamps":[1700000020000]}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::ReceiptReceived {
            sender,
            receipt_type,
            timestamps,
        } => {
            assert_eq!(sender, BOB_NUMBER);
            assert_eq!(receipt_type, ReceiptKind::Delivery);
            assert_eq!(timestamps, vec![1700000020000]);
        }
        other => panic!("Expected ReceiptReceived, got {other:?}"),
    }
}

// Pins: isRead=true wins over isDelivery=false and batches multiple
// message timestamps in one receipt frame.
#[test]
fn golden_receipt_read_booleans() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15559876543","sourceNumber":"+15559876543","sourceUuid":"0f0f0f0f-1111-2222-3333-444444444444","sourceDevice":3,"timestamp":1700000031000,"receiptMessage":{"when":1700000031000,"isDelivery":false,"isRead":true,"isViewed":false,"timestamps":[1700000020000,1700000021000]}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::ReceiptReceived {
            sender,
            receipt_type,
            timestamps,
        } => {
            assert_eq!(sender, BOB_NUMBER);
            assert_eq!(receipt_type, ReceiptKind::Read);
            assert_eq!(timestamps, vec![1700000020000, 1700000021000]);
        }
        other => panic!("Expected ReceiptReceived, got {other:?}"),
    }
}

// Pins: 1:1 typing STARTED frame maps to is_typing=true with no group key.
#[test]
fn golden_typing_started_1to1() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000040000,"typingMessage":{"action":"STARTED","timestamp":1700000040000}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::TypingIndicator {
            sender,
            sender_name,
            is_typing,
            group_id,
        } => {
            assert_eq!(sender, ALICE_NUMBER);
            assert_eq!(sender_name.as_deref(), Some("Alice"));
            assert!(is_typing);
            assert_eq!(group_id, None);
        }
        other => panic!("Expected TypingIndicator, got {other:?}"),
    }
}

// Pins: group typing STOPPED frame maps to is_typing=false keyed by the
// base64 group id inside typingMessage.
#[test]
fn golden_typing_stopped_group() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceDevice":2,"timestamp":1700000041000,"typingMessage":{"action":"STOPPED","timestamp":1700000041000,"groupId":"dGVzdGdyb3VwaWQ="}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::TypingIndicator {
            sender,
            is_typing,
            group_id,
            ..
        } => {
            assert_eq!(sender, ALICE_NUMBER);
            assert!(!is_typing);
            assert_eq!(group_id.as_deref(), Some(GROUP_ID));
        }
        other => panic!("Expected TypingIndicator, got {other:?}"),
    }
}

// Pins: incoming reaction (dataMessage.reaction) with targetAuthor and
// targetSentTimestamp; 1:1 conv keys by the reacting sender.
#[test]
fn golden_reaction_incoming() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000050000,"dataMessage":{"timestamp":1700000050000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15550000000","targetAuthorNumber":"+15550000000","targetAuthorUuid":"99999999-8888-7777-6666-555555555555","targetSentTimestamp":1700000020000,"isRemove":false}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::ReactionReceived {
            conv_id,
            emoji,
            sender,
            sender_name,
            target_author,
            target_timestamp,
            is_remove,
        } => {
            assert_eq!(conv_id, ALICE_NUMBER);
            assert_eq!(emoji, "👍");
            assert_eq!(sender, ALICE_NUMBER);
            assert_eq!(sender_name.as_deref(), Some("Alice"));
            assert_eq!(target_author, ACCOUNT);
            assert_eq!(target_timestamp, 1700000020000);
            assert!(!is_remove);
        }
        other => panic!("Expected ReactionReceived, got {other:?}"),
    }
}

// Pins: reaction sent from another of our devices arrives as
// syncMessage.sentMessage.reaction and routes to the destination conv.
#[test]
fn golden_reaction_sent_sync() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000051000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000051000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"❤️","targetAuthor":"+15559876543","targetSentTimestamp":1700000010000,"isRemove":false}}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::ReactionReceived {
            conv_id,
            emoji,
            sender,
            sender_name,
            target_author,
            target_timestamp,
            is_remove,
        } => {
            assert_eq!(conv_id, BOB_NUMBER);
            assert_eq!(emoji, "❤️");
            assert_eq!(sender, ACCOUNT);
            assert_eq!(sender_name, None);
            assert_eq!(target_author, BOB_NUMBER);
            assert_eq!(target_timestamp, 1700000010000);
            assert!(!is_remove);
        }
        other => panic!("Expected ReactionReceived, got {other:?}"),
    }
}

// Pins: incoming edit is a top-level envelope editMessage whose
// targetSentTimestamp names the original and dataMessage carries the new body.
#[test]
fn golden_edit_incoming() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000060000,"editMessage":{"targetSentTimestamp":1700000010000,"dataMessage":{"timestamp":1700000060000,"message":"fixed typo","expiresInSeconds":0,"viewOnce":false}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::EditReceived {
            conv_id,
            sender,
            sender_name,
            target_timestamp,
            new_body,
            mentions,
            text_styles,
            new_timestamp,
            is_outgoing,
        } => {
            assert_eq!(conv_id, ALICE_NUMBER);
            assert_eq!(sender, ALICE_NUMBER);
            assert_eq!(sender_name.as_deref(), Some("Alice"));
            assert_eq!(target_timestamp, 1700000010000);
            assert_eq!(new_body, "fixed typo");
            assert!(mentions.is_empty());
            assert!(text_styles.is_empty());
            assert_eq!(new_timestamp, 1700000060000);
            assert!(!is_outgoing);
        }
        other => panic!("Expected EditReceived, got {other:?}"),
    }
}

// Pins (#868): an edit's dataMessage carries the new body's mentions and
// text styles in the same shape as a plain message's.
#[test]
fn golden_edit_incoming_with_mention_and_style() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000060000,"editMessage":{"targetSentTimestamp":1700000010000,"dataMessage":{"timestamp":1700000060000,"message":"bold \uFFFC","mentions":[{"name":"+15559876543","number":"+15559876543","uuid":"0f0f0f0f-1111-2222-3333-444444444444","start":5,"length":1}],"textStyles":[{"style":"BOLD","start":0,"length":4}],"expiresInSeconds":0,"viewOnce":false}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::EditReceived {
            new_body,
            mentions,
            text_styles,
            ..
        } => {
            assert_eq!(new_body, "bold \u{FFFC}");
            assert_eq!(
                mentions,
                vec![Mention {
                    start: 5,
                    length: 1,
                    uuid: BOB_UUID.to_string(),
                }]
            );
            assert_eq!(
                text_styles,
                vec![TextStyle {
                    start: 0,
                    length: 4,
                    style: StyleType::Bold,
                }]
            );
        }
        other => panic!("Expected EditReceived, got {other:?}"),
    }
}

// Pins (#868): a synced edit of our own message carries its ranges too.
#[test]
fn golden_edit_sent_sync_with_mention_and_style() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000061000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000061000,"expiresInSeconds":0,"viewOnce":false,"editMessage":{"targetSentTimestamp":1700000020000,"dataMessage":{"timestamp":1700000061000,"message":"hi \uFFFC now","mentions":[{"uuid":"abcdef12-3456-7890-abcd-ef1234567890","start":3,"length":1}],"textStyles":[{"style":"ITALIC","start":5,"length":3}],"expiresInSeconds":0,"viewOnce":false}}}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::EditReceived {
            mentions,
            text_styles,
            is_outgoing,
            ..
        } => {
            assert!(is_outgoing);
            assert_eq!(
                mentions,
                vec![Mention {
                    start: 3,
                    length: 1,
                    uuid: ALICE_UUID.to_string(),
                }]
            );
            assert_eq!(
                text_styles,
                vec![TextStyle {
                    start: 5,
                    length: 3,
                    style: StyleType::Italic,
                }]
            );
        }
        other => panic!("Expected EditReceived, got {other:?}"),
    }
}

// Pins: editing your own message from another device syncs as
// sentMessage.editMessage and routes to the destination conversation.
#[test]
fn golden_edit_sent_sync() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000061000,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000061000,"expiresInSeconds":0,"viewOnce":false,"editMessage":{"targetSentTimestamp":1700000020000,"dataMessage":{"timestamp":1700000061000,"message":"edited from phone","expiresInSeconds":0,"viewOnce":false}}}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::EditReceived {
            conv_id,
            sender,
            target_timestamp,
            new_body,
            is_outgoing,
            ..
        } => {
            assert_eq!(conv_id, BOB_NUMBER);
            assert_eq!(sender, ACCOUNT);
            assert_eq!(target_timestamp, 1700000020000);
            assert_eq!(new_body, "edited from phone");
            assert!(is_outgoing);
        }
        other => panic!("Expected EditReceived, got {other:?}"),
    }
}

// Pins: remote delete arrives as dataMessage.remoteDelete.timestamp naming
// the tombstoned message.
#[test]
fn golden_remote_delete_incoming() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000070000,"dataMessage":{"timestamp":1700000070000,"expiresInSeconds":0,"viewOnce":false,"remoteDelete":{"timestamp":1700000010000}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::RemoteDeleteReceived {
            conv_id,
            sender,
            target_timestamp,
        } => {
            assert_eq!(conv_id, ALICE_NUMBER);
            assert_eq!(sender, ALICE_NUMBER);
            assert_eq!(target_timestamp, 1700000010000);
        }
        other => panic!("Expected RemoteDeleteReceived, got {other:?}"),
    }
}

// Pins: a group admin's delete of a member's message arrives as
// dataMessage.adminDelete naming that member, who becomes the event's
// sender (#921).
#[test]
fn golden_admin_delete_incoming() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":2,"timestamp":1700000070000,"dataMessage":{"timestamp":1700000070000,"message":null,"expiresInSeconds":0,"viewOnce":false,"adminDelete":{"targetAuthor":"+15559876543","targetAuthorNumber":"+15559876543","targetAuthorUuid":"99999999-8888-7777-6666-555555555555","targetTimestamp":1700000010000,"targetSentTimestamp":1700000010000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::RemoteDeleteReceived {
            conv_id,
            sender,
            target_timestamp,
        } => {
            assert_eq!(conv_id, "dGVzdGdyb3VwaWQ=");
            assert_eq!(sender, "+15559876543");
            assert_eq!(target_timestamp, 1700000010000);
        }
        other => panic!("Expected RemoteDeleteReceived, got {other:?}"),
    }
}

// Pins: a bodyless groupInfo type=UPDATE frame becomes the "Group updated"
// system message keyed by the group id.
#[test]
fn golden_group_update_system_message() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceDevice":2,"timestamp":1700000080000,"dataMessage":{"timestamp":1700000080000,"expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","type":"UPDATE"}}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::SystemMessage {
            conv_id,
            is_group,
            body,
            timestamp_ms,
            ..
        } => {
            assert_eq!(conv_id, GROUP_ID);
            assert!(is_group, "a group's system row says so (#892)");
            assert_eq!(body, "Group updated");
            assert_eq!(timestamp_ms, 1700000080000);
        }
        other => panic!("Expected SystemMessage, got {other:?}"),
    }
}

// --- #892: a timer update says which way it went ---
//
// Frames in signal-cli v0.14.10's shape (JsonMessageEnvelope,
// JsonDataMessage, JsonSyncDataMessage): a pure timer update carries
// `"message":null` and `"isExpirationUpdate":true`; the booleans are
// always written; a sync transcript unwraps the same data-message fields
// next to the destination fields.

/// (conv_id, is_group, is_outgoing, seconds, body, timestamp_ms) of a
/// timer frame.
fn timer_fields(frame: &str) -> (String, bool, bool, i64, String, i64) {
    match parse_notification(frame) {
        SignalEvent::ExpirationTimerChanged {
            conv_id,
            is_group,
            is_outgoing,
            seconds,
            body,
            timestamp_ms,
            ..
        } => (conv_id, is_group, is_outgoing, seconds, body, timestamp_ms),
        other => panic!("Expected ExpirationTimerChanged, got {other:?}"),
    }
}

// Pins: a peer's timer update, as the first envelope from a stranger who
// shares their profile (sourceName is their profile name), is incoming.
#[test]
fn golden_incoming_expiration_update_1to1() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":1,"timestamp":1700000090000,"serverReceivedTimestamp":1700000090050,"serverDeliveredTimestamp":1700000090100,"dataMessage":{"timestamp":1700000090000,"message":null,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        timer_fields(frame),
        (
            ALICE_NUMBER.to_string(),
            false,
            false,
            3600,
            "Disappearing messages set to 1 hour".to_string(),
            1700000090000,
        )
    );
}

// Pins: the same from a stranger with no profile name to show
// (`sourceName` null): still incoming, keyed by number.
#[test]
fn golden_incoming_expiration_update_1to1_nameless() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":null,"sourceDevice":1,"timestamp":1700000090500,"serverReceivedTimestamp":1700000090550,"serverDeliveredTimestamp":1700000090600,"dataMessage":{"timestamp":1700000090500,"message":null,"expiresInSeconds":0,"isExpirationUpdate":true,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":false}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        timer_fields(frame),
        (
            ALICE_NUMBER.to_string(),
            false,
            false,
            0,
            "Disappearing messages disabled".to_string(),
            1700000090500,
        )
    );
}

// Pins: our own timer change from another device (sync sentMessage) is
// outgoing and keyed by the destination, not by our own number.
#[test]
fn golden_sent_sync_expiration_update_1to1() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":1,"timestamp":1700000092000,"serverReceivedTimestamp":1700000092050,"serverDeliveredTimestamp":1700000092100,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000092000,"message":null,"expiresInSeconds":604800,"isExpirationUpdate":true,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true}}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        timer_fields(frame),
        (
            BOB_NUMBER.to_string(),
            false,
            true,
            604800,
            "Disappearing messages set to 1 week".to_string(),
            1700000092000,
        )
    );
}

// Pins: a timer frame in a group context is keyed by the group and says
// it is a group, in both directions (a sync has null destinations).
#[test]
fn golden_expiration_update_group_both_directions() {
    let incoming = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":1,"timestamp":1700000093000,"serverReceivedTimestamp":1700000093050,"serverDeliveredTimestamp":1700000093100,"dataMessage":{"timestamp":1700000093000,"message":null,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":8,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    let sync = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":1,"timestamp":1700000094000,"serverReceivedTimestamp":1700000094050,"serverDeliveredTimestamp":1700000094100,"syncMessage":{"sentMessage":{"destination":null,"destinationNumber":null,"destinationUuid":null,"timestamp":1700000094000,"message":null,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":9,"type":"DELIVER"}}}},"account":"+15550000000","subscription":0}}"#;
    let (conv, is_group, is_outgoing, ..) = timer_fields(incoming);
    assert_eq!(
        (conv.as_str(), is_group, is_outgoing),
        (GROUP_ID, true, false)
    );
    let (conv, is_group, is_outgoing, ..) = timer_fields(sync);
    assert_eq!(
        (conv.as_str(), is_group, is_outgoing),
        (GROUP_ID, true, true)
    );
}

// Pins: syncMessage.readMessages maps to ReadSyncReceived as
// (sender, timestamp) pairs read from the "sender" field.
#[test]
fn golden_sync_read_messages() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceDevice":1,"timestamp":1700000090000,"syncMessage":{"readMessages":[{"sender":"+15551234567","senderNumber":"+15551234567","senderUuid":"abcdef12-3456-7890-abcd-ef1234567890","timestamp":1700000010000},{"sender":"+15559876543","senderNumber":"+15559876543","senderUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000020000}]}},"account":"+15550000000","subscription":0}}"#;
    match parse_notification(frame) {
        SignalEvent::ReadSyncReceived { read_messages } => {
            assert_eq!(
                read_messages,
                vec![
                    (ALICE_NUMBER.to_string(), 1700000010000),
                    (BOB_NUMBER.to_string(), 1700000020000),
                ]
            );
        }
        other => panic!("Expected ReadSyncReceived, got {other:?}"),
    }
}

// --- #902 / #903: polls ---
//
// Frames in signal-cli v0.14.10's shape: JsonPollCreate writes `options`
// as a plain string list (the proto's `repeated string`), and a vote's
// `optionIndexes` index into that list. JsonPollVote.from fills
// `author`/`authorNumber`/`authorUuid` from `targetAuthor()`, the author
// of the poll being voted on; the voter is the envelope's source.
// JsonPollTerminate carries only the target timestamp.

/// (question, allow_multiple, [(id, text)]) of a poll-create frame, plus
/// its conversation. Its author and body are checked here too (#910).
fn poll_create_fields(frame: &str) -> (String, String, bool, Vec<(i64, String)>) {
    match parse_notification(frame) {
        SignalEvent::PollCreated { message, poll_data } => (
            {
                assert_eq!(message.body, Some(poll_data.message_body()));
                let author = if message.is_outgoing {
                    ACCOUNT
                } else {
                    ALICE_NUMBER
                };
                assert_eq!(message.source, author);
                message
                    .group_id
                    .or(message.destination)
                    .unwrap_or(message.source)
            },
            poll_data.question,
            poll_data.allow_multiple,
            poll_data
                .options
                .into_iter()
                .map(|o| (o.id, o.text))
                .collect(),
        ),
        other => panic!("Expected PollCreated, got {other:?}"),
    }
}

/// (conv_id, target_timestamp, voter, voter_name, option_indexes) of a
/// vote frame.
fn poll_vote_fields(frame: &str) -> (String, i64, String, Option<String>, Vec<i64>) {
    match parse_notification(frame) {
        SignalEvent::PollVoteReceived {
            conv_id,
            target_timestamp,
            voter,
            voter_name,
            option_indexes,
            ..
        } => (conv_id, target_timestamp, voter, voter_name, option_indexes),
        other => panic!("Expected PollVoteReceived, got {other:?}"),
    }
}

fn options(texts: &[&str]) -> Vec<(i64, String)> {
    texts
        .iter()
        .enumerate()
        .map(|(i, t)| (i as i64, t.to_string()))
        .collect()
}

// Pins (#902): a received poll keeps its options, ids by position.
#[test]
fn golden_incoming_poll_create_1to1() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":1,"timestamp":1700000300000,"serverReceivedTimestamp":1700000300050,"serverDeliveredTimestamp":1700000300100,"dataMessage":{"timestamp":1700000300000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollCreate":{"question":"What for lunch?","allowMultiple":true,"options":["Pizza","Sushi","Tacos"]}}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        poll_create_fields(frame),
        (
            ALICE_NUMBER.to_string(),
            "What for lunch?".to_string(),
            true,
            options(&["Pizza", "Sushi", "Tacos"]),
        )
    );
}

// Pins (#902): our own poll from another device, in a group, keeps its
// options too.
#[test]
fn golden_sent_sync_poll_create_group() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":2,"timestamp":1700000301000,"serverReceivedTimestamp":1700000301050,"serverDeliveredTimestamp":1700000301100,"syncMessage":{"sentMessage":{"destination":null,"destinationNumber":null,"destinationUuid":null,"timestamp":1700000301000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollCreate":{"question":"Friday?","allowMultiple":false,"options":["yes","no"]},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        poll_create_fields(frame),
        (
            GROUP_ID.to_string(),
            "Friday?".to_string(),
            false,
            options(&["yes", "no"]),
        )
    );
}

// Pins (#903): Bob votes on Alice's poll in a group. `authorNumber` names
// Alice (the poll's author); the vote is Bob's.
#[test]
fn golden_incoming_poll_vote_is_the_senders() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15559876543","sourceNumber":"+15559876543","sourceUuid":"0f0f0f0f-1111-2222-3333-444444444444","sourceName":"Bob","sourceDevice":1,"timestamp":1700000302000,"serverReceivedTimestamp":1700000302050,"serverDeliveredTimestamp":1700000302100,"dataMessage":{"timestamp":1700000302000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollVote":{"author":"+15551234567","authorNumber":"+15551234567","authorUuid":"abcdef12-3456-7890-abcd-ef1234567890","targetSentTimestamp":1700000300000,"optionIndexes":[0,2],"voteCount":1},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        poll_vote_fields(frame),
        (
            GROUP_ID.to_string(),
            1700000300000,
            BOB_NUMBER.to_string(),
            Some("Bob".to_string()),
            vec![0, 2],
        )
    );
}

// Pins (#903): a voter who shares no number is keyed by their uuid, not
// by the poll author's number.
#[test]
fn golden_incoming_poll_vote_from_uuid_only_sender() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"0f0f0f0f-1111-2222-3333-444444444444","sourceNumber":null,"sourceUuid":"0f0f0f0f-1111-2222-3333-444444444444","sourceName":"Bob","sourceDevice":1,"timestamp":1700000303000,"serverReceivedTimestamp":1700000303050,"serverDeliveredTimestamp":1700000303100,"dataMessage":{"timestamp":1700000303000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollVote":{"author":"+15551234567","authorNumber":"+15551234567","authorUuid":"abcdef12-3456-7890-abcd-ef1234567890","targetSentTimestamp":1700000300000,"optionIndexes":[1],"voteCount":2},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    let (conv, _, voter, _, indexes) = poll_vote_fields(frame);
    assert_eq!(
        (conv.as_str(), voter.as_str(), indexes),
        (GROUP_ID, BOB_UUID, vec![1])
    );
}

// Pins (#903): our own vote on Bob's 1:1 poll, sent from another device,
// is ours (the envelope source), filed under Bob's conversation. The
// local-vote path records `app.account` as the voter, so the two agree.
#[test]
fn golden_sent_sync_poll_vote_is_ours() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":2,"timestamp":1700000304000,"serverReceivedTimestamp":1700000304050,"serverDeliveredTimestamp":1700000304100,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000304000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollVote":{"author":"+15559876543","authorNumber":"+15559876543","authorUuid":"0f0f0f0f-1111-2222-3333-444444444444","targetSentTimestamp":1700000299000,"optionIndexes":[1],"voteCount":1}}}},"account":"+15550000000","subscription":0}}"#;
    assert_eq!(
        poll_vote_fields(frame),
        (
            BOB_NUMBER.to_string(),
            1700000299000,
            ACCOUNT.to_string(),
            Some("Me".to_string()),
            vec![1],
        )
    );
}

// Pins: a poll end names only its target; its sender is the envelope's, and
// it is filed under the conversation, incoming or from our own other device.
#[test]
fn golden_poll_terminate_both_directions() {
    let incoming = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Alice","sourceDevice":1,"timestamp":1700000305000,"serverReceivedTimestamp":1700000305050,"serverDeliveredTimestamp":1700000305100,"dataMessage":{"timestamp":1700000305000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollTerminate":{"targetSentTimestamp":1700000300000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}},"account":"+15550000000","subscription":0}}"#;
    let sync = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":2,"timestamp":1700000306000,"serverReceivedTimestamp":1700000306050,"serverDeliveredTimestamp":1700000306100,"syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000306000,"message":null,"expiresInSeconds":0,"isExpirationUpdate":false,"viewOnce":false,"isEndSession":false,"isProfileKeyUpdate":false,"hasProfileKey":true,"pollTerminate":{"targetSentTimestamp":1700000301500}}}},"account":"+15550000000","subscription":0}}"#;
    for (frame, conv, from, target) in [
        (incoming, GROUP_ID, "+15551234567", 1700000300000),
        (sync, BOB_NUMBER, ACCOUNT, 1700000301500),
    ] {
        match parse_notification(frame) {
            SignalEvent::PollTerminated {
                conv_id,
                sender,
                target_timestamp,
            } => assert_eq!(
                (conv_id.as_str(), sender.as_str(), target_timestamp),
                (conv, from, target)
            ),
            other => panic!("Expected PollTerminated, got {other:?}"),
        }
    }
}

// --- Correlated RPC results (matched by id via pending_requests) ---

// Pins: listContacts result including uuid and username fields; a
// null-number (username-only) contact is kept with its uuid key.
#[test]
fn golden_rpc_list_contacts() {
    // JsonContact as signal-cli 0.14.10 writes it: contact name `name`,
    // profile nested under `profile`, no top-level profile name (#887).
    let frame = r#"{"jsonrpc":"2.0","result":[{"number":"+15551234567","uuid":"abcdef12-3456-7890-abcd-ef1234567890","username":"alice.42","name":"Alice Cell","givenName":"Alice Cell","familyName":null,"nickName":null,"nickGivenName":null,"nickFamilyName":null,"note":null,"color":null,"isArchived":false,"isBlocked":false,"isHidden":false,"messageExpirationTime":0,"profileSharing":true,"unregistered":false,"profile":{"lastUpdateTimestamp":1700000000000,"givenName":"Alice","familyName":null,"about":null,"aboutEmoji":null,"hasAvatar":false,"mobileCoinAddress":null,"badges":[]}},{"number":null,"uuid":"0f0f0f0f-1111-2222-3333-444444444444","username":"carol.99","name":"","givenName":null,"familyName":null,"nickName":null,"nickGivenName":null,"nickFamilyName":null,"note":null,"color":null,"isArchived":false,"isBlocked":false,"isHidden":false,"messageExpirationTime":0,"profileSharing":true,"unregistered":false,"profile":{"lastUpdateTimestamp":1700000000000,"givenName":"Carol","familyName":null,"about":null,"aboutEmoji":null,"hasAvatar":false,"mobileCoinAddress":null,"badges":[]}}],"id":"c0ffee00-0000-4000-8000-000000000010"}"#;
    match parse_correlated(frame, "listContacts") {
        SignalEvent::ContactList(contacts) => {
            assert_eq!(contacts.len(), 2);
            assert_eq!(contacts[0].number.as_deref(), Some(ALICE_NUMBER));
            assert_eq!(contacts[0].uuid.as_deref(), Some(ALICE_UUID));
            assert_eq!(contacts[0].username.as_deref(), Some("alice.42"));
            assert_eq!(contacts[0].expiration_timer, Some(0));
            // The contact name wins over the profile name (#887; priority
            // pinned in super::tests).
            assert_eq!(contacts[0].name.as_deref(), Some("Alice Cell"));
            assert_eq!(contacts[1].number, None);
            assert_eq!(contacts[1].uuid.as_deref(), Some(BOB_UUID));
            assert_eq!(contacts[1].username.as_deref(), Some("carol.99"));
            assert_eq!(contacts[1].name.as_deref(), Some("Carol"));
        }
        other => panic!("Expected ContactList, got {other:?}"),
    }
}

// Pins: listGroups result with member objects ({number, uuid}) populates
// members and member_uuids; the group id is the exact base64 string.
#[test]
fn golden_rpc_list_groups() {
    let frame = r#"{"jsonrpc":"2.0","result":[{"id":"dGVzdGdyb3VwaWQ=","name":"Test Group","description":"a fixture group","isMember":true,"isBlocked":false,"messageExpirationTime":0,"members":[{"number":"+15551234567","uuid":"abcdef12-3456-7890-abcd-ef1234567890"},{"number":"+15559876543","uuid":"0f0f0f0f-1111-2222-3333-444444444444"}],"pendingMembers":[],"requestingMembers":[],"admins":[{"number":"+15551234567","uuid":"abcdef12-3456-7890-abcd-ef1234567890"}],"groupInviteLink":null}],"id":"c0ffee00-0000-4000-8000-000000000011"}"#;
    match parse_correlated(frame, "listGroups") {
        SignalEvent::GroupList(groups) => {
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].id, GROUP_ID);
            assert_eq!(groups[0].name, "Test Group");
            assert_eq!(groups[0].members, vec![ALICE_NUMBER, BOB_NUMBER]);
            assert_eq!(
                groups[0].member_uuids,
                vec![
                    (ALICE_NUMBER.to_string(), ALICE_UUID.to_string()),
                    (BOB_NUMBER.to_string(), BOB_UUID.to_string()),
                ]
            );
        }
        other => panic!("Expected GroupList, got {other:?}"),
    }
}

// Pins: listIdentities result maps trustLevel strings and carries
// fingerprint / safetyNumber / addedTimestamp through.
#[test]
fn golden_rpc_list_identities() {
    let frame = r#"{"jsonrpc":"2.0","result":[{"number":"+15551234567","uuid":"abcdef12-3456-7890-abcd-ef1234567890","fingerprint":"05ab12cd34ef","safetyNumber":"123456789012345678901234567890123456789012345678901234567890","scannableSafetyNumber":"CjQIAg==","trustLevel":"TRUSTED_UNVERIFIED","addedTimestamp":1700000000000},{"number":"+15559876543","uuid":"0f0f0f0f-1111-2222-3333-444444444444","fingerprint":"05ef34ab12cd","safetyNumber":"098765432109876543210987654321098765432109876543210987654321","scannableSafetyNumber":"CjQIAg==","trustLevel":"UNTRUSTED","addedTimestamp":1700000001000}],"id":"c0ffee00-0000-4000-8000-000000000012"}"#;
    match parse_correlated(frame, "listIdentities") {
        SignalEvent::IdentityList(identities) => {
            assert_eq!(identities.len(), 2);
            assert_eq!(identities[0].number.as_deref(), Some(ALICE_NUMBER));
            assert_eq!(identities[0].uuid.as_deref(), Some(ALICE_UUID));
            assert_eq!(identities[0].fingerprint, "05ab12cd34ef");
            assert_eq!(
                identities[0].safety_number,
                "123456789012345678901234567890123456789012345678901234567890"
            );
            assert_eq!(identities[0].trust_level, TrustLevel::TrustedUnverified);
            assert_eq!(identities[0].added_timestamp, 1700000000000);
            assert_eq!(identities[1].trust_level, TrustLevel::Untrusted);
        }
        other => panic!("Expected IdentityList, got {other:?}"),
    }
}

// Pins: getUserStatus result echoes the queried recipient and carries
// uuid only for registered accounts.
#[test]
fn golden_rpc_get_user_status() {
    let frame = r#"{"jsonrpc":"2.0","result":[{"recipient":"carol.99","number":null,"uuid":"0f0f0f0f-1111-2222-3333-444444444444","username":"carol.99","isRegistered":true},{"recipient":"+15551230000","number":"+15551230000","isRegistered":false}],"id":"c0ffee00-0000-4000-8000-000000000013"}"#;
    match parse_correlated(frame, "getUserStatus") {
        SignalEvent::UserStatusList(statuses) => {
            assert_eq!(statuses.len(), 2);
            assert_eq!(statuses[0].recipient, "carol.99");
            assert_eq!(statuses[0].username.as_deref(), Some("carol.99"));
            assert_eq!(statuses[0].uuid.as_deref(), Some(BOB_UUID));
            assert!(statuses[0].registered);
            assert_eq!(statuses[1].recipient, "+15551230000");
            assert_eq!(statuses[1].uuid, None);
            assert!(!statuses[1].registered);
        }
        other => panic!("Expected UserStatusList, got {other:?}"),
    }
}

// Pins: the send RPC response carries result.timestamp (server-assigned ms
// epoch), correlated back to the caller by the echoed rpc id.
#[test]
fn golden_rpc_send_response_timestamp() {
    let frame = r#"{"jsonrpc":"2.0","result":{"results":[{"recipientAddress":{"uuid":"0f0f0f0f-1111-2222-3333-444444444444","number":"+15559876543"},"type":"SUCCESS"}],"timestamp":1700000000123},"id":"a1b2c3d4-0000-4000-8000-000000000001"}"#;
    match parse_correlated(frame, "send") {
        SignalEvent::SendTimestamp { token, server_ts } => {
            assert_eq!(
                token,
                SendToken::new("a1b2c3d4-0000-4000-8000-000000000001")
            );
            assert_eq!(server_ts, 1700000000123);
        }
        other => panic!("Expected SendTimestamp, got {other:?}"),
    }
}

// Pins: a send RPC error frame deserializes into JsonRpcError with code and
// message and carries no result. The routing of a tracked send error into
// SignalEvent::SendFailed lives in signal::client::handle_stdout_line and is
// locked by handle_stdout_line_send_error_yields_send_failed there.
#[test]
fn golden_rpc_send_error_shape() {
    let frame = r#"{"jsonrpc":"2.0","error":{"code":-32602,"message":"Failed to send message: Unregistered user","data":null},"id":"a1b2c3d4-0000-4000-8000-000000000002"}"#;
    let resp: JsonRpcResponse = serde_json::from_str(frame).expect("valid JSON-RPC frame");
    assert_eq!(resp.jsonrpc, "2.0");
    assert_eq!(
        resp.id.as_deref(),
        Some("a1b2c3d4-0000-4000-8000-000000000002")
    );
    assert!(resp.result.is_none());
    assert!(resp.method.is_none());
    let err = resp.error.expect("error object present");
    assert_eq!(err.code, -32602);
    assert_eq!(err.message, "Failed to send message: Unregistered user");
}

// --- Conversation-id format lock (KTD-6 boundary contract) ---
//
// These pin the KTD-6 contract from the native-backend plan
// (docs/superpowers/plans/2026-07-07-native-backend-presage-plan.md):
// conversation ids are E.164 / lowercase-hyphenated ACI uuid / base64 group
// id exactly as signal-cli renders them, and the SELECTION RULE is
// E.164-when-known-else-uuid. The native adapter must convert presage
// identities INTO these formats so siggy.db stays backend-agnostic.

// Pins the selection rule: a frame carrying BOTH sourceNumber and
// sourceUuid keys by the E.164 number.
#[test]
fn conv_id_lock_e164_wins_when_both_number_and_uuid_present() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceDevice":2,"timestamp":1700000100000,"dataMessage":{"timestamp":1700000100000,"message":"hi","expiresInSeconds":0,"viewOnce":false}}}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert_eq!(msg.source, ALICE_NUMBER, "E.164 must win over uuid");
            assert_eq!(msg.source_uuid.as_deref(), Some(ALICE_UUID));
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins the selection rule: with no sourceNumber (phone-number privacy) the
// id is the ACI uuid, byte-for-byte lowercase-hyphenated.
#[test]
fn conv_id_lock_uuid_when_number_absent() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceName":"Privacy Fan","sourceDevice":2,"timestamp":1700000101000,"dataMessage":{"timestamp":1700000101000,"message":"hi","expiresInSeconds":0,"viewOnce":false}}}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            assert_eq!(msg.source, ALICE_UUID);
            assert_eq!(msg.source_uuid.as_deref(), Some(ALICE_UUID));
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}

// Pins the group-id format: the base64 string signal-cli renders, with
// trailing "=" padding preserved byte-for-byte.
#[test]
fn conv_id_lock_group_base64_padding_preserved() {
    let frame = r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"source":"+15551234567","sourceNumber":"+15551234567","sourceUuid":"abcdef12-3456-7890-abcd-ef1234567890","sourceDevice":2,"timestamp":1700000102000,"dataMessage":{"timestamp":1700000102000,"message":"hi","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","type":"DELIVER"}}}}}"#;
    match parse_notification(frame) {
        SignalEvent::MessageReceived(msg) => {
            let gid = msg.group_id.as_deref().expect("group id present");
            assert_eq!(gid.as_bytes(), GROUP_ID.as_bytes());
            assert!(gid.ends_with('='), "base64 padding must be preserved");
        }
        other => panic!("Expected MessageReceived, got {other:?}"),
    }
}
