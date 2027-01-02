//! Overlay key and action handlers extracted from `App`.
//!
//! These are user-initiated actions on existing messages -- pinning, unpinning,
//! and voting in polls. They sit alongside `handlers/input.rs` (composer text
//! dispatch) and `handlers/signal.rs` (signal-cli event dispatch). Splitting
//! them out lets `handlers::signal::handle_system_message` and
//! `handlers::signal::store_poll_vote` stay inside `handlers` -- those
//! calls are now internal to `handlers::keys` rather than crossing the
//! `app.rs` boundary.

use std::path::PathBuf;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use crate::app::{
    ActionMenuHint, App, GroupMenuHint, GroupMenuState, InputMode, OverlayKind, PIN_DURATIONS,
    QUICK_REACTIONS, SETTINGS, SETTINGS_VISUAL_ORDER, SendRequest, is_in_rect,
};
use crate::attachment_path::{self, ReceivedDirs};
use crate::autocomplete::AutocompleteMode;
use crate::conversation_store::DisplayMessage;
use crate::db::{PinChange, RowAuthor};
use crate::domain::{
    EmojiPickerAction, EmojiPickerSource, MessageTarget, PaletteItem, PollVotePending, Undo,
};
use crate::handlers::input::{outgoing_attachment_prefix, outgoing_caption, send_plain};
use crate::input::{next_char_pos, prev_char_pos};
use crate::keybindings::{self, BindingMode, KeyAction};
use crate::list_overlay::{ListKeyAction, classify_list_key};
use crate::signal::types::{MessageStatus, PollVote};

use super::revisions;

// ---------------------------------------------------------------------------
// Shared message actions (#493)
//
// Each action below is reachable three ways: a Normal-mode key, an
// Insert-mode key (in alternative keybinding profiles), and the per-message
// action menu. They were previously copy-pasted at all three call sites with
// subtle drift; these are the single implementations. All return
// Option<SendRequest> so call-site match arms stay single expressions, even
// though most never dispatch anything.
//
// Mode note: actions that move the user into the composer set
// `mode = InputMode::Insert` unconditionally. From Normal mode and the
// action menu that is the intended transition; from Insert mode it is an
// idempotent no-op, which is why one implementation serves all three sites.
// ---------------------------------------------------------------------------

/// Run `act` on `target`, whatever is focused or newest by now (#944). When
/// that message is gone, do nothing and say so.
fn act_on(
    app: &mut App,
    target: MessageTarget,
    act: impl FnOnce(&mut App) -> Option<SendRequest>,
) -> Option<SendRequest> {
    app.close_overlay();
    if app.find_target(&target).is_none() {
        app.status_message = "nothing done: that message is gone".to_string();
        return None;
    }
    app.scroll.opened_on = Some(target);
    let request = act(app);
    // An overlay that `act` opened is about the same message.
    if !app.has_overlay() {
        app.scroll.opened_on = None;
    }
    request
}

/// Close the overlay and run `act` on the message it was opened on.
fn act_on_opened(
    app: &mut App,
    act: impl FnOnce(&mut App) -> Option<SendRequest>,
) -> Option<SendRequest> {
    let target = app.scroll.opened_on.take();
    app.close_overlay();
    act_on(app, target?, act)
}

/// Wire id of the focused message's author, for an action addressed to
/// them; `None` when it can't be named
/// ([`ConversationStore::message_author_id`](crate::conversation_store::ConversationStore::message_author_id)).
pub(crate) fn focused_author(app: &App) -> Option<String> {
    let conv_id = app.active_conversation.as_deref()?;
    let msg = app.selected_message()?;
    app.store.message_author_id(conv_id, msg, &app.account)
}

/// Refuse `action` on the focused message when its author can't be named:
/// a sender the envelope left out (#896 follow-up), or a pre-schema-v6
/// group row whose display name matches nobody or several people (#904
/// follow-up). Says so on the status line. True when refused.
pub(crate) fn refuse_unknown_sender(app: &mut App, action: &str) -> bool {
    if app.selected_message().is_some() && focused_author(app).is_none() {
        app.status_message = DisplayMessage::unknown_sender_refusal(action);
        return true;
    }
    false
}

/// Refuse `action` on a message of ours that nobody else has: they would know
/// it by the timestamp it gets when it is sent (#933). `opening` a menu for
/// it, or acting on it. True when refused.
pub(crate) fn refuse_unsent(app: &mut App, action: &str, opening: bool) -> bool {
    let why = match app.selected_message().and_then(|m| m.status) {
        // It may be sent by the time something is picked.
        Some(MessageStatus::Sending) if !opening => "is still being sent",
        Some(MessageStatus::Failed) => "was never sent",
        _ => return false,
    };
    app.status_message = format!("can't {action}: this message {why}");
    true
}

/// Start a quoted reply to the focused message and enter the composer.
pub(crate) fn execute_reply(app: &mut App) -> Option<SendRequest> {
    if refuse_unknown_sender(app, "reply") {
        return None;
    }
    if let Some(msg) = app.selected_message()
        && !msg.is_system
        && !msg.is_deleted
        && let Some(phone) = focused_author(app)
        && let Some(target) = app.selected_target()
    {
        // A file is quoted by its name.
        let text = crate::attachment_path::quote_text(&msg.body);
        let snippet: String = if text.chars().count() > 50 {
            format!("{}…", text.chars().take(50).collect::<String>())
        } else {
            text.to_string()
        };
        app.reply_target = Some((phone, snippet, target));
        app.mode = InputMode::Insert;
    }
    None
}

/// Start editing the focused message (own, non-deleted messages only) with
/// its body pre-loaded into the composer and its mentions restored as
/// picked mentions, so the edit keeps every mention whose `@Name` it still
/// contains, and its styles written back as markup (#880), so an unchanged
/// edit keeps them. When markup can't write them losslessly the text loads
/// plain and the status line says so.
pub(crate) fn execute_edit(app: &mut App) -> Option<SendRequest> {
    // Already impossible (only our own messages are editable), but said.
    if refuse_unknown_sender(app, "edit") {
        return None;
    }
    // A file sent from another device has a row of its own, without text.
    if app
        .selected_message()
        .is_some_and(|m| m.is_outgoing() && attachment_path::is_file(m) && !m.is_deleted)
    {
        app.status_message = "A file can't be edited, only text".to_string();
        return None;
    }
    if let Some(msg) = app.selected_message()
        && msg.is_outgoing()
        && !msg.is_deleted
        && !msg.is_system
    {
        let ts = msg.timestamp_ms;
        // The caption only: an attachment prefix is not part of the text
        // the edit replaces, and the edit keeps it (#875).
        let caption =
            crate::handlers::input::outgoing_caption(&msg.body, msg.image_path.as_deref());
        let caption_start = msg.body.len() - caption.len();
        // Each shown mention becomes a pick of the name it shows, which the
        // send path binds back to its `@Name` (#876). Picks left from a
        // draft the edit replaces are dropped with it.
        let shown: Vec<(usize, usize, &str)> = crate::conversation_store::shown_mentions(
            &msg.body,
            msg.body_raw.as_deref(),
            &msg.mentions,
            &msg.mention_ranges,
            &app.store.uuid_to_name,
        )
        .into_iter()
        .filter(|&(start, end, _)| start >= caption_start && end > start + 1)
        .collect();
        let picks: Vec<(String, Option<String>)> = shown
            .iter()
            .map(|&(start, end, uuid)| {
                (msg.body[start + 1..end].to_string(), Some(uuid.to_string()))
            })
            .collect();
        // Where they sit in the caption, for the markup to bind them there.
        let shown: Vec<(usize, usize)> = shown
            .iter()
            .map(|&(start, end, _)| (start - caption_start, end - caption_start))
            .collect();
        // The caption's styles, written back as markup (#880). A range
        // reaching into the attachment prefix (or a malformed one) can't be.
        let ranges: Option<Vec<_>> = msg
            .style_ranges
            .iter()
            .map(|&(s, e, st)| {
                (s >= caption_start && e >= s).then(|| (s - caption_start, e - caption_start, st))
            })
            .collect();
        let caption = caption.to_string();
        if let Some(ref conv_id) = app.active_conversation {
            let conv_id = conv_id.clone();
            app.autocomplete.pending_mentions = picks;
            let body = match ranges
                .and_then(|r| crate::handlers::input::edit_markup(app, &caption, &r, &shown))
            {
                Some(marked) => marked,
                None => {
                    // Plain text: what sending it does to the styles is
                    // what the status line warns of.
                    app.status_message =
                        "editing: this message's styles can't be written as markup, so sending may change them"
                            .to_string();
                    caption
                }
            };
            app.editing_message = Some(crate::app::EditTarget {
                timestamp_ms: ts,
                conv_id,
                original: body.clone(),
            });
            app.input.buffer = body;
            app.input.cursor = app.input.buffer.len();
            app.mode = InputMode::Insert;
        }
    }
    None
}

/// Open the reaction picker for the focused message.
pub(crate) fn execute_react(app: &mut App) -> Option<SendRequest> {
    if refuse_unknown_sender(app, "react") || refuse_unsent(app, "react", true) {
        return None;
    }
    if app.selected_message().is_some_and(|m| !m.is_system) {
        app.open_overlay(OverlayKind::ReactionPicker);
        app.reactions.picker_index = 0;
    }
    None
}

