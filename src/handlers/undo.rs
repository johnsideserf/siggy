//! What a request changes on this device, once its outcome is known (#912,
//! #916).
//!
//! Small changes show at once and are undone if the request fails. What
//! could lose something (a delete, a disappearing timer, leaving a group)
//! waits until it has worked, and so do the texts that report a success.
//! [`Undo`] lists which is which.
//!
//! The backend's dispatch makes a request's [`Undo`] ([`of`]) and files it
//! under the request's token ([`settle`]); its `RequestFinished` then
//! settles it ([`finish`]). A request that never leaves is a failure right
//! away.
//!
//! Several changes of the same thing can be on their way at once, and the
//! answers come in any order. What shows in the end is the last one that
//! worked, or a change made elsewhere since ([`changed_elsewhere`]).
//!
//! Blocks and unblocks of a chat go out one at a time (#1020): signal-cli
//! runs requests side by side, and could do the last one first. A later one
//! waits in `PendingState::blocks` ([`must_wait`], [`take_waiting_block`]).

use std::mem::{Discriminant, discriminant};
use std::time::Instant;

use chrono::Utc;

use crate::app::{App, OverlayKind, SendRequest};
use crate::conversation_store::{
    Conversation, ConversationStore, DirectTimer, OUTGOING_SENDER, db_warn,
};
use crate::db::{PinChange, RowAuthor};
use crate::domain::{BlockState, InFlight, Undo, WaitingBlock};
use crate::input;
use crate::signal::types::{Reaction, SendToken};

use super::keys::delete_message_locally;
use super::revisions;
use super::signal::{
    SignalCliHint, handle_system_message, set_pinned, set_poll_closed, store_poll_vote,
};

/// What `request` means here. `None` if its outcome changes nothing, or is
/// tracked elsewhere (`PendingState::sends`).
pub(crate) fn of(app: &App, request: &SendRequest) -> Option<Undo> {
    let names = |ids: &[String]| {
        let names: Vec<&str> = ids
            .iter()
            .map(|id| app.store.person_name(id).unwrap_or(id))
            .collect();
        names.join(", ")
    };
    // The request names the message's latest revision; what it changes here
    // is kept under the message's own timestamp (#915). Looked up once, as
    // the request goes out: an edit that comes later changes nothing about
    // it, and requests that name different revisions have the same target.
    let own_timestamp = |conv_id: &str, author: &str, named: i64| {
        let author = app.store.row_author(author, &app.account);
        revisions::original(app, Some(conv_id), named, Some(&author))
    };
    Some(match request {
        SendRequest::PollVote { undo, .. } => undo.clone(),
        SendRequest::Reaction {
            conv_id,
            target_author,
            target_timestamp,
            previous,
            ..
        } => Undo::Reaction {
            conv_id: conv_id.clone(),
            target_author: target_author.clone(),
            target_timestamp: own_timestamp(conv_id, target_author, *target_timestamp),
            previous: previous.clone(),
        },
        SendRequest::Pin {
            recipient,
            target_author,
            target_timestamp,
            ..
        }
        | SendRequest::Unpin {
            recipient,
            target_author,
            target_timestamp,
            ..
        } => {
            let pinned = matches!(request, SendRequest::Pin { .. });
            Undo::Pin {
                conv_id: recipient.clone(),
                target_author: target_author.clone(),
                target_timestamp: own_timestamp(recipient, target_author, *target_timestamp),
                pinned,
                previous: !pinned,
            }
        }
        SendRequest::PollTerminate {
            recipient,
            poll_timestamp,
            ..
        } => Undo::PollEnd {
            conv_id: recipient.clone(),
            poll_timestamp: *poll_timestamp,
            previous: false,
        },
        SendRequest::Block {
            recipient,
            is_group,
            previous,
        } => Undo::Block {
            conv_id: recipient.clone(),
            is_group: *is_group,
            blocked: true,
            previous: *previous,
        },
        SendRequest::Unblock {
            recipient,
            is_group,
        } => Undo::Block {
            conv_id: recipient.clone(),
            is_group: *is_group,
            blocked: false,
            previous: app.blocked.unblock_was_own(recipient),
        },
        SendRequest::MessageRequestResponse {
            recipient,
            response_type,
            ..
        } => match response_type.as_str() {
            "accept" => Undo::Accept {
                conv_id: recipient.clone(),
            },
            // The chat is gone, as asked. This only tells our other devices.
            "delete" => Undo::Report {
                waiting: None,
                done: input::message_request_status(response_type),
                failed: "Deleted here, but your other devices were not told".to_string(),
                changes_group: false,
            },
            _ => return None,
        },
        SendRequest::RemoteDelete {
            recipient,
            target_timestamp,
            ..
        } => Undo::Delete {
            conv_id: recipient.clone(),
            target_timestamp: own_timestamp(recipient, &app.account, *target_timestamp),
        },
        SendRequest::UpdateExpiration {
            conv_id,
            is_group,
            seconds,
        } => Undo::Timer {
            conv_id: conv_id.clone(),
            is_group: *is_group,
            seconds: *seconds,
            since: Utc::now().timestamp_millis(),
        },
        SendRequest::RenameGroup { group_id, name } => Undo::Rename {
            group_id: group_id.clone(),
            name: name.clone(),
        },
        SendRequest::LeaveGroup { group_id } => Undo::Leave {
            group_id: group_id.clone(),
        },
        SendRequest::CreateGroup { name } => Undo::Report {
            waiting: Some(format!("Creating group \"{name}\"...")),
            done: format!("Created group \"{name}\""),
            failed: format!("Group \"{name}\" not created"),
            changes_group: true,
        },
        SendRequest::AddGroupMembers { members, .. } => Undo::Report {
            waiting: Some(format!("Adding {}...", names(members))),
            done: format!("Added {}", names(members)),
            failed: format!("{} not added", names(members)),
            changes_group: true,
        },
        SendRequest::RemoveGroupMembers { members, .. } => Undo::Report {
            waiting: Some(format!("Removing {}...", names(members))),
            done: format!("Removed {}", names(members)),
            failed: format!("{} not removed", names(members)),
            changes_group: true,
        },
        _ => return None,
    })
}

