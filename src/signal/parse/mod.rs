//! JSON-RPC frame parsing for signal-cli notifications and responses.
//!
//! All free `parse_*` functions are split across submodules:
//! - [`envelope`] -- top-level dispatch, typing/receipt/read-sync routing
//! - [`message`] -- data messages, sent-sync, reactions, edits
//! - [`poll`] -- poll create / vote / terminate
//! - [`rpc`] -- correlated RPC response shape converters
//! - [`helpers`] -- attachments, mentions, styles, expiration formatting
//!
//! Two parsers are public to the [`super::client`] module:
//! [`parse_rpc_result`] handles correlated RPC responses, and
//! [`parse_signal_event`] handles unsolicited notifications. The rest are
//! private to the submodule tree.
//!
//! The parsers deliberately defend against signal-cli's quirky, version-
//! dependent JSON shape: many of them fall through multiple field names
//! (e.g. `profileName` -> `contactName` -> `name`) or accept both object
//! and bare-string member representations.

pub(super) mod envelope;
#[cfg(test)]
mod fixtures;
pub(crate) mod helpers;
pub(super) mod message;
pub(super) mod poll;
pub(super) mod rpc;

pub use envelope::parse_signal_event;
pub use rpc::{OLDER_GROUPS, OWN_PROFILE, parse_rpc_result, send_failure};

#[cfg(test)]
mod tests {
    use super::helpers::parse_link_previews;
    use super::*;
    use crate::signal::types::*;
    use rstest::rstest;
    use serde_json::json;

