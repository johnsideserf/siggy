//! signal-cli child process bridge over JSON-RPC.
//!
//! [`SignalClient`] spawns signal-cli and runs two tokio tasks: a stdout
//! reader that parses JSON-RPC frames into [`SignalEvent`]s, and a stdin
//! writer that sends [`JsonRpcRequest`]s. The `pending_requests` map
//! correlates response IDs with the originating method so the reader can
//! emit the right event variant. Notifications (incoming messages, typing,
//! receipts) and RPC results both flow through the same mpsc channel.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Maximum size of the stderr capture buffer (~1 MB).
const MAX_STDERR_LEN: usize = 1_000_000;

use super::parse::{
    OLDER_GROUPS, OWN_PROFILE, parse_block_report, parse_rpc_result, parse_signal_event,
};
use crate::config::Config;
use crate::signal::types::*;

/// Maximum age for pending RPC entries before they are considered stale.
const PENDING_REQUEST_TTL: Duration = Duration::from_secs(60);

/// Longest wait for the end of stderr after stdout has ended. Both end with
/// the process, unless a child of signal-cli keeps stderr open.
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// Longest wait for signal-cli to exit after its stdout has ended.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
const EXIT_GRACE: Duration = Duration::from_secs(2);

// Compiled but unused under the native feature: see the impl note below.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
pub struct SignalClient {
    child: Child,
    stdin_tx: mpsc::Sender<String>,
    pub event_rx: mpsc::Receiver<SignalEvent>,
    account: String,
    pending_requests: Arc<Mutex<HashMap<String, (String, Instant)>>>,
    stderr_buffer: Arc<Mutex<String>>,
    /// signal-cli has answered a request or delivered an event (#918).
    answered: Arc<AtomicBool>,
    /// signal-cli's stdout has ended: nothing sent from now on is answered.
    ended: Arc<AtomicBool>,
}

// Under the native feature the signal-cli adapter and the signal-cli
// headless engine (backend::headless, #686) are compiled out, leaving
// SignalClient with no caller in the binary. It stays compiled because the
// lib target re-exports `signal`; allow the orphaned items rather than
// cfg-ing them one by one.
#[cfg_attr(feature = "native-backend", allow(dead_code))]
impl SignalClient {
    pub async fn spawn(config: &Config) -> Result<Self> {
        // siggy doesn't show stories, so signal-cli needn't fetch them (#933).
        Self::spawn_with(config, &["--ignore-stories"]).await
    }

    /// Start signal-cli without fetching messages, which would then be gone
    /// for everyone else: Signal delivers each one once (#930).
    pub async fn spawn_send_only(config: &Config) -> Result<Self> {
        Self::spawn_with(config, &["--receive-mode", "manual"]).await
    }

