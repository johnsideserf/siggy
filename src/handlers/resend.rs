//! Sending a failed message of ours again (#812).

use std::path::{Path, PathBuf};

use super::input::{
    WireText, build_outgoing_attachment_body, outgoing_attachment_prefix, wire_text,
};
use crate::app::{App, SendRequest};
use crate::conversation_store::{DisplayMessage, shown_mentions};
use crate::signal::types::{MessageStatus, StyleType};

/// What goes out for `msg`, whose shown body starts with `label` (the
/// attachment's, or nothing): the same as when it was first sent.
fn wire_of(app: &App, msg: &DisplayMessage, label: &str) -> WireText {
    // The space between the label and a caption.
    let behind = |body: &str| {
        let rest = body.strip_prefix(label).unwrap_or(body);
        let space = usize::from(!label.is_empty() && rest.starts_with(' '));
        body.len() - rest.len() + space
    };
    let start = behind(&msg.body);
    let caption = &msg.body[start..];
    let shown = shown_mentions(
        &msg.body,
        msg.body_raw.as_deref(),
        &msg.mentions,
        &msg.mention_ranges,
        &app.store.uuid_to_name,
    );
    if let Some(raw) = msg.body_raw.as_deref()
        && shown.len() != msg.mentions.len()
    {
        // The shown names can't be told apart, so neither can the text that
        // the styles are on. The mentions matter more.
        let start = behind(raw);
        let shift = raw[..start].encode_utf16().count();
        let mentions = msg.mentions.iter();
        return WireText {
            body: raw[start..].to_string(),
            mentions: mentions
                .filter_map(|m| Some((m.start.checked_sub(shift)?, m.uuid.clone())))
                .collect(),
            styles: Vec::new(),
        };
    }
    let in_caption = |from: usize, to: usize| Some((from.checked_sub(start)?, to - start));
    let mentioned: Vec<(usize, usize, &str)> = shown
        .into_iter()
        .filter_map(|(from, to, uuid)| in_caption(from, to).map(|(from, to)| (from, to, uuid)))
        .collect();
    let styles: Vec<(usize, usize, StyleType)> = msg
        .style_ranges
        .iter()
        .filter_map(|&(from, to, style)| in_caption(from, to).map(|(from, to)| (from, to, style)))
        .collect();
    wire_text(caption, &styles, &mentioned)
}

/// Send the selected message again if it failed. It keeps its row, which goes
/// back to Sending.
pub(crate) fn resend_selected(app: &mut App) -> Option<SendRequest> {
    let target = app.selected_target()?;
    let index = app.find_target(&target)?;
    let conv_id = target.conv_id.clone();
    let conv = app.store.conversations.get(&conv_id)?;
    let is_group = conv.is_group;
    let msg = &conv.messages[index];
    if !msg.is_outgoing() || msg.is_deleted || msg.status != Some(MessageStatus::Failed) {
        return None;
    }
    let local_ts_ms = msg.timestamp_ms;
    let later = conv.unsent_after(index);
    let mut on_their_way = app.pending.sends.values();
    if on_their_way.any(|(conv, at)| *conv == conv_id && *at == local_ts_ms) {
        // It would arrive twice (#1006).
        app.status_message = "can't resend yet: the message may still go out".to_string();
        return None;
    }

    let mut status = None;
    let request = if let Some(poll) = &msg.poll_data {
        SendRequest::PollCreate {
            recipient: conv_id.clone(),
            is_group,
            question: poll.question.clone(),
            options: poll.options.iter().map(|o| o.text.clone()).collect(),
            allow_multiple: poll.allow_multiple,
            local_ts_ms,
        }
    } else {
        // Only the path recorded when it was sent may be attached. The body
        // is typed text and can contain a forged `file://` URI.
        let path = app
            .db
            .outgoing_attachment_path(&conv_id, local_ts_ms, later);
        let recorded = match path {
            Ok(path) => path.map(PathBuf::from),
            Err(e) => {
                app.status_message = format!("can't resend: {e}");
                return None;
            }
        };
        let label = match &recorded {
            Some(path) => build_outgoing_attachment_body(app, "", Some(path)).0,
            // It failed before siggy recorded files. The label alone would
            // go out as text.
            None => match outgoing_attachment_prefix(&msg.body, None) {
                Some(label) => {
                    app.status_message = format!("can't resend {label}: attach the file again");
                    return None;
                }
                None => String::new(),
            },
        };
        let wire = wire_of(app, msg, &label);
        let attachment = recorded.clone().filter(|path| Path::is_file(path));
        if recorded.is_some() && attachment.is_none() {
            if wire.body.is_empty() {
                app.status_message = format!("can't resend {label}: the file is gone");
                return None;
            }
            status = Some(format!("resent without {label}: the file is gone"));
        }
        let quote = msg.quote.as_ref();
        SendRequest::Message {
            recipient: conv_id.clone(),
            body: wire.body,
            is_group,
            local_ts_ms,
            mentions: wire.mentions,
            text_styles: wire.styles,
            attachment,
            preview: msg.preview.clone(),
            quote_timestamp: quote.map(|q| q.timestamp_ms),
            quote_author: quote.map(|q| q.author_id.clone()),
            quote_body: quote.map(|q| q.body.clone()),
        }
    };

    if let Some(status) = status {
        app.status_message = status;
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let conv = app.store.conversations.get_mut(&conv_id)?;
    let msg = &mut conv.messages[index];
    msg.status = Some(MessageStatus::Sending);
    if msg.expires_in_seconds > 0 {
        // For everyone else the timer starts with this send.
        msg.expiration_start_ms = now_ms;
    }
    app.db_warn_visible(
        app.db
            .mark_message_sending(&conv_id, local_ts_ms, later, now_ms),
        "mark_message_sending",
    );
    Some(request)
}
