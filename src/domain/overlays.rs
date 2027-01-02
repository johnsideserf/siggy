//! Cursor / filter / temp-buffer state for the modal overlays.
//!
//! These eleven structs share the same shape (cursor `index`, often a
//! `filter` string, sometimes a `filtered` list and a `pending` context
//! captured when the overlay was opened) and are each ~10-30 lines of
//! pure `#[derive(Default)]` data. Keeping them as one file beats one
//! file per overlay -- there's nothing to navigate to that isn't here.
//!
//! Substantive overlay state with real behaviour (typing indicators,
//! search, emoji picker, file picker, image cache) lives in its own
//! file under `src/domain/` because it earns the separation.

use std::collections::HashMap;

use crate::conversation_store::DisplayMessage;
use crate::db::RowAuthor;
use crate::keybindings::{KeyAction, KeyCombo};
use crate::settings_profile::SettingsProfile;
use crate::signal::types::{IdentityInfo, PollOption, ProfileChanges, ProfileFields, SendToken};
use crate::theme::Theme;

/// Which sub-overlay of the /group menu is currently active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupMenuState {
    Menu,         // top-level flyout
    Members,      // read-only member list
    AddMember,    // contact picker (type-to-filter)
    RemoveMember, // member picker (type-to-filter)
    Rename,       // text input (pre-filled)
    Create,       // text input (empty)
    LeaveConfirm, // y/n confirmation
    /// y/n confirmation. Holds who was picked, since the member list can
    /// change before the answer.
    RemoveConfirm {
        group_id: String,
        phone: String,
        name: String,
    },
}

/// The message something was opened on (#944): an overlay, a reply, the
/// first `d` of `dd`. Found again by what identifies the message, since its
/// place in the list, or being the newest, can change before the next key.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageTarget {
    pub conv_id: String,
    pub author: RowAuthor,
    /// The message's own timestamp, not that of an edit.
    pub timestamp_ms: i64,
    /// Which of the message's rows: its text and attachments have one each.
    pub row: usize,
    /// It was a deleted message to begin with, so it isn't gone.
    pub was_deleted: bool,
}

impl MessageTarget {
    /// The message at `index`. `None` for a system row, which is no message.
    pub fn new(conv_id: &str, messages: &[DisplayMessage], index: usize) -> Option<Self> {
        let msg = messages.get(index).filter(|m| !m.is_system)?;
        let mut target = Self {
            conv_id: conv_id.to_string(),
            author: RowAuthor::of_row(msg),
            timestamp_ms: msg.timestamp_ms,
            row: 0,
            was_deleted: msg.is_deleted,
        };
        target.row = target.rows(&messages[..index]).count();
        Some(target)
    }

    fn rows(&self, messages: &[DisplayMessage]) -> impl Iterator<Item = usize> {
        messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.timestamp_ms == self.timestamp_ms && self.author.owns(m, false))
            .map(|(i, _)| i)
    }

    /// Where the message is now. `None` once it is gone: expired or deleted.
    pub fn find(&self, messages: &[DisplayMessage]) -> Option<usize> {
        self.rows(messages)
            .nth(self.row)
            .filter(|&i| self.was_deleted || !messages[i].is_deleted)
    }

    /// Our message sent at `local_ts` got its timestamp from the server.
    pub fn sent(&mut self, conv_id: &str, local_ts: i64, server_ts: i64) {
        if self.conv_id == conv_id && self.author == RowAuthor::Me && self.timestamp_ms == local_ts
        {
            self.timestamp_ms = server_ts;
        }
    }
}

/// Context saved when the poll vote overlay is open.
pub struct PollVotePending {
    pub conv_id: String,
    pub is_group: bool,
    pub poll_author: String,
    pub poll_timestamp: i64,
    pub allow_multiple: bool,
    pub options: Vec<PollOption>,
}

/// State for the message action menu overlay.
#[derive(Default)]
pub struct ActionMenuState {
    /// Cursor position in action menu
    pub index: usize,
}

