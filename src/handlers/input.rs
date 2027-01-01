//! Composer input dispatch.
//!
//! [`handle_input`] is the single entry point: it parses the current
//! buffer into an [`InputAction`] and routes to a per-arm handler. Each
//! arm either updates `App` state in place or returns a [`SendRequest`]
//! for the main event loop to forward to `signal-cli`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::Utc;

use crate::app::{App, EditTarget, GroupMenuState, OverlayKind, SendRequest, WireQuote};
use crate::conversation_store::{DisplayMessage, Quote, db_warn};
use crate::db::RowAuthor;
use crate::domain::{EmojiPickerSource, MessageText, PendingEdit};
use crate::input::{self, InputAction};
use crate::mute::MuteState;
use crate::signal::types::{IdentityInfo, Mention, MessageStatus, PollData, PollOption, StyleType};

/// Handle a line of user input; returns Some(SendRequest) if a message
/// must be sent to signal-cli.
pub fn handle_input(app: &mut App) -> Option<SendRequest> {
    let input = app.input.buffer.clone();
    let trimmed = input.trim();
    if !trimmed.is_empty() {
        app.input.push_history(trimmed.to_string());
    }
    app.input.history_index = None;
    app.input.buffer.clear();
    app.input.cursor = 0;

    // An edit sends its text as the message's new body (#881), trimmed as
    // a send's is: text that reads as a command (`/help`, `:q`) can be a
    // message's, and editing it must not run it.
    let action = if app.editing_message.is_some() {
        InputAction::SendText(trimmed.to_string())
    } else {
        input::parse_input(&input)
    };
    match action {
        InputAction::SendText(raw_text) => send_text(app, raw_text),
        InputAction::Join(target) => {
            app.join_conversation(&target);
            None
        }
        InputAction::Part => {
            close_active_conversation(app);
            None
        }
        InputAction::DeleteConversation => {
            if app.active_conversation.is_some() {
                app.open_overlay(OverlayKind::DeleteConversationConfirm);
            } else {
                app.status_message = "No active conversation to delete".to_string();
            }
            None
        }
        InputAction::Quit => {
            // The command line was already consumed above, so `/quit` exits.
            // The quit key is what clears a non-empty draft first (#808).
            app.should_quit = true;
            None
        }
        InputAction::Lock => {
            app.lock_now();
            None
        }
        InputAction::LockReset => {
            // If no passphrase exists yet, treat as SetPassphrase. Otherwise
            // enter ChangePassphraseOld and require verification first.
            let has_hash = crate::domain::load_hash(&app.lock.hash_path)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .is_some();
            app.lock.phase = if has_hash {
                crate::domain::LockPhase::ChangePassphraseOld
            } else {
                crate::domain::LockPhase::SetPassphrase
            };
            app.lock.input_buffer.clear();
            app.lock.error = None;
            app.lock.old_passphrase_verified = false;
            None
        }
        InputAction::ToggleSidebar => {
            app.sidebar_visible = !app.sidebar_visible;
            None
        }
        InputAction::ToggleBell(target) => {
            toggle_bell(app, target.as_deref());
            None
        }
        InputAction::Mute(opt_dur) => {
            mute(app, opt_dur);
            None
        }
        InputAction::Block => block(app),
        InputAction::Unblock => unblock(app),
        InputAction::Settings => {
            app.open_overlay(OverlayKind::Settings);
            app.settings_overlay.index = 0;
            app.settings_overlay.mouse_snapshot = app.mouse.enabled;
            None
        }
        InputAction::Attach => {
            app.open_file_browser();
            None
        }
        InputAction::Search(query) => {
            app.search
                .open(query, app.active_conversation.as_deref(), &app.db);
            app.open_overlay(OverlayKind::Search);
            None
        }
        InputAction::Contacts => {
            app.open_overlay(OverlayKind::Contacts);
            app.contacts_overlay.index = 0;
            app.contacts_overlay.filter.clear();
            app.refresh_contacts_filter();
            None
        }
        InputAction::Emoji(query) => {
            let filter = if query.is_empty() { None } else { Some(query) };
            app.emoji_picker.open(EmojiPickerSource::Input, filter);
            app.open_overlay(OverlayKind::EmojiPicker);
            None
        }
        InputAction::Theme => {
            app.open_overlay(OverlayKind::ThemePicker);
            app.theme_picker.index = app
                .theme_picker
                .available_themes
                .iter()
                .position(|t| t.name == app.theme.name)
                .unwrap_or(0);
            None
        }
        InputAction::Group => {
            app.open_overlay(OverlayKind::GroupMenu);
            app.group_menu.state = Some(GroupMenuState::Menu);
            app.group_menu.index = 0;
            app.group_menu.filter.clear();
            app.group_menu.input.clear();
            None
        }
        InputAction::Verify => verify(app),
        InputAction::Profile => Some(super::profile::open(app)),
        InputAction::About => {
            app.open_overlay(OverlayKind::About);
            None
        }
        InputAction::CheckUpdate => {
            app.check_for_updates(true);
            None
        }
        InputAction::Keybindings => {
            app.open_overlay(OverlayKind::Keybindings);
            app.keybindings_overlay.index = 0;
            None
        }
        InputAction::Help => {
            app.open_overlay(OverlayKind::Help);
            None
        }
        InputAction::SetDisappearing(duration_str) => set_disappearing(app, duration_str),
        InputAction::Poll {
            question,
            options,
            allow_multiple,
        } => create_poll(app, question, options, allow_multiple),
        InputAction::Paste => app.handle_paste_command(),
        InputAction::Export { format, limit } => {
            app.export_chat_history(format, limit);
            None
        }
        InputAction::Preview(opt_url) => {
            preview(app, opt_url);
            None
        }
        InputAction::ClearCache => {
            app.clear_thumb_cache();
            None
        }
        InputAction::TriggersReload => {
            app.triggers = crate::trigger::TriggerEngine::load_default();
            for warning in &app.triggers.warnings {
                crate::debug_log::logf(format_args!("triggers.toml: {warning}"));
            }
            let rules = app.triggers.rule_count();
            let warnings = app.triggers.warnings.len();
            app.status_message = if warnings > 0 {
                format!("triggers: {rules} rule(s) loaded, {warnings} warning(s) (see debug log)")
            } else {
                format!("triggers: {rules} rule(s) loaded")
            };
            None
        }
        InputAction::Archive => {
            archive_toggle(app);
            None
        }
        InputAction::MarkUnread => {
            mark_unread(app);
            None
        }
        InputAction::Unknown(msg) => {
            app.status_message = msg;
            None
        }
    }
}

