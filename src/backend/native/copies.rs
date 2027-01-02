//! The copies that presage makes of messages (#1059).
//!
//! presage saves what it receives and sends in its own database, text and
//! all, and never deletes it. siggy stores every message itself, so there
//! would be a second copy of what has expired or was deleted. siggy needs
//! presage's copy only
//! - until it has stored the message: the server is told that a message has
//!   arrived before siggy gets to see it. So [`save`] puts what arrives in
//!   the [`INBOX`], [`done`] takes it out, and [`left`] is what a siggy that
//!   was killed didn't get to.
//! - while one of its files is missing (#1058): what a file is fetched by is
//!   nowhere else. [`done`] moves such a message to its chat, and
//!   [`run_cleaner`] deletes it once the app waits for none of its files. It
//!   does the same with everything that older versions left there.
//!
//! presage itself looks copies up only to delete them, and
//! [`GuardedStore`](super::guarded_store::GuardedStore) says that it has none.

use std::path::{Path, PathBuf};
use std::time::Duration;

use presage::libsignal_service::content::Content;
use presage::model::messages::Received;
use presage::store::{ContentsStore as _, MessagesQueryParams, Thread};
use presage_store_sqlite::{SqliteConnectOptions, SqliteStore, SqliteStoreError};
use rusqlite::{Connection, OpenFlags, params};

use crate::debug_log;
use crate::signal::types::SignalEvent;

use super::guarded_store::Use;

/// Where a message waits until siggy has stored it. No group has this key.
const INBOX_KEY: [u8; 32] = *b"siggy: received, not handled yet";
const INBOX: Thread = Thread::Group(INBOX_KEY);

/// presage wants to save a message that it has received or sent.
pub(super) async fn save(
    store: &SqliteStore,
    r#use: Use,
    message: Content,
) -> Result<(), SqliteStoreError> {
    match r#use {
        // The app stored it before it asked for it to be sent.
        Use::Sending => Ok(()),
        Use::Receiving => store.save_message(&INBOX, message).await,
    }
}

/// siggy has stored `item`, as `events`, or has no use for it.
pub(super) async fn done(store: &SqliteStore, item: &Received, events: &[SignalEvent]) {
    let Received::Content(content) = item else {
        return;
    };
    let waits = events.iter().any(|event| match event {
        SignalEvent::MessageReceived(message) | SignalEvent::PollCreated { message, .. } => {
            message.attachments.iter().any(|a| a.missing.is_some())
        }
        _ => false,
    });
    if waits && let Ok(chat) = Thread::try_from(&**content) {
        let moved = store.save_message(&chat, (**content).clone()).await;
        if let Err(e) = moved {
            debug_log::logf(format_args!("copies: not moved: {e}"));
            return;
        }
    }
    let at = content.metadata.client_timestamp.timestamp_millis();
    let mut store = store.clone();
    if let Err(e) = store.delete_message(&INBOX, at as u64).await {
        debug_log::logf(format_args!("copies: not deleted: {e}"));
    }
}

/// What arrived and siggy hasn't stored, the oldest first.
pub(super) async fn left(store: &SqliteStore) -> Vec<Content> {
    // Without a limit presage has the newest first, whatever is asked for.
    let all = MessagesQueryParams::from(..)
        .ascending()
        .limit(i64::MAX as u64);
    match store.messages(&INBOX, all).await {
        Ok(messages) => messages.flatten().collect(),
        Err(e) => {
            debug_log::logf(format_args!("copies: inbox not read: {e}"));
            Vec::new()
        }
    }
}

/// How often to look for copies that aren't needed any more.
const INTERVAL: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 2000 });
/// An old store can have very many. What arrives is handled in between.
const STEP: i64 = 100;
const PAUSE: Duration = Duration::from_millis(20);

/// Delete the copies that no missing file needs, for as long as siggy runs.
pub(super) async fn run_cleaner(store_file: PathBuf, siggy_db: PathBuf) {
    let mut cleaner = None;
    loop {
        let step = match &mut cleaner {
            Some(cleaner) => Cleaner::step(cleaner),
            None => Cleaner::open(&store_file, &siggy_db).map(|opened| {
                cleaner = Some(opened);
                true
            }),
        };
        let has_more = step.unwrap_or_else(|e| {
            // Mostly because presage is writing. Without the error's text,
            // which can have the path and so the phone number in it.
            let code = e.sqlite_error_code();
            debug_log::logf(format_args!("copies: cleanup failed: {code:?}"));
            false
        });
        tokio::time::sleep(if has_more { PAUSE } else { INTERVAL }).await;
    }
}

/// presage's store can't list its chats, nor does it know what the app waits
/// for. So this has a connection of its own, to both databases.
struct Cleaner {
    db: Connection,
    /// How far this round has come.
    after: i64,
}

impl Cleaner {
    fn open(store_file: &Path, siggy_db: &Path) -> rusqlite::Result<Self> {
        // The very file that presage opens: it decodes the path.
        let options = store_file
            .to_str()
            .and_then(|path| path.parse::<SqliteConnectOptions>().ok());
        let store_file = options.as_ref().map_or(store_file, |o| o.get_filename());
        // It creates neither of the two.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(store_file, flags)?;
        // The engine thread has other things to do than to wait.
        db.busy_timeout(Duration::ZERO)?;
        db.execute_batch("PRAGMA secure_delete=ON; PRAGMA synchronous=NORMAL;")?;
        db.execute("ATTACH ?1 AS siggy", [siggy_db.to_string_lossy()])?;
        Ok(Self { db, after: 0 })
    }

    /// Look at the next few copies. False once it has been through all.
    fn step(&mut self) -> rusqlite::Result<bool> {
        let last: Option<i64> = self.db.query_row(
            "SELECT MAX(rowid) FROM
                 (SELECT rowid FROM main.thread_messages
                  WHERE rowid > ?1 ORDER BY rowid LIMIT ?2)",
            params![self.after, STEP],
            |row| row.get(0),
        )?;
        let Some(last) = last else {
            self.after = 0;
            return Ok(false);
        };
        // The app waits for a file if it says so, or is about to: then the
        // message is still in the journal, with a `FileRef` in it.
        self.db.execute(
            r#"WITH journal AS MATERIALIZED
                   (SELECT payload FROM siggy.native_journal
                    WHERE instr(payload, '"missing":{') > 0)
               DELETE FROM main.thread_messages AS copy
               WHERE rowid > ?1 AND rowid <= ?2
                 AND thread_id IS NOT
                     (SELECT id FROM main.threads WHERE group_master_key = ?3)
                 AND NOT EXISTS
                     (SELECT 1 FROM siggy.missing_files f
                      WHERE f.sender_aci = copy.sender_service_id AND f.timestamp_ms = copy.ts)
                 AND NOT EXISTS
                     (SELECT 1 FROM journal
                      WHERE instr(payload, '"missing":{"sender":"' || copy.sender_service_id
                          || '","timestamp_ms":' || copy.ts || ',') > 0)"#,
            params![self.after, last, INBOX_KEY],
        )?;
        self.after = last;
        Ok(true)
    }
}
