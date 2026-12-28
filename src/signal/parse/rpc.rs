//! RPC response parser: handles correlated responses for methods we sent
//! (listContacts, listGroups, listIdentities, etc) and dispatches to the
//! per-method shape converter.

use crate::signal::types::*;

/// `given family`, either alone, or `None` when both are blank: how
/// signal-cli joins contact, nickname and profile name parts.
fn join_name_parts(given: Option<&str>, family: Option<&str>) -> Option<String> {
    let given = given.map(str::trim).filter(|s| !s.is_empty());
    let family = family.map(str::trim).filter(|s| !s.is_empty());
    match (given, family) {
        (Some(g), Some(f)) => Some(format!("{g} {f}")),
        (Some(one), None) | (None, Some(one)) => Some(one.to_string()),
        (None, None) => None,
    }
}

fn str_field<'a>(obj: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(|v| v.as_str())
}

/// The name the user gave a listContacts entry (signal-cli 0.14.10
/// `JsonContact`): the nickname (`nickGivenName`/`nickFamilyName`), else
/// the contact name (`name`, signal-cli's given + family join). A legacy
/// top-level `contactName` is read last. `None` when the user named them
/// nothing.
fn contact_assigned_name(obj: &serde_json::Value) -> Option<String> {
    join_name_parts(
        str_field(obj, "nickGivenName"),
        str_field(obj, "nickFamilyName"),
    )
    .or_else(|| join_name_parts(str_field(obj, "name"), None))
    .or_else(|| join_name_parts(str_field(obj, "contactName"), None))
}

/// The person's own Signal profile name: the nested `profile` object's
/// given + family name, else a legacy top-level `profileName`.
fn profile_display_name(obj: &serde_json::Value) -> Option<String> {
    obj.get("profile")
        .and_then(|p| join_name_parts(str_field(p, "givenName"), str_field(p, "familyName")))
        .or_else(|| join_name_parts(str_field(obj, "profileName"), None))
}

/// What the `listContacts` request for our own profile is pending as, so that
/// its answer isn't taken for the contact list (#917).
pub const OWN_PROFILE: &str = "own profile";

/// What a `listGroups` request is pending as once we have changed a group
/// after it was sent. signal-cli answers in any order, so the list may have
/// been read before the change. It is dropped, and `handlers::undo` asks for
/// a new one.
pub const OLDER_GROUPS: &str = "listGroups before a change";