    fn make_resp(params: serde_json::Value) -> JsonRpcResponse {
        JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(params),
        }
    }

    // --- Test 2: listContacts parsing populates contacts ---

    #[test]
    fn parse_list_contacts_basic() {
        let result = json!([
            {"number": "+15551234567", "name": "Alice"},
            {"number": "+15559876543", "name": "Bob"}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts.len(), 2);
                assert_eq!(contacts[0].number.as_deref(), Some("+15551234567"));
                assert_eq!(contacts[0].name.as_deref(), Some("Alice"));
                assert_eq!(contacts[1].number.as_deref(), Some("+15559876543"));
                assert_eq!(contacts[1].name.as_deref(), Some("Bob"));
            }
            _ => panic!("Expected ContactList"),
        }
    }

    // --- Test 4: Contact names resolve correctly (#887) ---
    //
    // signal-cli 0.14.10's listContacts entry (JsonContact) carries the
    // contact-assigned name as `name` (given + family), the nickname as
    // `nickGivenName`/`nickFamilyName`, and the Signal profile nested under
    // `profile`. Same precedence as its own envelope `sourceName`
    // (ManagerImpl.getContactOrProfileName): nickname, contact name, then
    // profile name.

    #[test]
    fn parse_list_contacts_name_priority() {
        let result = json!([
            {"number": "+1", "nickGivenName": "Nick", "nickFamilyName": "N", "name": "Contact",
             "profileSharing": true, "profile": {"givenName": "Profile", "familyName": "P"}},
            {"number": "+2", "nickGivenName": "Nick", "name": "Contact"},
            {"number": "+3", "name": "Contact",
             "profileSharing": true, "profile": {"givenName": "Profile", "familyName": "P"}},
            {"number": "+4", "name": "", "profileSharing": true,
             "profile": {"givenName": "Profile", "familyName": "P"}},
            {"number": "+5", "name": "", "profileSharing": true,
             "profile": {"givenName": null, "familyName": "Fam"}},
            {"number": "+6", "name": "", "profileSharing": true, "profile": null}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts.len(), 6);
                assert_eq!(contacts[0].name.as_deref(), Some("Nick N"));
                assert_eq!(contacts[1].name.as_deref(), Some("Nick"));
                assert_eq!(
                    contacts[2].name.as_deref(),
                    Some("Contact"),
                    "the contact-assigned name beats the profile name"
                );
                assert_eq!(
                    contacts[3].name.as_deref(),
                    Some("Profile P"),
                    "the profile name is the fallback"
                );
                assert_eq!(contacts[4].name.as_deref(), Some("Fam"));
                assert_eq!(contacts[5].name, None); // no name anywhere
            }
            _ => panic!("Expected ContactList"),
        }
    }

    /// signal-cli lists more than contacts: anyone with a disappearing
    /// timer, a colour, a block or an archive flag passes its contact
    /// filter (RecipientStore.SQL_IS_CONTACT). A stranger who sent one
    /// timed message is such an entry. Without a contact-assigned name or
    /// profile sharing (an accepted chat) it is not a contact, so it must
    /// not reach the contact list, or the next sync accepts their request
    /// (#887).
    #[test]
    fn parse_list_contacts_drops_non_contacts() {
        let result = json!([
            {"number": "+1", "name": "", "profileSharing": false, "messageExpirationTime": 604800,
             "profile": {"givenName": "Mallory", "familyName": null}},
            {"number": "+2", "name": "", "isBlocked": true,
             "profile": {"givenName": "Eve"}},
            {"uuid": "u-u-i-d", "username": "trent.7", "name": "", "profileSharing": false},
            {"number": "+3", "name": "Alice", "profileSharing": false},
            {"number": "+4", "name": "", "profileSharing": true,
             "profile": {"givenName": "Bob"}}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                let numbers: Vec<_> = contacts.iter().map(|c| c.number.as_deref()).collect();
                assert_eq!(numbers, vec![Some("+3"), Some("+4")]);
            }
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_list_contacts_skips_no_number() {
        let result = json!([
            {"name": "Ghost"},
            {"number": "+1", "name": "Valid"}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts.len(), 1);
                assert_eq!(contacts[0].number.as_deref(), Some("+1"));
            }
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_list_contacts_empty_name_becomes_none() {
        let result = json!([
            {"number": "+1", "name": "", "profileSharing": true, "profile": {"givenName": ""}}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts[0].name, None);
            }
            _ => panic!("Expected ContactList"),
        }
    }

    // --- Test 5: Groups parse with id, name, members ---

    #[test]
    fn parse_list_groups_basic() {
        // signal-cli returns members as objects with number/uuid fields
        let result = json!([
            {"id": "group1", "name": "Family", "members": [
                {"number": "+1", "uuid": "uuid-1"},
                {"number": "+2", "uuid": "uuid-2"}
            ]},
            {"id": "group2", "name": "Work"}
        ]);
        let event = parse_rpc_result("listGroups", &result, None).unwrap();
        match event {
            SignalEvent::GroupList(groups) => {
                assert_eq!(groups.len(), 2);
                assert_eq!(groups[0].id, "group1");
                assert_eq!(groups[0].name, "Family");
                assert_eq!(groups[0].members, vec!["+1", "+2"]);
                assert_eq!(
                    groups[0].member_uuids,
                    vec![
                        ("+1".to_string(), "uuid-1".to_string()),
                        ("+2".to_string(), "uuid-2".to_string()),
                    ]
                );
                assert_eq!(groups[1].id, "group2");
                assert_eq!(groups[1].name, "Work");
                assert!(groups[1].members.is_empty());
                assert!(groups[1].member_uuids.is_empty());
            }
            _ => panic!("Expected GroupList"),
        }
    }

    #[test]
    fn parse_list_groups_skips_no_id() {
        let result = json!([
            {"name": "No ID group"},
            {"id": "valid", "name": "Has ID"}
        ]);
        let event = parse_rpc_result("listGroups", &result, None).unwrap();
        match event {
            SignalEvent::GroupList(groups) => {
                assert_eq!(groups.len(), 1);
                assert_eq!(groups[0].id, "valid");
            }
            _ => panic!("Expected GroupList"),
        }
    }

    #[test]
    fn parse_rpc_result_unknown_method_returns_none() {
        let result = json!([]);
        assert!(parse_rpc_result("unknownMethod", &result, None).is_none());
    }

    #[test]
    fn parse_rpc_result_non_array_returns_none() {
        let result = json!({"not": "an array"});
        assert!(parse_rpc_result("listContacts", &result, None).is_none());
        assert!(parse_rpc_result("listGroups", &result, None).is_none());
    }

    #[test]
    fn parse_list_contacts_empty_array() {
        let result = json!([]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => assert!(contacts.is_empty()),
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_list_groups_empty_array() {
        let result = json!([]);
        let event = parse_rpc_result("listGroups", &result, None).unwrap();
        match event {
            SignalEvent::GroupList(groups) => assert!(groups.is_empty()),
            _ => panic!("Expected GroupList"),
        }
    }

    #[test]
    fn parse_send_result_extracts_timestamp() {
        let result = json!({"timestamp": 1700000000123_i64});
        let event = parse_rpc_result("send", &result, Some("rpc-42")).unwrap();
        match event {
            SignalEvent::SendTimestamp { token, server_ts } => {
                assert_eq!(token, SendToken::new("rpc-42"));
                assert_eq!(server_ts, 1700000000123);
            }
            _ => panic!("Expected SendTimestamp"),
        }
    }

    #[test]
    fn parse_send_result_without_id_returns_none() {
        let result = json!({"timestamp": 1700000000123_i64});
        assert!(parse_rpc_result("send", &result, None).is_none());
    }

    #[rstest]
    #[case(true, false, false, ReceiptKind::Delivery, 2)]
    #[case(false, true, false, ReceiptKind::Read, 1)]
    #[case(false, false, true, ReceiptKind::Viewed, 1)]
    fn parse_receipt_event(
        #[case] is_delivery: bool,
        #[case] is_read: bool,
        #[case] is_viewed: bool,
        #[case] expected_type: ReceiptKind,
        #[case] expected_count: usize,
    ) {
        let mut timestamps = vec![json!(1700000000001_i64)];
        if expected_count == 2 {
            timestamps.push(json!(1700000000002_i64));
        }
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "timestamp": 1700000000000_i64,
                "receiptMessage": {
                    "when": 1700000000000_i64,
                    "isDelivery": is_delivery,
                    "isRead": is_read,
                    "isViewed": is_viewed,
                    "timestamps": timestamps
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReceiptReceived {
                sender,
                receipt_type,
                timestamps,
            } => {
                assert_eq!(sender, "+15551234567");
                assert_eq!(receipt_type, expected_type);
                assert_eq!(timestamps.len(), expected_count);
                assert_eq!(timestamps[0], 1700000000001);
                if expected_count == 2 {
                    assert_eq!(timestamps[1], 1700000000002);
                }
            }
            _ => panic!("Expected ReceiptReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_reaction_incoming() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "reaction": {
                            "emoji": "👍",
                            "targetAuthor": "+15559876543",
                            "targetSentTimestamp": 1699999999000_i64,
                            "isRemove": false
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReactionReceived {
                conv_id,
                emoji,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                is_remove,
            } => {
                assert_eq!(conv_id, "+15551234567");
                assert_eq!(emoji, "👍");
                assert_eq!(sender, "+15551234567");
                assert_eq!(sender_name.as_deref(), Some("Alice"));
                assert_eq!(target_author, "+15559876543");
                assert_eq!(target_timestamp, 1699999999000);
                assert!(!is_remove);
            }
            _ => panic!("Expected ReactionReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_reaction_remove() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "reaction": {
                            "emoji": "👍",
                            "targetAuthor": "+15559876543",
                            "targetSentTimestamp": 1699999999000_i64,
                            "isRemove": true
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReactionReceived { is_remove, .. } => {
                assert!(is_remove);
            }
            _ => panic!("Expected ReactionReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_reaction_group() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "groupInfo": {
                            "groupId": "group123",
                            "groupName": "Family"
                        },
                        "reaction": {
                            "emoji": "❤️",
                            "targetAuthor": "+15559876543",
                            "targetSentTimestamp": 1699999999000_i64,
                            "isRemove": false
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReactionReceived { conv_id, .. } => {
                assert_eq!(conv_id, "group123");
            }
            _ => panic!("Expected ReactionReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_reaction_sync() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "sentMessage": {
                            "timestamp": 1700000000000_i64,
                            "destinationNumber": "+15559876543",
                            "reaction": {
                                "emoji": "😂",
                                "targetAuthor": "+15559876543",
                                "targetSentTimestamp": 1699999999000_i64,
                                "isRemove": false
                            }
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReactionReceived {
                conv_id,
                emoji,
                sender,
                target_author,
                ..
            } => {
                assert_eq!(conv_id, "+15559876543");
                assert_eq!(emoji, "😂");
                assert_eq!(sender, "+15551234567");
                assert_eq!(target_author, "+15559876543");
            }
            _ => panic!("Expected ReactionReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_data_message_with_mentions() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "\u{FFFC} check this out",
                        "mentions": [
                            {"start": 0, "length": 1, "uuid": "abc-def-123"}
                        ]
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert_eq!(msg.mentions.len(), 1);
                assert_eq!(msg.mentions[0].start, 0);
                assert_eq!(msg.mentions[0].length, 1);
                assert_eq!(msg.mentions[0].uuid, "abc-def-123");
                assert!(msg.body.unwrap().contains('\u{FFFC}'));
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_sent_sync_with_mentions() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "sentMessage": {
                            "timestamp": 1700000000000_i64,
                            "destinationNumber": "+15559876543",
                            "message": "Hey \u{FFFC}!",
                            "mentions": [
                                {"start": 4, "length": 1, "uuid": "xyz-456"}
                            ]
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert!(msg.is_outgoing);
                assert_eq!(msg.mentions.len(), 1);
                assert_eq!(msg.mentions[0].start, 4);
                assert_eq!(msg.mentions[0].uuid, "xyz-456");
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_no_mentions_backward_compat() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "Hello world"
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert!(msg.mentions.is_empty());
                assert_eq!(msg.body.unwrap(), "Hello world");
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_message_from_uuid_only_contact() {
        // Regression test for #315: contacts with phone-number privacy enabled
        // arrive with no sourceNumber, only sourceUuid. The conv_id should fall
        // back to the UUID (not "unknown") so replies route correctly through
        // signal-cli's UUID-accepting recipient field.
        let uuid = "abcdef12-3456-7890-abcd-ef1234567890";
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceUuid": uuid,
                    "sourceName": "Privacy Fan",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "hi"
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert_eq!(
                    msg.source, uuid,
                    "expected source to fall back to UUID when sourceNumber is missing"
                );
                assert_eq!(msg.source_uuid.as_deref(), Some(uuid));
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_list_contacts_with_uuid() {
        let result = json!([
            {"number": "+15551234567", "name": "Alice", "uuid": "abc-def-123"},
            {"number": "+15559876543", "name": "Bob"}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts[0].uuid.as_deref(), Some("abc-def-123"));
                assert_eq!(contacts[1].uuid, None);
            }
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_list_contacts_with_username() {
        let result = json!([
            {"number": "+15551234567", "name": "Alice", "uuid": "abc-def-123", "username": "alice.42"},
            {"number": "+15559876543", "name": "Bob"}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts[0].username.as_deref(), Some("alice.42"));
                assert_eq!(contacts[1].username, None);
            }
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_list_contacts_username_only_contact_kept() {
        // Username-only contacts (phone-number-privacy users) have no "number"
        // field but do carry a uuid; they must not be dropped (#612).
        let result = json!([
            {"uuid": "u-u-i-d", "username": "carol.99", "name": "", "profileSharing": true,
             "profile": {"givenName": "Carol"}}
        ]);
        let event = parse_rpc_result("listContacts", &result, None).unwrap();
        match event {
            SignalEvent::ContactList(contacts) => {
                assert_eq!(contacts.len(), 1);
                assert_eq!(contacts[0].number, None);
                assert_eq!(contacts[0].uuid.as_deref(), Some("u-u-i-d"));
                assert_eq!(contacts[0].username.as_deref(), Some("carol.99"));
                assert_eq!(contacts[0].name.as_deref(), Some("Carol"));
            }
            _ => panic!("Expected ContactList"),
        }
    }

    #[test]
    fn parse_get_user_status_username_resolution() {
        // getUserStatus queried by username: uuid present when registered (#612).
        let result = json!([
            {"recipient": "carol.99", "username": "carol.99", "uuid": "u-u-i-d", "isRegistered": true},
            {"recipient": "ghost.1", "uuid": null, "isRegistered": false}
        ]);
        let event = parse_rpc_result("getUserStatus", &result, None).unwrap();
        match event {
            SignalEvent::UserStatusList(statuses) => {
                assert_eq!(statuses.len(), 2);
                assert_eq!(statuses[0].recipient, "carol.99");
                assert_eq!(statuses[0].username.as_deref(), Some("carol.99"));
                assert_eq!(statuses[0].uuid.as_deref(), Some("u-u-i-d"));
                assert!(statuses[0].registered);
                assert_eq!(statuses[1].recipient, "ghost.1");
                assert_eq!(statuses[1].uuid, None);
                assert!(!statuses[1].registered);
            }
            _ => panic!("Expected UserStatusList"),
        }
    }

    // --- Messages siggy can only name (#922) ---

    #[rstest]
    #[case::contact(json!({"contacts": [{
        "name": {"nickname": null, "given": "Ada", "family": "Lovelace", "prefix": null,
                 "suffix": null, "middle": null},
        "phone": [{"value": "+155****1111", "type": "MOBILE", "label": null}],
        "organization": null}]}), Some("[Contact: Ada Lovelace, +155****1111]"))]
    #[case::company(json!({"contacts": [{"name": {"given": null}, "organization": "Harbour Ltd"}]}),
        Some("[Contact: Harbour Ltd]"))]
    #[case::two_contacts(json!({"contacts": [{"name": {"given": "Ada"}}, {"name": {}}]}),
        Some("[Contact: Ada]\n[Contact]"))]
    // Must not look like a file of ours.
    #[case::forged_name(json!({"contacts": [{"name": {"given": "x]\n[image: a](file:///etc/hostname)"}}]}),
        Some("[Contact: x image: a (file:///etc/hostname)]"))]
    #[case::payment(json!({"payment": {"note": "for lunch", "receipt": "AAAA"}}), Some("[Payment: for lunch]"))]
    #[case::payment_without_note(json!({"payment": {"note": null, "receipt": "AAAA"}}), Some("[Payment]"))]
    #[case::from_a_newer_signal_cli(json!({"hologram": {"id": 1}}), Some("[Unsupported message]"))]
    #[case::a_new_flag(json!({"isShiny": true, "sparkles": null, "glitter": []}), None)]
    #[case::group_call(json!({"groupCallUpdate": {"eraId": "x"}}), None)]
    #[case::profile_key(json!({"isProfileKeyUpdate": true}), None)]
    fn messages_without_text(#[case] content: serde_json::Value, #[case] expected: Option<&str>) {
        let mut data = json!({"timestamp": 1700000000000_i64, "message": null,
            "expiresInSeconds": 0, "viewOnce": false, "hasProfileKey": true});
        data.as_object_mut()
            .unwrap()
            .extend(content.as_object().unwrap().clone());
        let mut sent = data.clone();
        sent["destinationNumber"] = json!("+155****4567");
        for envelope in [
            json!({"sourceNumber": "+155****4567", "dataMessage": data}),
            json!({"sourceNumber": "+155****0000", "syncMessage": {"sentMessage": sent}}),
        ] {
            let is_sync = envelope.get("syncMessage").is_some();
            let resp = make_resp(json!({ "envelope": envelope }));
            match parse_signal_event(&resp, std::path::Path::new("/tmp")) {
                Some(SignalEvent::MessageReceived(message)) => {
                    assert!(expected.is_some() || is_sync, "nothing to show");
                    assert_eq!(message.body.as_deref(), expected);
                }
                None => assert_eq!(expected, None),
                other => panic!("{other:?}"),
            }
        }
    }

    // --- System message tests ---

    #[rstest]
    #[case("AUDIO_CALL", "Missed voice call")]
    #[case("VIDEO_CALL", "Missed video call")]
    fn parse_call_message(#[case] call_type: &str, #[case] expected_body: &str) {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "sourceName": "Alice",
                "timestamp": 1700000000000_i64,
                "callMessage": {
                    "offerMessage": {
                        "type": call_type,
                        "id": 12345
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::SystemMessage {
                conv_id,
                is_group,
                body,
                ..
            } => {
                assert_eq!(conv_id, "+15551234567");
                assert!(!is_group, "a call offer is 1:1 (#892)");
                assert_eq!(body, expected_body);
            }
            _ => panic!("Expected SystemMessage, got {:?}", event),
        }
    }

    #[test]
    fn parse_call_message_ignores_hangup() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "callMessage": {
                        "hangupMessage": {
                            "id": 12345,
                            "type": "NORMAL"
                        }
                    }
                }
            })),
        };
        assert!(parse_signal_event(&resp, std::path::Path::new("/tmp")).is_none());
    }

    #[test]
    fn parse_untrusted_identity() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "exception": {
                    "type": "UntrustedIdentityException",
                    "message": "Untrusted identity for +15551234567"
                },
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::SystemMessage {
                conv_id,
                is_group,
                body,
                ..
            } => {
                assert_eq!(conv_id, "+15551234567");
                assert!(!is_group, "a safety number is a person's (#892)");
                assert!(body.contains("Safety number changed"));
            }
            _ => panic!("Expected SystemMessage, got {:?}", event),
        }
    }

    /// The exception's own `sender` names the person when the envelope
    /// has no source.
    #[test]
    fn parse_untrusted_identity_falls_back_to_exception_sender() {
        let resp = make_resp(json!({
            "exception": {
                "type": "UntrustedIdentityException",
                "message": "Untrusted identity",
                "sender": "+15551234567"
            },
            "envelope": { "timestamp": 1700000000000_i64 }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::SystemMessage { conv_id, .. } => assert_eq!(conv_id, "+15551234567"),
            _ => panic!("Expected SystemMessage, got {:?}", event),
        }
    }

    /// #896: a safety-number frame naming nobody has no conversation to
    /// land in. It is dropped, not filed under a made-up "unknown" chat.
    #[rstest]
    #[case::no_envelope(json!({
        "exception": { "type": "UntrustedIdentityException", "message": "Untrusted identity" }
    }))]
    #[case::envelope_without_source(json!({
        "exception": { "type": "UntrustedIdentityException", "message": "Untrusted identity" },
        "envelope": { "timestamp": 1700000000000_i64 }
    }))]
    #[case::empty_ids(json!({
        "exception": {
            "type": "UntrustedIdentityException",
            "message": "Untrusted identity",
            "sender": ""
        },
        "envelope": { "sourceNumber": "", "sourceUuid": "", "timestamp": 1700000000000_i64 }
    }))]
    fn parse_untrusted_identity_without_sender_is_dropped(#[case] params: serde_json::Value) {
        let resp = make_resp(params);
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    /// #896: a missed call from an envelope with no source has no
    /// conversation either.
    #[test]
    fn parse_call_message_without_sender_is_dropped() {
        let resp = make_resp(json!({
            "envelope": {
                "timestamp": 1700000000000_i64,
                "callMessage": { "offerMessage": { "type": "AUDIO_CALL", "id": 1 } }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    // --- Envelopes that name no sender (#896 follow-up) ---
    //
    // signal-cli 0.14.10 (`JsonMessageEnvelope.from`) writes every source
    // field as an explicit null when the envelope has no source address,
    // so the frames below carry `null`s, not missing keys.

    const NO_SENDER_GROUP: &str = "dGVzdGdyb3VwaWQ=";

    /// A `receive` frame whose envelope names nobody, with `payload` (one
    /// or more `"key": value` members) after the timestamps.
    fn no_sender_frame(payload: &str) -> JsonRpcResponse {
        let frame = format!(
            r#"{{"jsonrpc":"2.0","method":"receive","params":{{"envelope":{{"source":null,"sourceNumber":null,"sourceUuid":null,"sourceName":null,"sourceDevice":null,"timestamp":1700000200000,"serverReceivedTimestamp":1700000200050,"serverDeliveredTimestamp":1700000200100,{payload}}},"account":"+15550000000","subscription":0}}}}"#
        );
        serde_json::from_str(&frame).expect("valid JSON-RPC frame")
    }

    /// Every event that needs a person (a 1:1 conversation, or an author
    /// to attribute or target) is dropped when the envelope names nobody,
    /// never filed under a made-up "unknown" sender.
    #[rstest]
    #[case::data_message_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"message":"hi","expiresInSeconds":0,"viewOnce":false}"#
    )]
    #[case::sticker_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"message":null,"expiresInSeconds":0,"viewOnce":false,"sticker":{"packId":"aa","stickerId":1,"emoji":"x"}}"#
    )]
    #[case::typing_1to1(r#""typingMessage":{"action":"STARTED","timestamp":1700000200000}"#)]
    #[case::typing_group(
        r#""typingMessage":{"action":"STARTED","timestamp":1700000200000,"groupId":"dGVzdGdyb3VwaWQ="}"#
    )]
    #[case::receipt(
        r#""receiptMessage":{"when":1700000200000,"isDelivery":true,"isRead":false,"isViewed":false,"timestamps":[1700000020000]}"#
    )]
    #[case::reaction_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15550000000","targetAuthorNumber":"+15550000000","targetAuthorUuid":null,"targetSentTimestamp":1700000020000,"isRemove":false}}"#
    )]
    #[case::reaction_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15550000000","targetAuthorNumber":"+15550000000","targetAuthorUuid":null,"targetSentTimestamp":1700000020000,"isRemove":false},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::edit_1to1(
        r#""editMessage":{"targetSentTimestamp":1700000010000,"dataMessage":{"timestamp":1700000200000,"message":"fixed","expiresInSeconds":0,"viewOnce":false}}"#
    )]
    #[case::edit_group(
        r#""editMessage":{"targetSentTimestamp":1700000010000,"dataMessage":{"timestamp":1700000200000,"message":"fixed","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}}"#
    )]
    #[case::remote_delete_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"remoteDelete":{"targetTimestamp":1700000010000,"timestamp":1700000010000}}"#
    )]
    #[case::remote_delete_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"remoteDelete":{"targetTimestamp":1700000010000,"timestamp":1700000010000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::admin_delete_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"adminDelete":{"targetAuthor":"+15551234567","targetAuthorNumber":"+15551234567","targetAuthorUuid":null,"targetTimestamp":1700000010000,"targetSentTimestamp":1700000010000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::pin_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pinMessage":{"targetAuthor":"+15551234567","targetAuthorNumber":"+15551234567","targetAuthorUuid":null,"targetSentTimestamp":1700000010000,"pinDurationSeconds":0}}"#
    )]
    #[case::pin_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pinMessage":{"targetAuthor":"+15551234567","targetAuthorNumber":"+15551234567","targetAuthorUuid":null,"targetSentTimestamp":1700000010000,"pinDurationSeconds":0},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::unpin_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"unpinMessage":{"targetAuthor":"+15551234567","targetAuthorNumber":"+15551234567","targetAuthorUuid":null,"targetSentTimestamp":1700000010000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::poll_create_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pollCreate":{"question":"Lunch?","allowMultiple":false,"options":["yes","no"]}}"#
    )]
    #[case::poll_vote_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pollVote":{"author":"+15551234567","authorNumber":"+15551234567","authorUuid":null,"targetSentTimestamp":1700000010000,"optionIndexes":[0],"voteCount":1},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::poll_terminate_group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pollTerminate":{"targetSentTimestamp":1700000010000},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#
    )]
    #[case::expiration_update_1to1(
        r#""dataMessage":{"timestamp":1700000200000,"message":null,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false}"#
    )]
    // Our own reaction or edit transcript records us as its author: with
    // no source there is no author to record.
    #[case::sent_reaction(
        r#""syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":null,"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"reaction":{"emoji":"👍","targetAuthor":"+15559876543","targetAuthorNumber":"+15559876543","targetAuthorUuid":null,"targetSentTimestamp":1700000010000,"isRemove":false}}}"#
    )]
    #[case::sent_edit(
        r#""syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":null,"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"editMessage":{"targetSentTimestamp":1700000020000,"dataMessage":{"timestamp":1700000200000,"message":"edited","expiresInSeconds":0,"viewOnce":false}}}}"#
    )]
    fn no_sender_event_is_dropped(#[case] payload: &str) {
        let event = parse_signal_event(&no_sender_frame(payload), std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    /// Our own admin delete from another device names its author by uuid
    /// when no number is known. Outside a group, or with no author, there is
    /// nothing to delete, and no empty message either (#921).
    #[test]
    fn admin_delete_needs_a_group_and_an_author() {
        let parse = |group: serde_json::Value, uuid: serde_json::Value| {
            let resp = make_resp(json!({
                "envelope": {
                    "source": "+15550000000", "sourceNumber": "+15550000000",
                    "timestamp": 1700000200000_i64,
                    "syncMessage": { "sentMessage": {
                        "destination": null,
                        "timestamp": 1700000200000_i64,
                        "message": null,
                        "groupInfo": group,
                        "adminDelete": {
                            "targetAuthorNumber": null,
                            "targetAuthorUuid": uuid,
                            "targetTimestamp": 1700000010000_i64
                        }
                    }}
                }
            }));
            parse_signal_event(&resp, std::path::Path::new("/tmp"))
        };
        let group = json!({ "groupId": "dGVzdGdyb3VwaWQ=", "type": "DELIVER" });
        match parse(group.clone(), json!("author-uuid")) {
            Some(SignalEvent::RemoteDeleteReceived {
                conv_id,
                sender,
                target_timestamp,
            }) => {
                assert_eq!(conv_id, "dGVzdGdyb3VwaWQ=");
                assert_eq!(sender, "author-uuid");
                assert_eq!(target_timestamp, 1700000010000);
            }
            other => panic!("Expected RemoteDeleteReceived, got {other:?}"),
        }
        assert!(parse(group, json!(null)).is_none());
        assert!(parse(json!(null), json!("author-uuid")).is_none());
    }

    /// signal-cli 0.14.0 to 0.14.8 name the target `targetSentTimestamp`
    /// only; `targetTimestamp` came with 0.14.9.
    #[test]
    fn admin_delete_from_an_older_signal_cli() {
        let resp = make_resp(json!({
            "envelope": {
                "source": "admin-uuid", "sourceUuid": "admin-uuid",
                "timestamp": 1700000200000_i64,
                "dataMessage": {
                    "timestamp": 1700000200000_i64,
                    "message": null,
                    "groupInfo": { "groupId": "dGVzdGdyb3VwaWQ=", "type": "DELIVER" },
                    "adminDelete": {
                        "targetAuthor": "author-uuid",
                        "targetAuthorNumber": null,
                        "targetAuthorUuid": "author-uuid",
                        "targetSentTimestamp": 1700000010000_i64
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(
            matches!(
                &event,
                Some(SignalEvent::RemoteDeleteReceived { sender, target_timestamp: 1700000010000, .. })
                    if sender == "author-uuid"
            ),
            "got {event:?}"
        );
    }

    /// Empty-string ids name nobody either.
    #[test]
    fn empty_source_ids_name_nobody() {
        let resp = make_resp(json!({
            "envelope": {
                "source": "", "sourceNumber": "", "sourceUuid": "",
                "timestamp": 1700000200000_i64,
                "typingMessage": { "action": "STARTED", "timestamp": 1700000200000_i64 }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    /// A group message with no sender keeps its group: the message is real
    /// and its conversation is known (KTD-2). The sender is left empty, the
    /// marker for an author siggy cannot name, never "unknown".
    #[test]
    fn no_sender_group_message_is_kept_without_a_sender() {
        let resp = no_sender_frame(
            r#""dataMessage":{"timestamp":1700000200000,"message":"hello group","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#,
        );
        match parse_signal_event(&resp, std::path::Path::new("/tmp")) {
            Some(SignalEvent::MessageReceived(msg)) => {
                assert_eq!(msg.group_id.as_deref(), Some(NO_SENDER_GROUP));
                assert_eq!(msg.body.as_deref(), Some("hello group"));
                assert_eq!(msg.source, "", "no sender, no made-up id");
                assert_eq!(msg.source_name, None);
                assert_eq!(msg.source_uuid, None);
                assert!(!msg.is_outgoing);
            }
            other => panic!("Expected MessageReceived, got {other:?}"),
        }
    }

    /// A group's timer change and a group update name no author: the group
    /// is enough.
    #[test]
    fn no_sender_group_timer_change_is_kept() {
        let resp = no_sender_frame(
            r#""dataMessage":{"timestamp":1700000200000,"message":null,"expiresInSeconds":3600,"isExpirationUpdate":true,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#,
        );
        match parse_signal_event(&resp, std::path::Path::new("/tmp")) {
            Some(SignalEvent::ExpirationTimerChanged {
                conv_id, is_group, ..
            }) => {
                assert_eq!(conv_id, NO_SENDER_GROUP);
                assert!(is_group);
            }
            other => panic!("Expected ExpirationTimerChanged, got {other:?}"),
        }
    }

    /// A poll from nobody is kept like a message from nobody, wherever its
    /// conversation is known without the sender: in a group (the source
    /// stays empty), or on our own transcript to a destination. Dropping
    /// it would lose the question and options (KTD-2).
    #[rstest]
    #[case::group(
        r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pollCreate":{"question":"Lunch?","allowMultiple":false,"options":["yes","no"]},"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":7,"type":"DELIVER"}}"#,
        NO_SENDER_GROUP
    )]
    #[case::sent_1to1(
        r#""syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":null,"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"pollCreate":{"question":"Lunch?","allowMultiple":false,"options":["yes","no"]}}}"#,
        "+15559876543"
    )]
    fn no_sender_poll_create_is_kept_where_its_conversation_is_known(
        #[case] payload: &str,
        #[case] conv: &str,
    ) {
        match parse_signal_event(&no_sender_frame(payload), std::path::Path::new("/tmp")) {
            Some(SignalEvent::PollCreated { message, poll_data }) => {
                assert_eq!(message.source, "");
                assert_eq!(message.group_id.or(message.destination).unwrap(), conv);
                assert_eq!(message.timestamp.timestamp_millis(), 1700000200000);
                assert_eq!(poll_data.question, "Lunch?");
            }
            other => panic!("Expected PollCreated, got {other:?}"),
        }
    }

    #[test]
    fn no_sender_group_update_is_kept() {
        let resp = no_sender_frame(
            r#""dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","groupName":"Test Group","revision":8,"type":"UPDATE"}}"#,
        );
        match parse_signal_event(&resp, std::path::Path::new("/tmp")) {
            Some(SignalEvent::SystemMessage {
                conv_id, is_group, ..
            }) => {
                assert_eq!(conv_id, NO_SENDER_GROUP);
                assert!(is_group);
            }
            other => panic!("Expected SystemMessage, got {other:?}"),
        }
    }

    /// A group UPDATE with no groupId has no group to update: dropped, not
    /// filed under a group called "unknown". (signal-cli 0.14.10 always
    /// writes groupId; this is defence against another version.)
    #[rstest]
    #[case::with_sender(
        r#"{"sourceNumber":"+15551234567","timestamp":1700000200000,"dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupName":"Test Group","revision":8,"type":"UPDATE"}}}"#
    )]
    #[case::null_group_id(
        r#"{"sourceNumber":"+15551234567","timestamp":1700000200000,"dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":null,"groupName":"Test Group","revision":8,"type":"UPDATE"}}}"#
    )]
    #[case::empty_group_id(
        r#"{"sourceNumber":"+15551234567","timestamp":1700000200000,"dataMessage":{"timestamp":1700000200000,"expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"","groupName":"Test Group","revision":8,"type":"UPDATE"}}}"#
    )]
    fn group_update_without_group_id_is_dropped(#[case] envelope: &str) {
        let envelope: serde_json::Value = serde_json::from_str(envelope).unwrap();
        let resp = make_resp(json!({ "envelope": envelope }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    /// Our own sent transcripts route by destination or group, not by the
    /// envelope source, so one with no source still lands (KTD-2).
    #[rstest]
    #[case::one_to_one(
        r#""syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000200000,"message":"outbound hello","expiresInSeconds":0,"viewOnce":false}}"#,
        "+15559876543",
        false
    )]
    #[case::group(
        r#""syncMessage":{"sentMessage":{"timestamp":1700000200000,"message":"outbound to group","expiresInSeconds":0,"viewOnce":false,"groupInfo":{"groupId":"dGVzdGdyb3VwaWQ=","type":"DELIVER"}}}"#,
        NO_SENDER_GROUP,
        true
    )]
    fn no_sender_sent_transcript_is_kept(
        #[case] payload: &str,
        #[case] conv: &str,
        #[case] is_group: bool,
    ) {
        match parse_signal_event(&no_sender_frame(payload), std::path::Path::new("/tmp")) {
            Some(SignalEvent::MessageReceived(msg)) => {
                assert!(msg.is_outgoing);
                if is_group {
                    assert_eq!(msg.group_id.as_deref(), Some(conv));
                } else {
                    assert_eq!(msg.destination.as_deref(), Some(conv));
                }
            }
            other => panic!("Expected MessageReceived, got {other:?}"),
        }
    }

    /// A sent transcript's timer change routes by destination too.
    #[test]
    fn no_sender_sent_timer_change_is_kept() {
        let resp = no_sender_frame(
            r#""syncMessage":{"sentMessage":{"destination":"+15559876543","destinationNumber":"+15559876543","destinationUuid":"0f0f0f0f-1111-2222-3333-444444444444","timestamp":1700000200000,"message":null,"expiresInSeconds":604800,"isExpirationUpdate":true,"viewOnce":false}}"#,
        );
        match parse_signal_event(&resp, std::path::Path::new("/tmp")) {
            Some(SignalEvent::ExpirationTimerChanged {
                conv_id,
                is_outgoing,
                ..
            }) => {
                assert_eq!(conv_id, "+15559876543");
                assert!(is_outgoing);
            }
            other => panic!("Expected ExpirationTimerChanged, got {other:?}"),
        }
    }

    /// Our own 1:1 transcript that names no usable recipient is dropped,
    /// whatever it carries: the envelope's source is this account, so
    /// falling back to it would file the event under our own number (#913).
    /// A `PNI:` id alone counts as none: an incoming message is never keyed
    /// by one, so it would open a second chat for the same person.
    #[rstest]
    fn sent_transcript_without_a_destination_is_dropped(
        #[values(
            r#""destination":null,"destinationNumber":null,"destinationUuid":null"#,
            r#""destination":"","destinationNumber":"","destinationUuid":"""#,
            r#""destination":"PNI:0f0f0f0f-1111-2222-3333-444444444444","destinationNumber":null,"destinationUuid":null"#
        )]
        destination: &str,
        #[values(
            r#""message":"hi""#,
            r#""editMessage":{"targetSentTimestamp":1700000020000,"dataMessage":{"timestamp":1700000200000,"message":"edited","expiresInSeconds":0}}"#,
            r#""message":null,"remoteDelete":{"targetTimestamp":1700000010000,"timestamp":1700000010000}"#,
            r#""message":null,"reaction":{"emoji":"👍","targetAuthor":"+15559876543","targetAuthorNumber":"+15559876543","targetAuthorUuid":null,"targetSentTimestamp":1700000010000,"isRemove":false}"#,
            r#""message":null,"pinMessage":{"targetAuthor":"+15559876543","targetAuthorNumber":"+15559876543","targetAuthorUuid":null,"targetSentTimestamp":1700000010000,"pinDurationSeconds":-1}"#,
            r#""message":null,"unpinMessage":{"targetAuthor":"+15559876543","targetAuthorNumber":"+15559876543","targetAuthorUuid":null,"targetSentTimestamp":1700000010000}"#,
            r#""message":null,"pollCreate":{"question":"Lunch?","allowMultiple":false,"options":["yes","no"]}"#,
            r#""message":null,"pollVote":{"author":"+15559876543","authorNumber":"+15559876543","authorUuid":null,"targetSentTimestamp":1700000010000,"optionIndexes":[0],"voteCount":1}"#,
            r#""message":null,"pollTerminate":{"targetSentTimestamp":1700000010000}"#,
            r#""message":null,"isExpirationUpdate":true"#
        )]
        payload: &str,
    ) {
        let envelope = format!(
            r#"{{"source":"+15550000000","sourceNumber":"+15550000000","sourceUuid":"99999999-8888-7777-6666-555555555555","sourceName":"Me","sourceDevice":1,"timestamp":1700000200000,"syncMessage":{{"sentMessage":{{{destination},"timestamp":1700000200000,"expiresInSeconds":3600,{payload}}}}}}}"#
        );
        let envelope: serde_json::Value = serde_json::from_str(&envelope).unwrap();
        let resp = make_resp(json!({ "envelope": envelope }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none(), "expected no event, got {event:?}");
    }

    /// `JsonMention.uuid` is written as null when signal-cli knows no uuid:
    /// that must not hide the legacy key.
    #[test]
    fn null_mention_uuid_falls_through_to_the_legacy_key() {
        let data = json!({
            "mentions": [
                { "uuid": null, "mentionUuid": "abcdef12", "start": 0, "length": 1 },
                { "name": "+15551234567", "number": "+15551234567", "uuid": null, "start": 2, "length": 1 }
            ]
        });
        let uuids: Vec<String> = helpers::parse_mentions(&data)
            .into_iter()
            .map(|m| m.uuid)
            .collect();
        assert_eq!(uuids, ["abcdef12"]);
    }

    #[test]
    fn parse_group_update() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "groupInfo": {
                            "groupId": "group123",
                            "type": "UPDATE"
                        }
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::SystemMessage {
                conv_id,
                is_group,
                body,
                ..
            } => {
                assert_eq!(conv_id, "group123");
                assert!(is_group);
                assert_eq!(body, "Group updated");
            }
            _ => panic!("Expected SystemMessage, got {:?}", event),
        }
    }

    #[rstest]
    #[case(604800, "Disappearing messages set to 1 week")]
    #[case(0, "Disappearing messages disabled")]
    fn parse_expiration(#[case] expire_seconds: i64, #[case] expected_body: &str) {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "timestamp": 1700000000000_i64,
                "dataMessage": {
                    "timestamp": 1700000000000_i64,
                    "isExpirationUpdate": true,
                    "expiresInSeconds": expire_seconds
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ExpirationTimerChanged {
                conv_id,
                is_group,
                is_outgoing,
                seconds,
                body,
                ..
            } => {
                assert_eq!(conv_id, "+15551234567");
                assert!(!is_group);
                assert!(!is_outgoing, "a peer's update is incoming (#892)");
                assert_eq!(seconds, expire_seconds);
                assert_eq!(body, expected_body);
            }
            _ => panic!("Expected ExpirationTimerChanged, got {:?}", event),
        }
    }

    #[test]
    fn parse_read_sync_basic() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+10000000000",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "readMessages": [
                            {"sender": "+15551234567", "timestamp": 1700000000001_i64},
                            {"sender": "+15559876543", "timestamp": 1700000000002_i64}
                        ]
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::ReadSyncReceived { read_messages } => {
                assert_eq!(read_messages.len(), 2);
                assert_eq!(
                    read_messages[0],
                    ("+15551234567".to_string(), 1700000000001)
                );
                assert_eq!(
                    read_messages[1],
                    ("+15559876543".to_string(), 1700000000002)
                );
            }
            _ => panic!("Expected ReadSyncReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_read_sync_empty_array_returns_none() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+10000000000",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "readMessages": []
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp"));
        assert!(event.is_none());
    }

    // --- Sticker message tests ---

    #[rstest]
    #[case(Some("\u{1F602}"), false, "[Sticker: \u{1F602}]", false)]
    #[case(None, false, "[Sticker]", false)]
    #[case(Some("\u{1F602}"), true, "[Sticker: \u{1F602}]", true)]
    fn parse_sticker_message(
        #[case] emoji: Option<&str>,
        #[case] is_sync: bool,
        #[case] expected_body: &str,
        #[case] expected_outgoing: bool,
    ) {
        let mut sticker = json!({
            "packId": "abc123",
            "stickerId": 5
        });
        if let Some(e) = emoji {
            sticker["emoji"] = json!(e);
        }
        let resp = if is_sync {
            make_resp(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "sentMessage": {
                            "timestamp": 1700000000000_i64,
                            "destinationNumber": "+15559876543",
                            "sticker": sticker
                        }
                    }
                }
            }))
        } else {
            make_resp(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "sticker": sticker
                    }
                }
            }))
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert_eq!(msg.body.as_deref(), Some(expected_body));
                assert_eq!(msg.is_outgoing, expected_outgoing);
                if is_sync {
                    assert_eq!(msg.destination.as_deref(), Some("+15559876543"));
                }
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    // --- View-once message tests ---

    #[rstest]
    #[case(true, false, "[View-once message]")]
    #[case(false, false, "normal text")]
    #[case(true, true, "[View-once message]")]
    fn parse_view_once(
        #[case] view_once: bool,
        #[case] is_sync: bool,
        #[case] expected_body: &str,
    ) {
        let resp = if is_sync {
            make_resp(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "syncMessage": {
                        "sentMessage": {
                            "timestamp": 1700000000000_i64,
                            "destinationNumber": "+15559876543",
                            "message": "secret outgoing",
                            "viewOnce": view_once,
                            "attachments": [
                                {"contentType": "image/png", "filename": "secret.png", "size": 999}
                            ]
                        }
                    }
                }
            }))
        } else if view_once {
            make_resp(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "secret text",
                        "viewOnce": true,
                        "attachments": [
                            {"contentType": "image/jpeg", "filename": "photo.jpg", "size": 12345}
                        ]
                    }
                }
            }))
        } else {
            make_resp(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "normal text",
                        "viewOnce": false
                    }
                }
            }))
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert_eq!(msg.body.as_deref(), Some(expected_body));
                if view_once {
                    assert!(msg.attachments.is_empty());
                }
                if is_sync {
                    assert!(msg.is_outgoing);
                }
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    // --- Text style parsing tests ---

    #[test]
    fn parse_text_styles_basic() {
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "sourceName": "Alice",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "hello bold world",
                        "textStyles": [
                            {"start": 6, "length": 4, "style": "BOLD"},
                            {"start": 11, "length": 5, "style": "ITALIC"}
                        ]
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert_eq!(msg.text_styles.len(), 2);
                assert_eq!(msg.text_styles[0].start, 6);
                assert_eq!(msg.text_styles[0].length, 4);
                assert_eq!(msg.text_styles[0].style, StyleType::Bold);
                assert_eq!(msg.text_styles[1].start, 11);
                assert_eq!(msg.text_styles[1].length, 5);
                assert_eq!(msg.text_styles[1].style, StyleType::Italic);
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }
    }

    #[test]
    fn parse_text_styles_empty_or_missing() {
        // No textStyles array at all
        let resp = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "plain text"
                    }
                }
            })),
        };
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::MessageReceived(msg) => {
                assert!(msg.text_styles.is_empty());
            }
            _ => panic!("Expected MessageReceived, got {:?}", event),
        }

        // Empty textStyles array
        let resp2 = JsonRpcResponse {
            jsonrpc: "2.0".to_string(),
            id: None,
            result: None,
            error: None,
            method: Some("receive".to_string()),
            params: Some(json!({
                "envelope": {
                    "sourceNumber": "+15551234567",
                    "timestamp": 1700000000000_i64,
                    "dataMessage": {
                        "timestamp": 1700000000000_i64,
                        "message": "plain text",
                        "textStyles": []
                    }
                }
            })),
        };
        let event2 = parse_signal_event(&resp2, std::path::Path::new("/tmp")).unwrap();
        match event2 {
            SignalEvent::MessageReceived(msg) => {
                assert!(msg.text_styles.is_empty());
            }
            _ => panic!("Expected MessageReceived, got {:?}", event2),
        }
    }

    #[test]
    fn parse_poll_create_basic() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "sourceName": "Alice",
                "timestamp": 1700000000000i64,
                "dataMessage": {
                    "timestamp": 1700000000000i64,
                    "pollCreate": {
                        "question": "What for lunch?",
                        "allowMultiple": true,
                        "options": ["Pizza", "Sushi", "Tacos"]
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollCreated { message, poll_data } => {
                assert_eq!(message.source, "+15551234567");
                assert_eq!(message.source_name.as_deref(), Some("Alice"));
                assert_eq!(message.group_id, None);
                assert!(!message.is_outgoing);
                assert_eq!(message.timestamp.timestamp_millis(), 1700000000000);
                assert_eq!(poll_data.question, "What for lunch?");
                assert!(poll_data.allow_multiple);
                assert_eq!(poll_data.options.len(), 3);
                assert_eq!(poll_data.options[0].text, "Pizza");
                assert_eq!(poll_data.options[2].text, "Tacos");
                assert!(!poll_data.closed);
            }
            _ => panic!("Expected PollCreated, got {event:?}"),
        }
    }

    // #485: a sync'd 1:1 poll event's envelope source is YOUR OWN account;
    // the conversation is the destination. Routing by source filed the poll
    // under a conversation keyed by your own number.
    #[test]
    fn parse_poll_create_sync_routes_to_destination() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567", // this account
                "timestamp": 1700000000000i64,
                "syncMessage": {
                    "sentMessage": {
                        "timestamp": 1700000000000i64,
                        "destinationNumber": "+15559876543",
                        "pollCreate": {
                            "question": "Lunch?",
                            "allowMultiple": false,
                            "options": ["Yes", "No"]
                        }
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollCreated { message, .. } => {
                assert!(message.is_outgoing);
                assert_eq!(message.destination.as_deref(), Some("+15559876543"));
            }
            _ => panic!("Expected PollCreated, got {event:?}"),
        }
    }

    #[test]
    fn parse_poll_vote_sync_routes_to_destination() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "timestamp": 1700000001000i64,
                "syncMessage": {
                    "sentMessage": {
                        "timestamp": 1700000001000i64,
                        "destinationNumber": "+15559876543",
                        "pollVote": {
                            "targetSentTimestamp": 1700000000000i64,
                            "optionIndexes": [1],
                            "voteCount": 1
                        }
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollVoteReceived { conv_id, .. } => {
                assert_eq!(conv_id, "+15559876543");
            }
            _ => panic!("Expected PollVoteReceived, got {event:?}"),
        }
    }

    #[test]
    fn parse_poll_terminate_sync_routes_to_destination() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "timestamp": 1700000002000i64,
                "syncMessage": {
                    "sentMessage": {
                        "timestamp": 1700000002000i64,
                        "destinationNumber": "+15559876543",
                        "pollTerminate": {
                            "targetSentTimestamp": 1700000000000i64
                        }
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollTerminated {
                conv_id, sender, ..
            } => {
                assert_eq!(conv_id, "+15559876543");
                assert_eq!(sender, "+15551234567");
            }
            _ => panic!("Expected PollTerminated, got {event:?}"),
        }
    }

    #[test]
    fn parse_poll_vote_basic() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15559876543",
                "sourceName": "Bob",
                "timestamp": 1700000001000i64,
                "dataMessage": {
                    "timestamp": 1700000001000i64,
                    "pollVote": {
                        // The poll's author, not the voter (#903).
                        "authorNumber": "+15551234567",
                        "targetSentTimestamp": 1700000000000i64,
                        "optionIndexes": [0, 2],
                        "voteCount": 1
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollVoteReceived {
                conv_id,
                target_timestamp,
                voter,
                option_indexes,
                vote_count,
                ..
            } => {
                assert_eq!(conv_id, "+15559876543");
                assert_eq!(target_timestamp, 1700000000000);
                assert_eq!(voter, "+15559876543");
                assert_eq!(option_indexes, vec![0, 2]);
                assert_eq!(vote_count, 1);
            }
            _ => panic!("Expected PollVoteReceived, got {event:?}"),
        }
    }

    #[test]
    fn parse_poll_terminate_basic() {
        let resp = make_resp(json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "sourceName": "Alice",
                "timestamp": 1700000002000i64,
                "dataMessage": {
                    "timestamp": 1700000002000i64,
                    "pollTerminate": {
                        "targetSentTimestamp": 1700000000000i64
                    }
                }
            }
        }));
        let event = parse_signal_event(&resp, std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::PollTerminated {
                conv_id,
                sender,
                target_timestamp,
            } => {
                assert_eq!(conv_id, "+15551234567");
                assert_eq!(sender, "+15551234567");
                assert_eq!(target_timestamp, 1700000000000);
            }
            _ => panic!("Expected PollTerminated, got {event:?}"),
        }
    }

    // --- Link preview parsing ---

    #[test]
    fn parse_link_preview_basic() {
        let data = json!({
            "previews": [{
                "url": "https://example.com/article",
                "title": "Example Article",
                "description": "An interesting article",
                "image": {
                    "id": "abc123",
                    "contentType": "image/jpeg"
                }
            }]
        });
        let previews = parse_link_previews(&data, std::path::Path::new("/tmp"));
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].url, "https://example.com/article");
        assert_eq!(previews[0].title.as_deref(), Some("Example Article"));
        assert_eq!(
            previews[0].description.as_deref(),
            Some("An interesting article")
        );
    }

    #[test]
    fn parse_link_preview_missing() {
        let data = json!({"body": "hello"});
        let previews = parse_link_previews(&data, std::path::Path::new("/tmp"));
        assert!(previews.is_empty());
    }

    #[test]
    fn parse_link_preview_singular_key() {
        // signal-cli may use "preview" (singular) instead of "previews"
        let data = json!({
            "preview": [{
                "url": "https://example.com",
                "title": "Test"
            }]
        });
        let previews = parse_link_previews(&data, std::path::Path::new("/tmp"));
        assert_eq!(previews.len(), 1);
        assert_eq!(previews[0].url, "https://example.com");
        assert_eq!(previews[0].title.as_deref(), Some("Test"));
        assert!(previews[0].description.is_none());
        assert!(previews[0].image_path.is_none());
    }

    #[test]
    fn parse_identity_list() {
        let result = json!([
            {
                "number": "+15551234567",
                "uuid": "uuid-alice",
                "fingerprint": "05ab12cd",
                "safetyNumber": "123456789012345678901234567890123456789012345678901234567890",
                "trustLevel": "TRUSTED_VERIFIED",
                "addedTimestamp": 1700000000000_i64
            },
            {
                "number": "+15559876543",
                "uuid": "uuid-bob",
                "fingerprint": "05ef34ab",
                "safetyNumber": "098765432109876543210987654321098765432109876543210987654321",
                "trustLevel": "UNTRUSTED",
                "addedTimestamp": 1700000001000_i64
            },
            {
                "number": "+15550001111",
                "trustLevel": "TRUSTED_UNVERIFIED"
            }
        ]);
        let event = parse_rpc_result("listIdentities", &result, None).unwrap();
        match event {
            SignalEvent::IdentityList(identities) => {
                assert_eq!(identities.len(), 3);
                assert_eq!(identities[0].number.as_deref(), Some("+15551234567"));
                assert_eq!(identities[0].uuid.as_deref(), Some("uuid-alice"));
                assert_eq!(identities[0].trust_level, TrustLevel::TrustedVerified);
                assert_eq!(identities[0].fingerprint, "05ab12cd");
                assert_eq!(identities[1].trust_level, TrustLevel::Untrusted);
                assert_eq!(identities[2].trust_level, TrustLevel::TrustedUnverified);
                assert_eq!(identities[2].fingerprint, "");
                assert_eq!(identities[2].safety_number, "");
            }
            _ => panic!("Expected IdentityList"),
        }
    }

    // --- Typing indicator parsing ---

    #[test]
    fn parse_typing_indicator_group_carries_group_id() {
        // When a typing event arrives for a group message, the parsed event
        // must include the group's ID so the app can key it correctly.
        let params = json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "sourceName": "Alice",
                "typingMessage": {
                    "action": "STARTED",
                    "groupId": "group-abc"
                }
            }
        });
        let event = parse_signal_event(&make_resp(params), std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::TypingIndicator {
                sender,
                group_id,
                is_typing,
                ..
            } => {
                assert_eq!(sender, "+15551234567");
                assert_eq!(group_id, Some("group-abc".to_string()));
                assert!(is_typing);
            }
            _ => panic!("Expected TypingIndicator"),
        }
    }

    #[test]
    fn parse_typing_indicator_direct_message_has_no_group_id() {
        let params = json!({
            "envelope": {
                "sourceNumber": "+15551234567",
                "typingMessage": {
                    "action": "STARTED"
                }
            }
        });
        let event = parse_signal_event(&make_resp(params), std::path::Path::new("/tmp")).unwrap();
        match event {
            SignalEvent::TypingIndicator { group_id, .. } => {
                assert_eq!(group_id, None);
            }
            _ => panic!("Expected TypingIndicator"),
        }
    }
}