/// Scroll state for the help overlay (#798). Held in
/// [`ScrollState::help`](super::ScrollState) to keep the `App` field-count
/// ratchet flat.
pub struct HelpOverlayState {
    /// First visible content line. Keys move it freely; the next draw clamps
    /// it so the last page is full (and a resize can't leave it past the end).
    pub offset: usize,
    /// Content rows shown at the last draw (popup inner height minus the
    /// pinned footer row). Sizes PageUp/PageDown.
    pub content_height: usize,
}

impl Default for HelpOverlayState {
    fn default() -> Self {
        Self {
            offset: 0,
            // Until the first draw reports the real height.
            content_height: 10,
        }
    }
}

/// State for the settings overlay and its Customize sub-overlay.
#[derive(Default)]
pub struct SettingsOverlayState {
    /// Cursor position in the settings list
    pub index: usize,
    /// Cursor position in the Customize sub-menu (spawned from the
    /// "Customize..." row in the settings overlay)
    pub customize_index: usize,
    /// Snapshot of `mouse.enabled` at overlay-open time, used by
    /// `fire_deferred_settings_hooks` to decide whether to queue the
    /// mouse-capture toggle on close.
    pub mouse_snapshot: bool,
    /// Config file the app was started with (`-c <path>` or the default).
    /// `App::save_settings` loads from and writes back to it (#754). Set
    /// once in `App::new`; empty only for a default-constructed state.
    pub config_path: std::path::PathBuf,
}

/// State for the sidebar type-to-filter overlay (`/_`).
#[derive(Default)]
pub struct SidebarFilterState {
    /// Current filter text.
    pub query: String,
    /// Conversation IDs matching the filter.
    pub filtered: Vec<String>,
}

/// One selectable row in the command palette (#614).
#[derive(Debug, Clone, PartialEq)]
pub enum PaletteItem {
    /// A slash command; `args` is its usage hint (empty = runs immediately
    /// on select, non-empty = prefills the composer).
    Command {
        name: &'static str,
        args: &'static str,
        description: &'static str,
    },
    /// Jump to a conversation.
    Conversation {
        id: String,
        name: String,
        is_group: bool,
    },
}

/// State for the fuzzy command palette overlay (#614).
#[derive(Default)]
pub struct PaletteState {
    /// Type-to-filter query.
    pub query: String,
    /// Cursor position in the filtered list.
    pub index: usize,
    /// Filtered items, best match first.
    pub filtered: Vec<PaletteItem>,
}

/// State for the contacts list overlay.
#[derive(Default)]
pub struct ContactsOverlayState {
    /// Cursor position in contacts list
    pub index: usize,
    /// Type-to-filter text for contacts overlay
    pub filter: String,
    /// Filtered list of (phone_number, display_name)
    pub filtered: Vec<(String, String)>,
}

/// State for the forward message picker overlay.
#[derive(Default)]
pub struct ForwardOverlayState {
    /// Cursor position in forward picker
    pub index: usize,
    /// Type-to-filter text for forward picker
    pub filter: String,
    /// Filtered list of (conv_id, display_name)
    pub filtered: Vec<(String, String)>,
}

/// State for the pin duration picker overlay.
#[derive(Default)]
pub struct PinDurationOverlayState {
    /// Cursor position in pin duration picker
    pub index: usize,
}

/// State for the theme picker overlay.
#[derive(Default)]
pub struct ThemePickerState {
    /// Cursor position in theme picker
    pub index: usize,
    /// All available themes (built-in + custom)
    pub available_themes: Vec<Theme>,
}

/// State for the identity verification overlay.
#[derive(Default)]
pub struct VerifyOverlayState {
    /// Cursor position in verify overlay (for group member list)
    pub index: usize,
    /// Identity info entries filtered for the current overlay
    pub identities: Vec<IdentityInfo>,
    /// Confirmation pending for verify action
    pub confirming: bool,
    /// Asked whether to send to those held without comparing (#1012).
    pub sending_anyway: bool,
    /// Capability gate (#999): the active backend doesn't tell our other
    /// devices who was verified here, and the overlay says so.
    pub this_device_only: bool,
}