/// File `undo` until the request it belongs to is answered. A request that
/// could not be `sent` has failed. Returns whether it is on its way.
pub(crate) fn settle(app: &mut App, sent: anyhow::Result<SendToken>, undo: Option<Undo>) -> bool {
    let on_its_way = sent.is_ok();
    let Some(undo) = undo else {
        return on_its_way;
    };
    match sent {
        Ok(token) => {
            let waiting = match &undo {
                Undo::Delete { .. } => Some("Deleting message for everyone...".to_string()),
                Undo::Timer { .. } => Some("Setting disappearing messages...".to_string()),
                Undo::Rename { .. } => Some("Renaming group...".to_string()),
                Undo::Leave { .. } => Some("Leaving group...".to_string()),
                Undo::Report { waiting, .. } => waiting.clone(),
                _ => None,
            };
            if let Some(text) = waiting {
                app.status_message = text;
            }
            app.pending.undos.push(InFlight {
                token,
                undo,
                superseded: false,
                since: Instant::now(),
            });
        }
        Err(e) => {
            let text = failed_text(&undo);
            // A block beside an unblock goes out again, to the next engine.
            let one_waits = update_waiting_block(app, &undo, false, false, false);
            block_answered(app, &undo, false);
            if one_waits {
                return on_its_way;
            }
            revert(app, undo);
            app.status_message = format!("{text}: {e}");
        }
    }
    on_its_way
}

