//! Demo-mode adapter (plan KTD-1, #640).
//!
//! `--demo` runs the full UI against fixture data with no signal-cli
//! involved: every outgoing [`SendRequest`] is swallowed, no events are ever
//! produced, and there is no connection to lose or reconnect.

use crate::app::{App, SendRequest};
use crate::config::Config;
use crate::handlers::undo;

use super::Backend;

pub struct DemoBackend;

impl Backend for DemoBackend {
    fn display_name(&self) -> &'static str {
        "demo"
    }

    /// Demo mode sends nothing: the composer's optimistic local echo (added
    /// by the input handlers before dispatch) is all the user sees. Actions
    /// that wait for an answer, such as a delete, work right away. The profile
    /// editor has no echo either, so it gets a message (#917).
    async fn dispatch(&mut self, app: &mut App, req: SendRequest) {
        if matches!(req, SendRequest::UpdateProfile { .. }) {
            app.status_message = "Demo mode: the profile is not saved".to_string();
        } else if let Some(undo) = undo::of(app, &req) {
            undo::succeed(app, undo);
        }
    }

    async fn startup(&mut self, app: &mut App) {
        app.is_demo = true;
        app.connected = true;
        app.blocked.people_reported = true;
        app.blocked.groups_reported = true;
        app.loading = false;
        app.status_message = "connected | demo mode".to_string();
        app.populate_demo_data(chrono::Utc::now().date_naive());
    }

    fn drain_events(&mut self, _app: &mut App) -> bool {
        false
    }

    fn supports_reconnect(&self) -> bool {
        false
    }

    async fn try_reconnect(&mut self, _config: &Config) -> Result<(), String> {
        Err("demo mode".to_string())
    }

    async fn resync_after_reconnect(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode;

    /// Nothing answers in demo mode, so what waits for an answer (#916)
    /// must not wait for ever.
    #[tokio::test]
    async fn a_delete_and_a_timer_work_at_once() {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = crate::db::Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, &config_path);
        DemoBackend.startup(&mut app).await;
        let conv_id = app.active_conversation.clone().unwrap();
        let messages = &app.store.conversations[&conv_id].messages;
        let own = messages.iter().position(|m| m.is_outgoing()).unwrap();

        app.scroll.focused_index = Some(own);
        app.open_overlay(crate::app::OverlayKind::DeleteConfirm);
        let delete = app.handle_delete_confirm_key(KeyCode::Char('y')).unwrap();
        DemoBackend.dispatch(&mut app, delete).await;
        app.input.buffer = "/disappearing 1h".to_string();
        let timer = app.handle_input().unwrap();
        DemoBackend.dispatch(&mut app, timer).await;

        let conv = &app.store.conversations[&conv_id];
        assert!(conv.messages[own].is_deleted);
        assert_eq!(conv.expiration_timer, 3600);
    }

    /// Nobody says whom the engine blocks either (#1020).
    #[tokio::test]
    async fn receipts_and_typing_are_not_held() {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = crate::db::Database::open_in_memory().unwrap();
        let mut app = App::new("me".to_string(), db, &config_path);
        DemoBackend.startup(&mut app).await;
        app.queue_single_read_receipt("a chat", "a friend", 1);
        assert_eq!(app.take_read_receipts().len(), 1);
        assert!(app.handle_paste("hi".to_string()).is_some());
    }
}
