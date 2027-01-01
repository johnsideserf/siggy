//! Rendering layer.
//!
//! [`draw`] renders sidebar + chat + status bar each frame. Sender colors are
//! hash-based across an 8-color palette; groups are prefixed with `#`. OSC 8
//! hyperlinks are injected post-render to dodge ratatui width calculation bugs
//! (see [`LinkRegion`]).
//!
//! Contract caveat: rendering is **not** stateless. [`draw`] takes `&mut App`
//! and writes layout feedback back during the pass -- it clamps `scroll.offset`
//! to the rendered content height, derives/clears `scroll.focused_index` and
//! `focused_time`, sets `scroll.at_top`, and captures mouse hit-rects, link
//! regions, and image caches. These depend on the realised layout, so they
//! cannot be computed without rendering. Splitting this into a `ViewState`
//! borrowed `&mut` (or an explicit pre-render layout pass) is tracked in #496;
//! the pure scroll-window math is already factored out in `chat_pane`
//! (`window_start` / `bottom_align_scroll` / `ensure_focus_visible`, #503).

mod autocomplete;
mod chat_pane;
mod composer;
mod links;
mod overlays;
mod sidebar;
mod status_bar;
mod welcome;

use autocomplete::draw_autocomplete;
use chat_pane::draw_chat_area;
pub(crate) use composer::{composer_prefix_cols, cursor_byte_for_click};
// LinkRegion now lives in `domain` (#495); keep `crate::ui::LinkRegion` working
// for existing callers by re-exporting it here.
pub use crate::domain::LinkRegion;
use links::{collect_link_regions, resolve_link_regions};
use overlays::about::draw_about;
use overlays::action_menu::{draw_action_menu, draw_delete_confirm};
use overlays::contacts::draw_contacts;
use overlays::delete_conversation_confirm::draw_delete_conversation_confirm;
use overlays::emoji_picker::draw_emoji_picker;
use overlays::file_browser::draw_file_browser;
use overlays::forward::draw_forward;
use overlays::group_menu::draw_group_menu;
use overlays::help::draw_help;
use overlays::keybindings::draw_keybindings;
use overlays::message_request::draw_message_request;
use overlays::palette::draw_palette;
use overlays::pin_duration::draw_pin_duration_picker;
use overlays::poll_vote::draw_poll_vote_overlay;
use overlays::profile::draw_profile;
use overlays::reaction_picker::draw_reaction_picker;
use overlays::search::draw_search;
use overlays::settings::{draw_customize, draw_settings};
use overlays::settings_profile::draw_settings_profile_manager;
use overlays::theme_picker::draw_theme_picker;
use overlays::verify::draw_verify;
use sidebar::draw_sidebar;
use status_bar::draw_status_bar;

use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear},
};

use crate::app::{App, OverlayKind};
use crate::signal::types::MessageStatus;
use crate::theme::Theme;

// Layout constants
const SIDEBAR_AUTO_HIDE_WIDTH: u16 = 60;
const MIN_CHAT_WIDTH: u16 = 30;
pub(super) const MSG_WINDOW_MULTIPLIER: usize = 10;

// Popup dimensions
pub(super) const SETTINGS_POPUP_WIDTH: u16 = 50;
pub(super) const SETTINGS_POPUP_HEIGHT: u16 = 27;
pub(super) const CONTACTS_POPUP_WIDTH: u16 = 50;
pub(super) const CONTACTS_MAX_VISIBLE: usize = 20;
pub(super) const PALETTE_POPUP_WIDTH: u16 = 56;
pub(super) const PALETTE_MAX_VISIBLE: usize = 12;
pub(super) const FILE_BROWSER_POPUP_WIDTH: u16 = 60;
pub(super) const FILE_BROWSER_MAX_VISIBLE: usize = 20;
pub(super) const SEARCH_POPUP_WIDTH: u16 = 60;
pub(super) const SEARCH_MAX_VISIBLE: usize = 15;
pub(super) const GROUP_MENU_POPUP_WIDTH: u16 = 40;
pub(super) const GROUP_MEMBER_MAX_VISIBLE: usize = 15;
pub(super) const ABOUT_POPUP_WIDTH: u16 = 50;
pub(super) const PROFILE_POPUP_WIDTH: u16 = 50;
pub(super) const EMOJI_POPUP_WIDTH: u16 = 52;
pub(super) const EMOJI_POPUP_HEIGHT: u16 = 20;

/// Map a MessageStatus to its display symbol and color.
pub(crate) fn status_symbol(
    status: MessageStatus,
    nerd_fonts: bool,
    color: bool,
    theme: &Theme,
) -> (&'static str, Color) {
    let (unicode_sym, nerd_sym, colored) = match status {
        MessageStatus::Failed => ("\u{2717}", "\u{f055c}", theme.receipt_failed),
        MessageStatus::Sending => ("\u{25cc}", "\u{f0996}", theme.receipt_sending),
        MessageStatus::Sent => ("\u{25cb}", "\u{f0954}", theme.receipt_sent),
        MessageStatus::Delivered => ("\u{2713}", "\u{f012c}", theme.receipt_delivered),
        MessageStatus::Read => ("\u{25cf}", "\u{f012d}", theme.receipt_read),
        MessageStatus::Viewed => ("\u{25c9}", "\u{f0208}", theme.receipt_viewed),
    };
    let sym = if nerd_fonts { nerd_sym } else { unicode_sym };
    let fg = if color { colored } else { theme.fg_muted };
    (sym, fg)
}

