//! A chat deleted, or its history cleared, on another of our devices (#860).
//!
//! That device names the newest messages it had. Everything up to the newest
//! of them that siggy has goes here too, and anything newer stays: it came
//! after the deletion. The chat itself goes if it was deleted there and
//! nothing is left in it. None of this can be undone, so without such a
//! message nothing goes at all. A second delivery finds none, as the first
//! took them along, so a replay does nothing.

use crate::app::{App, OverlayKind};
use crate::domain::{EmojiPickerSource, GroupMenuState};

use super::revisions;
use super::signal::delete_for_me_matches_exactly;

/// `recent_lasting` only counts if siggy has none of `recent`, because they
/// have disappeared here.
pub(super) fn handle(
    app: &mut App,
    conv_id: &str,
    recent: &[(String, i64)],
    recent_lasting: &[(String, i64)],
    is_full_delete: bool,
) {
    let chats = app.store.account_ids(conv_id);
    let limit = [recent, recent_lasting].into_iter().find_map(|anchors| {
        let newest = |chat: &String| newest_match(app, chat, anchors);
        chats.iter().filter_map(newest).max()
    });
    let Some(limit) = limit else {
        crate::debug_log::log("chat deleted elsewhere: none of its messages is here, nothing done");
        return;
    };
    for chat in &chats {
        if !app.remove_messages_up_to(chat, limit) {
            continue;
        }
        app.search.forget(|result| {
            let authors = app.db.message_authors(chat, result.timestamp_ms);
            result.conv_id == *chat && authors.is_ok_and(|authors| authors.is_empty())
        });
        let is_empty = app.db.count_rows(chat).is_ok_and(|(rows, _)| rows == 0);
        if is_full_delete && is_empty {
            remove_chat(app, chat);
        }
    }
}

/// The other device had no messages in the chat, only notices of its own. If
/// siggy has a message there, the two don't agree, and the chat stays.
pub(super) fn handle_local_only(app: &mut App, conv_id: &str) {
    let chats = app.store.account_ids(conv_id);
    let has_no_messages = |chat: &String| {
        let rows = app.db.count_rows(chat);
        rows.is_ok_and(|(_, messages)| messages == 0)
    };
    if !chats.iter().all(has_no_messages) {
        crate::debug_log::log("empty chat deleted elsewhere: it has messages here, nothing done");
        return;
    }
    for chat in &chats {
        remove_chat(app, chat);
    }
}

/// When the newest of `anchors` that is stored in `chat` was sent, by the
/// rule for a single message. An anchor may name an edit.
fn newest_match(app: &App, chat: &str, anchors: &[(String, i64)]) -> Option<i64> {
    let sent = |(author, timestamp): &(String, i64)| {
        let author = app.store.row_author(author, &app.account);
        let sent = revisions::original(app, Some(chat), *timestamp, Some(&author));
        let is_here = delete_for_me_matches_exactly(app, chat, sent, &author);
        is_here.then_some(sent)
    };
    anchors.iter().filter_map(sent).max()
}

/// Remove the chat as `/delete` does, but tell nobody: the other device
/// already has.
fn remove_chat(app: &mut App, chat: &str) {
    let name = app.conversation_name(chat).to_string();
    let is_open = app.active_conversation.as_deref() == Some(chat);
    app.remove_conversation(chat);
    if is_open {
        close_chat_overlay(app);
        app.status_message = format!("Chat \"{name}\" was deleted on another device");
        // Without a chat it can't be sent. Opening another one clears the
        // composer, so it goes to the history too.
        let typed = app.input.buffer.clone();
        if !typed.trim().is_empty() {
            app.input.push_history(typed);
            app.status_message += ". Your text is kept, Up brings it back";
        }
    }
    match app.current_overlay {
        Some(OverlayKind::Forward) => app.update_forward_filter(),
        Some(OverlayKind::Palette) => app.refresh_palette_filter(),
        _ => {}
    }
}

/// Close an overlay that is about the chat that was open, or a message in it.
fn close_chat_overlay(app: &mut App) {
    let is_about_chat = match app.current_overlay {
        Some(
            OverlayKind::PollVote
            | OverlayKind::PinDuration
            | OverlayKind::ActionMenu
            | OverlayKind::DeleteConfirm
            | OverlayKind::DeleteConversationConfirm
            | OverlayKind::FilePicker
            | OverlayKind::ReactionPicker
            | OverlayKind::MessageRequest
            | OverlayKind::Verify
            | OverlayKind::Forward
            | OverlayKind::Autocomplete,
        ) => true,
        Some(OverlayKind::EmojiPicker) => app.emoji_picker.source == EmojiPickerSource::Reaction,
        Some(OverlayKind::GroupMenu) => app.group_menu.state != Some(GroupMenuState::Create),
        _ => false,
    };
    if is_about_chat {
        app.close_overlay();
    }
}
