//! SQLite persistence layer (WAL mode).
//!
//! Three core tables: `conversations`, `messages`, `read_markers`. Schema
//! migrations are version-based (see private `migrate`). Read paths
//! propagate errors via `?`; write paths are logged via
//! [`crate::conversation_store::db_warn`] (silent) or
//! `App::db_warn_visible` (surfaces in the status bar) so transient
//! persistence failures don't break the UI.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

use crate::app::{Conversation, DisplayMessage};
use crate::attachment_path::quote_text;
use crate::conversation_store::{OUTGOING_SENDER, outcome_rank, short_name};
use crate::handlers::calls::RingingCall;
use crate::mute::MuteState;
use crate::person_name::shown_name;
use crate::signal::types::{
    FileRef, LinkPreview, Mention, MessageStatus, MissingFile, PollData, PollVote, Reaction,
    StyleType,
};

/// (sender, body, timestamp_ms, conversation_id, conversation_name, author)
pub type SearchRow = (String, String, i64, String, String, RowAuthor);

/// A schema migration: the target version it brings the database up to, and
/// the SQL batch that performs the change. Each batch is responsible for its
/// own `BEGIN; ...; UPDATE/INSERT schema_version; COMMIT;` so we never have to
/// template SQL strings at runtime.
struct Migration {
    version: i32,
    sql: &'static str,
}

/// Ordered list of schema migrations. To add a new version, append a new
/// `Migration` with the next version number and the SQL batch that lifts the
/// schema from `version - 1` to `version`. The batch must end with
/// `UPDATE schema_version SET version = N;` (or, for version 1, the initial
/// `INSERT`). Never edit an existing migration -- write a new one.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: "
            BEGIN;

            CREATE TABLE conversations (
                id         TEXT PRIMARY KEY,
                name       TEXT NOT NULL,
                is_group   INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );

            CREATE TABLE messages (
                rowid           INTEGER PRIMARY KEY AUTOINCREMENT,
                conversation_id TEXT NOT NULL REFERENCES conversations(id),
                sender          TEXT NOT NULL,
                timestamp       TEXT NOT NULL,
                body            TEXT NOT NULL,
                is_system       INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX idx_messages_conv_ts ON messages(conversation_id, timestamp);

            CREATE TABLE read_markers (
                conversation_id TEXT PRIMARY KEY REFERENCES conversations(id),
                last_read_rowid INTEGER NOT NULL DEFAULT 0
            );

            INSERT INTO schema_version (version) VALUES (1);

            COMMIT;
        ",
    },
    Migration {
        version: 2,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN muted INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 2;
            COMMIT;
        ",
    },
    Migration {
        version: 3,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN status INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE messages ADD COLUMN timestamp_ms INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 3;
            COMMIT;
        ",
    },
    Migration {
        version: 4,
        sql: "
            BEGIN;
            CREATE TABLE reactions (
                rowid           INTEGER PRIMARY KEY AUTOINCREMENT,
                conversation_id TEXT NOT NULL,
                target_ts_ms    INTEGER NOT NULL,
                target_author   TEXT NOT NULL,
                emoji           TEXT NOT NULL,
                sender          TEXT NOT NULL,
                UNIQUE(conversation_id, target_ts_ms, target_author, sender)
            );
            CREATE INDEX idx_reactions_target ON reactions(conversation_id, target_ts_ms);
            UPDATE schema_version SET version = 4;
            COMMIT;
        ",
    },
    Migration {
        version: 5,
        sql: "
            BEGIN;
            CREATE INDEX IF NOT EXISTS idx_messages_conv_ts_ms ON messages(conversation_id, timestamp_ms);
            UPDATE schema_version SET version = 5;
            COMMIT;
        ",
    },
    Migration {
        version: 6,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN is_edited INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE messages ADD COLUMN is_deleted INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE messages ADD COLUMN quote_author TEXT;
            ALTER TABLE messages ADD COLUMN quote_body TEXT;
            ALTER TABLE messages ADD COLUMN quote_ts_ms INTEGER;
            ALTER TABLE messages ADD COLUMN sender_id TEXT NOT NULL DEFAULT '';
            UPDATE schema_version SET version = 6;
            COMMIT;
        ",
    },
    Migration {
        version: 7,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN expiration_timer INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE messages ADD COLUMN expires_in_seconds INTEGER NOT NULL DEFAULT 0;
            ALTER TABLE messages ADD COLUMN expiration_start_ms INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 7;
            COMMIT;
        ",
    },
    Migration {
        version: 8,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN accepted INTEGER NOT NULL DEFAULT 1;
            UPDATE schema_version SET version = 8;
            COMMIT;
        ",
    },
    Migration {
        version: 9,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN blocked INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 9;
            COMMIT;
        ",
    },
    Migration {
        version: 10,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 10;
            COMMIT;
        ",
    },
    Migration {
        version: 11,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN poll_data TEXT;
            CREATE TABLE IF NOT EXISTS poll_votes (
                conv_id TEXT NOT NULL,
                poll_timestamp INTEGER NOT NULL,
                voter TEXT NOT NULL,
                voter_name TEXT,
                option_indexes TEXT NOT NULL,
                vote_count INTEGER NOT NULL DEFAULT 1,
                UNIQUE(conv_id, poll_timestamp, voter)
            );
            UPDATE schema_version SET version = 11;
            COMMIT;
        ",
    },
    Migration {
        version: 12,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN link_preview TEXT;
            UPDATE schema_version SET version = 12;
            COMMIT;
        ",
    },
    Migration {
        version: 13,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN body_raw TEXT;
            ALTER TABLE messages ADD COLUMN mentions_json TEXT;
            UPDATE schema_version SET version = 13;
            COMMIT;
        ",
    },
    Migration {
        version: 14,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN mute_expires_at TEXT;
            UPDATE schema_version SET version = 14;
            COMMIT;
        ",
    },
    Migration {
        version: 15,
        sql: "
            BEGIN;
            ALTER TABLE conversations ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
            UPDATE schema_version SET version = 15;
            COMMIT;
        ",
    },
    // Incoming-message idempotency (#640 U6, KTD-2): at-least-once delivery
    // from the backend must be safe, so replayed envelopes may not duplicate
    // rows or re-fire side effects.
    //
    // Key design: one incoming message persists as SEVERAL rows sharing
    // (conversation_id, sender_id, timestamp_ms) -- the body row plus one row
    // per attachment -- so that triple alone cannot be unique. `entry_seq`
    // numbers the rows of one message in insertion order (0 = body/first
    // entry), which is deterministic across a replayed parse, so the 4-column
    // key dedups exact replays while multi-entry messages survive.
    //
    // The backfill numbers existing rows per key by rowid, which makes the
    // index build on any populated table without deleting anything: rows that
    // LOOK like duplicates under the 3-column key are indistinguishable from
    // legitimate multi-entry messages, and a wrong dedup is unrecoverable
    // while a missed one is cosmetic. Historical duplicates therefore stay;
    // only post-migration replays are suppressed.
    //
    // Outgoing rows (sender = 'you') are deliberately outside the partial
    // index: the #480 send-confirm dance rewrites their timestamp_ms, which
    // a covering unique index would corrupt or reject. They get an app-level
    // exists-check in on_message_added instead.
    Migration {
        version: 16,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN entry_seq INTEGER NOT NULL DEFAULT 0;
            UPDATE messages SET entry_seq = sub.rn - 1
              FROM (SELECT rowid AS r,
                           ROW_NUMBER() OVER (
                               PARTITION BY conversation_id, sender_id, timestamp_ms
                               ORDER BY rowid
                           ) AS rn
                      FROM messages
                     WHERE sender <> 'you' AND sender_id <> '') AS sub
             WHERE messages.rowid = sub.r;
            CREATE UNIQUE INDEX idx_messages_incoming_dedup
                ON messages(conversation_id, sender_id, timestamp_ms, entry_seq)
                WHERE sender <> 'you' AND sender_id <> '';
            UPDATE schema_version SET version = 16;
            COMMIT;
        ",
    },
    // Native receive journal (#642 U11, plan KTD-2). The native adapter's
    // engine thread appends each mapped incoming event here (own
    // connection) BEFORE pulling the next stream item, because
    // libsignal-service acks envelopes before yielding them: this table is
    // what makes an acked-but-unprocessed envelope survive a crash. The
    // main thread deletes a row after committing the event's effects;
    // startup replays whatever is left and the entry_seq dedup (v16) makes
    // replays silent. Empty and unused under the signal-cli backend.
    Migration {
        version: 17,
        sql: "
            BEGIN;
            CREATE TABLE native_journal (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                payload TEXT NOT NULL
            );
            UPDATE schema_version SET version = 17;
            COMMIT;
        ",
    },
    // Attachment provenance (#787): each file siggy itself copied into the
    // download dir, keyed to the message it was copied for. Only these files
    // are deleted when that message expires or its sender deletes it, so a
    // sender can never aim a deletion at a file that was already there.
    // Rows are written once, first owner wins (INSERT OR IGNORE). No FK:
    // no other table cascades from conversations.
    Migration {
        version: 18,
        sql: "
            BEGIN;
            CREATE TABLE attachment_files (
                path            TEXT NOT NULL PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                timestamp_ms    INTEGER NOT NULL
            );
            CREATE INDEX idx_attachment_files_msg
                ON attachment_files(conversation_id, timestamp_ms);
            UPDATE schema_version SET version = 18;
            COMMIT;
        ",
    },
    // On-disk image thumbnail cache index (#788). One row per thumbnail file
    // `<key>.png` in this account's cache dir (`crate::thumb_cache`). The
    // file system decides hits; this table is the LRU order and size total,
    // and maps an original (`src_path`) to its thumbnails so they can be
    // evicted when that original's message expires or is deleted.
    Migration {
        version: 19,
        sql: "
            BEGIN;
            CREATE TABLE image_thumbs (
                key          TEXT PRIMARY KEY,
                src_path     TEXT NOT NULL,
                bytes        INTEGER NOT NULL,
                last_used_ms INTEGER NOT NULL
            );
            CREATE INDEX idx_image_thumbs_src ON image_thumbs(src_path);
            UPDATE schema_version SET version = 19;
            COMMIT;
        ",
    },
    // Text styles (#852): compact JSON `[[start, len, \"Bold\"], ...]` in
    // byte offsets into the stored body, the coordinates
    // `DisplayMessage::style_ranges` uses in memory. NULL = no styles, so
    // every existing row loads unstyled. See `style_ranges_json`.
    Migration {
        version: 20,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN style_ranges TEXT;
            UPDATE schema_version SET version = 20;
            COMMIT;
        ",
    },
    // Attachment rows (#866). One message is a text row plus one row per
    // attachment, all sharing a timestamp. Body and mention updates (edits,
    // mention re-resolution) belong on the text row only, and nothing else
    // tells the rows apart: entry_seq is 0 for the first attachment of a
    // message without text, and for every row of an outgoing or pre-v16
    // message; the body prefix is also what a locally sent row looks like
    // (`[image: f] caption` is ONE row, text and attachment together).
    //
    // New rows get the flag from the code that builds them. Existing rows
    // are classified by body shape: exactly `[image: …]`, `[attachment: …]`
    // or `[voice ▶ …]`, alone or followed by `(file://…)`, which is what
    // the receive path writes for an attachment entry. A local row with a
    // caption after the bracket stays a text row. The mention columns the
    // old (conversation, timestamp)-wide write copied onto attachment rows
    // are cleared, or the next mention rebuild would overwrite the
    // attachment body with the message text.
    Migration {
        version: 21,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN is_attachment INTEGER NOT NULL DEFAULT 0;
            UPDATE messages SET is_attachment = 1
             WHERE is_system = 0
               AND (body GLOB '[[]image: *]' OR body GLOB '[[]image: *](file://*)'
                    OR body GLOB '[[]attachment: *]' OR body GLOB '[[]attachment: *](file://*)'
                    OR body GLOB '[[]voice \u{25b6} *]' OR body GLOB '[[]voice \u{25b6} *](file://*)');
            UPDATE messages SET body_raw = NULL, mentions_json = NULL WHERE is_attachment = 1;
            UPDATE schema_version SET version = 21;
            COMMIT;
        ",
    },
    // The timestamps of a message's edits (#915). They belong to the row,
    // so they follow it through a re-key or a timestamp rewrite and go when
    // it is deleted, on whichever path. Nothing to backfill: edits applied
    // before this version left no timestamp behind.
    Migration {
        version: 22,
        sql: "
            BEGIN;
            CREATE TABLE message_revisions (
                message_rowid  INTEGER NOT NULL REFERENCES messages(rowid) ON DELETE CASCADE,
                revision_ts_ms INTEGER NOT NULL,
                PRIMARY KEY (message_rowid, revision_ts_ms)
            ) WITHOUT ROWID;
            CREATE INDEX idx_message_revisions_ts ON message_revisions(revision_ts_ms);
            UPDATE schema_version SET version = 22;
            COMMIT;
        ",
    },
    // The file attached to a message of ours that isn't sent yet (#812), so
    // that it can be sent again. The body never names it: that is typed text,
    // and a pasted `file://` URI must not become an attachment. It belongs to
    // the row and goes with it, and it goes as soon as the message is sent.
    // Not `attachment_files`, which lists copies siggy made and may delete.
    Migration {
        version: 23,
        sql: "
            BEGIN;
            CREATE TABLE outgoing_attachments (
                message_rowid INTEGER PRIMARY KEY REFERENCES messages(rowid) ON DELETE CASCADE,
                path          TEXT NOT NULL
            );
            UPDATE schema_version SET version = 23;
            COMMIT;
        ",
    },
    // When a pin ends (#932); 0 if it doesn't, or if the message was pinned
    // by an older version. Every device ends a pin by its own clock, nothing
    // is sent. The time stays when the pin goes, for an unpin that fails.
    Migration {
        version: 24,
        sql: "
            BEGIN;
            ALTER TABLE messages ADD COLUMN pinned_until_ms INTEGER NOT NULL DEFAULT 0;
            CREATE INDEX idx_messages_pinned_until ON messages(pinned_until_ms)
                WHERE pinned = 1 AND pinned_until_ms > 0;
            UPDATE schema_version SET version = 24;
            COMMIT;
        ",
    },
    // Incoming calls that still ring (#994). signal-cli delivers how a call
    // ended after a restart too, but only for a call siggy still knows does
    // that say anything.
    Migration {
        version: 25,
        sql: "
            BEGIN;
            CREATE TABLE ringing_calls (
                call_id         TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL,
                is_video        INTEGER NOT NULL,
                timestamp_ms    INTEGER NOT NULL
            );
            UPDATE schema_version SET version = 25;
            COMMIT;
        ",
    },
    // Files of received messages that aren't here yet (#1058, native only).
    // What they are fetched by is in presage's store; this only says where,
    // as `FileRef`. A row belongs to the file's own message row and goes with
    // it, so nothing is fetched for a message that is gone.
    Migration {
        version: 26,
        sql: "
            BEGIN;
            CREATE TABLE missing_files (
                message_rowid INTEGER PRIMARY KEY REFERENCES messages(rowid) ON DELETE CASCADE,
                sender_aci    TEXT NOT NULL,
                timestamp_ms  INTEGER NOT NULL,
                position      INTEGER NOT NULL,
                attempts      INTEGER NOT NULL DEFAULT 0,
                next_try_ms   INTEGER NOT NULL DEFAULT 0
            );
            UPDATE schema_version SET version = 26;
            COMMIT;
        ",
    },
];

/// How long to leave a missing file alone after its attempt number
/// `attempts`: 10 s, then twice as long each time, up to 6 h.
#[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
fn file_pause_ms(attempts: u32) -> i64 {
    (10_000 << attempts.saturating_sub(1).min(12)).min(6 * 60 * 60 * 1000)
}

/// Which row a file belongs to, in terms of what the app has in memory, where
/// there are no rowids.
#[derive(Debug, PartialEq, Eq)]
pub struct FileRow {
    pub conv_id: String,
    pub timestamp_ms: i64,
    pub sender_id: String,
    /// How many files of the same message come after it.
    pub later: usize,
}

/// Which rows at one `(conversation_id, timestamp_ms)` belong to the message
/// an update is aimed at (#866). Two group members can send in the same
/// millisecond, so the timestamp alone names a message only together with
/// its author.
///
/// Rows with an empty `sender_id` (written before schema v6, or demo data)
/// can't be tied to an author, so every one of them at the timestamp still
/// matches, as all rows did before. System rows never match.
///
/// [`RowAuthor::owns`] (in memory) and [`RowAuthor::where_sql`] (SQLite)
/// must select the same rows: keep them side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowAuthor {
    /// Our own message: outgoing rows, as `DisplayMessage::is_outgoing`
    /// tells them.
    Me,
    /// Someone's message: rows whose `sender_id` is one of these wire ids
    /// (one account's phone number and ACI uuid).
    Ids(Vec<String>),
}

/// See [`Database::edited_row`].
pub struct EditedRow {
    pub body: String,
    pub is_attachment: bool,
    /// Whether its message has an attachment row, this one or another.
    pub has_attachment: bool,
}

/// The messages that another of our devices had when it deleted a chat
/// (#860). [`Database::delete_messages_up_to`] and the loaded messages go by
/// the same rule, [`Self::covers`].
pub struct DeletedPart {
    /// When the newest of them was sent.
    pub up_to_ms: i64,
    /// Messages of ours that are still being sent, by their local time. The
    /// other device didn't have them yet.
    pub in_flight: Vec<i64>,
}

impl DeletedPart {
    /// Whether a row belongs to it. The first versions stored no
    /// `timestamp_ms` (0), only when it was `written_ms`. A row that has
    /// neither time stays.
    pub fn covers(&self, timestamp_ms: i64, written_ms: i64, is_ours: bool) -> bool {
        let sent = if timestamp_ms > 0 {
            timestamp_ms
        } else {
            written_ms
        };
        sent > 0 && sent <= self.up_to_ms && !(is_ours && self.in_flight.contains(&timestamp_ms))
    }
}

/// What happens to a message's pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinChange {
    /// `None` for a pin without an end.
    Pin {
        until_ms: Option<i64>,
    },
    /// Undo an unpin: the pin ends when it would have.
    PinAgain,
    Unpin,
}

/// SQL form of `DisplayMessage::is_outgoing` over a messages row. A stored
/// status of 0 is `None`. Whether a row is ours is never read from `sender`
/// alone: that is the name its sender chose.
const OUTGOING_ROW_SQL: &str = "(status <> 0 OR sender_id = 'you'
     OR (sender_id = '' AND is_system = 0 AND sender = 'you'))";

/// A message of ours that isn't sent (`MessageStatus::is_unsent`): it failed,
/// or is on its way.
const UNSENT_ROW_SQL: &str = "(status IN (1, 2))";

/// The messages rows that count as unread while past the read marker:
/// neither ours ([`OUTGOING_ROW_SQL`]) nor a system row.
const UNREAD_ROW_SQL: &str = "(is_system = 0 AND status = 0 AND sender_id <> 'you'
     AND NOT (sender_id = '' AND sender = 'you'))";

/// A caption that was added to a file later ([`Database::insert_caption_row`]).
/// Its row is newer than messages that arrived in between, so it must not be
/// compared with the read marker (#993). The file's row stands for both.
const LATE_CAPTION_SQL: &str = "(messages.is_attachment = 0 AND messages.timestamp_ms <> 0
     AND EXISTS (SELECT 1 FROM messages file
                 WHERE file.conversation_id = messages.conversation_id
                   AND file.timestamp_ms = messages.timestamp_ms
                   AND file.sender_id = messages.sender_id
                   AND file.is_attachment = 1 AND file.rowid < messages.rowid))";

/// The name to show for the sender of a stored row, by the same rule as for
/// a new message ([`shown_name`]), whichever version stored it. System rows
/// and rows without a sender id are left alone: there is nobody to name.
fn stored_sender(sender: String, sender_id: &str, is_ours: bool) -> String {
    if is_ours || sender_id.is_empty() || sender == sender_id {
        return sender;
    }
    shown_name(&sender, sender_id).unwrap_or_else(|| short_name(sender_id))
}

/// What [`search_row`] reads, followed by [`OUTGOING_ROW_SQL`].
const SEARCH_COLUMNS: &str =
    "m.sender, m.body, m.timestamp_ms, c.id, c.name, c.is_group, m.sender_id";

fn search_row(row: &rusqlite::Row) -> rusqlite::Result<SearchRow> {
    let (conv_id, sender_id): (String, String) = (row.get(3)?, row.get(6)?);
    let is_ours = row.get(7)?;
    let sender = stored_sender(row.get(0)?, &sender_id, is_ours);
    let conv_name = stored_sender(row.get(4)?, &conv_id, row.get(5)?);
    let author = if is_ours {
        RowAuthor::Me
    } else {
        RowAuthor::Ids(vec![sender_id])
    };
    Ok((sender, row.get(1)?, row.get(2)?, conv_id, conv_name, author))
}

impl RowAuthor {
    /// The author of the message `m` belongs to, for an update aimed at
    /// that message.
    pub fn of_row(m: &DisplayMessage) -> Self {
        if m.is_outgoing() {
            RowAuthor::Me
        } else {
            RowAuthor::Ids(vec![m.sender_id.clone()])
        }
    }

    /// Whether `m` is one of this author's rows. `text_only` narrows it to
    /// the text row (body and mention updates); without it, every row of
    /// the message matches (deletes).
    pub fn owns(&self, m: &DisplayMessage, text_only: bool) -> bool {
        if m.is_system {
            return false;
        }
        if m.sender_id.is_empty() {
            return true;
        }
        let by_author = match self {
            RowAuthor::Me => m.is_outgoing(),
            RowAuthor::Ids(ids) => ids.contains(&m.sender_id),
        };
        by_author && !(text_only && m.is_attachment)
    }

    /// `WHERE` condition selecting the rows [`Self::owns`] selects, with
    /// the ids bound from parameter `?first` on (see [`Self::ids`]).
    fn where_sql(&self, text_only: bool, first: usize) -> String {
        let by_author = match self {
            RowAuthor::Me => OUTGOING_ROW_SQL.to_string(),
            RowAuthor::Ids(ids) => {
                let slots: Vec<String> =
                    (0..ids.len()).map(|i| format!("?{}", first + i)).collect();
                format!("sender_id IN ({})", slots.join(", "))
            }
        };
        let text = if text_only {
            " AND is_attachment = 0"
        } else {
            ""
        };
        format!("is_system = 0 AND (sender_id = '' OR ({by_author}{text}))")
    }