/// The text and the file a forward of `msg` sends, or the name of its file
/// if that isn't here. The text never has a path in it: that means nothing
/// on another device.
fn forwarded(app: &App, msg: &DisplayMessage) -> Result<(String, Option<PathBuf>), String> {
    let image = msg.image_path.as_deref();
    if msg.is_attachment {
        let dirs = ReceivedDirs::new(&app.media.download_dir);
        return match attachment_path::file_to_send(msg, &app.account, &dirs) {
            Some(file) => Ok((String::new(), Some(file))),
            None => Err(attachment_path::quote_text(&msg.body).to_string()),
        };
    }
    if attachment_path::is_unmarked_file(msg) {
        return Err(attachment_path::quote_text(&msg.body).to_string());
    }
    // Sent from here: the caption follows the file's label. Only an image's
    // path is known, and only until siggy is closed.
    if msg.is_outgoing()
        && let Some(label) = outgoing_attachment_prefix(&msg.body, image)
    {
        return match image.map(PathBuf::from).filter(|path| path.is_file()) {
            Some(file) => Ok((outgoing_caption(&msg.body, image).to_string(), Some(file))),
            None => Err(label.to_string()),
        };
    }
    Ok((msg.body.clone(), None))
}

/// What a forward of the selected message sends now ([`forwarded`]). Says so
/// if its file isn't here.
fn forward_selected(app: &mut App) -> Option<(String, Option<PathBuf>)> {
    match forwarded(app, app.selected_message()?) {
        Ok(content) => Some(content),
        Err(name) => {
            app.status_message = format!("Can't forward {name}: the file isn't available here");
            None
        }
    }
}

/// Open the forward-to-conversation picker for the focused message. What is
/// sent is looked up again once a chat is picked.
pub(crate) fn execute_forward(app: &mut App) -> Option<SendRequest> {
    if app
        .selected_message()
        .is_some_and(|m| !m.is_system && !m.is_deleted)
    {
        forward_selected(app)?;
        app.open_forward_picker();
    }
    None
}

/// Open the delete-confirmation overlay for the focused message.
pub(crate) fn execute_delete_confirm(app: &mut App) -> Option<SendRequest> {
    if let Some(msg) = app.selected_message()
        && !msg.is_system
        && !msg.is_deleted
    {
        app.open_overlay(OverlayKind::DeleteConfirm);
    }
    None
}

/// Jump to the next (`forward`) or previous search result, if any.
pub(crate) fn execute_search_jump(app: &mut App, forward: bool) -> Option<SendRequest> {
    if !app.search.results.is_empty() {
        app.jump_to_search_result(forward);
    }
    None
}

/// Open the per-message action menu for the focused message.
pub(crate) fn execute_open_action_menu(app: &mut App) -> Option<SendRequest> {
    if app.selected_message().is_some_and(|m| !m.is_system) {
        app.open_overlay(OverlayKind::ActionMenu);
        app.action_menu.index = 0;
    }
    None
}

/// Toggle the pinned state of the currently focused message. For unpinning,
/// this runs the local update immediately. For pinning, it opens the duration
/// picker overlay and defers the actual pin until the user selects a duration.
pub(crate) fn execute_pin_toggle(app: &mut App) -> Option<SendRequest> {
    if refuse_unknown_sender(app, "pin") || refuse_unsent(app, "pin", true) {
        return None;
    }
    let msg = app.selected_message()?;
    if msg.is_system || msg.is_deleted {
        return None;
    }
    if msg.is_pinned {
        // Unpin immediately -- no duration needed.
        return pin_selected(app, None);
    }
    app.open_overlay(OverlayKind::PinDuration);
    app.pin_duration.index = 0;
    None
}

/// Pin the selected message for `duration`, or unpin it (`None`).
fn pin_selected(app: &mut App, duration: Option<i64>) -> Option<SendRequest> {
    if refuse_unsent(app, "pin", false) {
        return None;
    }
    let target_timestamp = app.selected_message()?.timestamp_ms;
    let target_author = focused_author(app)?;
    let recipient = app.active_conversation.clone()?;
    let is_group = app.store.conversations.get(&recipient)?.is_group;

    // Optimistically (un)pin.
    let author = app.store.row_author(&target_author, &app.account);
    let change = match duration {
        Some(seconds) => PinChange::Pin {
            until_ms: super::signal::pin_end(seconds),
        },
        None => PinChange::Unpin,
    };
    super::signal::set_pinned(app, &recipient, target_timestamp, &author, change);
    app.scroll.offset = 0;
    app.scroll.focused_index = None;

    let target_timestamp = revisions::latest(app, &recipient, target_timestamp, &author);
    Some(match duration {
        Some(pin_duration) => SendRequest::Pin {
            recipient,
            is_group,
            target_author,
            target_timestamp,
            pin_duration,
        },
        None => SendRequest::Unpin {
            recipient,
            is_group,
            target_author,
            target_timestamp,
        },
    })
}

/// Handle a key press while the pin duration picker overlay is open.
pub fn handle_pin_duration_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let action = classify_list_key(code, false);
    if crate::list_overlay::apply_nav(&action, &mut app.pin_duration.index, PIN_DURATIONS.len()) {
        return None;
    }
    match action {
        ListKeyAction::Select => {
            let duration = PIN_DURATIONS[app.pin_duration.index].0;
            act_on_opened(app, |app| pin_selected(app, Some(duration)))
        }
        ListKeyAction::Close => {
            app.close_overlay();
            None
        }
        _ => None,
    }
}

/// Handle a key press while the poll vote overlay is open.
pub fn handle_poll_vote_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let (option_count, allow_multiple) = {
        let pending = app.poll_vote.pending.as_ref()?;
        (pending.options.len(), pending.allow_multiple)
    };
    let action = classify_list_key(code, false);
    if crate::list_overlay::apply_nav(&action, &mut app.poll_vote.index, option_count) {
        return None;
    }
    match code {
        KeyCode::Char(' ') => {
            if allow_multiple {
                if let Some(sel) = app.poll_vote.selections.get_mut(app.poll_vote.index) {
                    *sel = !*sel;
                }
            } else {
                // Single select: clear all, select current.
                for sel in &mut app.poll_vote.selections {
                    *sel = false;
                }
                if let Some(sel) = app.poll_vote.selections.get_mut(app.poll_vote.index) {
                    *sel = true;
                }
            }
            None
        }
        KeyCode::Enter => {
            let selected: Vec<i64> = app
                .poll_vote
                .selections
                .iter()
                .enumerate()
                .filter(|&(_, &sel)| sel)
                .map(|(i, _)| i as i64)
                .collect();
            if selected.is_empty() {
                app.status_message = "Pick an option with Space first".to_string();
                return None;
            }
            let pending = app.poll_vote.pending.take()?;
            // An unchanged vote is sent too: the ones cast before v1.18.1
            // never reached anyone, and voting again is how to send them.
            act_on_opened(app, |app| Some(cast_poll_vote(app, pending, selected)))
        }
        KeyCode::Esc => {
            app.close_overlay();
            app.poll_vote.pending = None;
            None
        }
        _ => None,
    }
}

/// The options our vote on a poll stands for, in order. Empty if we haven't
/// voted.
pub(crate) fn voted_options(app: &App, conv_id: &str, poll_timestamp: i64) -> Vec<i64> {
    let vote = super::signal::own_poll_vote(app, conv_id, poll_timestamp);
    let mut options = vote.map_or_else(Vec::new, |v| v.option_indexes);
    options.sort_unstable();
    options.dedup();
    options
}

/// Show our vote at once and build its request, which undoes it if it fails
/// (#912). Its count is above that of every vote of ours on this poll seen
/// so far, here or from the phone: other clients drop a vote whose count is
/// not.
fn cast_poll_vote(app: &mut App, poll: PollVotePending, option_indexes: Vec<i64>) -> SendRequest {
    use super::signal::{own_poll_vote, store_poll_vote};

    let previous = own_poll_vote(app, &poll.conv_id, poll.poll_timestamp);
    let spent = app
        .poll_vote
        .spent_counts
        .entry((poll.conv_id.clone(), poll.poll_timestamp))
        .or_insert(0);
    *spent = previous.as_ref().map_or(0, |v| v.vote_count).max(*spent) + 1;
    let sent = PollVote {
        voter: app.account.clone(),
        voter_name: None,
        option_indexes: option_indexes.clone(),
        vote_count: *spent,
    };
    store_poll_vote(app, &poll.conv_id, poll.poll_timestamp, sent.clone());

    SendRequest::PollVote {
        recipient: poll.conv_id.clone(),
        is_group: poll.is_group,
        poll_author: poll.poll_author,
        poll_timestamp: poll.poll_timestamp,
        option_indexes,
        vote_count: sent.vote_count,
        undo: Undo::PollVote {
            conv_id: poll.conv_id,
            poll_timestamp: poll.poll_timestamp,
            sent,
            previous,
        },
    }
}

/// Handle a mouse event: scroll the message list, translate scroll to j/k while
/// an overlay is open, and route left-clicks to links / sidebar / composer.
pub fn handle_mouse_event(app: &mut App, event: MouseEvent) -> Option<SendRequest> {
    if !app.mouse.enabled {
        return None;
    }

    // When overlays are open, translate scroll to j/k navigation and Esc on outside click
    if app.has_overlay() {
        // Help scrolls by 3 lines per wheel notch, like the message pane (#798).
        if app.is_overlay(OverlayKind::Help) {
            match event.kind {
                MouseEventKind::ScrollUp => app.scroll_help(-3),
                MouseEventKind::ScrollDown => app.scroll_help(3),
                _ => {}
            }
            return None;
        }
        match event.kind {
            MouseEventKind::ScrollUp => app.handle_overlay_key(KeyCode::Char('k')),
            MouseEventKind::ScrollDown => app.handle_overlay_key(KeyCode::Char('j')),
            _ => (false, None),
        };
        return None;
    }

    match event.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            handle_left_click(app, event.column, event.row);
        }
        MouseEventKind::ScrollUp
            if is_in_rect(event.column, event.row, app.mouse.messages_area) =>
        {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_add(3);
            app.scroll.focused_index = None;
        }
        MouseEventKind::ScrollDown
            if is_in_rect(event.column, event.row, app.mouse.messages_area) =>
        {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_sub(3);
            app.scroll.focused_index = None;
        }
        _ => {}
    }
    None
}