/// The request `token` was answered.
pub(crate) fn finish(app: &mut App, token: &SendToken, error: Option<&str>) {
    // The other hints are about incoming messages.
    let error = error.map(|text| match SignalCliHint::classify(text) {
        Some(hint @ SignalCliHint::Outdated) => hint.message(),
        _ => text,
    });
    let undos = &mut app.pending.undos;
    let Some(at) = undos.iter().position(|f| f.token == *token) else {
        if let Some(reason) = error {
            app.status_message = format!("error: {reason}");
        }
        return;
    };
    let InFlight {
        undo, superseded, ..
    } = undos.remove(at);
    // signal-cli stores a block before it uses the network, and keeps it if
    // that fails (ManagerImpl.setContactsBlocked, BlockCommand).
    let not_synced = matches!(undo, Undo::Block { .. })
        && error.is_some_and(|reason| reason.starts_with("Failed to sync "));
    let later = undos[at..].iter().any(|f| same_target(&f.undo, &undo));
    let worked = error.is_none() || not_synced;
    let one_waits = update_waiting_block(app, &undo, worked, superseded, later);
    let undos = &mut app.pending.undos;

    let Some(reason) = error else {
        supersede(&mut undos[..at], &undo);
        // A group list still on its way is dropped (see `signal::client`),
        // as it may be from before the change. So ask for a new one.
        app.pending.groups_refresh_now |= matches!(
            undo,
            Undo::Rename { .. }
                | Undo::Timer { is_group: true, .. }
                | Undo::Report {
                    changes_group: true,
                    ..
                }
        );
        block_answered(app, &undo, !superseded);
        // Both of two pins get their line in the chat.
        if !superseded || matches!(undo, Undo::Pin { .. }) {
            succeed(app, undo);
        }
        return;
    };
    if let Undo::Block { blocked, .. } = undo
        && not_synced
    {
        supersede(&mut undos[..at], &undo);
        block_answered(app, &undo, !superseded);
        if !one_waits {
            let done = if blocked { "Blocked" } else { "Unblocked" };
            app.status_message = format!("{done}, but your other devices were not told: {reason}");
        }
        return;
    }

    block_answered(app, &undo, false);
    if let Undo::Block { is_group, .. } = undo {
        // What a list said about it in the meantime was not used.
        app.pending.groups_refresh_now |= is_group;
        app.pending.contacts_refresh_now |= !is_group;
    }
    let undos = &mut app.pending.undos;
    let mut text = failed_text(&undo);
    let later = undos[at..].iter_mut().find(|f| same_target(&f.undo, &undo));
    if superseded || later.is_some() {
        if let Undo::PollVote { .. } = undo {
            text = "An earlier vote was not sent".to_string();
        }
        if let Some(later) = later {
            hand_down(undo, &mut later.undo);
        }
    } else if !one_waits {
        revert(app, undo);
    }
    // What waits is the user's last word, and has its own outcome.
    if !one_waits {
        app.status_message = format!("{text}: {reason}");
    }
}

/// The chats with a block or unblock on its way, or waiting.
pub(super) fn blocks_on_their_way(app: &App) -> Vec<String> {
    let undos = app.pending.undos.iter();
    let waiting = app.pending.blocks.iter();
    undos
        .filter_map(|in_flight| match &in_flight.undo {
            Undo::Block { conv_id, .. } => Some(conv_id.clone()),
            _ => None,
        })
        .chain(waiting.map(|block| block.conv_id.clone()))
        .collect()
}

/// What the last block or unblock of this chat that is on its way asks for.
/// `None` if there is none, or signal-cli has had enough time for it.
fn unanswered_block(app: &App, conv_id: &str) -> Option<bool> {
    let is = app.store.is_account(conv_id);
    let mut undos = app.pending.undos.iter().rev();
    undos.find_map(|in_flight| match &in_flight.undo {
        Undo::Block {
            conv_id, blocked, ..
        } if is(conv_id) && in_flight.since.elapsed() < BlockState::ANSWER_WAIT => Some(*blocked),
        _ => None,
    })
}

