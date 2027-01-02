//! Durable receive journal (#642 U11, plan KTD-2).
//!
//! presage acks each envelope to the server *before* yielding it to the
//! stream, so anything the process has pulled but not persisted is gone if
//! it crashes. Since the #777 bump the ack comes later than it used to:
//! presage acks after it has decrypted and stored the envelope, just
//! before yielding the item (an envelope dropped unacked inside presage is
//! delivered again on the next connection). Before, libsignal-service
//! acked each envelope as it was read off the websocket. The window this
//! journal covers - item yielded and acked, events not yet persisted by
//! siggy - is the same either way. What presage saves of an envelope before
//! the ack is taken up at the next start ([`copies`](super::copies)); it
//! doesn't save everything, deletes for one.
//!
//! The contract: the engine thread appends each
//! mapped event here, on its own connection, before pulling the next
//! stream item; the main thread deletes the row in the transaction that
//! commits the event's effects; startup replays leftovers, and the v16
//! entry_seq dedup index silences messages delivered twice.
//!
//! PLAN DEVIATION (documented for the U19 gate): plan U6 had the adapter
//! writing finished rows straight into `messages` from its own connection.
//! That is not implementable - `messages` rows store app-resolved display
//! data (contact names, conversation upserts, unread counts) that only the
//! main thread's state can produce. The journal keeps U6's durability
//! ordering (persist-before-next-pull, second connection, busy_timeout)
//! while leaving row production where the data lives. Same crash windows,
//! same dedup discipline.
//!
//! Payload rows are JSON of [`JournalEvent`], a mirror of the
//! persistent-effect subset of [`SignalEvent`]. Rows normally live
//! milliseconds; a row that survives a crash *and* a version upgrade whose
//! payload no longer parses is logged and dropped (the envelope was acked
//! either way - this is the documented residual window, not a new one).

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::signal::types::{
    CallStep, Mention, PollData, ReceiptKind, SignalEvent, SignalMessage, TextStyle,
};

/// The journaled subset of [`SignalEvent`]: exactly the variants whose loss
/// at a crash would be user-visible data loss. Transient events (typing,
/// sync lifecycle, directory refreshes) are deliberately absent - they are
/// re-derivable or harmless to drop.
// large_enum_variant: mirrors SignalEvent's own allow - journal events are
// short-lived single values, not bulk-stored collections.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum JournalEvent {
    Message(SignalMessage),
    Receipt {
        sender: String,
        receipt_type: ReceiptKind,
        timestamps: Vec<i64>,
    },
    Reaction {
        conv_id: String,
        emoji: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
        is_remove: bool,
    },
    Edit {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_timestamp: i64,
        new_body: String,
        // Absent from entries journaled before #868: an edit replays
        // without them, as it was handled then.
        #[serde(default)]
        mentions: Vec<Mention>,
        #[serde(default)]
        text_styles: Vec<TextStyle>,
        new_timestamp: i64,
        is_outgoing: bool,
    },
    RemoteDelete {
        conv_id: String,
        sender: String,
        target_timestamp: i64,
    },
    TimerChange {
        conv_id: String,
        // Absent from entries journaled before #892: they replay as an
        // incoming 1:1 update, the reading the request gate holds to.
        #[serde(default)]
        is_group: bool,
        #[serde(default)]
        is_outgoing: bool,
        seconds: i64,
        body: String,
        timestamp_ms: i64,
    },
    System {
        conv_id: String,
        // Absent before #892, as for TimerChange.
        #[serde(default)]
        is_group: bool,
        body: String,
        timestamp_ms: i64,
    },
    ReadSync {
        read_messages: Vec<(String, i64)>,
    },
    /// #860: a phone-side "delete for me" of one message.
    DeleteForMe {
        conv_id: String,
        target_author: String,
        target_timestamp: i64,
    },
    /// #860: a chat deleted on another of our devices.
    ChatDeleteForMe {
        conv_id: String,
        recent: Vec<(String, i64)>,
        recent_lasting: Vec<(String, i64)>,
        is_full_delete: bool,
    },
    LocalChatDeleteForMe {
        conv_id: String,
    },
    /// The kinds of #999, from here on.
    Poll {
        message: SignalMessage,
        poll_data: PollData,
    },
    PollVote {
        conv_id: String,
        target_timestamp: i64,
        voter: String,
        voter_name: Option<String>,
        option_indexes: Vec<i64>,
        vote_count: i64,
    },
    PollEnd {
        conv_id: String,
        sender: String,
        target_timestamp: i64,
    },
    Pin {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
        duration_seconds: i64,
    },
    Unpin {
        conv_id: String,
        sender: String,
        sender_name: Option<String>,
        target_author: String,
        target_timestamp: i64,
    },
    Call {
        conv_id: String,
        call_id: String,
        step: CallStep,
        timestamp_ms: i64,
    },
    /// #1012
    KeysChanged {
        people: Vec<String>,
        groups: Vec<(String, Vec<String>)>,
        timestamp_ms: i64,
    },
}