fn handle_left_click(app: &mut App, col: u16, row: u16) {
    // 1. Check link regions first (highest priority -- links overlay everything)
    for link in &app.image.link_regions {
        if row == link.y && col >= link.x && col < link.x + link.width {
            let url = link.url.clone();
            app.open_url(&url);
            return;
        }
    }

    // 2. Sidebar click -- switch conversation
    if let Some(inner) = app.mouse.sidebar_inner
        && is_in_rect(col, row, inner)
    {
        let index = (row - inner.y) as usize;
        // Use the exact order the sidebar rendered last frame (stale and
        // archived conversations are hidden from the normal view, so indexing
        // conversation_order directly would select the wrong row).
        let sidebar_list = if !app.mouse.sidebar_display_order.is_empty() {
            &app.mouse.sidebar_display_order
        } else if app.is_overlay(OverlayKind::SidebarFilter)
            && !app.sidebar_filter.filtered.is_empty()
        {
            &app.sidebar_filter.filtered
        } else {
            &app.store.conversation_order
        };
        if index < sidebar_list.len() {
            let conv_id = sidebar_list[index].clone();
            app.clear_sidebar_filter();
            app.join_conversation(&conv_id);
        }
        return;
    }

    // 3. Input area click -- position cursor and enter Insert mode
    if is_in_rect(col, row, app.mouse.input_area) {
        app.mode = InputMode::Insert;
        let prefix_cols = crate::ui::composer_prefix_cols(app);
        app.input.cursor = crate::ui::cursor_byte_for_click(
            &app.input.buffer,
            app.input.cursor,
            app.mouse.input_area,
            prefix_cols,
            col,
            row,
        );
    }
}

/// Handle an Insert-mode key. Edits the composer and drives typing-indicator
/// dispatch; alternative keybinding profiles may also bind message actions here.
pub fn handle_insert_key(
    app: &mut App,
    modifiers: KeyModifiers,
    code: KeyCode,
) -> Option<SendRequest> {
    dismiss_clear_confirm(app);
    match app
        .keybindings
        .resolve(modifiers, code, BindingMode::Insert)
    {
        Some(KeyAction::ExitInsert) => {
            app.mode = InputMode::Normal;
            app.pending_normal_key = None; // defensive reset
            app.close_overlay();
            app.reply_target = None;
            app.editing_message = None;
            if app.typing.reset() {
                return app.build_typing_request(true);
            }
            None
        }
        Some(KeyAction::InsertNewline) => {
            app.input.buffer.insert(app.input.cursor, '\n');
            app.input.cursor += 1;
            app.close_overlay();
            app.typing.last_keypress = Some(Instant::now());
            if !app.typing.sent && !app.input.buffer.starts_with('/') && app.may_show_typing() {
                app.typing.sent = true;
                return app.build_typing_request(false);
            }
            None
        }
        Some(KeyAction::SendMessage) => {
            let was_typing = app.typing.reset();
            let result = app.handle_input();
            if result.is_some() {
                result
            } else if was_typing {
                app.build_typing_request(true)
            } else {
                None
            }
        }
        Some(KeyAction::DeleteWordBack) => delete_word_back(app),
        // Actions that alternative profiles (Emacs/Minimal) may bind in Insert mode
        Some(KeyAction::ScrollDown) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_sub(1);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::ScrollUp) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_add(1);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::CursorLeft) => {
            app.input.cursor = prev_char_pos(&app.input.buffer, app.input.cursor);
            None
        }
        Some(KeyAction::CursorRight) => {
            app.input.cursor = next_char_pos(&app.input.buffer, app.input.cursor);
            None
        }
        Some(KeyAction::LineStart) => {
            app.input.cursor = app.current_line_start();
            None
        }
        Some(KeyAction::LineEnd) => {
            app.input.cursor = app.current_line_end();
            None
        }
        Some(KeyAction::DeleteChar) => {
            if app.input.cursor < app.input.buffer.len() {
                app.input.buffer.remove(app.input.cursor);
            }
            None
        }
        Some(KeyAction::DeleteToEnd) => {
            let line_end = app.current_line_end();
            app.input.buffer.drain(app.input.cursor..line_end);
            None
        }
        Some(KeyAction::CopyMessage) => {
            app.copy_selected_message(false);
            None
        }
        Some(KeyAction::CopyAllMessages) => {
            app.copy_selected_message(true);
            None
        }
        Some(KeyAction::React) => execute_react(app),
        Some(KeyAction::Quote) => execute_reply(app),
        Some(KeyAction::EditMessage) => execute_edit(app),
        Some(KeyAction::ForwardMessage) => execute_forward(app),
        Some(KeyAction::DeleteMessage) => execute_delete_confirm(app),
        Some(KeyAction::NextSearchResult) => execute_search_jump(app, true),
        Some(KeyAction::PrevSearchResult) => execute_search_jump(app, false),
        Some(KeyAction::OpenActionMenu) => execute_open_action_menu(app),
        Some(KeyAction::PinMessage) => execute_pin_toggle(app),
        Some(KeyAction::JumpToQuote) => {
            app.jump_to_quote();
            None
        }
        Some(KeyAction::JumpBack) => {
            app.jump_back();
            None
        }
        _ => {
            // Ctrl+Backspace arrives as Ctrl+H or Backspace+Ctrl (#816).
            if is_ctrl_backspace(modifiers, code) {
                return delete_word_back(app);
            }
            let needs_ac_update = matches!(
                code,
                KeyCode::Backspace | KeyCode::Delete | KeyCode::Char(_)
            );
            app.apply_input_edit(code);
            if needs_ac_update {
                app.update_autocomplete();
            }
            if matches!(
                code,
                KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete
            ) {
                app.typing.last_keypress = Some(Instant::now());
                if app.input.buffer.is_empty() && app.typing.sent {
                    app.typing.sent = false;
                    app.typing.last_keypress = None;
                    return app.build_typing_request(true);
                }
                if !app.typing.sent
                    && !app.input.buffer.is_empty()
                    && !app.input.buffer.starts_with('/')
                    && app.may_show_typing()
                {
                    app.typing.sent = true;
                    return app.build_typing_request(false);
                }
            }
            None
        }
    }
}

/// Ctrl+Backspace. Legacy terminals send BS (`0x08`), which crossterm turns
/// into `Ctrl+h`. The Kitty protocol sends `Backspace` with CONTROL instead.
fn is_ctrl_backspace(modifiers: KeyModifiers, code: KeyCode) -> bool {
    if !modifiers.contains(KeyModifiers::CONTROL) || modifiers.contains(KeyModifiers::ALT) {
        return false;
    }
    matches!(
        code,
        KeyCode::Backspace | KeyCode::Char('h') | KeyCode::Char('\u{8}')
    )
}

/// Delete the word before the cursor and refresh autocomplete / typing.
fn delete_word_back(app: &mut App) -> Option<SendRequest> {
    app.delete_word_back();
    app.update_autocomplete();
    app.typing.last_keypress = Some(Instant::now());
    if app.input.buffer.is_empty() && app.typing.sent {
        app.typing.sent = false;
        app.typing.last_keypress = None;
        return app.build_typing_request(true);
    }
    if !app.typing.sent
        && !app.input.buffer.is_empty()
        && !app.input.buffer.starts_with('/')
        && app.may_show_typing()
    {
        app.typing.sent = true;
        return app.build_typing_request(false);
    }
    None
}