fn send_text(app: &mut App, raw_text: String) -> Option<SendRequest> {
    // An edit converts only the shortcodes it typed: the message's own
    // stay text (#883).
    let text = match &app.editing_message {
        Some(edit) => input::replace_shortcodes_in_edit(&edit.original, &raw_text),
        None => input::replace_shortcodes(&raw_text),
    };
    if text.is_empty()
        && app.pending_attachment.is_none()
        && app.editing_message.is_none()
        && app.media.pending_preview.is_none()
    {
        return None;
    }

    if let Some(edit) = &app.editing_message
        && !text.is_empty()
        && let Some(why) = why_not_editable(app, edit)
    {
        app.status_message = format!("can't edit: this message {why}");
        // The edit stays open, with what was typed.
        app.input.cursor = raw_text.len();
        app.input.buffer = raw_text;
        return None;
    }
    if let Some(edit) = app.editing_message.take() {
        return try_send_edit(app, edit.timestamp_ms, edit.conv_id, &text);
    }
    if let Some((_, _, target)) = &app.reply_target
        && app.find_target(target).is_none()
    {
        app.status_message = "can't reply: that message is gone (Esc drops the reply)".to_string();
        // As for an edit: what was typed stays.
        app.input.cursor = raw_text.len();
        app.input.buffer = raw_text;
        return None;
    }

    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "No active conversation. Use /join <name> first.".to_string();
        return None;
    };

    // Attach the pending /preview (#267). Signal requires the previewed URL
    // to appear in the message body, so append it when the text lacks it.
    let preview = app.media.pending_preview.take();
    let text = match &preview {
        Some(p) if !text.contains(&p.url) => {
            if text.is_empty() {
                p.url.clone()
            } else {
                format!("{text}\n{}", p.url)
            }
        }
        _ => text,
    };

    let attachment = app.pending_attachment.take();
    let is_group = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.is_group)
        .unwrap_or(false);

    let composed = compose_text(app, &text);
    let display_markup = &composed.markup;
    let (display_body, outgoing_image_path) =
        build_outgoing_attachment_body(app, &display_markup.body, attachment.as_deref());
    // The stripped text is a suffix of display_body (an attachment prefix may
    // precede it), so display ranges shift by the prefix length.
    let prefix_len = display_body.len() - display_markup.body.len();
    let style_ranges: Vec<(usize, usize, StyleType)> = display_markup
        .byte_ranges
        .iter()
        .map(|&(s, e, st)| (s + prefix_len, e + prefix_len, st))
        .collect();

    let mention_ranges = composed.mention_ranges(prefix_len);

    let wire = composed.wire(app);
    app.autocomplete.pending_mentions.clear();
    // The raw body behind display_body: the wire body behind the same
    // attachment prefix, so re-resolving its mentions reproduces the body
    // shown, prefix and all (#867).
    let raw = (!wire.mentions.is_empty()).then(|| {
        let prefix = &display_body[..prefix_len];
        raw_with_prefix(prefix, &wire)
    });

    let (quote, quote_timestamp, quote_author, quote_body) = build_outgoing_quote(app);
    let outgoing_msg = DisplayMessage {
        image_path: outgoing_image_path,
        mention_ranges,
        style_ranges,
        body_raw: raw.as_ref().map(|(b, _)| b.clone()),
        mentions: raw.as_ref().map(|(_, m)| m.clone()).unwrap_or_default(),
        quote,
        preview: preview.clone(),
        ..new_outgoing(app, &conv_id, display_body)
    };
    let local_ts_ms = outgoing_msg.timestamp_ms;
    app.on_message_added(
        &conv_id,
        outgoing_msg,
        WireQuote {
            author: quote_author.clone(),
            body: quote_body.clone(),
            timestamp: quote_timestamp,
        },
        0,
    );
    // Stored like a received message's, so a mention rebuild and mention
    // highlights work after a restart too (#867).
    if let Some((body_raw, mentions)) = &raw {
        app.db_warn_visible(
            app.db.upsert_message_mentions(
                &conv_id,
                local_ts_ms,
                &RowAuthor::Me,
                body_raw,
                mentions,
            ),
            "upsert_message_mentions",
        );
    }
    app.scroll.offset = 0;
    app.scroll.focused_index = None;
    app.reply_target = None;
    record_attachment(app, &conv_id, local_ts_ms, attachment.as_deref());
    Some(SendRequest::Message {
        recipient: conv_id,
        body: wire.body,
        is_group,
        local_ts_ms,
        mentions: wire.mentions,
        text_styles: wire.styles,
        attachment,
        preview,
        quote_timestamp,
        quote_author,
        quote_body,
    })
}