/// Hash a sender name to one of ~8 distinct colors. We always get sender_self.
pub(crate) fn sender_color(name: &str, is_us: bool, theme: &Theme) -> Color {
    if is_us {
        return theme.sender_self;
    }
    let hash: u32 = name
        .bytes()
        .fold(0u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    theme.sender_palette[(hash as usize) % theme.sender_palette.len()]
}

/// Truncate a string to fit within `max_width`, appending `…` if truncated.
pub(crate) fn truncate(s: &str, max_width: usize) -> String {
    if s.len() <= max_width {
        s.to_string()
    } else if max_width <= 1 {
        "…".to_string()
    } else {
        let mut truncated: String = s.chars().take(max_width - 1).collect();
        truncated.push('…');
        truncated
    }
}

const ASCII_PRIVACY_SYMBOLS: &str = "01{}[]<>/\\|_+=*#$@%&";
// The film used custom horizontally mirrored katakana. Half-width Unicode
// katakana is the closest terminal-safe equivalent and stays one cell wide.
const KATAKANA_PRIVACY_SYMBOLS: &str =
    "ｦｧｨｩｪｫｬｭｮｯｰｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝ0123456789Z";

fn scramble_frame(frame: &mut Frame, use_katakana: bool) {
    let symbols = if use_katakana {
        KATAKANA_PRIVACY_SYMBOLS
    } else {
        ASCII_PRIVACY_SYMBOLS
    };
    let palette: Vec<char> = symbols.chars().collect();
    for (index, cell) in frame.buffer_mut().content.iter_mut().enumerate() {
        let seed = (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let symbol = palette[((seed >> 32) as usize) % palette.len()];
        // Clear styles and skip flags so the original layout cannot show through.
        cell.reset();
        cell.set_char(symbol);
    }
}

/// Build a centered separator line: `───── label ─────`
pub(crate) fn build_separator(label: &str, width: usize, style: Style) -> Line<'static> {
    let pad_total = width.saturating_sub(label.len());
    let pad_left = pad_total / 2;
    let pad_right = pad_total - pad_left;
    Line::from(Span::styled(
        format!("{}{}{}", "─".repeat(pad_left), label, "─".repeat(pad_right)),
        style,
    ))
}

/// Create a centered popup overlay: clears the area, returns the Rect and a styled Block.
/// Preferred width/height are clamped to fit within the terminal.
pub(super) fn centered_popup(
    frame: &mut Frame,
    area: Rect,
    pref_width: u16,
    pref_height: u16,
    title: &str,
    theme: &Theme,
) -> (Rect, Block<'static>) {
    let w = pref_width.min(area.width.saturating_sub(4));
    let h = pref_height.min(area.height.saturating_sub(2));
    let x = (area.width.saturating_sub(w)) / 2;
    let y = (area.height.saturating_sub(h)) / 2;
    let popup_area = Rect::new(x, y, w, h);
    frame.render_widget(Clear, popup_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.accent))
        .title(title.to_string())
        .title_style(
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )
        .style(Style::default().bg(theme.bg));
    (popup_area, block)
}