/// Handle a Normal-mode key. Dispatches to scroll, cursor/edit, or message
/// action sub-behaviors, and tracks the `g`/`d` prefix for `gg`/`dd` sequences.
pub fn handle_normal_key(
    app: &mut App,
    modifiers: KeyModifiers,
    code: KeyCode,
) -> Option<SendRequest> {
    dismiss_clear_confirm(app);
    // Handle pending prefix key (gg, dd sequences)
    if let Some(prev) = app.pending_normal_key.take() {
        match (prev, code) {
            ('g', KeyCode::Char('g')) => {
                // gg = scroll to top
                if let Some(ref id) = app.active_conversation
                    && let Some(conv) = app.store.conversations.get(id)
                {
                    app.scroll.offset = conv.messages.len();
                }
                app.scroll.focused_index = None;
                return None;
            }
            ('d', KeyCode::Char('d')) => {
                // dd = delete the message selected at the first d (#944)
                let target = app.scroll.dd_on.take()?;
                return act_on(app, target, execute_delete_confirm);
            }
            (_, KeyCode::Esc) => {
                // Esc cancels pending prefix
                return None;
            }
            _ => {
                // Not a valid sequence -- fall through to process this key normally
            }
        }
    }

    match app
        .keybindings
        .resolve(modifiers, code, BindingMode::Normal)
    {
        // Scroll
        Some(KeyAction::ScrollDown) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_sub(1);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::ScrollUp) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_add(1);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::FocusNextMessage) => {
            app.sync.user_scrolled = true;
            app.jump_to_adjacent_message(false);
            None
        }
        Some(KeyAction::FocusPrevMessage) => {
            app.sync.user_scrolled = true;
            app.jump_to_adjacent_message(true);
            None
        }
        Some(KeyAction::HalfPageDown) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_sub(10);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::HalfPageUp) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_add(10);
            app.scroll.focused_index = None;
            None
        }
        Some(KeyAction::ScrollToBottom) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = 0;
            app.scroll.focused_index = None;
            None
        }
        // Edit/mode-switch
        Some(KeyAction::InsertAtCursor) => {
            app.mode = InputMode::Insert;
            None
        }
        Some(KeyAction::InsertAfterCursor) => {
            app.input.cursor = next_char_pos(&app.input.buffer, app.input.cursor);
            app.mode = InputMode::Insert;
            None
        }
        Some(KeyAction::InsertLineStart) => {
            app.input.cursor = app.current_line_start();
            app.mode = InputMode::Insert;
            None
        }
        Some(KeyAction::InsertLineEnd) => {
            app.input.cursor = app.current_line_end();
            app.mode = InputMode::Insert;
            None
        }
        Some(KeyAction::OpenLineBelow) => {
            let line_end = app.current_line_end();
            app.input.cursor = line_end;
            app.input.buffer.insert(app.input.cursor, '\n');
            app.input.cursor += 1;
            app.mode = InputMode::Insert;
            None
        }
        Some(KeyAction::CursorLeft) => {
            app.input.cursor = prev_char_pos(&app.input.buffer, app.input.cursor);
            None
        }
        Some(KeyAction::CursorRight) => {
            app.input.cursor = next_char_pos(&app.input.buffer, app.input.cursor);
            None
        }
        Some(KeyAction::LineStart) => {
            app.input.cursor = app.current_line_start();
            None
        }
        Some(KeyAction::LineEnd) => {
            app.input.cursor = app.current_line_end();
            None
        }
        Some(KeyAction::WordForward) => {
            let buf = &app.input.buffer;
            let mut pos = app.input.cursor;
            while pos < buf.len() {
                let c = buf[pos..].chars().next().unwrap();
                if c.is_whitespace() {
                    break;
                }
                pos += c.len_utf8();
            }
            while pos < buf.len() {
                let c = buf[pos..].chars().next().unwrap();
                if !c.is_whitespace() {
                    break;
                }
                pos += c.len_utf8();
            }
            app.input.cursor = pos;
            None
        }
        Some(KeyAction::WordBack) => {
            let buf = &app.input.buffer;
            let mut pos = app.input.cursor;
            while pos > 0 {
                let prev = buf[..pos].chars().next_back().unwrap();
                if !prev.is_whitespace() {
                    break;
                }
                pos -= prev.len_utf8();
            }
            while pos > 0 {
                let prev = buf[..pos].chars().next_back().unwrap();
                if prev.is_whitespace() {
                    break;
                }
                pos -= prev.len_utf8();
            }
            app.input.cursor = pos;
            None
        }
        Some(KeyAction::DeleteChar) => {
            if app.input.cursor < app.input.buffer.len() {
                app.input.buffer.remove(app.input.cursor);
                if app.input.cursor > 0 && app.input.cursor >= app.input.buffer.len() {
                    app.input.cursor = prev_char_pos(&app.input.buffer, app.input.buffer.len());
                }
            }
            None
        }
        Some(KeyAction::DeleteToEnd) => {
            let line_end = app.current_line_end();
            app.input.buffer.drain(app.input.cursor..line_end);
            None
        }
        Some(KeyAction::StartSearch) => {
            app.input.buffer = "/".to_string();
            app.input.cursor = 1;
            app.mode = InputMode::Insert;
            app.update_autocomplete();
            None
        }
        Some(KeyAction::SidebarSearch) => {
            app.sidebar_visible = true;
            app.open_overlay(OverlayKind::SidebarFilter);
            app.sidebar_filter.query.clear();
            app.sidebar_filter.filtered.clear();
            None
        }
        Some(KeyAction::ClearInput) => {
            if !app.input.buffer.is_empty() {
                app.input.buffer.clear();
                app.input.cursor = 0;
                app.autocomplete.pending_mentions.clear();
            }
            None
        }
        // Actions
        Some(KeyAction::CopyMessage) => {
            app.copy_selected_message(false);
            None
        }
        Some(KeyAction::CopyAllMessages) => {
            app.copy_selected_message(true);
            None
        }
        Some(KeyAction::React) => execute_react(app),
        Some(KeyAction::Quote) => execute_reply(app),
        Some(KeyAction::EditMessage) => execute_edit(app),
        Some(KeyAction::ForwardMessage) => execute_forward(app),
        Some(KeyAction::NextSearchResult) => execute_search_jump(app, true),
        Some(KeyAction::PrevSearchResult) => execute_search_jump(app, false),
        Some(KeyAction::OpenActionMenu) => execute_open_action_menu(app),
        Some(KeyAction::PinMessage) => execute_pin_toggle(app),
        Some(KeyAction::JumpToQuote) => {
            app.jump_to_quote();
            None
        }
        Some(KeyAction::JumpBack) => {
            app.jump_back();
            None
        }
        _ => {
            // Handle prefix keys that aren't in the binding map
            if let KeyCode::Char(c) = code
                && modifiers.is_empty()
                && crate::keybindings::NORMAL_SEQUENCES
                    .iter()
                    .any(|&(prefix, _)| prefix == c)
            {
                app.pending_normal_key = Some(c);
                app.scroll.dd_on = app.selected_target();
            }
            None
        }
    }
}

/// Drop a pending "clear the draft" warning after any key other than quit.
fn dismiss_clear_confirm(app: &mut App) {
    if app.input.clear_confirm {
        app.input.clear_confirm = false;
        app.update_status();
    }
}

/// Handle a global keybinding (active in both Normal and Insert mode). Returns
/// true if the key was consumed. Privacy reveal consumes the first key.
/// When locked, subsequent keys route to the lock screen.
pub fn handle_global_key(app: &mut App, modifiers: KeyModifiers, code: KeyCode) -> bool {
    if std::mem::take(&mut app.lock.privacy_scrambled) {
        return true;
    }
    if app.lock.is_locked() {
        return app.handle_lock_key(code);
    }
    let action = app
        .keybindings
        .resolve(modifiers, code, BindingMode::Global);
    if !matches!(action, Some(KeyAction::Quit)) {
        dismiss_clear_confirm(app);
    }
    // An open overlay owns Tab/Shift+Tab (emoji categories, settings,
    // autocomplete, ... - #733). Exempt: MessageRequest auto-opens on
    // unaccepted conversations and would otherwise trap sidebar cycling;
    // SidebarFilter is documented to be cleared by Tab switching (#240).
    // The help overlay pages with PageUp/PageDown (global message-scroll
    // bindings in every profile) and Ctrl+d/Ctrl+u (#798). Overlay handlers
    // only see the KeyCode, so the Ctrl pair is translated here.
    if app.is_overlay(OverlayKind::Help) {
        match (modifiers, code) {
            (_, KeyCode::PageUp | KeyCode::PageDown) => return false,
            (KeyModifiers::CONTROL, KeyCode::Char('d')) => {
                app.handle_help_key(KeyCode::PageDown);
                return true;
            }
            (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
                app.handle_help_key(KeyCode::PageUp);
                return true;
            }
            _ => {}
        }
    }
    let overlay_owns_tab = app.has_overlay()
        && !matches!(
            app.active_overlay(),
            Some(OverlayKind::MessageRequest | OverlayKind::SidebarFilter)
        );
    match action {
        Some(KeyAction::NextConversation | KeyAction::PrevConversation) if overlay_owns_tab => {
            false
        }
        Some(KeyAction::Quit) => {
            // Three steps when a draft is present (#808): warn, clear, quit.
            // An empty composer quits on the first press.
            if app.input.buffer.is_empty() {
                app.input.clear_confirm = false;
                app.should_quit = true;
            } else if !app.input.clear_confirm {
                app.input.clear_confirm = true;
                app.status_message =
                    "Unsent message. Press quit again to clear the draft.".to_string();
            } else {
                app.input.clear_confirm = false;
                app.input.clear_draft();
                app.autocomplete.pending_mentions.clear();
                app.autocomplete.clear();
                if app.is_overlay(OverlayKind::Autocomplete) {
                    app.close_overlay();
                }
                app.status_message = "Draft cleared".to_string();
            }
            true
        }
        Some(KeyAction::NextConversation) => {
            app.next_conversation();
            true
        }
        Some(KeyAction::PrevConversation) => {
            app.prev_conversation();
            true
        }
        Some(KeyAction::ResizeSidebarLeft) => {
            app.resize_sidebar(-2);
            true
        }
        Some(KeyAction::ResizeSidebarRight) => {
            app.resize_sidebar(2);
            true
        }
        Some(KeyAction::PageScrollUp) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_add(5);
            app.scroll.focused_index = None;
            true
        }
        Some(KeyAction::PageScrollDown) => {
            app.sync.user_scrolled = true;
            app.scroll.offset = app.scroll.offset.saturating_sub(5);
            app.scroll.focused_index = None;
            true
        }
        Some(KeyAction::SidebarSearch) => {
            app.sidebar_visible = true;
            app.open_overlay(OverlayKind::SidebarFilter);
            app.sidebar_filter.query.clear();
            app.sidebar_filter.filtered.clear();
            true
        }
        Some(KeyAction::Lock) => {
            app.lock_now();
            true
        }
        Some(KeyAction::Privacy) => {
            app.lock.privacy_scrambled = true;
            true
        }
        // Overlay-open / toggle actions, mirroring the matching slash commands
        // so they can be driven from a keybinding (#202).
        Some(KeyAction::OpenContacts) => {
            app.open_overlay(OverlayKind::Contacts);
            app.contacts_overlay.index = 0;
            app.contacts_overlay.filter.clear();
            app.refresh_contacts_filter();
            true
        }
        Some(KeyAction::OpenSettings) => {
            app.open_overlay(OverlayKind::Settings);
            app.settings_overlay.index = 0;
            app.settings_overlay.mouse_snapshot = app.mouse.enabled;
            true
        }
        Some(KeyAction::OpenHelp) => {
            app.open_overlay(OverlayKind::Help);
            true
        }
        Some(KeyAction::CommandPalette) => {
            app.open_palette();
            true
        }
        Some(KeyAction::ToggleSidebar) => {
            app.sidebar_visible = !app.sidebar_visible;
            true
        }
        Some(KeyAction::Attach) => {
            app.open_file_browser();
            true
        }
        _ => false,
    }
}

