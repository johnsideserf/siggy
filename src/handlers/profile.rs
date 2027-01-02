//! The profile editor (`/profile`, #917).
//!
//! The current profile and the user's edits are kept apart, so that Save
//! sends only what changed and a profile that arrives late overwrites
//! nothing. The edits stay until the backend confirms them.

use crossterm::event::KeyCode;

use crate::app::{App, OverlayKind, SendRequest};
use crate::list_overlay::{ListKeyAction, apply_nav, classify_list_key};
use crate::signal::types::{ProfileFields, SendToken};

use super::signal::SignalCliHint;

const GIVEN_NAME: usize = 0;
/// The Save button comes after the fields.
pub(crate) const SAVE_INDEX: usize = 4;

/// The fields from here on can be changed with every backend.
const ABOUT: usize = 2;

/// Capability copy for a backend that can't change the name (#999).
pub(crate) const NAME_READ_ONLY: &str =
    "change your name on your phone, the native engine can't do it yet (#999)";

/// Open the editor and ask for the current profile. Edits are left over only
/// from a save that failed or is still on its way.
pub(super) fn open(app: &mut App) -> SendRequest {
    app.open_overlay(OverlayKind::Profile);
    app.profile.index = if app.profile.name_read_only { ABOUT } else { 0 };
    app.profile.editing = false;
    app.profile.confirming_close = false;
    app.profile.current = None;
    app.profile.load = None;
    SendRequest::LoadProfile
}

/// Our profile arrived.
pub(super) fn loaded(app: &mut App, token: &SendToken, fields: ProfileFields) {
    if app.profile.load.as_ref() == Some(token) {
        app.profile.load = None;
        app.profile.current = Some(fields);
    }
}

/// The request `token` was answered. Returns whether it was the profile
/// update.
pub(super) fn finish_save(app: &mut App, token: &SendToken, error: Option<&str>) -> bool {
    if app.profile.save.as_ref() != Some(token) {
        return false;
    }
    app.profile.save = None;
    match error {
        Some(error) => save_failed(app, error),
        None => {
            app.profile.edits = Default::default();
            if app.is_overlay(OverlayKind::Profile) {
                app.close_overlay();
            }
            app.status_message = "Profile updated".to_string();
        }
    }
    true
}

/// The update didn't go through. The edits stay, so that Save can retry it.
pub(crate) fn save_failed(app: &mut App, error: &str) {
    // The other hints are about incoming messages.
    let reason = match SignalCliHint::classify(error) {
        Some(hint @ SignalCliHint::Outdated) => hint.message(),
        _ => error,
    };
    let retry = if app.is_overlay(OverlayKind::Profile) {
        ""
    } else {
        " (/profile to retry)"
    };
    app.status_message = format!("Profile update failed: {reason}{retry}");
}

/// Handle a key press while the profile editor overlay is open.
pub fn handle_key(app: &mut App, code: KeyCode) -> Option<SendRequest> {
    if app.profile.editing {
        match code {
            KeyCode::Esc => app.profile.editing = false,
            KeyCode::Enter => confirm_edit(app),
            KeyCode::Backspace => {
                app.profile.edit_buffer.pop();
            }
            KeyCode::Char(c) => app.profile.edit_buffer.push(c),
            _ => {}
        }
        return None;
    }

    if std::mem::take(&mut app.profile.confirming_close) {
        match code {
            KeyCode::Enter => return save(app),
            KeyCode::Esc => {
                app.status_message = "Profile changes discarded".to_string();
                discard(app);
            }
            // Any other key goes back to the editor.
            _ => {}
        }
        return None;
    }

    let action = classify_list_key(code, false);
    if apply_nav(&action, &mut app.profile.index, SAVE_INDEX + 1) {
        return None;
    }
    let field = app.profile.index;
    let read_only = app.profile.name_read_only && field < ABOUT;
    let saving = app.profile.save.is_some();
    match code {
        // The edits stay until the save on its way is answered.
        _ if action == ListKeyAction::Close && saving => app.close_overlay(),
        _ if action == ListKeyAction::Close => {
            if app.profile.has_changes() {
                app.profile.confirming_close = true;
            } else {
                discard(app);
            }
        }
        _ if saving => {}
        KeyCode::Enter | KeyCode::Char('x') if read_only => {
            app.status_message = format!("Name not changed: {NAME_READ_ONLY}");
        }
        KeyCode::Enter if field == SAVE_INDEX => return save(app),
        KeyCode::Enter => {
            let value = app.profile.edits[field].as_deref();
            let value = value.or(app.profile.known(field)).unwrap_or_default();
            app.profile.edit_start = value.to_string();
            app.profile.edit_buffer = app.profile.edit_start.clone();
            app.profile.editing = true;
        }
        KeyCode::Char('x') if field < SAVE_INDEX => {
            if app.profile.edits[field].as_deref() == Some("") {
                app.profile.edits[field] = None;
            } else {
                set(app, field, String::new());
            }
        }
        _ => {}
    }
    None
}

/// Close the editor without saving.
fn discard(app: &mut App) {
    app.profile.edits = Default::default();
    app.close_overlay();
}

/// Take over what was typed into the selected field.
fn confirm_edit(app: &mut App) {
    let field = app.profile.index;
    if app.profile.edit_buffer != app.profile.edit_start {
        let value = app.profile.edit_buffer.trim().to_string();
        if value.is_empty() && app.profile.current.is_none() {
            // The user can't know that there is something to clear, so this
            // takes back what they typed. Clearing has its own key.
            app.profile.edits[field] = None;
        } else if !set(app, field, value) {
            return;
        }
    }
    app.profile.editing = false;
}

/// Set the new value of `field`; an empty one clears it. Signal needs a given
/// name, but signal-cli would upload an empty one, so it is refused here.
fn set(app: &mut App, field: usize, value: String) -> bool {
    if field == GIVEN_NAME && value.is_empty() {
        app.status_message = "The given name can't be empty".to_string();
        return false;
    }
    app.profile.edits[field] = Some(value);
    true
}

fn save(app: &mut App) -> Option<SendRequest> {
    let changes = std::array::from_fn(|field| app.profile.change(field).map(str::to_string));
    if changes.iter().all(Option::is_none) {
        app.status_message = "Nothing to change".to_string();
        return None;
    }
    Some(SendRequest::UpdateProfile { changes })
}