/// A plain message of ours, about to be sent to `conv_id`.
fn new_outgoing(app: &App, conv_id: &str, body: String) -> DisplayMessage {
    let now = Utc::now();
    let local_ts_ms = now.timestamp_millis();
    let conv = app.store.conversations.get(conv_id);
    let expires = conv.map_or(0, |c| c.expiration_timer);
    DisplayMessage {
        sender: "you".to_string(),
        timestamp: now,
        body,
        is_system: false,
        // Rendered in the background by `App::ensure_active_images` (#762).
        image_lines: None,
        image_path: None,
        status: Some(MessageStatus::Sending),
        timestamp_ms: local_ts_ms,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: app.account.clone(),
        // One row for the attachment and its caption together: the text
        // row of this message.
        is_attachment: false,
        expires_in_seconds: expires,
        expiration_start_ms: if expires > 0 { local_ts_ms } else { 0 },
        poll_data: None,
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    }
}

/// Remember the file of a message of ours, to send it again if it fails.
fn record_attachment(app: &mut App, conv_id: &str, local_ts_ms: i64, file: Option<&Path>) {
    if let Some(path) = file {
        app.db_warn_visible(
            app.db
                .record_outgoing_attachment(conv_id, local_ts_ms, &path.to_string_lossy()),
            "record_outgoing_attachment",
        );
    }
}

/// Show `text` and `attachment` as a message of ours in `conv_id`, which need
/// not be the open chat, and build its request. The text is sent as it is.
pub(super) fn send_plain(
    app: &mut App,
    conv_id: String,
    text: String,
    attachment: Option<PathBuf>,
) -> Option<SendRequest> {
    let is_group = app.store.conversations.get(&conv_id)?.is_group;
    let (body, image_path) = build_outgoing_attachment_body(app, &text, attachment.as_deref());
    let message = DisplayMessage {
        image_path,
        ..new_outgoing(app, &conv_id, body)
    };
    let local_ts_ms = message.timestamp_ms;
    app.on_message_added(&conv_id, message, WireQuote::default(), 0);
    record_attachment(app, &conv_id, local_ts_ms, attachment.as_deref());
    Some(SendRequest::Message {
        recipient: conv_id,
        body: text,
        is_group,
        local_ts_ms,
        mentions: Vec::new(),
        text_styles: Vec::new(),
        attachment,
        preview: None,
        quote_timestamp: None,
        quote_author: None,
        quote_body: None,
    })
}

/// The wire form of composer text: style markers stripped, mention
/// placeholders substituted, and all offsets in wire-body coordinates.
#[derive(Debug, PartialEq)]
pub(crate) struct WireText {
    pub(crate) body: String,
    /// Mention (UTF-16 offset, uuid) pairs.
    pub(crate) mentions: Vec<(usize, String)>,
    /// UTF-16 (start, length, style) ranges.
    pub(crate) styles: Vec<(usize, usize, StyleType)>,
}

/// Composer text read for sending: its markup parsed out, then its picked
/// mentions bound in what is left (#882).
pub(crate) struct Composed {
    /// The text with its markup parsed out: the shown body and its styles.
    pub(crate) markup: crate::compose::Markup,
    /// The picked mentions bound in `markup.body`: (byte start, byte end,
    /// index into the picks), in body order.
    pub(crate) spans: Vec<(usize, usize, usize)>,
}

impl Composed {
    /// The byte ranges of the bound mentions in a shown body that has
    /// `prefix_len` bytes (an attachment prefix) before `markup.body`.
    fn mention_ranges(&self, prefix_len: usize) -> Vec<(usize, usize)> {
        self.spans
            .iter()
            .map(|&(start, end, _)| (start + prefix_len, end + prefix_len))
            .collect()
    }

    /// The wire form: each bound mention with a uuid becomes one U+FFFC
    /// (a pick without one has nothing to mention and stays text), and
    /// each style range moves to wire UTF-16 offsets around them.
    pub(crate) fn wire(&self, app: &App) -> WireText {
        let body = &self.markup.body;
        let mentioned: Vec<(usize, usize, &str)> = self
            .spans
            .iter()
            .filter_map(|&(start, end, pick)| {
                let uuid = app.autocomplete.pending_mentions[pick].1.as_deref()?;
                Some((start, end, uuid))
            })
            .collect();
        wire_text(body, &self.markup.byte_ranges, &mentioned)
    }
}

/// The wire form of `body`, styled by `ranges` and with `mentioned`'s
/// `(start, end, uuid)` bound in it (byte offsets, in body order).
pub(super) fn wire_text(
    body: &str,
    ranges: &[(usize, usize, StyleType)],
    mentioned: &[(usize, usize, &str)],
) -> WireText {
    let mut wire = String::with_capacity(body.len());
    let mut mentions = Vec::with_capacity(mentioned.len());
    let mut copied = 0;
    for &(start, end, uuid) in mentioned {
        wire.push_str(&body[copied..start]);
        mentions.push((wire.encode_utf16().count(), uuid.to_string()));
        wire.push('\u{FFFC}');
        copied = end;
    }
    wire.push_str(&body[copied..]);
    // A body byte offset in wire UTF-16 units: each mention before it
    // collapsed to one unit. No style range ends inside a bound
    // mention (see `bound_mention_spans`), so a range over one covers
    // its whole placeholder.
    let to_wire = |b: usize| -> usize {
        let lost: usize = mentioned
            .iter()
            .filter(|&&(_, end, _)| end <= b)
            .map(|&(start, end, _)| body[start..end].encode_utf16().count() - 1)
            .sum();
        body[..b].encode_utf16().count() - lost
    };
    let styles = ranges
        .iter()
        .map(|&(start, end, style)| {
            let ws = to_wire(start);
            (ws, to_wire(end) - ws, style)
        })
        .collect();
    WireText {
        body: wire,
        mentions,
        styles,
    }
}