    fn ids(&self) -> &[String] {
        match self {
            RowAuthor::Me => &[],
            RowAuthor::Ids(ids) => ids,
        }
    }
}

/// Encode style ranges for the `style_ranges` column (#852): compact JSON
/// `[[start, len, "Bold"], ...]`, byte offsets into the stored body. `None`
/// (SQL NULL) when there are no styles.
fn style_ranges_json(ranges: &[(usize, usize, StyleType)]) -> Option<String> {
    if ranges.is_empty() {
        return None;
    }
    let rows: Vec<(usize, usize, StyleType)> = ranges
        .iter()
        .map(|&(start, end, style)| (start, end.saturating_sub(start), style))
        .collect();
    serde_json::to_string(&rows).ok()
}

/// Decode the `style_ranges` column against the row's stored `body`. A row
/// written by an older or buggy build must never panic the renderer, which
/// slices the body at these offsets: JSON that doesn't parse loads as no
/// styles, and each range that is empty, out of bounds or not on a char
/// boundary of `body` is dropped.
fn style_ranges_from_json(json: Option<&str>, body: &str) -> Vec<(usize, usize, StyleType)> {
    let Some(rows) =
        json.and_then(|j| serde_json::from_str::<Vec<(usize, usize, StyleType)>>(j).ok())
    else {
        return Vec::new();
    };
    rows.into_iter()
        .filter_map(|(start, len, style)| {
            let end = start.checked_add(len)?;
            crate::conversation_store::style_range_fits(body, start, end)
                .then_some((start, end, style))
        })
        .collect()
}

/// One row of the `image_thumbs` index (#788).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbRow {
    pub key: String,
    pub src_path: String,
    pub bytes: u64,
    pub last_used_ms: i64,
}

/// Comparison form of a thumbnail's original path: backslashes become
/// forward slashes. A path can reach the cache index in either spelling on
/// Windows: render tasks see `C:\x\a.png` (the message's `image_path`),
/// while eviction by message row parses `file:///C:/x/a.png` out of the
/// body (`path_to_file_uri` writes forward slashes). Both sides of
/// `image_thumbs.src_path` go through this, so they match (#788).
pub(crate) fn thumb_src_key(path: &str) -> String {
    path.replace('\\', "/")
}

pub struct Database {
    conn: Connection,
    /// How many times [`Self::begin_batch`] ran, so tests can pin that an
    /// empty drain opens no transaction (#769).
    #[cfg(test)]
    batches_begun: std::cell::Cell<usize>,
}

impl Database {
    fn from_conn(conn: Connection) -> Self {
        Self {
            conn,
            #[cfg(test)]
            batches_begun: std::cell::Cell::new(0),
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        // The standard WAL pairing: commits stop fsyncing the WAL (the sync
        // happens at checkpoint instead). Without this SQLite defaults to
        // FULL, which paid one fsync per inserted message during sync bursts
        // (#489). Durability loss is limited to power failure, not app crash.
        conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        conn.execute_batch("PRAGMA secure_delete=ON;")?;
        // Wait for a competing writer instead of failing with SQLITE_BUSY.
        // WAL allows exactly one writer at a time; the native backend's
        // adapter connection (#640 U6/U11) inserts from another thread while
        // the main loop may hold a drain batch, so both sides must queue
        // rather than error. Drain batches are short; 5s is generous.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let db = Self::from_conn(conn);
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let db = Self::from_conn(conn);
        db.migrate()?;
        Ok(db)
    }

    /// Open a transaction for batching a burst of writes (e.g. the signal
    /// event drain loop, #489). Pairs with [`Self::commit_batch`]; both are
    /// best-effort because the writes inside carry their own error handling
    /// (`db_warn_visible`) and must still execute if batching fails.
    pub fn begin_batch(&self) {
        #[cfg(test)]
        self.batches_begun.set(self.batches_begun.get() + 1);
        if let Err(e) = self.conn.execute_batch("BEGIN IMMEDIATE;") {
            crate::debug_log::logf(format_args!("begin_batch failed: {e}"));
        }
    }

    /// Commit a batch opened by [`Self::begin_batch`].
    pub fn commit_batch(&self) {
        if let Err(e) = self.conn.execute_batch("COMMIT;") {
            crate::debug_log::logf(format_args!("commit_batch failed: {e}"));
        }
    }

    /// Whether a transaction is currently open on this connection (i.e. the
    /// connection is not in autocommit mode). Lets tests pin that a drain
    /// leaves no batch open, or never opens one (#769). Only the signal-cli
    /// drain tests use these, hence the feature gate.
    #[cfg(all(test, feature = "signal-cli-backend"))]
    pub fn in_transaction(&self) -> bool {
        !self.conn.is_autocommit()
    }

    /// Number of [`Self::begin_batch`] calls so far (#769 tests).
    #[cfg(all(test, feature = "signal-cli-backend"))]
    pub fn batches_begun(&self) -> usize {
        self.batches_begun.get()
    }

    /// Filesystem path of the open database, `None` for in-memory DBs.
    /// The native adapter's engine thread opens its own journal connection
    /// to the same file (#642 U11, KTD-2).
    pub fn path(&self) -> Option<std::path::PathBuf> {
        self.conn
            .path()
            .filter(|p| !p.is_empty())
            .map(std::path::PathBuf::from)
    }

    // --- Native receive journal (#642 U11, KTD-2) ---

    /// Journal rows the native adapter persisted but the main thread has not
    /// yet confirmed processed: `(id, payload)` in insertion order. Appends
    /// happen on the adapter's own connection (`backend::native::journal`);
    /// this side only replays and deletes.
    pub fn journal_pending(&self) -> Result<Vec<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, payload FROM native_journal ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Drop one journal row after its event's effects are committed.
    pub fn journal_delete(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM native_journal WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Atomically fold every row of conversation `from` into `to` (#642 U11
    /// stage 3, the KTD-6 late-sync re-key): a message that arrived before
    /// contact sync created a uuid-keyed conversation, and the peer's E.164
    /// is now known. Runs inside a SAVEPOINT rather than BEGIN because the
    /// caller may already hold a drain batch transaction.
    ///
    /// `UPDATE OR IGNORE`: a moved row that collides with an identical twin
    /// already under `to` (same dedup key - the envelope was delivered on
    /// both sides of the re-key boundary) stays behind and is dropped with
    /// the rest of the source conversation, which is exactly dedup. Of two
    /// twins, the one that was edited stays (#915). Only received rows have
    /// twins: ours ([`OUTGOING_ROW_SQL`]) are never dropped.
    ///
    /// The read marker ends up before the first unread message of both, so
    /// that none of them turns read.
    pub fn merge_conversation(&self, from: &str, to: &str) -> Result<()> {
        self.conn.execute_batch("SAVEPOINT rekey;")?;
        let moved = (|| -> Result<()> {
            let read = self.read_marker(from)?.max(self.read_marker(to)?);
            let unread = [self.first_unread_rowid(from)?, self.first_unread_rowid(to)?];
            let unread = unread.into_iter().flatten().min();
            self.conn.execute(
                "DELETE FROM messages WHERE rowid IN (
                    SELECT kept.rowid FROM message_revisions r
                    JOIN messages moved ON moved.rowid = r.message_rowid
                    JOIN messages kept ON kept.conversation_id = ?2
                     AND kept.timestamp_ms = moved.timestamp_ms
                     AND kept.sender_id = moved.sender_id
                     AND kept.entry_seq = moved.entry_seq
                    WHERE moved.conversation_id = ?1
                      AND moved.status = 0 AND kept.status = 0
                      AND moved.sender_id NOT IN ('', 'you')
                      AND NOT EXISTS (SELECT 1 FROM message_revisions
                                      WHERE message_rowid = kept.rowid)
                 )",
                params![from, to],
            )?;
            self.conn.execute(
                "UPDATE OR IGNORE messages SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from, to],
            )?;
            self.conn.execute(
                "UPDATE OR IGNORE reactions SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from, to],
            )?;
            // A vote of the same person that is already under `to` stays.
            self.conn.execute(
                "UPDATE OR IGNORE poll_votes SET conv_id = ?2 WHERE conv_id = ?1",
                params![from, to],
            )?;
            self.conn
                .execute("DELETE FROM poll_votes WHERE conv_id = ?1", params![from])?;
            self.save_read_marker(to, unread.map_or(read, |first| first - 1))?;
            self.conn.execute(
                "UPDATE ringing_calls SET conversation_id = ?2 WHERE conversation_id = ?1",
                params![from, to],
            )?;
            self.conn.execute(
                "DELETE FROM messages WHERE conversation_id = ?1",
                params![from],
            )?;
            self.conn.execute(
                "DELETE FROM reactions WHERE conversation_id = ?1",
                params![from],
            )?;
            self.conn.execute(
                "DELETE FROM read_markers WHERE conversation_id = ?1",
                params![from],
            )?;
            self.conn
                .execute("DELETE FROM conversations WHERE id = ?1", params![from])?;
            Ok(())
        })();
        match moved {
            Ok(()) => {
                self.conn.execute_batch("RELEASE rekey;")?;
                Ok(())
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK TO rekey; RELEASE rekey;");
                Err(e)
            }
        }
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);",
        )?;

        let current: i32 = self.conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )?;