    async fn spawn_with(config: &Config, options: &[&str]) -> Result<Self> {
        let mut cmd = Command::new(&config.signal_cli_path);
        if !config.account.is_empty() {
            cmd.arg("-a").arg(&config.account);
        }
        cmd.arg("jsonRpc").args(options);
        cmd.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "Failed to spawn signal-cli at '{}'. Is it installed and in PATH?",
                config.signal_cli_path
            )
        })?;

        let stdout = child.stdout.take().context("Failed to capture stdout")?;
        let stdin = child.stdin.take().context("Failed to capture stdin")?;
        let stderr = child.stderr.take().context("Failed to capture stderr")?;

        let (event_tx, event_rx) = mpsc::channel::<SignalEvent>(256);
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(64);

        let download_dir = config.download_dir.clone();
        let pending_requests: Arc<Mutex<HashMap<String, (String, Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let pending_clone = Arc::clone(&pending_requests);
        let answered = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));

        // Stderr reader task — capture signal-cli error output
        let stderr_buffer: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let stderr_clone = Arc::clone(&stderr_buffer);
        let stderr_task = tokio::spawn(async move {
            let reader = BufReader::new(stderr);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                crate::debug_log::logf(format_args!("signal-cli stderr: {line}"));
                if let Ok(mut buf) = stderr_clone.lock() {
                    if !buf.is_empty() {
                        buf.push('\n');
                    }
                    buf.push_str(&line);
                    if buf.len() > MAX_STDERR_LEN {
                        let drain_to = buf.len() - MAX_STDERR_LEN / 2;
                        buf.drain(..drain_to);
                    }
                }
            }
        });

        // Stdout reader task — parse JSON-RPC messages from signal-cli
        let (answered_flag, ended_flag) = (Arc::clone(&answered), Arc::clone(&ended));
        tokio::spawn(async move {
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();

            while let Ok(Some(line)) = lines.next_line().await {
                if !answered_flag.load(Ordering::SeqCst) && shows_running(&line, &pending_clone) {
                    answered_flag.store(true, Ordering::SeqCst);
                }
                for event in stdout_line_events(&line, &pending_clone, &download_dir) {
                    if crate::debug_log::redact() {
                        crate::debug_log::logf(format_args!("event: {}", event.redacted_summary()));
                    } else {
                        crate::debug_log::logf(format_args!("event: {event:?}"));
                    }

                    if event_tx.send(event).await.is_err() {
                        return;
                    }
                }
            }

            // stdout hit EOF: signal-cli exited. Fail any in-flight sends so their
            // local messages leave the Sending state, then emit an explicit
            // Disconnected before the channel closes (#497). `ended` comes
            // first: a request registered after the drain is refused by
            // send_rpc instead of waiting forever (#918).
            ended_flag.store(true, Ordering::SeqCst);
            for event in drain_pending_as_failures(&pending_clone) {
                if event_tx.send(event).await.is_err() {
                    return;
                }
            }
            // The reason for the exit is on stderr; give it time to be read.
            let _ = tokio::time::timeout(STDERR_GRACE, stderr_task).await;
            let _ = event_tx.send(SignalEvent::Disconnected).await;
        });

        // Stdin writer task — send JSON-RPC requests to signal-cli
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(msg) = stdin_rx.recv().await {
                if stdin.write_all(msg.as_bytes()).await.is_err() {
                    break;
                }
                if stdin.write_all(b"\n").await.is_err() {
                    break;
                }
                if stdin.flush().await.is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            child,
            stdin_tx,
            event_rx,
            account: config.account.clone(),
            pending_requests,
            stderr_buffer,
            answered,
            ended,
        })
    }

    /// Whether this process has shown that it works. signal-cli checks the
    /// account, over the network, before it reads requests or receives
    /// messages, and exits if that fails. So a started process proves
    /// nothing, but any reply or notification does (#918).
    pub fn has_answered(&self) -> bool {
        self.answered.load(Ordering::SeqCst)
    }

    /// Set the target field on params for recipient/groupId based on is_group.
    /// The non-group case wraps recipient in a single-element array because that's
    /// the shape signal-cli expects for almost every RPC that takes one. The few
    /// special cases (sendReaction wants a bare string; block/unblock want a single
    /// groupId in an array) build their target field by hand.
    fn set_target(params: &mut serde_json::Value, recipient: &str, is_group: bool) {
        if is_group {
            params["groupId"] = serde_json::Value::String(recipient.to_string());
        } else {
            params["recipient"] = serde_json::json!([recipient]);
        }
    }

    /// Build the JSON-RPC envelope, send to signal-cli's stdin, and register the
    /// rpc id with `method` so the stdout reader can correlate the response.
    /// Returns the rpc id so callers that need to track the send (send_message,
    /// send_edit_message) can correlate the result.
    ///
    /// Fails if signal-cli has exited. The check comes after registering, so
    /// a request is either refused here or settled by the reader: answered,
    /// or failed by its last drain. Never both.
    async fn send_rpc(&self, method: &str, params: serde_json::Value) -> Result<String> {
        let id = send_rpc_impl(&self.stdin_tx, &self.pending_requests, method, params).await;
        if self.ended.load(Ordering::SeqCst) {
            let settled = id.as_ref().is_ok_and(|id| {
                self.pending_requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id)
                    .is_none()
            });
            if !settled {
                anyhow::bail!("signal-cli is not running");
            }
        }
        id
    }

    /// Whether the RPC `id` still awaits signal-cli's reply. False once the
    /// reply was read, or after the stale-entry sweep dropped it.
    pub fn is_request_pending(&self, id: &str) -> bool {
        self.pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }

    /// Whether a request with this method still awaits its reply.
    pub fn awaits_reply_to(&self, method: &str) -> bool {
        self.pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|(asked, _)| asked == method)
    }

    /// Add a textStyle param with signal-cli's "start:length:STYLE" strings
    /// (UTF-16 offsets). No-op when there are no style ranges.
    fn set_text_styles(params: &mut serde_json::Value, text_styles: &[(usize, usize, StyleType)]) {
        if text_styles.is_empty() {
            return;
        }
        let arr: Vec<serde_json::Value> = text_styles
            .iter()
            .map(|(start, len, style)| {
                serde_json::Value::String(format!("{start}:{len}:{}", style.wire_name()))
            })
            .collect();
        params["textStyle"] = serde_json::Value::Array(arr);
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        recipient: &str,
        body: &str,
        is_group: bool,
        mentions: &[(usize, String)],
        text_styles: &[(usize, usize, StyleType)],
        attachments: &[&Path],
        preview: Option<&LinkPreview>,
        quote: Option<(&str, i64, &str)>,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "message": body,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        Self::set_text_styles(&mut params, text_styles);

        // Sender-generated link preview (#267). The URL must also appear in
        // the message body; the composer guarantees that.
        if let Some(p) = preview {
            params["previewUrl"] = serde_json::json!(p.url);
            if let Some(ref title) = p.title {
                params["previewTitle"] = serde_json::json!(title);
            }
            if let Some(ref description) = p.description {
                params["previewDescription"] = serde_json::json!(description);
            }
            if let Some(ref image_path) = p.image_path {
                params["previewImage"] = serde_json::json!(image_path);
            }
        }

        if !mentions.is_empty() {
            // signal-cli expects mentions as colon-separated strings: "start:length:uuid"
            let mention_arr: Vec<serde_json::Value> = mentions
                .iter()
                .map(|(start, uuid)| serde_json::Value::String(format!("{start}:1:{uuid}")))
                .collect();
            params["mention"] = serde_json::Value::Array(mention_arr);
        }

        if !attachments.is_empty() {
            let att_arr: Vec<serde_json::Value> = attachments
                .iter()
                .map(|p| serde_json::Value::String(p.to_string_lossy().to_string()))
                .collect();
            params["attachment"] = serde_json::Value::Array(att_arr);
        }

        if let Some((author, timestamp, body_text)) = quote {
            params["quoteTimestamp"] = serde_json::json!(timestamp);
            params["quoteAuthor"] = serde_json::json!(author);
            params["quoteMessage"] = serde_json::json!(body_text);
        }

        let id = self.send_rpc("send", params).await?;
        Ok(SendToken::new(id))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_edit_message(
        &self,
        recipient: &str,
        body: &str,
        is_group: bool,
        edit_timestamp: i64,
        mentions: &[(usize, String)],
        text_styles: &[(usize, usize, StyleType)],
        quote: Option<(&str, i64, &str)>,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "message": body,
            "account": self.account,
            "editTimestamp": edit_timestamp,
        });
        Self::set_target(&mut params, recipient, is_group);
        Self::set_text_styles(&mut params, text_styles);

        if !mentions.is_empty() {
            let mention_arr: Vec<serde_json::Value> = mentions
                .iter()
                .map(|(start, uuid)| serde_json::Value::String(format!("{start}:1:{uuid}")))
                .collect();
            params["mention"] = serde_json::Value::Array(mention_arr);
        }

        if let Some((author, timestamp, body_text)) = quote {
            params["quoteTimestamp"] = serde_json::json!(timestamp);
            params["quoteAuthor"] = serde_json::json!(author);
            params["quoteMessage"] = serde_json::json!(body_text);
        }

        let id = self.send_rpc("send", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_remote_delete(
        &self,
        recipient: &str,
        is_group: bool,
        target_timestamp: i64,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "targetTimestamp": target_timestamp,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        let id = self.send_rpc("remoteDelete", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_pin_message(
        &self,
        recipient: &str,
        is_group: bool,
        target_author: &str,
        target_timestamp: i64,
        pin_duration: i64,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "targetAuthor": target_author,
            "targetTimestamp": target_timestamp,
            "pinDuration": pin_duration,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        let id = self.send_rpc("sendPinMessage", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_unpin_message(
        &self,
        recipient: &str,
        is_group: bool,
        target_author: &str,
        target_timestamp: i64,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "targetAuthor": target_author,
            "targetTimestamp": target_timestamp,
            "pinDuration": -1,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        let id = self.send_rpc("sendUnpinMessage", params).await?;
        Ok(SendToken::new(id))
    }

    /// Ask for the group list; returns the RPC id, like [`Self::list_contacts`].
    pub async fn list_groups(&self) -> Result<String> {
        self.send_rpc("listGroups", serde_json::json!({ "account": self.account }))
            .await
    }

    /// Ask for the contact list; returns the RPC id (#887: the contact
    /// refresh gate tracks it to keep one refresh in flight).
    pub async fn list_contacts(&self) -> Result<String> {
        self.send_rpc(
            "listContacts",
            serde_json::json!({ "account": self.account }),
        )
        .await
    }

    /// Ask signal-cli for its version ([`SignalEvent::EngineVersion`]).
    pub async fn version(&self) -> Result<()> {
        self.send_rpc("version", serde_json::json!({})).await?;
        Ok(())
    }

    pub async fn list_identities(&self) -> Result<()> {
        self.send_rpc(
            "listIdentities",
            serde_json::json!({ "account": self.account }),
        )
        .await?;
        Ok(())
    }

    /// Resolve a Signal username (`name.123`, no `@`/`u:` prefix) to its
    /// account uuid and registration status (#612). The correlated response
    /// parses into [`SignalEvent::UserStatusList`].
    pub async fn get_user_status(&self, username: &str) -> Result<()> {
        self.send_rpc(
            "getUserStatus",
            serde_json::json!({
                "account": self.account,
                "username": [username],
            }),
        )
        .await?;
        Ok(())
    }

    pub async fn trust_identity(&self, recipient: &str, safety_number: &str) -> Result<()> {
        let params = build_trust_params(&self.account, recipient, safety_number);
        self.send_rpc("trust", params).await?;
        Ok(())
    }

    /// Note: previously this method did not register in pending_requests. After this
    /// refactor it goes through send_rpc and will be registered. The entry will be
    /// swept by the existing TTL cleanup if signal-cli never sends a correlated
    /// response, and the parser falls through to default for unknown methods.
    pub async fn send_sync_request(&self) -> Result<()> {
        self.send_rpc(
            "sendSyncRequest",
            serde_json::json!({ "account": self.account }),
        )
        .await?;
        Ok(())
    }

    pub async fn send_reaction(
        &self,
        recipient: &str,
        is_group: bool,
        emoji: &str,
        target_author: &str,
        target_timestamp: i64,
        remove: bool,
    ) -> Result<SendToken> {
        let params = build_send_reaction_params(
            &self.account,
            recipient,
            is_group,
            emoji,
            target_author,
            target_timestamp,
            remove,
        );
        let id = self.send_rpc("sendReaction", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_typing(&self, recipient: &str, is_group: bool, stop: bool) -> Result<()> {
        let mut params = serde_json::json!({ "account": self.account });
        Self::set_target(&mut params, recipient, is_group);
        if stop {
            params["stop"] = serde_json::json!(true);
        }
        // signal-cli's JSON-RPC method is `sendTyping` (the CLI subcommand name);
        // `sendTypingIndicator` does not exist and surfaced as a spurious
        // "signal-cli looks outdated" hint on every keystroke burst (#732).
        self.send_rpc("sendTyping", params).await?;
        Ok(())
    }

    /// Send a read receipt to a single recipient for one or more message timestamps.
    /// Fire-and-forget — no useful result is expected from signal-cli.
    pub async fn send_read_receipt(&self, recipient: &str, timestamps: &[i64]) -> Result<String> {
        let params = build_send_read_receipt_params(&self.account, recipient, timestamps);
        self.send_rpc("sendReceipt", params).await
    }

    /// Accept or delete a message request.
    pub async fn send_message_request_response(
        &self,
        recipient: &str,
        is_group: bool,
        response_type: &str,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "type": response_type,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        let id = self.send_rpc("sendMessageRequestResponse", params).await?;
        Ok(SendToken::new(id))
    }

    /// Set the disappearing message timer for a 1:1 contact.
    pub async fn send_update_contact_expiration(
        &self,
        recipient: &str,
        seconds: i64,
    ) -> Result<SendToken> {
        let params = build_update_contact_expiration_params(&self.account, recipient, seconds);
        let id = self.send_rpc("updateContact", params).await?;
        Ok(SendToken::new(id))
    }

    /// Create a new group with the given name (optionally with initial members).
    pub async fn create_group(&self, name: &str, members: &[String]) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "name": name,
            "account": self.account,
        });
        if !members.is_empty() {
            params["members"] = serde_json::json!(members);
        }
        let id = self.send_rpc("updateGroup", params).await?;
        Ok(SendToken::new(id))
    }

    /// Add members to an existing group.
    pub async fn add_group_members(&self, group_id: &str, members: &[String]) -> Result<SendToken> {
        let params = serde_json::json!({
            "groupId": group_id,
            "members": members,
            "account": self.account,
        });
        let id = self.send_rpc("updateGroup", params).await?;
        Ok(SendToken::new(id))
    }

    /// Remove members from an existing group.
    pub async fn remove_group_members(
        &self,
        group_id: &str,
        members: &[String],
    ) -> Result<SendToken> {
        let params = serde_json::json!({
            "groupId": group_id,
            "removeMembers": members,
            "account": self.account,
        });
        let id = self.send_rpc("updateGroup", params).await?;
        Ok(SendToken::new(id))
    }

    /// Rename an existing group.
    pub async fn rename_group(&self, group_id: &str, name: &str) -> Result<SendToken> {
        let params = serde_json::json!({
            "groupId": group_id,
            "name": name,
            "account": self.account,
        });
        let id = self.send_rpc("updateGroup", params).await?;
        Ok(SendToken::new(id))
    }

    /// Ask for our own profile. signal-cli fetches it from the server, and
    /// the answer becomes [`SignalEvent::OwnProfile`]. `allRecipients` is
    /// needed because our own account may not count as a contact.
    pub async fn load_own_profile(&self) -> Result<SendToken> {
        let params = serde_json::json!({
            "account": self.account,
            "recipient": [self.account],
            "allRecipients": true,
        });
        self.send_rpc(OWN_PROFILE, params).await.map(SendToken::new)
    }

    /// Update the user's Signal profile. signal-cli keeps a field that is
    /// left out and clears one that is "" (ProfileHelper.setProfile), so only
    /// the `changes` go out (#917).
    pub async fn update_profile(&self, changes: &ProfileChanges) -> Result<SendToken> {
        let mut params = serde_json::json!({ "account": self.account });
        for (key, change) in ["givenName", "familyName", "about", "aboutEmoji"]
            .into_iter()
            .zip(changes)
        {
            if let Some(value) = change {
                params[key] = value.as_str().into();
            }
        }
        self.send_rpc("updateProfile", params)
            .await
            .map(SendToken::new)
    }

    /// Block a contact or group.
    pub async fn block_contact(&self, recipient: &str, is_group: bool) -> Result<SendToken> {
        let params = build_block_params(&self.account, recipient, is_group);
        let id = self.send_rpc("block", params).await?;
        Ok(SendToken::new(id))
    }

    /// Unblock a contact or group.
    pub async fn unblock_contact(&self, recipient: &str, is_group: bool) -> Result<SendToken> {
        let params = build_block_params(&self.account, recipient, is_group);
        let id = self.send_rpc("unblock", params).await?;
        Ok(SendToken::new(id))
    }

    /// Leave (quit) a group.
    pub async fn quit_group(&self, group_id: &str) -> Result<SendToken> {
        let params = serde_json::json!({
            "groupId": group_id,
            "account": self.account,
        });
        let id = self.send_rpc("quitGroup", params).await?;
        Ok(SendToken::new(id))
    }

    /// Set the disappearing message timer for a group.
    pub async fn send_update_group_expiration(
        &self,
        group_id: &str,
        seconds: i64,
    ) -> Result<SendToken> {
        let params = serde_json::json!({
            "groupId": group_id,
            "expiration": seconds,
            "account": self.account,
        });
        let id = self.send_rpc("updateGroup", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_poll_create(
        &self,
        recipient: &str,
        is_group: bool,
        question: &str,
        options: &[String],
        allow_multiple: bool,
    ) -> Result<SendToken> {
        let option_arr: Vec<serde_json::Value> = options
            .iter()
            .map(|o| serde_json::Value::String(o.clone()))
            .collect();

        let mut params = serde_json::json!({
            "question": question,
            "option": option_arr,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);

        if !allow_multiple {
            params["noMulti"] = serde_json::json!(true);
        }

        let id = self.send_rpc("sendPollCreate", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_poll_vote(
        &self,
        recipient: &str,
        is_group: bool,
        poll_author: &str,
        poll_timestamp: i64,
        options: &[i64],
        vote_count: i64,
    ) -> Result<SendToken> {
        // signal-cli has no default for voteCount: it throws without one
        // (#912).
        let mut params = serde_json::json!({
            "pollAuthor": poll_author,
            "pollTimestamp": poll_timestamp,
            "option": options,
            "voteCount": vote_count,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);

        let id = self.send_rpc("sendPollVote", params).await?;
        Ok(SendToken::new(id))
    }

    pub async fn send_poll_terminate(
        &self,
        recipient: &str,
        is_group: bool,
        poll_timestamp: i64,
    ) -> Result<SendToken> {
        let mut params = serde_json::json!({
            "pollTimestamp": poll_timestamp,
            "account": self.account,
        });
        Self::set_target(&mut params, recipient, is_group);
        let id = self.send_rpc("sendPollTerminate", params).await?;
        Ok(SendToken::new(id))
    }

    /// Returns accumulated stderr output from the signal-cli process.
    pub fn stderr_output(&self) -> String {
        self.stderr_buffer
            .lock()
            .map(|buf| buf.clone())
            .unwrap_or_default()
    }

    /// Non-blocking check: returns `Some(exit_code)` if the child has exited.
    pub fn try_child_exit(&mut self) -> Option<Option<i32>> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code()),
            _ => None,
        }
    }

    /// The exit status, once signal-cli has ended by itself.
    pub async fn exit_status(&mut self) -> Option<std::process::ExitStatus> {
        if !self.ended.load(Ordering::SeqCst) {
            return None;
        }
        let exited = async {
            // The reader ends the channel once stderr has been read.
            while self.event_rx.recv().await.is_some() {}
            self.child.wait().await
        };
        tokio::time::timeout(EXIT_GRACE, exited).await.ok()?.ok()
    }

    /// Wait up to `timeout` for signal-cli to either stay alive (ready) or exit early
    /// (likely unregistered). Returns `true` if the process is still running, `false`
    /// if it exited during the window; its stderr has then been read.
    pub async fn wait_for_ready(&mut self, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if self.try_child_exit().is_some() {
                // The reader ends the channel once stderr has been read.
                let exited = Instant::now();
                while !self.event_rx.is_closed() && exited.elapsed() < 2 * STDERR_GRACE {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    pub async fn shutdown(&mut self) -> Result<()> {
        let _ = self.child.kill().await;
        Ok(())
    }
}

/// Build the params for `sendReaction`. Note: `recipient` is a bare string
/// (not wrapped in an array) for 1:1, unlike most other send_* RPCs.
/// signal-cli rejects the array form here.
fn build_send_reaction_params(
    account: &str,
    recipient: &str,
    is_group: bool,
    emoji: &str,
    target_author: &str,
    target_timestamp: i64,
    remove: bool,
) -> serde_json::Value {
    let mut params = if is_group {
        serde_json::json!({
            "groupId": recipient,
            "emoji": emoji,
            "targetAuthor": target_author,
            "targetTimestamp": target_timestamp,
            "account": account,
        })
    } else {
        serde_json::json!({
            "recipient": recipient,
            "emoji": emoji,
            "targetAuthor": target_author,
            "targetTimestamp": target_timestamp,
            "account": account,
        })
    };
    if remove {
        params["remove"] = serde_json::json!(true);
    }
    params
}

/// Build the params for `trust`.
///
/// `recipient` is a bare string: `trust` and `sendReceipt` take one person and
/// read it with `getString`, which turns a list into the text `[id]`. A number
/// survives that, as signal-cli drops all but its digits. A uuid doesn't (#920).
fn build_trust_params(account: &str, recipient: &str, safety_number: &str) -> serde_json::Value {
    serde_json::json!({
        "recipient": recipient,
        "verifiedSafetyNumber": safety_number,
        "account": account,
    })
}

/// Build the params for `sendReceipt` (read receipts). `recipient` is a bare
/// string, as in [`build_trust_params`]; `targetTimestamp` is the array of
/// message timestamps being acknowledged.
fn build_send_read_receipt_params(
    account: &str,
    recipient: &str,
    timestamps: &[i64],
) -> serde_json::Value {
    serde_json::json!({
        "recipient": recipient,
        "type": "read",
        "targetTimestamp": timestamps,
        "account": account,
    })
}

/// Build the params for `updateContact` (1:1 disappearing-message timer).
/// `recipient` is a bare string (not array), unlike most other send_* RPCs.
fn build_update_contact_expiration_params(
    account: &str,
    recipient: &str,
    seconds: i64,
) -> serde_json::Value {
    serde_json::json!({
        "recipient": recipient,
        "expiration": seconds,
        "account": account,
    })
}

/// Build the params for `block` and `unblock`. Both wrap the identifier in
/// a single-element array (`groupId` for groups, `recipient` for contacts),
/// unlike `sendReaction` and `updateContact` which use bare strings.
fn build_block_params(account: &str, recipient: &str, is_group: bool) -> serde_json::Value {
    if is_group {
        serde_json::json!({
            "groupId": [recipient],
            "account": account,
        })
    } else {
        serde_json::json!({
            "recipient": [recipient],
            "account": account,
        })
    }
}

/// Methods that send a message of ours, which waits in Sending for the reply.
fn is_send(method: &str) -> bool {
    matches!(method, "send" | "sendPollCreate")
}

/// Methods whose dispatch registers an undo (`PendingState::undos`, #912), or
/// keeps the user's input until it is saved (`updateProfile`, #917): each one
/// always ends in a `RequestFinished`, so the change made here is either kept
/// or undone.
fn is_undoable(method: &str) -> bool {
    matches!(
        method,
        "sendPollVote"
            | "sendPollTerminate"
            | "sendReaction"
            | "sendPinMessage"
            | "sendUnpinMessage"
            | "remoteDelete"
            | "updateContact"
            | "updateGroup"
            | "quitGroup"
            | "block"
            | "unblock"
            | "sendMessageRequestResponse"
            | "updateProfile"
    )
}

/// Drain `pending` and turn every tracked send method (`send` / `sendPollCreate`,
/// the ones dispatch_send registers) into a `SendFailed` event, and every
/// undoable one into a failed `RequestFinished`. Called when the
/// stdout reader exits so in-flight sends do not hang in the Sending state
/// forever after the child dies (#497). Read receipts stay, so that the
/// adapter sees which ones to send again (#946). Recovers from a poisoned lock (REL-002).
fn drain_pending_as_failures(
    pending: &Mutex<HashMap<String, (String, Instant)>>,
) -> Vec<SignalEvent> {
    let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
    map.extract_if(|_, (method, _)| method != "sendReceipt")
        .filter_map(|(id, (method, _))| {
            let token = SendToken::new(id);
            if is_send(&method) {
                Some(SignalEvent::SendFailed {
                    token,
                    why: SendFailure {
                        error: Some("signal-cli stopped".to_string()),
                        ..Default::default()
                    },
                })
            } else if is_undoable(&method) {
                Some(SignalEvent::RequestFinished {
                    token,
                    error: Some("signal-cli stopped".to_string()),
                })
            } else {
                None
            }
        })
        .collect()
}

/// Whether a stdout line shows that signal-cli is up: a notification, or a
/// reply (an error reply too) to one of the `pending` requests.
fn shows_running(line: &str, pending: &Mutex<HashMap<String, (String, Instant)>>) -> bool {
    let Ok(resp) = serde_json::from_str::<JsonRpcResponse>(line) else {
        return false;
    };
    resp.method.is_some()
        || resp.id.is_some_and(|id| {
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&id)
        })
}

/// The events of one line from signal-cli's stdout. A contact or group list
/// also says who is blocked, which comes first (#895).
fn stdout_line_events(
    line: &str,
    pending: &Mutex<HashMap<String, (String, Instant)>>,
    download_dir: &Path,
) -> impl Iterator<Item = SignalEvent> {
    let mut blocks = None;
    let event = parse_stdout_line(line, pending, download_dir, &mut blocks);
    blocks.map(SignalEvent::BlockList).into_iter().chain(event)
}

/// The line's own event, without what a list says about blocks.
#[cfg(test)]
fn handle_stdout_line(
    line: &str,
    pending: &Mutex<HashMap<String, (String, Instant)>>,
    download_dir: &Path,
) -> Option<SignalEvent> {
    parse_stdout_line(line, pending, download_dir, &mut None)
}

/// Parse one JSON-RPC line from signal-cli's stdout into an optional event,
/// and what it says about blocks into `blocks`.
///
/// Pure given the shared `pending` correlation map and `download_dir`, so it can
/// be unit-tested without spawning signal-cli. Returns:
/// - `None` for blank lines and for notifications/results that produce no event;
/// - `Some(SignalEvent::Error(..))` for malformed JSON (never panics);
/// - the correlated or parsed event otherwise.
///
/// A correlated RPC error on a tracked send method (`send` / `sendPollCreate`)
/// becomes `SendFailed` so the local message can leave the Sending state; any
/// reply to an [`is_undoable`] method becomes `RequestFinished`; other
/// RPC errors surface to the status bar (#486). Correlation recovers from a
/// poisoned `pending` lock instead of dropping the match, mirroring the
/// send-side REL-002 fix so a panic elsewhere can't strand in-flight sends.
fn parse_stdout_line(
    line: &str,
    pending: &Mutex<HashMap<String, (String, Instant)>>,
    download_dir: &Path,
    blocks: &mut Option<BlockReport>,
) -> Option<SignalEvent> {
    if line.trim().is_empty() {
        return None;
    }

    let resp = match serde_json::from_str::<JsonRpcResponse>(line) {
        Ok(resp) => resp,
        Err(e) => {
            crate::debug_log::logf(format_args!("json parse error: {e}"));
            return Some(SignalEvent::Error(format!("JSON parse error: {e}")));
        }
    };

    // Correlate against a pending request by id. Notifications carry no id and
    // fall through to parse_signal_event.
    let rpc_id = resp.id.clone();
    let mut asked_at = None;
    let pending_method = rpc_id.as_ref().and_then(|id| {
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        let method = map.remove(id).map(|(method, sent)| {
            asked_at = Some(sent);
            method
        });
        // Sweep stale entries (signal-cli never responded). An undoable one
        // stays: dropping it would leave a change here that failed. So does a
        // send, which can take minutes with a large file: without its entry, a
        // message that arrived would look failed after a restart (#926). A
        // read receipt is sent again if signal-cli stops before it answers.
        map.retain(|_, (method, ts)| {
            is_send(method)
                || is_undoable(method)
                || method == "sendReceipt"
                || ts.elapsed() < PENDING_REQUEST_TTL
        });
        if method.as_deref() == Some("updateGroup") && resp.error.is_none() {
            for (waiting, _) in map.values_mut().filter(|(m, _)| m == "listGroups") {
                *waiting = OLDER_GROUPS.to_string();
            }
        }
        method
    });

    if let Some(method) = pending_method {
        if let Some(ref err) = resp.error {
            crate::debug_log::logf(format_args!("rpc error: method={method} error={err:?}"));
        }
        if is_undoable(&method) {
            return rpc_id.map(|id| SignalEvent::RequestFinished {
                token: SendToken::new(id),
                error: resp.error.map(|err| err.message),
            });
        }
        if let Some(ref err) = resp.error {
            // Routing a tracked send method to the generic Error arm would leak
            // the pending entry and leave the local message in Sending forever.
            if is_send(&method) {
                rpc_id.map(|id| SignalEvent::SendFailed {
                    token: SendToken::new(id),
                    why: crate::signal::parse::send_failure(err),
                })
            } else {
                Some(SignalEvent::Error(format!("{method}: {}", err.message)))
            }
        } else {
            let result = resp.result.as_ref()?;
            *blocks = parse_block_report(&method, result, asked_at);
            parse_rpc_result(&method, result, rpc_id.as_deref())
        }
    } else {
        parse_signal_event(&resp, download_dir)
    }
}

/// Send a JSON-RPC envelope to signal-cli's stdin and register the rpc id
/// with `method` for response correlation. Returns the rpc id.
///
/// Ordering matters both ways:
/// - The id is registered *before* the line goes to the stdin channel. Once
///   the line is in the channel, signal-cli can answer and the stdout reader
///   correlate the reply before this task resumes; registering afterwards
///   dropped those replies, so a fast send error left the message in Sending
///   forever (#844).
/// - If the channel send fails, the entry is removed again, so it can't sit
///   orphaned until the 60s TTL sweep (#434). Serialization happens before
///   registering, so a serialize error never touches the map.
///
/// Extracted from `SignalClient::send_rpc` so it can be unit-tested without
/// spawning a real signal-cli process.
async fn send_rpc_impl(
    stdin_tx: &mpsc::Sender<String>,
    pending_requests: &Arc<Mutex<HashMap<String, (String, Instant)>>>,
    method: &str,
    params: serde_json::Value,
) -> Result<String> {
    let id = Uuid::new_v4().to_string();
    // Our own profile is a listContacts too, but its answer is read differently.
    let wire_method = if method == OWN_PROFILE {
        "listContacts"
    } else {
        method
    };
    let request = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: wire_method.to_string(),
        id: id.clone(),
        params: Some(params),
    };
    let json = serde_json::to_string(&request)?;
    // A poisoned mutex (another task panicked while holding it) must not drop
    // the registration: signal-cli will still answer, so recover the inner
    // data and register anyway. Log loudly so the next debug capture shows it.
    let lock_map = || {
        pending_requests.lock().unwrap_or_else(|poisoned| {
            crate::debug_log::logf(format_args!(
                "send_rpc: pending_requests mutex poisoned, recovering ({method}, id={id})"
            ));
            poisoned.into_inner()
        })
    };
    lock_map().insert(id.clone(), (method.to_string(), Instant::now()));
    if let Err(e) = stdin_tx.send(json).await {
        lock_map().remove(&id);
        return Err(
            anyhow::Error::new(e).context(format!("Failed to send {method} to signal-cli stdin"))
        );
    }
    Ok(id)
}

#[cfg(all(test, feature = "signal-cli-backend"))]
impl SignalClient {
    /// Test seam: drop `id` from the pending map, as signal-cli's reply to
    /// it would.
    pub(crate) fn answer_for_test(&self, id: &str) {
        self.pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }
    /// Test seam: the event the stdout reader makes of signal-cli's `line`.
    pub(crate) fn read_line_for_test(&self, line: &str) -> Option<SignalEvent> {
        handle_stdout_line(line, &self.pending_requests, Path::new("."))
    }
    /// Test seam: every event the stdout reader makes of signal-cli's `line`.
    pub(crate) fn read_all_for_test(&self, line: &str) -> Vec<SignalEvent> {
        stdout_line_events(line, &self.pending_requests, Path::new(".")).collect()
    }

    /// Test seam: the events the stdout reader sends when signal-cli exits.
    pub(crate) fn exit_for_test(&self) -> Vec<SignalEvent> {
        drain_pending_as_failures(&self.pending_requests)
    }

    /// Test seam: signal-cli has exited.
    pub(crate) fn end_for_test(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }

    /// Test seam: a client whose JSON-RPC lines land on the returned
    /// receiver instead of a signal-cli stdin, so adapter tests can assert
    /// what goes on the wire. The child is a copy of the test binary that
    /// runs no tests and exits (portable; no signal-cli needed).
    pub(crate) fn for_test(account: &str) -> (Self, mpsc::Receiver<String>) {
        let (stdin_tx, stdin_rx) = mpsc::channel(64);
        let (_event_tx, event_rx) = mpsc::channel(1);
        let child = Command::new(std::env::current_exe().expect("test binary path"))
            .args(["--exact", "__siggy_no_such_test__"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn placeholder child");
        let client = Self {
            child,
            stdin_tx,
            event_rx,
            account: account.to_string(),
            pending_requests: Arc::new(Mutex::new(HashMap::new())),
            stderr_buffer: Arc::new(Mutex::new(String::new())),
            answered: Arc::default(),
            ended: Arc::default(),
        };
        (client, stdin_rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Happy path: stdin write succeeds, pending_requests gains one entry
    /// whose method matches the call.
    #[tokio::test]
    async fn send_rpc_impl_registers_on_successful_send() {
        let (tx, mut rx) = mpsc::channel::<String>(8);
        let pending = Arc::new(Mutex::new(HashMap::new()));

        let id = send_rpc_impl(&tx, &pending, "listContacts", serde_json::json!({}))
            .await
            .expect("send_rpc_impl");

        let wire = rx.recv().await.expect("stdin payload");
        assert!(wire.contains("\"method\":\"listContacts\""));
        assert!(wire.contains(&id));

        let map = pending.lock().unwrap();
        let (method, _) = map.get(&id).expect("pending entry");
        assert_eq!(method, "listContacts");
        assert_eq!(map.len(), 1);
    }

    /// #844 regression: the id must already be in `pending_requests` when the
    /// line becomes visible to the stdin writer. signal-cli can answer (and the
    /// stdout reader correlate) before `send_rpc_impl` gets past its
    /// `send().await`; registering after the send dropped those replies, and a
    /// fast send error left the message in Sending forever.
    ///
    /// Deterministic: the "writer" thread holds the map lock while it waits
    /// for the line. If the id were registered after the send, the line would
    /// arrive while the insert is still blocked on that lock, and the id would
    /// be missing.
    #[tokio::test]
    async fn send_rpc_impl_registers_before_the_line_is_visible() {
        let (tx, mut rx) = mpsc::channel::<String>(8);
        let pending: Arc<Mutex<HashMap<String, (String, Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();

        let pending_w = Arc::clone(&pending);
        let writer = std::thread::spawn(move || {
            let check = |line: &str, map: &HashMap<String, (String, Instant)>| {
                let v: serde_json::Value = serde_json::from_str(line).expect("json line");
                let id = v["id"].as_str().expect("id").to_string();
                map.contains_key(&id)
            };
            let deadline = Instant::now() + std::time::Duration::from_millis(300);
            {
                let map = pending_w.lock().unwrap();
                locked_tx.send(()).unwrap();
                while Instant::now() < deadline {
                    if let Ok(line) = rx.try_recv() {
                        return check(&line, &map);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
            // Nothing arrived while we held the lock: the sender is waiting
            // to register first. Release it and take the line.
            let line = rx.blocking_recv().expect("stdin payload");
            let map = pending_w.lock().unwrap();
            check(&line, &map)
        });
        locked_rx.recv().unwrap();

        send_rpc_impl(&tx, &pending, "send", serde_json::json!({}))
            .await
            .expect("send_rpc_impl");

        assert!(
            writer.join().unwrap(),
            "the rpc id must be registered before the line reaches the writer"
        );
    }

    /// REL-001 regression: when the channel receiver is dropped, send() fails
    /// and pending_requests MUST NOT be mutated. Pre-fix, the insert ran first
    /// and orphaned an entry that lived until the 60s TTL sweep.
    #[tokio::test]
    async fn send_rpc_impl_does_not_leak_on_send_failure() {
        let (tx, rx) = mpsc::channel::<String>(8);
        drop(rx); // close the channel so send() returns Err
        let pending = Arc::new(Mutex::new(HashMap::new()));

        let result = send_rpc_impl(&tx, &pending, "listContacts", serde_json::json!({})).await;

        assert!(result.is_err(), "send must fail when receiver is dropped");
        let map = pending.lock().unwrap();
        assert!(
            map.is_empty(),
            "pending_requests must stay empty when stdin send fails (got {} entries)",
            map.len()
        );
    }

    /// #918: signal-cli exits while a request is on its way to stdin. If the
    /// reader has settled it by then, an event says how it ended, and
    /// refusing it as well would report it twice.
    #[cfg(feature = "signal-cli-backend")]
    #[tokio::test]
    async fn a_request_is_settled_once_when_signal_cli_exits() {
        let (client, mut wire) = SignalClient::for_test("+10000000000");
        for _ in 0..64 {
            client.stdin_tx.send(String::new()).await.unwrap(); // stdin is full
        }
        let exit = async {
            tokio::task::yield_now().await;
            client.end_for_test();
            let events = client.exit_for_test();
            wire.recv().await.unwrap(); // the request fits now
            events
        };
        let vote = client.send_poll_vote("+12025550101", false, "+12025550101", 1, &[0], 1);
        let (sent, events) = tokio::join!(vote, exit);
        assert_eq!(events.len(), 1, "the reader settled it");
        assert!(sent.is_ok(), "{sent:?}");
    }

    /// REL-002 regression: a poisoned mutex used to silently drop the
    /// pending-requests insert (the `if let Ok(...)` arm just skipped on Err),
    /// orphaning the in-flight request. We now recover from the poison and
    /// insert anyway.
    #[tokio::test]
    async fn send_rpc_impl_recovers_from_poisoned_mutex() {
        let (tx, mut rx) = mpsc::channel::<String>(8);
        let pending: Arc<Mutex<HashMap<String, (String, Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // Poison the mutex by panicking while holding the lock.
        let pending_clone = Arc::clone(&pending);
        let poison = std::thread::spawn(move || {
            let _guard = pending_clone.lock().unwrap();
            panic!("intentional poison");
        });
        let _ = poison.join();
        assert!(pending.is_poisoned(), "mutex should be poisoned");

        let id = send_rpc_impl(&tx, &pending, "listContacts", serde_json::json!({}))
            .await
            .expect("send_rpc_impl should succeed even with poisoned map");

        let _ = rx.recv().await;
        let map = pending.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            map.contains_key(&id),
            "pending_requests must contain the entry even after mutex was poisoned"
        );
    }

    // --- handle_stdout_line (#503) ---

    fn pending_map() -> Mutex<HashMap<String, (String, Instant)>> {
        Mutex::new(HashMap::new())
    }

    /// #918: what counts as proof that signal-cli is up.
    #[test]
    fn a_reply_to_us_or_a_notification_shows_that_signal_cli_runs() {
        let pending = pending_map();
        pending.lock().unwrap().insert(
            "ours".to_string(),
            ("listContacts".to_string(), Instant::now()),
        );
        for (line, expected) in [
            (r#"{"jsonrpc":"2.0","result":[],"id":"ours"}"#, true),
            (
                r#"{"jsonrpc":"2.0","error":{"code":-3,"message":"no net","data":null},"id":"ours"}"#,
                true,
            ),
            (
                r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{}}}"#,
                true,
            ),
            (r#"{"jsonrpc":"2.0","result":[],"id":"other"}"#, false),
            (
                r#"{"jsonrpc":"2.0","error":{"code":-32700,"message":"parse","data":null},"id":null}"#,
                false,
            ),
            ("Picked up JAVA_TOOL_OPTIONS: -Xmx256m", false),
            ("", false),
        ] {
            assert_eq!(shows_running(line, &pending), expected, "{line}");
        }
        assert!(
            pending.lock().unwrap().contains_key("ours"),
            "only looks, the reply is still to be handled"
        );
    }

    #[test]
    fn handle_stdout_line_blank_is_none() {
        let pending = pending_map();
        assert!(handle_stdout_line("   ", &pending, Path::new(".")).is_none());
        assert!(handle_stdout_line("", &pending, Path::new(".")).is_none());
    }

    #[test]
    fn handle_stdout_line_malformed_json_yields_error_without_panic() {
        let pending = pending_map();
        // Surfacing a parse error to the status bar is intentional; the key
        // guarantee is that a malformed frame never panics the reader task.
        let ev = handle_stdout_line("{ not json", &pending, Path::new("."));
        assert!(matches!(ev, Some(SignalEvent::Error(_))));
    }

    #[test]
    fn handle_stdout_line_correlated_response_removes_its_id() {
        let pending = pending_map();
        pending.lock().unwrap().insert(
            "abc".to_string(),
            ("listContacts".to_string(), Instant::now()),
        );
        let line = r#"{"jsonrpc":"2.0","id":"abc","result":[]}"#;
        let _ = handle_stdout_line(line, &pending, Path::new("."));
        assert!(
            !pending.lock().unwrap().contains_key("abc"),
            "the correlated id must be consumed from pending"
        );
    }

    #[test]
    fn handle_stdout_line_unknown_id_falls_through_to_notification() {
        let pending = pending_map();
        pending
            .lock()
            .unwrap()
            .insert("other".to_string(), ("send".to_string(), Instant::now()));
        // Id not in pending and no method field: correlation misses and
        // parse_signal_event yields None (nothing to parse).
        let line = r#"{"jsonrpc":"2.0","id":"unknown","result":[]}"#;
        assert!(handle_stdout_line(line, &pending, Path::new(".")).is_none());
        assert!(
            pending.lock().unwrap().contains_key("other"),
            "an unrelated pending entry must be left intact"
        );
    }

    #[test]
    fn handle_stdout_line_send_error_yields_send_failed() {
        let pending = pending_map();
        pending
            .lock()
            .unwrap()
            .insert("send-1".to_string(), ("send".to_string(), Instant::now()));
        let line = r#"{"jsonrpc":"2.0","id":"send-1","error":{"code":-1,"message":"boom"}}"#;
        let ev = handle_stdout_line(line, &pending, Path::new("."));
        assert!(
            matches!(ev, Some(SignalEvent::SendFailed { token, .. }) if token == SendToken::new("send-1")),
            "a tracked send method error must route to SendFailed"
        );
        assert!(!pending.lock().unwrap().contains_key("send-1"));
    }

    #[test]
    fn handle_stdout_line_other_error_yields_status_error() {
        let pending = pending_map();
        pending.lock().unwrap().insert(
            "lc-1".to_string(),
            ("listContacts".to_string(), Instant::now()),
        );
        let line = r#"{"jsonrpc":"2.0","id":"lc-1","error":{"code":-1,"message":"nope"}}"#;
        match handle_stdout_line(line, &pending, Path::new(".")) {
            Some(SignalEvent::Error(msg)) => {
                assert!(msg.contains("listContacts"), "got: {msg}");
                assert!(msg.contains("nope"), "got: {msg}");
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[test]
    fn handle_stdout_line_sweeps_stale_pending_entries() {
        let pending = pending_map();
        {
            let mut map = pending.lock().unwrap();
            map.insert(
                "stale".to_string(),
                (
                    "listGroups".to_string(),
                    Instant::now() - PENDING_REQUEST_TTL - Duration::from_secs(1),
                ),
            );
            map.insert(
                "fresh".to_string(),
                ("listContacts".to_string(), Instant::now()),
            );
        }
        // Any correlated line triggers the TTL sweep (an id is needed to enter
        // the correlation closure).
        let line = r#"{"jsonrpc":"2.0","id":"fresh","result":[]}"#;
        let _ = handle_stdout_line(line, &pending, Path::new("."));
        let map = pending.lock().unwrap();
        assert!(!map.contains_key("stale"), "stale entry must be swept");
        assert!(!map.contains_key("fresh"), "correlated id consumed");
    }

    /// A vote answered after more than the TTL must still be undone or
    /// kept, and a message still shown as sent, so their entries outlive the
    /// sweep (#912, #926).
    #[test]
    fn the_sweep_keeps_a_request_whose_outcome_matters() {
        let pending = pending_map();
        let old = Instant::now() - PENDING_REQUEST_TTL - Duration::from_secs(1);
        for (id, method) in [
            ("vote", "sendPollVote"),
            ("message", "send"),
            ("poll", "sendPollCreate"),
            ("typing", "sendTyping"),
        ] {
            pending
                .lock()
                .unwrap()
                .insert(id.to_string(), (method.to_string(), old));
        }
        let line = r#"{"jsonrpc":"2.0","id":"other","result":[]}"#;
        let _ = handle_stdout_line(line, &pending, Path::new("."));
        let map = pending.lock().unwrap();
        for id in ["vote", "message", "poll"] {
            assert!(map.contains_key(id), "{id}");
        }
        assert!(!map.contains_key("typing"));
    }

    #[test]
    fn drain_pending_as_failures_fails_tracked_sends_only() {
        let pending = pending_map();
        {
            let mut map = pending.lock().unwrap();
            map.insert("s1".to_string(), ("send".to_string(), Instant::now()));
            map.insert(
                "p1".to_string(),
                ("sendPollCreate".to_string(), Instant::now()),
            );
            map.insert(
                "lc".to_string(),
                ("listContacts".to_string(), Instant::now()),
            );
        }

        let events = drain_pending_as_failures(&pending);

        // Only the two tracked send methods become SendFailed.
        let mut failed: Vec<String> = events
            .into_iter()
            .map(|e| match e {
                SignalEvent::SendFailed { token, .. } => token.to_string(),
                other => panic!("expected SendFailed, got {other:?}"),
            })
            .collect();
        failed.sort();
        assert_eq!(failed, vec!["p1".to_string(), "s1".to_string()]);

        // The map is fully drained (the untracked entry is dropped too).
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn handle_stdout_line_recovers_from_poisoned_pending() {
        let pending: Arc<Mutex<HashMap<String, (String, Instant)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        pending
            .lock()
            .unwrap()
            .insert("p-1".to_string(), ("send".to_string(), Instant::now()));

        let clone = Arc::clone(&pending);
        let _ = std::thread::spawn(move || {
            let _g = clone.lock().unwrap();
            panic!("intentional poison");
        })
        .join();
        assert!(pending.is_poisoned(), "mutex should be poisoned");

        let line = r#"{"jsonrpc":"2.0","id":"p-1","error":{"code":-1,"message":"x"}}"#;
        let ev = handle_stdout_line(line, &pending, Path::new("."));
        assert!(
            matches!(ev, Some(SignalEvent::SendFailed { token, .. }) if token == SendToken::new("p-1")),
            "correlation must survive a poisoned pending lock (REL-002)"
        );
    }
}

#[cfg(test)]
mod wire_tests {
    //! Lock in the JSON wire format for RPCs sent to signal-cli. These tests
    //! catch silent regressions where a refactor "tidies up" a load-bearing
    //! shape quirk (bare-string vs. array recipient, etc). See issue #433.
    use super::*;
    use serde_json::json;

    /// set_target: 1:1 recipients are wrapped in a single-element array.
    #[test]
    fn set_target_wraps_recipient_in_array() {
        let mut params = json!({});
        SignalClient::set_target(&mut params, "+15551234567", false);
        assert_eq!(
            params,
            json!({
                "recipient": ["+15551234567"],
            })
        );
    }

    /// set_target: group recipients use a bare string under `groupId`.
    #[test]
    fn set_target_uses_bare_group_id() {
        let mut params = json!({});
        SignalClient::set_target(&mut params, "Z0VlVnFLbE...", true);
        assert_eq!(
            params,
            json!({
                "groupId": "Z0VlVnFLbE...",
            })
        );
    }

    /// sendReaction (1:1): bare-string recipient (NOT array). signal-cli
    /// rejects the array form here. Distinct from set_target's behaviour.
    #[test]
    fn send_reaction_one_to_one_uses_bare_recipient() {
        let params = build_send_reaction_params(
            "+15550000000",
            "+15551234567",
            false,
            "👍",
            "+15559876543",
            1_700_000_000_000,
            false,
        );
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "recipient": "+15551234567",
                "emoji": "👍",
                "targetAuthor": "+15559876543",
                "targetTimestamp": 1_700_000_000_000_i64,
            })
        );
    }

    /// sendReaction (group): bare-string groupId.
    #[test]
    fn send_reaction_group_uses_bare_group_id() {
        let params = build_send_reaction_params(
            "+15550000000",
            "Z0VlVnFLbE...",
            true,
            "❤️",
            "+15559876543",
            1_700_000_000_000,
            false,
        );
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "groupId": "Z0VlVnFLbE...",
                "emoji": "❤️",
                "targetAuthor": "+15559876543",
                "targetTimestamp": 1_700_000_000_000_i64,
            })
        );
    }

    /// sendReaction with remove=true: adds top-level `remove: true` field.
    #[test]
    fn send_reaction_remove_sets_flag() {
        let params = build_send_reaction_params(
            "+15550000000",
            "+15551234567",
            false,
            "👍",
            "+15559876543",
            1_700_000_000_000,
            true,
        );
        assert_eq!(params.get("remove"), Some(&json!(true)));
    }

    /// `trust` and `sendReceipt` take one person, so not a list (#920).
    #[test]
    fn trust_wire_shape() {
        let params = build_trust_params("+15550000000", "u-1", "12345");
        assert_eq!(params["recipient"], json!("u-1"));
        assert_eq!(params["verifiedSafetyNumber"], json!("12345"));
    }

    /// sendReceipt: a bare-string recipient, targetTimestamp is the
    /// message-timestamp array, type=read.
    #[test]
    fn send_read_receipt_wire_shape() {
        let params = build_send_read_receipt_params(
            "+15550000000",
            "+15551234567",
            &[1_700_000_000_000, 1_700_000_000_001],
        );
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "recipient": "+15551234567",
                "type": "read",
                "targetTimestamp": [1_700_000_000_000_i64, 1_700_000_000_001_i64],
            })
        );
    }

    /// updateContact (1:1 disappearing-message timer): bare-string recipient.
    #[test]
    fn update_contact_expiration_uses_bare_recipient() {
        let params = build_update_contact_expiration_params("+15550000000", "+15551234567", 3600);
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "recipient": "+15551234567",
                "expiration": 3600_i64,
            })
        );
    }

    /// block/unblock: recipient or groupId wrapped in a single-element array.
    /// Both methods share build_block_params; this covers both shapes.
    #[test]
    fn block_one_to_one_wraps_recipient_in_array() {
        let params = build_block_params("+15550000000", "+15551234567", false);
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "recipient": ["+15551234567"],
            })
        );
    }

    #[test]
    fn block_group_wraps_group_id_in_array() {
        let params = build_block_params("+15550000000", "Z0VlVnFLbE...", true);
        assert_eq!(
            params,
            json!({
                "account": "+15550000000",
                "groupId": ["Z0VlVnFLbE..."],
            })
        );
    }

    /// #732 regression guard: every method name passed to `send_rpc` must be a
    /// real signal-cli JSON-RPC method. A misspelled method fails at runtime
    /// with "Method not implemented", which siggy surfaces as a misleading
    /// "signal-cli looks outdated" hint. The allowlist is the set of
    /// `getName()` values of signal-cli's commands (checked against v0.14.10).
    #[test]
    fn send_rpc_methods_exist_in_signal_cli() {
        const SIGNAL_CLI_METHODS: &[&str] = &[
            "block",
            "getUserStatus",
            "joinGroup",
            "listContacts",
            "listGroups",
            "listIdentities",
            "quitGroup",
            "remoteDelete",
            "send",
            "sendMessageRequestResponse",
            "sendPinMessage",
            "sendPollCreate",
            "sendPollTerminate",
            "sendPollVote",
            "sendReaction",
            "sendReceipt",
            "sendSyncRequest",
            "sendTyping",
            "sendUnpinMessage",
            "trust",
            "unblock",
            "updateContact",
            "updateGroup",
            "updateProfile",
            "version",
        ];
        let src = include_str!("client.rs");
        let needle = concat!("send_rpc", "(\"");
        let mut seen = 0;
        for chunk in src.split(needle).skip(1) {
            let method = chunk.split('"').next().unwrap_or_default();
            assert!(
                SIGNAL_CLI_METHODS.contains(&method),
                "send_rpc calls `{method}`, which is not a signal-cli JSON-RPC method"
            );
            seen += 1;
        }
        assert!(
            seen > 10,
            "expected to find the send_rpc call sites, found {seen}"
        );
    }
}