/// Read composer `text` for sending (#882). Markup is parsed first, on the
/// text as typed, and the picked mentions are bound in the stripped body
/// after, so the shown message and the wire agree on both: a marker next
/// to an `@Name` (`_@Bob_`) is a boundary exactly when it is a marker, and
/// a literal one (`@Bob*x*`, no style) stays literal on both sides.
pub(crate) fn compose_text(app: &App, text: &str) -> Composed {
    let markup = crate::compose::parse_markup(text);
    let spans = bound_mention_spans(app, &markup.body, &markup.byte_ranges);
    Composed { markup, spans }
}

/// The picked mentions that bind in `body`, styled by `ranges` (byte
/// ranges into `body`): `(start, end, pick)` in body order. A pick does
/// not bind an `@Name`:
/// - that a style range starts or ends inside, since the mention's one
///   placeholder can't carry part of a style;
/// - under monospace, which is literal text, like a code span: Signal
///   clients don't render a mention inside monospace alike, and the `@`
///   popup opens inside a code span too, so a pick there is no sure sign
///   of a mention. Every client shows a monospace `@Name` the same way.
fn bound_mention_spans(
    app: &App,
    body: &str,
    ranges: &[(usize, usize, StyleType)],
) -> Vec<(usize, usize, usize)> {
    app.autocomplete.picked_mention_spans(body, |start, end| {
        ranges.iter().all(|&(rs, re, style)| {
            let cuts = (start < rs && rs < end) || (start < re && re < end);
            let code = style == StyleType::Monospace && rs < end && start < re;
            !cuts && !code
        })
    })
}

/// The composer text that edits a message whose caption is `caption`,
/// styled by `ranges` (byte offsets into `caption`), with the caption's
/// mentions already in the composer's picks and `shown` their byte spans
/// in `caption` (#880). Sent unchanged, it reproduces the caption and its
/// styles on both the display and the wire side, and binds the mentions
/// shown (or at least those the plain caption would). `None` when markup
/// can't write the styles losslessly (see [`crate::compose::to_markup`])
/// or would keep a mention from binding: a marker inside its `@Name`, or
/// monospace over it (#882).
pub(crate) fn edit_markup(
    app: &App,
    caption: &str,
    ranges: &[(usize, usize, StyleType)],
    shown: &[(usize, usize)],
) -> Option<String> {
    let text = crate::compose::to_markup(caption, ranges)?;
    // `text` parses back to `caption` styled by `ranges`, so sending it
    // binds what `compose_text` binds in `caption` under those styles.
    let mentioned = |composed: Composed| -> Vec<(usize, usize)> {
        composed
            .spans
            .into_iter()
            .filter(|&(_, _, pick)| app.autocomplete.pending_mentions[pick].1.is_some())
            .map(|(start, end, _)| (start, end))
            .collect()
    };
    let styled = mentioned(compose_text(app, &text));
    let mut shown = shown.to_vec();
    shown.sort_unstable();
    (styled == shown || styled == mentioned(compose_text(app, caption))).then_some(text)
}

/// The stored raw body and mentions of a composed message: `wire`'s body
/// behind `prefix` (text the display body shows before it), mention
/// offsets shifted to match (#867).
fn raw_with_prefix(prefix: &str, wire: &WireText) -> (String, Vec<Mention>) {
    let shift = prefix.encode_utf16().count();
    let mentions = wire
        .mentions
        .iter()
        .map(|(start, uuid)| Mention {
            start: start + shift,
            length: 1,
            uuid: uuid.clone(),
        })
        .collect();
    (format!("{prefix}{}", wire.body), mentions)
}

/// Why our message can't be edited (any more), if so. It may have changed
/// since the user began to edit it.
fn why_not_editable(app: &App, edit: &EditTarget) -> Option<&'static str> {
    let conv = app.store.conversations.get(&edit.conv_id);
    let message = conv.and_then(|conv| {
        conv.messages.iter().find(|m| {
            m.timestamp_ms == edit.timestamp_ms && m.is_outgoing() && RowAuthor::Me.owns(m, true)
        })
    });
    // Expired, or its chat was merged into another (#944).
    let Some(message) = message else {
        return Some("is gone");
    };
    if message.is_deleted {
        return Some("was deleted");
    }
    // An edit names the message by the timestamp the server gives it.
    match message.status {
        Some(MessageStatus::Sending) => Some("is still being sent"),
        Some(MessageStatus::Failed) => Some("was never sent"),
        _ => None,
    }
}

