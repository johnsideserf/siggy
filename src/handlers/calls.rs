//! Incoming calls. siggy can't take one, it only says how it ended (#923).

use std::time::{Duration, Instant};

use crate::app::App;
use crate::conversation_store::db_warn;
use crate::signal::types::{CallStep, SignalEvent};

/// An incoming call that nobody has answered yet, as far as siggy knows.
/// Also kept in the database, so that a restart doesn't lose it (#994).
pub struct RingingCall {
    pub conv_id: String,
    pub call_id: String,
    pub is_video: bool,
    pub timestamp_ms: i64,
    /// When siggy heard of it, or started with it still ringing: how it ended
    /// may take a moment to arrive then.
    pub since: Instant,
}

/// Signal stops ringing after a minute. The caller then hangs up, so this is
/// only for a caller whose hangup got lost.
const MAX_RINGING: Duration = Duration::from_secs(90);

pub(super) fn handle(
    app: &mut App,
    conv_id: String,
    call_id: String,
    step: CallStep,
    timestamp_ms: i64,
) {
    let calls = &mut app.pending.calls;
    let ringing = calls.iter().position(|call| call.call_id == call_id);
    let end = match step {
        CallStep::Offer { is_video } => {
            if ringing.is_none() {
                let call = RingingCall {
                    conv_id,
                    call_id,
                    is_video,
                    timestamp_ms,
                    since: Instant::now(),
                };
                db_warn(app.db.save_ringing_call(&call), "save_ringing_call");
                calls.push(call);
            }
            return;
        }
        CallStep::HungUp => End::Missed,
        CallStep::Answered => End::Elsewhere("answered"),
        CallStep::Declined => End::Elsewhere("declined"),
    };
    // Unknown if the call began while siggy was closed and its offer got lost.
    if let Some(index) = ringing {
        let call = calls.remove(index);
        record(app, call, end);
    }
}

/// Give up on calls that have been ringing for too long. Returns whether
/// there were any. Without a connection siggy can't hear how a call ended, so
/// the time starts again once there is one (#1020).
pub(crate) fn expire(app: &mut App, now: Instant) -> bool {
    if !app.connected {
        for call in &mut app.pending.calls {
            call.since = now;
        }
        return false;
    }
    let is_over = |call: &mut RingingCall| now.saturating_duration_since(call.since) >= MAX_RINGING;
    let over: Vec<_> = app.pending.calls.extract_if(.., is_over).collect();
    let any = !over.is_empty();
    for call in over {
        record(app, call, End::Missed);
    }
    any
}

