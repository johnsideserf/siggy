//! Which message a timestamp names once messages are edited (#915).
//!
//! An edit is a message with a timestamp of its own. siggy keeps the
//! original message's timestamp as its identity (row, order, expiry) and
//! stores those of its edits beside it. On the wire either can be named,
//! and most clients name the latest. So every timestamp that comes in goes
//! through [`original`], and every one that goes out through [`latest`].

use crate::app::App;
use crate::conversation_store::db_warn;
use crate::db::RowAuthor;

/// The timestamp siggy keeps a message under, from one that names any of
/// its revisions. One that names no known edit comes back unchanged. See
/// `Database::original_timestamp`.
pub(crate) fn original(
    app: &App,
    conv_id: Option<&str>,
    timestamp: i64,
    author: Option<&RowAuthor>,
) -> i64 {
    match app.db.original_timestamp(conv_id, timestamp, author) {
        Ok(original) => original,
        Err(e) => {
            crate::debug_log::logf(format_args!("original_timestamp: {e}"));
            timestamp
        }
    }
}

/// The timestamp to name `author`'s message by in a request: its latest
/// revision's.
pub(crate) fn latest(app: &App, conv_id: &str, timestamp: i64, author: &RowAuthor) -> i64 {
    match app.db.latest_timestamp(conv_id, timestamp, author) {
        Ok(latest) => latest,
        Err(e) => {
            crate::debug_log::logf(format_args!("latest_timestamp: {e}"));
            timestamp
        }
    }
}

/// Store the timestamp of an edit of the message in row `message_rowid`,
/// and apply what came before the edit and names it.
pub(super) fn record(app: &mut App, conv_id: &str, message_rowid: i64, timestamp: i64) {
    // Not a real time.
    if timestamp <= 0 {
        return;
    }
    db_warn(
        app.db.record_revision(message_rowid, timestamp),
        "record_revision",
    );
    apply_early_changes(app, conv_id, timestamp);
    super::signal::apply_kept_poll_ends(app, conv_id, timestamp);
    super::signal::apply_kept_reads(app, conv_id, timestamp);
    super::signal::apply_kept_receipts(app, timestamp);
}

/// Apply the edits and deletes that came before the message or revision
/// they name, now that `timestamp` is stored in `conv_id`.
pub(super) fn apply_early_changes(app: &mut App, conv_id: &str, timestamp: i64) {
    for change in app.pending.take_early_changes(conv_id, timestamp) {
        super::signal::handle_signal_event(app, change);
    }
}