fn try_send_edit(
    app: &mut App,
    edit_ts: i64,
    edit_conv_id: String,
    text: &str,
) -> Option<SendRequest> {
    // No edit empties a message. Removing an attachment's caption (an
    // empty-body edit) waits until other clients are checked to keep the
    // attachment, which the edit does not re-send (#880).
    if text.is_empty() {
        app.status_message = "edit cancelled: an edit can't be empty".to_string();
        return None;
    }
    // Our own message's text row (#866): a message sent from another device
    // is a text row plus attachment rows at one timestamp, and the quote
    // lives on the text row.
    let text_row = app.store.conversations.get(&edit_conv_id).and_then(|conv| {
        conv.messages
            .iter()
            .find(|m| m.timestamp_ms == edit_ts && m.is_outgoing() && RowAuthor::Me.owns(m, true))
    });
    let original_quote = text_row
        .and_then(|msg| msg.quote.as_ref())
        .map(|q| (q.timestamp_ms, q.author_id.clone(), q.body.clone()));
    // An attachment sent from here shares this row with its caption, behind
    // a `[image: f]` prefix. The edit replaces the caption only (#875).
    let attachment_prefix = text_row.and_then(|msg| {
        outgoing_attachment_prefix(&msg.body, msg.image_path.as_deref()).map(str::to_string)
    });
    let before = text_row.map(MessageText::of)?;
    let composed = compose_text(app, text);
    let display_markup = &composed.markup;
    let display_body = match &attachment_prefix {
        Some(prefix) if display_markup.body.is_empty() => prefix.clone(),
        Some(prefix) => format!("{prefix} {}", display_markup.body),
        None => display_markup.body.clone(),
    };
    // As in send_text: the caption is a suffix of display_body, so its
    // display ranges shift by the prefix length.
    let prefix_len = display_body.len() - display_markup.body.len();
    let style_ranges: Vec<(usize, usize, StyleType)> = display_markup
        .byte_ranges
        .iter()
        .map(|&(s, e, st)| (s + prefix_len, e + prefix_len, st))
        .collect();
    let mention_ranges = composed.mention_ranges(prefix_len);
    let wire = composed.wire(app);
    let picks = std::mem::take(&mut app.autocomplete.pending_mentions);
    // The edit's raw body + mentions replace the old ones (none clears
    // them), so a mention rebuild re-resolves the edit, not the text it
    // replaced (#867). The raw body keeps the prefix, as on send.
    let raw =
        (!wire.mentions.is_empty()).then(|| raw_with_prefix(&display_body[..prefix_len], &wire));
    let mut sent = None;
    let conv = app.store.conversations.get_mut(&edit_conv_id)?;
    for m in conv.message_rows_mut(edit_ts, &RowAuthor::Me, true) {
        m.body = display_body.clone();
        m.style_ranges = style_ranges.clone();
        m.mention_ranges = mention_ranges.clone();
        m.body_raw = raw.as_ref().map(|(b, _)| b.clone());
        m.mentions = raw.as_ref().map(|(_, ms)| ms.clone()).unwrap_or_default();
        m.is_edited = true;
        sent = Some(MessageText::of(m));
    }
    let is_group = conv.is_group;
    app.db_warn_visible(
        app.db.update_message_body(
            &edit_conv_id,
            edit_ts,
            &RowAuthor::Me,
            &display_body,
            &style_ranges,
            raw.as_ref().map(|(b, ms)| (b.as_str(), ms.as_slice())),
        ),
        "update_message_body",
    );
    let local_ts_ms = Utc::now().timestamp_millis();
    if let Some(sent) = sent
        && let Ok(Some(row)) = app.db.revised_row(&edit_conv_id, edit_ts, &RowAuthor::Me)
    {
        let edit = PendingEdit {
            row,
            timestamp_ms: edit_ts,
            before,
            sent,
            typed: text.to_string(),
            picks,
        };
        app.pending.track_edit(&edit_conv_id, local_ts_ms, edit);
    }
    let edit_timestamp = super::revisions::latest(app, &edit_conv_id, edit_ts, &RowAuthor::Me);
    Some(SendRequest::Edit {
        recipient: edit_conv_id,
        body: wire.body,
        is_group,
        edit_timestamp,
        local_ts_ms,
        mentions: wire.mentions,
        text_styles: wire.styles,
        quote_timestamp: original_quote.as_ref().map(|(ts, _, _)| *ts),
        quote_author: original_quote.as_ref().map(|(_, a, _)| a.clone()),
        quote_body: original_quote.map(|(_, _, b)| b),
    })
}

/// The `[image: f]` / `[attachment: f]` prefix that
/// [`build_outgoing_attachment_body`] put in front of an outgoing message's
/// caption, if `body` has one (#875). Only the body records it (the row
/// keeps no attachment path across a restart), so it is read back from the
/// body's shape: the bracket ends at the first `]` that ends the body or is
/// followed by the space before the caption. A live image row's
/// `image_path` names the file exactly, which settles a file name that
/// itself holds `] `.
pub(crate) fn outgoing_attachment_prefix<'a>(
    body: &'a str,
    image_path: Option<&str>,
) -> Option<&'a str> {
    let ends_prefix = |end: usize| body.len() == end || body[end..].starts_with(' ');
    if let Some(fname) = image_path
        .map(std::path::Path::new)
        .and_then(std::path::Path::file_name)
    {
        let exact = format!("[image: {}]", fname.to_string_lossy());
        if body.starts_with(&exact) && ends_prefix(exact.len()) {
            return Some(&body[..exact.len()]);
        }
    }
    if !body.starts_with("[image: ") && !body.starts_with("[attachment: ") {
        return None;
    }
    body.match_indices(']')
        .map(|(i, _)| i + 1)
        .find(|&end| ends_prefix(end))
        .map(|end| &body[..end])
}