/// Millisecond timestamp → the `DateTime<Utc>` twin the event variants
/// carry. Out-of-range values clamp to epoch, matching the mapper's own
/// fallback behavior.
fn ts_utc(ms: i64) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

impl JournalEvent {
    /// The journal twin of a boundary event, `None` when the event is
    /// transient and not worth a durable row.
    pub fn from_signal(event: &SignalEvent) -> Option<Self> {
        match event {
            SignalEvent::MessageReceived(msg) => Some(Self::Message(msg.clone())),
            SignalEvent::ReceiptReceived {
                sender,
                receipt_type,
                timestamps,
            } => Some(Self::Receipt {
                sender: sender.clone(),
                receipt_type: *receipt_type,
                timestamps: timestamps.clone(),
            }),
            SignalEvent::ReactionReceived {
                conv_id,
                emoji,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                is_remove,
            } => Some(Self::Reaction {
                conv_id: conv_id.clone(),
                emoji: emoji.clone(),
                sender: sender.clone(),
                sender_name: sender_name.clone(),
                target_author: target_author.clone(),
                target_timestamp: *target_timestamp,
                is_remove: *is_remove,
            }),
            SignalEvent::EditReceived {
                conv_id,
                sender,
                sender_name,
                target_timestamp,
                new_body,
                mentions,
                text_styles,
                new_timestamp,
                is_outgoing,
            } => Some(Self::Edit {
                conv_id: conv_id.clone(),
                sender: sender.clone(),
                sender_name: sender_name.clone(),
                target_timestamp: *target_timestamp,
                new_body: new_body.clone(),
                mentions: mentions.clone(),
                text_styles: text_styles.clone(),
                new_timestamp: *new_timestamp,
                is_outgoing: *is_outgoing,
            }),
            SignalEvent::RemoteDeleteReceived {
                conv_id,
                sender,
                target_timestamp,
            } => Some(Self::RemoteDelete {
                conv_id: conv_id.clone(),
                sender: sender.clone(),
                target_timestamp: *target_timestamp,
            }),
            SignalEvent::ExpirationTimerChanged {
                conv_id,
                is_group,
                is_outgoing,
                seconds,
                body,
                timestamp_ms,
                ..
            } => Some(Self::TimerChange {
                conv_id: conv_id.clone(),
                is_group: *is_group,
                is_outgoing: *is_outgoing,
                seconds: *seconds,
                body: body.clone(),
                timestamp_ms: *timestamp_ms,
            }),
            SignalEvent::SystemMessage {
                conv_id,
                is_group,
                body,
                timestamp_ms,
                ..
            } => Some(Self::System {
                conv_id: conv_id.clone(),
                is_group: *is_group,
                body: body.clone(),
                timestamp_ms: *timestamp_ms,
            }),
            SignalEvent::ReadSyncReceived { read_messages } => Some(Self::ReadSync {
                read_messages: read_messages.clone(),
            }),
            SignalEvent::DeleteForMeReceived {
                conv_id,
                target_author,
                target_timestamp,
            } => Some(Self::DeleteForMe {
                conv_id: conv_id.clone(),
                target_author: target_author.clone(),
                target_timestamp: *target_timestamp,
            }),
            SignalEvent::ChatDeleteForMeReceived {
                conv_id,
                recent,
                recent_lasting,
                is_full_delete,
            } => Some(Self::ChatDeleteForMe {
                conv_id: conv_id.clone(),
                recent: recent.clone(),
                recent_lasting: recent_lasting.clone(),
                is_full_delete: *is_full_delete,
            }),
            SignalEvent::LocalChatDeleteForMeReceived { conv_id } => {
                Some(Self::LocalChatDeleteForMe {
                    conv_id: conv_id.clone(),
                })
            }
            SignalEvent::PollCreated { message, poll_data } => Some(Self::Poll {
                message: message.clone(),
                poll_data: poll_data.clone(),
            }),
            SignalEvent::PollVoteReceived {
                conv_id,
                target_timestamp,
                voter,
                voter_name,
                option_indexes,
                vote_count,
            } => Some(Self::PollVote {
                conv_id: conv_id.clone(),
                target_timestamp: *target_timestamp,
                voter: voter.clone(),
                voter_name: voter_name.clone(),
                option_indexes: option_indexes.clone(),
                vote_count: *vote_count,
            }),
            SignalEvent::PollTerminated {
                conv_id,
                sender,
                target_timestamp,
            } => Some(Self::PollEnd {
                conv_id: conv_id.clone(),
                sender: sender.clone(),
                target_timestamp: *target_timestamp,
            }),
            SignalEvent::PinReceived {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                duration_seconds,
            } => Some(Self::Pin {
                conv_id: conv_id.clone(),
                sender: sender.clone(),
                sender_name: sender_name.clone(),
                target_author: target_author.clone(),
                target_timestamp: *target_timestamp,
                duration_seconds: *duration_seconds,
            }),
            SignalEvent::UnpinReceived {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
            } => Some(Self::Unpin {
                conv_id: conv_id.clone(),
                sender: sender.clone(),
                sender_name: sender_name.clone(),
                target_author: target_author.clone(),
                target_timestamp: *target_timestamp,
            }),
            SignalEvent::Call {
                conv_id,
                call_id,
                step,
                timestamp_ms,
            } => Some(Self::Call {
                conv_id: conv_id.clone(),
                call_id: call_id.clone(),
                step: *step,
                timestamp_ms: *timestamp_ms,
            }),
            SignalEvent::KeysChanged {
                people,
                groups,
                timestamp_ms,
            } => Some(Self::KeysChanged {
                people: people.clone(),
                groups: groups.clone(),
                timestamp_ms: *timestamp_ms,
            }),
            _ => None,
        }
    }