        for migration in MIGRATIONS {
            if current < migration.version {
                self.conn.execute_batch(migration.sql)?;
            }
        }
        Ok(())
    }

    // --- Conversations ---

    pub fn upsert_conversation(&self, id: &str, name: &str, is_group: bool) -> Result<()> {
        self.conn.execute(
            "INSERT INTO conversations (id, name, is_group)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name",
            params![id, name, is_group as i32],
        )?;
        Ok(())
    }

    /// Rename senders' message rows (U16 PR D). Each `(sender_id, stale,
    /// name)`: rows from `sender_id` whose stored label is one of `stale`
    /// (the uuid fragment a nameless sender got, or an earlier profile
    /// name) take `name`; labels from any other source are left alone.
    /// One statement for the whole batch, so a session start naming a big
    /// group roster scans `messages` once, not once per member. Returns
    /// the rows changed.
    pub fn relabel_senders(&self, relabels: &[(String, Vec<String>, String)]) -> Result<usize> {
        let rows: Vec<[&str; 3]> = relabels
            .iter()
            .flat_map(|(sender_id, stale, name)| {
                stale
                    .iter()
                    .map(move |old| [sender_id.as_str(), old.as_str(), name.as_str()])
            })
            .collect();
        if rows.is_empty() {
            return Ok(0);
        }
        let json = serde_json::to_string(&rows)?;
        let changed = self.conn.execute(
            "UPDATE messages SET sender = r.new
             FROM (SELECT json_extract(value, '$[0]') AS sid,
                          json_extract(value, '$[1]') AS old,
                          json_extract(value, '$[2]') AS new
                   FROM json_each(?1)) AS r
             WHERE messages.sender_id = r.sid
               AND messages.sender = r.old
               AND messages.is_system = 0",
            params![json],
        )?;
        Ok(changed)
    }

    pub fn update_accepted(&self, id: &str, accepted: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET accepted = ?2 WHERE id = ?1",
            params![id, accepted as i32],
        )?;
        Ok(())
    }

    /// Mark a conversation as a group: a row an older siggy stored as a
    /// 1:1 (#897). `upsert_conversation` never changes an existing row's
    /// kind, so this is the one write that does.
    pub fn mark_group(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET is_group = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn delete_conversation(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM reactions WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn.execute(
            "DELETE FROM messages WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn.execute(
            "DELETE FROM read_markers WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM poll_votes WHERE conv_id = ?1", params![id])?;
        // Or the call brings the chat back.
        self.conn.execute(
            "DELETE FROM ringing_calls WHERE conversation_id = ?1",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM conversations WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Run `work` so that all of it happens or none. A SAVEPOINT, as the
    /// caller may hold a batch transaction.
    fn all_or_nothing<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.conn.execute_batch("SAVEPOINT all_or_nothing;")?;
        let result = work();
        let end = match result {
            Ok(_) => "RELEASE all_or_nothing;",
            Err(_) => "ROLLBACK TO all_or_nothing; RELEASE all_or_nothing;",
        };
        let ended = self.conn.execute_batch(end);
        let result = result?;
        ended?;
        Ok(result)
    }

    /// Delete the messages of `conv_id` that `deleted` covers, loaded or
    /// not, with their reactions and votes (edits and unsent files go with
    /// the row). Reactions and votes that wait for a message siggy doesn't
    /// have yet stay. Returns `(body, link_preview)` of the rows, as
    /// [`Self::file_ref_rows`] does. `attachment_files` is left alone, as
    /// by [`Self::delete_conversation`].
    pub fn delete_messages_up_to(
        &self,
        conv_id: &str,
        deleted: &DeletedPart,
    ) -> Result<Vec<(String, Option<String>)>> {
        self.all_or_nothing(|| {
            let mut stmt = self.conn.prepare(
                "SELECT rowid, timestamp_ms, timestamp, status,
                        CASE WHEN instr(body, 'file://') > 0 THEN body ELSE '' END, link_preview
                 FROM messages WHERE conversation_id = ?1 AND timestamp_ms <= ?2",
            )?;
            let mut rows = stmt.query(params![conv_id, deleted.up_to_ms])?;
            let mut rowids = Vec::new();
            let mut times = std::collections::BTreeSet::new();
            let mut files = Vec::new();
            while let Some(row) = rows.next()? {
                let timestamp_ms = row.get(1)?;
                let written: String = row.get(2)?;
                let written = DateTime::parse_from_rfc3339(&written).ok();
                let written = written.map_or(0, |at| at.timestamp_millis());
                let is_ours = MessageStatus::from_i32(row.get(3)?).is_some();
                if !deleted.covers(timestamp_ms, written, is_ours) {
                    continue;
                }
                rowids.push(row.get::<_, i64>(0)?);
                times.insert(timestamp_ms);
                let (body, preview): (String, Option<String>) = (row.get(4)?, row.get(5)?);
                if !body.is_empty() || preview.is_some() {
                    files.push((body, preview));
                }
            }
            let mut stmt = self.conn.prepare("DELETE FROM messages WHERE rowid = ?1")?;
            for rowid in rowids {
                stmt.execute(params![rowid])?;
            }
            // Nobody's who stays: one time can be that of several messages.
            for sql in [
                "DELETE FROM reactions WHERE conversation_id = ?1 AND target_ts_ms = ?2",
                "DELETE FROM poll_votes WHERE conv_id = ?1 AND poll_timestamp = ?2",
            ] {
                let mut stmt = self.conn.prepare(&format!(
                    "{sql} AND NOT EXISTS (SELECT 1 FROM messages
                                           WHERE conversation_id = ?1 AND timestamp_ms = ?2)"
                ))?;
                for timestamp_ms in &times {
                    stmt.execute(params![conv_id, timestamp_ms])?;
                }
            }
            Ok(files)
        })
    }

    /// How many rows a conversation has, and how many of them are messages
    /// rather than siggy's own notices.
    pub fn count_rows(&self, conv_id: &str) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*), COUNT(CASE WHEN is_system = 0 THEN 1 END)
             FROM messages WHERE conversation_id = ?1",
            params![conv_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Load a page of messages for a conversation, ordered chronologically (oldest first).
    /// `offset` skips the N most recent messages (for pagination).
    pub fn load_messages_page(
        &self,
        conv_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<DisplayMessage>> {
        let mut msg_stmt = self.conn.prepare(
            "SELECT sender, timestamp, body, is_system, status, timestamp_ms, is_edited, is_deleted, quote_author, quote_body, quote_ts_ms, sender_id, expires_in_seconds, expiration_start_ms, pinned, poll_data, link_preview, body_raw, mentions_json, style_ranges, is_attachment FROM messages
             WHERE conversation_id = ?1
             ORDER BY timestamp_ms DESC, rowid DESC LIMIT ?2 OFFSET ?3",
        )?;

        let mut messages: Vec<DisplayMessage> = msg_stmt
            .query_map(params![conv_id, limit as i64, offset as i64], |row| {
                let sender: String = row.get(0)?;
                let ts_str: String = row.get(1)?;
                let body: String = row.get(2)?;
                let is_system: bool = row.get::<_, i32>(3)? != 0;
                let status_i32: i32 = row.get(4)?;
                let timestamp_ms: i64 = row.get(5)?;
                let is_edited: bool = row.get::<_, i32>(6)? != 0;
                let is_deleted: bool = row.get::<_, i32>(7)? != 0;
                let quote_author: Option<String> = row.get(8)?;
                let quote_body: Option<String> = row.get(9)?;
                let quote_ts_ms: Option<i64> = row.get(10)?;
                let sender_id: String = row.get(11)?;
                let expires_in_seconds: i64 = row.get(12)?;
                let expiration_start_ms: i64 = row.get(13)?;
                let is_pinned: bool = row.get::<_, i32>(14)? != 0;
                let poll_data_json: Option<String> = row.get(15)?;
                let link_preview_json: Option<String> = row.get(16)?;
                let body_raw: Option<String> = row.get(17)?;
                let mentions_json: Option<String> = row.get(18)?;
                let style_ranges_json: Option<String> = row.get(19)?;
                let is_attachment: bool = row.get::<_, i32>(20)? != 0;
                Ok((
                    sender,
                    ts_str,
                    body,
                    is_system,
                    status_i32,
                    timestamp_ms,
                    is_edited,
                    is_deleted,
                    quote_author,
                    quote_body,
                    quote_ts_ms,
                    sender_id,
                    expires_in_seconds,
                    expiration_start_ms,
                    is_pinned,
                    poll_data_json,
                    link_preview_json,
                    body_raw,
                    mentions_json,
                    style_ranges_json,
                    is_attachment,
                ))
            })?
            .filter_map(|r| r.ok())
            .filter_map(
                |(
                    sender,
                    ts_str,
                    body,
                    is_system,
                    status_i32,
                    timestamp_ms,
                    is_edited,
                    is_deleted,
                    quote_author,
                    quote_body,
                    quote_ts_ms,
                    sender_id,
                    expires_in_seconds,
                    expiration_start_ms,
                    is_pinned,
                    poll_data_json,
                    link_preview_json,
                    body_raw,
                    mentions_json,
                    style_ranges_json,
                    is_attachment,
                )| {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(&ts_str)
                        .ok()?
                        .with_timezone(&chrono::Utc);
                    let quote = match (quote_author, quote_body, quote_ts_ms) {
                        (Some(author), Some(body), Some(ts)) => Some(crate::app::Quote {
                            author_id: author.clone(),
                            author,
                            body: quote_text(&body).replace('\u{FFFC}', ""),
                            timestamp_ms: ts,
                        }),
                        _ => None,
                    };
                    let status = MessageStatus::from_i32(status_i32);
                    let is_ours = status.is_some() || sender_id == OUTGOING_SENDER;
                    let sender = stored_sender(sender, &sender_id, is_ours);
                    let poll_data =
                        poll_data_json.and_then(|j| serde_json::from_str::<PollData>(&j).ok());
                    let preview = link_preview_json
                        .and_then(|j| serde_json::from_str::<LinkPreview>(&j).ok());
                    let mentions: Vec<Mention> = mentions_json
                        .as_deref()
                        .and_then(|j| serde_json::from_str(j).ok())
                        .unwrap_or_default();
                    let style_ranges = style_ranges_from_json(style_ranges_json.as_deref(), &body);
                    // Not stored: recovered from the raw body so mention
                    // highlights survive a restart (#867).
                    let mention_ranges = crate::conversation_store::loaded_mention_ranges(
                        &body,
                        body_raw.as_deref(),
                        &mentions,
                    );
                    Some(DisplayMessage {
                        sender,
                        timestamp,
                        body,
                        is_system,
                        image_lines: None,
                        image_path: None,
                        status,
                        timestamp_ms,
                        reactions: Vec::new(),
                        mention_ranges,
                        style_ranges,
                        body_raw,
                        mentions,
                        quote,
                        is_edited,
                        is_deleted,
                        is_pinned,
                        sender_id,
                        is_attachment,
                        expires_in_seconds,
                        expiration_start_ms,
                        poll_data,
                        poll_votes: Vec::new(),
                        preview,
                        preview_image_lines: None,
                        preview_image_path: None,
                        image_dims: None,
                        preview_image_dims: None,
                    })
                },
            )
            .collect();

        // Reverse so oldest first
        messages.reverse();

        self.attach_reactions(conv_id, &mut messages);

        // Attach poll votes
        for msg in &mut messages {
            if msg.poll_data.is_some()
                && let Ok(votes) = self.load_poll_votes(conv_id, msg.timestamp_ms)
            {
                msg.poll_votes = votes;
            }
        }

        Ok(messages)
    }

    /// Load all conversations with their most recent messages (up to `msg_limit`).
    pub fn load_conversations(&self, msg_limit: usize) -> Result<Vec<Conversation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, is_group, expiration_timer, accepted, archived FROM conversations",
        )?;

        let convs: Vec<(String, String, bool, i64, bool, bool)> = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i32>(2)? != 0,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i32>(4)? != 0,
                    row.get::<_, i32>(5)? != 0,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut result = Vec::with_capacity(convs.len());

        for (id, name, is_group, expiration_timer, accepted, archived) in convs {
            let messages = self.load_messages_page(&id, msg_limit, 0)?;
            let unread = self.unread_count(&id).unwrap_or(0);
            // A 1:1 chat is called what its person is. A blank name stays
            // blank: `App::load_from_db` finds a better one.
            let name = if is_group {
                name
            } else {
                shown_name(&name, &id).unwrap_or_default()
            };

            result.push(Conversation {
                name,
                id: id.clone(),
                messages,
                unread,
                is_group,
                expiration_timer,
                accepted,
                archived,
            });
        }

        Ok(result)
    }

    /// Load conversation IDs ordered by most recent message.
    pub fn load_conversation_order(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id FROM conversations c
             LEFT JOIN messages m ON m.conversation_id = c.id
             GROUP BY c.id
             ORDER BY COALESCE(MAX(m.rowid), 0) DESC",
        )?;

        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(ids)
    }

    // --- Messages ---

    #[allow(clippy::too_many_arguments, dead_code)]
    pub fn insert_message(
        &self,
        conv_id: &str,
        sender: &str,
        timestamp: &str,
        body: &str,
        is_system: bool,
        status: Option<MessageStatus>,
        timestamp_ms: i64,
    ) -> Result<i64> {
        // sender_id is '' here, which keeps the row outside the dedup index,
        // so the insert can never be conflict-skipped (unwrap_or unreachable).
        Ok(self
            .insert_message_full(
                conv_id,
                sender,
                timestamp,
                body,
                is_system,
                status,
                timestamp_ms,
                "",
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )?
            .unwrap_or(-1))
    }

    /// Insert one message row. Returns `Ok(Some(rowid))` for a new row and
    /// `Ok(None)` when the row was a replay of an already-persisted incoming
    /// entry (#640 U6): the insert is conflict-targeted at the partial unique
    /// index on (conversation_id, sender_id, timestamp_ms, entry_seq), so
    /// only genuine key collisions are skipped -- any other constraint
    /// violation still surfaces as an error rather than being swallowed.
    /// Callers must skip the full side-effect chain (in-memory append,
    /// notification, unarchive, sidebar reorder) on `None`.
    ///
    /// `style_ranges` are byte offsets into `body`, as in
    /// `DisplayMessage::style_ranges` (#852). `is_attachment` marks one of a
    /// message's attachment rows, as opposed to its text row (#866).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_message_full(
        &self,
        conv_id: &str,
        sender: &str,
        timestamp: &str,
        body: &str,
        is_system: bool,
        status: Option<MessageStatus>,
        timestamp_ms: i64,
        sender_id: &str,
        quote_author: Option<&str>,
        quote_body: Option<&str>,
        quote_ts_ms: Option<i64>,
        expires_in_seconds: i64,
        expiration_start_ms: i64,
        entry_seq: i64,
        style_ranges: &[(usize, usize, StyleType)],
        is_attachment: bool,
    ) -> Result<Option<i64>> {
        let status_i32 = status.map(|s| s.to_i32()).unwrap_or(0);
        let styles = style_ranges_json(style_ranges);
        let changed = self.conn.execute(
            "INSERT INTO messages (conversation_id, sender, timestamp, body, is_system, status, timestamp_ms, sender_id, quote_author, quote_body, quote_ts_ms, expires_in_seconds, expiration_start_ms, entry_seq, style_ranges, is_attachment)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT (conversation_id, sender_id, timestamp_ms, entry_seq)
                 WHERE sender <> 'you' AND sender_id <> ''
                 DO NOTHING",
            params![conv_id, sender, timestamp, body, is_system as i32, status_i32, timestamp_ms, sender_id, quote_author, quote_body, quote_ts_ms, expires_in_seconds, expiration_start_ms, entry_seq, styles, is_attachment as i32],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(self.conn.last_insert_rowid()))
    }

    /// App-level duplicate check for outgoing rows, which live outside the
    /// dedup index because the #480 send-confirm dance rewrites their
    /// timestamp_ms (#640 U6). Matches the sync-transcript replay shape: an
    /// outgoing row in this conversation with this (server) timestamp and
    /// this `entry_seq` already exists. Its text doesn't matter, as the
    /// message may have been edited or deleted since (#915). Outgoing rows
    /// from before schema v16 are not numbered, so the body counts too.
    ///
    /// A message of ours that isn't sent has only the time it was written
    /// here, so it is never the one a transcript is about. That one was sent
    /// on another device, and comes with its own time (nobody gets
    /// transcripts of what they sent themselves).
    pub fn outgoing_message_exists(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        entry_seq: i64,
        body: &str,
    ) -> bool {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                &format!(
                    "SELECT 1 FROM messages
                      WHERE conversation_id = ?1 AND timestamp_ms = ?2
                        AND {OUTGOING_ROW_SQL} AND NOT {UNSENT_ROW_SQL}
                        AND (entry_seq = ?3 OR body = ?4)
                      LIMIT 1"
                ),
                params![conv_id, timestamp_ms, entry_seq, body],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    /// Update delivery status for an outgoing message by its ms epoch timestamp.
    /// One of ours that isn't sent is only meant if no other has that time
    /// (see `MessageStatus::is_unsent`).
    pub fn update_message_status(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        status: i32,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE messages SET status = ?3
                 WHERE conversation_id = ?1 AND timestamp_ms = ?2
                   AND {OUTGOING_ROW_SQL} AND status < ?3
                   AND NOT ({UNSENT_ROW_SQL} AND EXISTS (
                       SELECT 1 FROM messages
                       WHERE conversation_id = ?1 AND timestamp_ms = ?2
                         AND {OUTGOING_ROW_SQL} AND NOT {UNSENT_ROW_SQL}))"
            ),
            params![conv_id, timestamp_ms, status],
        )?;
        Ok(())
    }

    /// Our messages at `timestamp_ms` in the order they were written: the
    /// status and the rows of each. The first row of a message is number 0,
    /// and all of them have the same status.
    fn own_messages_at(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
    ) -> Result<Vec<(Option<MessageStatus>, Vec<i64>)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT rowid, status, entry_seq FROM messages
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {OUTGOING_ROW_SQL}
             ORDER BY rowid"
        ))?;
        let mut rows = stmt.query(params![conv_id, timestamp_ms])?;
        let mut messages: Vec<(Option<MessageStatus>, Vec<i64>)> = Vec::new();
        while let Some(row) = rows.next()? {
            let (rowid, entry_seq): (i64, i64) = (row.get(0)?, row.get(2)?);
            let status = MessageStatus::from_i32(row.get(1)?);
            // Rows of another message can be in between: a caption or a
            // missing file is stored later (#880, #915).
            let mut earlier = messages.iter_mut().rev();
            match earlier.find(|(of, _)| entry_seq > 0 && *of == status) {
                Some((_, rowids)) => rowids.push(rowid),
                None => messages.push((status, vec![rowid])),
            }
        }
        Ok(messages)
    }

    /// The rows of the message sent at `local_ts` that an outcome is for, as
    /// `Conversation::find_sent_idx` finds it. Others of ours can share the
    /// millisecond.
    fn sent_rows(&self, conv_id: &str, local_ts: i64) -> Result<Vec<i64>> {
        let messages = self.own_messages_at(conv_id, local_ts)?;
        let sent = messages
            .into_iter()
            .min_by_key(|(status, _)| outcome_rank(*status));
        Ok(sent.map(|(_, rows)| rows).unwrap_or_default())
    }

    /// The rows of the message of ours at `timestamp_ms` that isn't sent and
    /// has `later` more such after it, see `Conversation::unsent_after`.
    fn unsent_rows(&self, conv_id: &str, timestamp_ms: i64, later: usize) -> Result<Vec<i64>> {
        let messages = self.own_messages_at(conv_id, timestamp_ms)?;
        let mut unsent = messages
            .into_iter()
            .rev()
            .filter(|(status, _)| status.is_some_and(MessageStatus::is_unsent));
        Ok(unsent.nth(later).map(|(_, rows)| rows).unwrap_or_default())
    }

    /// Author fields of every message row at `timestamp_ms`:
    /// (sender, sender_id, is_outgoing), one entry per distinct author.
    /// Two group members can send in the same millisecond, so there may be
    /// several (#866). Used by the edit / remote-delete author check (#482)
    /// when the target message is outside the loaded page. Outgoing
    /// detection mirrors `DisplayMessage::is_outgoing`, and names are as
    /// `load_messages_page` has them.
    pub fn message_authors(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
    ) -> Result<Vec<(String, String, bool)>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT DISTINCT sender, sender_id, {OUTGOING_ROW_SQL} FROM messages
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND is_system = 0"
        ))?;
        let rows = stmt
            .query_map(params![conv_id, timestamp_ms], |row| {
                let (sender_id, is_ours): (String, bool) = (row.get(1)?, row.get(2)?);
                let sender = stored_sender(row.get(0)?, &sender_id, is_ours);
                Ok((sender, sender_id, is_ours))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Upgrade an outgoing message's status by timestamp alone, across all
    /// conversations, for a receipt whose target is not in the loaded message
    /// page (#484, #928): receipts carry no conversation id, and outgoing
    /// timestamps are server-assigned and unique in practice. `status > 0`
    /// restricts to outgoing rows; `status < ?2` keeps the write
    /// upgrade-only, so a stray collision cannot downgrade anything. Returns
    /// whether there is such a message.
    pub fn update_outgoing_status_any_conv(&self, timestamp_ms: i64, status: i32) -> Result<bool> {
        // Naming the conversations lets SQLite use the index on both columns.
        const TARGET: &str = "conversation_id IN (SELECT id FROM conversations)
             AND timestamp_ms = ?1 AND status > 0";
        let upgraded = self.conn.execute(
            &format!("UPDATE messages SET status = ?2 WHERE {TARGET} AND status < ?2"),
            params![timestamp_ms, status],
        )?;
        if upgraded > 0 {
            return Ok(true);
        }
        let exists = self.conn.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM messages WHERE {TARGET})"),
            params![timestamp_ms],
            |row| row.get(0),
        )?;
        Ok(exists)
    }

    /// Mark an outgoing message Failed. Needs its own method because
    /// `update_message_status` only allows upward transitions and Failed (1)
    /// sits below Sending (2), so a failure write through it was silently
    /// dropped (#486). A failure is only valid from the Sending state, so
    /// that is the guard here.
    pub fn mark_message_failed(&self, conv_id: &str, timestamp_ms: i64) -> Result<()> {
        for row in self.sent_rows(conv_id, timestamp_ms)? {
            self.conn.execute(
                "UPDATE messages SET status = ?2 WHERE rowid = ?1 AND status = ?3",
                params![
                    row,
                    MessageStatus::Failed.to_i32(),
                    MessageStatus::Sending.to_i32()
                ],
            )?;
        }
        Ok(())
    }

    /// Flip the failed message of ours at `timestamp_ms` that has `later`
    /// unsent ones after it (`Conversation::unsent_after`) back to Sending
    /// for a resend at `now_ms` (#812). A disappearing one starts its timer
    /// again (#972). The others of that time have failed too, as a resend
    /// waits for them. siggy may have ended before that was stored.
    pub fn mark_message_sending(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        later: usize,
        now_ms: i64,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE messages SET status = ?3
                 WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {UNSENT_ROW_SQL}"
            ),
            params![conv_id, timestamp_ms, MessageStatus::Failed.to_i32()],
        )?;
        for row in self.unsent_rows(conv_id, timestamp_ms, later)? {
            self.conn.execute(
                "UPDATE messages SET status = ?2,
                     expiration_start_ms = CASE WHEN expires_in_seconds > 0 THEN ?3 ELSE 0 END
                 WHERE rowid = ?1",
                params![row, MessageStatus::Sending.to_i32(), now_ms],
            )?;
        }
        Ok(())
    }

    /// Remember the file attached to a message of ours until it is sent
    /// (#812). The message was just written, so it is the last of its time.
    pub fn record_outgoing_attachment(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        path: &str,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "INSERT OR REPLACE INTO outgoing_attachments (message_rowid, path)
                 SELECT rowid, ?3 FROM messages
                 WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {OUTGOING_ROW_SQL}
                 ORDER BY rowid DESC LIMIT 1"
            ),
            params![conv_id, timestamp_ms, path],
        )?;
        Ok(())
    }

    /// The file recorded for the message of ours at `timestamp_ms` that isn't
    /// sent yet and has `later` more such after it, if any.
    pub fn outgoing_attachment_path(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        later: usize,
    ) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let rows = self.unsent_rows(conv_id, timestamp_ms, later)?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let path = self
            .conn
            .query_row(
                "SELECT path FROM outgoing_attachments WHERE message_rowid = ?1",
                params![row],
                |row| row.get(0),
            )
            .optional()?;
        Ok(path)
    }

    fn forget_outgoing_attachment(&self, conv_id: &str, timestamp_ms: i64) -> Result<()> {
        self.conn.execute(
            &format!(
                "DELETE FROM outgoing_attachments WHERE message_rowid IN (
                     SELECT rowid FROM messages
                     WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {OUTGOING_ROW_SQL})"
            ),
            params![conv_id, timestamp_ms],
        )?;
        Ok(())
    }

    /// Update timestamp_ms and status for an outgoing message when the server assigns
    /// a canonical timestamp (replacing the local one). Its file needs no
    /// record any more.
    pub fn update_message_timestamp_ms(
        &self,
        conv_id: &str,
        old_ts: i64,
        new_ts: i64,
        status: i32,
    ) -> Result<()> {
        let sent = chrono::DateTime::from_timestamp_millis(new_ts).map(|t| t.to_rfc3339());
        for row in self.sent_rows(conv_id, old_ts)? {
            self.conn.execute(
                "UPDATE messages SET timestamp_ms = ?2, status = ?3,
                                     timestamp = COALESCE(?4, timestamp)
                 WHERE rowid = ?1",
                params![row, new_ts, status, sent],
            )?;
            self.conn.execute(
                "DELETE FROM outgoing_attachments WHERE message_rowid = ?1",
                params![row],
            )?;
        }
        Ok(())
    }

    // --- Ringing calls ---

    pub fn save_ringing_call(&self, call: &RingingCall) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO ringing_calls (call_id, conversation_id, is_video, timestamp_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![call.call_id, call.conv_id, call.is_video, call.timestamp_ms],
        )?;
        Ok(())
    }

    pub fn delete_ringing_call(&self, call_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM ringing_calls WHERE call_id = ?1",
            params![call_id],
        )?;
        Ok(())
    }

    /// The calls that rang when siggy was closed, oldest first.
    pub fn load_ringing_calls(&self) -> Result<Vec<RingingCall>> {
        let mut stmt = self.conn.prepare(
            "SELECT call_id, conversation_id, is_video, timestamp_ms
             FROM ringing_calls ORDER BY timestamp_ms",
        )?;
        let calls = stmt
            .query_map([], |row| {
                Ok(RingingCall {
                    call_id: row.get(0)?,
                    conv_id: row.get(1)?,
                    is_video: row.get(2)?,
                    timestamp_ms: row.get(3)?,
                    since: std::time::Instant::now(),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(calls)
    }

    // --- Read markers ---

    pub fn save_read_marker(&self, conv_id: &str, last_rowid: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO read_markers (conversation_id, last_read_rowid)
             VALUES (?1, ?2)
             ON CONFLICT(conversation_id) DO UPDATE SET last_read_rowid = excluded.last_read_rowid",
            params![conv_id, last_rowid],
        )?;
        Ok(())
    }

    /// Mark a conversation read up to `timestamp_ms`, as another of our
    /// devices reported (#914). Returns whether the marker moved; it never
    /// moves back.
    ///
    /// The marker is a rowid, so it follows arrival order. An unread
    /// message newer than `timestamp_ms` that arrived first stops it: what
    /// was not read must not turn read, so a message stored after that one
    /// stays unread too until the newer one is read.
    pub fn advance_read_marker(&self, conv_id: &str, timestamp_ms: i64) -> Result<bool> {
        let Some(up_to) = self.max_rowid_up_to_timestamp(conv_id, timestamp_ms)? else {
            return Ok(false);
        };
        let current = self.read_marker(conv_id)?;
        // A message after `up_to` can't stop the marker. Leaving those out
        // here spares reading every unread message of the chat (#1020).
        let first_newer: Option<i64> = self.conn.query_row(
            &format!(
                "SELECT MIN(rowid) FROM messages
                 WHERE conversation_id = ?1 AND timestamp_ms > ?2 AND rowid > ?3 AND rowid <= ?4
                   AND {UNREAD_ROW_SQL} AND NOT {LATE_CAPTION_SQL}"
            ),
            params![conv_id, timestamp_ms, current, up_to],
            |row| row.get(0),
        )?;
        let marker = first_newer.map_or(up_to, |newer| newer - 1);
        if marker <= current {
            return Ok(false);
        }
        self.save_read_marker(conv_id, marker)?;
        Ok(true)
    }

    /// The incoming messages sent at `timestamp_ms`, in every conversation:
    /// `(conversation id, is group, sender_id)`, one per author and
    /// conversation. A read sync names no conversation, so this is how its
    /// message is found (#914).
    ///
    /// CROSS JOIN fixes the join order: one index lookup per conversation
    /// (idx_messages_conv_ts_ms) instead of a scan of every message.
    pub fn incoming_messages_at(&self, timestamp_ms: i64) -> Result<Vec<(String, bool, String)>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT DISTINCT c.id, c.is_group, m.sender_id
             FROM conversations c CROSS JOIN messages m
               ON m.conversation_id = c.id AND m.timestamp_ms = ?1
             WHERE {UNREAD_ROW_SQL}"
        ))?;
        let rows = stmt
            .query_map(params![timestamp_ms], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The last read rowid of a conversation; 0 when nothing was read.
    fn read_marker(&self, conv_id: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(
                    (SELECT last_read_rowid FROM read_markers WHERE conversation_id = ?1),
                    0
                 )",
            params![conv_id],
            |row| row.get(0),
        )?)
    }

    fn first_unread_rowid(&self, conv_id: &str) -> Result<Option<i64>> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT MIN(rowid) FROM messages
                 WHERE conversation_id = ?1 AND rowid > ?2
                   AND {UNREAD_ROW_SQL} AND NOT {LATE_CAPTION_SQL}"
            ),
            params![conv_id, self.read_marker(conv_id)?],
            |row| row.get(0),
        )?)
    }

    pub fn last_message_rowid(&self, conv_id: &str) -> Result<Option<i64>> {
        let result = self.conn.query_row(
            "SELECT MAX(rowid) FROM messages WHERE conversation_id = ?1",
            params![conv_id],
            |row| row.get::<_, Option<i64>>(0),
        )?;
        Ok(result)
    }

    pub fn unread_count(&self, conv_id: &str) -> Result<usize> {
        let last_read = self.read_marker(conv_id)?;

        // Messages, not rows: text and files count once, as they do when
        // they arrive (#931). The oldest rows have no time to tell them by.
        // Incoming only: your own sent messages are never "unread".
        // Without this, sending N messages and restarting showed an unread
        // badge of N with the divider above your own messages (#484).
        let count: i64 = self.conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM (
                    SELECT DISTINCT timestamp_ms, sender_id, sender,
                           CASE timestamp_ms WHEN 0 THEN rowid END
                    FROM messages
                    WHERE conversation_id = ?1 AND rowid > ?2 AND {UNREAD_ROW_SQL}
                      AND NOT {LATE_CAPTION_SQL})"
            ),
            params![conv_id, last_read],
            |row| row.get(0),
        )?;

        Ok(count as usize)
    }

    // --- Reactions ---

    pub fn upsert_reaction(
        &self,
        conv_id: &str,
        target_ts_ms: i64,
        target_author: &str,
        sender: &str,
        emoji: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO reactions (conversation_id, target_ts_ms, target_author, sender, emoji)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(conversation_id, target_ts_ms, target_author, sender)
             DO UPDATE SET emoji = excluded.emoji",
            params![conv_id, target_ts_ms, target_author, sender, emoji],
        )?;
        Ok(())
    }

    pub fn remove_reaction(
        &self,
        conv_id: &str,
        target_ts_ms: i64,
        target_author: &str,
        sender: &str,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM reactions
             WHERE conversation_id = ?1 AND target_ts_ms = ?2
               AND target_author = ?3 AND sender = ?4",
            params![conv_id, target_ts_ms, target_author, sender],
        )?;
        Ok(())
    }

    /// Put the stored reactions to `messages`, which are in order, on them.
    /// The senders are still named by their ids.
    pub fn attach_reactions(&self, conv_id: &str, messages: &mut [DisplayMessage]) {
        let mut ts_to_idx: HashMap<i64, Vec<usize>> = HashMap::new();
        for (i, m) in messages.iter().enumerate() {
            ts_to_idx.entry(m.timestamp_ms).or_default().push(i);
        }
        let page_range = messages
            .first()
            .map(|f| (f.timestamp_ms, messages[messages.len() - 1].timestamp_ms));
        if let Some((min_ts, max_ts)) = page_range
            && let Ok(reactions) = self.load_reactions_in_range(conv_id, min_ts, max_ts)
        {
            for (target_ts, target_author, emoji, sender) in reactions {
                let idx = ts_to_idx.get(&target_ts).and_then(|idxs| {
                    // The message's last row, as for a new reaction.
                    idxs.iter()
                        .rev()
                        // The author's wire id first (#854); the display
                        // name covers rows without one.
                        .find(|&&i| messages[i].sender_id == target_author)
                        .or_else(|| {
                            idxs.iter().rev().find(|&&i| {
                                let m = &messages[i];
                                (m.sender_id.is_empty() && m.sender == target_author)
                                    || m.is_outgoing()
                            })
                        })
                        .or_else(|| idxs.last())
                        .copied()
                });
                // Older versions left those of a deleted message (#942).
                let target = idx.and_then(|i| messages.get_mut(i));
                if let Some(msg) = target.filter(|msg| !msg.is_deleted) {
                    let theirs = |r: &&mut Reaction| r.sender_id == sender;
                    if let Some(existing) = msg.reactions.iter_mut().find(theirs) {
                        existing.emoji = emoji;
                    } else {
                        // Named by `resolve_stored_names` once names are known.
                        msg.reactions.push(Reaction {
                            emoji,
                            sender: sender.clone(),
                            sender_id: sender,
                        });
                    }
                }
            }
        }
    }

    /// Load reactions targeting messages within a timestamp range. Used by
    /// the paged message loader so each page reads only its own reactions
    /// instead of the conversation's full reactions table (#488); the range
    /// query is served by idx_reactions_target.
    pub fn load_reactions_in_range(
        &self,
        conv_id: &str,
        min_ts: i64,
        max_ts: i64,
    ) -> Result<Vec<(i64, String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT target_ts_ms, target_author, emoji, sender FROM reactions
             WHERE conversation_id = ?1 AND target_ts_ms BETWEEN ?2 AND ?3",
        )?;
        let rows: Vec<(i64, String, String, String)> = stmt
            .query_map(params![conv_id, min_ts, max_ts], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Load all reactions for a conversation.
    /// Returns (target_ts_ms, target_author, emoji, sender) tuples.
    ///
    /// Test-only: production paging uses `load_reactions_in_range` (#488), so
    /// the unbounded variant now exists purely as a convenience for tests that
    /// assert reaction storage across a whole conversation.
    #[cfg(test)]
    pub fn load_reactions(&self, conv_id: &str) -> Result<Vec<(i64, String, String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT target_ts_ms, target_author, emoji, sender FROM reactions
             WHERE conversation_id = ?1",
        )?;
        let rows: Vec<(i64, String, String, String)> = stmt
            .query_map(params![conv_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Run `UPDATE messages SET {set}` on the rows of `author`'s message at
    /// `(conv_id, timestamp_ms)`, as [`RowAuthor::owns`] selects them (#866).
    /// `set` binds `values` from `?3` on.
    fn update_message_rows(
        &self,
        set: &str,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        text_only: bool,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<()> {
        let sql = format!(
            "UPDATE messages SET {set}
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {}",
            author.where_sql(text_only, 3 + values.len())
        );
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&conv_id, &timestamp_ms];
        args.extend_from_slice(values);
        args.extend(author.ids().iter().map(|id| id as &dyn rusqlite::ToSql));
        self.conn.execute(&sql, args.as_slice())?;
        Ok(())
    }

    /// Replace the body of `author`'s message at `timestamp_ms` and mark it
    /// edited. Only the message's text row changes: its attachment rows,
    /// and another sender's message in the same millisecond, keep theirs
    /// (#866). `style_ranges` (byte offsets into `body`) replace the stored
    /// ones; empty clears them, so old ranges are never applied to a new
    /// body (#852). `raw` is the new body's raw text and mentions, as
    /// [`Self::upsert_message_mentions`] stores them; `None` (an edit
    /// without mentions) clears them, so a later mention rebuild re-resolves
    /// the edit and never the text it replaced (#867).
    pub fn update_message_body(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        body: &str,
        style_ranges: &[(usize, usize, StyleType)],
        raw: Option<(&str, &[Mention])>,
    ) -> Result<()> {
        self.set_message_body(conv_id, timestamp_ms, author, body, style_ranges, raw, true)
    }

    /// The same, saying whether the message counts as edited then: undoing a
    /// failed edit may take that back (#856).
    #[allow(clippy::too_many_arguments)]
    pub fn set_message_body(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        body: &str,
        style_ranges: &[(usize, usize, StyleType)],
        raw: Option<(&str, &[Mention])>,
        is_edited: bool,
    ) -> Result<()> {
        let (body_raw, mentions_json) = match raw {
            Some((body_raw, mentions)) => (Some(body_raw), Some(serde_json::to_string(mentions)?)),
            None => (None, None),
        };
        self.update_message_rows(
            "body = ?3, style_ranges = ?4, body_raw = ?5, mentions_json = ?6, is_edited = ?7",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[
                &body,
                &style_ranges_json(style_ranges),
                &body_raw,
                &mentions_json,
                &is_edited,
            ],
        )
    }

    /// Store the body a mention re-resolution produced (#283) for the text
    /// row of `author`'s message. Unlike [`Self::update_message_body`] this
    /// is not an edit, so `is_edited` is left alone (#866).
    pub fn update_mention_body(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        body: &str,
        style_ranges: &[(usize, usize, StyleType)],
    ) -> Result<()> {
        self.update_message_rows(
            "body = ?3, style_ranges = ?4",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[&body, &style_ranges_json(style_ranges)],
        )
    }

    // --- Revisions (#915) ---

    /// Which message a wire timestamp names. Everything aimed at a message
    /// (an edit, delete, receipt, reaction, quote, pin, vote or read) may
    /// name the message itself or any of its edits. Returns the message's
    /// own timestamp, its identity here; that is `timestamp_ms` itself
    /// unless it is a known edit's.
    ///
    /// `conv_id` and `author` narrow the search as far as the caller knows
    /// them. A timestamp that could be two messages' edits names neither.
    pub fn original_timestamp(
        &self,
        conv_id: Option<&str>,
        timestamp_ms: i64,
        author: Option<&RowAuthor>,
    ) -> Result<i64> {
        let by_author = author.map_or("is_system = 0".to_string(), |a| a.where_sql(false, 3));
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&timestamp_ms, &conv_id];
        let ids = author.map_or(&[][..], RowAuthor::ids);
        args.extend(ids.iter().map(|id| id as &dyn rusqlite::ToSql));
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT DISTINCT m.conversation_id, m.timestamp_ms
             FROM message_revisions r JOIN messages m ON m.rowid = r.message_rowid
             WHERE r.revision_ts_ms = ?1 AND (?2 IS NULL OR m.conversation_id = ?2)
               AND {by_author}
             LIMIT 2"
        ))?;
        let named = stmt
            .query_map(args.as_slice(), |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<(String, i64)>, _>>()?;
        let [(conv, original)] = named.as_slice() else {
            return Ok(timestamp_ms);
        };
        // A message sent at that very time is the better match.
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM messages
                            WHERE timestamp_ms = ?1 AND conversation_id = ?2 AND {by_author})"
        ))?;
        args[1] = conv;
        let exact: bool = stmt.query_row(args.as_slice(), |row| row.get(0))?;
        Ok(if exact { timestamp_ms } else { *original })
    }

    /// The timestamp of the latest revision of `author`'s message at
    /// `timestamp_ms`: what other clients expect to be named. The message's
    /// own when it has no known edit.
    pub fn latest_timestamp(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
    ) -> Result<i64> {
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&conv_id, &timestamp_ms];
        args.extend(author.ids().iter().map(|id| id as &dyn rusqlite::ToSql));
        let latest: Option<i64> = self.conn.query_row(
            &format!(
                "SELECT MAX(r.revision_ts_ms)
                 FROM messages m JOIN message_revisions r ON r.message_rowid = m.rowid
                 WHERE m.conversation_id = ?1 AND m.timestamp_ms = ?2 AND {}",
                author.where_sql(false, 3)
            ),
            args.as_slice(),
            |row| row.get(0),
        )?;
        Ok(latest.unwrap_or(timestamp_ms))
    }

    /// The row that keeps the revisions of `author`'s message at
    /// `timestamp_ms`: its text row, or an attachment row if it has none.
    pub fn revised_row(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
    ) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&conv_id, &timestamp_ms];
        args.extend(author.ids().iter().map(|id| id as &dyn rusqlite::ToSql));
        let row = self
            .conn
            .query_row(
                &format!(
                    "SELECT rowid FROM messages
                     WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {}
                     ORDER BY is_attachment, rowid LIMIT 1",
                    author.where_sql(false, 3)
                ),
                args.as_slice(),
                |row| row.get(0),
            )
            .optional()?;
        Ok(row)
    }

    /// The row an edit is about to change, from [`Self::revised_row`].
    pub fn edited_row(&self, message_rowid: i64) -> Result<EditedRow> {
        Ok(self.conn.query_row(
            "SELECT m.body, m.is_attachment, EXISTS (
                SELECT 1 FROM messages a
                WHERE a.conversation_id = m.conversation_id AND a.timestamp_ms = m.timestamp_ms
                  AND a.sender_id = m.sender_id AND a.is_attachment = 1)
             FROM messages m WHERE m.rowid = ?1",
            params![message_rowid],
            |row| {
                Ok(EditedRow {
                    body: row.get(0)?,
                    is_attachment: row.get(1)?,
                    has_attachment: row.get(2)?,
                })
            },
        )?)
    }

    /// Give the message with the attachment row `message_rowid` a text row,
    /// still empty, and return it (#880). It is part of a message that is
    /// there already, so it is never unread by itself ([`LATE_CAPTION_SQL`]).
    pub fn insert_caption_row(&self, message_rowid: i64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO messages (conversation_id, sender, timestamp, body, is_system, status,
                 timestamp_ms, sender_id, expires_in_seconds, expiration_start_ms, pinned,
                 pinned_until_ms, is_attachment, entry_seq)
             SELECT conversation_id, sender, timestamp, '', 0, status,
                 timestamp_ms, sender_id, expires_in_seconds, expiration_start_ms, pinned,
                 pinned_until_ms, 0,
                 (SELECT MAX(entry_seq) + 1 FROM messages a
                  WHERE a.conversation_id = m.conversation_id AND a.timestamp_ms = m.timestamp_ms
                    AND a.sender_id = m.sender_id)
             FROM messages m WHERE rowid = ?1",
            params![message_rowid],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Whether an edit sent at `timestamp_ms` is newer than every edit the
    /// message already has. Nothing is news to a deleted message.
    pub fn is_newest_revision(&self, message_rowid: i64, timestamp_ms: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT is_deleted = 0 AND NOT EXISTS (
                SELECT 1 FROM message_revisions
                WHERE message_rowid = ?1 AND revision_ts_ms >= ?2)
             FROM messages WHERE rowid = ?1",
            params![message_rowid, timestamp_ms],
            |row| row.get(0),
        )?)
    }

    /// Remember that the message was edited at `timestamp_ms`. Does nothing
    /// if it is known, or the message is gone.
    pub fn record_revision(&self, message_rowid: i64, timestamp_ms: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO message_revisions (message_rowid, revision_ts_ms)
             SELECT rowid, ?2 FROM messages WHERE rowid = ?1",
            params![message_rowid, timestamp_ms],
        )?;
        Ok(())
    }

    /// Mark `author`'s message at `timestamp_ms` as deleted (locally or by
    /// its sender). Every row of that message (text body + one per
    /// attachment) loses its body, link preview, text styles and raw
    /// mention data, so no file reference survives (#787), no range
    /// outlives the text it styled (#852), and no mention rebuild can
    /// restore the text. Its reactions go too (#942). Another sender's message in the same millisecond
    /// is left alone (#866).
    pub fn mark_message_deleted(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
    ) -> Result<()> {
        if *author == RowAuthor::Me {
            self.forget_outgoing_attachment(conv_id, timestamp_ms)?;
        }
        self.update_message_rows(
            "is_deleted = 1, body = '[deleted]', link_preview = NULL, style_ranges = NULL,
             body_raw = NULL, mentions_json = NULL",
            conv_id,
            timestamp_ms,
            author,
            false,
            &[],
        )?;
        // Its rows stay, so the foreign key doesn't do this.
        self.conn.execute(
            "DELETE FROM missing_files WHERE message_rowid IN
                 (SELECT rowid FROM messages
                  WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND is_deleted = 1)",
            params![conv_id, timestamp_ms],
        )?;
        // Reactions name the author by whatever id they came with. That only
        // matters if someone else has a message in the same millisecond.
        let ids = author.ids();
        let named = vec!["?"; ids.len()].join(", ");
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&conv_id, &timestamp_ms];
        args.extend(ids.iter().map(|id| id as &dyn rusqlite::ToSql));
        self.conn.execute(
            &format!(
                "DELETE FROM reactions
                 WHERE conversation_id = ?1 AND target_ts_ms = ?2
                   AND (target_author IN ({named})
                        OR NOT EXISTS (SELECT 1 FROM messages
                                       WHERE conversation_id = ?1 AND timestamp_ms = ?2
                                         AND is_deleted = 0 AND is_system = 0))"
            ),
            args.as_slice(),
        )?;
        Ok(())
    }

    /// Record files siggy copied into the download dir for the message at
    /// `(conv_id, timestamp_ms)` (#787). The first owner of a path wins.
    pub fn record_attachment_files(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        paths: &[String],
    ) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "INSERT OR IGNORE INTO attachment_files (path, conversation_id, timestamp_ms)
             VALUES (?1, ?2, ?3)",
        )?;
        for path in paths {
            stmt.execute(params![path, conv_id, timestamp_ms])?;
        }
        Ok(())
    }

    /// Remove and return the provenance rows of the message at
    /// `(conv_id, timestamp_ms)`, but only once no live row of that message
    /// remains (expired rows are gone, remotely deleted ones are marked).
    /// The returned paths are the cleanup candidates (#787).
    pub fn take_attachment_files(&self, conv_id: &str, timestamp_ms: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "DELETE FROM attachment_files
             WHERE conversation_id = ?1 AND timestamp_ms = ?2
               AND NOT EXISTS (SELECT 1 FROM messages
                               WHERE conversation_id = ?1 AND timestamp_ms = ?2
                                 AND is_deleted = 0)
             RETURNING path",
        )?;
        let paths = stmt
            .query_map(params![conv_id, timestamp_ms], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(paths)
    }

    // --- Files that aren't here yet (#1058) ---

    /// Remember that the file of the row just stored as entry `entry_seq` of
    /// `sender_id`'s message is missing.
    pub fn record_missing_file(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        sender_id: &str,
        entry_seq: i64,
        file: &FileRef,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO missing_files
                 (message_rowid, sender_aci, timestamp_ms, position)
             SELECT MAX(rowid), ?5, ?6, ?7 FROM messages
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND sender_id = ?3
               AND entry_seq = ?4 AND is_attachment = 1
             HAVING MAX(rowid) IS NOT NULL",
            params![
                conv_id,
                timestamp_ms,
                sender_id,
                entry_seq,
                file.sender,
                file.timestamp_ms,
                file.position as i64
            ],
        )?;
        Ok(())
    }

    /// The next missing file to fetch, if one is due: the newest first. This
    /// counts as an attempt, so the same file isn't due again right away,
    /// however the attempt ends.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    pub fn next_missing_file(&self, now_ms: i64) -> Result<Option<MissingFile>> {
        use rusqlite::OptionalExtension;
        let due = self.conn.query_row(
            "SELECT message_rowid, sender_aci, timestamp_ms, position, attempts
             FROM missing_files WHERE next_try_ms <= ?1
               AND NOT EXISTS (SELECT 1 FROM messages WHERE rowid = message_rowid
                   AND expires_in_seconds > 0 AND expiration_start_ms > 0
                   AND expiration_start_ms + expires_in_seconds * 1000 < ?1)
             ORDER BY next_try_ms, message_rowid DESC LIMIT 1",
            params![now_ms],
            |row| {
                let file = FileRef {
                    sender: row.get(1)?,
                    timestamp_ms: row.get(2)?,
                    position: row.get::<_, i64>(3)? as usize,
                };
                let message_rowid = row.get(0)?;
                let missing = MissingFile {
                    message_rowid,
                    file,
                };
                Ok((missing, row.get::<_, u32>(4)?.saturating_add(1)))
            },
        );
        let Some((missing, attempts)) = due.optional()? else {
            return Ok(None);
        };
        self.conn.execute(
            "UPDATE missing_files SET attempts = ?2, next_try_ms = ?3 WHERE message_rowid = ?1",
            params![
                missing.message_rowid,
                attempts,
                now_ms.saturating_add(file_pause_ms(attempts))
            ],
        )?;
        Ok(Some(missing))
    }

    /// Every missing file is due now: siggy has just connected.
    #[cfg_attr(not(feature = "native-backend"), allow(dead_code))]
    pub fn retry_missing_files(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE missing_files SET next_try_ms = 0 WHERE next_try_ms > 0",
            [],
        )?;
        Ok(())
    }

    /// The body of the row that waits for `missing`. `None` if it doesn't any
    /// more, because the message is gone.
    pub fn missing_file_body(&self, missing: &MissingFile) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let body = self.conn.query_row(
            "SELECT body FROM messages JOIN missing_files f ON f.message_rowid = messages.rowid
             WHERE messages.rowid = ?1 AND f.sender_aci = ?2 AND f.timestamp_ms = ?3
               AND f.position = ?4",
            params![
                missing.message_rowid,
                missing.file.sender,
                missing.file.timestamp_ms,
                missing.file.position as i64
            ],
            |row| row.get(0),
        );
        Ok(body.optional()?)
    }

    /// Stop waiting for the file of the row `message_rowid`, which now says
    /// `body`. `created` is the file if siggy wrote it, to be deleted with the
    /// message (#787). All of it happens or none.
    pub fn end_missing_file(
        &self,
        message_rowid: i64,
        body: &str,
        created: Option<&str>,
    ) -> Result<FileRow> {
        self.all_or_nothing(|| {
            self.conn.execute(
                "UPDATE messages SET body = ?2 WHERE rowid = ?1",
                params![message_rowid, body],
            )?;
            let row = self.conn.query_row(
                "SELECT conversation_id, timestamp_ms, sender_id,
                        (SELECT COUNT(*) FROM messages later
                         WHERE later.conversation_id = messages.conversation_id
                           AND later.timestamp_ms = messages.timestamp_ms
                           AND later.sender_id = messages.sender_id
                           AND later.is_attachment = 1 AND later.rowid > messages.rowid)
                 FROM messages WHERE rowid = ?1",
                params![message_rowid],
                |row| {
                    Ok(FileRow {
                        conv_id: row.get(0)?,
                        timestamp_ms: row.get(1)?,
                        sender_id: row.get(2)?,
                        later: row.get::<_, i64>(3)? as usize,
                    })
                },
            )?;
            if let Some(path) = created {
                self.record_attachment_files(&row.conv_id, row.timestamp_ms, &[path.to_string()])?;
            }
            self.conn.execute(
                "DELETE FROM missing_files WHERE message_rowid = ?1",
                params![message_rowid],
            )?;
            Ok(row)
        })
    }

    /// Test helper: make a message's disappearing timer long expired, so
    /// expiry tests need no real waiting.
    #[cfg(test)]
    pub fn backdate_expiration(&self, conv_id: &str, timestamp_ms: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE messages SET expiration_start_ms = 1
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND expires_in_seconds > 0",
            params![conv_id, timestamp_ms],
        )?;
        Ok(())
    }

    /// Test helper: the `(conversation_id, timestamp_ms)` owning `path`.
    #[cfg(test)]
    pub fn attachment_file_owner(&self, path: &str) -> Option<(String, i64)> {
        use rusqlite::OptionalExtension;
        self.conn
            .query_row(
                "SELECT conversation_id, timestamp_ms FROM attachment_files WHERE path = ?1",
                params![path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// `(body, link_preview)` of every surviving row that may reference a
    /// local file: the reference set the attachment cleanup checks before
    /// deleting anything (#787).
    pub fn attachment_reference_rows(&self) -> Result<Vec<(String, Option<String>)>> {
        let mut stmt = self.conn.prepare(
            "SELECT body, link_preview FROM messages
             WHERE is_deleted = 0
               AND (instr(body, 'file://') > 0 OR link_preview IS NOT NULL)",
        )?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// `(body, link_preview)` of rows that may reference a local file and
    /// match `filter` (a WHERE fragment over `?1`/`?2`). Feeds the thumbnail
    /// eviction for messages that expire or are deleted (#788).
    fn file_ref_rows(
        &self,
        filter: &str,
        args: impl rusqlite::Params,
    ) -> Result<Vec<(String, Option<String>)>> {
        let sql = format!(
            "SELECT body, link_preview FROM messages
             WHERE ({filter})
               AND (instr(body, 'file://') > 0 OR link_preview IS NOT NULL)"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(args, |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// [`Self::file_ref_rows`] of every row that has expired by `now_ms`:
    /// the rows [`Self::delete_expired_messages`] is about to delete.
    pub fn expired_file_ref_rows(&self, now_ms: i64) -> Result<Vec<(String, Option<String>)>> {
        self.file_ref_rows(
            "expires_in_seconds > 0 AND expiration_start_ms > 0
             AND (expiration_start_ms + expires_in_seconds * 1000) < ?1",
            params![now_ms],
        )
    }

    /// [`Self::file_ref_rows`] of one message (all its rows).
    pub fn message_file_ref_rows(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
    ) -> Result<Vec<(String, Option<String>)>> {
        self.file_ref_rows(
            "conversation_id = ?1 AND timestamp_ms = ?2",
            params![conv_id, timestamp_ms],
        )
    }

    /// [`Self::file_ref_rows`] of a whole conversation.
    pub fn conversation_file_ref_rows(
        &self,
        conv_id: &str,
    ) -> Result<Vec<(String, Option<String>)>> {
        self.file_ref_rows("conversation_id = ?1", params![conv_id])
    }

    // --- Image thumbnail cache index (#788) ---

    /// Record that the thumbnail `key` (of the original `src_path`, `bytes`
    /// on disk) was just written or used.
    pub fn thumb_touch(&self, key: &str, src_path: &str, bytes: u64, now_ms: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO image_thumbs (key, src_path, bytes, last_used_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET
                 src_path = excluded.src_path,
                 bytes = excluded.bytes,
                 last_used_ms = excluded.last_used_ms",
            params![key, thumb_src_key(src_path), bytes as i64, now_ms],
        )?;
        Ok(())
    }

    /// Sum of `bytes` over every indexed thumbnail.
    pub fn thumb_total_bytes(&self) -> Result<u64> {
        let total: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(bytes), 0) FROM image_thumbs",
            [],
            |row| row.get(0),
        )?;
        Ok(total.max(0) as u64)
    }

    /// Every index row, least recently used first (ties by key, so the
    /// order is deterministic).
    pub fn thumb_rows_lru(&self) -> Result<Vec<ThumbRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT key, src_path, bytes, last_used_ms FROM image_thumbs
             ORDER BY last_used_ms ASC, key ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ThumbRow {
                    key: row.get(0)?,
                    src_path: row.get(1)?,
                    bytes: row.get::<_, i64>(2)?.max(0) as u64,
                    last_used_ms: row.get(3)?,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Delete the index rows of `keys`.
    pub fn thumb_delete(&self, keys: &[String]) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("DELETE FROM image_thumbs WHERE key = ?1")?;
        for key in keys {
            stmt.execute(params![key])?;
        }
        Ok(())
    }

    /// Delete the index rows of `keys` not used since `snapshot_ms`: the
    /// startup sweep's verdicts, which a render since the snapshot may have
    /// made stale (#788).
    pub fn thumb_delete_unused_since(&self, keys: &[String], snapshot_ms: i64) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("DELETE FROM image_thumbs WHERE key = ?1 AND last_used_ms <= ?2")?;
        for key in keys {
            stmt.execute(params![key, snapshot_ms])?;
        }
        Ok(())
    }

    /// Remove and return the keys of every thumbnail of the originals in
    /// `src_paths` (exact match after [`thumb_src_key`] normalisation).
    pub fn thumb_take_by_src(&self, src_paths: &[String]) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("DELETE FROM image_thumbs WHERE src_path = ?1 RETURNING key")?;
        let mut keys = Vec::new();
        for src in src_paths {
            let taken = stmt
                .query_map(params![thumb_src_key(src)], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            keys.extend(taken);
        }
        Ok(keys)
    }

    /// Delete every index row; returns how many bytes they accounted for.
    pub fn thumb_clear(&self) -> Result<u64> {
        let total = self.thumb_total_bytes()?;
        self.conn.execute("DELETE FROM image_thumbs", [])?;
        Ok(total)
    }

    /// Pin or unpin `author`'s message, all its rows.
    pub fn set_message_pinned(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        change: PinChange,
    ) -> Result<()> {
        let (set, until) = match change {
            PinChange::Pin { until_ms } => ("pinned = 1, pinned_until_ms = ?3", until_ms),
            PinChange::PinAgain => ("pinned = 1", None),
            PinChange::Unpin => ("pinned = 0", None),
        };
        let until = until.unwrap_or(0);
        let values: &[&dyn rusqlite::ToSql] = match change {
            PinChange::Pin { .. } => &[&until],
            _ => &[],
        };
        self.update_message_rows(set, conv_id, timestamp_ms, author, false, values)
    }

    /// End the pins whose time is up. Returns the messages, by conversation
    /// id, timestamp and author.
    pub fn end_expired_pins(&self, now_ms: i64) -> Result<Vec<(String, i64, RowAuthor)>> {
        let mut stmt = self.conn.prepare(&format!(
            "UPDATE messages SET pinned = 0
             WHERE pinned = 1 AND pinned_until_ms > 0 AND pinned_until_ms <= ?1
             RETURNING conversation_id, timestamp_ms, sender_id, {OUTGOING_ROW_SQL}"
        ))?;
        let ended = stmt
            .query_map(params![now_ms], |row| {
                let author = match row.get(3)? {
                    true => RowAuthor::Me,
                    false => RowAuthor::Ids(vec![row.get(2)?]),
                };
                Ok((row.get(0)?, row.get(1)?, author))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(ended)
    }

    // --- Search ---

    /// Search messages in a specific conversation using case-insensitive LIKE.
    /// Returns (sender, body, timestamp_ms, conversation_id, conversation_name, author) tuples,
    /// most recent first, limited to `limit` results.
    pub fn search_messages(
        &self,
        conv_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchRow>> {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SEARCH_COLUMNS}, {OUTGOING_ROW_SQL}
             FROM messages m
             JOIN conversations c ON c.id = m.conversation_id
             WHERE m.conversation_id = ?1
               AND m.body LIKE ?2 ESCAPE '\\' COLLATE NOCASE
               AND m.is_system = 0
               AND m.is_deleted = 0
             ORDER BY m.timestamp_ms DESC
             LIMIT ?3"
        ))?;
        let rows = stmt
            .query_map(params![conv_id, pattern, limit as i64], search_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Search messages across all conversations using case-insensitive LIKE.
    /// Returns (sender, body, timestamp_ms, conversation_id, conversation_name, author) tuples,
    /// most recent first, limited to `limit` results.
    pub fn search_all_messages(&self, query: &str, limit: usize) -> Result<Vec<SearchRow>> {
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SEARCH_COLUMNS}, {OUTGOING_ROW_SQL}
             FROM messages m
             JOIN conversations c ON c.id = m.conversation_id
             WHERE m.body LIKE ?1 ESCAPE '\\' COLLATE NOCASE
               AND m.is_system = 0
               AND m.is_deleted = 0
             ORDER BY m.timestamp_ms DESC
             LIMIT ?2"
        ))?;
        let rows = stmt
            .query_map(params![pattern, limit as i64], search_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Find the max rowid for messages up to (and including) a given timestamp.
    /// Uses the idx_messages_conv_ts_ms index for efficient lookup.
    pub fn max_rowid_up_to_timestamp(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
    ) -> Result<Option<i64>> {
        let result = self.conn.query_row(
            "SELECT MAX(rowid) FROM messages WHERE conversation_id = ?1 AND timestamp_ms <= ?2",
            params![conv_id, timestamp_ms],
            |row| row.get::<_, Option<i64>>(0),
        )?;
        Ok(result)
    }

    // --- Muted conversations ---

    /// Persist a mute state. `None` unmutes the conversation.
    pub fn set_mute(&self, conv_id: &str, state: Option<MuteState>) -> Result<()> {
        let (muted, expires_str) = match state {
            None => (0, None),
            Some(MuteState::Permanent) => (1, None),
            Some(MuteState::Until(t)) => (1, Some(t.to_rfc3339())),
        };
        self.conn.execute(
            "UPDATE conversations SET muted = ?2, mute_expires_at = ?3 WHERE id = ?1",
            params![conv_id, muted, expires_str],
        )?;
        Ok(())
    }

    pub fn load_mutes(&self) -> Result<HashMap<String, MuteState>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, mute_expires_at FROM conversations WHERE muted = 1")?;
        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let expires: Option<String> = row.get(1)?;
                Ok((id, expires))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut map = HashMap::new();
        for (id, expires_str) in rows {
            let state = match expires_str.and_then(|s| DateTime::parse_from_rfc3339(&s).ok()) {
                Some(dt) => MuteState::Until(dt.with_timezone(&Utc)),
                None => MuteState::Permanent,
            };
            map.insert(id, state);
        }
        Ok(map)
    }

    /// Clear mutes whose expiry has passed. Returns the conversation IDs that were unmuted.
    pub fn clear_expired_mutes(&self, now: DateTime<Utc>) -> Result<Vec<String>> {
        let now_str = now.to_rfc3339();
        let mut stmt = self.conn.prepare(
            "UPDATE conversations SET muted = 0, mute_expires_at = NULL
             WHERE muted = 1 AND mute_expires_at IS NOT NULL AND mute_expires_at <= ?1
             RETURNING id",
        )?;
        let ids = stmt
            .query_map(params![now_str], |row| row.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(ids)
    }

    // --- Blocked conversations ---

    /// Set or clear the archived flag on a conversation.
    pub fn set_archived(&self, conv_id: &str, archived: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET archived = ?2 WHERE id = ?1",
            params![conv_id, archived as i32],
        )?;
        Ok(())
    }

    /// Move the read marker back so exactly the newest incoming message counts
    /// as unread again (#611). Returns false (and changes nothing) when the
    /// conversation has no incoming messages to mark.
    pub fn mark_unread(&self, conv_id: &str) -> Result<bool> {
        let last_incoming: Option<i64> = self.conn.query_row(
            &format!(
                "SELECT MAX(rowid) FROM messages
                 WHERE conversation_id = ?1 AND {UNREAD_ROW_SQL} AND NOT {LATE_CAPTION_SQL}"
            ),
            params![conv_id],
            |row| row.get(0),
        )?;
        let Some(last) = last_incoming else {
            return Ok(false);
        };
        let prev: Option<i64> = self.conn.query_row(
            &format!(
                "SELECT MAX(rowid) FROM messages
                 WHERE conversation_id = ?1 AND {UNREAD_ROW_SQL} AND rowid < ?2
                   AND NOT {LATE_CAPTION_SQL}"
            ),
            params![conv_id, last],
            |row| row.get(0),
        )?;
        self.save_read_marker(conv_id, prev.unwrap_or(0))?;
        Ok(true)
    }

    pub fn set_blocked(&self, conv_id: &str, blocked: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET blocked = ?2 WHERE id = ?1",
            params![conv_id, blocked as i32],
        )?;
        Ok(())
    }

    pub fn load_blocked(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM conversations WHERE blocked = 1")?;
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(ids.into_iter().collect())
    }

    // --- Disappearing messages ---

    pub fn update_expiration_timer(&self, conv_id: &str, seconds: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE conversations SET expiration_timer = ?2 WHERE id = ?1",
            params![conv_id, seconds],
        )?;
        Ok(())
    }

    /// Our messages sent from `since_ms` on with the timer `old` have the
    /// timer `new`, counted from when they were sent.
    pub fn change_sent_timer(
        &self,
        conv_id: &str,
        since_ms: i64,
        old: i64,
        new: i64,
    ) -> Result<()> {
        self.conn.execute(
            &format!(
                "UPDATE messages SET expires_in_seconds = ?4,
                     expiration_start_ms = CASE WHEN ?4 > 0 THEN timestamp_ms ELSE 0 END
                 WHERE conversation_id = ?1 AND timestamp_ms >= ?2 AND is_system = 0
                     AND expires_in_seconds = ?3 AND {OUTGOING_ROW_SQL}"
            ),
            params![conv_id, since_ms, old, new],
        )?;
        Ok(())
    }

    /// Delete every expired disappearing-message row. Returns the distinct
    /// `(conversation_id, timestamp_ms)` of the deleted messages, so their
    /// provenance rows can be looked up afterwards (#787).
    pub fn delete_expired_messages(&self, now_ms: i64) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare(
            "DELETE FROM messages WHERE expires_in_seconds > 0
             AND expiration_start_ms > 0
             AND (expiration_start_ms + expires_in_seconds * 1000) < ?1
             RETURNING conversation_id, timestamp_ms",
        )?;
        let mut msgs: Vec<(String, i64)> = stmt
            .query_map(params![now_ms], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        msgs.sort_unstable();
        msgs.dedup();
        Ok(msgs)
    }

    // --- Polls ---

    /// Store the poll on the row of `author`'s message at `timestamp_ms`.
    pub fn upsert_poll_data(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        poll_data: &PollData,
    ) -> Result<()> {
        let json = serde_json::to_string(poll_data)?;
        self.update_message_rows(
            "poll_data = ?3",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[&json],
        )
    }

    /// Turn the text row of `author`'s message into that of a file.
    pub fn set_file_body(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        body: &str,
    ) -> Result<()> {
        self.update_message_rows(
            "body = ?3, is_attachment = 1",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[&body],
        )
    }

    /// Store the link preview on the text row of `author`'s message.
    pub fn upsert_link_preview(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        preview: &LinkPreview,
    ) -> Result<()> {
        let json = serde_json::to_string(preview)?;
        self.update_message_rows(
            "link_preview = ?3",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[&json],
        )
    }

    /// Store the raw body (with U+FFFC placeholders) and raw mentions on the
    /// text row of `author`'s message, so later contact list updates can
    /// re-resolve the display body. Attachment rows, and another sender's
    /// message in the same millisecond, get none (#866).
    pub fn upsert_message_mentions(
        &self,
        conv_id: &str,
        timestamp_ms: i64,
        author: &RowAuthor,
        body_raw: &str,
        mentions: &[Mention],
    ) -> Result<()> {
        let json = serde_json::to_string(mentions)?;
        self.update_message_rows(
            "body_raw = ?3, mentions_json = ?4",
            conv_id,
            timestamp_ms,
            author,
            true,
            &[&body_raw, &json],
        )
    }

    pub fn upsert_poll_vote(
        &self,
        conv_id: &str,
        poll_timestamp: i64,
        vote: &PollVote,
    ) -> Result<()> {
        let indexes_json = serde_json::to_string(&vote.option_indexes)?;
        self.conn.execute(
            "INSERT INTO poll_votes (conv_id, poll_timestamp, voter, voter_name, option_indexes, vote_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(conv_id, poll_timestamp, voter)
             DO UPDATE SET option_indexes = excluded.option_indexes, vote_count = excluded.vote_count, voter_name = excluded.voter_name",
            params![
                conv_id,
                poll_timestamp,
                vote.voter,
                vote.voter_name,
                indexes_json,
                vote.vote_count
            ],
        )?;
        Ok(())
    }

    /// Forget `voter`'s vote on a poll.
    pub fn delete_poll_vote(&self, conv_id: &str, poll_timestamp: i64, voter: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM poll_votes WHERE conv_id = ?1 AND poll_timestamp = ?2 AND voter = ?3",
            params![conv_id, poll_timestamp, voter],
        )?;
        Ok(())
    }

    pub fn load_poll_votes(&self, conv_id: &str, poll_timestamp: i64) -> Result<Vec<PollVote>> {
        let mut stmt = self.conn.prepare(
            "SELECT voter, voter_name, option_indexes, vote_count FROM poll_votes
             WHERE conv_id = ?1 AND poll_timestamp = ?2",
        )?;
        let rows: Vec<PollVote> = stmt
            .query_map(params![conv_id, poll_timestamp], |row| {
                let voter: String = row.get(0)?;
                let voter_name: Option<String> = row.get(1)?;
                let indexes_json: String = row.get(2)?;
                let vote_count: i64 = row.get(3)?;
                let option_indexes: Vec<i64> =
                    serde_json::from_str(&indexes_json).unwrap_or_default();
                Ok(PollVote {
                    voter,
                    voter_name,
                    option_indexes,
                    vote_count,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Mark `author`'s poll at `poll_timestamp` ended, or open again.
    /// Returns whether one is stored there.
    pub fn set_poll_closed(
        &self,
        conv_id: &str,
        poll_timestamp: i64,
        author: &RowAuthor,
        closed: bool,
    ) -> Result<bool> {
        // `closed` is a plain bool in the stored PollData.
        let closed = closed.to_string();
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&conv_id, &poll_timestamp, &closed];
        values.extend(author.ids().iter().map(|id| id as &dyn rusqlite::ToSql));
        let changed = self.conn.execute(
            &format!(
                "UPDATE messages SET poll_data = json_set(poll_data, '$.closed', json(?3))
                 WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND poll_data IS NOT NULL
                   AND {}",
                author.where_sql(false, values.len() - author.ids().len() + 1)
            ),
            values.as_slice(),
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::{fixture, rstest};

    #[fixture]
    fn db() -> Database {
        Database::open_in_memory().unwrap()
    }

    // --- Native receive journal (#642 U11, KTD-2) ---

    /// Simulate the adapter side (a second connection appending) with a
    /// direct insert; the Database API only replays and deletes.
    fn journal_append(db: &Database, payload: &str) -> i64 {
        db.conn
            .execute(
                "INSERT INTO native_journal (payload) VALUES (?1)",
                params![payload],
            )
            .unwrap();
        db.conn.last_insert_rowid()
    }

    #[rstest]
    fn journal_pending_returns_rows_in_insertion_order(db: Database) {
        assert!(db.journal_pending().unwrap().is_empty());
        let first = journal_append(&db, "a");
        let second = journal_append(&db, "b");
        let rows = db.journal_pending().unwrap();
        assert_eq!(
            rows,
            vec![(first, "a".to_string()), (second, "b".to_string())]
        );
    }

    #[rstest]
    fn journal_delete_removes_exactly_one_row(db: Database) {
        let first = journal_append(&db, "a");
        let second = journal_append(&db, "b");
        db.journal_delete(first).unwrap();
        let rows = db.journal_pending().unwrap();
        assert_eq!(rows, vec![(second, "b".to_string())]);
        // Deleting an already-gone row is a no-op, not an error (replay
        // after a crash between delete and commit hits this).
        db.journal_delete(first).unwrap();
    }

    #[rstest]
    fn path_is_none_for_in_memory(db: Database) {
        assert_eq!(db.path(), None);
    }

    /// KTD-6 re-key plumbing (#642 U11 stage 3): rows move atomically, a
    /// row colliding with an identical twin under the target dedups away,
    /// and the SAVEPOINT nests correctly inside a drain batch transaction.
    #[rstest]
    fn merge_conversation_moves_dedups_and_nests_in_a_batch(db: Database) {
        let uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let number = "+15551234567";
        db.upsert_conversation(uuid, uuid, false).unwrap();
        db.upsert_conversation(number, "Ada", false).unwrap();
        let insert = |conv: &str, ts_ms: i64, body: &str| {
            db.insert_message_full(
                conv,
                "Ada",
                "2026-07-24T12:00:00+00:00",
                body,
                false,
                None,
                ts_ms,
                uuid,
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
            .unwrap()
        };
        // Unique message under the uuid conversation, plus one delivered on
        // BOTH sides of the re-key boundary (same dedup key either side).
        insert(uuid, 1000, "only under uuid").unwrap();
        insert(uuid, 2000, "delivered twice").unwrap();
        insert(number, 2000, "delivered twice").unwrap();

        db.begin_batch();
        db.merge_conversation(uuid, number).unwrap();
        db.commit_batch();

        let merged = db.load_messages_page(number, 50, 0).unwrap();
        assert_eq!(
            merged.len(),
            2,
            "unique row moved, colliding twin deduped away"
        );
        assert!(db.load_messages_page(uuid, 50, 0).unwrap().is_empty());
    }

    // --- Revisions (#915) ---

    const ALICE_UUID_915: &str = "00000000-0000-4000-8000-000000000101";

    /// Alice's message at `ts` in `conv`, edited at each of `edits`.
    fn edited_915(db: &Database, conv: &str, ts: i64, body: &str, edits: &[i64]) -> i64 {
        db.upsert_conversation(conv, conv, false).unwrap();
        db.insert_message_full(
            conv,
            "Alice",
            "2026-01-01T00:00:00Z",
            body,
            false,
            None,
            ts,
            ALICE_UUID_915,
            None,
            None,
            None,
            60,
            1,
            0,
            &[],
            false,
        )
        .unwrap();
        let row = db.revised_row(conv, ts, &alice_915()).unwrap().unwrap();
        for edit in edits {
            db.record_revision(row, *edit).unwrap();
        }
        row
    }

    fn alice_915() -> RowAuthor {
        RowAuthor::Ids(vec!["+12025550101".into(), ALICE_UUID_915.into()])
    }

    fn revisions_915(db: &Database) -> Vec<(i64, i64)> {
        let mut stmt = db
            .conn
            .prepare("SELECT message_rowid, revision_ts_ms FROM message_revisions ORDER BY 1, 2")
            .unwrap();
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[rstest]
    fn a_timestamp_names_the_message_or_one_of_its_revisions(db: Database) {
        edited_915(&db, "a", 1000, "v2", &[1010, 1020]);
        let alice = alice_915();
        let bob = RowAuthor::Ids(vec!["+12025550102".into()]);
        let named = |conv, ts, author| db.original_timestamp(conv, ts, author).unwrap();
        for ts in [1000, 1010, 1020] {
            assert_eq!(named(Some("a"), ts, Some(&alice)), 1000);
            assert_eq!(named(Some("a"), ts, None), 1000);
            assert_eq!(named(None, ts, Some(&alice)), 1000);
            // Another chat's or person's timestamp is only itself.
            assert_eq!(named(Some("b"), ts, None), ts);
            assert_eq!(named(Some("a"), ts, Some(&bob)), ts);
            assert_eq!(named(Some("a"), ts, Some(&RowAuthor::Me)), ts);
        }
        assert_eq!(named(Some("a"), 1030, None), 1030);

        // Two candidates: neither. A message sent then: that one.
        edited_915(&db, "b", 900, "v1", &[1020]);
        assert_eq!(named(None, 1020, Some(&alice)), 1020);
        assert_eq!(named(Some("b"), 1020, None), 900);
        edited_915(&db, "a", 1010, "another", &[]);
        assert_eq!(named(Some("a"), 1010, Some(&alice)), 1010);
    }

    #[rstest]
    fn the_newest_revision_is_the_one_sent_last(db: Database) {
        let row = edited_915(&db, "a", 1000, "v1", &[1020, 1010]);
        let latest = |ts| db.latest_timestamp("a", ts, &alice_915()).unwrap();
        assert_eq!(latest(1000), 1020);
        assert_eq!(latest(5), 5, "no such message");
        for (ts, newest) in [(1009, false), (1020, false), (1021, true)] {
            assert_eq!(db.is_newest_revision(row, ts).unwrap(), newest, "{ts}");
        }
        db.mark_message_deleted("a", 1000, &alice_915()).unwrap();
        assert!(!db.is_newest_revision(row, 1021).unwrap());
    }

    /// Every way a message goes takes its revisions along, and only its own.
    #[rstest]
    fn revisions_go_with_their_message(db: Database) {
        edited_915(&db, "a", 1000, "v1", &[1010, 1020]);
        let kept = edited_915(&db, "b", 1000, "v1", &[1010]);
        db.delete_conversation("a").unwrap();
        assert_eq!(revisions_915(&db), [(kept, 1010)]);

        db.record_revision(kept + 100, 1).unwrap();
        assert_eq!(revisions_915(&db).len(), 1, "no message, no revision");

        let expired = db.delete_expired_messages(i64::MAX).unwrap();
        assert_eq!(expired, [("b".to_string(), 1000)]);
        assert_eq!(revisions_915(&db), []);
    }

    #[rstest]
    fn revisions_follow_a_corrected_timestamp(db: Database) {
        db.upsert_conversation("a", "a", false).unwrap();
        let sent = Some(MessageStatus::Sending);
        db.insert_message("a", "you", "2026-01-01T00:00:00Z", "hi", false, sent, 1000)
            .unwrap();
        let row = db.revised_row("a", 1000, &RowAuthor::Me).unwrap().unwrap();
        db.record_revision(row, 1010).unwrap();
        db.update_message_timestamp_ms("a", 1000, 1005, MessageStatus::Sent.to_i32())
            .unwrap();
        let named = db.original_timestamp(None, 1010, Some(&RowAuthor::Me));
        assert_eq!(named.unwrap(), 1005);
    }

    /// Of a message stored in both conversations, the edited copy stays.
    #[rstest]
    #[case::source_edited(&[1010], &[], "from")]
    #[case::target_edited(&[], &[1010], "to")]
    #[case::neither(&[], &[], "to")]
    fn revisions_follow_a_merged_conversation(
        db: Database,
        #[case] from: &[i64],
        #[case] to: &[i64],
        #[case] kept: &str,
    ) {
        edited_915(&db, "from", 1000, "from", from);
        edited_915(&db, "to", 1000, "to", to);
        edited_915(&db, "from", 2000, "only there", &[2010]);
        db.merge_conversation("from", "to").unwrap();
        let bodies: Vec<String> = db
            .load_messages_page("to", 10, 0)
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect();
        assert_eq!(bodies, [kept, "only there"]);
        assert_eq!(revisions_915(&db).len(), from.len() + to.len() + 1);
        let named = |ts| db.original_timestamp(Some("to"), ts, None).unwrap();
        assert_eq!(named(2010), 2000);
        if kept == "from" {
            assert_eq!(named(1010), 1000);
        }
    }

    /// Which rows can be twins depends on whose they are, not on the name
    /// they were stored with.
    #[rstest]
    #[case::received("you", ALICE_UUID_915, None, &["edited"])]
    #[case::ours("you", "+10", Some(MessageStatus::Sent), &["kept", "edited"])]
    fn a_merge_goes_by_the_rows_author(
        db: Database,
        #[case] sender: &str,
        #[case] sender_id: &str,
        #[case] status: Option<MessageStatus>,
        #[case] left: &[&str],
    ) {
        for (conv, body) in [("from", "edited"), ("to", "kept")] {
            db.upsert_conversation(conv, conv, false).unwrap();
            let at = "2026-01-01T00:00:00Z";
            db.insert_message_full(
                conv,
                sender,
                at,
                body,
                false,
                status,
                1000,
                sender_id,
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
            .unwrap();
        }
        let author = match status {
            Some(_) => RowAuthor::Me,
            None => alice_915(),
        };
        let row = db.revised_row("from", 1000, &author).unwrap().unwrap();
        db.record_revision(row, 1010).unwrap();
        db.merge_conversation("from", "to").unwrap();
        let mut bodies: Vec<String> = db
            .load_messages_page("to", 10, 0)
            .unwrap()
            .into_iter()
            .map(|m| m.body)
            .collect();
        bodies.sort_by_key(|body| body != "kept");
        assert_eq!(bodies, left);
    }

    /// Everything the releases stored stays on its side after an upgrade,
    /// and nothing of ours counts as unread. How our own messages were
    /// stored:
    ///
    /// - v0.1.0 to v0.3.1 (schema v1 and v2): only the name "you";
    /// - v0.3.2 to v0.5.0 (v3 and v4): also a status;
    /// - since v0.6.0 (v6): also our account as the sender id.
    ///
    /// A database holds the rows of every version it has been through.
    #[rstest]
    #[case(1)]
    #[case(2)]
    #[case(5)]
    #[case(12)]
    #[case(16)]
    #[case(21)]
    fn an_old_history_keeps_its_sides(#[case] version: i32) {
        const ME: &str = "+15550000000";
        let db = db_at_version(version);
        let mut rows: Vec<(bool, &str, &str, i32)> = vec![
            (true, "you", "", 0),
            (false, "Alice", "", 0),
            // Names of others that only contain the word, or the id.
            (false, "you & me", "", 0),
            (false, "+15551234567", "", 0),
        ];
        if version >= 3 {
            // Failed, sending, sent, delivered, read, viewed.
            rows.extend((1..=6).map(|status| (true, "you", "", status)));
        }
        if version >= 6 {
            rows.extend((1..=6).map(|status| (true, "you", ME, status)));
            rows.extend([
                // From before we changed our number.
                (true, "you", "+15557770000", 5),
                (true, "you", "you", 0),
                (true, "Me", "you", 0),
                (false, "Alice", "+15551234567", 0),
                (false, "Bob", ALICE_UUID_915, 0),
            ]);
        }
        let theirs = rows.iter().filter(|(ours, ..)| !ours).count();
        for (conv, is_group) in [("+15551234567", 0), ("g", 1)] {
            db.conn
                .execute(
                    "INSERT INTO conversations (id, name, is_group) VALUES (?1, 'Alice', ?2)",
                    params![conv, is_group],
                )
                .unwrap();
            for (i, (ours, sender, sender_id, status)) in (0i64..).zip(&rows) {
                let body = format!("{} {i}", if *ours { "ours" } else { "theirs" });
                let at = format!("2026-01-01T00:00:{i:02}Z");
                db.conn
                    .execute(
                        "INSERT INTO messages (conversation_id, sender, timestamp, body)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![conv, sender, at, body],
                    )
                    .unwrap();
                let row = db.conn.last_insert_rowid();
                // The first versions had no milliseconds either.
                if version >= 3 && *status > 0 || version >= 6 && !sender_id.is_empty() {
                    db.conn
                        .execute(
                            "UPDATE messages SET status = ?2, timestamp_ms = ?3 WHERE rowid = ?1",
                            params![row, status, 1_000 + i],
                        )
                        .unwrap();
                }
                if version >= 6 {
                    db.conn
                        .execute(
                            "UPDATE messages SET sender_id = ?2 WHERE rowid = ?1",
                            params![row, sender_id],
                        )
                        .unwrap();
                }
            }
            db.conn
                .execute(
                    "INSERT INTO messages (conversation_id, sender, timestamp, body, is_system)
                     VALUES (?1, '', '2026-01-01T00:01:00Z', 'system', 1)",
                    params![conv],
                )
                .unwrap();
        }

        db.migrate().unwrap();
        let dir = crate::test_support::test_tempdir();
        let config = dir.join("config.toml");
        let mut app = crate::app::App::new(ME.to_string(), db, &config);
        app.load_from_db().unwrap();
        for conv_id in ["+15551234567", "g"] {
            let conv = &app.store.conversations[conv_id];
            assert_eq!(conv.messages.len(), rows.len() + 1, "{conv_id}");
            for m in conv.messages.iter().filter(|m| !m.is_system) {
                let ours = m.body.starts_with("ours");
                assert_eq!(m.is_outgoing(), ours, "{conv_id}: {m:?}");
                // Nobody's name changes: none of these reads as "you".
                assert!(!m.sender.contains('*'), "{conv_id}: {m:?}");
            }
            assert_eq!(conv.unread, theirs, "{conv_id}");
            assert_eq!(app.db.unread_count(conv_id).unwrap(), theirs, "{conv_id}");
            let read = app.db.last_message_rowid(conv_id).unwrap().unwrap();
            app.db.save_read_marker(conv_id, read).unwrap();
            assert_eq!(app.db.unread_count(conv_id).unwrap(), 0, "{conv_id}");
        }
        let found = app.db.search_all_messages("ours", 100).unwrap();
        assert_eq!(found.len(), 2 * (rows.len() - theirs));
        for (sender, ..) in found {
            assert!(["you", "Me"].contains(&sender.as_str()), "{sender}");
        }
    }

    #[test]
    fn upgrade_from_v21_keeps_messages_and_starts_without_revisions() {
        let db = db_at_version(21);
        db.upsert_conversation("a", "a", false).unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id,
                                       timestamp_ms, is_edited)
                 VALUES ('a', 'Alice', '2026-01-01T00:00:00Z', 'v1', ?1, 1000, 1)",
                params![ALICE_UUID_915],
            )
            .unwrap();
        db.migrate().unwrap();
        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        let loaded = db.load_messages_page("a", 10, 0).unwrap();
        assert_eq!((loaded[0].body.as_str(), loaded[0].is_edited), ("v1", true));
        assert_eq!(revisions_915(&db), []);
        // The original timestamp still names it, and new edits are kept.
        let row = db.revised_row("a", 1000, &alice_915()).unwrap().unwrap();
        assert!(db.is_newest_revision(row, 1010).unwrap());
        db.record_revision(row, 1010).unwrap();
        assert_eq!(db.latest_timestamp("a", 1000, &alice_915()).unwrap(), 1010);
    }

    #[test]
    fn upgrade_from_v22_adds_outgoing_attachments_and_keeps_messages() {
        let db = db_at_version(22);
        db.upsert_conversation("a", "a", false).unwrap();
        let failed = Some(MessageStatus::Failed);
        db.insert_message(
            "a",
            "you",
            "2026-01-01T00:00:00Z",
            "v1",
            false,
            failed,
            1000,
        )
        .unwrap();
        db.migrate().unwrap();
        assert_eq!(db.load_messages_page("a", 10, 0).unwrap()[0].body, "v1");
        assert_eq!(db.outgoing_attachment_path("a", 1000, 0).unwrap(), None);
        db.record_outgoing_attachment("a", 1000, "/x/a.png")
            .unwrap();
        let path = db.outgoing_attachment_path("a", 1000, 0).unwrap();
        assert_eq!(path.as_deref(), Some("/x/a.png"));
    }

    /// The rows of a message get its outcome together, and those of other
    /// messages of ours with the same time don't, wherever they are stored.
    #[rstest]
    fn an_outcome_is_for_every_row_of_one_message(db: Database) {
        use MessageStatus::{Failed, Sending, Sent};
        db.upsert_conversation("a", "a", false).unwrap();
        let rows = [
            ("phone", 0, Sent),
            ("one", 0, Sending),
            ("one.png", 1, Sending),
            ("phone.png", 1, Sent),
            ("two", 0, Sending),
            ("two.png", 1, Sending),
        ];
        for (body, entry_seq, status) in rows {
            let at = "2026-01-01T00:00:00Z";
            db.insert_message("a", "you", at, body, false, Some(status), 1000)
                .unwrap();
            db.conn
                .execute(
                    "UPDATE messages SET entry_seq = ?2 WHERE body = ?1",
                    params![body, entry_seq],
                )
                .unwrap();
        }
        // The time and status of "one" and "two" and their files.
        let check = |one: (i64, MessageStatus), two: (i64, MessageStatus)| {
            for m in db.load_messages_page("a", 10, 0).unwrap() {
                let expected = match m.body.as_str() {
                    "one" | "one.png" => one,
                    "two" | "two.png" => two,
                    _ => (1000, Sent),
                };
                assert_eq!(
                    (m.timestamp_ms, m.status),
                    (expected.0, Some(expected.1)),
                    "{}",
                    m.body
                );
            }
        };
        db.mark_message_failed("a", 1000).unwrap();
        check((1000, Failed), (1000, Sending));
        db.mark_message_failed("a", 1000).unwrap();
        check((1000, Failed), (1000, Failed));
        db.mark_message_sending("a", 1000, 1, 1).unwrap();
        check((1000, Sending), (1000, Failed));
        db.update_message_timestamp_ms("a", 1000, 1005, Sent.to_i32())
            .unwrap();
        check((1005, Sent), (1000, Failed));
    }

    /// The path of a sent file is only kept while the message can still be
    /// sent again (#812).
    #[rstest]
    #[case::failed(|db: &Database| db.mark_message_failed("a", 1000).unwrap(), 1)]
    #[case::merged(|db: &Database| db.merge_conversation("a", "b").unwrap(), 1)]
    #[case::sent(|db: &Database| db.update_message_timestamp_ms("a", 1000, 2000, 3).unwrap(), 0)]
    #[case::sent_same_time(|db: &Database| db.update_message_timestamp_ms("a", 1000, 1000, 3).unwrap(), 0)]
    #[case::deleted(|db: &Database| db.mark_message_deleted("a", 1000, &RowAuthor::Me).unwrap(), 0)]
    #[case::chat_deleted(|db: &Database| db.delete_conversation("a").unwrap(), 0)]
    #[case::expired(|db: &Database| { db.delete_expired_messages(i64::MAX).unwrap(); }, 0)]
    fn a_recorded_attachment_goes_with_its_reason(
        db: Database,
        #[case] then: fn(&Database),
        #[case] left: i64,
    ) {
        for chat in ["a", "b"] {
            db.upsert_conversation(chat, chat, false).unwrap();
        }
        let sending = Some(MessageStatus::Sending);
        db.insert_message(
            "a",
            "you",
            "2026-01-01T00:00:00Z",
            "x",
            false,
            sending,
            1000,
        )
        .unwrap();
        db.conn
            .execute(
                "UPDATE messages SET expires_in_seconds = 5, expiration_start_ms = 1000",
                [],
            )
            .unwrap();
        db.record_outgoing_attachment("a", 1000, "/x/a.png")
            .unwrap();
        then(&db);
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM outgoing_attachments", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, left);
    }

    #[test]
    fn path_reports_file_backed_location() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        let db = Database::open(&file).unwrap();
        // SQLite reports the symlink-resolved absolute path; on macOS the
        // temp dir crosses the /var -> /private/var symlink, so compare
        // canonicalized forms rather than raw strings.
        assert_eq!(
            db.path().map(|p| p.canonicalize().unwrap()),
            Some(file.canonicalize().unwrap())
        );
    }

    /// Build an in-memory database migrated only up to schema version `k`, to
    /// simulate an existing user's database before a later release. Mirrors
    /// `Database::migrate`'s setup so a subsequent `migrate()` applies exactly
    /// the migrations above `k` against populated tables (#502).
    fn db_at_version(k: i32) -> Database {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);")
            .unwrap();
        for m in MIGRATIONS.iter().filter(|m| m.version <= k) {
            conn.execute_batch(m.sql).unwrap();
        }
        Database::from_conn(conn)
    }

    // #502: migrations were only ever tested against fresh databases. These
    // exercise the path every existing user hits on upgrade day: ALTER TABLE
    // backfills and new-table creation against rows that already exist.

    #[test]
    fn db_at_version_stops_at_requested_version() {
        let db = db_at_version(8);
        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 8);
        // A column added after v8 must not exist yet.
        assert!(
            db.conn
                .query_row("SELECT blocked FROM conversations LIMIT 1", [], |_| Ok(()))
                .is_err()
        );
    }

    #[test]
    fn upgrade_from_v1_backfills_columns_and_preserves_rows() {
        let db = db_at_version(1);
        // Insert using only columns that exist at v1.
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body)
                 VALUES ('+1', 'Alice', '2025-01-01T00:00:00Z', 'hi')",
                [],
            )
            .unwrap();

        db.migrate().unwrap();

        // Schema reaches the latest version.
        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        // The existing row survives the upgrade.
        let msgs: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(msgs, 1);
        // NOT NULL DEFAULT columns added later are backfilled on the old row.
        let status: i64 = db
            .conn
            .query_row(
                "SELECT status FROM messages WHERE conversation_id='+1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, 0); // v3 default
        let (accepted, blocked): (i64, i64) = db
            .conn
            .query_row(
                "SELECT accepted, blocked FROM conversations WHERE id='+1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((accepted, blocked), (1, 0)); // v8 / v9 defaults
        // Tables added later exist and coexist with the old data.
        let reactions: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM reactions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(reactions, 0);
    }

    #[test]
    fn upgrade_from_v8_preserves_existing_values_and_loads() {
        let db = db_at_version(8);
        // accepted=0 to confirm a later migration does not reset it.
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group, accepted) VALUES ('+1', 'Alice', 0, 0)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body, status, timestamp_ms)
                 VALUES ('+1', 'Alice', '2025-01-01T00:00:00Z', 'hi', 3, 1000)",
                [],
            )
            .unwrap();

        db.migrate().unwrap();

        let (accepted, blocked): (i64, i64) = db
            .conn
            .query_row(
                "SELECT accepted, blocked FROM conversations WHERE id='+1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((accepted, blocked), (0, 0)); // accepted preserved, blocked defaulted
        let mute: Option<String> = db
            .conn
            .query_row(
                "SELECT mute_expires_at FROM conversations WHERE id='+1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(mute.is_none()); // v14 column present, NULL on the old row
        // The real loader works against the upgraded schema (catches a
        // migration that forgot a column the code selects).
        let rows = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(rows.len(), 1);
    }

    // #484: your own sent messages are never "unread". Without the
    // incoming-only filter, sending N messages and restarting showed an
    // unread badge of N with the divider above your own messages.
    #[rstest]
    fn unread_count_excludes_outgoing_messages(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "incoming",
            false,
            None,
            1000,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "you",
            "2025-01-01T00:01:00Z",
            "outgoing",
            false,
            Some(MessageStatus::Sent),
            2000,
        )
        .unwrap();

        assert_eq!(db.unread_count("+1").unwrap(), 1);
    }

    // #489: drain_events wraps its writes in begin_batch/commit_batch. The
    // wrapper must be transparent (writes persist) and resilient to
    // unbalanced calls (a failed BEGIN means COMMIT runs with no open txn).
    #[rstest]
    fn batch_wrapped_writes_persist_and_unbalanced_calls_are_safe(db: Database) {
        db.begin_batch();
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hi",
            false,
            None,
            1000,
        )
        .unwrap();
        db.commit_batch();
        let msgs = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(msgs.len(), 1);

        // Unbalanced commit and empty batch must not panic or poison the conn
        db.commit_batch();
        db.begin_batch();
        db.commit_batch();
        assert_eq!(db.load_messages_page("+1", 10, 0).unwrap().len(), 1);
    }

    #[rstest]
    fn set_archived_round_trips_through_load(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();
        db.set_archived("+1", true).unwrap();

        let convs = db.load_conversations(10).unwrap();
        let archived: Vec<bool> = {
            let mut by_id: Vec<(&str, bool)> =
                convs.iter().map(|c| (c.id.as_str(), c.archived)).collect();
            by_id.sort();
            by_id.into_iter().map(|(_, a)| a).collect()
        };
        assert_eq!(archived, vec![true, false]);

        db.set_archived("+1", false).unwrap();
        let convs = db.load_conversations(10).unwrap();
        assert!(convs.iter().all(|c| !c.archived));
    }

    #[rstest]
    fn mark_unread_restores_one_unread_incoming(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "first",
            false,
            None,
            1000,
        )
        .unwrap();
        let last = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:01:00Z",
                "second",
                false,
                None,
                2000,
            )
            .unwrap();

        // Fully read, then mark unread: exactly the newest incoming counts again.
        db.save_read_marker("+1", last).unwrap();
        assert_eq!(db.unread_count("+1").unwrap(), 0);
        assert!(db.mark_unread("+1").unwrap());
        assert_eq!(db.unread_count("+1").unwrap(), 1);
    }

    /// #993: a caption added later has a newer row than the messages since.
    #[rstest]
    fn a_late_caption_does_not_move_the_unread_messages(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        let insert = |body: &str, ts, is_attachment: i64| {
            db.conn
                .execute(
                    "INSERT INTO messages (conversation_id, sender, sender_id, timestamp, body,
                         timestamp_ms, is_attachment, status)
                     VALUES ('+1', 'Alice', '+1', '', ?1, ?2, ?3, 0)",
                    params![body, ts, is_attachment],
                )
                .unwrap();
            db.conn.last_insert_rowid()
        };
        let unread = || db.unread_count("+1").unwrap();
        let file = insert("[attachment: a.txt]", 1000, 1);
        db.save_read_marker("+1", file).unwrap();
        insert("one", 2000, 0);
        insert("two", 3000, 0);
        db.insert_caption_row(file).unwrap();
        assert_eq!(unread(), 2);

        assert!(db.advance_read_marker("+1", 2000).unwrap());
        assert_eq!(unread(), 1);
        assert!(db.advance_read_marker("+1", 3000).unwrap());
        assert_eq!(unread(), 0);
        // The newest message is "two", not the caption.
        assert!(db.mark_unread("+1").unwrap());
        assert_eq!(unread(), 1);
        assert!(!db.advance_read_marker("+1", 2000).unwrap());
        assert_eq!(unread(), 1);
        // Its file unread, the message counts once.
        db.save_read_marker("+1", 0).unwrap();
        assert_eq!(unread(), 3);

        // An older message that arrives after the caption can be read.
        db.conn
            .execute("DELETE FROM messages WHERE timestamp_ms > 1000", [])
            .unwrap();
        db.save_read_marker("+1", file).unwrap();
        insert("sent before the file", 500, 0);
        assert_eq!(unread(), 1);
        assert!(db.advance_read_marker("+1", 500).unwrap());
        assert_eq!(unread(), 0);
    }

    #[rstest]
    fn mark_unread_without_incoming_returns_false(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        // Only an outgoing message: nothing can be marked unread.
        db.insert_message(
            "+1",
            "you",
            "2025-01-01T00:00:00Z",
            "sent",
            false,
            Some(MessageStatus::Sent),
            1000,
        )
        .unwrap();
        assert!(!db.mark_unread("+1").unwrap());
        assert_eq!(db.unread_count("+1").unwrap(), 0);
    }

    #[rstest]
    fn migration_creates_tables(db: Database) {
        // Should be able to query conversations table
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    /// Regression guard: after migrate(), schema_version must match the last
    /// migration in the table. Catches the obvious "added a migration but
    /// forgot to append it" or "renumbered a version" mistakes.
    #[rstest]
    fn migrations_advance_schema_version_monotonically(db: Database) {
        let max_in_table: i32 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
                row.get(0)
            })
            .unwrap();
        let expected = MIGRATIONS
            .last()
            .expect("MIGRATIONS must not be empty")
            .version;
        assert_eq!(max_in_table, expected);

        // Versions in the table must be strictly increasing and contiguous.
        let mut prev = 0;
        for migration in MIGRATIONS {
            assert_eq!(
                migration.version,
                prev + 1,
                "migration versions must be contiguous (got {} after {})",
                migration.version,
                prev
            );
            prev = migration.version;
        }
    }

    #[rstest]
    fn upsert_and_load_conversations(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("g1", "Family", true).unwrap();

        let convs = db.load_conversations(100).unwrap();
        assert_eq!(convs.len(), 2);
    }

    #[rstest]
    fn name_update_on_conflict(db: Database) {
        db.upsert_conversation("+1", "Unknown", false).unwrap();
        db.upsert_conversation("+1", "Alice", false).unwrap();

        let convs = db.load_conversations(100).unwrap();
        assert_eq!(convs.len(), 1);
        assert_eq!(convs[0].name, "Alice");
    }

    #[rstest]
    fn insert_and_load_messages(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello",
            false,
            None,
            0,
        )
        .unwrap();
        db.insert_message("+1", "you", "2025-01-01T00:01:00Z", "hi!", false, None, 0)
            .unwrap();

        let convs = db.load_conversations(100).unwrap();
        assert_eq!(convs[0].messages.len(), 2);
        assert_eq!(convs[0].messages[0].body, "hello");
        assert_eq!(convs[0].messages[1].body, "hi!");
    }

    #[rstest]
    fn unread_count_with_read_markers(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        let r1 = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:00:00Z",
                "msg1",
                false,
                None,
                0,
            )
            .unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:01:00Z",
            "msg2",
            false,
            None,
            0,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:02:00Z",
            "msg3",
            false,
            None,
            0,
        )
        .unwrap();

        // Mark first message as read
        db.save_read_marker("+1", r1).unwrap();
        assert_eq!(db.unread_count("+1").unwrap(), 2);
    }

    #[rstest]
    fn system_messages_excluded_from_unread(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "",
            "2025-01-01T00:00:00Z",
            "system msg",
            true,
            None,
            0,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:01:00Z",
            "real msg",
            false,
            None,
            0,
        )
        .unwrap();

        // No read marker → only non-system messages count as unread
        assert_eq!(db.unread_count("+1").unwrap(), 1);
    }

    #[rstest]
    fn conversation_order(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();
        // Alice gets an older message, Bob gets a newer one
        db.insert_message("+1", "Alice", "2025-01-01T00:00:00Z", "old", false, None, 0)
            .unwrap();
        db.insert_message("+2", "Bob", "2025-01-02T00:00:00Z", "new", false, None, 0)
            .unwrap();

        let order = db.load_conversation_order().unwrap();
        // Most recent message first
        assert_eq!(order[0], "+2");
        assert_eq!(order[1], "+1");
    }

    // --- Boolean flag round-trip: blocked ---

    #[rstest]
    fn blocked_flag_round_trip(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();

        db.set_blocked("+1", true).unwrap();
        let set = db.load_blocked().unwrap();
        assert!(set.contains("+1"));
        assert!(!set.contains("+2"));

        db.set_blocked("+1", false).unwrap();
        let set = db.load_blocked().unwrap();
        assert!(!set.contains("+1"));
    }

    // --- Muted flag round-trips ---

    #[rstest]
    fn permanent_mute_round_trip(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();

        db.set_mute("+1", Some(MuteState::Permanent)).unwrap();
        let map = db.load_mutes().unwrap();
        assert_eq!(map.get("+1"), Some(&MuteState::Permanent));
        assert!(!map.contains_key("+2"));

        db.set_mute("+1", None).unwrap();
        let map = db.load_mutes().unwrap();
        assert!(!map.contains_key("+1"));
    }

    #[rstest]
    fn timed_mute_round_trip(db: Database) {
        use chrono::TimeZone;
        db.upsert_conversation("+1", "Alice", false).unwrap();

        let expiry = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
        db.set_mute("+1", Some(MuteState::Until(expiry))).unwrap();
        let map = db.load_mutes().unwrap();
        assert_eq!(map["+1"], MuteState::Until(expiry));
    }

    #[rstest]
    fn clear_expired_mutes_clears_past(db: Database) {
        use chrono::TimeZone;
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();

        let past = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap();
        let future = Utc.with_ymd_and_hms(2099, 1, 1, 0, 0, 0).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();

        // +1 has expired timed mute, +2 has future timed mute
        db.set_mute("+1", Some(MuteState::Until(past))).unwrap();
        db.set_mute("+2", Some(MuteState::Until(future))).unwrap();

        let cleared = db.clear_expired_mutes(now).unwrap();
        assert_eq!(cleared, vec!["+1"]);

        let map = db.load_mutes().unwrap();
        assert!(!map.contains_key("+1")); // cleared
        assert!(map.contains_key("+2")); // still muted
    }

    #[rstest]
    fn clear_expired_mutes_skips_permanent(db: Database) {
        use chrono::TimeZone;
        db.upsert_conversation("+1", "Alice", false).unwrap();

        db.set_mute("+1", Some(MuteState::Permanent)).unwrap();

        let now = Utc.with_ymd_and_hms(2099, 1, 1, 0, 0, 0).unwrap();
        let cleared = db.clear_expired_mutes(now).unwrap();
        assert!(cleared.is_empty());

        let map = db.load_mutes().unwrap();
        assert!(map.contains_key("+1")); // still muted
    }

    #[rstest]
    fn last_message_rowid(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();

        assert_eq!(db.last_message_rowid("+1").unwrap(), None);

        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "msg1",
            false,
            None,
            0,
        )
        .unwrap();
        let r2 = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:01:00Z",
                "msg2",
                false,
                None,
                0,
            )
            .unwrap();

        assert_eq!(db.last_message_rowid("+1").unwrap(), Some(r2));
    }

    /// One row at 1000 per kind; only other people's messages are listed.
    #[rstest]
    fn incoming_messages_at_lists_only_incoming_messages(db: Database) {
        let add = |conv: &str, sender: &str, sender_id: &str, system: bool, status, ts: i64| {
            db.insert_message_full(
                conv,
                sender,
                "2025-01-01T00:00:00Z",
                "hi",
                system,
                status,
                ts,
                sender_id,
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
            .unwrap();
        };
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("g", "Group", true).unwrap();
        add("+1", "Alice", "+1", false, None, 1000);
        add("+1", "you", "+9", false, Some(MessageStatus::Sent), 1000);
        add("g", "", "", true, None, 1000);
        add("g", "Bob", "+2", false, None, 1000);
        add("g", "Alice", "+1", false, None, 1001);

        let mut rows = db.incoming_messages_at(1000).unwrap();
        rows.sort();
        assert_eq!(
            rows,
            [
                ("+1".to_string(), false, "+1".to_string()),
                ("g".to_string(), true, "+2".to_string()),
            ]
        );
    }

    #[rstest]
    fn max_rowid_up_to_timestamp(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();

        // No messages → None
        assert_eq!(db.max_rowid_up_to_timestamp("+1", 5000).unwrap(), None);

        let r1 = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:00:00Z",
                "msg1",
                false,
                None,
                1000,
            )
            .unwrap();
        let r2 = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:01:00Z",
                "msg2",
                false,
                None,
                2000,
            )
            .unwrap();
        let _r3 = db
            .insert_message(
                "+1",
                "Alice",
                "2025-01-01T00:02:00Z",
                "msg3",
                false,
                None,
                3000,
            )
            .unwrap();

        // Timestamp before all messages → None
        assert_eq!(db.max_rowid_up_to_timestamp("+1", 500).unwrap(), None);

        // Timestamp matching first message
        assert_eq!(db.max_rowid_up_to_timestamp("+1", 1000).unwrap(), Some(r1));

        // Timestamp matching second message
        assert_eq!(db.max_rowid_up_to_timestamp("+1", 2000).unwrap(), Some(r2));

        // Timestamp between second and third
        assert_eq!(db.max_rowid_up_to_timestamp("+1", 2500).unwrap(), Some(r2));
    }

    #[rstest]
    fn load_messages_page_pagination(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        for i in 0..5 {
            db.insert_message(
                "+1",
                "Alice",
                &format!("2025-01-01T00:0{i}:00Z"),
                &format!("msg{i}"),
                false,
                None,
                i * 1000,
            )
            .unwrap();
        }

        // Load first page (most recent 3)
        let page1 = db.load_messages_page("+1", 3, 0).unwrap();
        assert_eq!(page1.len(), 3);
        assert_eq!(page1[0].body, "msg2"); // oldest of the 3 most recent
        assert_eq!(page1[2].body, "msg4"); // newest

        // Load second page (next 2 older)
        let page2 = db.load_messages_page("+1", 3, 3).unwrap();
        assert_eq!(page2.len(), 2);
        assert_eq!(page2[0].body, "msg0"); // oldest overall
        assert_eq!(page2[1].body, "msg1");

        // Load third page (nothing left)
        let page3 = db.load_messages_page("+1", 3, 5).unwrap();
        assert!(page3.is_empty());
    }

    #[rstest]
    fn migration_v4_creates_reactions_table(db: Database) {
        // Should be able to query reactions table
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM reactions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[rstest]
    fn upsert_reaction_insert_and_replace(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello",
            false,
            None,
            1000,
        )
        .unwrap();

        // Insert a reaction
        db.upsert_reaction("+1", 1000, "Alice", "Bob", "👍")
            .unwrap();
        let reactions = db.load_reactions("+1").unwrap();
        assert_eq!(reactions.len(), 1);
        assert_eq!(
            reactions[0],
            (
                1000,
                "Alice".to_string(),
                "👍".to_string(),
                "Bob".to_string()
            )
        );

        // Replace: same sender reacts with different emoji
        db.upsert_reaction("+1", 1000, "Alice", "Bob", "❤️")
            .unwrap();
        let reactions = db.load_reactions("+1").unwrap();
        assert_eq!(reactions.len(), 1);
        assert_eq!(reactions[0].2, "❤️");
    }

    #[rstest]
    fn remove_reaction(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();

        db.upsert_reaction("+1", 1000, "Alice", "Bob", "👍")
            .unwrap();
        assert_eq!(db.load_reactions("+1").unwrap().len(), 1);

        db.remove_reaction("+1", 1000, "Alice", "Bob").unwrap();
        assert_eq!(db.load_reactions("+1").unwrap().len(), 0);
    }

    #[rstest]
    fn load_reactions_attaches_to_messages(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello",
            false,
            None,
            1000,
        )
        .unwrap();
        db.insert_message("+1", "you", "2025-01-01T00:01:00Z", "hi", false, None, 2000)
            .unwrap();

        db.upsert_reaction("+1", 1000, "Alice", "Bob", "👍")
            .unwrap();
        db.upsert_reaction("+1", 2000, "you", "Alice", "❤️")
            .unwrap();

        let convs = db.load_conversations(100).unwrap();
        assert_eq!(convs[0].messages[0].reactions.len(), 1);
        assert_eq!(convs[0].messages[0].reactions[0].emoji, "👍");
        assert_eq!(convs[0].messages[1].reactions.len(), 1);
        assert_eq!(convs[0].messages[1].reactions[0].emoji, "❤️");
    }

    #[rstest]
    fn search_messages_in_conversation(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello world",
            false,
            None,
            1000,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "you",
            "2025-01-01T00:01:00Z",
            "hi there",
            false,
            None,
            2000,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:02:00Z",
            "Hello again",
            false,
            None,
            3000,
        )
        .unwrap();

        // Case-insensitive search for "hello"
        let results = db.search_messages("+1", "hello", 50).unwrap();
        assert_eq!(results.len(), 2);
        // Most recent first
        assert_eq!(results[0].1, "Hello again");
        assert_eq!(results[1].1, "hello world");
    }

    #[rstest]
    fn search_messages_excludes_system_and_deleted(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "",
            "2025-01-01T00:00:00Z",
            "system hello",
            true,
            None,
            1000,
        )
        .unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:01:00Z",
            "real hello",
            false,
            None,
            2000,
        )
        .unwrap();

        let results = db.search_messages("+1", "hello", 50).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1, "real hello");
    }

    #[rstest]
    fn migration_v8_defaults_accepted_to_1(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        let convs = db.load_conversations(100).unwrap();
        assert!(convs[0].accepted);
    }

    #[rstest]
    fn update_accepted_round_trip(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.update_accepted("+1", false).unwrap();
        let convs = db.load_conversations(100).unwrap();
        assert!(!convs[0].accepted);

        db.update_accepted("+1", true).unwrap();
        let convs = db.load_conversations(100).unwrap();
        assert!(convs[0].accepted);
    }

    #[rstest]
    fn delete_conversation_removes_all_data(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello",
            false,
            None,
            1000,
        )
        .unwrap();
        db.upsert_reaction("+1", 1000, "Alice", "Bob", "👍")
            .unwrap();
        db.save_read_marker("+1", 1).unwrap();

        db.delete_conversation("+1").unwrap();

        let convs = db.load_conversations(100).unwrap();
        assert!(convs.is_empty());
        assert_eq!(db.load_reactions("+1").unwrap().len(), 0);
    }

    #[rstest]
    fn migration_v9_defaults_blocked_to_0(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        let blocked = db.load_blocked().unwrap();
        assert!(!blocked.contains("+1"));
    }

    #[rstest]
    fn search_all_messages_across_conversations(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "hello from alice",
            false,
            None,
            1000,
        )
        .unwrap();
        db.insert_message(
            "+2",
            "Bob",
            "2025-01-01T00:01:00Z",
            "hello from bob",
            false,
            None,
            2000,
        )
        .unwrap();

        let results = db.search_all_messages("hello", 50).unwrap();
        assert_eq!(results.len(), 2);
        // Most recent first
        assert_eq!(results[0].3, "+2"); // Bob's conversation
        assert_eq!(results[1].3, "+1"); // Alice's conversation
    }

    #[test]
    fn thumb_take_by_src_matches_either_slash_spelling() {
        // #788: on Windows a render records `C:\x\a.png` (image_path) and
        // eviction by message row looks up `C:/x/a.png` (parsed from the
        // body's file:/// URI). Both must hit the same index row.
        let db = Database::open_in_memory().unwrap();
        db.thumb_touch("k1", "C:\\x\\a.png", 10, 1).unwrap();
        db.thumb_touch("k2", "C:/x/b.png", 10, 1).unwrap();
        db.thumb_touch("k3", "/elsewhere/c.png", 10, 1).unwrap();
        let mut keys = db
            .thumb_take_by_src(&["C:/x/a.png".to_string(), "C:\\x\\b.png".to_string()])
            .unwrap();
        keys.sort();
        assert_eq!(keys, vec!["k1", "k2"]);
    }

    // --- #787: attachment provenance table (v18) ---

    #[test]
    fn upgrade_from_v17_adds_attachment_files_and_keeps_messages() {
        let db = db_at_version(17);
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id, timestamp_ms)
                 VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', '[image: a.png](file:///dl/a.png)', '+1', 1000)",
                [],
            )
            .unwrap();
        assert!(
            db.conn
                .query_row("SELECT COUNT(*) FROM attachment_files", [], |_| Ok(()))
                .is_err(),
            "table does not exist before the migration"
        );

        db.migrate().unwrap();

        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        // Old files have no provenance, so they are never cleaned up.
        let n: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM attachment_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
        let msgs = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "[image: a.png](file:///dl/a.png)");
        // The new table works on the upgraded DB.
        db.record_attachment_files("+1", 1000, &["/dl/a.png".to_string()])
            .unwrap();
        db.record_attachment_files("+1", 2000, &["/dl/a.png".to_string()])
            .unwrap();
        assert_eq!(
            db.attachment_file_owner("/dl/a.png"),
            Some(("+1".to_string(), 1000)),
            "first owner wins"
        );
    }

    // --- #788: image thumbnail cache index (v19) ---

    #[test]
    fn upgrade_from_v18_adds_image_thumbs_and_keeps_messages() {
        let db = db_at_version(18);
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id, timestamp_ms)
                 VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', '[image: a.png](file:///dl/a.png)', '+1', 1000)",
                [],
            )
            .unwrap();
        db.record_attachment_files("+1", 1000, &["/dl/a.png".to_string()])
            .unwrap();
        assert!(
            db.conn
                .query_row("SELECT COUNT(*) FROM image_thumbs", [], |_| Ok(()))
                .is_err(),
            "table does not exist before the migration"
        );

        db.migrate().unwrap();

        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        assert_eq!(db.thumb_total_bytes().unwrap(), 0, "starts empty");
        assert_eq!(db.load_messages_page("+1", 10, 0).unwrap().len(), 1);
        assert_eq!(
            db.attachment_file_owner("/dl/a.png"),
            Some(("+1".to_string(), 1000)),
            "v18 data survives"
        );
        // The src_path index exists.
        let idx: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_image_thumbs_src'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);
        // The new table works on the upgraded DB.
        db.thumb_touch("k", "/dl/a.png", 10, 5).unwrap();
        db.thumb_touch("k", "/dl/a.png", 12, 6).unwrap();
        assert_eq!(
            db.thumb_rows_lru().unwrap(),
            vec![ThumbRow {
                key: "k".to_string(),
                src_path: "/dl/a.png".to_string(),
                bytes: 12,
                last_used_ms: 6,
            }],
            "upsert, not a second row"
        );
    }

    // --- #852: text style ranges (v20) ---

    fn stored_styles(db: &Database, ts: i64) -> Option<String> {
        db.conn
            .query_row(
                "SELECT style_ranges FROM messages WHERE timestamp_ms = ?1",
                params![ts],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn set_stored_styles(db: &Database, ts: i64, json: &str) {
        db.conn
            .execute(
                "UPDATE messages SET style_ranges = ?2 WHERE timestamp_ms = ?1",
                params![ts, json],
            )
            .unwrap();
    }

    #[test]
    fn upgrade_from_v25_adds_missing_files_and_keeps_messages() {
        let db = db_at_version(25);
        db.conn
            .execute_batch(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0);
                 INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id,
                                       timestamp_ms, is_attachment)
                 VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', '[image: a.jpg]', '+1', 1000, 1);",
            )
            .unwrap();
        let file = FileRef {
            sender: "aci".into(),
            timestamp_ms: 1000,
            position: 2,
        };
        let record = || db.record_missing_file("+1", 1000, "+1", 0, &file);
        assert!(record().is_err(), "no table before the migration");

        db.migrate().unwrap();

        let msgs = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(msgs[0].body, "[image: a.jpg]");
        assert_eq!(db.next_missing_file(5).unwrap(), None);
        record().unwrap();
        let missing = db.next_missing_file(5).unwrap().unwrap();
        assert_eq!(missing.file, file);
        db.conn.execute("DELETE FROM messages", []).unwrap();
        assert_eq!(db.missing_file_body(&missing).unwrap(), None);
        assert_eq!(db.next_missing_file(i64::MAX).unwrap(), None);
    }

    #[test]
    fn a_missing_file_is_left_alone_for_longer_each_time() {
        let pauses = [1, 2, 3, 12, 13, u32::MAX].map(file_pause_ms);
        let (s, h) = (1000, 60 * 60 * 1000);
        assert_eq!(pauses, [10 * s, 20 * s, 40 * s, 20_480 * s, 6 * h, 6 * h]);
    }

    #[test]
    fn upgrade_from_v19_adds_style_ranges_and_keeps_messages() {
        let db = db_at_version(19);
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id, timestamp_ms)
                 VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', 'hello bold', '+1', 1000)",
                [],
            )
            .unwrap();
        assert!(
            db.conn
                .query_row("SELECT style_ranges FROM messages", [], |_| Ok(()))
                .is_err(),
            "column does not exist before the migration"
        );

        db.migrate().unwrap();

        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        assert_eq!(stored_styles(&db, 1000), None, "existing rows get NULL");
        let msgs = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].body, "hello bold");
        assert!(msgs[0].style_ranges.is_empty(), "NULL loads as no styles");
        // The upgraded column takes values.
        set_stored_styles(&db, 1000, r#"[[6,4,"Bold"]]"#);
        assert_eq!(
            db.load_messages_page("+1", 10, 0).unwrap()[0].style_ranges,
            vec![(6, 10, StyleType::Bold)]
        );
    }

    /// Stored ranges are validated against the stored body on read: a
    /// corrupt or legacy row loads with no (or fewer) styles, never a range
    /// the renderer would slice out of bounds or inside a character.
    #[rstest]
    #[case::valid("hello bold", r#"[[6,4,"Bold"]]"#, vec![(6, 10, StyleType::Bold)])]
    #[case::two_ranges(
        "hello bold",
        r#"[[0,5,"Italic"],[6,4,"Spoiler"]]"#,
        vec![(0, 5, StyleType::Italic), (6, 10, StyleType::Spoiler)]
    )]
    #[case::not_json("hello bold", "not json", vec![])]
    #[case::wrong_shape("hello bold", r#"{"start":0}"#, vec![])]
    #[case::unknown_style("hello bold", r#"[[0,5,"Blink"]]"#, vec![])]
    #[case::negative("hello bold", r#"[[-1,5,"Bold"]]"#, vec![])]
    #[case::past_the_end("hello bold", r#"[[6,40,"Bold"]]"#, vec![])]
    #[case::start_past_the_end("hello bold", r#"[[11,0,"Bold"]]"#, vec![])]
    #[case::empty_range("hello bold", r#"[[3,0,"Bold"]]"#, vec![])]
    #[case::overflow("hello bold", r#"[[18446744073709551615,2,"Bold"]]"#, vec![])]
    #[case::keeps_valid_drops_bad(
        "hello bold",
        r#"[[0,5,"Italic"],[6,40,"Bold"]]"#,
        vec![(0, 5, StyleType::Italic)]
    )]
    // "h\u{e9}llo": é occupies bytes 1..3, so 2 is inside it.
    #[case::start_inside_char("h\u{e9}llo bold", r#"[[2,3,"Bold"]]"#, vec![])]
    #[case::end_inside_char("h\u{e9}llo bold", r#"[[0,2,"Bold"]]"#, vec![])]
    #[case::multibyte_ok(
        "h\u{e9}llo bold",
        r#"[[0,6,"Bold"]]"#,
        vec![(0, 6, StyleType::Bold)]
    )]
    fn stored_style_ranges_are_validated_on_load(
        db: Database,
        #[case] body: &str,
        #[case] json: &str,
        #[case] expected: Vec<(usize, usize, StyleType)>,
    ) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "2026-01-01T00:00:00Z",
            body,
            false,
            None,
            1000,
        )
        .unwrap();
        set_stored_styles(&db, 1000, json);
        let msgs = db.load_messages_page("+1", 10, 0).unwrap();
        assert_eq!(msgs.len(), 1, "the row itself always loads");
        assert_eq!(msgs[0].style_ranges, expected);
        for &(s, e, _) in &msgs[0].style_ranges {
            let _ = &msgs[0].body[s..e]; // must not panic
        }
    }

    /// #942: only those of the deleted message, although a second member
    /// wrote in the same millisecond.
    #[rstest]
    fn mark_message_deleted_removes_its_reactions(db: Database) {
        db.upsert_conversation("g", "Club", true).unwrap();
        for sender in ["+1", "+2"] {
            db.insert_message_full(
                "g",
                sender,
                "t",
                "hi",
                false,
                None,
                1000,
                sender,
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
            .unwrap();
        }
        for author in ["+1", "+2"] {
            db.upsert_reaction("g", 1000, author, "+3", "👍").unwrap();
        }
        let left = |db: &Database| -> Vec<String> {
            let reactions = db.load_reactions("g").unwrap();
            reactions
                .into_iter()
                .map(|(_, author, ..)| author)
                .collect()
        };
        let by = |id: &str| RowAuthor::Ids(vec![id.to_string()]);
        db.mark_message_deleted("g", 1000, &by("+1")).unwrap();
        assert_eq!(left(&db), ["+2"]);
        // The last one at that time takes along what names it by another id.
        db.upsert_reaction("g", 1000, "u-2", "+4", "👍").unwrap();
        db.mark_message_deleted("g", 1000, &by("+2")).unwrap();
        assert!(left(&db).is_empty());

        // Left behind by an older version.
        db.upsert_reaction("g", 1000, "+1", "+3", "👍").unwrap();
        let messages = db.load_messages_page("g", 10, 0).unwrap();
        assert!(
            messages
                .iter()
                .all(|m| m.is_deleted && m.reactions.is_empty())
        );
    }

    #[rstest]
    fn mark_message_deleted_clears_style_ranges(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message("+1", "Alice", "t", "hello bold", false, None, 1000)
            .unwrap();
        set_stored_styles(&db, 1000, r#"[[6,4,"Bold"]]"#);
        // A legacy row (no sender_id) matches any author.
        db.mark_message_deleted("+1", 1000, &RowAuthor::Me).unwrap();
        assert_eq!(stored_styles(&db, 1000), None);
    }

    #[rstest]
    fn style_ranges_store_as_start_len_json_and_edits_replace_them(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        let styles = [(6, 10, StyleType::Bold), (0, 5, StyleType::Monospace)];
        db.insert_message_full(
            "+1",
            "Alice",
            "2026-01-01T00:00:00Z",
            "hello bold",
            false,
            None,
            1000,
            "+1",
            None,
            None,
            None,
            0,
            0,
            0,
            &styles,
            false,
        )
        .unwrap();
        assert_eq!(
            stored_styles(&db, 1000).as_deref(),
            Some(r#"[[6,4,"Bold"],[0,5,"Monospace"]]"#),
            "compact [start, len, style], byte offsets"
        );
        assert_eq!(
            db.load_messages_page("+1", 10, 0).unwrap()[0].style_ranges,
            styles.to_vec()
        );

        let alice = RowAuthor::Ids(vec!["+1".to_string()]);
        db.update_message_body(
            "+1",
            1000,
            &alice,
            "new text",
            &[(4, 8, StyleType::Italic)],
            None,
        )
        .unwrap();
        assert_eq!(
            db.load_messages_page("+1", 10, 0).unwrap()[0].style_ranges,
            vec![(4, 8, StyleType::Italic)]
        );

        db.update_message_body("+1", 1000, &alice, "plain", &[], None)
            .unwrap();
        assert_eq!(stored_styles(&db, 1000), None, "unstyled edit clears");
    }

    #[rstest]
    fn update_message_body_replaces_and_clears_raw_mentions(db: Database) {
        // #867: an edit stores the new body's raw text + mentions, or
        // clears the old ones, so a mention rebuild never restores the
        // pre-edit text.
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message_full(
            "+1",
            "Alice",
            "2025-01-01T00:00:00Z",
            "@Bob old",
            false,
            None,
            1000,
            "+1",
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
        let alice = RowAuthor::Ids(vec!["+1".to_string()]);
        let bob = Mention {
            start: 0,
            length: 1,
            uuid: "uuid-bob".to_string(),
        };
        db.upsert_message_mentions(
            "+1",
            1000,
            &alice,
            "\u{FFFC} old",
            std::slice::from_ref(&bob),
        )
        .unwrap();

        let moved = Mention { start: 4, ..bob };
        db.update_message_body(
            "+1",
            1000,
            &alice,
            "new @Bob",
            &[],
            Some(("new \u{FFFC}", std::slice::from_ref(&moved))),
        )
        .unwrap();
        let row = &db.load_messages_page("+1", 10, 0).unwrap()[0];
        assert_eq!(row.body_raw.as_deref(), Some("new \u{FFFC}"));
        assert_eq!(row.mentions, vec![moved]);

        db.update_message_body("+1", 1000, &alice, "no mention", &[], None)
            .unwrap();
        let row = &db.load_messages_page("+1", 10, 0).unwrap()[0];
        assert_eq!(row.body_raw, None);
        assert!(row.mentions.is_empty());
    }

    // --- #866: attachment rows (v21) and row-scoped updates ---

    fn is_attachment_by_body(db: &Database) -> Vec<(String, i64, Option<String>)> {
        db.conn
            .prepare("SELECT body, is_attachment, body_raw FROM messages ORDER BY rowid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    #[test]
    fn upgrade_from_v20_flags_attachment_rows_and_clears_their_mention_data() {
        let db = db_at_version(20);
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        let rows: [(&str, i64); 9] = [
            // The text row of a message with mentions...
            ("@Bob look", 0),
            // ...whose attachment row got the same raw body (#866).
            ("[image: a.png](file:///dl/a.png)", 0),
            ("[image: b.png]", 0),
            ("[attachment: x.pdf](file:///dl/x.pdf)", 0),
            ("[voice \u{25b6} v.ogg 0:03](file:///dl/v.ogg)", 0),
            // A locally sent attachment with a caption: one row, the text.
            ("[image: c.png] caption", 0),
            ("[deleted]", 0),
            ("plain [image: in the middle]", 0),
            ("[image: sys]", 1),
        ];
        for (seq, (body, is_system)) in rows.into_iter().enumerate() {
            db.conn
                .execute(
                    "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id,
                                           timestamp_ms, is_system, body_raw, mentions_json,
                                           entry_seq)
                     VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', ?1, '+1', 1000, ?2,
                             '\u{FFFC} look', '[]', ?3)",
                    params![body, is_system, seq as i64],
                )
                .unwrap();
        }

        db.migrate().unwrap();

        let v: i64 = db
            .conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v as usize, MIGRATIONS.len());
        let raw = Some("\u{FFFC} look".to_string());
        let got = is_attachment_by_body(&db);
        let expected: Vec<(String, i64, Option<String>)> = vec![
            ("@Bob look".into(), 0, raw.clone()),
            ("[image: a.png](file:///dl/a.png)".into(), 1, None),
            ("[image: b.png]".into(), 1, None),
            ("[attachment: x.pdf](file:///dl/x.pdf)".into(), 1, None),
            (
                "[voice \u{25b6} v.ogg 0:03](file:///dl/v.ogg)".into(),
                1,
                None,
            ),
            ("[image: c.png] caption".into(), 0, raw.clone()),
            ("[deleted]".into(), 0, raw.clone()),
            ("plain [image: in the middle]".into(), 0, raw.clone()),
            ("[image: sys]".into(), 0, raw),
        ];
        assert_eq!(got, expected);
        // The loader carries the flag.
        let flags: Vec<bool> = db
            .load_messages_page("+1", 20, 0)
            .unwrap()
            .iter()
            .filter(|m| !m.is_system)
            .map(|m| m.is_attachment)
            .collect();
        assert_eq!(
            flags,
            vec![false, true, true, true, true, false, false, false]
        );
    }

    /// Rows at one (conversation, timestamp) covering every kind the
    /// author scope distinguishes. Bodies are unique so they name the row.
    fn seed_scope_rows(db: &Database) {
        db.upsert_conversation("g", "Group", true).unwrap();
        // (body, sender, sender_id, status, is_attachment, entry_seq)
        type Row<'a> = (&'a str, &'a str, &'a str, Option<MessageStatus>, bool, i64);
        let rows: [Row; 8] = [
            ("a text", "Alice", "+1", None, false, 0),
            ("a image", "Alice", "+1", None, true, 1),
            ("a by uuid", "Alice", "uuid-a", None, false, 0),
            ("b text", "Bob", "+2", None, false, 0),
            ("me text", "you", "+10", Some(MessageStatus::Sent), false, 0),
            ("me image", "you", "+10", Some(MessageStatus::Sent), true, 1),
            ("legacy", "Alice", "", None, false, 0),
            ("legacy image", "Alice", "", None, true, 0),
        ];
        for (body, sender, sender_id, status, is_attachment, seq) in rows {
            db.insert_message_full(
                "g",
                sender,
                "2026-01-01T00:00:00Z",
                body,
                false,
                status,
                1000,
                sender_id,
                None,
                None,
                None,
                0,
                0,
                seq,
                &[],
                is_attachment,
            )
            .unwrap()
            .expect("row inserted");
        }
        db.insert_message("g", "", "2026-01-01T00:00:00Z", "sys", true, None, 1000)
            .unwrap();
        // Another timestamp: never selected.
        db.insert_message_full(
            "g",
            "Alice",
            "2026-01-01T00:00:00Z",
            "a later",
            false,
            None,
            2000,
            "+1",
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
    }

    fn sql_selected(db: &Database, author: &RowAuthor, text_only: bool) -> Vec<String> {
        let sql = format!(
            "SELECT body FROM messages
             WHERE conversation_id = ?1 AND timestamp_ms = ?2 AND {} ORDER BY rowid",
            author.where_sql(text_only, 3)
        );
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&"g", &1000_i64];
        args.extend(author.ids().iter().map(|id| id as &dyn rusqlite::ToSql));
        db.conn
            .prepare(&sql)
            .unwrap()
            .query_map(args.as_slice(), |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    }

    #[rstest]
    #[case::me(RowAuthor::Me, false, &["me text", "me image", "legacy", "legacy image"])]
    #[case::me_text(RowAuthor::Me, true, &["me text", "legacy", "legacy image"])]
    #[case::alice_both_ids(
        RowAuthor::Ids(vec!["+1".into(), "uuid-a".into()]),
        false,
        &["a text", "a image", "a by uuid", "legacy", "legacy image"]
    )]
    #[case::alice_text(
        RowAuthor::Ids(vec!["+1".into()]),
        true,
        &["a text", "legacy", "legacy image"]
    )]
    #[case::bob(RowAuthor::Ids(vec!["+2".into()]), false, &["b text", "legacy", "legacy image"])]
    #[case::legacy_row(RowAuthor::Ids(vec![String::new()]), true, &["legacy", "legacy image"])]
    #[case::no_ids(RowAuthor::Ids(vec![]), false, &["legacy", "legacy image"])]
    fn row_author_scope_is_the_same_in_memory_and_in_sql(
        db: Database,
        #[case] author: RowAuthor,
        #[case] text_only: bool,
        #[case] expected: &[&str],
    ) {
        seed_scope_rows(&db);
        let in_memory: Vec<String> = db
            .load_messages_page("g", 50, 0)
            .unwrap()
            .into_iter()
            .filter(|m| m.timestamp_ms == 1000 && author.owns(m, text_only))
            .map(|m| m.body)
            .collect();
        assert_eq!(in_memory, expected);
        assert_eq!(sql_selected(&db, &author, text_only), expected);
    }

    #[rstest]
    fn scoped_updates_touch_only_their_rows(db: Database) {
        seed_scope_rows(&db);
        let alice = RowAuthor::Ids(vec!["+1".to_string()]);
        let bob = RowAuthor::Ids(vec!["+2".to_string()]);
        let bodies = |db: &Database| -> Vec<String> {
            db.load_messages_page("g", 50, 0)
                .unwrap()
                .into_iter()
                .map(|m| m.body)
                .collect()
        };

        db.update_message_body("g", 1000, &alice, "a edited", &[], None)
            .unwrap();
        db.upsert_message_mentions("g", 1000, &bob, "\u{FFFC} raw", &[])
            .unwrap();
        db.mark_message_deleted("g", 1000, &RowAuthor::Me).unwrap();
        db.update_mention_body("g", 2000, &alice, "a later resolved", &[])
            .unwrap();

        assert_eq!(
            bodies(&db),
            vec![
                "a edited",
                "a image",
                "a by uuid",
                "b text",
                "[deleted]",
                "[deleted]",
                "[deleted]",
                "[deleted]",
                "sys",
                "a later resolved",
            ]
        );
        let loaded = db.load_messages_page("g", 50, 0).unwrap();
        let raw: Vec<Option<&str>> = loaded.iter().map(|m| m.body_raw.as_deref()).collect();
        assert_eq!(raw[3], Some("\u{FFFC} raw"), "Bob's text row");
        assert_eq!(
            raw.iter().filter(|r| r.is_some()).count(),
            1,
            "no other row gets Bob's raw body (the legacy rows were deleted after)"
        );
        let edited: Vec<bool> = loaded.iter().map(|m| m.is_edited).collect();
        assert_eq!(
            edited,
            vec![
                true, false, false, false, false, false, true, true, false, false
            ],
            "an edit marks; a mention rebuild does not"
        );
    }

    #[rstest]
    fn message_authors_lists_every_author_at_the_timestamp(db: Database) {
        seed_scope_rows(&db);
        let mut authors = db.message_authors("g", 1000).unwrap();
        authors.sort();
        assert_eq!(
            authors,
            vec![
                ("Alice".to_string(), String::new(), false),
                ("Alice".to_string(), "+1".to_string(), false),
                ("Alice".to_string(), "uuid-a".to_string(), false),
                ("Bob".to_string(), "+2".to_string(), false),
                ("you".to_string(), "+10".to_string(), true),
            ]
        );
    }

    #[test]
    fn thumb_index_lru_order_take_by_src_and_clear() {
        let db = Database::open_in_memory().unwrap();
        db.thumb_touch("b", "/s/2.jpg", 20, 200).unwrap();
        db.thumb_touch("a", "/s/1.jpg", 10, 100).unwrap();
        db.thumb_touch("c", "/s/1.jpg", 30, 100).unwrap();
        let keys: Vec<String> = db
            .thumb_rows_lru()
            .unwrap()
            .into_iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, vec!["a", "c", "b"], "oldest first, ties by key");
        assert_eq!(db.thumb_total_bytes().unwrap(), 60);

        let mut taken = db.thumb_take_by_src(&["/s/1.jpg".to_string()]).unwrap();
        taken.sort();
        assert_eq!(taken, vec!["a", "c"]);
        // A sweep verdict loses to a use after its snapshot.
        db.thumb_touch("b", "/s/2.jpg", 20, 300).unwrap();
        db.thumb_delete_unused_since(&["b".to_string()], 250)
            .unwrap();
        assert_eq!(db.thumb_rows_lru().unwrap().len(), 1);
        assert_eq!(db.thumb_clear().unwrap(), 20);
        assert!(db.thumb_rows_lru().unwrap().is_empty());
    }

    #[test]
    fn file_ref_rows_select_expired_message_and_conversation_rows() {
        let db = Database::open_in_memory().unwrap();
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.upsert_conversation("+2", "Bob", false).unwrap();
        db.insert_message(
            "+1",
            "Alice",
            "t",
            "[image: a.png](file:///dl/a.png)",
            false,
            None,
            1000,
        )
        .unwrap();
        db.insert_message("+1", "Alice", "t", "plain text", false, None, 2000)
            .unwrap();
        db.insert_message(
            "+2",
            "Bob",
            "t",
            "[image: b.png](file:///dl/b.png)",
            false,
            None,
            3000,
        )
        .unwrap();
        assert_eq!(db.conversation_file_ref_rows("+1").unwrap().len(), 1);
        assert_eq!(db.message_file_ref_rows("+2", 3000).unwrap().len(), 1);
        assert!(db.message_file_ref_rows("+1", 2000).unwrap().is_empty());
        assert!(db.expired_file_ref_rows(i64::MAX).unwrap().is_empty());
    }

    #[test]
    fn take_attachment_files_waits_for_the_last_live_row() {
        // Fully migrated: the Database API writes the current schema (the
        // v20 style_ranges column included), so a v18-only file can't take
        // its inserts.
        let db = Database::open_in_memory().unwrap();
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message("+1", "Alice", "t", "hi", false, None, 1000)
            .unwrap();
        db.record_attachment_files("+1", 1000, &["/dl/a.png".to_string()])
            .unwrap();

        assert!(
            db.take_attachment_files("+1", 1000).unwrap().is_empty(),
            "a live row of the message remains"
        );
        db.mark_message_deleted("+1", 1000, &RowAuthor::Me).unwrap();
        assert_eq!(
            db.take_attachment_files("+1", 1000).unwrap(),
            vec!["/dl/a.png".to_string()]
        );
        assert!(db.take_attachment_files("+1", 1000).unwrap().is_empty());
    }

    // --- U6 (#640): incoming-message dedup index ---

    // Upgrade-day path for the v16 migration: a populated messages table with
    // a legitimate multi-entry message (body + attachment rows share conv,
    // sender_id, and timestamp) AND a pre-existing true duplicate. The
    // migration must build the index without deleting anything: entry_seq
    // backfills by rowid, making every existing row unique under the new key.
    #[test]
    fn upgrade_from_v15_backfills_entry_seq_and_builds_dedup_index() {
        let db = db_at_version(15);
        db.conn
            .execute(
                "INSERT INTO conversations (id, name, is_group) VALUES ('+1', 'Alice', 0)",
                [],
            )
            .unwrap();
        for body in ["hello", "[attachment: photo.jpg]", "hello"] {
            // Third row simulates a historical replay of the body row.
            db.conn
                .execute(
                    "INSERT INTO messages (conversation_id, sender, timestamp, body, sender_id, timestamp_ms)
                     VALUES ('+1', 'Alice', '2026-01-01T00:00:00Z', ?1, '+1', 1000)",
                    params![body],
                )
                .unwrap();
        }

        db.migrate().unwrap();

        // All three rows survive (a wrong dedup is unrecoverable; historical
        // duplicates are only cosmetic), numbered by insertion order.
        let seqs: Vec<i64> = db
            .conn
            .prepare("SELECT entry_seq FROM messages ORDER BY rowid")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(seqs, vec![0, 1, 2]);

        // The index now enforces idempotency: a post-migration replay of the
        // first entry is conflict-skipped, not inserted and not an error.
        let replay = db
            .insert_message_full(
                "+1",
                "Alice",
                "2026-01-01T00:00:00Z",
                "hello",
                false,
                None,
                1000,
                "+1",
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
            .unwrap();
        assert!(replay.is_none(), "replayed entry must be conflict-skipped");
        // A genuinely new entry_seq still inserts.
        let new_entry = db
            .insert_message_full(
                "+1",
                "Alice",
                "2026-01-01T00:00:00Z",
                "[attachment: second.jpg]",
                false,
                None,
                1000,
                "+1",
                None,
                None,
                None,
                0,
                0,
                3,
                &[],
                true,
            )
            .unwrap();
        assert!(new_entry.is_some());
    }

    // Outgoing rows stay OUTSIDE the dedup index so the #480 send-confirm
    // timestamp rewrite can land on a timestamp an incoming row already
    // occupies (sender-chosen clocks collide across senders routinely).
    #[rstest]
    fn outgoing_rewrite_onto_incoming_timestamp_succeeds(db: Database) {
        db.upsert_conversation("+1", "Alice", false).unwrap();
        db.insert_message_full(
            "+1",
            "Alice",
            "t",
            "incoming",
            false,
            None,
            5000,
            "+1",
            None,
            None,
            None,
            0,
            0,
            0,
            &[],
            false,
        )
        .unwrap();
        // Outgoing row at a local timestamp, then rewritten to 5000.
        db.insert_message(
            "+1",
            "you",
            "t",
            "mine",
            false,
            Some(MessageStatus::Sending),
            4900,
        )
        .unwrap();
        db.update_message_timestamp_ms("+1", 4900, 5000, MessageStatus::Sent.to_i32())
            .unwrap();
        let count: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE timestamp_ms = 5000",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 2, "incoming and rewritten outgoing rows coexist");
    }

    // Connection topology settled by U6: a second connection (the future
    // native adapter's durable-insert path, #640 U11) inserting while the
    // main connection holds an open drain batch must queue on busy_timeout
    // and succeed once the batch commits -- never error with SQLITE_BUSY.
    #[test]
    fn adapter_connection_insert_queues_behind_main_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dedup-test.db");
        let main_db = Database::open(&path).unwrap();
        main_db.upsert_conversation("+1", "Alice", false).unwrap();
        let adapter_db = Database::open(&path).unwrap();

        main_db.begin_batch();
        main_db
            .insert_message("+1", "Alice", "t", "from main", false, None, 1000)
            .unwrap();

        let handle = std::thread::spawn(move || {
            adapter_db.insert_message_full(
                "+1",
                "Bob",
                "t",
                "from adapter",
                false,
                None,
                2000,
                "+2",
                None,
                None,
                None,
                0,
                0,
                0,
                &[],
                false,
            )
        });
        // Let the adapter thread hit the write lock, then release it.
        std::thread::sleep(std::time::Duration::from_millis(100));
        main_db.commit_batch();

        let inserted = handle.join().unwrap().unwrap();
        assert!(
            inserted.is_some(),
            "adapter insert must succeed after the batch commits"
        );
        let count: i64 = main_db
            .conn
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    /// #791: SQLite 3.51.1 (bundled by libsqlite3-sys 0.36) has an ABBA
    /// lock-order inversion in its unix VFS: closing the last connection of
    /// a WAL database takes the inode lock and then the global VFS mutex
    /// (`unixIsSharingShmNode`), while `unixClose` takes them the other way
    /// round. Two connections to the same file closing at the same time can
    /// deadlock the whole process (every later open queues on the global
    /// mutex). Fixed upstream in SQLite 3.51.2. This stresses exactly that
    /// path and fails, instead of hanging, if the deadlock happens.
    #[test]
    fn concurrent_wal_closes_do_not_deadlock() {
        const THREADS: usize = 4;
        const ROUNDS: usize = 500;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("close-race.db");
        drop(Database::open(&path).unwrap()); // create + migrate once, WAL on
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..THREADS {
            let path = path.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    let conn = Connection::open(&path).unwrap();
                    conn.busy_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    conn.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
                    let _: i64 = conn
                        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
                        .unwrap();
                    drop(conn);
                }
                let _ = tx.send(());
            });
        }
        drop(tx);
        for done in 0..THREADS {
            // Deadlocked threads never report; they're leaked, the test fails.
            if rx.recv_timeout(std::time::Duration::from_secs(20)).is_err() {
                panic!(
                    "{} of {THREADS} threads stuck closing WAL connections: \
                     SQLite unix-VFS close deadlock (#791), SQLite {}",
                    THREADS - done,
                    rusqlite::version()
                );
            }
        }
    }

    /// #776: the bundled SQLite must carry the fixes for RUSTSEC-2026-0459
    /// (< 3.54) and the #791 VFS deadlock (< 3.51.2).
    #[test]
    fn bundled_sqlite_is_at_least_3_54() {
        assert!(
            rusqlite::version_number() >= 3_054_000,
            "bundled SQLite {} is older than 3.54.0",
            rusqlite::version()
        );
    }
}