pub fn parse_rpc_result(
    method: &str,
    result: &serde_json::Value,
    rpc_id: Option<&str>,
) -> Option<SignalEvent> {
    match method {
        "send" => {
            let id = rpc_id?.to_string();
            // signal-cli send response includes result.timestamp (server-assigned ms epoch)
            let server_ts = result
                .get("timestamp")
                .and_then(|v| v.as_i64())
                .or_else(|| result.as_i64())
                .unwrap_or(0);
            Some(SignalEvent::SendTimestamp {
                token: SendToken::new(id),
                server_ts,
            })
        }
        "listContacts" => {
            let arr = result.as_array()?;
            let contacts: Vec<Contact> = arr
                .iter()
                .filter_map(|obj| {
                    // signal-cli lists every recipient its contact filter
                    // passes, which a stranger who sent one timed message
                    // also passes (RecipientStore.SQL_IS_CONTACT). Keep only
                    // contacts: a contact-assigned name, or profile sharing
                    // (an accepted chat, here or on another device), or a
                    // request becomes accepted at the next sync (#887).
                    let contact_name = contact_assigned_name(obj);
                    let profile_sharing = obj
                        .get("profileSharing")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if contact_name.is_none() && !profile_sharing {
                        return None;
                    }
                    let number = obj
                        .get("number")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    // Contact name first, profile name as the fallback: the
                    // order signal-cli's own `sourceName` uses (#887).
                    let name = contact_name.or_else(|| profile_display_name(obj));
                    let uuid = obj
                        .get("uuid")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let username = obj
                        .get("username")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                    // Username-only contacts have no number; keep them as long
                    // as some stable identifier exists (#612).
                    if number.is_none() && uuid.is_none() {
                        return None;
                    }
                    Some(Contact {
                        number,
                        name,
                        uuid,
                        username,
                    })
                })
                .collect();
            Some(SignalEvent::ContactList(contacts))
        }
        "version" => {
            let version = str_field(result, "version")?.to_string();
            Some(SignalEvent::EngineVersion(version))
        }
        OWN_PROFILE => {
            let profile = result.get(0)?.get("profile")?;
            let fields = ["givenName", "familyName", "about", "aboutEmoji"]
                .map(|key| str_field(profile, key).unwrap_or_default().to_string());
            // signal-cli reports a profile it never managed to fetch as one
            // with no values. A real one always has a given name.
            if fields[0].trim().is_empty() {
                return None;
            }
            Some(SignalEvent::OwnProfile {
                token: SendToken::new(rpc_id?.to_string()),
                fields,
            })
        }
        OLDER_GROUPS => None,
        "listGroups" => {
            let arr = result.as_array()?;
            let groups: Vec<Group> = arr
                .iter()
                .filter_map(|obj| {
                    let id = obj.get("id").and_then(|v| v.as_str())?;
                    let name = obj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mut members = Vec::new();
                    let mut member_uuids = Vec::new();
                    if let Some(arr) = obj.get("members").and_then(|v| v.as_array()) {
                        for m in arr {
                            // signal-cli returns members as objects: {"number": "+1...", "uuid": "..."}
                            // Fall back to plain string for compatibility
                            let phone = m
                                .get("number")
                                .and_then(|v| v.as_str())
                                .or_else(|| m.as_str());
                            if let Some(phone) = phone {
                                members.push(phone.to_string());
                                if let Some(uuid) = m.get("uuid").and_then(|v| v.as_str()) {
                                    member_uuids.push((phone.to_string(), uuid.to_string()));
                                }
                            }
                        }
                    }
                    Some(Group {
                        id: id.to_string(),
                        name,
                        members,
                        member_uuids,
                        expiration_timer: obj.get("messageExpirationTime").and_then(|v| v.as_i64()),
                    })
                })
                .collect();
            Some(SignalEvent::GroupList(groups))
        }
        "listIdentities" => {
            let arr = result.as_array()?;
            let identities: Vec<IdentityInfo> = arr
                .iter()
                .map(|obj| {
                    let number = obj
                        .get("number")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let uuid = obj
                        .get("uuid")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let fingerprint = obj
                        .get("fingerprint")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let safety_number = obj
                        .get("safetyNumber")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let trust_level = obj
                        .get("trustLevel")
                        .and_then(|v| v.as_str())
                        .map(TrustLevel::from_str)
                        .unwrap_or(TrustLevel::TrustedUnverified);
                    let added_timestamp = obj
                        .get("addedTimestamp")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    IdentityInfo {
                        number,
                        uuid,
                        fingerprint,
                        safety_number,
                        trust_level,
                        added_timestamp,
                    }
                })
                .collect();
            Some(SignalEvent::IdentityList(identities))
        }
        "getUserStatus" => {
            let arr = result.as_array()?;
            let statuses: Vec<UserStatus> = arr
                .iter()
                .filter_map(|obj| {
                    let recipient = obj.get("recipient").and_then(|v| v.as_str())?;
                    let get_str =
                        |k: &str| obj.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
                    Some(UserStatus {
                        recipient: recipient.to_string(),
                        username: get_str("username"),
                        uuid: get_str("uuid"),
                        registered: obj
                            .get("isRegistered")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    })
                })
                .collect();
            Some(SignalEvent::UserStatusList(statuses))
        }
        "sendPollCreate" => {
            let id = rpc_id?.to_string();
            let server_ts = result
                .get("timestamp")
                .and_then(|v| v.as_i64())
                .or_else(|| result.as_i64())
                .unwrap_or(0);
            Some(SignalEvent::SendTimestamp {
                token: SendToken::new(id),
                server_ts,
            })
        }
        "sendReaction"
        | "remoteDelete"
        | "sendTyping"
        | "sendReceipt"
        | "updateContact"
        | "updateGroup"
        | "quitGroup"
        | "sendMessageRequestResponse"
        | "block"
        | "unblock"
        | "sendPinMessage"
        | "sendUnpinMessage"
        | "sendPollVote"
        | "sendPollTerminate"
        | "trust" => None, // fire-and-forget, no action needed
        _ => None,
    }
}
