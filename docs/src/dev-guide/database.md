# Database Schema

siggy uses SQLite with WAL (Write-Ahead Logging) mode for safe concurrent
reads/writes. The database file is stored alongside the config file.

## Tables

### `schema_version`

Tracks the current migration version.

```sql
CREATE TABLE schema_version (
    version INTEGER NOT NULL
);
```

### `conversations`

One row per conversation (1:1 or group).

```sql
CREATE TABLE conversations (
    id                TEXT PRIMARY KEY,      -- phone number or group ID
    name              TEXT NOT NULL,         -- display name
    is_group          INTEGER NOT NULL DEFAULT 0,
    created_at        TEXT NOT NULL DEFAULT (datetime('now')),
    muted             INTEGER NOT NULL DEFAULT 0,  -- added in migration v2
    expiration_timer  INTEGER NOT NULL DEFAULT 0,  -- disappearing msg seconds (v7)
    accepted          INTEGER NOT NULL DEFAULT 1,  -- message request state (v8)
    blocked           INTEGER NOT NULL DEFAULT 0,  -- blocked state (v9)
    mute_expires_at   TEXT,                        -- timed mute expiry, RFC 3339 (v14)
    archived          INTEGER NOT NULL DEFAULT 0   -- hidden from sidebar (v15)
);
```

The `id` is a phone number (E.164 format) for 1:1 conversations or a
base64-encoded group ID for groups.

### `messages`

All messages, ordered by insertion rowid.

```sql
CREATE TABLE messages (
    rowid           INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL REFERENCES conversations(id),
    sender          TEXT NOT NULL,       -- sender display name or empty for system
    timestamp       TEXT NOT NULL,       -- RFC 3339 timestamp
    body            TEXT NOT NULL,       -- message text
    is_system       INTEGER NOT NULL DEFAULT 0,
    status          INTEGER NOT NULL DEFAULT 0,    -- MessageStatus enum (v3)
    timestamp_ms    INTEGER NOT NULL DEFAULT 0,    -- server epoch ms (v3)
    is_edited       INTEGER NOT NULL DEFAULT 0,    -- edited flag (v6)
    is_deleted      INTEGER NOT NULL DEFAULT 0,    -- deleted flag (v6)
    quote_author    TEXT,                           -- quoted reply author (v6)
    quote_body      TEXT,                           -- quoted reply body (v6)
    quote_ts_ms     INTEGER,                        -- quoted reply timestamp (v6)
    sender_id            TEXT NOT NULL DEFAULT '',       -- sender phone number (v6)
    expires_in_seconds   INTEGER NOT NULL DEFAULT 0,    -- disappearing timer (v7)
    expiration_start_ms  INTEGER NOT NULL DEFAULT 0,    -- timer start epoch ms (v7)
    pinned               INTEGER NOT NULL DEFAULT 0,    -- pinned flag (v10)
    poll_data            TEXT,                           -- serialized poll JSON (v11)
    link_preview         TEXT,                           -- serialized preview JSON (v12)
    body_raw             TEXT,                           -- body with mention placeholders (v13)
    mentions_json        TEXT,                           -- serialized mention ranges (v13)
    entry_seq            INTEGER NOT NULL DEFAULT 0,    -- row number within one message (v16)
    style_ranges         TEXT,                           -- text styles JSON, NULL = none (v20)
    is_attachment        INTEGER NOT NULL DEFAULT 0     -- attachment row, not the text row (v21)
);

CREATE INDEX idx_messages_conv_ts ON messages(conversation_id, timestamp);
CREATE INDEX idx_messages_conv_ts_ms ON messages(conversation_id, timestamp_ms);
CREATE UNIQUE INDEX idx_messages_incoming_dedup                    -- replay dedup (v16)
    ON messages(conversation_id, sender_id, timestamp_ms, entry_seq)
    WHERE sender <> 'you' AND sender_id <> '';
```

One incoming message persists as several rows (the body plus one row per
attachment) sharing `(conversation_id, sender_id, timestamp_ms)`;
`entry_seq` numbers them in insertion order. The partial unique index makes
replayed envelopes (reconnect redelivery) conflict-skip instead of
duplicating, while outgoing rows stay outside it because the send-confirm
flow rewrites their `timestamp_ms`.

Only rows with `is_attachment = 1` name a local file, as
`[image: label](file:///...)`; the body of any other row is plain text. See
`attachment_path.rs` for where that file may be.

System messages (`is_system = 1`) are used for join/leave notifications and
are excluded from unread counts.

### `message_revisions`

The timestamps of a message's edits (v22, #915).

```sql
CREATE TABLE message_revisions (
    message_rowid  INTEGER NOT NULL REFERENCES messages(rowid) ON DELETE CASCADE,
    revision_ts_ms INTEGER NOT NULL,       -- the edit's own timestamp
    PRIMARY KEY (message_rowid, revision_ts_ms)
) WITHOUT ROWID;

CREATE INDEX idx_message_revisions_ts ON message_revisions(revision_ts_ms);
```