enum End {
    Missed,
    Elsewhere(&'static str),
}

fn record(app: &mut App, call: RingingCall, end: End) {
    db_warn(
        app.db.delete_ringing_call(&call.call_id),
        "delete_ringing_call",
    );
    let kind = if call.is_video { "video" } else { "voice" };
    let body = match end {
        End::Missed => format!("Missed {kind} call"),
        End::Elsewhere(what) => format!("Incoming {kind} call, {what} on another device"),
    };
    let timestamp = chrono::DateTime::from_timestamp_millis(call.timestamp_ms).unwrap_or_default();
    super::signal::handle_signal_event(
        app,
        SignalEvent::SystemMessage {
            conv_id: call.conv_id,
            is_group: false,
            body,
            timestamp,
            timestamp_ms: call.timestamp_ms,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use rstest::rstest;

    fn ring(app: &mut App, call_id: &str, step: CallStep, timestamp_ms: i64) {
        app.handle_signal_event(SignalEvent::Call {
            conv_id: "+1".to_string(),
            call_id: call_id.to_string(),
            step,
            timestamp_ms,
        });
    }

    fn shown(app: &App) -> Vec<&str> {
        let conv = app.store.conversations.get("+1");
        let messages = conv.map(|conv| conv.messages.iter());
        messages
            .into_iter()
            .flatten()
            .map(|m| m.body.as_str())
            .collect()
    }

    #[rstest]
    #[case::gave_up(Some(CallStep::HungUp), "Missed video call")]
    #[case::hangup_lost(None, "Missed video call")]
    #[case::answered(
        Some(CallStep::Answered),
        "Incoming video call, answered on another device"
    )]
    #[case::declined(
        Some(CallStep::Declined),
        "Incoming video call, declined on another device"
    )]
    fn a_call_shows_how_it_ended(#[case] end: Option<CallStep>, #[case] expected: &str) {
        let config = crate::test_support::test_tempdir().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config);
        let start = Instant::now();
        app.connected = true;
        for _ in 0..2 {
            ring(&mut app, "7", CallStep::Offer { is_video: true }, 1000);
        }
        // Another call's end.
        ring(&mut app, "8", CallStep::HungUp, 1500);
        assert!(!expire(&mut app, start + Duration::from_secs(60)));
        assert!(shown(&app).is_empty(), "still ringing");

        if let Some(step) = end {
            ring(&mut app, "7", step, 2000);
        }
        assert_eq!(expire(&mut app, start + 2 * MAX_RINGING), end.is_none());
        assert_eq!(shown(&app), [expected]);
        assert_eq!(app.store.conversations["+1"].messages[0].timestamp_ms, 1000);
    }

    /// #1020: answered on the phone, which siggy hears only once it is online.
    #[rstest]
    #[case::answered(
        Some(CallStep::Answered),
        "Incoming voice call, answered on another device"
    )]
    #[case::nothing_came(None, "Missed voice call")]
    fn a_call_waits_for_the_connection(#[case] step: Option<CallStep>, #[case] line: &str) {
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+2".to_string(), db, std::path::Path::new("config.toml"));
        ring(&mut app, "7", CallStep::Offer { is_video: false }, 1000);
        let online = Instant::now() + 5 * MAX_RINGING;
        assert!(!expire(&mut app, online));
        app.connected = true;
        assert!(!expire(&mut app, online + MAX_RINGING / 2));
        assert!(shown(&app).is_empty());
        if let Some(step) = step {
            ring(&mut app, "7", step, 1000);
        }
        assert_eq!(expire(&mut app, online + MAX_RINGING), step.is_none());
        assert_eq!(shown(&app), [line]);
    }

    /// A call that rang when its chat was deleted doesn't bring it back.
    #[rstest]
    #[case::same_session(false)]
    #[case::after_a_restart(true)]
    fn a_deleted_chat_stays_away(#[case] restart: bool) {
        let dir = crate::test_support::test_tempdir();
        let open = || {
            let db = Database::open(&dir.join("siggy-test.db")).unwrap();
            let mut app = App::new("+2".to_string(), db, &dir.join("config.toml"));
            app.load_from_db().unwrap();
            app.connected = true;
            app
        };
        let mut app = open();
        app.store
            .get_or_create_conversation("+1", "Alice", false, &app.db);
        ring(&mut app, "7", CallStep::Offer { is_video: false }, 1000);
        app.remove_conversation("+1");
        if restart {
            drop(app);
            app = open();
        }
        assert!(!expire(&mut app, Instant::now() + MAX_RINGING));
        assert!(app.store.conversations.is_empty());
    }

    /// #994: siggy is closed while it rings, and the chat gets another id.
    #[test]
    fn a_ringing_call_survives_a_restart() {
        let dir = crate::test_support::test_tempdir();
        let open = || {
            let db = Database::open(&dir.join("siggy-test.db")).unwrap();
            let mut app = App::new("+2".to_string(), db, &dir.join("config.toml"));
            app.load_from_db().unwrap();
            app.connected = true;
            app
        };
        let mut app = open();
        ring(&mut app, "7", CallStep::Offer { is_video: false }, 1000);
        ring(&mut app, "8", CallStep::Offer { is_video: false }, 2000);
        drop(app);

        let mut app = open();
        assert!(shown(&app).is_empty());
        ring(&mut app, "7", CallStep::Answered, 3000);
        drop(app);

        let app = open();
        assert_eq!(
            shown(&app),
            ["Incoming voice call, answered on another device"]
        );
        app.db.upsert_conversation("+3", "Alice", false).unwrap();
        app.db.merge_conversation("+1", "+3").unwrap();
        drop(app);

        let mut app = open();
        assert!(expire(&mut app, Instant::now() + MAX_RINGING));
        assert_eq!(app.store.conversations["+3"].messages.len(), 2);
        drop(app);
        assert!(open().pending.calls.is_empty());
    }
}