/// Route a key press to the handler for the currently active overlay. Returns
/// `(handled, maybe_send)` -- `handled` is false only when no overlay is open.
pub fn handle_overlay_key(app: &mut App, code: KeyCode) -> (bool, Option<SendRequest>) {
    let Some(kind) = app.active_overlay() else {
        return (false, None);
    };
    match kind {
        OverlayKind::SidebarFilter => {
            app.handle_sidebar_filter_key(code);
            (true, None)
        }
        OverlayKind::PollVote => {
            let send = app.handle_poll_vote_key(code);
            (true, send)
        }
        OverlayKind::PinDuration => {
            let send = app.handle_pin_duration_key(code);
            (true, send)
        }
        OverlayKind::ActionMenu => {
            let send = app.handle_action_menu_key(code);
            (true, send)
        }
        OverlayKind::DeleteConfirm => {
            let send = app.handle_delete_confirm_key(code);
            (true, send)
        }
        OverlayKind::DeleteConversationConfirm => {
            let send = app.handle_delete_conversation_confirm_key(code);
            (true, send)
        }
        OverlayKind::FilePicker => {
            app.handle_file_browser_key(code);
            (true, None)
        }
        OverlayKind::EmojiPicker => match app.emoji_picker.handle_key(code) {
            EmojiPickerAction::Select(emoji) => {
                let source = app.emoji_picker.source;
                app.emoji_picker.close();
                match source {
                    EmojiPickerSource::Input => {
                        app.close_overlay();
                        app.input.buffer.insert_str(app.input.cursor, &emoji);
                        app.input.cursor += emoji.len();
                        (true, None)
                    }
                    EmojiPickerSource::Reaction => {
                        let react = |app: &mut App| app.prepare_reaction_send_emoji(&emoji);
                        (true, act_on_opened(app, react))
                    }
                }
            }
            EmojiPickerAction::Close => {
                let was_reaction = app.emoji_picker.source == EmojiPickerSource::Reaction;
                app.emoji_picker.close();
                if was_reaction {
                    // Not closed in between: it stays on its message (#944).
                    app.open_overlay(OverlayKind::ReactionPicker);
                } else {
                    app.close_overlay();
                }
                (true, None)
            }
            EmojiPickerAction::None => (true, None),
        },
        OverlayKind::ReactionPicker => {
            let send = app.handle_reaction_picker_key(code);
            (true, send)
        }
        OverlayKind::MessageRequest => {
            let send = app.handle_message_request_key(code);
            (true, send)
        }
        OverlayKind::GroupMenu => {
            let send = app.handle_group_menu_key(code);
            (true, send)
        }
        OverlayKind::About => {
            app.handle_about_key(code);
            (true, None)
        }
        OverlayKind::Profile => {
            let send = app.handle_profile_key(code);
            (true, send)
        }
        OverlayKind::Help => {
            app.handle_help_key(code);
            (true, None)
        }
        OverlayKind::Verify => {
            let send = app.handle_verify_key(code);
            (true, send)
        }
        OverlayKind::Forward => {
            let send = app.handle_forward_key(code);
            (true, send)
        }
        OverlayKind::Contacts => {
            app.handle_contacts_key(code);
            (true, None)
        }
        OverlayKind::Palette => {
            let send = handle_palette_key(app, code);
            (true, send)
        }
        OverlayKind::Search => {
            app.handle_search_key(code);
            (true, None)
        }
        OverlayKind::SettingsProfiles => {
            app.handle_settings_profile_manager_key(code);
            (true, None)
        }
        OverlayKind::ThemePicker => {
            app.handle_theme_key(code);
            (true, None)
        }
        OverlayKind::Keybindings => {
            app.handle_keybindings_key(code);
            (true, None)
        }
        OverlayKind::Customize => {
            app.handle_customize_key(code);
            (true, None)
        }
        OverlayKind::Settings => {
            app.handle_settings_key(code);
            (true, None)
        }
        OverlayKind::Autocomplete => {
            let send = app.handle_autocomplete_key(code);
            (true, send)
        }
    }
}

/// Handle a key press on the session lock screen. Returns true to signal the
/// lock owns the key (it always does while the lock is up).
pub fn handle_lock_key(app: &mut App, code: KeyCode) -> bool {
    // Any char/Backspace clears the transient error so the user can retry.
    // Leave error visible on Enter so a submit failure stays on screen.
    if matches!(code, KeyCode::Char(_) | KeyCode::Backspace) {
        app.lock.error = None;
    }
    match code {
        KeyCode::Char(c) => {
            app.lock.input_buffer.push(c);
            true
        }
        KeyCode::Backspace => {
            app.lock.input_buffer.pop();
            true
        }
        KeyCode::Esc => {
            // Esc clears the current input but does not unlock or change phase.
            app.lock.input_buffer.clear();
            true
        }
        KeyCode::Enter => {
            app.submit_lock_input();
            true
        }
        _ => true, // swallow all other keys; lock screen owns input fully
    }
}

/// Handle keybinding capture: intercepts ALL keys when capturing a new binding.
pub fn handle_keybinding_capture(app: &mut App, modifiers: KeyModifiers, code: KeyCode) {
    if code == KeyCode::Esc && modifiers == KeyModifiers::NONE {
        app.keybindings_overlay.capturing = false;
        app.status_message.clear();
        return;
    }

    let (mode, action) = app.keybindings_overlay_item(app.keybindings_overlay.index);
    let Some(action) = action else {
        app.keybindings_overlay.capturing = false;
        return;
    };

    // Strip SHIFT for Char keys -- case is encoded in the character itself
    let modifiers = if matches!(code, KeyCode::Char(_)) {
        modifiers - KeyModifiers::SHIFT
    } else {
        modifiers
    };
    let combo = keybindings::KeyCombo { modifiers, code };
    let displaced = app.keybindings.rebind(mode, action, combo.clone());
    app.keybindings_overlay.capturing = false;

    if let Some(displaced_action) = displaced
        && displaced_action != action
    {
        app.status_message = format!(
            "'{}' was bound to {}. Accept? (y/n)",
            keybindings::format_key_combo(&combo),
            keybindings::action_label(displaced_action)
        );
        app.keybindings_overlay.conflict = Some((displaced_action, combo));
        return;
    }
    app.status_message = format!(
        "{} \u{2192} {}",
        keybindings::action_label(action),
        keybindings::format_key_combo(&combo)
    );
}

/// Handle a key press while the /group menu (and its sub-states) is open.
pub fn handle_group_menu_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let state = app.group_menu.state.clone()?;
    match state {
        GroupMenuState::Menu => {
            let items = app.group_menu_items();
            let item_count = items.len();
            match code {
                KeyCode::Char('j') | KeyCode::Down
                    if app.group_menu.index < item_count.saturating_sub(1) =>
                {
                    app.group_menu.index += 1;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    app.group_menu.index = app.group_menu.index.saturating_sub(1);
                }
                KeyCode::Enter => {
                    if let Some(action) = items.get(app.group_menu.index) {
                        app.transition_group_menu(action.key_hint);
                    }
                }
                KeyCode::Char(c) => {
                    if let Some(hint) = GroupMenuHint::from_char(c)
                        && items.iter().any(|a| a.key_hint == hint)
                    {
                        app.transition_group_menu(hint);
                    }
                }
                KeyCode::Esc => {
                    app.group_menu.state = None;
                    app.close_overlay();
                }
                _ => {}
            }
            None
        }
        GroupMenuState::Members => {
            let member_count = app.group_menu.filtered.len();
            match code {
                KeyCode::Char('j') | KeyCode::Down
                    if app.group_menu.index < member_count.saturating_sub(1) =>
                {
                    app.group_menu.index += 1;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    app.group_menu.index = app.group_menu.index.saturating_sub(1);
                }
                KeyCode::Esc => {
                    app.open_overlay(OverlayKind::GroupMenu);
                    app.group_menu.state = Some(GroupMenuState::Menu);
                    app.group_menu.index = 0;
                }
                _ => {}
            }
            None
        }
        GroupMenuState::AddMember => {
            match code {
                KeyCode::Char('j') | KeyCode::Down
                    if !app.group_menu.filtered.is_empty()
                        && app.group_menu.index < app.group_menu.filtered.len() - 1 =>
                {
                    app.group_menu.index += 1;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    app.group_menu.index = app.group_menu.index.saturating_sub(1);
                }
                KeyCode::Enter => {
                    if let Some((phone, _)) = app.group_menu.filtered.get(app.group_menu.index) {
                        let phone = phone.clone();
                        let group_id = app.active_conversation.clone()?;
                        app.group_menu.state = None;
                        app.close_overlay();
                        app.group_menu.filter.clear();
                        return Some(SendRequest::AddGroupMembers {
                            group_id,
                            members: vec![phone],
                        });
                    }
                }
                KeyCode::Esc => {
                    app.open_overlay(OverlayKind::GroupMenu);
                    app.group_menu.state = Some(GroupMenuState::Menu);
                    app.group_menu.index = 0;
                    app.group_menu.filter.clear();
                }
                KeyCode::Backspace => {
                    app.group_menu.filter.pop();
                    app.group_menu.index = 0;
                    app.refresh_group_add_filter();
                }
                KeyCode::Char(c) if c != 'j' && c != 'k' => {
                    app.group_menu.filter.push(c);
                    app.group_menu.index = 0;
                    app.refresh_group_add_filter();
                }
                _ => {}
            }
            None
        }
        GroupMenuState::RemoveMember => {
            match code {
                KeyCode::Char('j') | KeyCode::Down
                    if !app.group_menu.filtered.is_empty()
                        && app.group_menu.index < app.group_menu.filtered.len() - 1 =>
                {
                    app.group_menu.index += 1;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    app.group_menu.index = app.group_menu.index.saturating_sub(1);
                }
                KeyCode::Enter => {
                    if let Some((phone, name)) = app.group_menu.filtered.get(app.group_menu.index) {
                        app.group_menu.state = Some(GroupMenuState::RemoveConfirm {
                            group_id: app.active_conversation.clone()?,
                            phone: phone.clone(),
                            name: name.clone(),
                        });
                    }
                }
                KeyCode::Esc => {
                    app.open_overlay(OverlayKind::GroupMenu);
                    app.group_menu.state = Some(GroupMenuState::Menu);
                    app.group_menu.index = 0;
                    app.group_menu.filter.clear();
                }
                KeyCode::Backspace => {
                    app.group_menu.filter.pop();
                    app.group_menu.index = 0;
                    app.refresh_group_remove_filter();
                }
                KeyCode::Char(c) if c != 'j' && c != 'k' => {
                    app.group_menu.filter.push(c);
                    app.group_menu.index = 0;
                    app.refresh_group_remove_filter();
                }
                _ => {}
            }
            None
        }
        GroupMenuState::Rename => {
            match code {
                KeyCode::Enter => {
                    let name = app.group_menu.input.trim().to_string();
                    if !name.is_empty() {
                        let group_id = app.active_conversation.clone()?;
                        app.group_menu.state = None;
                        app.close_overlay();
                        app.group_menu.input.clear();
                        return Some(SendRequest::RenameGroup { group_id, name });
                    }
                }
                KeyCode::Esc => {
                    app.open_overlay(OverlayKind::GroupMenu);
                    app.group_menu.state = Some(GroupMenuState::Menu);
                    app.group_menu.index = 0;
                    app.group_menu.input.clear();
                }
                KeyCode::Backspace => {
                    app.group_menu.input.pop();
                }
                KeyCode::Char(c) => {
                    app.group_menu.input.push(c);
                }
                _ => {}
            }
            None
        }
        GroupMenuState::Create => {
            match code {
                KeyCode::Enter => {
                    let name = app.group_menu.input.trim().to_string();
                    if !name.is_empty() {
                        app.group_menu.state = None;
                        app.close_overlay();
                        app.group_menu.input.clear();
                        return Some(SendRequest::CreateGroup { name });
                    }
                }
                KeyCode::Esc => {
                    app.group_menu.state = None;
                    app.close_overlay();
                    app.group_menu.input.clear();
                }
                KeyCode::Backspace => {
                    app.group_menu.input.pop();
                }
                KeyCode::Char(c) => {
                    app.group_menu.input.push(c);
                }
                _ => {}
            }
            None
        }
        GroupMenuState::RemoveConfirm {
            group_id, phone, ..
        } => {
            match code {
                KeyCode::Char('y') => {
                    app.group_menu.state = None;
                    app.close_overlay();
                    app.group_menu.filter.clear();
                    return Some(SendRequest::RemoveGroupMembers {
                        group_id,
                        members: vec![phone],
                    });
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    app.group_menu.index = 0;
                    app.refresh_group_remove_filter();
                    app.group_menu.state = Some(GroupMenuState::RemoveMember);
                }
                _ => {}
            }
            None
        }
        GroupMenuState::LeaveConfirm => {
            match code {
                KeyCode::Char('y') => {
                    let group_id = app.active_conversation.clone()?;
                    app.group_menu.state = None;
                    app.close_overlay();
                    return Some(SendRequest::LeaveGroup { group_id });
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    app.open_overlay(OverlayKind::GroupMenu);
                    app.group_menu.state = Some(GroupMenuState::Menu);
                    app.group_menu.index = 0;
                }
                _ => {}
            }
            None
        }
    }
}

