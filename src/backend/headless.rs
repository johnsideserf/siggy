//! Engine seam for the headless CLI modes (`--send`, `--receive`,
//! `--watch`; #686).
//!
//! Those modes need raw "send one text" and "next event" access without an
//! [`App`](crate::app::App), which the [`Backend`](super::Backend) trait
//! deliberately does not expose. [`Headless`] is that narrower contract,
//! with one cfg-selected implementation per engine, so a native build is
//! native end to end instead of shelling out to signal-cli for the oneshot
//! commands. [`start`] is the instance-free entry point, the headless twin
//! of [`super::probe_link_state`].

use anyhow::Result;

#[cfg(feature = "signal-cli-backend")]
use super::signal_cli::disconnect_message;
#[cfg(feature = "signal-cli-backend")]
use crate::config::Config;
use crate::signal::types::{SendToken, SignalEvent};

/// What the headless modes need from an engine.
pub trait Headless {
    /// Next backend event, or `None` once the engine has stopped
    /// (signal-cli exited, native supervisor terminated).
    async fn next_event(&mut self) -> Option<SignalEvent>;

    /// Send one plain-text message. `recipient` is a phone number, ACI
    /// uuid, `u:`-prefixed username, or (with `is_group`) a group id. The
    /// returned token correlates the eventual `SendTimestamp` /
    /// `SendFailed` event.
    async fn send_text(&mut self, recipient: &str, body: &str, is_group: bool)
    -> Result<SendToken>;

    /// Ask for the contacts, which arrive as a `ContactList` event. Returns
    /// whether this engine can tell.
    async fn request_contacts(&mut self) -> Result<bool>;

    /// Stop the engine. Returns a user-facing reason when it had already
    /// stopped with an error, or for a recognised fatal cause (account lock
    /// held, not registered, relink needed), so the caller can report it
    /// instead of exiting cleanly.
    async fn finish(&mut self) -> Option<String>;
}

/// Start the compiled-in engine for a headless command.
#[cfg(feature = "signal-cli-backend")]
pub async fn start(config: &Config) -> Result<crate::signal::client::SignalClient> {
    crate::signal::client::SignalClient::spawn(config).await
}

/// Like [`start`], only to send. Nothing shows or stores a message that
/// comes in meanwhile, so signal-cli leaves them on the server (#930).
#[cfg(feature = "signal-cli-backend")]
pub async fn start_send_only(config: &Config) -> Result<crate::signal::client::SignalClient> {
    crate::signal::client::SignalClient::spawn_send_only(config).await
}

#[cfg(feature = "signal-cli-backend")]
impl Headless for crate::signal::client::SignalClient {
    async fn next_event(&mut self) -> Option<SignalEvent> {
        match self.event_rx.recv().await {
            Some(SignalEvent::Disconnected) | None => None,
            other => other,
        }
    }

    async fn send_text(
        &mut self,
        recipient: &str,
        body: &str,
        is_group: bool,
    ) -> Result<SendToken> {
        self.send_message(recipient, body, is_group, &[], &[], &[], None, None)
            .await
    }

    async fn request_contacts(&mut self) -> Result<bool> {
        self.list_contacts().await.map(|_| true)
    }

    async fn finish(&mut self) -> Option<String> {
        let failed = self.exit_status().await.filter(|status| !status.success());
        let _ = self.shutdown().await;
        let stderr = self.stderr_output();
        crate::cli_stderr_hint(&stderr)
            .map(str::to_string)
            .or_else(|| failed.map(|s| disconnect_message(&stderr, Some(s.code()))))
    }
}

#[cfg(feature = "native-backend")]
pub use native_impl::{start, start_send_only};

#[cfg(feature = "native-backend")]
mod native_impl {
    use std::time::Duration;

    use anyhow::Result;

    use super::Headless;
    use crate::backend::native::receive::{NO_NUMBER, UNDECRYPTABLE};
    use crate::backend::native::send::SendCommand;
    use crate::backend::native::supervisor::{self, EngineStatus, ReceiveEngine};
    use crate::backend::native::{CRASHED, NativeBackend, store};
    use crate::config::Config;
    use crate::signal::types::{LinkState, SendToken, SignalEvent, UserStatus};

