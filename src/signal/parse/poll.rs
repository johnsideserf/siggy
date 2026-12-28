//! Poll parsers: create, vote, terminate. Each takes the envelope plus the
//! poll-specific subobject and produces the corresponding SignalEvent.

use crate::signal::types::*;

use super::envelope::{dropped_no_sender, envelope_source};

/// The poll of a `pollCreate`; `None` when it has no question. The message
/// around it is parsed like any other (#910).
pub(super) fn parse_poll_create(poll_create: &serde_json::Value) -> Option<PollData> {
    let question = poll_create
        .get("question")
        .and_then(|v| v.as_str())?
        .to_string();
    let allow_multiple = poll_create
        .get("allowMultiple")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // signal-cli writes the options as plain strings (#902). A vote's
    // optionIndexes index into this list, so every entry keeps its place.
    let options: Vec<PollOption> = poll_create
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, opt)| PollOption {
                    id: i as i64,
                    text: opt.as_str().unwrap_or_default().to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    Some(PollData {
        question,
        options,
        allow_multiple,
        closed: false,
    })
}

pub(super) fn parse_poll_vote(
    envelope: &serde_json::Value,
    data: &serde_json::Value,
    poll_vote: &serde_json::Value,
    destination: Option<String>,
) -> Option<SignalEvent> {
    let target_timestamp = poll_vote
        .get("targetSentTimestamp")
        .and_then(|v| v.as_i64())?;
    // The voter is the envelope's sender, our own account on a sync
    // transcript. authorNumber/authorUuid name the poll's author (#903).
    let Some(voter) = envelope_source(envelope) else {
        return dropped_no_sender("poll vote");
    };
    let voter_name = envelope
        .get("sourceName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let option_indexes: Vec<i64> = poll_vote
        .get("optionIndexes")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default();
    let vote_count = poll_vote
        .get("voteCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(1);

    let group_id = data
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str());
    // Conversation fallback chain: group_id -> destination -> sender. For a
    // sync envelope the source is this account, so without the destination
    // a 1:1 poll event would be filed under your own number (#485).
    let conv_id = group_id
        .map(|g| g.to_string())
        .or(destination)
        .unwrap_or_else(|| voter.clone());

    Some(SignalEvent::PollVoteReceived {
        conv_id,
        target_timestamp,
        voter,
        voter_name,
        option_indexes,
        vote_count,
    })
}

pub(super) fn parse_poll_terminate(
    envelope: &serde_json::Value,
    data: &serde_json::Value,
    poll_terminate: &serde_json::Value,
    destination: Option<String>,
) -> Option<SignalEvent> {
    let target_timestamp = poll_terminate
        .get("targetSentTimestamp")
        .and_then(|v| v.as_i64())?;
    let group_id = data
        .get("groupInfo")
        .and_then(|g| g.get("groupId"))
        .and_then(|v| v.as_str());
    // Conversation fallback chain: group_id -> destination -> sender. For a
    // sync envelope the source is this account, so without the destination
    // a 1:1 poll event would be filed under your own number (#485).
    let Some(sender) = envelope_source(envelope) else {
        return dropped_no_sender("poll end");
    };
    let conv_id = group_id
        .map(|g| g.to_string())
        .or(destination)
        .unwrap_or_else(|| sender.clone());

    Some(SignalEvent::PollTerminated {
        conv_id,
        sender,
        target_timestamp,
    })
}