/// Handle a key press while the settings profile manager overlay is open.
pub fn handle_settings_profile_manager_key(app: &mut App, code: KeyCode) {
    // Save-as text input mode
    if app.settings_profiles.save_as {
        match code {
            KeyCode::Enter => {
                let name = app.settings_profiles.save_as_input.trim().to_string();
                if name.is_empty() {
                    app.status_message = "Profile name cannot be empty".to_string();
                } else if crate::settings_profile::is_builtin(&name) {
                    app.status_message = "Cannot overwrite built-in profile".to_string();
                } else {
                    let profile =
                        crate::settings_profile::SettingsProfile::from_app(app, name.clone());
                    match crate::settings_profile::save_custom_profile(&profile) {
                        Ok(()) => {
                            app.settings_profiles.name = name;
                            app.settings_profiles.available =
                                crate::settings_profile::all_settings_profiles();
                            app.settings_profiles.index = app
                                .settings_profiles
                                .available
                                .iter()
                                .position(|p| p.name == app.settings_profiles.name)
                                .unwrap_or(0);
                            app.save_settings();
                            app.status_message = "Profile saved".to_string();
                        }
                        Err(e) => {
                            app.status_message = format!("Save failed: {e}");
                        }
                    }
                    app.settings_profiles.save_as = false;
                }
            }
            KeyCode::Esc => {
                app.settings_profiles.save_as = false;
            }
            KeyCode::Backspace => {
                app.settings_profiles.save_as_input.pop();
            }
            KeyCode::Char(c) if app.settings_profiles.save_as_input.len() < 30 => {
                app.settings_profiles.save_as_input.push(c);
            }
            _ => {}
        }
        return;
    }

    // List navigation mode
    match code {
        KeyCode::Char('j') | KeyCode::Down
            if app.settings_profiles.index
                < app.settings_profiles.available.len().saturating_sub(1) =>
        {
            app.settings_profiles.index += 1;
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.settings_profiles.index = app.settings_profiles.index.saturating_sub(1);
        }
        KeyCode::Enter => {
            // Load the selected profile (stay open for preview)
            if let Some(profile) = app
                .settings_profiles
                .available
                .get(app.settings_profiles.index)
                .cloned()
            {
                app.apply_settings_profile_deferred(&profile);
                app.save_settings();
                app.status_message = format!("Loaded profile: {}", profile.name);
            }
        }
        KeyCode::Char('s') => {
            // Save over current custom profile (only if custom and settings differ)
            if let Some(profile) = app
                .settings_profiles
                .available
                .get(app.settings_profiles.index)
            {
                if crate::settings_profile::is_builtin(&profile.name) {
                    return;
                }
                if profile.matches_app(app) {
                    return;
                }
                let updated =
                    crate::settings_profile::SettingsProfile::from_app(app, profile.name.clone());
                match crate::settings_profile::save_custom_profile(&updated) {
                    Ok(()) => {
                        app.settings_profiles.name = updated.name.clone();
                        app.settings_profiles.available =
                            crate::settings_profile::all_settings_profiles();
                        app.settings_profiles.index = app
                            .settings_profiles
                            .available
                            .iter()
                            .position(|p| p.name == app.settings_profiles.name)
                            .unwrap_or(0);
                        app.save_settings();
                        app.status_message = "Profile saved".to_string();
                    }
                    Err(e) => {
                        app.status_message = format!("Save failed: {e}");
                    }
                }
            }
        }
        KeyCode::Char('S') => {
            // Save-as: open name input
            let has_changes = !app
                .settings_profiles
                .available
                .iter()
                .any(|p| p.name == app.settings_profiles.name && p.matches_app(app));
            if has_changes {
                app.settings_profiles.save_as = true;
                app.settings_profiles.save_as_input.clear();
            }
        }
        KeyCode::Char('d') => {
            // Delete custom profile
            if let Some(profile) = app
                .settings_profiles
                .available
                .get(app.settings_profiles.index)
            {
                if crate::settings_profile::is_builtin(&profile.name) {
                    return;
                }
                let name = profile.name.clone();
                match crate::settings_profile::delete_custom_profile(&name) {
                    Ok(()) => {
                        if app.settings_profiles.name == name {
                            app.settings_profiles.name = "Default".to_string();
                        }
                        app.settings_profiles.available =
                            crate::settings_profile::all_settings_profiles();
                        if app.settings_profiles.index >= app.settings_profiles.available.len() {
                            app.settings_profiles.index =
                                app.settings_profiles.available.len().saturating_sub(1);
                        }
                        app.save_settings();
                        app.status_message = format!("Deleted profile: {name}");
                    }
                    Err(e) => {
                        app.status_message = format!("Delete failed: {e}");
                    }
                }
            }
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.close_overlay();
            app.fire_deferred_settings_hooks();
        }
        _ => {}
    }
}

/// Handle a key press while the autocomplete popup is visible.
/// Returns `Some(SendRequest)` when the user submits a command that requires
/// sending a message. Returns `None` otherwise.
pub fn handle_autocomplete_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let list_len = app.autocomplete.len();
    match code {
        KeyCode::Up => {
            if list_len > 0 {
                app.autocomplete.index = if app.autocomplete.index == 0 {
                    list_len - 1
                } else {
                    app.autocomplete.index - 1
                };
            }
        }
        KeyCode::Down => {
            if list_len > 0 {
                app.autocomplete.index = (app.autocomplete.index + 1) % list_len;
            }
        }
        KeyCode::Tab => {
            app.apply_autocomplete();
        }
        KeyCode::Esc => {
            app.autocomplete.clear();
            if app.is_overlay(OverlayKind::Autocomplete) {
                app.close_overlay();
            }
        }
        KeyCode::Enter => {
            if matches!(
                app.autocomplete.mode,
                AutocompleteMode::Mention | AutocompleteMode::Emoji
            ) {
                app.apply_autocomplete();
                // Don't submit on Enter -- the message is still being composed.
            } else {
                // Command and Join: apply + submit
                app.apply_autocomplete();
                return app.handle_input();
            }
        }
        _ => {
            app.apply_input_edit(code);
            app.update_autocomplete();
        }
    }
    None
}

/// Handle a key press while the message search overlay is open.
pub fn handle_search_key(app: &mut App, code: KeyCode) {
    let active = app.active_conversation.as_deref().map(str::to_owned);
    let action = app.search.handle_key(code, active.as_deref(), &app.db);
    app.dispatch_search_action(action);
}

/// Handle a key press while the file browser overlay is open.
pub fn handle_file_browser_key(app: &mut App, code: KeyCode) {
    match app.file_picker.handle_key(code) {
        crate::domain::FilePickerOutcome::Continue => {}
        crate::domain::FilePickerOutcome::Selected(path) => {
            app.pending_attachment = Some(path);
            app.close_overlay();
        }
        crate::domain::FilePickerOutcome::Cancelled => {
            app.close_overlay();
        }
    }
}

