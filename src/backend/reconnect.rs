//! Restarts an engine process that stopped (#497, #918).
//!
//! The main loop calls [`Supervisor::tick`] on every pass. The first attempts
//! follow [`Backend::reconnect_policy`], later ones come every
//! [`SLOW_RETRY`]; it never gives up. Only engines with
//! [`Backend::supports_reconnect`] are supervised: the native engine
//! reconnects on its own thread, and the demo has nothing to lose.

use std::time::{Duration, Instant};

use crate::app::App;
use crate::config::Config;
use crate::domain::EngineStart;
use crate::handlers::undo;

use super::Backend;

/// The wait between attempts once the quick ones have failed. They go on for
/// as long as siggy runs, so that a siggy started offline recovers by itself
/// when the network is back (#918). The notice says "every minute".
pub const SLOW_RETRY: Duration = Duration::from_secs(60);

/// How long an engine must stay up after its first answer before its next
/// stop counts as a new incident, with a fresh set of quick attempts (#918).
/// At least [`SLOW_RETRY`], so a process that keeps answering and dying
/// settles at one start a minute or less, however long it stays up each time:
/// if that is shorter than this, the slow wait applies, and if it is longer,
/// the uptime itself spaces the starts.
pub const STABLE_UPTIME: Duration = Duration::from_secs(60);
const _: () = assert!(STABLE_UPTIME.as_secs() >= SLOW_RETRY.as_secs());

/// The main loop's notice when the startup sync takes long. A stop says more,
/// so it doesn't come back after one.
pub const SLOW_SYNC_HINT: &str =
    "Sync is taking longer than expected. Run siggy --check to verify your link.";

/// The engine process, as far as the supervisor knows.
#[derive(Clone, Copy, Default)]
enum Process {
    /// Started, not answered yet. That is not a connection: signal-cli can
    /// still exit at its account check.
    #[default]
    Starting,
    /// Has answered, first noticed at `since`.
    Working { since: Instant },
    /// Exited, or could not be started.
    Stopped { retry_at: Instant },
}

/// Starts as the app does: with a first process that hasn't answered.
#[derive(Default)]
pub struct Supervisor {
    process: Process,
    /// Starts in a row that didn't lead to a stable connection. The first
    /// start of the session counts only once it has failed.
    attempts: u32,
    /// The status notice shown while waiting, to take back only our own.
    notice: String,
    /// The notice it replaced, usually what failed because the engine
    /// stopped. It shows again once the engine is being started (#916).
    covered: Option<String>,
}

impl Supervisor {
    /// One pass at time `now`. Returns true if the screen needs a redraw.
    ///
    /// The backend reports an exit through `app.connection_error`; a restart
    /// clears it, so each process gives its own reason.
    pub async fn tick<B: Backend>(
        &mut self,
        backend: &mut B,
        app: &mut App,
        config: &Config,
        now: Instant,
    ) -> bool {
        if !backend.supports_reconnect() {
            return false;
        }
        let stopped = app.connection_error.is_some();
        // A new process knows nothing of what siggy waits for (#1042).
        if stopped && app.should_quit {
            return false;
        }
        let mut changed = false;
        if matches!(self.process, Process::Starting) && backend.has_answered() {
            self.process = Process::Working { since: now };
            app.pending.engine_start = None;
            if !stopped {
                mark_connected(app);
            }
            changed = true;
        }
        match self.process {
            Process::Starting if stopped => {
                self.attempts = self.attempts.max(1);
                self.wait(backend, app, now, "stopped");
                changed = true;
            }
            Process::Working { since } if stopped => {
                if now.saturating_duration_since(since) >= STABLE_UPTIME {
                    self.attempts = 0;
                }
                self.wait(backend, app, now, "stopped");
                changed = true;
            }
            _ => {}
        }
        if let Process::Stopped { retry_at } = self.process
            && now >= retry_at
        {
            self.restart(backend, app, config, now).await;
            changed = true;
        }
        changed
    }