An edited message keeps its original `timestamp_ms`, but later edits, deletes,
receipts, reactions, quotes, pins, votes and reads may name any revision of
it. `Database::original_timestamp()` turns such a timestamp into the message's
own, and `latest_timestamp()` gives the one to name it by in a request. Code
should reach both through `handlers/revisions.rs`.

- The author and conversation come from the message's row (its text row, if it
  has several), so they are never stored twice.
- Revisions are deleted with their message by the foreign key.
- A message edited before v22 has no revisions stored. Only its original
  timestamp names it until it is edited again.

### `reactions`

Emoji reactions on messages. One reaction per sender per message, with
the latest emoji replacing any previous one.

```sql
CREATE TABLE reactions (
    rowid           INTEGER PRIMARY KEY AUTOINCREMENT,
    conversation_id TEXT NOT NULL,
    target_ts_ms    INTEGER NOT NULL,     -- timestamp of the reacted-to message
    target_author   TEXT NOT NULL,         -- author of the reacted-to message
    emoji           TEXT NOT NULL,
    sender          TEXT NOT NULL,         -- who sent this reaction
    UNIQUE(conversation_id, target_ts_ms, target_author, sender)
);

CREATE INDEX idx_reactions_target ON reactions(conversation_id, target_ts_ms);
```

### `poll_votes`

Votes on poll messages, one row per voter per poll (v11).

```sql
CREATE TABLE poll_votes (
    conv_id        TEXT NOT NULL,
    poll_timestamp INTEGER NOT NULL,
    voter          TEXT NOT NULL,
    voter_name     TEXT,
    option_indexes TEXT NOT NULL,
    vote_count     INTEGER NOT NULL DEFAULT 1,
    UNIQUE(conv_id, poll_timestamp, voter)
);
```

### `read_markers`

Tracks the last-read message per conversation for unread counting.

```sql
CREATE TABLE read_markers (
    conversation_id TEXT PRIMARY KEY REFERENCES conversations(id),
    last_read_rowid INTEGER NOT NULL DEFAULT 0
);
```

Unread count = incoming messages with `rowid > last_read_rowid`, excluding
system messages and your own sent messages. `/unread` moves the marker back
so the newest incoming message counts as unread again.

### `attachment_files`

Provenance for attachment cleanup (v18, #787): one row per file siggy itself
copied into the download directory, keyed to the message it was copied for.

```sql
CREATE TABLE attachment_files (
    path            TEXT NOT NULL PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    timestamp_ms    INTEGER NOT NULL
);

CREATE INDEX idx_attachment_files_msg ON attachment_files(conversation_id, timestamp_ms);
```

- A row is written only when `parse_attachment` actually copied the file for
  this message (`Attachment::created_by_siggy`, or
  `LinkPreview::image_created_by_siggy` for preview images), and only when the
  message is newly persisted, not on a replay. `INSERT OR IGNORE`: the first
  owner of a path keeps it.
- When the message expires or its sender remotely deletes it, its rows are
  removed (`take_attachment_files`, once no live row of the message is left)
  and their paths become the only cleanup candidates. A candidate is deleted
  only if it is also a regular file inside the download directory and no
  surviving message row still references it.
- Message bodies are never a source of candidates: they are sender-controlled,
  and a received attachment can reuse an existing file of the same name.
- Files received before v18 have no row, so they are never deleted.
- No foreign key: no other table cascades from `conversations`. Deleting a
  conversation, here or on another device, or "delete for me" leaves the rows
  in place.

### `missing_files`

Files of received messages that aren't here yet (v26, #1058; native backend
only). Each row belongs to the message row that shows the file's placeholder.

```sql
CREATE TABLE missing_files (
    message_rowid INTEGER PRIMARY KEY REFERENCES messages(rowid) ON DELETE CASCADE,
    sender_aci    TEXT NOT NULL,
    timestamp_ms  INTEGER NOT NULL,
    position      INTEGER NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0,
    next_try_ms   INTEGER NOT NULL DEFAULT 0
);
```

- `sender_aci`, `timestamp_ms` and `position` say which file of which message
  in presage's store it is. What it takes to download the file, its key
  included, is only there.