/// The caption of an outgoing message's body: the body behind its
/// attachment prefix (see [`outgoing_attachment_prefix`]), or all of it.
pub(crate) fn outgoing_caption<'a>(body: &'a str, image_path: Option<&str>) -> &'a str {
    match outgoing_attachment_prefix(body, image_path) {
        Some(prefix) => body[prefix.len()..].strip_prefix(' ').unwrap_or(""),
        None => body,
    }
}

pub(super) fn build_outgoing_attachment_body(
    app: &App,
    text: &str,
    attachment: Option<&std::path::Path>,
) -> (String, Option<String>) {
    let Some(path) = attachment else {
        return (text.to_string(), None);
    };
    let fname = path
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp");
    let prefix = if is_image { "image" } else { "attachment" };
    let body = if text.is_empty() {
        format!("[{prefix}: {fname}]")
    } else {
        format!("[{prefix}: {fname}] {text}")
    };
    let img_path = if is_image && app.image.image_mode != crate::domain::ImageMode::None {
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    };
    (body, img_path)
}

fn build_outgoing_quote(app: &App) -> (Option<Quote>, Option<i64>, Option<String>, Option<String>) {
    let Some((author_phone, body, target)) = app.reply_target.as_ref() else {
        return (None, None, None, None);
    };
    let ts = super::revisions::latest(app, &target.conv_id, target.timestamp_ms, &target.author);
    let quote = Quote {
        author: app.store.quote_author(author_phone, &app.account),
        body: body.clone(),
        timestamp_ms: ts,
        author_id: author_phone.clone(),
    };
    (
        Some(quote),
        Some(ts),
        Some(author_phone.clone()),
        Some(body.clone()),
    )
}

/// Handle `/preview [url]` (#267): kick off a background metadata fetch for
/// the URL, or clear the pending preview when no URL is given. The fetched
/// preview attaches to the next message sent (which must contain the URL;
/// send_text appends it if missing).
fn preview(app: &mut App, opt_url: Option<String>) {
    let Some(url) = opt_url else {
        app.status_message = if app.media.pending_preview.take().is_some() {
            "preview discarded".to_string()
        } else if app.media.preview_rx.take().is_some() {
            "preview fetch cancelled".to_string()
        } else {
            "no pending preview (use /preview <url>)".to_string()
        };
        return;
    };
    if !url.starts_with("https://") && !url.starts_with("http://") {
        app.status_message = "/preview needs an http(s) URL".to_string();
        return;
    }
    if app.media.preview_rx.is_some() {
        app.status_message = "a preview fetch is already running".to_string();
        return;
    }
    app.media.preview_rx = Some(crate::preview::spawn_fetch(url));
    app.status_message = "fetching preview...".to_string();
}

/// Close the active conversation and reset per-conversation UI state
/// (the `/part` behavior, shared by `/archive` and `/unread`).
fn close_active_conversation(app: &mut App) {
    app.save_scroll_position();
    app.active_conversation = None;
    app.scroll.offset = 0;
    app.scroll.focused_index = None;
    app.pending_attachment = None;
    app.reset_typing_with_stop();
    app.update_status();
}

/// Toggle the archived flag on the active conversation (#611). Archiving
/// closes the conversation; it reappears in the sidebar on any new message,
/// via the sidebar filter (`/_` shows everything), or by unarchiving.
fn archive_toggle(app: &mut App) {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "no active conversation to archive".to_string();
        return;
    };
    let Some(conv) = app.store.conversations.get_mut(&conv_id) else {
        return;
    };
    conv.archived = !conv.archived;
    let now_archived = conv.archived;
    db_warn(app.db.set_archived(&conv_id, now_archived), "set_archived");
    let name = app.conversation_name(&conv_id).to_string();
    if now_archived {
        close_active_conversation(app);
        app.status_message = format!("archived {name}");
    } else {
        app.status_message = format!("unarchived {name}");
    }
}

/// Mark the active conversation unread again and close it (#611). The newest
/// incoming message becomes unread, so the sidebar badge shows 1.
fn mark_unread(app: &mut App) {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "no active conversation to mark unread".to_string();
        return;
    };
    let db_marked = match app.db.mark_unread(&conv_id) {
        Ok(marked) => marked,
        Err(e) => {
            db_warn(Err::<(), _>(e), "mark_unread");
            false
        }
    };
    let mem_idx = app.store.conversations.get(&conv_id).and_then(|c| {
        c.messages
            .iter()
            .rposition(|m| !m.is_system && !m.is_outgoing())
    });
    if !db_marked && mem_idx.is_none() {
        app.status_message = "no incoming messages to mark unread".to_string();
        return;
    }
    if let Some(i) = mem_idx {
        app.store.last_read_index.insert(conv_id.clone(), i);
    }
    if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
        conv.unread = conv.unread.max(1);
    }
    let name = app.conversation_name(&conv_id).to_string();
    close_active_conversation(app);
    app.status_message = format!("marked {name} unread");
}

fn toggle_bell(app: &mut App, target: Option<&str>) {
    match target {
        None => {
            let new_state = !(app.notifications.notify_direct && app.notifications.notify_group);
            app.notifications.notify_direct = new_state;
            app.notifications.notify_group = new_state;
            let state = if new_state { "on" } else { "off" };
            app.status_message = format!("notifications {state}");
        }
        Some("direct" | "dm" | "1:1") => {
            app.notifications.notify_direct = !app.notifications.notify_direct;
            let state = if app.notifications.notify_direct {
                "on"
            } else {
                "off"
            };
            app.status_message = format!("direct notifications {state}");
        }
        Some("group" | "groups") => {
            app.notifications.notify_group = !app.notifications.notify_group;
            let state = if app.notifications.notify_group {
                "on"
            } else {
                "off"
            };
            app.status_message = format!("group notifications {state}");
        }
        Some(other) => {
            app.status_message = format!("unknown bell type: {other} (use direct or group)");
        }
    }
}