/// Handle a key press while the settings overlay is open.
pub fn handle_settings_key(app: &mut App, code: KeyCode) {
    let preview_index = SETTINGS.len();
    let image_mode_index = SETTINGS.len() + 1;
    let customize_index = SETTINGS.len() + 2;

    // Find current position in visual order
    let visual_pos = SETTINGS_VISUAL_ORDER
        .iter()
        .position(|&i| i == app.settings_overlay.index)
        .unwrap_or(0);

    match code {
        KeyCode::Char('j') | KeyCode::Down if visual_pos + 1 < SETTINGS_VISUAL_ORDER.len() => {
            app.settings_overlay.index = SETTINGS_VISUAL_ORDER[visual_pos + 1];
        }
        KeyCode::Char('k') | KeyCode::Up if visual_pos > 0 => {
            app.settings_overlay.index = SETTINGS_VISUAL_ORDER[visual_pos - 1];
        }
        KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Tab => {
            if app.settings_overlay.index == preview_index {
                app.notifications.notification_preview =
                    app.notifications.notification_preview.cycle();
            } else if app.settings_overlay.index == image_mode_index {
                app.image.image_mode = app.image.image_mode.cycle();
            } else if app.settings_overlay.index == customize_index {
                app.open_overlay(OverlayKind::Customize);
                app.settings_overlay.customize_index = 0;
            } else {
                app.toggle_setting(app.settings_overlay.index);
            }
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.close_overlay();
            app.save_settings();
            app.fire_deferred_settings_hooks();
        }
        _ => {}
    }
}

/// Handle a key press in the Customize sub-menu (Theme, Keybindings, Profile).
pub fn handle_customize_key(app: &mut App, code: KeyCode) {
    const ITEMS: usize = 3; // Theme, Keybindings, Profile
    let action = classify_list_key(code, false);
    if crate::list_overlay::apply_nav(&action, &mut app.settings_overlay.customize_index, ITEMS) {
        return;
    }
    match code {
        KeyCode::Char(' ') | KeyCode::Enter | KeyCode::Tab => {
            app.close_overlay();
            app.save_settings();
            match app.settings_overlay.customize_index {
                0 => {
                    app.open_overlay(OverlayKind::ThemePicker);
                    app.theme_picker.index = app
                        .theme_picker
                        .available_themes
                        .iter()
                        .position(|t| t.name == app.theme.name)
                        .unwrap_or(0);
                }
                1 => {
                    app.open_overlay(OverlayKind::Keybindings);
                    app.keybindings_overlay.index = 0;
                }
                2 => {
                    app.open_settings_profile_manager();
                }
                _ => {}
            }
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.close_overlay();
        }
        _ => {}
    }
}

/// Handle a key press while the per-message action menu overlay is open.
pub fn handle_action_menu_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let item_count = app.action_menu_items().len();
    if item_count == 0 {
        // Its message is gone, and this says so.
        return act_on_opened(app, |_| None);
    }
    let action = classify_list_key(code, false);
    if crate::list_overlay::apply_nav(&action, &mut app.action_menu.index, item_count) {
        return None;
    }
    match action {
        ListKeyAction::Select => {
            let items = app.action_menu_items();
            if let Some(action) = items.get(app.action_menu.index) {
                let hint = action.key_hint;
                act_on_opened(app, |app| app.execute_action_by_hint(hint))
            } else {
                app.close_overlay();
                None
            }
        }
        ListKeyAction::Close => {
            app.close_overlay();
            None
        }
        ListKeyAction::None => {
            // Action menu shortcut keys: parse the keypress into a hint, then
            // check that the hint corresponds to an action currently present in
            // the menu (the menu items vary by message state).
            let KeyCode::Char(c) = code else { return None };
            let hint = ActionMenuHint::from_char(c)?;
            let items = app.action_menu_items();
            if items.iter().any(|a| a.key_hint == hint) {
                act_on_opened(app, |app| app.execute_action_by_hint(hint))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Handle a key press while the theme picker overlay is open.
pub fn handle_theme_key(app: &mut App, code: KeyCode) {
    // Theme-specific: space selects, q closes
    let code = match code {
        KeyCode::Char(' ') => KeyCode::Enter,
        KeyCode::Char('q') => KeyCode::Esc,
        other => other,
    };
    let action = classify_list_key(code, false);
    if crate::list_overlay::apply_nav(
        &action,
        &mut app.theme_picker.index,
        app.theme_picker.available_themes.len(),
    ) {
        return;
    }
    match action {
        ListKeyAction::Select => {
            if let Some(selected) = app
                .theme_picker
                .available_themes
                .get(app.theme_picker.index)
            {
                app.theme = selected.clone();
                app.save_settings();
            }
            app.close_overlay();
        }
        ListKeyAction::Close => {
            app.close_overlay();
        }
        _ => {}
    }
}

/// Handle a key press while the keybindings overlay is open.
pub fn handle_keybindings_key(app: &mut App, code: KeyCode) {
    if app.keybindings_overlay.profile_picker {
        match code {
            KeyCode::Char('j') | KeyCode::Down
                if app.keybindings_overlay.profile_index
                    < app
                        .keybindings_overlay
                        .available_profiles
                        .len()
                        .saturating_sub(1) =>
            {
                app.keybindings_overlay.profile_index += 1;
            }
            KeyCode::Char('k') | KeyCode::Up => {
                app.keybindings_overlay.profile_index =
                    app.keybindings_overlay.profile_index.saturating_sub(1);
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                if let Some(name) = app
                    .keybindings_overlay
                    .available_profiles
                    .get(app.keybindings_overlay.profile_index)
                {
                    let mut kb = keybindings::find_profile(name);
                    let overrides = keybindings::load_overrides_from(&app.keybindings_path());
                    kb.apply_overrides(&overrides);
                    app.keybindings = kb;
                    app.save_settings();
                }
                app.keybindings_overlay.profile_picker = false;
            }
            KeyCode::Esc => {
                app.keybindings_overlay.profile_picker = false;
            }
            _ => {}
        }
        return;
    }

    if let Some((displaced_action, _combo)) = app.keybindings_overlay.conflict.take() {
        match code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                // Accept: the displaced action loses its binding
                app.status_message = format!(
                    "{} is now unbound",
                    keybindings::action_label(displaced_action)
                );
            }
            _ => {
                // Undo the rebind -- restore both
                let (mode, action) = app.keybindings_overlay_item(app.keybindings_overlay.index);
                if let Some(action) = action {
                    app.keybindings.reset_action(mode, action);
                    app.keybindings.reset_action(mode, displaced_action);
                }
                app.status_message.clear();
            }
        }
        return;
    }

    let total = app.keybindings_overlay_total();
    match code {
        KeyCode::Char('j') | KeyCode::Down => {
            if app.keybindings_overlay.index < total.saturating_sub(1) {
                app.keybindings_overlay.index += 1;
            }
            // Skip section headers
            while app.keybindings_overlay.index < total
                && app
                    .keybindings_overlay_item(app.keybindings_overlay.index)
                    .1
                    .is_none()
            {
                app.keybindings_overlay.index += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.keybindings_overlay.index = app.keybindings_overlay.index.saturating_sub(1);
            // Skip section headers (index 0 is the profile row -- always selectable)
            while app.keybindings_overlay.index > 0
                && app
                    .keybindings_overlay_item(app.keybindings_overlay.index)
                    .1
                    .is_none()
            {
                app.keybindings_overlay.index = app.keybindings_overlay.index.saturating_sub(1);
            }
        }
        KeyCode::Enter => {
            if app.keybindings_overlay.index == 0 {
                // Profile row -> open profile picker
                app.keybindings_overlay.profile_picker = true;
                app.keybindings_overlay.profile_index = app
                    .keybindings_overlay
                    .available_profiles
                    .iter()
                    .position(|n| *n == app.keybindings.profile_name)
                    .unwrap_or(0);
            } else {
                let (_, action) = app.keybindings_overlay_item(app.keybindings_overlay.index);
                if action.is_some() {
                    app.keybindings_overlay.capturing = true;
                    app.status_message = "Press a key combo...".to_string();
                }
            }
        }
        KeyCode::Backspace => {
            // Reset to profile default
            let (mode, action) = app.keybindings_overlay_item(app.keybindings_overlay.index);
            if let Some(action) = action {
                app.keybindings.reset_action(mode, action);
                app.status_message = format!("Reset {}", keybindings::action_label(action));
            }
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.close_overlay();
            app.save_settings();
        }
        _ => {}
    }
}

/// Handle a key press in the message-request (accept/delete) overlay.
pub fn handle_message_request_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let conv_id = match app.active_conversation.clone() {
        Some(id) => id,
        None => {
            app.close_overlay();
            return None;
        }
    };
    match code {
        KeyCode::Char('a') => {
            let is_group = app
                .store
                .conversations
                .get(&conv_id)
                .map(|c| c.is_group)
                .unwrap_or(false);
            if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
                conv.accepted = true;
            }
            app.db_warn_visible(app.db.update_accepted(&conv_id, true), "update_accepted");
            app.close_overlay();
            Some(SendRequest::MessageRequestResponse {
                recipient: conv_id,
                is_group,
                response_type: "accept".to_string(),
            })
        }
        KeyCode::Char('d') => {
            app.close_overlay();
            app.delete_active_conversation()
        }
        KeyCode::Esc => {
            app.close_overlay();
            app.active_conversation = None;
            None
        }
        _ => None,
    }
}