/// Whether this is a block or unblock that can't go out yet, because of an
/// earlier one of its chat. Then it waits, instead of what waited before.
///
/// A block after an unblock doesn't wait, as it would be lost if siggy or
/// signal-cli ended before the unblock is answered. It goes out again after
/// the unblock, which may have been done last.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
pub(crate) fn must_wait(app: &mut App, undo: &Undo) -> bool {
    let Undo::Block {
        conv_id,
        is_group,
        blocked,
        ..
    } = undo
    else {
        return false;
    };
    let is = app.store.is_account(conv_id);
    let mut waiting = app.pending.blocks.iter_mut();
    if let Some(block) = waiting.find(|block| is(&block.conv_id)) {
        block.blocked = *blocked;
        return true;
    }
    let Some(before) = unanswered_block(app, conv_id) else {
        return false;
    };
    let goes_out_now = *blocked && !before;
    app.pending.blocks.push(WaitingBlock {
        conv_id: conv_id.clone(),
        is_group: *is_group,
        blocked: *blocked,
        previous: before,
        always: goes_out_now,
    });
    !goes_out_now
}

/// Take a block or unblock that has waited long enough.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
pub(crate) fn take_waiting_block(app: &mut App) -> Option<WaitingBlock> {
    let mut waiting = app.pending.blocks.iter();
    let at = waiting.position(|block| unanswered_block(app, &block.conv_id).is_none())?;
    Some(app.pending.blocks.remove(at))
}

/// `undo` was answered, or nobody will answer it. Returns whether another
/// block or unblock of its chat goes out after it.
///
/// That isn't needed if signal-cli has just done the same. After an error it
/// is: signal-cli may have stored the change, or exited before it said so.
fn update_waiting_block(
    app: &mut App,
    undo: &Undo,
    worked: bool,
    superseded: bool,
    later: bool,
) -> bool {
    let Undo::Block {
        conv_id,
        is_group,
        blocked,
        previous,
    } = undo
    else {
        return false;
    };
    let is = app.store.is_account(conv_id);
    let blocks = &mut app.pending.blocks;
    if let Some(at) = blocks.iter().position(|block| is(&block.conv_id)) {
        // Another one was sent after this, so this doesn't say how it is now.
        if superseded || later {
            return true;
        }
        if worked && blocks[at].blocked == *blocked && !blocks[at].always {
            blocks.remove(at);
            return false;
        }
        blocks[at].previous = if worked { *blocked } else { *previous };
        return true;
    }
    // A later one didn't wait any more, and has worked. This one may have
    // been done after it, so the later one has to be done again.
    let wanted = app.is_blocked(conv_id);
    let undone = worked && superseded && wanted != *blocked;
    if undone {
        app.pending.blocks.push(WaitingBlock {
            conv_id: conv_id.clone(),
            is_group: *is_group,
            blocked: wanted,
            previous: app.blocked.conversations.contains(conv_id),
            always: false,
        });
    }
    undone
}

/// Keep the engine's block list (#895) up to date with the answer to a block
/// or unblock. `counts`: it worked, and no later one did before it.
fn block_answered(app: &mut App, undo: &Undo, counts: bool) {
    let Undo::Block {
        conv_id,
        is_group,
        blocked,
        ..
    } = undo
    else {
        return;
    };
    let is = app.store.is_account(conv_id);
    let mut waiting = app.pending.blocks.iter();
    let still_lifted = waiting.any(|block| !block.blocked && is(&block.conv_id))
        || app.pending.undos.iter().any(|in_flight| {
            matches!(in_flight.undo, Undo::Block { blocked: false, .. })
                && same_target(&in_flight.undo, undo)
        });
    let done = counts.then_some(*blocked);
    app.blocked
        .answered(conv_id, *is_group, done, still_lifted, is);
}

/// No answer will come any more for what is still on its way.
pub(crate) fn fail_all(app: &mut App, reason: &str) {
    while let Some(first) = app.pending.undos.first() {
        let token = first.token.clone();
        finish(app, &token, Some(reason));
    }
}

/// Something changed on another device, or by someone else: `update` sees
/// every change on its way, to correct what it would put back.
pub(super) fn changed_elsewhere(
    app: &mut App,
    mut update: impl FnMut(&mut Undo, &ConversationStore),
) {
    for in_flight in &mut app.pending.undos {
        update(&mut in_flight.undo, &app.store);
    }
}