/// State for the profile editor overlay (#917). The keys and the backend's
/// answers are handled in `handlers::profile`.
#[derive(Default)]
pub struct ProfileOverlayState {
    /// Cursor position in profile editor
    pub index: usize,
    /// Whether currently editing a profile field
    pub editing: bool,
    /// Our profile as Signal has it. `None` while it loads, and when the
    /// backend can't tell.
    pub current: Option<ProfileFields>,
    /// What the user entered since the last save.
    pub edits: ProfileChanges,
    /// Temp buffer while editing a profile field
    pub edit_buffer: String,
    /// What `edit_buffer` held when editing began.
    pub edit_start: String,
    /// The request for `current` that is on its way.
    pub load: Option<SendToken>,
    /// The update that is on its way. `edits` don't change until it is
    /// answered, because it may fail.
    pub save: Option<SendToken>,
    /// Closing would drop changes, so the editor asks first.
    pub confirming_close: bool,
    /// Capability gate (#999): the active backend can show the name but not
    /// change it.
    pub name_read_only: bool,
}

impl ProfileOverlayState {
    /// Whether Save would send anything.
    pub fn has_changes(&self) -> bool {
        (0..self.edits.len()).any(|field| self.change(field).is_some())
    }

    /// The current value of `field`, if it is known.
    pub fn known(&self, field: usize) -> Option<&str> {
        self.current.as_ref().map(|fields| fields[field].as_str())
    }

    /// The new value of `field`, if the user changed it.
    pub fn change(&self, field: usize) -> Option<&str> {
        self.edits[field]
            .as_deref()
            .filter(|value| self.known(field) != Some(value))
    }
}

/// State for the group management menu overlay.
#[derive(Default)]
pub struct GroupMenuOverlayState {
    /// Group management menu state (which submenu is active)
    pub state: Option<GroupMenuState>,
    /// Cursor position in group menu / member lists
    pub index: usize,
    /// Type-to-filter text for add/remove member pickers
    pub filter: String,
    /// Filtered list of (phone, display_name)
    pub filtered: Vec<(String, String)>,
    /// Separate text input buffer for rename/create
    pub input: String,
    /// KTD-10 capability gate (#643 U13): true when the active backend
    /// cannot perform group admin operations (the native engine, until
    /// presage grows admin APIs). Mutating menu entries answer with
    /// capability copy instead of transitioning. `/disappearing` reads it
    /// too: a group's timer is a group-admin change on the wire (U16).
    pub admin_gated: bool,
}

/// State for the keybindings configuration overlay.
#[derive(Default)]
pub struct KeybindingsOverlayState {
    /// Cursor position in keybindings overlay
    pub index: usize,
    /// Whether capturing a new key binding
    pub capturing: bool,
    /// Conflict detected during capture
    pub conflict: Option<(KeyAction, KeyCombo)>,
    /// Profile sub-picker visible within keybindings overlay
    pub profile_picker: bool,
    /// Cursor position in profile sub-picker
    pub profile_index: usize,
    /// All available keybinding profile names
    pub available_profiles: Vec<String>,
}

/// State for the poll vote overlay.
#[derive(Default)]
pub struct PollVoteOverlayState {
    /// Cursor position in poll vote overlay
    pub index: usize,
    /// Multi-select tracking for poll vote options
    pub selections: Vec<bool>,
    /// Pending poll vote context
    pub pending: Option<PollVotePending>,
    /// The count of the last vote sent on a poll this session, by
    /// `(conv_id, poll_timestamp)`. A failed vote is undone in the DB, but
    /// may have reached someone, so its count is not used again (#912).
    pub spent_counts: HashMap<(String, i64), i64>,
}

/// State for the settings profile manager overlay.
pub struct SettingsProfileOverlayState {
    /// Current settings profile name
    pub name: String,
    /// Cursor position in settings profile manager
    pub index: usize,
    /// All available settings profiles
    pub available: Vec<SettingsProfile>,
    /// Save-as mode active in profile manager
    pub save_as: bool,
    /// Text input buffer for save-as name
    pub save_as_input: String,
}

impl Default for SettingsProfileOverlayState {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            index: 0,
            available: Vec::new(),
            save_as: false,
            save_as_input: String::new(),
        }
    }
}