/// Handle a key press in the quick-reaction picker overlay.
pub fn handle_reaction_picker_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    match code {
        KeyCode::Char('h') | KeyCode::Left => {
            app.reactions.picker_index = app.reactions.picker_index.saturating_sub(1);
            None
        }
        KeyCode::Char('l') | KeyCode::Right => {
            if app.reactions.picker_index < QUICK_REACTIONS.len() - 1 {
                app.reactions.picker_index += 1;
            }
            None
        }
        KeyCode::Char(c @ '1'..='8') => {
            let idx = (c as u8 - b'1') as usize;
            if idx < QUICK_REACTIONS.len() {
                app.reactions.picker_index = idx;
                act_on_opened(app, App::prepare_reaction_send)
            } else {
                None
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => act_on_opened(app, App::prepare_reaction_send),
        KeyCode::Char('e') | KeyCode::Char('/') => {
            // Open full emoji picker from reaction context
            app.emoji_picker.open(EmojiPickerSource::Reaction, None);
            app.open_overlay(OverlayKind::EmojiPicker);
            None
        }
        KeyCode::Esc => {
            app.close_overlay();
            None
        }
        _ => None,
    }
}

/// Handle a key press while the forward-message picker overlay is open.
pub fn handle_forward_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    let action = classify_list_key(code, true);
    if crate::list_overlay::apply_nav(&action, &mut app.forward.index, app.forward.filtered.len()) {
        return None;
    }
    match action {
        ListKeyAction::Select => {
            if let Some((conv_id, name)) = app.forward.filtered.get(app.forward.index).cloned() {
                return act_on_opened(app, |app| {
                    let (text, attachment) = forward_selected(app)?;
                    let body = format!("[Forwarded]\n{text}").trim_end().to_string();
                    let request = send_plain(app, conv_id, body, attachment)?;
                    app.status_message = format!("Forwarded to {name}");
                    Some(request)
                });
            }
        }
        ListKeyAction::Close => {
            app.close_overlay();
        }
        ListKeyAction::FilterPush(c) => {
            if !c.is_control() {
                app.forward.filter.push(c);
                app.update_forward_filter();
            }
        }
        ListKeyAction::FilterPop => {
            app.forward.filter.pop();
            app.update_forward_filter();
        }
        ListKeyAction::None | ListKeyAction::Up | ListKeyAction::Down => {}
    }
    None
}

/// Handle a key press while the contacts picker overlay is open.
pub fn handle_contacts_key(app: &mut App, code: KeyCode) {
    let action = classify_list_key(code, true);
    if crate::list_overlay::apply_nav(
        &action,
        &mut app.contacts_overlay.index,
        app.contacts_overlay.filtered.len(),
    ) {
        return;
    }
    match action {
        ListKeyAction::Select => {
            if let Some((number, _)) = app
                .contacts_overlay
                .filtered
                .get(app.contacts_overlay.index)
            {
                let number = number.clone();
                app.close_overlay();
                app.contacts_overlay.filter.clear();
                app.join_conversation(&number);
            }
        }
        ListKeyAction::Close => {
            app.close_overlay();
            app.contacts_overlay.filter.clear();
        }
        ListKeyAction::FilterPush(c) => {
            app.contacts_overlay.filter.push(c);
            app.refresh_contacts_filter();
        }
        ListKeyAction::FilterPop => {
            app.contacts_overlay.filter.pop();
            app.refresh_contacts_filter();
        }
        ListKeyAction::None | ListKeyAction::Up | ListKeyAction::Down => {}
    }
}

/// Handle a key press while the command palette is open (#614).
///
/// Unlike `classify_list_key` overlays, every printable char (including
/// j/k) goes to the filter, since typing is the whole point of the palette;
/// navigate with Up/Down arrows. Selecting a conversation jumps to it;
/// selecting an argument-less command runs it through the normal input path
/// (so it can return a SendRequest); commands that take arguments prefill
/// the composer instead.
pub fn handle_palette_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    match code {
        KeyCode::Up => {
            app.palette.index = app.palette.index.saturating_sub(1);
            None
        }
        KeyCode::Down => {
            let len = app.palette.filtered.len();
            if len > 0 {
                app.palette.index = (app.palette.index + 1).min(len - 1);
            }
            None
        }
        KeyCode::Esc => {
            app.close_overlay();
            None
        }
        KeyCode::Enter => {
            let item = app.palette.filtered.get(app.palette.index).cloned()?;
            app.close_overlay();
            match item {
                PaletteItem::Conversation { id, .. } => {
                    app.join_conversation(&id);
                    None
                }
                PaletteItem::Command { name, args, .. } => {
                    if args.is_empty() {
                        app.input.buffer = name.to_string();
                        app.input.cursor = app.input.buffer.len();
                        app.handle_input()
                    } else {
                        app.mode = InputMode::Insert;
                        app.input.buffer = format!("{name} ");
                        app.input.cursor = app.input.buffer.len();
                        app.update_autocomplete();
                        None
                    }
                }
            }
        }
        KeyCode::Backspace => {
            app.palette.query.pop();
            app.palette.index = 0;
            app.refresh_palette_filter();
            None
        }
        KeyCode::Char(c) if !c.is_control() => {
            app.palette.query.push(c);
            app.palette.index = 0;
            app.refresh_palette_filter();
            None
        }
        _ => None,
    }
}

/// Handle a key press in the message delete confirmation overlay.
pub fn handle_delete_confirm_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    match code {
        KeyCode::Char('y') => act_on_opened(app, |app| delete_selected(app, true)),
        // Local-only delete (for outgoing messages)
        KeyCode::Char('l') => act_on_opened(app, |app| delete_selected(app, false)),
        KeyCode::Char('n') | KeyCode::Esc => {
            app.close_overlay();
            None
        }
        _ => None,
    }
}

/// Delete the selected message here, or ours for everyone if asked to.
fn delete_selected(app: &mut App, for_everyone: bool) -> Option<SendRequest> {
    let conv_id = app.active_conversation.clone()?;
    let is_group = app.store.conversations.get(&conv_id)?.is_group;
    let msg = app.selected_message()?;
    let target_timestamp = msg.timestamp_ms;
    let author = RowAuthor::of_row(msg);
    // Nobody else has one that was never sent.
    let never_sent = msg.status == Some(MessageStatus::Failed);
    if !for_everyone || !msg.is_outgoing() || never_sent {
        delete_message_locally(app, &conv_id, target_timestamp, &author);
        return None;
    }
    // Others know it by the timestamp it gets once it is sent.
    if msg.status == Some(MessageStatus::Sending) {
        app.status_message =
            "can't delete for everyone: this message is still being sent".to_string();
        return None;
    }
    // Ours stays until the request has worked (`handlers::undo`).
    Some(SendRequest::RemoteDelete {
        is_group,
        target_timestamp: revisions::latest(app, &conv_id, target_timestamp, &author),
        recipient: conv_id,
    })
}

/// Tombstone every row of the focused message (text + attachments) in
/// memory and in the DB, the same rows on both sides: another sender's
/// message in the same millisecond stays (#866). Also what a "delete for
/// me" synced from the phone does (#860).
pub(crate) fn delete_message_locally(
    app: &mut App,
    conv_id: &str,
    target_timestamp: i64,
    author: &RowAuthor,
) {
    if let Some(conv) = app.store.conversations.get_mut(conv_id) {
        for m in conv.message_rows_mut(target_timestamp, author, false) {
            m.tombstone();
        }
    }
    app.db_warn_visible(
        app.db
            .mark_message_deleted(conv_id, target_timestamp, author),
        "mark_message_deleted",
    );
}

/// Handle a key press in the delete-conversation confirmation overlay.
pub fn handle_delete_conversation_confirm_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    match code {
        KeyCode::Char('y') => {
            app.close_overlay();
            app.delete_active_conversation()
        }
        KeyCode::Char('n') | KeyCode::Esc => {
            app.close_overlay();
            None
        }
        _ => None,
    }
}

/// Those in the `/verify` overlay whose messages are held (#1012).
pub(crate) fn held_in_overlay(app: &App) -> Vec<&crate::signal::types::IdentityInfo> {
    let held = app.verify.identities.iter().filter(|id| id.held);
    held.take(MAX_ASKED).collect()
}

/// Most people that one question is about: all of them have to be named.
const MAX_ASKED: usize = 8;

/// Handle a key press while the safety-number verify overlay is open.
pub fn handle_verify_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    // Send without comparing (#1012): `s` asks, naming those it is for, and
    // only a capital `Y` right after it says yes.
    let asked = std::mem::take(&mut app.verify.sending_anyway);
    if asked && code == KeyCode::Char('Y') {
        let held = held_in_overlay(app).into_iter();
        let people = held.filter_map(|id| Some((id.person()?.to_string(), id.fingerprint.clone())));
        let people = people.collect();
        return Some(SendRequest::SendAnyway { people });
    }
    if !asked && code == KeyCode::Char('s') && !held_in_overlay(app).is_empty() {
        app.verify.confirming = false;
        app.verify.sending_anyway = true;
        return None;
    }
    let action = classify_list_key(code, false);
    // Any navigation cancels a pending confirmation, matching the original
    // per-key reset.
    if crate::list_overlay::apply_nav(&action, &mut app.verify.index, app.verify.identities.len()) {
        app.verify.confirming = false;
        return None;
    }
    if action == ListKeyAction::Close {
        app.verify.confirming = false;
        app.close_overlay();
        return None;
    }
    // 'v' and Enter both trigger verification; every other key cancels a
    // pending confirm.
    if action == ListKeyAction::Select || code == KeyCode::Char('v') {
        if let Some(id) = app.verify.identities.get(app.verify.index) {
            if id.safety_number.is_empty() {
                app.status_message = "Safety number not available — cannot verify".to_string();
                return None;
            }
            if app.verify.confirming {
                // Second press: actually trust with the specific safety number
                if let Some(person) = id.person() {
                    let recipient = person.to_string();
                    let safety_number = id.safety_number.clone();
                    app.verify.confirming = false;
                    return Some(SendRequest::TrustIdentity {
                        recipient,
                        safety_number,
                    });
                }
            } else {
                // First press: ask for confirmation
                app.verify.confirming = true;
            }
        }
    } else {
        app.verify.confirming = false;
    }
    None
}