    /// Back to the boundary vocabulary for replay through
    /// `App::handle_signal_event`.
    pub fn into_signal(self) -> SignalEvent {
        match self {
            Self::Message(msg) => SignalEvent::MessageReceived(msg),
            Self::Receipt {
                sender,
                receipt_type,
                timestamps,
            } => SignalEvent::ReceiptReceived {
                sender,
                receipt_type,
                timestamps,
            },
            Self::Reaction {
                conv_id,
                emoji,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                is_remove,
            } => SignalEvent::ReactionReceived {
                conv_id,
                emoji,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                is_remove,
            },
            Self::Edit {
                conv_id,
                sender,
                sender_name,
                target_timestamp,
                new_body,
                mentions,
                text_styles,
                new_timestamp,
                is_outgoing,
            } => SignalEvent::EditReceived {
                conv_id,
                sender,
                sender_name,
                target_timestamp,
                new_body,
                mentions,
                text_styles,
                new_timestamp,
                is_outgoing,
            },
            Self::RemoteDelete {
                conv_id,
                sender,
                target_timestamp,
            } => SignalEvent::RemoteDeleteReceived {
                conv_id,
                sender,
                target_timestamp,
            },
            Self::TimerChange {
                conv_id,
                is_group,
                is_outgoing,
                seconds,
                body,
                timestamp_ms,
            } => SignalEvent::ExpirationTimerChanged {
                conv_id,
                is_group,
                is_outgoing,
                seconds,
                body,
                timestamp: ts_utc(timestamp_ms),
                timestamp_ms,
            },
            Self::System {
                conv_id,
                is_group,
                body,
                timestamp_ms,
            } => SignalEvent::SystemMessage {
                conv_id,
                is_group,
                body,
                timestamp: ts_utc(timestamp_ms),
                timestamp_ms,
            },
            Self::ReadSync { read_messages } => SignalEvent::ReadSyncReceived { read_messages },
            Self::DeleteForMe {
                conv_id,
                target_author,
                target_timestamp,
            } => SignalEvent::DeleteForMeReceived {
                conv_id,
                target_author,
                target_timestamp,
            },
            Self::ChatDeleteForMe {
                conv_id,
                recent,
                recent_lasting,
                is_full_delete,
            } => SignalEvent::ChatDeleteForMeReceived {
                conv_id,
                recent,
                recent_lasting,
                is_full_delete,
            },
            Self::LocalChatDeleteForMe { conv_id } => {
                SignalEvent::LocalChatDeleteForMeReceived { conv_id }
            }
            Self::Poll { message, poll_data } => SignalEvent::PollCreated { message, poll_data },
            Self::PollVote {
                conv_id,
                target_timestamp,
                voter,
                voter_name,
                option_indexes,
                vote_count,
            } => SignalEvent::PollVoteReceived {
                conv_id,
                target_timestamp,
                voter,
                voter_name,
                option_indexes,
                vote_count,
            },
            Self::PollEnd {
                conv_id,
                sender,
                target_timestamp,
            } => SignalEvent::PollTerminated {
                conv_id,
                sender,
                target_timestamp,
            },
            Self::Pin {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                duration_seconds,
            } => SignalEvent::PinReceived {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
                duration_seconds,
            },
            Self::Unpin {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
            } => SignalEvent::UnpinReceived {
                conv_id,
                sender,
                sender_name,
                target_author,
                target_timestamp,
            },
            Self::Call {
                conv_id,
                call_id,
                step,
                timestamp_ms,
            } => SignalEvent::Call {
                conv_id,
                call_id,
                step,
                timestamp_ms,
            },
            Self::KeysChanged {
                people,
                groups,
                timestamp_ms,
            } => SignalEvent::KeysChanged {
                people,
                groups,
                timestamp_ms,
            },
        }
    }
}

