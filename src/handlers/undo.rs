//! Undoing a change made here when the request that carried it fails (#912).
//!
//! Some actions show their result at once, before signal-cli has answered.
//! Such a request carries an [`Undo`] with the value it replaced. The
//! backend's dispatch files it under the request's token ([`track`]), and
//! the request's `RequestFinished` drops or applies it ([`finish`]). A
//! request that can't go out at all is undone right away ([`undo`]).

use crate::app::App;
use crate::conversation_store::db_warn;
use crate::domain::Undo;
use crate::signal::types::SendToken;

use super::signal::{SignalCliHint, own_poll_vote, store_poll_vote};

/// Remember how to undo the request `token`, which is on its way.
// No request the native engine can send carries an undo yet.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
pub(crate) fn track(app: &mut App, token: SendToken, undo: Undo) {
    app.pending.undos.insert(token, undo);
}

/// The request `token` was answered: keep what it changed, or undo it.
pub(crate) fn finish(app: &mut App, token: &SendToken, error: Option<&str>) {
    let tracked = app.pending.undos.remove(token);
    let Some(error) = error else {
        return;
    };
    // The other hints are about incoming messages.
    let reason = match SignalCliHint::classify(error) {
        Some(hint @ SignalCliHint::Outdated) => hint.message(),
        _ => error,
    };
    match tracked {
        Some(change) => undo(app, change, reason),
        None => app.status_message = format!("error: {reason}"),
    }
}

/// Put back what a failed request changed, and say so.
pub(crate) fn undo(app: &mut App, change: Undo, reason: &str) {
    match change {
        Undo::PollVote {
            conv_id,
            poll_timestamp,
            sent,
            previous,
        } => {
            if own_poll_vote(app, &conv_id, poll_timestamp).as_ref() == Some(&sent) {
                match previous {
                    Some(vote) => store_poll_vote(app, &conv_id, poll_timestamp, vote),
                    None => remove_poll_vote(app, &conv_id, poll_timestamp, &sent.voter),
                }
                app.status_message = format!("Vote not sent, so it was undone: {reason}");
                return;
            }
            // A newer vote is showing. If it is one of ours still on its
            // way, it must not fall back to the one that just failed.
            for later in app.pending.undos.values_mut() {
                let Undo::PollVote {
                    conv_id: conv,
                    poll_timestamp: ts,
                    previous: fallback,
                    ..
                } = later;
                if *conv == conv_id && *ts == poll_timestamp && fallback.as_ref() == Some(&sent) {
                    *fallback = previous;
                    break;
                }
            }
            app.status_message = format!("An earlier vote was not sent: {reason}");
        }
    }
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
