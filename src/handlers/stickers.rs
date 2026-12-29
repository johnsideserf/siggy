//! The first sticker of a pack makes signal-cli download the pack, so its
//! picture comes a little later than the message (#931).

use std::time::{Duration, Instant};

use crate::app::App;
use crate::db::RowAuthor;
use crate::signal::types::Sticker;

/// A message that shows its sticker's placeholder.
pub struct WaitingSticker {
    pub conv_id: String,
    timestamp_ms: i64,
    sticker: Sticker,
    since: Instant,
    checked: Instant,
    /// The file's size at the last look: signal-cli may still be writing it.
    size: Option<u64>,
}

/// A pack that isn't there by then has probably failed to download.
const MAX_WAIT: Duration = Duration::from_secs(120);
const INTERVAL: Duration = Duration::from_secs(1);

pub(super) fn wait_for(app: &mut App, sticker: Option<&Sticker>, conv_id: &str, timestamp_ms: i64) {
    if let Some(sticker) = sticker {
        let now = Instant::now();
        app.pending.stickers.push(WaitingSticker {
            conv_id: conv_id.to_string(),
            timestamp_ms,
            sticker: sticker.clone(),
            since: now,
            checked: now,
            size: None,
        });
    }
}

/// Look for the pictures with `find`, which returns path and size, once a
/// second. Returns whether there is a new one to show.
pub(crate) fn look(
    app: &mut App,
    now: Instant,
    find: impl Fn(&Sticker) -> Option<(String, u64)>,
) -> bool {
    let mut found = Vec::new();
    app.pending.stickers.retain_mut(|waiting| {
        if now.saturating_duration_since(waiting.checked) < INTERVAL {
            return true;
        }
        waiting.checked = now;
        let file = find(&waiting.sticker).filter(|(_, size)| *size > 0);
        let size = file.as_ref().map(|(_, size)| *size);
        let is_complete = std::mem::replace(&mut waiting.size, size) == size;
        if let Some((path, _)) = file.filter(|_| is_complete) {
            let conv_id = waiting.conv_id.clone();
            found.push((conv_id, waiting.timestamp_ms, waiting.sticker.clone(), path));
            return false;
        }
        now.saturating_duration_since(waiting.since) < MAX_WAIT
    });
    let any = !found.is_empty();
    for (conv_id, timestamp_ms, sticker, path) in found {
        show(app, &conv_id, timestamp_ms, &sticker, &path);
    }
    any
}

/// The picture of `sticker` as [`look`] wants it.
pub(crate) fn find_file(sticker: &Sticker) -> Option<(String, u64)> {
    let path = crate::signal::parse::helpers::sticker_local_path(sticker)?;
    let size = std::fs::metadata(&path).ok()?.len();
    Some((path, size))
}

fn show(app: &mut App, conv_id: &str, timestamp_ms: i64, sticker: &Sticker, path: &str) {
    let placeholder = sticker.placeholder();
    let Some(conv) = app.store.conversations.get_mut(conv_id) else {
        return;
    };
    // Gone if it was deleted meanwhile.
    let Some(row) = conv.messages.iter_mut().find(|m| {
        m.timestamp_ms == timestamp_ms && !m.is_attachment && !m.is_system && m.body == placeholder
    }) else {
        return;
    };
    let uri = super::signal::path_to_file_uri(path);
    row.body = format!("[image: {}]({uri})", sticker.name());
    row.image_path = Some(path.to_string());
    row.is_attachment = true;
    let (author, body) = (RowAuthor::of_row(row), row.body.clone());
    // As many messages as before, but one with a picture to draw.
    app.image.scan_signature = None;
    app.db_warn_visible(
        app.db.set_file_body(conv_id, timestamp_ms, &author, &body),
        "set_file_body",
    );
}