- While a message has a row here, presage's store keeps its copy of it. All
  other copies there are deleted as soon as siggy has stored the message
  ([#1059](https://github.com/johnsideserf/siggy/issues/1059),
  `backend/native/copies.rs`).
- A row is removed when the file is saved, when Signal doesn't have it any
  more, when it is damaged, and 45 days after the message. Otherwise it is
  tried again at `next_try_ms`, and whenever siggy connects.
- It goes with its message, and when the sender deletes that.

### `outgoing_attachments`

The file attached to a message of ours that isn't sent yet (v23, #812). The
Resend action attaches it again.

```sql
CREATE TABLE outgoing_attachments (
    message_rowid INTEGER PRIMARY KEY REFERENCES messages(rowid) ON DELETE CASCADE,
    path          TEXT NOT NULL
);
```

- The path is recorded when the message is sent, never read from its body:
  the body is typed text, and a pasted `file://` URI must not become an
  attachment.
- The row is deleted once the message is sent or deleted for everyone. The
  foreign key deletes it when the message row goes.

### `image_thumbs`

Index of the on-disk image thumbnail cache (v19, #788, `src/thumb_cache.rs`):
one row per `<key>.png` in the account's cache directory
(`<cache_dir>/siggy/thumbs/<hash of the DB path>/`).

```sql
CREATE TABLE image_thumbs (
    key          TEXT PRIMARY KEY,
    src_path     TEXT NOT NULL,
    bytes        INTEGER NOT NULL,
    last_used_ms INTEGER NOT NULL
);

CREATE INDEX idx_image_thumbs_src ON image_thumbs(src_path);
```

- `key` hashes the original's canonical path, size and mtime, the render caps
  and a format version, so an edited original gets a new key.
- The file system decides hits (the render task checks the file exists); this
  table is the LRU order (`last_used_ms`, never filesystem atime) and the size
  total for the `image_cache_max_mb` cap. Rows are written on the UI thread
  when a render reports the thumbnail it used or wrote.
- `src_path` is the original as the message refers to it, so the thumbnails of
  a message's images are evicted when it expires, is remotely deleted, or its
  conversation is deleted, and with every file `remove_attachment_files`
  deletes.
- A startup sweep drops rows whose file is missing, files with no row, and
  thumbnails whose original is gone, then applies the cap.

## Migrations

Migrations are version-based and run sequentially in `Database::migrate()`:

| Version | Changes |
|---|---|
| 1 | Initial schema: `conversations`, `messages`, `read_markers` tables |
| 2 | Add `muted` column to `conversations` |
| 3 | Add `status` and `timestamp_ms` columns to `messages` (delivery status tracking) |
| 4 | Create `reactions` table with unique constraint per sender per message |
| 5 | Add index on `messages(conversation_id, timestamp_ms)` for search performance |
| 6 | Add `is_edited`, `is_deleted`, `quote_author`, `quote_body`, `quote_ts_ms`, `sender_id` columns to `messages` |
| 7 | Add `expiration_timer` to `conversations` and `expires_in_seconds`, `expiration_start_ms` to `messages` |
| 8 | Add `accepted` column to `conversations` (message request tracking) |
| 9 | Add `blocked` column to `conversations` (block/unblock state) |
| 10 | Add `pinned` column to `messages` (pinned messages) |
| 11 | Add `poll_data` column to `messages` and create `poll_votes` table (polls) |
| 12 | Add `link_preview` column to `messages` (link preview persistence) |
| 13 | Add `body_raw` and `mentions_json` columns to `messages` (mention re-resolution) |
| 14 | Add `mute_expires_at` column to `conversations` (timed mutes) |
| 15 | Add `archived` column to `conversations` (archive) |
| 16 | Add `entry_seq` column to `messages` (backfilled per message key) and a partial unique index on incoming rows `(conversation_id, sender_id, timestamp_ms, entry_seq)` for replay deduplication |
| 17 | Create `native_journal` table (native backend receive journal; unused under signal-cli) |
| 18 | Create `attachment_files` table and its `(conversation_id, timestamp_ms)` index (attachment provenance for cleanup) |
| 19 | Create `image_thumbs` table and its `src_path` index (image thumbnail cache index) |
| 20 | Add `style_ranges` column to `messages` (text styles kept across restarts, [#852](https://github.com/johnsideserf/siggy/issues/852)) |
| 21 | Add `is_attachment` column to `messages`, backfilled from the body shape of existing attachment rows, and clear `body_raw`/`mentions_json` on those rows ([#866](https://github.com/johnsideserf/siggy/issues/866)) |
| 22 | Create `message_revisions` table and its `revision_ts_ms` index (timestamps of a message's edits, [#915](https://github.com/johnsideserf/siggy/issues/915)) |
| 23 | Create `outgoing_attachments` table (files of messages that aren't sent yet, [#812](https://github.com/johnsideserf/siggy/issues/812)) |
| 26 | Create `missing_files` table (files of received messages that aren't here yet, [#1058](https://github.com/johnsideserf/siggy/issues/1058)) |

Each migration is wrapped in a transaction. The `schema_version` table tracks
the current version.

## WAL mode

WAL mode is enabled on every connection:

```sql
PRAGMA journal_mode=WAL;
PRAGMA foreign_keys=ON;
```

WAL allows concurrent readers while a writer is active, preventing database
locks during normal operation.

## In-memory mode

When running with `--incognito`, `Database::open_in_memory()` is used instead
of `Database::open()`. The same schema and migrations apply, but everything
lives in memory and is lost on exit.
