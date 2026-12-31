//! What to say, and undo, when a message or an edit of ours didn't get
//! through (#856, #927).

use crate::app::{App, EditTarget};
use crate::conversation_store::DisplayMessage;
use crate::db::RowAuthor;
use crate::domain::PendingEdit;
use crate::signal::types::{SendFailure, SendProblem, SendToken, SignalEvent, Undelivered};

/// The names of those with `problem`, "them" if none is known.
fn names(app: &App, undelivered: &[Undelivered], problem: SendProblem) -> String {
    let mut names: Vec<&str> = undelivered
        .iter()
        .filter(|missed| missed.problem == problem)
        .filter_map(|missed| missed.person.as_deref())
        .map(|id| app.store.person_name(id).unwrap_or(id))
        .collect();
    let others = names.len().saturating_sub(2);
    names.truncate(2);
    match others {
        _ if names.is_empty() => "them".to_string(),
        0 => names.join(" and "),
        others => format!("{} and {others} more", names.join(", ")),
    }
}

/// Why it didn't reach them. What the user can do something about comes
/// first.
fn reason(app: &App, undelivered: &[Undelivered]) -> Option<String> {
    let problems = [
        SendProblem::Identity,
        SendProblem::Unknown,
        SendProblem::Captcha,
        SendProblem::RateLimit,
        SendProblem::Network,
        SendProblem::Unregistered,
        SendProblem::Other,
    ];
    let has = |problem| undelivered.iter().any(|missed| missed.problem == problem);
    let problem = problems.into_iter().find(|&problem| has(problem))?;
    let who = names(app, undelivered, problem);
    // The native engine has nothing to answer a captcha with.
    let native = cfg!(feature = "native-backend");
    Some(match problem {
        SendProblem::Captcha if native => "Signal asks for a captcha".to_string(),
        SendProblem::Other if native => format!("siggy could not send it to {who}"),
        // It holds messages to them (#1012).
        SendProblem::Identity if native => {
            let people = undelivered.iter().filter(|m| m.problem == problem);
            let (numbers, them) = match people.count() {
                1 => ("number", "it"),
                _ => ("numbers", "them"),
            };
            format!(
                "the safety {numbers} of {who} changed. \
                 Compare {them} in /verify, or choose there to send anyway"
            )
        }
        SendProblem::Identity => format!("the safety number of {who} changed, check it in /verify"),
        SendProblem::Unknown => format!(
            "siggy can't read whether you verified {who}. \
             Compare the number in /verify, or choose there to send anyway"
        ),
        SendProblem::Captcha => "Signal asks for a captcha, see the signal-cli docs".to_string(),
        SendProblem::RateLimit => "Signal limits how much you can send, try later".to_string(),
        SendProblem::Network => format!("Signal could not be reached for {who}"),
        SendProblem::Unregistered => format!("not on Signal any more: {who}"),
        SendProblem::Other => format!("signal-cli could not send it to {who}"),
    })
}

/// Say who a message didn't reach. Everyone else has it.
pub(super) fn sent_partly(app: &mut App, undelivered: &[Undelivered], total: usize) {
    if let Some(reason) = reason(app, undelivered) {
        let missed = undelivered.len();
        app.status_message = format!("Not delivered to {missed} of {total}: {reason}");
    }
}

/// Say why a message or an edit (`what`) failed.
fn say(app: &mut App, what: &str, why: &SendFailure) {
    let reason = reason(app, &why.undelivered).or_else(|| why.error.clone());
    app.status_message = match reason {
        Some(reason) => format!("{what} not sent: {reason}"),
        None => format!("{what} not sent"),
    };
}

/// The message or edit sent at `local_ts` reached nobody.
pub(crate) fn failed(app: &mut App, conv_id: &str, local_ts: i64, why: &SendFailure) {
    let key = (conv_id.to_string(), local_ts);
    if app.pending.edits.contains_key(&key) {
        edit_failed(app, conv_id, local_ts, why);
    } else {
        super::signal::mark_send_failed(app, conv_id, local_ts);
        say(app, "Message", why);
    }
}

/// Nothing that is on its way gets an answer any more: no message may stay in
/// Sending, and no change that perhaps never went out may stay here.
pub(crate) fn fail_unanswered(app: &mut App, reason: &str) {
    let tokens: Vec<SendToken> = app.pending.sends.keys().cloned().collect();
    for token in tokens {
        let why = SendFailure {
            error: Some(reason.to_string()),
            ..Default::default()
        };
        app.handle_signal_event(SignalEvent::SendFailed { token, why });
    }
    super::undo::fail_all(app, reason);
}