/// The request worked: do what waited for that, and say so.
pub(crate) fn succeed(app: &mut App, undo: Undo) {
    let done = match &undo {
        Undo::Accept { .. } => Some(input::message_request_status("accept")),
        Undo::Delete { .. } => Some("Message deleted for everyone".to_string()),
        Undo::Timer { seconds, .. } => Some(input::disappearing_status(*seconds)),
        Undo::Rename { name, .. } => Some(format!("Renamed group to \"{name}\"")),
        Undo::Leave { group_id } => {
            let conv = app.store.conversations.get(group_id);
            let name = conv.map_or(group_id, |c| &c.name);
            Some(format!("Left group \"{name}\""))
        }
        Undo::Report { done, .. } => Some(done.clone()),
        _ => None,
    };
    apply(app, undo);
    if let Some(text) = done {
        app.status_message = text;
    }
}

/// Do what waited for the request to work.
pub(crate) fn apply(app: &mut App, undo: Undo) {
    match undo {
        Undo::Pin {
            conv_id, pinned, ..
        } => {
            let action = if pinned { "pinned" } else { "unpinned" };
            let body = format!("you {action} a message");
            let now = Utc::now();
            handle_system_message(app, &conv_id, &body, now, now.timestamp_millis());
        }
        Undo::Delete {
            conv_id,
            target_timestamp,
        } => delete_message_locally(app, &conv_id, target_timestamp, &RowAuthor::Me),
        Undo::Timer {
            conv_id,
            is_group,
            seconds,
            since,
        } => set_timer(app, &conv_id, is_group, seconds, since),
        Undo::Rename { group_id, name } => {
            if let Some(conv) = app.store.conversations.get_mut(&group_id) {
                conv.name = name.clone();
                db_warn(
                    app.db.upsert_conversation(&group_id, &name, true),
                    "upsert_conversation",
                );
                app.store.contact_names.insert(group_id, name);
            }
        }
        Undo::Leave { group_id } => {
            app.store.conversations.remove(&group_id);
            app.store.conversation_order.retain(|id| id != &group_id);
            app.store.groups.remove(&group_id);
            app.store.closed_groups.insert(group_id.clone());
            // Its messages stay. After a restart they are in the archive.
            db_warn(app.db.set_archived(&group_id, true), "set_archived");
            if app.active_conversation.as_ref() == Some(&group_id) {
                app.active_conversation = None;
            }
        }
        Undo::PollVote { .. }
        | Undo::Reaction { .. }
        | Undo::PollEnd { .. }
        | Undo::Block { .. }
        | Undo::Accept { .. }
        | Undo::Report { .. } => {}
    }
}

/// Put back what the request changed here before it went out.
pub(crate) fn revert(app: &mut App, undo: Undo) {
    let deleted_meanwhile = |id: &str| !app.store.conversations.contains_key(id);
    if target(&undo).is_none_or(|(_, conv_id, ..)| deleted_meanwhile(conv_id)) {
        return;
    }
    match undo {
        Undo::PollVote {
            conv_id,
            poll_timestamp,
            sent,
            previous,
        } => match previous {
            Some(vote) => store_poll_vote(app, &conv_id, poll_timestamp, vote),
            None => remove_poll_vote(app, &conv_id, poll_timestamp, &sent.voter),
        },
        Undo::Reaction {
            conv_id,
            target_author,
            target_timestamp,
            previous,
        } => set_own_reaction(app, &conv_id, &target_author, target_timestamp, previous),
        Undo::Pin {
            conv_id,
            target_author,
            target_timestamp,
            previous,
            ..
        } => {
            let author = app.store.row_author(&target_author, &app.account);
            let change = match previous {
                true => PinChange::PinAgain,
                false => PinChange::Unpin,
            };
            set_pinned(app, &conv_id, target_timestamp, &author, change);
        }
        Undo::PollEnd {
            conv_id,
            poll_timestamp,
            previous,
        } => {
            set_poll_closed(app, &conv_id, poll_timestamp, &RowAuthor::Me, previous);
        }
        Undo::Block {
            conv_id, previous, ..
        } => {
            db_warn(app.db.set_blocked(&conv_id, previous), "set_blocked");
            if previous {
                app.blocked.conversations.insert(conv_id);
            } else {
                app.blocked.conversations.remove(&conv_id);
            }
        }
        Undo::Accept { conv_id } => {
            // The contact list has accepted them meanwhile.
            if app.store.contact_names.contains_key(&conv_id) {
                return;
            }
            if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
                conv.accepted = false;
            }
            db_warn(app.db.update_accepted(&conv_id, false), "update_accepted");
            if app.active_conversation.as_ref() == Some(&conv_id) {
                app.try_open_overlay(OverlayKind::MessageRequest);
            }
        }
        Undo::Delete { .. }
        | Undo::Timer { .. }
        | Undo::Rename { .. }
        | Undo::Leave { .. }
        | Undo::Report { .. } => {}
    }
}