fn mute(app: &mut App, opt_dur: Option<String>) {
    app.status_message = match app.active_conversation.clone() {
        None => "no active conversation to mute".to_string(),
        Some(conv_id) => match opt_dur {
            None => {
                let new_state = (!app.muted_conversations.contains_key(&conv_id))
                    .then_some(MuteState::Permanent);
                app.apply_mute(&conv_id, new_state);
                let name = app.conversation_name(&conv_id);
                match new_state {
                    None => format!("unmuted {name}"),
                    Some(_) => format!("muted {name}"),
                }
            }
            Some(dur_str) => match input::parse_duration_to_seconds(&dur_str) {
                Ok(secs) if secs > 0 => {
                    let expiry = Utc::now() + chrono::Duration::seconds(secs);
                    app.apply_mute(&conv_id, Some(MuteState::Until(expiry)));
                    format!("muted {} for {dur_str}", app.conversation_name(&conv_id))
                }
                Ok(_) => "use /mute to unmute, or specify a duration: 30m, 2h, 1d, 1w".to_string(),
                Err(_) => format!("invalid duration '{dur_str}'. Try 30m, 2h, 1d, 1w"),
            },
        },
    };
}

/// Status copy after a block or unblock (`verb`). KTD-10 (#643 U16): on a
/// backend that cannot sync blocks (native), the block still applies here
/// but never reaches the phone, and the copy says so.
fn block_status(verb: &str, name: &str, sync_gated: bool) -> String {
    if sync_gated {
        format!(
            "{verb} {name} on this device only - the native engine can't sync blocks to your phone yet (#643)"
        )
    } else {
        format!("{verb} {name}")
    }
}

fn block(app: &mut App) -> Option<SendRequest> {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "no active conversation to block".to_string();
        return None;
    };
    let is_group = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.is_group)
        .unwrap_or(false);
    // The phone may have unblocked the chat without siggy knowing yet (#1046).
    // Only the native engine has nothing to send when the chat is already blocked.
    if app.is_blocked(&conv_id) && app.blocked.sync_gated {
        let name = app
            .store
            .conversations
            .get(&conv_id)
            .map(|c| c.name.as_str())
            .unwrap_or(&conv_id);
        app.status_message = format!("{name} is already blocked");
        None
    } else {
        let name = app
            .store
            .conversations
            .get(&conv_id)
            .map(|c| c.name.as_str())
            .unwrap_or(&conv_id);
        let previous = app.blocked.conversations.contains(&conv_id);
        app.status_message = block_status("blocked", name, app.blocked.sync_gated);
        app.blocked.conversations.insert(conv_id.clone());
        db_warn(app.db.set_blocked(&conv_id, true), "set_blocked");
        Some(SendRequest::Block {
            recipient: conv_id,
            is_group,
            previous,
        })
    }
}

fn unblock(app: &mut App) -> Option<SendRequest> {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "no active conversation to unblock".to_string();
        return None;
    };
    let is_group = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.is_group)
        .unwrap_or(false);
    let name = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.name.as_str())
        .unwrap_or(&conv_id);
    let is = app.store.is_account(&conv_id);
    let on_phone = app.blocked.is_blocked_by_engine(&is);
    let own = app.blocked.remove_own(&is);
    for id in &own {
        db_warn(app.db.set_blocked(id, false), "set_blocked");
    }
    let sync_gated = app.blocked.sync_gated;
    app.status_message = match (own.is_empty(), on_phone) {
        (true, false) => format!("{name} is not blocked"),
        // Only the phone can end its own blocks then (#895).
        (true, true) if sync_gated => {
            format!("{name} is blocked on your phone. Unblock this chat there.")
        }
        (false, true) if sync_gated => format!(
            "unblocked {name} on this device, but your phone still blocks this chat. Unblock it there."
        ),
        _ => block_status("unblocked", name, sync_gated),
    };
    if own.is_empty() && (!on_phone || sync_gated) {
        return None;
    }
    if !sync_gated {
        app.blocked.lift(&conv_id, !own.is_empty(), &is);
    }
    Some(SendRequest::Unblock {
        recipient: conv_id.clone(),
        is_group,
    })
}

fn verify(app: &mut App) -> Option<SendRequest> {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "no active conversation".to_string();
        return None;
    };
    let conv = &app.store.conversations[&conv_id];
    if conv.is_group {
        if let Some(group) = app.store.groups.get(&conv_id) {
            let members: HashSet<&str> = group.members.iter().map(|s| s.as_str()).collect();
            app.verify.identities = app
                .identity_trust
                .keys()
                .filter(|num| members.contains(num.as_str()))
                .filter_map(|num| {
                    Some(IdentityInfo {
                        number: Some(num.clone()),
                        uuid: None,
                        fingerprint: String::new(),
                        safety_number: String::new(),
                        trust_level: *app.identity_trust.get(num)?,
                        added_timestamp: 0,
                        held: false,
                    })
                })
                .collect();
        } else {
            app.verify.identities.clear();
        }
    } else {
        app.verify.identities = app
            .identity_trust
            .get(&conv_id)
            .map(|tl| {
                vec![IdentityInfo {
                    number: Some(conv_id.clone()),
                    uuid: None,
                    fingerprint: String::new(),
                    safety_number: String::new(),
                    trust_level: *tl,
                    added_timestamp: 0,
                    held: false,
                }]
            })
            .unwrap_or_default();
    }
    app.open_overlay(OverlayKind::Verify);
    app.verify.index = 0;
    Some(SendRequest::ListIdentities)
}