    /// How long `--send @user` waits for the username lookup before giving
    /// up (the send itself then has its own confirmation timeout).
    const USERNAME_LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);

    /// The native engine driven without an `App`: the same receive
    /// supervisor and send loop the TUI uses.
    pub struct NativeHeadless {
        engine: ReceiveEngine,
        /// Last wire timestamp handed out (KTD-4, same rule as
        /// `NativeBackend::next_wire_ts`).
        last_wire_ts: i64,
        /// The supervisor's Terminal copy, once observed.
        terminal: Option<String>,
    }

    /// Gate on the store's link state before spawning anything, so an
    /// unlinked account gets the same recovery copy as `--check` instead of
    /// a supervisor that opens (and creates) an empty store.
    pub async fn start(config: &Config) -> Result<NativeHeadless> {
        match NativeBackend::link_state(config).await {
            LinkState::Linked => {}
            LinkState::Unlinked => anyhow::bail!(
                "this account is not registered - run `siggy --setup` to link a device"
            ),
            LinkState::Corrupt => anyhow::bail!(
                "local account data is unusable - run `siggy --reset-account`, then `siggy --setup`"
            ),
        }
        // Journal into siggy.db when it exists (KTD-2): the receive stream
        // acks envelopes before yielding them, so rows this process pulls
        // are replayed into the TUI's history on its next startup instead
        // of being lost.
        let db_path = crate::resolve_db_path(config);
        let journal_db = db_path.exists().then_some(db_path);
        // Same download dir as the TUI, so attachments a oneshot pulls (and
        // the journaled paths replayed later) land where the TUI looks.
        let blocked = tui_blocked_set(journal_db.as_deref());
        let engine = supervisor::spawn(
            store::store_file(&config.account),
            journal_db,
            config.download_dir.clone(),
            blocked,
        )?;
        Ok(NativeHeadless::new(engine))
    }

    /// The native engine always receives, and [`start`] journals what comes
    /// in for the TUI.
    pub async fn start_send_only(config: &Config) -> Result<NativeHeadless> {
        start(config).await
    }

    /// The TUI's blocked conversations (U16 PR C), so a oneshot drops the
    /// same traffic the TUI's engine would - and journals none of it into
    /// siggy.db for the TUI to replay later. No DB means the TUI never ran
    /// and nothing is blocked; an unreadable one is logged and treated as
    /// empty (the oneshot still runs, as it did before blocking existed).
    fn tui_blocked_set(db_path: Option<&std::path::Path>) -> std::collections::HashSet<String> {
        let Some(path) = db_path else {
            return Default::default();
        };
        match crate::db::Database::open(path).and_then(|db| db.load_blocked()) {
            Ok(blocked) => blocked,
            Err(e) => {
                crate::debug_log::logf(format_args!("headless: blocked list unreadable: {e}"));
                Default::default()
            }
        }
    }

    impl NativeHeadless {
        pub(crate) fn new(engine: ReceiveEngine) -> Self {
            Self {
                engine,
                last_wire_ts: 0,
                terminal: None,
            }
        }

        fn next_wire_ts(&mut self) -> i64 {
            let now = chrono::Utc::now().timestamp_millis();
            let ts = now.max(self.last_wire_ts + 1);
            self.last_wire_ts = ts;
            ts
        }

        fn command(&self, command: SendCommand) -> Result<()> {
            self.engine
                .commands
                .send(command)
                .map_err(|_| anyhow::anyhow!("native engine stopped"))
        }

        /// Resolve a `u:` username to its ACI uuid over the engine's lookup
        /// command. Unrelated events arriving meanwhile are dropped: only
        /// `--send` targets usernames, and it ignores them anyway.
        async fn resolve_username(&mut self, username: &str) -> Result<String> {
            self.command(SendCommand::ResolveUsername {
                username: username.to_string(),
            })?;
            let recipient = format!("u:{username}");
            let lookup = async {
                loop {
                    match self.next_event().await {
                        Some(SignalEvent::UserStatusList(statuses)) => {
                            if let Some(found) = username_lookup_result(&statuses, &recipient) {
                                return found;
                            }
                        }
                        Some(SignalEvent::Error(e)) if e != UNDECRYPTABLE && e != NO_NUMBER => {
                            return Err(anyhow::anyhow!("{e}"));
                        }
                        Some(_) => {}
                        None => anyhow::bail!("native engine stopped during username lookup"),
                    }
                }
            };
            tokio::time::timeout(USERNAME_LOOKUP_TIMEOUT, lookup)
                .await
                .map_err(|_| anyhow::anyhow!("timed out looking up username {username}"))?
        }
    }

    /// The lookup answer for `recipient` (`u:name`) in a `UserStatusList`,
    /// if present: its ACI uuid, or an error when the name is unregistered.
    pub(super) fn username_lookup_result(
        statuses: &[UserStatus],
        recipient: &str,
    ) -> Option<Result<String>> {
        let status = statuses.iter().find(|s| s.recipient == recipient)?;
        Some(match (&status.uuid, status.registered) {
            (Some(uuid), true) => Ok(uuid.clone()),
            _ => Err(anyhow::anyhow!(
                "no Signal account has username {recipient}"
            )),
        })
    }

    impl Headless for NativeHeadless {
        async fn next_event(&mut self) -> Option<SignalEvent> {
            if self.terminal.is_some() {
                return None;
            }
            loop {
                tokio::select! {
                    // Drain queued events before acting on a status change.
                    biased;
                    event = self.engine.events.recv() => {
                        if let Some(event) = event {
                            return Some(event.event);
                        }
                        // The engine is gone. Its reason can still be unseen,
                        // because this branch goes first.
                        let status = self.engine.status.borrow_and_update().clone();
                        self.terminal = Some(match status {
                            EngineStatus::Terminal(msg) => msg,
                            _ => CRASHED.into(),
                        });
                        return None;
                    }
                    changed = self.engine.status.changed() => {
                        let status = self.engine.status.borrow_and_update().clone();
                        if let EngineStatus::Terminal(msg) = status {
                            self.terminal = Some(msg);
                            return None;
                        }
                        if changed.is_err() {
                            // Supervisor gone without a Terminal status
                            // (panic): the event channel stays open while
                            // the send loop lives, so stop here.
                            self.terminal = Some(CRASHED.into());
                            return None;
                        }
                    }
                }
            }
        }

        async fn send_text(
            &mut self,
            recipient: &str,
            body: &str,
            is_group: bool,
        ) -> Result<SendToken> {
            // The native send path resolves numbers and uuids only; a
            // username needs its lookup first (the TUI's /join does the
            // same round-trip before a conversation exists).
            let recipient = match recipient.strip_prefix("u:") {
                Some(username) if !is_group => self.resolve_username(username).await?,
                _ => recipient.to_string(),
            };
            let wire_ts = self.next_wire_ts();
            let token = SendToken::new(wire_ts.to_string());
            let body = body.to_string();
            let command = if is_group {
                SendCommand::GroupMessage {
                    token: token.clone(),
                    group_id: recipient,
                    body,
                    // Text-only oneshot (`send_text`).
                    attachment: None,
                    rich: Default::default(),
                    timestamp_ms: wire_ts as u64,
                }
            } else {
                SendCommand::Message {
                    token: token.clone(),
                    recipient,
                    body,
                    // Text-only oneshot (`send_text`).
                    attachment: None,
                    rich: Default::default(),
                    timestamp_ms: wire_ts as u64,
                }
            };
            self.command(command)?;
            Ok(token)
        }

        // The engine reports contacts only when they change.
        async fn request_contacts(&mut self) -> Result<bool> {
            Ok(false)
        }

        async fn finish(&mut self) -> Option<String> {
            self.terminal.clone()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::backend::native::supervisor::EngineEvent;
        use tokio::sync::{mpsc, watch};

        fn headless() -> (
            mpsc::UnboundedSender<EngineEvent>,
            watch::Sender<EngineStatus>,
            mpsc::UnboundedReceiver<SendCommand>,
            NativeHeadless,
        ) {
            let (event_tx, event_rx) = mpsc::unbounded_channel();
            let (status_tx, status_rx) = watch::channel(EngineStatus::Connecting);
            let (command_tx, command_rx) = mpsc::unbounded_channel();
            let engine = ReceiveEngine::for_test(event_rx, status_rx, command_tx);
            (event_tx, status_tx, command_rx, NativeHeadless::new(engine))
        }

        #[tokio::test]
        async fn events_pass_through_and_terminal_status_ends_the_stream() {
            let (event_tx, status_tx, _command_rx, mut h) = headless();
            status_tx.send(EngineStatus::Connected).unwrap();
            event_tx
                .send(EngineEvent {
                    journal_id: None,
                    event: SignalEvent::SyncComplete,
                })
                .unwrap();
            assert!(matches!(
                h.next_event().await,
                Some(SignalEvent::SyncComplete)
            ));

            status_tx
                .send(EngineStatus::Terminal("relink needed".into()))
                .unwrap();
            assert!(h.next_event().await.is_none());
            assert!(h.next_event().await.is_none(), "stays stopped");
            assert_eq!(h.finish().await.as_deref(), Some("relink needed"));
        }

        /// The supervisor can send its reason and exit before anyone looks.
        /// `--receive` must still say why it stopped.
        #[tokio::test]
        async fn the_reason_arrives_after_the_engine_is_gone() {
            let (event_tx, status_tx, _command_rx, mut h) = headless();
            let (journal_id, event) = (None, SignalEvent::SyncComplete);
            event_tx.send(EngineEvent { journal_id, event }).unwrap();
            status_tx
                .send(EngineStatus::Terminal("relink needed".into()))
                .unwrap();
            drop((event_tx, status_tx));

            let queued = h.next_event().await;
            assert!(matches!(queued, Some(SignalEvent::SyncComplete)));
            assert!(h.next_event().await.is_none());
            assert_eq!(h.finish().await.as_deref(), Some("relink needed"));
        }

        #[tokio::test]
        async fn a_crash_without_a_reason_is_reported() {
            let (event_tx, status_tx, _command_rx, mut h) = headless();
            drop((event_tx, status_tx));
            assert!(h.next_event().await.is_none());
            assert_eq!(
                h.finish().await.as_deref(),
                Some("native engine stopped unexpectedly")
            );
        }

        #[tokio::test]
        async fn sends_route_to_the_engine_with_increasing_wire_timestamps() {
            let (_event_tx, _status_tx, mut command_rx, mut h) = headless();
            let first = h.send_text("+15550001111", "one", false).await.unwrap();
            let second = h.send_text("Z3JvdXBpZA==", "two", true).await.unwrap();

            let SendCommand::Message {
                token, recipient, ..
            } = command_rx.try_recv().unwrap()
            else {
                panic!("expected 1:1 Message");
            };
            assert_eq!((token, recipient.as_str()), (first.clone(), "+15550001111"));
            let SendCommand::GroupMessage {
                token, group_id, ..
            } = command_rx.try_recv().unwrap()
            else {
                panic!("expected GroupMessage");
            };
            assert_eq!((token, group_id.as_str()), (second.clone(), "Z3JvdXBpZA=="));
            assert!(
                second.to_string().parse::<i64>().unwrap()
                    > first.to_string().parse::<i64>().unwrap()
            );
        }

        /// #643 U16 PR C: a oneshot `--receive` filters what the TUI
        /// blocked, so it neither prints that traffic nor journals it into
        /// siggy.db for the TUI to replay. No DB (never ran the TUI) means
        /// nothing is blocked.
        #[test]
        fn oneshots_load_the_tui_blocked_set() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("siggy.db");
            let db = crate::db::Database::open(&path).unwrap();
            for (id, is_group) in [("+15550001111", false), ("Z3JvdXBpZA==", true)] {
                db.upsert_conversation(id, id, is_group).unwrap();
                db.set_blocked(id, true).unwrap();
            }
            db.upsert_conversation("+15550002222", "Bob", false)
                .unwrap();
            drop(db);

            let blocked = tui_blocked_set(Some(&path));
            assert_eq!(
                blocked,
                ["+15550001111", "Z3JvdXBpZA=="]
                    .into_iter()
                    .map(String::from)
                    .collect()
            );
            assert!(tui_blocked_set(None).is_empty());
        }

        #[tokio::test]
        async fn send_with_dead_engine_errors() {
            let (_event_tx, _status_tx, command_rx, mut h) = headless();
            drop(command_rx);
            assert!(h.send_text("+15550001111", "hi", false).await.is_err());
        }

        /// It is about another message, not the answer to the lookup.
        #[tokio::test]
        async fn a_message_that_cant_be_shown_does_not_end_a_username_lookup() {
            let (event_tx, _status_tx, _command_rx, mut h) = headless();
            let found = UserStatus {
                recipient: "u:ada.42".into(),
                username: Some("ada.42".into()),
                uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
                registered: true,
            };
            for event in [
                SignalEvent::Error(UNDECRYPTABLE.into()),
                SignalEvent::Error(NO_NUMBER.into()),
                SignalEvent::UserStatusList(vec![found]),
            ] {
                let journal_id = None;
                event_tx.send(EngineEvent { journal_id, event }).unwrap();
            }
            let uuid = h.resolve_username("ada.42").await.unwrap();
            assert_eq!(uuid, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
        }

        #[test]
        fn username_lookup_result_matches_the_requested_name() {
            let found = UserStatus {
                recipient: "u:ada.42".into(),
                username: Some("ada.42".into()),
                uuid: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
                registered: true,
            };
            let missing = UserStatus {
                recipient: "u:nobody.1".into(),
                username: Some("nobody.1".into()),
                uuid: None,
                registered: false,
            };
            let statuses = [found, missing];
            assert_eq!(
                username_lookup_result(&statuses, "u:ada.42")
                    .unwrap()
                    .unwrap(),
                "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"
            );
            assert!(
                username_lookup_result(&statuses, "u:nobody.1")
                    .unwrap()
                    .is_err()
            );
            assert!(username_lookup_result(&statuses, "u:other.2").is_none());
        }
    }
}