    async fn restart<B: Backend>(
        &mut self,
        backend: &mut B,
        app: &mut App,
        config: &Config,
        now: Instant,
    ) {
        // The old process is gone and the new one knows nothing of what it
        // was asked. Before the start, so that only the old one's requests
        // are on the list (#916).
        undo::fail_all(app, "the connection was lost");
        self.attempts += 1;
        if let Err(reason) = backend.try_reconnect(config).await {
            app.connection_error = Some(reason);
            self.wait(backend, app, now, "reconnect failed");
            return;
        }
        self.process = Process::Starting;
        app.connection_error = None;
        let (attempt, max) = (self.attempts, backend.reconnect_policy().quick_attempts);
        app.pending.engine_start = Some(if attempt <= max {
            EngineStart::Retry { attempt, max }
        } else {
            EngineStart::SlowRetry
        });
        let covered = self.covered.take();
        if app.notice().is_none_or(|n| n == self.notice) {
            app.status_message = covered.unwrap_or_default();
        }
        backend.resync_after_reconnect().await;
    }

    /// Schedule the next attempt.
    fn wait<B: Backend>(&mut self, backend: &B, app: &mut App, now: Instant, what: &str) {
        app.pending.engine_start = None;
        if self.attempts == 0 {
            // It had been working: try again at once.
            self.process = Process::Stopped { retry_at: now };
            return;
        }
        let max = backend.reconnect_policy().quick_attempts;
        let (delay, when) = if self.attempts < max {
            let delay = backend.reconnect_policy().backoff(self.attempts);
            let next = self.attempts + 1;
            (delay, format!("in {}s ({next}/{max})", delay.as_secs()))
        } else {
            (SLOW_RETRY, "every minute".to_string())
        };
        self.process = Process::Stopped {
            retry_at: now + delay,
        };
        if let Some(notice) = app.notice()
            && notice != self.notice
            && notice != SLOW_SYNC_HINT
        {
            self.covered = Some(notice.to_string());
        }
        self.notice = format!("{} {what}; retrying {when}", backend.display_name());
        app.status_message.clone_from(&self.notice);
    }
}