/// Capability copy for a group disappearing timer on a backend without
/// group admin (#643 U16).
pub(crate) const GROUP_TIMER_GATED: &str =
    "group disappearing timer: not supported by the native engine yet (#643)";

fn set_disappearing(app: &mut App, duration_str: String) -> Option<SendRequest> {
    let seconds = match input::parse_duration_to_seconds(&duration_str) {
        Ok(s) => s,
        Err(msg) => {
            app.status_message = msg;
            return None;
        }
    };
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "No active conversation".to_string();
        return None;
    };
    let is_group = app
        .store
        .conversations
        .get(&conv_id)
        .map(|c| c.is_group)
        .unwrap_or(false);
    // KTD-10 (#643 U16): a group's timer changes only through a GroupChange,
    // which is group admin.
    if is_group && app.group_menu.admin_gated {
        app.status_message = GROUP_TIMER_GATED.to_string();
        return None;
    }
    // The old timer stays until the request has worked (`handlers::undo`).
    Some(SendRequest::UpdateExpiration {
        conv_id,
        is_group,
        seconds,
    })
}

fn create_poll(
    app: &mut App,
    question: String,
    options: Vec<String>,
    allow_multiple: bool,
) -> Option<SendRequest> {
    let Some(conv_id) = app.active_conversation.clone() else {
        app.status_message = "No active conversation".to_string();
        return None;
    };
    let conv = app.store.conversations.get(&conv_id);
    let is_group = conv.is_some_and(|c| c.is_group);
    let expires = conv.map_or(0, |c| c.expiration_timer);
    let now = Utc::now();
    let local_ts_ms = now.timestamp_millis();

    let poll_options: Vec<PollOption> = options
        .iter()
        .enumerate()
        .map(|(i, text)| PollOption {
            id: i as i64,
            text: text.clone(),
        })
        .collect();
    let poll_data = PollData {
        question: question.clone(),
        options: poll_options,
        allow_multiple,
        closed: false,
    };

    let poll_data_for_db = poll_data.clone();
    let body = poll_data.message_body();
    let poll_msg = DisplayMessage {
        sender: "you".to_string(),
        timestamp: now,
        body,
        is_system: false,
        image_lines: None,
        image_path: None,
        status: Some(MessageStatus::Sending),
        timestamp_ms: local_ts_ms,
        reactions: Vec::new(),
        mention_ranges: Vec::new(),
        style_ranges: Vec::new(),
        body_raw: None,
        mentions: Vec::new(),
        quote: None,
        is_edited: false,
        is_deleted: false,
        is_pinned: false,
        sender_id: app.account.clone(),
        is_attachment: false,
        expires_in_seconds: expires,
        expiration_start_ms: if expires > 0 { local_ts_ms } else { 0 },
        poll_data: Some(poll_data),
        poll_votes: Vec::new(),
        preview: None,
        preview_image_lines: None,
        preview_image_path: None,
        image_dims: None,
        preview_image_dims: None,
    };
    app.on_message_added(&conv_id, poll_msg, WireQuote::default(), 0);
    app.db_warn_visible(
        app.db
            .upsert_poll_data(&conv_id, local_ts_ms, &RowAuthor::Me, &poll_data_for_db),
        "upsert_poll_data",
    );

    app.scroll.offset = 0;
    Some(SendRequest::PollCreate {
        recipient: conv_id,
        is_group,
        question,
        options,
        allow_multiple,
        local_ts_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::{outgoing_attachment_prefix, outgoing_caption};

    #[test]
    fn attachment_prefix_is_read_back_from_the_body() {
        let cases: &[(&str, Option<&str>, Option<&str>, &str)] = &[
            // (body, image_path, prefix, caption)
            ("[image: a.png] hi", None, Some("[image: a.png]"), "hi"),
            ("[image: a.png]", None, Some("[image: a.png]"), ""),
            (
                "[attachment: x.pdf] hi",
                None,
                Some("[attachment: x.pdf]"),
                "hi",
            ),
            // A `]` inside the name, not before a space, is part of it.
            ("[image: a]b.png] hi", None, Some("[image: a]b.png]"), "hi"),
            // `] ` inside the name: only the image path tells.
            (
                "[image: a] b.png] hi",
                None,
                Some("[image: a]"),
                "b.png] hi",
            ),
            (
                "[image: a] b.png] hi",
                Some("/tmp/a] b.png"),
                Some("[image: a] b.png]"),
                "hi",
            ),
            // Not a prefix: plain text, mid-text brackets, a received body.
            ("hi [image: a.png] x", None, None, "hi [image: a.png] x"),
            ("plain", Some("/tmp/a.png"), None, "plain"),
            (
                "[image: a.png](file:///dl/a.png)",
                None,
                None,
                "[image: a.png](file:///dl/a.png)",
            ),
        ];
        for &(body, image_path, prefix, caption) in cases {
            assert_eq!(
                outgoing_attachment_prefix(body, image_path),
                prefix,
                "{body}"
            );
            assert_eq!(outgoing_caption(body, image_path), caption, "{body}");
        }
    }
}