/// What a change is about: kind, conversation, message author (where one
/// millisecond can hold two people's messages) and timestamp.
fn target(undo: &Undo) -> Option<(Discriminant<Undo>, &str, &str, i64)> {
    let (conv_id, author, timestamp) = match undo {
        Undo::PollVote {
            conv_id,
            poll_timestamp,
            ..
        }
        | Undo::PollEnd {
            conv_id,
            poll_timestamp,
            ..
        } => (conv_id, "", *poll_timestamp),
        Undo::Reaction {
            conv_id,
            target_author,
            target_timestamp,
            ..
        }
        | Undo::Pin {
            conv_id,
            target_author,
            target_timestamp,
            ..
        } => (conv_id, target_author.as_str(), *target_timestamp),
        Undo::Delete {
            conv_id,
            target_timestamp,
        } => (conv_id, "", *target_timestamp),
        Undo::Block { conv_id, .. } | Undo::Accept { conv_id } | Undo::Timer { conv_id, .. } => {
            (conv_id, "", 0)
        }
        Undo::Rename { group_id, .. } | Undo::Leave { group_id } => (group_id, "", 0),
        Undo::Report { .. } => return None,
    };
    Some((discriminant(undo), conv_id, author, timestamp))
}

fn same_target(a: &Undo, b: &Undo) -> bool {
    target(a).is_some_and(|t| target(b) == Some(t))
}

/// `undo` has worked, so the outcome of `earlier` ones no longer shows.
fn supersede(earlier: &mut [InFlight], undo: &Undo) {
    for in_flight in earlier {
        in_flight.superseded |= same_target(&in_flight.undo, undo);
    }
}

/// `failed` came before `later`, which replaced it here: if that fails too,
/// it must put back what was there before both.
fn hand_down(failed: Undo, later: &mut Undo) {
    match (failed, later) {
        (Undo::PollVote { previous, .. }, Undo::PollVote { previous: slot, .. }) => {
            *slot = previous;
        }
        (Undo::Reaction { previous, .. }, Undo::Reaction { previous: slot, .. }) => {
            *slot = previous;
        }
        (Undo::Pin { previous, .. }, Undo::Pin { previous: slot, .. })
        | (Undo::PollEnd { previous, .. }, Undo::PollEnd { previous: slot, .. })
        | (Undo::Block { previous, .. }, Undo::Block { previous: slot, .. }) => *slot = previous,
        _ => {}
    }
}

fn failed_text(undo: &Undo) -> String {
    match undo {
        Undo::PollVote { .. } => "Vote not sent, so it was undone",
        Undo::Reaction { .. } => "Reaction not sent",
        Undo::Pin { pinned: true, .. } => "Message not pinned",
        Undo::Pin { .. } => "Message not unpinned",
        Undo::PollEnd { .. } => "Poll not ended",
        Undo::Block { blocked: true, .. } => "Not blocked",
        Undo::Block { .. } => "Not unblocked",
        Undo::Accept { .. } => "Message request not accepted",
        Undo::Delete { .. } => "Message not deleted",
        Undo::Timer { .. } => "Disappearing messages not changed",
        Undo::Rename { .. } => "Group not renamed",
        Undo::Leave { .. } => "Group not left",
        Undo::Report { failed, .. } => failed,
    }
    .to_string()
}

