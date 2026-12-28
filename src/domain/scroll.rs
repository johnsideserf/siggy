//! Conversation scroll state and message focus cursor.
//!
//! Tracks the current viewport offset (`offset`, where 0 means scrolled
//! to the bottom), per-conversation saved positions (`positions`), the
//! message under the focus cursor when scrolled up (`focused_index` /
//! `focused_time`), the jump-back stack used by quote navigation, and a
//! render-side flag that signals when the active conversation is
//! scrolled to its oldest message.

use std::collections::HashMap;

use chrono::{DateTime, Utc};

/// State for the messages-pane scroll viewport and message focus cursor,
/// plus the help overlay's scroll position.
#[derive(Default)]
pub struct ScrollState {
    /// Help overlay scroll position (#798). Not message-pane state; nested
    /// here to keep the `App` field-count ratchet flat.
    pub help: super::HelpOverlayState,
    /// Scroll offset for messages (`0` = bottom of conversation).
    pub offset: usize,
    /// Saved scroll positions per conversation: `(offset, focused_index)`.
    pub positions: HashMap<String, (usize, Option<usize>)>,
    /// Set by the renderer when the active conversation is scrolled to the top
    /// and there are more messages above (the "load more" hint).
    pub at_top: bool,
    /// Timestamp of the message at the scroll cursor (set during draw,
    /// cleared when `offset == 0`).
    pub focused_time: Option<DateTime<Utc>>,
    /// Index of the focused message in the active conversation (set during draw).
    pub focused_index: Option<usize>,
    /// The newest message on the screen, while scrolled up in Normal mode
    /// without a focused one (set during draw). It is highlighted, and
    /// actions apply to it. Unlike a focus it doesn't hold the viewport, so
    /// scrolling goes on line by line (#949).
    pub on_screen: Option<super::MessageTarget>,
    /// [`Self::offset`] when the screen was last drawn.
    pub drawn_offset: usize,
    /// The message the open overlay is about (#944). While set, it is the
    /// selected one. `App::open_overlay` sets it, `App::close_overlay`
    /// clears it.
    pub opened_on: Option<super::MessageTarget>,
    /// The message selected at the first `d` of `dd` (#944).
    pub dd_on: Option<super::MessageTarget>,
    /// Jump-back stack: saved `(offset, focused_index)` pairs from quote-jump
    /// navigation. Esc pops to restore.
    pub jump_stack: Vec<(usize, Option<usize>)>,
    /// Extra messages included in the render window beyond the base
    /// `height * MSG_WINDOW_MULTIPLIER`, grown by `App::extend_scrollback`
    /// each time the user hits the top of the window (#488). Counted in
    /// MESSAGES, deliberately decoupled from the line-based `offset` (see
    /// the lockstep warning at the window computation in chat_pane).
    /// Reset when the user returns to the bottom or switches conversation.
    pub window_extra: usize,
    /// Set by the renderer: the current window starts after message 0, so
    /// the scrollback can extend within already-loaded memory without a DB
    /// page load.
    pub can_extend_in_memory: bool,
    /// Cached per-line wrapped heights for the message pane, with the hash of
    /// (pane width + rendered line text) they were computed for. Word-wrapping
    /// every line through ratatui each frame is the dominant render cost
    /// (#490); heights only change when content or width does, not on scroll
    /// or composer keystrokes, so a matching key lets the renderer reuse them.
    pub height_cache_key: Option<u64>,
    pub height_cache: Vec<usize>,
    /// Set by the renderer: index of the first message in the current render
    /// window. Messages before this are never drawn, so their cached
    /// `image_lines` can be evicted to bound memory (#492); they regenerate via
    /// the background path if scrolled back into view.
    pub render_window_start: usize,
}

impl ScrollState {
    /// The view has moved since it was drawn, so [`Self::on_screen`] is what
    /// the user saw before. Draw first, then take the next key.
    pub fn is_ahead_of_screen(&self) -> bool {
        self.focused_index.is_none() && self.offset != self.drawn_offset
    }

    /// Keep the focus and the saved places on their messages when those in
    /// `conv_id` move: `moved` tells an old index's new one, `None` if its
    /// message was removed.
    pub fn follow(&mut self, conv_id: &str, active: bool, moved: impl Fn(usize) -> Option<usize>) {
        if active {
            self.focused_index = self.focused_index.and_then(&moved);
            for (_, saved) in &mut self.jump_stack {
                *saved = saved.and_then(&moved);
            }
        }
        if let Some((_, saved)) = self.positions.get_mut(conv_id) {
            *saved = saved.and_then(&moved);
        }
    }
}
