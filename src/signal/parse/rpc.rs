//! RPC response parser: handles correlated responses for methods we sent
//! (listContacts, listGroups, listIdentities, etc) and dispatches to the
//! per-method shape converter.

use super::helpers::first_str;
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

/// The people in a send's `results` it didn't reach, and how many there are.
/// signal-cli lists one result per person (`JsonSendMessageResult`).
fn undelivered(response: &serde_json::Value) -> (Vec<Undelivered>, usize) {
    let results = response.get("results").and_then(|v| v.as_array());
    let results = results.map_or(&[][..], Vec::as_slice);
    let failed = results.iter().filter_map(|result| {
        let problem = match str_field(result, "type")? {
            "SUCCESS" => return None,
            // It has no type of its own, only the token to solve it with.
            _ if str_field(result, "token").is_some() => SendProblem::Captcha,
            "IDENTITY_FAILURE" => SendProblem::Identity,
            "RATE_LIMIT_FAILURE" => SendProblem::RateLimit,
            "NETWORK_FAILURE" => SendProblem::Network,
            "UNREGISTERED_FAILURE" => SendProblem::Unregistered,
            _ => SendProblem::Other,
        };
        let address = result.get("recipientAddress");
        let id = |key| address.and_then(|a| str_field(a, key)).map(str::to_string);
        Some(Undelivered {
            person: id("number").or_else(|| id("uuid")),
            problem,
        })
    });
    (failed.collect(), results.len())
}

/// Why a send failed: signal-cli's error, with the results if it got as far
/// as sending (`SendMessageResultUtils.outputResult`).
pub fn send_failure(error: &JsonRpcError) -> SendFailure {
    let response = error.data.as_ref().and_then(|data| data.get("response"));
    SendFailure {
        error: Some(error.message.clone()),
        undelivered: response.map_or_else(Vec::new, |response| undelivered(response).0),
    }
}

/// The answer to a `send` or `sendPollCreate`.
fn sent(result: &serde_json::Value, rpc_id: Option<&str>) -> Option<SignalEvent> {
    let token = SendToken::new(rpc_id?.to_string());
    // The server-assigned time (ms epoch).
    let server_ts = result
        .get("timestamp")
        .and_then(|v| v.as_i64())
        .or_else(|| result.as_i64())
        .unwrap_or(0);
    let (mut undelivered, total) = undelivered(result);
    // Groups keep members who left Signal. Every message would say so.
    undelivered.retain(|missed| missed.problem != SendProblem::Unregistered);
    Some(if undelivered.is_empty() {
        SignalEvent::SendTimestamp { token, server_ts }
    } else {
        SignalEvent::SentPartly {
            token,
            server_ts,
            undelivered,
            total,
        }
    })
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

/// What a contact or group list says about who is blocked (#895), including
/// the strangers that [`parse_rpc_result`] leaves out of the contacts.
///
/// signal-cli lists everyone it blocks, except hidden and unregistered people
/// (RecipientStore.getRecipients). So a missing one is not an unblocked one.
pub fn parse_block_report(
    method: &str,
    result: &serde_json::Value,
    asked_at: Option<std::time::Instant>,
) -> Option<BlockReport> {
    let id_keys: &[&str] = match method {
        "listContacts" => &["number", "uuid"],
        "listGroups" => &["id"],
        _ => return None,
    };
    let entries = result.as_array()?.iter().filter_map(|obj| {
        let ids = id_keys.iter().filter_map(|key| first_str(obj, &[key]));
        let ids: Vec<String> = ids.map(str::to_string).collect();
        let blocked = obj.get("isBlocked").and_then(|v| v.as_bool());
        (!ids.is_empty()).then_some(ListedChat { ids, blocked })
    });
    let entries = Some(entries.collect());
    let (people, groups) = match method {
        "listGroups" => (None, entries),
        _ => (entries, None),
    };
    Some(BlockReport {
        people,
        groups,
        asked_at,
    })
}

pub fn parse_rpc_result(
    method: &str,
    result: &serde_json::Value,
    rpc_id: Option<&str>,
) -> Option<SignalEvent> {
    match method {
        "send" | "sendPollCreate" => sent(result, rpc_id),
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
                        expiration_timer: obj.get("messageExpirationTime").and_then(|v| v.as_i64()),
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
                            // {"number": "+1..." or null, "uuid": "..."}, or
                            // a plain string from old versions. A person is
                            // their number, else their uuid, as everywhere.
                            let id = first_str(m, &["number", "uuid"]).or_else(|| m.as_str());
                            if let Some(id) = id {
                                members.push(id.to_string());
                                if let Some(uuid) = m.get("uuid").and_then(|v| v.as_str()) {
                                    member_uuids.push((id.to_string(), uuid.to_string()));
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
                        is_member: obj.get("isMember").and_then(|v| v.as_bool()) != Some(false),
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
                        held: false,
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

#[cfg(test)]
mod send_result_tests {
    use super::*;

    /// One result as signal-cli 0.14.10 writes it (`JsonSendMessageResult`).
    fn result(kind: &str, number: Option<&str>, token: Option<&str>) -> serde_json::Value {
        let mut result = serde_json::json!({
            "recipientAddress": { "uuid": "u-1", "number": number, "username": null },
            "type": kind,
        });
        if let Some(token) = token {
            result["token"] = token.into();
        }
        result
    }

    #[test]
    fn a_send_tells_whom_it_missed() {
        let response = serde_json::json!({ "timestamp": 5, "results": [
            result("SUCCESS", Some("+1"), None),
            result("UNREGISTERED_FAILURE", Some("+2"), None),
            result("NETWORK_FAILURE", None, None),
            // The type is a fallback when there is a captcha to solve.
            result("IDENTITY_FAILURE", Some("+3"), Some("captcha-token")),
        ] });
        let Some(SignalEvent::SentPartly {
            server_ts,
            undelivered,
            total,
            ..
        }) = parse_rpc_result("send", &response, Some("rpc"))
        else {
            panic!("expected SentPartly");
        };
        assert_eq!((server_ts, total), (5, 4));
        let missed = |person: &str, problem| Undelivered {
            person: Some(person.to_string()),
            problem,
        };
        // Someone who left Signal isn't worth a warning at every message.
        assert_eq!(
            undelivered,
            [
                missed("u-1", SendProblem::Network),
                missed("+3", SendProblem::Captcha)
            ]
        );
    }
}