/// Render one frame: sidebar, chat pane, status bar, and any active overlay.
///
/// Takes `&mut App` because the pass writes layout feedback that can only be
/// known after rendering -- scroll clamping, focus derivation, `at_top`, mouse
/// hit-rects, and the link/image caches. See the module-level docs and #496 for
/// the contract and the planned ViewState split.
pub fn draw(frame: &mut Frame, app: &mut App) {
    app.image.link_url_map.clear();
    app.image.visible_images.clear();
    if app.lock.is_locked() {
        crate::ui::overlays::lock_screen::draw_lock_screen(frame, app, frame.area());
        return;
    }
    let size = frame.area();
    let terminal_width = size.width;

    // Main vertical layout: body + status bar
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),    // body
            Constraint::Length(1), // status bar
        ])
        .split(size);

    let body_area = outer[0];
    let status_area = outer[1];

    // Narrow terminal adaptation: auto-hide sidebar below threshold
    let sidebar_auto_hidden = terminal_width < SIDEBAR_AUTO_HIDE_WIDTH;
    let show_sidebar = app.sidebar_visible && !sidebar_auto_hidden;

    let input_area = if show_sidebar {
        let (sidebar_idx, chat_idx, constraints) = if app.sidebar_on_right {
            (
                1,
                0,
                [
                    Constraint::Min(MIN_CHAT_WIDTH),
                    Constraint::Length(app.sidebar_width),
                ],
            )
        } else {
            (
                0,
                1,
                [
                    Constraint::Length(app.sidebar_width),
                    Constraint::Min(MIN_CHAT_WIDTH),
                ],
            )
        };
        let horizontal = Layout::default()
            .direction(Direction::Horizontal)
            .constraints(constraints)
            .split(body_area);

        draw_sidebar(frame, app, horizontal[sidebar_idx]);
        draw_chat_area(frame, app, horizontal[chat_idx])
    } else {
        app.mouse.sidebar_inner = None;
        draw_chat_area(frame, app, body_area)
    };

    draw_status_bar(frame, app, status_area, sidebar_auto_hidden);

    // Autocomplete popup (overlays everything)
    if app.is_overlay(OverlayKind::Autocomplete) {
        let has_items = !app.autocomplete.is_empty();
        if has_items {
            draw_autocomplete(frame, app, input_area);
        }
    }

    // Settings overlay (overlays everything)
    if app.is_overlay(OverlayKind::Settings) {
        draw_settings(frame, app, size);
    }

    // Customize sub-menu overlay (Theme, Keybindings, Profile)
    if app.is_overlay(OverlayKind::Customize) {
        draw_customize(frame, app, size);
    }

    // Help overlay (overlays everything)
    if app.is_overlay(OverlayKind::Help) {
        draw_help(frame, app, size);
    }

    // Contacts overlay (overlays everything)
    if app.is_overlay(OverlayKind::Contacts) {
        draw_contacts(frame, app, size);
    }

    // Command palette overlay (#614)
    if app.is_overlay(OverlayKind::Palette) {
        draw_palette(frame, app, size);
    }

    // Verify identity overlay
    if app.is_overlay(OverlayKind::Verify) {
        draw_verify(frame, app, size);
    }

    // Search overlay
    if app.is_overlay(OverlayKind::Search) {
        draw_search(frame, app, size);
    }

    // File browser overlay
    if app.is_overlay(OverlayKind::FilePicker) {
        draw_file_browser(frame, app, size);
    }

    // Group management menu overlay
    if app.is_overlay(OverlayKind::GroupMenu) {
        draw_group_menu(frame, app, size);
    }

    // Message request overlay
    if app.is_overlay(OverlayKind::MessageRequest) {
        draw_message_request(frame, app, size);
    }

    // Action menu overlay
    if app.is_overlay(OverlayKind::ActionMenu) {
        draw_action_menu(frame, app, size);
    }

    // Reaction picker overlay
    if app.is_overlay(OverlayKind::ReactionPicker) {
        draw_reaction_picker(frame, app, size);
    }

    // Emoji picker overlay
    if app.is_overlay(OverlayKind::EmojiPicker) {
        draw_emoji_picker(frame, app, size);
    }

    // Delete confirmation overlay
    if app.is_overlay(OverlayKind::DeleteConfirm) {
        draw_delete_confirm(frame, app, size);
    }

    // Delete conversation confirmation overlay (/delete and message-request 'd')
    if app.is_overlay(OverlayKind::DeleteConversationConfirm) {
        draw_delete_conversation_confirm(frame, app, size);
    }

    // Theme picker overlay
    if app.is_overlay(OverlayKind::ThemePicker) {
        draw_theme_picker(frame, app, size);
    }

    // Keybindings overlay
    if app.is_overlay(OverlayKind::Keybindings) {
        draw_keybindings(frame, app, size);
    }

    // Settings profile manager overlay
    if app.is_overlay(OverlayKind::SettingsProfiles) {
        draw_settings_profile_manager(frame, app, size);
    }

    // Pin duration picker overlay
    if app.is_overlay(OverlayKind::PinDuration) {
        draw_pin_duration_picker(frame, app, size);
    }

    // Poll vote overlay
    if app.is_overlay(OverlayKind::PollVote) {
        draw_poll_vote_overlay(frame, app, size);
    }

    // About overlay
    if app.is_overlay(OverlayKind::About) {
        draw_about(frame, app, size);
    }

    // Profile editor overlay
    if app.is_overlay(OverlayKind::Profile) {
        draw_profile(frame, app, size);
    }

    // Forward message picker overlay
    if app.is_overlay(OverlayKind::Forward) {
        draw_forward(frame, app, size);
    }

    if app.lock.privacy_scrambled {
        scramble_frame(frame, app.lock.privacy_use_katakana);
        app.image.link_regions.clear();
        app.image.link_url_map.clear();
        app.image.visible_images.clear();
        app.image.kitty_pending_transmits.clear();
        return;
    }

    // Collect link regions from the rendered buffer for OSC 8 injection
    let area = frame.area();
    app.image.link_regions = collect_link_regions(frame.buffer_mut(), area, app.theme.link);

    resolve_link_regions(&mut app.image.link_regions, &app.image.link_url_map);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal::types::MessageStatus;
    use crate::theme::default_theme;
    use rstest::rstest;

    // --- sender_color ---

    #[test]
    fn sender_color_is_ours_whatever_the_name() {
        let theme = default_theme();
        assert_eq!(sender_color("you", true, &theme), theme.sender_self);
        let theirs = sender_color("you", false, &theme);
        assert!(theme.sender_palette.contains(&theirs));
    }

    #[test]
    fn sender_color_deterministic() {
        let theme = default_theme();
        let c1 = sender_color("Alice", false, &theme);
        let c2 = sender_color("Alice", false, &theme);
        assert_eq!(c1, c2);
    }

    #[test]
    fn sender_color_in_palette() {
        let theme = default_theme();
        let c = sender_color("Bob", false, &theme);
        assert!(theme.sender_palette.contains(&c));
    }

    // --- truncate ---

    #[rstest]
    #[case("hi", 10, "hi")]
    #[case("hello", 5, "hello")]
    #[case("hello world", 5, "hell\u{2026}")]
    #[case("abc", 1, "\u{2026}")]
    #[case("abc", 0, "\u{2026}")]
    #[case("", 5, "")]
    fn truncate_cases(#[case] input: &str, #[case] max: usize, #[case] expected: &str) {
        assert_eq!(truncate(input, max), expected);
    }

    // --- status_symbol ---

    #[rstest]
    #[case(MessageStatus::Failed, "\u{2717}")]
    #[case(MessageStatus::Sending, "\u{25cc}")]
    #[case(MessageStatus::Sent, "\u{25cb}")]
    #[case(MessageStatus::Delivered, "\u{2713}")]
    #[case(MessageStatus::Read, "\u{25cf}")]
    #[case(MessageStatus::Viewed, "\u{25c9}")]
    fn status_symbol_variants(#[case] status: MessageStatus, #[case] expected_sym: &str) {
        let theme = default_theme();
        let (sym, _) = status_symbol(status, false, true, &theme);
        assert_eq!(sym, expected_sym);
    }

    #[test]
    fn status_symbol_color_vs_muted() {
        let theme = default_theme();
        let (_, colored) = status_symbol(MessageStatus::Read, false, true, &theme);
        let (_, muted) = status_symbol(MessageStatus::Read, false, false, &theme);
        assert_eq!(colored, theme.receipt_read);
        assert_eq!(muted, theme.fg_muted);
    }

    // --- build_separator ---

    #[test]
    fn build_separator_pads() {
        let theme = default_theme();
        let line = build_separator(" Jan 1 ", 40, Style::default().fg(theme.fg_muted));
        let text: String = line.spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text.chars().count(), 40);
        assert!(text.contains("Jan 1"));
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use crate::app::{App, InputMode};
    use crate::db::Database;
    use crate::domain::{EmojiPickerSource, EngineStart};
    use crate::image_render::ImageProtocol;
    use chrono::NaiveDate;
    use ratatui::{Terminal, backend::TestBackend};
    use rstest::rstest;

    /// Fixed date for deterministic timestamps in snapshots.
    fn fixed_date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2025, 1, 15).unwrap()
    }

    /// Create a fully-populated demo App with deterministic data.
    fn demo_app() -> App {
        let config_path = crate::test_support::test_tempdir().join("config.toml");
        let db = Database::open_in_memory().unwrap();
        let mut app = App::new("+15559999999".to_string(), db, &config_path);
        app.connected = true;
        app.loading = false;
        app.is_demo = true;
        app.date_separators = false;
        app.image.image_protocol = ImageProtocol::Halfblock;

        // Hermeticity (#700): App::new() fills these three overlay lists from
        // `dirs::config_dir()` and friends, so without pinning them a snapshot
        // renders whatever themes, keybinding profiles and settings profiles
        // happen to exist on the machine running the suite -- passing in CI and
        // failing on a developer's box, or vice versa. Pin them to the built-in
        // sets so snapshots depend only on the code.
        //
        // If you add another overlay list that App::new() populates from disk,
        // pin it here too.
        app.theme_picker.available_themes = crate::theme::builtin_themes();
        app.keybindings_overlay.available_profiles = crate::keybindings::builtin_profiles()
            .into_iter()
            .map(|p| p.profile_name)
            .collect();
        app.settings_profiles.available = crate::settings_profile::builtin_profiles();

        app.populate_demo_data(fixed_date());
        app
    }

    /// Render the app into a TestBackend and return the buffer contents as a string.
    fn render_to_string(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut output = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                output.push_str(cell.symbol());
            }
            // Trim trailing spaces for cleaner snapshots
            let trimmed = output.trim_end();
            output.truncate(trimmed.len());
            output.push('\n');
        }
        output
    }

    /// Tier-3 finding (#643): status_message stopped rendering when the
    /// status bar became composed segments (b1a120a) - every honest
    /// capability copy since then was written but never shown. A notice
    /// (anything other than the ambient "connected | <chat>" line) must
    /// reach the pixels.
    #[test]
    fn status_bar_shows_transient_notice() {
        let mut app = demo_app();
        app.status_message =
            "group admin: not supported by the native engine yet (#643)".to_string();
        let output = render_to_string(&mut app, 100, 30);
        assert!(
            output.contains("not supported by the native engine yet"),
            "notice must render in the status bar"
        );
    }

    /// The ambient line update_status writes must NOT duplicate into the
    /// notice slot - the bar already shows the conversation segment.
    #[test]
    fn status_bar_hides_ambient_status() {
        let mut app = demo_app();
        app.update_status();
        let output = render_to_string(&mut app, 100, 30);
        assert!(
            !output.contains("connected | "),
            "ambient status must not render as a notice"
        );
    }

    /// #918: a started signal-cli that hasn't answered is neither connected
    /// nor an error.
    #[rstest]
    #[case(EngineStart::First, "● connecting │")]
    #[case(EngineStart::Retry { attempt: 2, max: 6 }, "● reconnecting (2/6) │")]
    #[case(EngineStart::SlowRetry, "● reconnecting │")]
    fn status_bar_shows_an_engine_start(#[case] start: EngineStart, #[case] expected: &str) {
        let mut app = demo_app();
        app.connected = false;
        app.pending.engine_start = Some(start);
        app.update_status();
        let output = render_to_string(&mut app, 100, 30);
        assert!(output.contains(expected), "{output}");
        assert!(!output.contains("connected") && !output.contains("error"));
    }

    /// #918: signal-cli can stop during the initial sync.
    #[rstest]
    #[case(None, None, "Syncing... ")]
    #[case(
        Some("signal-cli: no network"),
        None,
        "● error: signal-cli: no network"
    )]
    #[case(None, Some(EngineStart::SlowRetry), "● reconnecting │")]
    fn status_bar_shows_a_stop_during_sync(
        #[case] error: Option<&str>,
        #[case] start: Option<EngineStart>,
        #[case] expected: &str,
    ) {
        let mut app = demo_app();
        app.sync.active = true;
        app.sync.message_count = 3;
        app.connected = error.is_none() && start.is_none();
        app.connection_error = error.map(str::to_string);
        app.pending.engine_start = start;
        let output = render_to_string(&mut app, 100, 30);
        assert!(output.contains(expected), "{output}");
    }

    /// #918: a long reason must not push off the screen what siggy does
    /// about it.
    #[rstest]
    #[case(110, "error: signal-cli: Error while checking account +1… │")]
    #[case(80, "error: signal-cli: E… │")]
    fn status_bar_fits_the_reason_and_the_notice(#[case] width: u16, #[case] expected: &str) {
        let mut app = demo_app();
        app.connected = false;
        app.connection_error = Some(
            "signal-cli: Error while checking account +1***...100: Connection closed!".to_string(),
        );
        app.status_message = "signal-cli stopped; retrying every minute".to_string();
        let output = render_to_string(&mut app, width, 30);
        let bar = output.lines().last().unwrap();
        assert!(bar.contains(expected), "{bar}");
        assert!(bar.contains(&app.status_message), "{bar}");
    }

    /// An error during the startup sync shows beside its progress, and
    /// stays once the sync is over (#916).
    #[test]
    fn status_bar_keeps_an_error_through_the_startup_sync() {
        use crate::signal::types::{SignalEvent, SignalMessage};
        let mut app = demo_app();
        app.update_status();
        app.sync.active = true;
        let receive = |app: &mut App| {
            app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
                source: "+15550001111".to_string(),
                body: Some("hi".to_string()),
                timestamp: chrono::Utc::now(),
                ..Default::default()
            }));
        };
        let bar = |app: &mut App| {
            let screen = render_to_string(app, 100, 30);
            screen.lines().last().unwrap().to_string()
        };

        receive(&mut app);
        assert_eq!(bar(&mut app), " Syncing... (1 messages received)");
        app.handle_signal_event(SignalEvent::Error("sendTyping: no".to_string()));
        receive(&mut app);
        assert_eq!(
            bar(&mut app),
            " Syncing... (2 messages received) │ error: sendTyping: no"
        );
        app.end_sync();
        assert!(bar(&mut app).contains("● connected │ error: sendTyping: no │"));
    }

    /// All three at once: signal-cli stops during the sync, for a long
    /// reason, and an action fails with it (#916, #918).
    #[test]
    fn status_bar_shows_a_failed_action_when_signal_cli_stops_during_sync() {
        let mut app = demo_app();
        app.sync.active = true;
        app.sync.message_count = 3;
        app.connected = false;
        app.connection_error = Some(
            "signal-cli: Error while checking account +1***...100: Connection closed!".to_string(),
        );
        app.status_message = "Reaction not sent: signal-cli is not running".to_string();
        let output = render_to_string(&mut app, 100, 30);
        let bar = output.lines().last().unwrap();
        assert!(!bar.contains("Syncing"), "{bar}");
        assert!(bar.contains("● error: signal-cli: "), "{bar}");
        assert!(bar.contains(&app.status_message), "{bar}");
    }

    /// After an unlink `--setup` alone takes the device for linked, so the
    /// screen must not offer it below the engine's own advice.
    #[cfg(feature = "native-backend")]
    #[test]
    fn welcome_leaves_the_advice_to_the_native_engine() {
        let mut app = demo_app();
        app.active_conversation = None;
        app.connected = false;
        let advice = "no longer linked: siggy --reset-account, then siggy --setup";
        app.connection_error = Some(advice.to_string());
        let output = render_to_string(&mut app, 120, 30);
        assert!(output.contains("Connection Error"), "{output}");
        assert!(output.contains(advice), "{output}");
        assert!(!output.contains("Run with --setup"), "{output}");
    }

    #[cfg(feature = "signal-cli-backend")]
    #[test]
    fn welcome_offers_setup_when_signal_cli_fails() {
        let mut app = demo_app();
        app.active_conversation = None;
        app.connected = false;
        app.connection_error = Some("signal-cli: no network".to_string());
        let output = render_to_string(&mut app, 120, 30);
        assert!(
            output.contains("Run with --setup to reconfigure."),
            "{output}"
        );
    }

    #[test]
    fn test_sidebar_layout() {
        let mut app = demo_app();
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_chat_messages() {
        let mut app = demo_app();
        // Alice is already the active conversation
        assert_eq!(app.active_conversation.as_deref(), Some("+15550001111"));
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[rstest]
    #[case(false, ASCII_PRIVACY_SYMBOLS)]
    #[case(true, KATAKANA_PRIVACY_SYMBOLS)]
    fn privacy_scrambles_every_cell(#[case] use_katakana: bool, #[case] palette: &str) {
        let mut app = demo_app();
        app.lock.privacy_scrambled = true;
        app.lock.privacy_use_katakana = use_katakana;
        let scrambled = render_to_string(&mut app, 100, 30);

        assert_eq!(scrambled.lines().count(), 30);
        for row in scrambled.lines() {
            assert_eq!(row.chars().count(), 100);
            assert!(row.chars().all(|symbol| palette.contains(symbol)));
        }

        app.sidebar_visible = !app.sidebar_visible;
        assert_eq!(render_to_string(&mut app, 100, 30), scrambled);
    }

    // Scrolled-state render coverage (#496 / #503): every other snapshot renders
    // at the default bottom-anchored scroll, leaving the scroll-windowing path
    // (the v0.6.1 stuck-viewport bug surface) uncovered at the buffer level.

    #[test]
    fn chat_scrolled_up_shows_older_messages() {
        let mut app = demo_app();
        // Page up from the bottom; Alice has enough messages to scroll.
        app.scroll.offset = 6;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn chat_scroll_offset_clamps_at_top() {
        let mut app = demo_app();
        // A huge offset must clamp to the top of the content, not overscroll.
        app.scroll.offset = 100_000;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn chat_focused_message_scrolls_into_view() {
        let mut app = demo_app();
        app.mode = InputMode::Normal;
        // Focus an early message: the render pass must derive focus, scroll it
        // into view, and highlight it -- the focus-derivation-during-render path
        // #496 flags as frame-order-dependent and previously untested.
        app.scroll.focused_index = Some(2);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    /// The demo's open chat with only these messages from Alice in it.
    fn app_with_messages(bodies: &[&str]) -> App {
        use crate::signal::types::{SignalEvent, SignalMessage};
        let mut app = demo_app();
        app.end_sync();
        let conv_id = app.active_conversation.clone().unwrap();
        let conv = app.store.conversations.get_mut(&conv_id).unwrap();
        conv.messages.clear();
        let sent = chrono::Utc::now();
        for (i, body) in bodies.iter().enumerate() {
            app.handle_signal_event(SignalEvent::MessageReceived(SignalMessage {
                source: conv_id.clone(),
                body: Some(body.to_string()),
                timestamp: sent + chrono::Duration::milliseconds(i as i64),
                ..Default::default()
            }));
        }
        app
    }

    /// Draws the app and checks that the chat's right border, which is the
    /// last column, is whole: no text is drawn over it.
    fn assert_border_is_whole(app: &mut App, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let messages = app.mouse.messages_area;
        let buffer = terminal.backend().buffer();
        for y in messages.rows().map(|row| row.y) {
            let border = buffer[(messages.right(), y)].symbol();
            // The last two are the scrollbar.
            assert!(
                ["│", "║", "█"].contains(&border),
                "{border:?} instead of the border, row {y} of {width}x{height}"
            );
        }
        terminal
    }

    /// A word that ends in a wide character at the last column of the chat.
    #[test]
    fn a_wide_character_at_the_edge_leaves_the_border_alone() {
        // 130 columns: 106 for the text, 16 of them for the time and name.
        for letters in 85..=95 {
            let mut app = app_with_messages(&[&("a".repeat(letters) + "日")]);
            let terminal = assert_border_is_whole(&mut app, 130, 36);
            assert_eq!(app.mouse.messages_area.width, 106);
            let screen = terminal.backend().to_string();
            assert!(screen.contains("日"), "{letters} letters:\n{screen}");
        }
    }

    /// Scrolling by one row moves every row down by one, also when the first
    /// row on the screen is in the middle of a wrapped line.
    #[test]
    fn scrolling_moves_the_chat_row_by_row() {
        let long = (0..90).map(|n| format!("{n:02}日 ")).collect::<String>();
        let bodies: Vec<String> = (b'a'..=b'h')
            .map(|c| format!("{}{long}", c as char))
            .collect();
        let bodies: Vec<&str> = bodies.iter().map(String::as_str).collect();
        let mut app = app_with_messages(&bodies);
        let mut above: Option<Vec<String>> = None;
        for offset in 0..25 {
            app.scroll.offset = offset;
            let terminal = assert_border_is_whole(&mut app, 100, 20);
            assert_eq!(app.scroll.offset, offset);
            let buffer = terminal.backend().buffer();
            let rows: Vec<String> = app
                .mouse
                .messages_area
                .rows()
                .map(|row| row.positions().map(|cell| buffer[cell].symbol()).collect())
                .collect();
            assert!(rows.iter().all(|row| !row.trim().is_empty()), "{rows:#?}");
            if let Some(above) = above {
                assert_eq!(rows[1..], above[..above.len() - 1], "offset {offset}");
            }
            above = Some(rows);
        }
    }

    /// Wide and zero-width characters in every window size, tiny ones too.
    #[test]
    fn wide_text_stays_inside_the_chat() {
        let mut empty = app_with_messages(&[]);
        for width in (1..=40).chain([59, 60, 61, 80, 81, 100, 129, 130, 131, 200]) {
            render_to_string(&mut empty, width, 36);
            let text_width = empty.mouse.messages_area.width;
            // The first line of a message starts with the time and the name.
            let text = crate::test_support::wide_text_for(text_width.max(4));
            let mut app = app_with_messages(&[&format!("x\n{text}\nend")]);
            for height in [1, 2, 3, 5, 8, 36] {
                if width < 4 || height < 8 {
                    // No room for the whole frame: it only has to be drawn.
                    render_to_string(&mut app, width, height);
                } else {
                    assert_border_is_whole(&mut app, width, height);
                }
            }
        }
    }

    #[test]
    fn body_newlines_render_as_separate_lines() {
        use crate::conversation_store::DisplayMessage;
        let mut app = demo_app();
        let conv_id = app.active_conversation.clone().unwrap();
        if let Some(conv) = app.store.conversations.get_mut(&conv_id) {
            conv.messages.clear();
            conv.messages.push(DisplayMessage {
                sender: "Alice".to_string(),
                timestamp: chrono::Utc::now(),
                body: "line one\nline two".to_string(),
                is_system: false,
                image_lines: None,
                image_path: None,
                status: None,
                timestamp_ms: 1_700_000_000_000,
                reactions: Vec::new(),
                mention_ranges: Vec::new(),
                style_ranges: Vec::new(),
                body_raw: None,
                mentions: Vec::new(),
                quote: None,
                is_edited: false,
                is_deleted: false,
                is_pinned: false,
                sender_id: "+15550001111".to_string(),
                is_attachment: false,
                expires_in_seconds: 0,
                expiration_start_ms: 0,
                poll_data: None,
                poll_votes: Vec::new(),
                preview: None,
                preview_image_lines: None,
                preview_image_path: None,
                image_dims: None,
                preview_image_dims: None,
            });
        }
        let output = render_to_string(&mut app, 100, 30);
        for row in output.lines() {
            assert!(
                !(row.contains("line one") && row.contains("line two")),
                "body text should split across rows; got row: {row:?}\nfull output:\n{output}"
            );
        }
        assert!(
            output.contains("line one") && output.contains("line two"),
            "expected both body lines to appear; got:\n{output}"
        );
    }

    #[test]
    fn test_normal_vs_insert_mode() {
        let mut app = demo_app();

        app.mode = InputMode::Insert;
        let insert_output = render_to_string(&mut app, 100, 30);

        app.mode = InputMode::Normal;
        let normal_output = render_to_string(&mut app, 100, 30);

        // They should differ (mode indicator in status bar)
        assert_ne!(insert_output, normal_output);
        insta::assert_snapshot!("insert_mode", insert_output);
        insta::assert_snapshot!("normal_mode", normal_output);
    }

    #[test]
    fn test_no_active_conversation() {
        let mut app = demo_app();
        app.active_conversation = None;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_help_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Help);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    /// #848: on a terminal tall enough for the whole help, the gg / dd
    /// sequences show by name, no key column reads "?", and the longest
    /// description isn't cut off.
    #[test]
    fn help_overlay_shows_sequences_and_never_question_marks() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Help);
        let output = render_to_string(&mut app, 120, 70);
        assert!(output.contains("gg / G"), "gg missing:\n{output}");
        assert!(output.contains("dd "), "dd missing:\n{output}");
        assert!(
            output.contains("Switch to a conversation (@handle works)"),
            "long description cut off:\n{output}"
        );
        assert!(
            output.contains("Ctrl+Left / Ctrl+Right  Resize sidebar"),
            "no gap after the longest key:\n{output}"
        );
        for line in output.lines().filter(|l| l.contains("│  ")) {
            assert!(!line.contains("  ? "), "help row shows '?': {line}");
        }
    }

    /// #848: the keybindings overlay names the sequences and marks unbound
    /// actions as unbound instead of "?".
    #[test]
    fn keybindings_overlay_marks_unbound_actions() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Keybindings);
        let output = render_to_string(&mut app, 120, 80);
        assert!(output.contains("unbound"), "no unbound marker:\n{output}");
        let mut seen_gg = false;
        for _ in 0..app.keybindings_overlay_total() {
            let out = render_to_string(&mut app, 120, 80);
            seen_gg |= out.contains("gg");
            assert!(
                !out.lines()
                    .any(|l| l.trim_end_matches(['│', ' ']).ends_with(" ?")),
                "a binding reads '?':\n{out}"
            );
            app.keybindings_overlay.index += 1;
        }
        assert!(seen_gg, "gg never shown");
    }

    #[test]
    fn test_narrow_terminal() {
        let mut app = demo_app();
        // Below SIDEBAR_AUTO_HIDE_WIDTH (60), sidebar should auto-hide
        let output = render_to_string(&mut app, 50, 20);
        insta::assert_snapshot!(output);
    }

    // --- Phase 2: Message features ---
    // Note: quote replies, link previews, edited messages, and reactions are all
    // covered by test_chat_messages (Alice conversation contains all of these).

    #[test]
    fn test_styled_text() {
        // Bob conversation: bold and monospace styled text
        let mut app = demo_app();
        app.active_conversation = Some("+15550002222".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_poll() {
        // Rust Devs group: poll rendering with question, options, vote counts
        let mut app = demo_app();
        app.active_conversation = Some("group_rustdevs".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_pinned_message() {
        // Rust Devs group: "(pinned)" label on the pinned message
        let mut app = demo_app();
        app.active_conversation = Some("group_rustdevs".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_unread_marker() {
        // Family group has 2 unread out of 5 messages, last_read_index = 3
        let mut app = demo_app();
        app.active_conversation = Some("group_family".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    // --- Phase 3: Overlays ---

    #[test]
    fn test_settings_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Settings);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_about_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::About);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    /// About with a finished update check (#753). The report is injected,
    /// so no fetch runs; versions are fixed so only the header line tracks
    /// CARGO_PKG_VERSION.
    #[test]
    fn test_about_overlay_update_available() {
        use crate::update_check::{InstallMethod, UpdateReport, parse_version};
        let mut app = demo_app();
        app.media.update_check.result = Some(Ok(UpdateReport {
            current: parse_version("1.15.0").unwrap(),
            latest: parse_version("v1.16.0").unwrap(),
            release_url: "https://github.com/johnsideserf/siggy/releases/tag/v1.16.0".into(),
            method: InstallMethod::InstallScript,
            detection_line: "Detected: install.sh (binary at /home/alice/.local/bin/siggy; \
                             a best guess, ~/.local/bin is also used for manual installs)"
                .into(),
        }));
        app.open_overlay(OverlayKind::About);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_about_overlay_update_check_disabled() {
        let mut app = demo_app();
        app.media.update_check.enabled = false;
        app.open_overlay(OverlayKind::About);
        let output = render_to_string(&mut app, 100, 30);
        assert!(output.contains("Press any key to close"));
        assert!(!output.contains("check for updates"));
    }

    // --- Phase 4: Edge cases ---

    #[test]
    fn test_empty_conversation() {
        use crate::app::Conversation;
        let mut app = demo_app();
        let empty_id = "+15550009999".to_string();
        app.store.conversations.insert(
            empty_id.clone(),
            Conversation {
                name: "Empty".to_string(),
                id: empty_id.clone(),
                messages: Vec::new(),
                unread: 0,
                is_group: false,
                expiration_timer: 0,
                accepted: true,
                archived: false,
            },
        );
        app.store.conversation_order.push(empty_id.clone());
        app.active_conversation = Some(empty_id);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_message_request() {
        // Eve's conversation is unaccepted (message request)
        let mut app = demo_app();
        app.active_conversation = Some("+15550007777".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_disappearing_messages() {
        // Dave's conversation has disappearing messages with timer icons
        let mut app = demo_app();
        app.active_conversation = Some("+15550004444".to_string());
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_sidebar_filter() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::SidebarFilter);
        app.sidebar_filter.query = "ali".to_string();
        app.refresh_sidebar_filter();
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    /// #699: the whole draw() path must survive degenerate terminal sizes.
    /// A real emulator always reports a sane size, but a pty opened without one
    /// (as `script` does) reports 0x0, and anything driving siggy
    /// programmatically can too. A panic here also strands the terminal,
    /// because it unwinds past the raw-mode restore.
    #[rstest]
    #[case(0, 0)]
    #[case(1, 1)]
    #[case(2, 2)]
    #[case(3, 3)]
    #[case(1, 40)]
    #[case(40, 1)]
    #[case(4, 4)]
    #[case(10, 5)]
    fn draw_survives_degenerate_terminal_sizes(#[case] width: u16, #[case] height: u16) {
        let mut app = demo_app();
        let _ = render_to_string(&mut app, width, height);
    }

    /// Every overlay must also survive degenerate sizes -- overlays are most
    /// of the draw path, and each one lays out its own inner rects from the
    /// frame area, so they can underflow independently of the base view.
    ///
    /// The list is explicit because `OverlayKind` has no iterator; a new
    /// variant needs adding here to be covered.
    #[test]
    fn overlays_survive_degenerate_terminal_sizes() {
        use crate::app::OverlayKind::*;
        let kinds = [
            SidebarFilter,
            PollVote,
            PinDuration,
            ActionMenu,
            DeleteConfirm,
            DeleteConversationConfirm,
            FilePicker,
            EmojiPicker,
            ReactionPicker,
            MessageRequest,
            GroupMenu,
            About,
            Profile,
            Help,
            Verify,
            Forward,
            Contacts,
            Search,
            SettingsProfiles,
            ThemePicker,
            Keybindings,
            Customize,
            Settings,
            Autocomplete,
            Palette,
        ];
        let sizes = [(0u16, 0u16), (1, 1), (2, 2), (3, 3), (5, 4), (40, 2)];
        let mut failures = Vec::new();
        for kind in kinds {
            for (w, h) in sizes {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut app = demo_app();
                    app.open_overlay(kind);
                    let _ = render_to_string(&mut app, w, h);
                }));
                if result.is_err() {
                    failures.push(format!("{kind:?} at {w}x{h}"));
                }
            }
        }
        assert!(
            failures.is_empty(),
            "overlays panicked at degenerate sizes: {failures:#?}"
        );
    }

    /// #999: with a backend that tells the phone nothing, `/verify` says that
    /// it counts on this device only. With signal-cli nothing changes.
    #[test]
    fn the_verify_overlay_says_where_it_counts() {
        use crate::signal::types::{IdentityInfo, TrustLevel};
        const NOTE: &str = "v counts on this device only, not on the phone";
        for group in [false, true] {
            let mut app = demo_app();
            let mut chats = app.store.conversations.iter();
            let chat = chats.find(|(_, conv)| conv.is_group == group);
            app.active_conversation = Some(chat.expect("a demo chat").0.clone());
            app.open_overlay(OverlayKind::Verify);
            app.verify.identities = vec![IdentityInfo {
                number: Some("+15550001111".to_string()),
                uuid: None,
                fingerprint: "05 01".to_string(),
                safety_number: "12345".repeat(12),
                trust_level: TrustLevel::TrustedUnverified,
                added_timestamp: 0,
                held: false,
            }];
            for confirming in [false, true] {
                app.verify.confirming = confirming;
                app.verify.this_device_only = false;
                assert!(!render_to_string(&mut app, 100, 30).contains(NOTE));
                app.verify.this_device_only = true;
                let shown = render_to_string(&mut app, 100, 30);
                assert!(shown.contains(NOTE), "{shown}");
                let footer = if confirming {
                    "press v to confirm"
                } else {
                    "Esc: close"
                };
                assert!(shown.contains(footer), "{shown}");
            }
        }
    }

    /// #1012: `/verify` says that messages are held, and the question names
    /// everybody it is for, also on a small screen.
    #[test]
    fn the_verify_overlay_asks_before_sending_anyway() {
        use crate::signal::types::{IdentityInfo, TrustLevel};
        use crossterm::event::KeyCode;
        for (group, people) in [(false, 1), (true, 1), (true, 8), (true, 9)] {
            let mut app = demo_app();
            let mut chats = app.store.conversations.iter();
            let chat = chats.find(|(_, conv)| conv.is_group == group);
            app.active_conversation = Some(chat.expect("a demo chat").0.clone());
            app.open_overlay(OverlayKind::Verify);
            let person = |n: usize| IdentityInfo {
                number: Some(format!("person-{n}")),
                uuid: None,
                fingerprint: format!("05 0{n}"),
                safety_number: "12345".repeat(12),
                trust_level: TrustLevel::Untrusted,
                added_timestamp: 0,
                held: false,
            };
            app.verify.this_device_only = true;
            app.verify.identities = (0..people).map(person).collect();
            assert!(!render_to_string(&mut app, 80, 24).contains("held"));
            for identity in &mut app.verify.identities {
                identity.held = true;
            }
            let shown = render_to_string(&mut app, 80, 24);
            assert!(shown.contains("Messages are held. s: send"), "{shown}");
            assert!(shown.contains("Esc: close"), "{shown}");

            app.handle_overlay_key(KeyCode::Char('s'));
            let shown = render_to_string(&mut app, 80, 24);
            assert!(shown.contains("Y (capital): send anyway"), "{shown}");
            let (_, request) = app.handle_overlay_key(KeyCode::Char('Y'));
            let Some(crate::app::SendRequest::SendAnyway { people: asked }) = request else {
                panic!("not asked");
            };
            assert_eq!(asked.len(), people.min(8), "the rest is asked about next");
            for (id, _) in asked {
                assert!(shown.contains(&id), "{id}: {shown}");
            }
        }
    }

    /// #999: a profile that can only be looked at offers no editing.
    #[test]
    fn a_read_only_profile_offers_no_editing() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Profile);
        let editor = render_to_string(&mut app, 100, 30);
        assert!(editor.contains("[ Save ]") && editor.contains("Enter edit"));
        app.profile.read_only = true;
        app.profile.current = Some(["Ann", "", "", ""].map(str::to_string));
        let shown = render_to_string(&mut app, 100, 30);
        assert!(
            shown.contains("Ann") && shown.contains("(empty)"),
            "{shown}"
        );
        assert!(shown.contains("Your Profile"), "{shown}");
        assert!(shown.contains("Change it on your phone"), "{shown}");
        for gone in ["Save", "Enter edit", "x clear", "Edit Profile"] {
            assert!(!shown.contains(gone), "{gone}: {shown}");
        }
    }

    /// #700: snapshots must depend on the code, not on the machine. `App::new()`
    /// fills these three lists from `dirs::config_dir()` (and, for themes, from
    /// Omarchy's state dir), so `demo_app` pins them to the built-in sets. If
    /// that pinning is dropped, this fails on any machine that actually has
    /// custom themes, custom keybinding profiles, or Omarchy installed.
    #[test]
    fn demo_app_overlay_lists_are_pinned_to_builtins() {
        let app = demo_app();

        let names = |v: &[crate::theme::Theme]| -> Vec<String> {
            v.iter().map(|t| t.name.clone()).collect()
        };
        assert_eq!(
            names(&app.theme_picker.available_themes),
            names(&crate::theme::builtin_themes()),
            "theme picker list leaked machine state"
        );

        let builtin_kb: Vec<String> = crate::keybindings::builtin_profiles()
            .into_iter()
            .map(|p| p.profile_name)
            .collect();
        assert_eq!(
            app.keybindings_overlay.available_profiles, builtin_kb,
            "keybindings list leaked machine state"
        );

        let builtin_sp: Vec<String> = crate::settings_profile::builtin_profiles()
            .into_iter()
            .map(|p| p.name)
            .collect();
        let actual_sp: Vec<String> = app
            .settings_profiles
            .available
            .iter()
            .map(|p| p.name.clone())
            .collect();
        assert_eq!(
            actual_sp, builtin_sp,
            "settings profiles list leaked machine state"
        );

        // On a machine that genuinely has extra themes on disk -- Omarchy
        // installed, or a custom theme in ~/.config/siggy/themes -- the
        // disk-backed list really does differ, so this arm makes the test
        // load-bearing rather than tautological. CI has neither, so it is
        // skipped there.
        let on_disk = crate::theme::all_themes();
        if on_disk.len() != crate::theme::builtin_themes().len() {
            assert_ne!(
                app.theme_picker.available_themes.len(),
                on_disk.len(),
                "demo_app is still using the disk-backed theme list"
            );
        }
    }

    #[test]
    fn test_theme_picker_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::ThemePicker);
        app.theme_picker.index = 1;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_pin_duration_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::PinDuration);
        app.pin_duration.index = 1;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_action_menu_overlay() {
        let mut app = demo_app();
        app.scroll.focused_index = Some(0);
        app.open_overlay(OverlayKind::ActionMenu);
        app.action_menu.index = 0;
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_contacts_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Contacts);
        app.contacts_overlay.index = 0;
        app.contacts_overlay.filtered = vec![
            ("+15551234567".to_string(), "Alice".to_string()),
            ("+15559876543".to_string(), "Bob".to_string()),
        ];
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_forward_overlay() {
        let mut app = demo_app();
        app.open_overlay(OverlayKind::Forward);
        app.forward.index = 0;
        app.forward.filtered = vec![
            ("+15551234567".to_string(), "Alice".to_string()),
            ("+15559876543".to_string(), "Bob".to_string()),
        ];
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_emoji_picker_overlay() {
        let mut app = demo_app();
        app.emoji_picker.open(EmojiPickerSource::Input, None);
        app.open_overlay(OverlayKind::EmojiPicker);
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }

    #[test]
    fn test_lock_screen() {
        let mut app = demo_app();
        // Pretend a hash already exists by jumping straight into LockEntry.
        app.lock.phase = crate::domain::LockPhase::LockEntry;
        // Pre-fill some input to verify masking.
        app.lock.input_buffer = "hello".to_string();
        let output = render_to_string(&mut app, 100, 30);
        insta::assert_snapshot!(output);
    }
}