/// Mark the app connected, but keep a notice that is on screen.
fn mark_connected(app: &mut App) {
    let notice = std::mem::take(&mut app.status_message);
    app.set_connected();
    if !notice.is_empty() && notice != SLOW_SYNC_HINT {
        app.status_message = notice;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::mock::MockBackend;
    use crate::db::Database;
    use crate::domain::Undo;
    use crate::signal::types::SendToken;

    const EVERY_MINUTE: &str = "mock stopped; retrying every minute";

    /// The main loop with a fake clock and a mock engine.
    struct Loop {
        supervisor: Supervisor,
        backend: MockBackend,
        app: App,
        config: Config,
        now: Instant,
    }

    impl Loop {
        /// The first process was just started.
        fn new() -> Self {
            let config_path = crate::test_support::test_tempdir().join("config.toml");
            let db = Database::open_in_memory().unwrap();
            let mut app = App::new("+10000000000".to_string(), db, &config_path);
            app.pending.engine_start = Some(EngineStart::First);
            app.status_message.clear();
            Self {
                supervisor: Supervisor::default(),
                backend: MockBackend {
                    reconnectable: true,
                    reconnect_ok: true,
                    ..Default::default()
                },
                app,
                config: Config::default(),
                now: Instant::now(),
            }
        }

        async fn tick(&mut self) -> bool {
            self.supervisor
                .tick(&mut self.backend, &mut self.app, &self.config, self.now)
                .await
        }

        async fn after(&mut self, seconds: u64) -> bool {
            self.now += Duration::from_secs(seconds);
            self.tick().await
        }

        /// The process answers a request.
        async fn answers(&mut self) {
            self.backend.answered = true;
            self.tick().await;
        }

        /// The process exits, as `drain_events` records it.
        async fn exits(&mut self) {
            self.app.connected = false;
            self.app
                .connection_error
                .get_or_insert_with(|| "mock: network down".to_string());
            self.tick().await;
        }

        /// Seconds until the supervisor starts another process, or None if
        /// it doesn't within five minutes.
        async fn wait_for_start(&mut self) -> Option<u64> {
            let before = self.backend.reconnect_calls;
            for waited in 0..300 {
                if self.backend.reconnect_calls > before {
                    return Some(waited);
                }
                self.after(1).await;
            }
            None
        }
    }

    #[tokio::test]
    async fn first_start_is_connected_only_after_an_answer() {
        let mut l = Loop::new();
        // A slow start is neither a connection nor an error.
        assert!(!l.after(45).await);
        assert!(!l.app.connected);
        assert_eq!(l.app.pending.engine_start, Some(EngineStart::First));
        assert_eq!(l.app.connection_error, None);
        assert_eq!(l.app.status_message, "");
        assert_eq!(l.backend.reconnect_calls, 0);

        l.answers().await;
        assert!(l.app.connected);
        assert_eq!(l.app.pending.engine_start, None);
        assert!(!l.after(1).await, "nothing left to do");
    }

    /// Replaces `reconnect_success_resets_supervisor_and_resyncs`, which took
    /// a started process for a connection (#918).
    #[tokio::test]
    async fn restart_is_connected_only_after_an_answer() {
        let mut l = Loop::new();
        l.answers().await;
        l.after(3600).await;
        l.exits().await;
        assert_eq!(l.backend.reconnect_calls, 1, "restarted at once");

        let waiting = Some(EngineStart::Retry { attempt: 1, max: 6 });
        assert_eq!(l.app.pending.engine_start, waiting);
        assert!(!l.app.connected, "started is not connected");
        assert_eq!(l.app.connection_error, None);
        assert_eq!(
            l.backend.resync_calls, 1,
            "the resync is what it can answer"
        );

        l.after(20).await;
        assert_eq!(l.app.pending.engine_start, waiting, "still waiting");
        assert!(!l.app.connected);

        l.answers().await;
        assert!(l.app.connected);
        assert_eq!(l.app.pending.engine_start, None);
        assert_eq!(l.backend.resync_calls, 1);
    }

    #[tokio::test]
    async fn exits_without_an_answer_back_off_to_every_minute() {
        let mut l = Loop::new();
        l.exits().await;
        for (attempt, delay) in [(2, 2), (3, 4), (4, 8), (5, 16), (6, 30)] {
            assert_eq!(
                l.app.status_message,
                format!("mock stopped; retrying in {delay}s ({attempt}/6)")
            );
            assert_eq!(
                l.app.connection_error.as_deref(),
                Some("mock: network down")
            );
            assert_eq!(l.wait_for_start().await, Some(delay));
            assert_eq!(
                l.app.pending.engine_start,
                Some(EngineStart::Retry { attempt, max: 6 })
            );
            assert_eq!(l.app.status_message, "", "the retry notice is gone");
            l.exits().await;
            assert!(!l.app.connected);
        }
        for _ in 0..3 {
            assert_eq!(l.app.status_message, EVERY_MINUTE);
            assert_eq!(
                l.app.connection_error.as_deref(),
                Some("mock: network down")
            );
            assert_eq!(l.app.pending.engine_start, None);
            assert_eq!(l.wait_for_start().await, Some(60));
            assert_eq!(l.app.pending.engine_start, Some(EngineStart::SlowRetry));
            assert_eq!(l.app.status_message, "", "the retry notice is gone");
            l.exits().await;
        }
    }

    /// siggy started offline, and the network is back an hour later.
    #[tokio::test]
    async fn recovers_after_many_slow_attempts() {
        let mut l = Loop::new();
        l.exits().await;
        for _ in 0..65 {
            l.wait_for_start().await.expect("never gives up");
            l.exits().await;
        }
        l.wait_for_start().await.expect("never gives up");
        assert!(!l.app.connected);

        l.answers().await;
        assert!(l.app.connected);
        assert_eq!(l.app.connection_error, None);
        assert_eq!(l.app.pending.engine_start, None);
        assert_eq!(l.backend.reconnect_calls, 66);
        assert_eq!(l.backend.resync_calls, 66, "the last start resynced too");

        // Stable again, so the next stop is a new incident.
        l.after(STABLE_UPTIME.as_secs()).await;
        l.exits().await;
        assert_eq!(l.backend.reconnect_calls, 67, "restarted at once");
        assert_eq!(
            l.app.pending.engine_start,
            Some(EngineStart::Retry { attempt: 1, max: 6 })
        );
    }

    /// What [`STABLE_UPTIME`] is for.
    #[tokio::test]
    async fn a_process_that_keeps_dying_starts_once_a_minute_at_most() {
        for uptime in [0, 1, 30, 59, 60, 61, 90] {
            let mut l = Loop::new();
            for _ in 0..10 {
                l.answers().await;
                l.now += Duration::from_secs(uptime);
                let before = l.backend.reconnect_calls;
                l.exits().await;
                if l.backend.reconnect_calls == before {
                    l.wait_for_start().await.unwrap();
                }
            }
            let (calls, begin) = (l.backend.reconnect_calls, l.now);
            for _ in 0..10 {
                l.answers().await;
                l.now += Duration::from_secs(uptime);
                let before = l.backend.reconnect_calls;
                l.exits().await;
                if l.backend.reconnect_calls == before {
                    l.wait_for_start().await.unwrap();
                }
            }
            assert_eq!(l.backend.reconnect_calls - calls, 10);
            let took = (l.now - begin).as_secs();
            assert!(took >= 600, "up {uptime} s: 10 starts in {took} s");
        }
    }

    #[tokio::test]
    async fn answering_and_dying_again_and_again_backs_off_too() {
        let mut l = Loop::new();
        l.answers().await;
        l.after(1).await;
        // It worked, so the first restart is immediate.
        l.exits().await;
        assert_eq!(l.backend.reconnect_calls, 1);
        for delay in [2, 4, 8, 16, 30] {
            l.answers().await;
            assert!(l.app.connected);
            l.after(1).await;
            l.exits().await;
            assert_eq!(l.wait_for_start().await, Some(delay));
        }
        for _ in 0..3 {
            l.answers().await;
            assert!(l.app.connected);
            l.exits().await;
            assert_eq!(l.app.status_message, EVERY_MINUTE);
            assert_eq!(l.wait_for_start().await, Some(60));
        }
    }

    #[tokio::test]
    async fn attempts_start_over_only_after_a_stable_time() {
        let stable = STABLE_UPTIME.as_secs();
        for (uptime, delay) in [(stable - 1, 8), (stable, 0)] {
            let mut l = Loop::new();
            l.exits().await;
            l.wait_for_start().await;
            l.exits().await;
            l.wait_for_start().await;
            l.answers().await;
            l.now += Duration::from_secs(uptime);
            let before = l.backend.reconnect_calls;
            l.exits().await;
            let waited = if l.backend.reconnect_calls > before {
                0
            } else {
                l.wait_for_start().await.unwrap()
            };
            assert_eq!(waited, delay, "after {uptime} s up");
        }
    }

    /// The answer and the exit can both arrive between two passes.
    #[tokio::test]
    async fn an_answer_right_before_the_exit_still_counts() {
        let mut l = Loop::new();
        l.backend.answered = true;
        l.exits().await;
        assert_eq!(l.backend.reconnect_calls, 1, "no backoff: it had worked");
    }

    #[tokio::test]
    async fn a_process_that_cannot_be_started_is_tried_again_too() {
        let mut l = Loop::new();
        l.backend.reconnect_ok = false;
        l.answers().await;
        l.after(3600).await;
        l.exits().await;
        for (attempt, delay) in [(2, 2), (3, 4), (4, 8), (5, 16), (6, 30)] {
            assert_eq!(
                l.app.status_message,
                format!("mock reconnect failed; retrying in {delay}s ({attempt}/6)")
            );
            assert_eq!(
                l.app.connection_error.as_deref(),
                Some("mock: not executable"),
                "the reason of this attempt"
            );
            assert_eq!(l.wait_for_start().await, Some(delay));
        }
        for _ in 0..3 {
            assert_eq!(
                l.app.status_message,
                "mock reconnect failed; retrying every minute"
            );
            assert_eq!(l.wait_for_start().await, Some(60));
        }
        assert_eq!(l.backend.resync_calls, 0);

        l.backend.reconnect_ok = true;
        assert_eq!(l.wait_for_start().await, Some(60));
        assert_eq!(l.app.connection_error, None);
        l.answers().await;
        assert!(l.app.connected);
        assert_eq!(l.backend.resync_calls, 1);
    }

    #[tokio::test]
    async fn other_notices_are_left_alone() {
        let mut l = Loop::new();
        l.exits().await;
        l.app.status_message = "send error: signal-cli is not running".to_string();
        l.wait_for_start().await;
        l.answers().await;
        assert_eq!(
            l.app.status_message,
            "send error: signal-cli is not running"
        );
    }

    /// What failed because the engine stopped is back on screen as soon as
    /// the next process is started, however many that takes, and stays once
    /// it is connected. While waiting, the retry notice shows (#916).
    #[tokio::test]
    async fn a_failure_survives_the_reconnect() {
        for failed_starts in [0, 1, 8] {
            let mut l = Loop::new();
            l.answers().await;
            l.app.status_message = "Pin not sent".to_string();
            l.backend.reconnect_ok = failed_starts == 0;
            l.exits().await;
            for start in 1..=failed_starts {
                assert!(
                    l.app.status_message.contains("; retrying "),
                    "{}",
                    l.app.status_message
                );
                l.backend.reconnect_ok = start == failed_starts;
                l.wait_for_start().await;
            }
            assert!(l.app.pending.engine_start.is_some());
            assert_eq!(l.app.status_message, "Pin not sent", "{failed_starts}");

            // This one exits too, without an answer.
            l.exits().await;
            assert!(l.app.status_message.contains("; retrying "));
            l.wait_for_start().await;
            l.answers().await;
            assert!(l.app.connected);
            assert_eq!(l.app.status_message, "Pin not sent", "{failed_starts}");
        }
    }

    /// Opening another chat clears the notice, but the failure behind it was
    /// never on screen.
    #[tokio::test]
    async fn a_failure_survives_a_change_of_chat_while_waiting() {
        let mut l = Loop::new();
        l.app.status_message = "Pin not sent".to_string();
        l.exits().await;
        l.app.update_status();
        l.wait_for_start().await;
        assert_eq!(l.app.status_message, "Pin not sent");
    }

    #[tokio::test]
    async fn the_newest_failure_is_the_one_that_stays() {
        let mut l = Loop::new();
        l.app.status_message = "Pin not sent".to_string();
        l.exits().await;
        l.app.status_message = "Vote not sent".to_string();
        l.wait_for_start().await;
        assert_eq!(l.app.status_message, "Vote not sent");
        l.exits().await;
        l.wait_for_start().await;
        l.answers().await;
        assert_eq!(l.app.status_message, "Vote not sent");
        // Seen and gone: nothing brings it back.
        l.app.update_status();
        l.exits().await;
        l.wait_for_start().await;
        assert_eq!(l.app.notice(), None);
    }

    /// The hint to check the link is wrong once signal-cli has said why it
    /// stopped (#918).
    #[tokio::test]
    async fn the_slow_sync_hint_does_not_come_back() {
        let mut l = Loop::new();
        l.app.status_message = SLOW_SYNC_HINT.to_string();
        l.exits().await;
        l.wait_for_start().await;
        assert_eq!(l.app.notice(), None);
    }

    /// A restart settles what the old process left unanswered, once, and
    /// nothing that the new one was asked (#916).
    #[tokio::test]
    async fn a_restart_fails_only_what_the_old_process_was_asked() {
        let ask = |l: &mut Loop, id: &str| {
            let report = Undo::Report {
                waiting: None,
                done: format!("{id} done"),
                failed: format!("{id} not done"),
                changes_group: false,
            };
            assert!(undo::settle(
                &mut l.app,
                Ok(SendToken::new(id)),
                Some(report)
            ));
        };
        let waiting = |l: &Loop| -> Vec<String> {
            let undos = l.app.pending.undos.iter();
            undos.map(|f| format!("{:?}", f.token)).collect()
        };
        for (worked, can_start) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut l = Loop::new();
            if worked {
                l.answers().await;
            }
            ask(&mut l, "old");
            l.backend.reconnect_ok = can_start;
            l.exits().await;
            if !worked {
                l.wait_for_start().await;
            }
            assert!(waiting(&l).is_empty(), "also when the start failed");
            if !can_start {
                l.backend.reconnect_ok = true;
                l.wait_for_start().await;
            }
            assert_eq!(
                l.app.status_message,
                "old not done: the connection was lost"
            );

            ask(&mut l, "new");
            l.after(30).await;
            l.answers().await;
            l.after(30).await;
            assert_eq!(waiting(&l).len(), 1, "the new process still has it");
            undo::finish(&mut l.app, &SendToken::new("new"), None);
            assert_eq!(l.app.status_message, "new done");
        }
    }

    /// Neither right after the exit nor when a retry was due (#1042). One
    /// that is running is still marked connected, as blocks wait for that.
    #[tokio::test]
    async fn quitting_starts_no_other_process() {
        for retry_is_due in [false, true] {
            let mut l = Loop::new();
            if retry_is_due {
                l.exits().await;
                l.app.should_quit = true;
            } else {
                l.app.should_quit = true;
                l.answers().await;
                assert!(l.app.connected);
                l.exits().await;
            }
            assert_eq!(l.wait_for_start().await, None);
            assert_eq!(l.backend.reconnect_calls, 0);
        }
    }

    #[tokio::test]
    async fn backends_without_reconnect_are_not_supervised() {
        let mut l = Loop::new();
        l.backend.reconnectable = false;
        l.answers().await;
        assert!(!l.app.connected, "they track their own connection");
        l.exits().await;
        assert_eq!(l.wait_for_start().await, None);
        assert_eq!(l.backend.reconnect_calls, 0);
    }
}