/// The engine thread's own connection to siggy.db, used exclusively for
/// journal appends (plan U6 topology: second connection, busy_timeout on
/// both sides, so adapter writes queue behind a busy main thread instead of
/// erroring). WAL is a database-level property already set by the main
/// connection; `synchronous=NORMAL` matches it - commits survive app
/// crash (the KTD-2 bar), not power loss.
/// Crash-injection env var for the KTD-2 torture test (#642 U11 stage 3):
/// when set to N, the process aborts immediately after the Nth successful
/// journal append - deterministically landing on the
/// committed-but-unprocessed boundary the replay leg must survive. Read
/// once at `open`; absent in production.
pub const ABORT_AFTER_ENV: &str = "SIGGY_TEST_JOURNAL_ABORT_AFTER";

pub struct JournalWriter {
    conn: Connection,
    /// Crash-injection budget from [`ABORT_AFTER_ENV`], `None` normally.
    abort_after: Option<u64>,
    appended: std::cell::Cell<u64>,
}

impl JournalWriter {
    pub fn open(db_path: &Path) -> Result<Self> {
        let conn = Connection::open(db_path)
            .with_context(|| format!("open journal connection to {}", db_path.display()))?;
        conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let abort_after = std::env::var(ABORT_AFTER_ENV)
            .ok()
            .and_then(|n| n.parse().ok());
        Ok(Self {
            conn,
            abort_after,
            appended: std::cell::Cell::new(0),
        })
    }