fn remove_poll_vote(app: &mut App, conv_id: &str, poll_timestamp: i64, voter: &str) {
    if let Some(conv) = app.store.conversations.get_mut(conv_id)
        && let Some(msg) = conv.poll_at_mut(poll_timestamp)
    {
        msg.poll_votes.retain(|v| v.voter != voter);
    }
    db_warn(
        app.db.delete_poll_vote(conv_id, poll_timestamp, voter),
        "delete_poll_vote",
    );
}

/// Our reaction on a message is `emoji` again, or gone. A message can have
/// several rows (text and attachments), and the user reacts on any of them.
fn set_own_reaction(
    app: &mut App,
    conv_id: &str,
    target_author: &str,
    timestamp: i64,
    emoji: Option<String>,
) {
    let mut rows: Vec<usize> = Vec::new();
    if let Some(conv) = app.store.conversations.get(conv_id) {
        for (i, m) in conv.messages.iter().enumerate() {
            if m.timestamp_ms == timestamp && !m.is_system && !m.is_deleted {
                let author = app.store.message_author_id(conv_id, m, &app.account);
                if author.as_deref() == Some(target_author) {
                    rows.push(i);
                }
            }
        }
    }
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        let own = |i: usize, conv: &Conversation| {
            let reactions = &conv.messages[i].reactions;
            reactions.iter().position(|r| r.is_from_me())
        };
        let shown = rows.iter().find_map(|&i| Some((i, own(i, conv)?)));
        match (shown, &emoji) {
            (Some((row, at)), Some(emoji)) => {
                conv.messages[row].reactions[at].emoji = emoji.clone();
            }
            (Some((row, at)), None) => {
                conv.messages[row].reactions.remove(at);
            }
            (None, Some(emoji)) => {
                if let Some(&row) = rows.last() {
                    conv.messages[row].reactions.push(Reaction {
                        emoji: emoji.clone(),
                        sender: OUTGOING_SENDER.to_string(),
                        sender_id: OUTGOING_SENDER.to_string(),
                    });
                }
            }
            (None, None) => {}
        }
    }
    let stored = match &emoji {
        Some(emoji) => app
            .db
            .upsert_reaction(conv_id, timestamp, target_author, "you", emoji),
        None => app
            .db
            .remove_reaction(conv_id, timestamp, target_author, "you"),
    };
    db_warn(stored, "set_own_reaction");
}

/// The chat's disappearing timer is `seconds` now.
///
/// Messages sent from here since it was asked for show the old timer. In a
/// group they went out with it: signal-cli changes a group's timer when the
/// server has it (GroupHelper.updateGroup). A contact's it stores before it
/// sends the change (ManagerImpl.setExpirationTimer), so those already went
/// out with the new one.
fn set_timer(app: &mut App, conv_id: &str, is_group: bool, seconds: i64, since: i64) {
    let Some(conv) = app.store.conversations.get_mut(conv_id) else {
        return;
    };
    let old = std::mem::replace(&mut conv.expiration_timer, seconds);
    if !is_group {
        let timer = DirectTimer {
            seconds,
            is_live: true,
        };
        app.store.direct_timers.insert(conv_id.to_string(), timer);
    }
    let mut changed = 0;
    if !is_group && old != seconds {
        for m in &mut conv.messages {
            if m.timestamp_ms >= since
                && m.is_outgoing()
                && !m.is_system
                && m.expires_in_seconds == old
            {
                m.expires_in_seconds = seconds;
                m.expiration_start_ms = if seconds > 0 { m.timestamp_ms } else { 0 };
                changed += 1;
            }
        }
        if old == 0 {
            app.expiring_msg_count += changed;
        } else if seconds == 0 {
            app.expiring_msg_count = app.expiring_msg_count.saturating_sub(changed);
        }
        app.db_warn_visible(
            app.db.change_sent_timer(conv_id, since, old, seconds),
            "change_sent_timer",
        );
    }
    app.db_warn_visible(
        app.db.update_expiration_timer(conv_id, seconds),
        "update_expiration_timer",
    );
}