/// A message or an edit has no outcome after a long time (#1006). It is still
/// tracked, as it may go out yet: a message then turns from Failed to Sent,
/// and an edit is only undone once it has failed.
pub(super) fn overdue(app: &mut App, token: &SendToken) {
    let Some(sent) = app.pending.sends.get(token).cloned() else {
        return;
    };
    let what = if app.pending.edits.contains_key(&sent) {
        "Edit"
    } else {
        super::signal::mark_send_failed(app, &sent.0, sent.1);
        "Message"
    };
    app.status_message = format!("{what} not confirmed, it may still go out");
}

/// The edit sent at `local_ts` reached nobody.
pub(crate) fn edit_failed(app: &mut App, conv_id: &str, local_ts: i64, why: &SendFailure) {
    let edit = app.pending.edits.remove(&(conv_id.to_string(), local_ts));
    let typed = edit.as_ref().map(|edit| edit.typed.clone());
    if let Some(edit) = edit {
        undo_edit(app, conv_id, local_ts, edit);
    }
    say(app, "Edit", why);
    let is_held = why.undelivered.iter().any(|missed| {
        cfg!(feature = "native-backend")
            && matches!(missed.problem, SendProblem::Identity | SendProblem::Unknown)
    });
    if is_held && typed.is_some_and(|typed| typed != app.input.buffer) {
        app.status_message
            .push_str(". Up brings back what you typed");
    }
}

/// What `--send` says about a message that is held (#1012). signal-cli has
/// words of its own for its refusals.
pub(crate) fn held_text(why: &SendFailure) -> Option<String> {
    let held = |problem| {
        why.undelivered
            .iter()
            .any(|missed| missed.problem == problem)
    };
    if !cfg!(feature = "native-backend") {
        return None;
    }
    let what = if held(SendProblem::Identity) {
        "the safety number has changed for"
    } else if held(SendProblem::Unknown) {
        "siggy can't read whether you verified"
    } else {
        return None;
    };
    let people = why
        .undelivered
        .iter()
        .filter_map(|missed| missed.person.as_deref());
    let people: Vec<&str> = people.collect();
    Some(format!(
        "not sent: {what} {}. Start siggy, open the chat and compare the number in /verify, \
         or choose there to send anyway",
        people.join(", ")
    ))
}

/// Our own text row at `timestamp_ms`.
fn own_row<'a>(app: &'a App, conv_id: &str, timestamp_ms: i64) -> Option<&'a DisplayMessage> {
    let conv = app.store.conversations.get(conv_id)?;
    conv.messages
        .iter()
        .find(|m| m.timestamp_ms == timestamp_ms && RowAuthor::Me.owns(m, true))
}

/// Show the text that everyone else still sees, and put what was typed back
/// into the composer if that is free.
fn undo_edit(app: &mut App, conv_id: &str, local_ts: i64, edit: PendingEdit) {
    // Another edit of the same message was made on top of this one. If it
    // fails too, it goes back to what was there before both.
    let mut later: Vec<_> = app
        .pending
        .edits
        .iter_mut()
        .filter(|((conv, at), other)| conv == conv_id && *at > local_ts && other.row == edit.row)
        .collect();
    later.sort_by_key(|((_, at), _)| *at);
    if let Some((_, next)) = later.into_iter().next() {
        next.before = edit.before;
        return;
    }
    // Changed or deleted elsewhere since.
    let shown = own_row(app, conv_id, edit.timestamp_ms);
    if shown.is_none_or(|m| m.is_deleted || !edit.sent.is_shown_by(m)) {
        return;
    }
    let before = &edit.before;
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in conv.message_rows_mut(edit.timestamp_ms, &RowAuthor::Me, true) {
            before.put_back(m);
        }
    }
    app.db_warn_visible(
        app.db.set_message_body(
            conv_id,
            edit.timestamp_ms,
            &RowAuthor::Me,
            &before.body,
            &before.style_ranges,
            before
                .body_raw
                .as_deref()
                .map(|raw| (raw, before.mentions.as_slice())),
            before.is_edited,
        ),
        "undo edit",
    );
    if !before.mentions.is_empty() {
        // Someone mentioned may have another name by now.
        app.store.rebuild_mention_display(&app.db);
    }
    let free = app.input.buffer.is_empty()
        && app.editing_message.is_none()
        && app.reply_target.is_none()
        && app.pending_attachment.is_none()
        && app.active_conversation.as_deref() == Some(conv_id);
    if free {
        app.editing_message = Some(EditTarget {
            timestamp_ms: edit.timestamp_ms,
            conv_id: conv_id.to_string(),
            original: edit.typed.clone(),
        });
        app.autocomplete.pending_mentions = edit.picks;
        app.input.cursor = edit.typed.len();
        app.input.buffer = edit.typed;
    }
}
