//! Files of received messages that come after the message (#1058). Only the
//! native engine fetches them itself; signal-cli has them before it tells
//! siggy of the message.

use crate::app::App;
use crate::signal::parse::helpers::place_download;
use crate::signal::types::{FetchedFile, MissingFile};

/// Show what came of fetching a file, in the row that waits for it.
pub(super) fn fetched(app: &mut App, wanted: &MissingFile, result: FetchedFile) {
    let body = app.db.missing_file_body(wanted).unwrap_or_else(|e| {
        crate::debug_log::logf(format_args!("missing_file_body: {e}"));
        None
    });
    let Some(body) = body else {
        // The message was deleted or has expired meanwhile.
        if let FetchedFile::Here { temp, .. } = result {
            let _ = std::fs::remove_file(temp);
        }
        return;
    };
    match result {
        // It is due again later.
        FetchedFile::Failed => {}
        FetchedFile::Gone => end(
            app,
            wanted,
            &with_reason(&body, "no longer available"),
            None,
        ),
        FetchedFile::Damaged => end(app, wanted, &with_reason(&body, "damaged"), None),
        FetchedFile::Here {
            temp,
            name,
            id,
            content_type,
        } => {
            let (name, path, is_ours) = place_download(&temp, &name, &id, &app.media.download_dir);
            // The disk is full, or the directory can't be written to.
            let Some(path) = path else { return };
            let body = super::signal::attachment_body(&content_type, &name, Some(&path));
            let file = Placed {
                is_image: super::signal::is_shown_image(&content_type),
                is_ours,
                path,
            };
            end(app, wanted, &body, Some(file));
        }
    }
}

struct Placed {
    path: String,
    is_image: bool,
    /// siggy wrote it for this message.
    is_ours: bool,
}

/// `[image: a.jpg]` with the reason why there is no file.
fn with_reason(body: &str, reason: &str) -> String {
    let label = body.strip_suffix(']').unwrap_or(body);
    format!("{label} - {reason}]")
}

/// The row says `body` from now on, and waits for nothing.
fn end(app: &mut App, wanted: &MissingFile, body: &str, file: Option<Placed>) {
    let ours = file.as_ref().filter(|file| file.is_ours);
    let ours = ours.map(|file| file.path.as_str());
    let at = match app.db.end_missing_file(wanted.message_rowid, body, ours) {
        Ok(at) => at,
        Err(e) => {
            // It is fetched again, so this one would be left over.
            if let Some(path) = ours {
                let _ = std::fs::remove_file(path);
            }
            app.db_warn_visible(Err::<(), _>(e), "end_missing_file");
            return;
        }
    };
    let Some(conv) = app.store.conversations.get_mut(&at.conv_id) else {
        return;
    };
    // Counted from the end, as the message's first rows may not be loaded.
    let mut rows = conv.messages.iter_mut().rev().filter(|m| {
        m.timestamp_ms == at.timestamp_ms && m.sender_id == at.sender_id && m.is_attachment
    });
    if let Some(row) = rows.nth(at.later) {
        row.body = body.to_string();
        row.image_path = file.filter(|file| file.is_image).map(|file| file.path);
        // As many messages as before, but one with a picture to draw.
        app.image.scan_signature = None;
    }
}