    /// Durably append one event; returns the row id the main thread deletes
    /// after processing. The INSERT autocommits, so when this returns the
    /// row survives an app crash - the caller may then (and only then) pull
    /// the next stream item (KTD-2 ordering).
    pub fn append(&self, event: &JournalEvent) -> Result<i64> {
        let payload = serde_json::to_string(event).context("serialize journal event")?;
        self.conn.execute(
            "INSERT INTO native_journal (payload) VALUES (?1)",
            params![payload],
        )?;
        let id = self.conn.last_insert_rowid();
        if let Some(limit) = self.abort_after {
            let count = self.appended.get() + 1;
            self.appended.set(count);
            if count >= limit {
                // Torture-test crash point: the row above is committed,
                // nothing downstream has seen it. abort(), not panic - no
                // unwinding, no destructors, the honest kill -9 analog.
                std::process::abort();
            }
        }
        Ok(id)
    }

    /// Replace what [`append`](Self::append) wrote as `id`, before the main
    /// thread is told of it.
    pub fn update(&self, id: i64, event: &JournalEvent) -> Result<()> {
        let payload = serde_json::to_string(event).context("serialize journal event")?;
        self.conn.execute(
            "UPDATE native_journal SET payload = ?2 WHERE id = ?1",
            params![id, payload],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::types::StyleType;

    fn sample_message() -> SignalMessage {
        SignalMessage {
            source: "+15550001111".into(),
            source_name: Some("Ada".into()),
            source_uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
            timestamp: ts_utc(1_700_000_000_123),
            body: Some("hello *world*".into()),
            group_id: Some("Z3JvdXBpZA==".into()),
            quote: Some((5, "+15552223333".into(), "quoted".into())),
            expires_in_seconds: 3600,
            text_styles: vec![crate::signal::types::TextStyle {
                start: 6,
                length: 5,
                style: StyleType::Bold,
            }],
            ..Default::default()
        }
    }

    fn roundtrip(event: &SignalEvent) -> SignalEvent {
        let journaled = JournalEvent::from_signal(event).expect("journalable");
        let json = serde_json::to_string(&journaled).unwrap();
        let parsed: JournalEvent = serde_json::from_str(&json).unwrap();
        parsed.into_signal()
    }

    #[test]
    fn message_roundtrips_with_full_fidelity() {
        let event = SignalEvent::MessageReceived(sample_message());
        match roundtrip(&event) {
            SignalEvent::MessageReceived(msg) => {
                let original = sample_message();
                assert_eq!(msg.source, original.source);
                assert_eq!(msg.source_name, original.source_name);
                assert_eq!(msg.timestamp, original.timestamp);
                assert_eq!(msg.body, original.body);
                assert_eq!(msg.group_id, original.group_id);
                assert_eq!(msg.quote, original.quote);
                assert_eq!(msg.expires_in_seconds, original.expires_in_seconds);
                assert_eq!(msg.text_styles.len(), 1);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn every_persistent_variant_roundtrips() {
        let events = vec![
            SignalEvent::ReceiptReceived {
                sender: "+15550001111".into(),
                receipt_type: ReceiptKind::Read,
                timestamps: vec![1, 2],
            },
            SignalEvent::ReactionReceived {
                conv_id: "+15550001111".into(),
                emoji: "👍".into(),
                sender: "+15550001111".into(),
                sender_name: None,
                target_author: "+15552223333".into(),
                target_timestamp: 42,
                is_remove: false,
            },
            SignalEvent::EditReceived {
                conv_id: "+15550001111".into(),
                sender: "+15550001111".into(),
                sender_name: None,
                target_timestamp: 42,
                new_body: "edited".into(),
                mentions: vec![],
                text_styles: vec![],
                new_timestamp: 43,
                is_outgoing: false,
            },
            SignalEvent::RemoteDeleteReceived {
                conv_id: "+15550001111".into(),
                sender: "+15550001111".into(),
                target_timestamp: 42,
            },
            SignalEvent::ExpirationTimerChanged {
                conv_id: "+15550001111".into(),
                is_group: false,
                is_outgoing: false,
                seconds: 3600,
                body: "Disappearing messages set to 1 hour".into(),
                timestamp: ts_utc(9),
                timestamp_ms: 9,
            },
            SignalEvent::SystemMessage {
                conv_id: "+15550001111".into(),
                is_group: false,
                body: "sys".into(),
                timestamp: ts_utc(9),
                timestamp_ms: 9,
            },
            SignalEvent::ReadSyncReceived {
                read_messages: vec![("+15550001111".into(), 42)],
            },
            SignalEvent::DeleteForMeReceived {
                conv_id: "+15550001111".into(),
                target_author: "+15550001111".into(),
                target_timestamp: 42,
            },
        ];
        for event in &events {
            // Round-trips without panicking and lands on the same variant.
            let back = roundtrip(event);
            assert_eq!(
                std::mem::discriminant(event),
                std::mem::discriminant(&back),
                "variant changed across journal roundtrip: {event:?} -> {back:?}"
            );
        }
    }

    #[test]
    fn edit_roundtrips_its_mentions_and_styles() {
        // #868: an edit's body ranges survive a crash replay like a
        // message's do.
        let mention = Mention {
            start: 0,
            length: 1,
            uuid: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
        };
        let event = SignalEvent::EditReceived {
            conv_id: "+15550001111".into(),
            sender: "+15550001111".into(),
            sender_name: None,
            target_timestamp: 42,
            new_body: "\u{FFFC} bold".into(),
            mentions: vec![mention.clone()],
            text_styles: vec![TextStyle {
                start: 2,
                length: 4,
                style: StyleType::Bold,
            }],
            new_timestamp: 43,
            is_outgoing: false,
        };
        match roundtrip(&event) {
            SignalEvent::EditReceived {
                mentions,
                text_styles,
                ..
            } => {
                assert_eq!(mentions, vec![mention]);
                assert_eq!(
                    text_styles,
                    vec![TextStyle {
                        start: 2,
                        length: 4,
                        style: StyleType::Bold,
                    }]
                );
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn edit_journaled_before_body_ranges_still_replays() {
        // An entry written before #868 has no mentions / text_styles keys.
        let json = r#"{"Edit":{"conv_id":"+15550001111","sender":"+15550001111",
            "sender_name":null,"target_timestamp":42,"new_body":"edited",
            "new_timestamp":43,"is_outgoing":false}}"#;
        let parsed: JournalEvent = serde_json::from_str(json).expect("old entry parses");
        match parsed.into_signal() {
            SignalEvent::EditReceived {
                new_body,
                mentions,
                text_styles,
                ..
            } => {
                assert_eq!(new_body, "edited");
                assert!(mentions.is_empty());
                assert!(text_styles.is_empty());
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// #892: the direction and group flag that decide the request gate
    /// survive a crash replay.
    #[test]
    fn timer_and_system_rows_roundtrip_their_gate_inputs() {
        let ts = ts_utc(9);
        for (is_group, is_outgoing) in [(false, false), (false, true), (true, false)] {
            let event = SignalEvent::ExpirationTimerChanged {
                conv_id: "+15550001111".into(),
                is_group,
                is_outgoing,
                seconds: 3600,
                body: "Disappearing messages set to 1 hour".into(),
                timestamp: ts,
                timestamp_ms: 9,
            };
            match roundtrip(&event) {
                SignalEvent::ExpirationTimerChanged {
                    is_group: g,
                    is_outgoing: o,
                    seconds,
                    ..
                } => assert_eq!((g, o, seconds), (is_group, is_outgoing, 3600)),
                other => panic!("wrong variant: {other:?}"),
            }
        }
        let event = SignalEvent::SystemMessage {
            conv_id: "Z3JvdXA=".into(),
            is_group: true,
            body: "Group updated".into(),
            timestamp: ts,
            timestamp_ms: 9,
        };
        match roundtrip(&event) {
            SignalEvent::SystemMessage { is_group, .. } => assert!(is_group),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// #892: entries journaled before the gate inputs existed still
    /// replay, as incoming 1:1 events (the gated reading).
    #[test]
    fn timer_and_system_rows_journaled_before_892_still_replay() {
        let timer = r#"{"TimerChange":{"conv_id":"+15550001111","seconds":3600,
            "body":"Disappearing messages set to 1 hour","timestamp_ms":9}}"#;
        let parsed: JournalEvent = serde_json::from_str(timer).expect("old entry parses");
        match parsed.into_signal() {
            SignalEvent::ExpirationTimerChanged {
                is_group,
                is_outgoing,
                seconds,
                ..
            } => assert_eq!((is_group, is_outgoing, seconds), (false, false, 3600)),
            other => panic!("wrong variant: {other:?}"),
        }
        let system = r#"{"System":{"conv_id":"+15550001111","body":"sys","timestamp_ms":9}}"#;
        let parsed: JournalEvent = serde_json::from_str(system).expect("old entry parses");
        match parsed.into_signal() {
            SignalEvent::SystemMessage { is_group, .. } => assert!(!is_group),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// #860, KTD-2: a phone-side delete is acked like any envelope, so a
    /// crash before it is applied must not lose it. It replays exactly:
    /// same conversation, author and timestamp, nothing widened.
    #[test]
    fn delete_for_me_roundtrips_exactly() {
        let event = SignalEvent::DeleteForMeReceived {
            conv_id: "Z3JvdXBpZA==".into(),
            target_author: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(),
            target_timestamp: 1_700_000_000_123,
        };
        let journaled = JournalEvent::from_signal(&event).expect("journaled");
        assert!(matches!(journaled, JournalEvent::DeleteForMe { .. }));
        match roundtrip(&event) {
            SignalEvent::DeleteForMeReceived {
                conv_id,
                target_author,
                target_timestamp,
            } => {
                assert_eq!(conv_id, "Z3JvdXBpZA==");
                assert_eq!(target_author, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
                assert_eq!(target_timestamp, 1_700_000_000_123);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    /// The same for a whole chat: a replay may not reach further than the
    /// messages that the phone named.
    #[test]
    fn chat_deletes_roundtrip_exactly() {
        let event = SignalEvent::ChatDeleteForMeReceived {
            conv_id: "Z3JvdXBpZA==".into(),
            recent: vec![("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into(), 42)],
            recent_lasting: vec![("+15550001111".into(), 7)],
            is_full_delete: true,
        };
        assert_eq!(format!("{:?}", roundtrip(&event)), format!("{event:?}"));
        let event = SignalEvent::LocalChatDeleteForMeReceived {
            conv_id: "+15550001111".into(),
        };
        assert_eq!(format!("{:?}", roundtrip(&event)), format!("{event:?}"));
    }

    /// Journaled by a siggy from before #1058.
    #[test]
    fn an_old_attachment_parses() {
        let old = r#"{"id":"a","content_type":"image/jpeg","filename":"a.jpg","local_path":"/a"}"#;
        let parsed: crate::signal::types::Attachment = serde_json::from_str(old).unwrap();
        assert_eq!(parsed.local_path.as_deref(), Some("/a"));
        assert!(!parsed.created_by_siggy);
        assert_eq!(parsed.missing, None);
        // And what is journaled now says whose file it is.
        let ours = crate::signal::types::Attachment {
            created_by_siggy: true,
            ..parsed
        };
        let json = serde_json::to_string(&ours).unwrap();
        let parsed: crate::signal::types::Attachment = serde_json::from_str(&json).unwrap();
        assert!(parsed.created_by_siggy);
    }

    #[test]
    fn transient_events_are_not_journaled() {
        for event in [
            SignalEvent::SyncComplete,
            SignalEvent::Disconnected,
            SignalEvent::Error("x".into()),
            SignalEvent::TypingIndicator {
                sender: "+15550001111".into(),
                sender_name: None,
                is_typing: true,
                group_id: None,
            },
            SignalEvent::ContactList(vec![]),
            SignalEvent::ProfileNames(vec![]),
            SignalEvent::GroupList(vec![]),
        ] {
            assert!(
                JournalEvent::from_signal(&event).is_none(),
                "unexpectedly journaled: {event:?}"
            );
        }
    }

    /// Subprocess half of the crash test below. Guarded by the env var so a
    /// manual `cargo test -- --ignored` run without it is a no-op.
    #[test]
    #[ignore = "spawned as a subprocess by crash_after_n_appends_preserves_exactly_the_committed_prefix"]
    fn torture_helper_appends_until_abort() {
        let Some(db_path) = std::env::var_os("SIGGY_TORTURE_DB") else {
            return;
        };
        let writer = JournalWriter::open(Path::new(&db_path)).unwrap();
        for i in 0..10i64 {
            let mut msg = sample_message();
            msg.timestamp = ts_utc(1_700_000_000_000 + i);
            msg.body = Some(format!("torture {i}"));
            writer
                .append(&JournalEvent::from_signal(&SignalEvent::MessageReceived(msg)).unwrap())
                .unwrap();
        }
        unreachable!("the {ABORT_AFTER_ENV} hook should have aborted this process");
    }

    /// The deterministic leg of the U11 torture contract: crash exactly on
    /// the committed-but-unprocessed boundary (via the abort-after-N hook),
    /// then assert the survivors are precisely the committed prefix - every
    /// journaled event is present, in order, and nothing else. The random
    /// kill -9 chaos layer and the live end-to-end oracle are the Tier-3
    /// manual run.
    #[test]
    fn crash_after_n_appends_preserves_exactly_the_committed_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let db_file = dir.path().join("torture.db");
        let db = crate::db::Database::open(&db_file).unwrap();

        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "backend::native::journal::tests::torture_helper_appends_until_abort",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("SIGGY_TORTURE_DB", &db_file)
            .env(ABORT_AFTER_ENV, "3")
            .status()
            .expect("spawn torture helper");
        assert!(
            !status.success(),
            "helper must die by abort, not exit clean"
        );

        let rows = db.journal_pending().unwrap();
        assert_eq!(
            rows.len(),
            3,
            "exactly the appends committed before the crash survive"
        );
        for (i, (_, payload)) in rows.iter().enumerate() {
            let event: JournalEvent = serde_json::from_str(payload).unwrap();
            match event {
                JournalEvent::Message(msg) => {
                    assert_eq!(msg.body.as_deref(), Some(format!("torture {i}").as_str()));
                }
                other => panic!("unexpected journal payload: {other:?}"),
            }
        }
    }

    #[test]
    fn writer_appends_rows_the_main_connection_sees() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.db");
        // Main connection creates the schema (migration 17)...
        let db = crate::db::Database::open(&file).unwrap();
        // ...and the adapter connection appends through its own handle.
        let writer = JournalWriter::open(&file).unwrap();
        let id = writer
            .append(
                &JournalEvent::from_signal(&SignalEvent::MessageReceived(sample_message()))
                    .unwrap(),
            )
            .unwrap();
        let rows = db.journal_pending().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, id);
        let parsed: JournalEvent = serde_json::from_str(&rows[0].1).unwrap();
        assert!(matches!(parsed, JournalEvent::Message(_)));
        db.journal_delete(id).unwrap();
        assert!(db.journal_pending().unwrap().is_empty());
    }
}
