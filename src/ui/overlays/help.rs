//! Help overlay: commands, shortcuts, keybindings, CLI options.
//!
//! Reads the active keybinding profile to render the dynamic
//! shortcut and Vim-mode columns so help reflects whatever the user
//! has rebound. Static sections (slash commands and CLI options)
//! are hard-coded since they don't depend on user config.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::super::centered_popup;
use crate::app::App;
use crate::keybindings::KeyAction;

/// Shown in place of a key for an action nothing triggers.
const UNBOUND: &str = "\u{2014}";
/// Minimum space between the longest key and its description.
const KEY_GAP: usize = 2;
/// Keep the old 20-column key column as a floor so short profiles don't
/// make the popup jump in width.
const MIN_KEY_COL: usize = 20;

/// Takes `&mut App` to write back the clamped scroll offset and the content
/// height (`app.scroll.help`), which the key handler pages by.
pub(in crate::ui) fn draw_help(frame: &mut Frame, app: &mut App, area: Rect) {
    let theme = &app.theme;
    let kb = &app.keybindings;

    // Help table entries: (key, description)
    let commands: &[(&str, &str)] = &[
        ("/join <name>", "Switch to a conversation (@handle works)"),
        ("/part", "Leave current conversation"),
        ("/delete", "Delete current conversation"),
        ("/attach", "Attach a file"),
        ("/search <query>", "Search messages"),
        ("/sidebar", "Toggle sidebar visibility"),
        ("/bell [type]", "Toggle notifications"),
        ("/mute", "Mute/unmute conversation"),
        ("/contacts", "Browse contacts"),
        ("/settings", "Open settings"),
        ("/keybindings", "Configure keybindings"),
        ("/clearcache", "Delete cached image thumbnails"),
        ("/lock", "Lock the session"),
        ("/lock-reset", "Change the lock passphrase"),
        ("/quit, /exit", "Exit siggy"),
    ];

    // Dynamic shortcuts from active keybindings. Unbound actions show a dash
    // (not "?", which reads as "press ?"; #848).
    let dk = |a: KeyAction| kb.key_label(a).unwrap_or_else(|| UNBOUND.to_string());
    let nav_keys = format!(
        "{} / {}",
        dk(KeyAction::NextConversation),
        dk(KeyAction::PrevConversation)
    );
    let scroll_keys = format!(
        "{} / {}",
        dk(KeyAction::PageScrollUp),
        dk(KeyAction::PageScrollDown)
    );
    let resize_keys = format!(
        "{} / {}",
        dk(KeyAction::ResizeSidebarLeft),
        dk(KeyAction::ResizeSidebarRight)
    );
    let quit_key = dk(KeyAction::Quit);
    let lock_key = dk(KeyAction::Lock);
    let privacy_key = dk(KeyAction::Privacy);
    let palette_key = kb.key_label(KeyAction::CommandPalette);
    let mut shortcuts: Vec<(String, &str)> = vec![
        (nav_keys, "Next / prev conversation"),
        ("Up / Down".to_string(), "Recall input history"),
        ("@".to_string(), "Mention autocomplete"),
        (scroll_keys, "Scroll messages"),
        (resize_keys, "Resize sidebar"),
        (lock_key, "Lock the session"),
        (privacy_key, "Scramble the display"),
        (quit_key, "Warn, clear draft, or quit"),
    ];
    // Unbound in some profiles (e.g. Emacs, where Ctrl+P is line-up).
    if let Some(palette_key) = palette_key {
        shortcuts.insert(0, (palette_key, "Command palette"));
    }

    let cli: &[(&str, &str)] = &[
        ("--incognito", "No local message storage"),
        ("--demo", "Launch with dummy data"),
        ("--setup", "Re-run first-time wizard"),
    ];

    // Dynamic normal-mode keybindings
    let exit_key = dk(KeyAction::ExitInsert);
    let insert_keys = format!(
        "{} / {} / {} / {} / {}",
        dk(KeyAction::InsertAtCursor),
        dk(KeyAction::InsertAfterCursor),
        dk(KeyAction::InsertLineStart),
        dk(KeyAction::InsertLineEnd),
        dk(KeyAction::OpenLineBelow)
    );
    let scroll_ud = format!(
        "{} / {}",
        dk(KeyAction::ScrollDown),
        dk(KeyAction::ScrollUp)
    );
    let focus_ud = format!(
        "{} / {}",
        dk(KeyAction::FocusNextMessage),
        dk(KeyAction::FocusPrevMessage)
    );
    let top_bottom = format!(
        "{} / {}",
        dk(KeyAction::ScrollToTop),
        dk(KeyAction::ScrollToBottom)
    );
    let half_page = format!(
        "{} / {}",
        dk(KeyAction::HalfPageDown),
        dk(KeyAction::HalfPageUp)
    );
    let cursor_lr = format!(
        "{} / {}",
        dk(KeyAction::CursorLeft),
        dk(KeyAction::CursorRight)
    );
    let word_fb = format!(
        "{} / {}",
        dk(KeyAction::WordForward),
        dk(KeyAction::WordBack)
    );
    let line_se = format!("{} / {}", dk(KeyAction::LineStart), dk(KeyAction::LineEnd));
    let del_keys = format!(
        "{} / {}",
        dk(KeyAction::DeleteChar),
        dk(KeyAction::DeleteToEnd)
    );
    let copy_keys = format!(
        "{} / {}",
        dk(KeyAction::CopyMessage),
        dk(KeyAction::CopyAllMessages)
    );
    let search_keys = format!(
        "{} / {}",
        dk(KeyAction::NextSearchResult),
        dk(KeyAction::PrevSearchResult)
    );

    let profile_label = format!("  Keybindings [{}]", app.keybindings.profile_name);
    let vim: Vec<(String, &str)> = vec![
        (exit_key, "Normal mode"),
        (insert_keys, "Insert mode"),
        (dk(KeyAction::InsertNewline), "Insert newline in input"),
        (scroll_ud, "Scroll up / down"),
        (focus_ud, "Prev / next message"),
        (top_bottom, "Top / bottom of messages"),
        (half_page, "Half-page scroll"),
        (cursor_lr, "Cursor left / right"),
        (word_fb, "Word forward / back"),
        (line_se, "Start / end of line"),
        (del_keys, "Delete char / to end"),
        (copy_keys, "Copy message / full line"),
        (dk(KeyAction::React), "React to focused message"),
        (dk(KeyAction::Quote), "Reply / quote message"),
        (dk(KeyAction::EditMessage), "Edit own message"),
        (dk(KeyAction::DeleteMessage), "Delete message"),
        (search_keys, "Next / prev search match"),
        (dk(KeyAction::StartSearch), "Start command input"),
    ];

    let formatting: [(&str, &str); 2] = [
        ("*b* _i_ ~s~ `m`", "Bold / italic / strike / mono"),
        ("||text||", "Spoiler"),
    ];

    // Size both columns to the longest entry so nothing is cut off and a key
    // always has a gap before its description (#848). centered_popup still
    // clamps the popup to the terminal.
    let all_rows = || {
        commands
            .iter()
            .map(|&(k, d)| (k, d))
            .chain(shortcuts.iter().map(|(k, d)| (k.as_str(), *d)))
            .chain(formatting.iter().map(|&(k, d)| (k, d)))
            .chain(vim.iter().map(|(k, d)| (k.as_str(), *d)))
            .chain(cli.iter().map(|&(k, d)| (k, d)))
    };
    let width_of = |s: &str| Span::raw(s).width();
    let key_col_width = all_rows()
        .map(|(k, _)| width_of(k) + KEY_GAP)
        .max()
        .unwrap_or(0)
        .max(MIN_KEY_COL);
    let desc_col_width = all_rows()
        .map(|(_, d)| width_of(d))
        .chain([width_of(&profile_label)])
        .max()
        .unwrap_or(0);
    // 2 indent + columns + 2 borders + 2 padding.
    let pref_width = u16::try_from(key_col_width + desc_col_width + 6).unwrap_or(u16::MAX);

    let header_style = Style::default()
        .fg(theme.accent_secondary)
        .add_modifier(Modifier::BOLD);
    let key_style = Style::default().fg(theme.accent);
    let desc_style = Style::default().fg(theme.fg_secondary);
    let muted_style = Style::default().fg(theme.fg_muted);

    let mut lines: Vec<Line> = Vec::new();

    let push_row = |lines: &mut Vec<Line>, key: &str, desc: &str| {
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {:<width$}", key, width = key_col_width),
                key_style,
            ),
            Span::styled(desc.to_string(), desc_style),
        ]));
    };

    lines.push(Line::from(Span::styled("  Commands", header_style)));
    for &(key, desc) in commands {
        push_row(&mut lines, key, desc);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("  Shortcuts", header_style)));
    for (key, desc) in &shortcuts {
        push_row(&mut lines, key, desc);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("  Formatting", header_style)));
    for &(key, desc) in &formatting {
        push_row(&mut lines, key, desc);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(&profile_label, header_style)));
    for (key, desc) in &vim {
        push_row(&mut lines, key, desc);
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("  CLI Options", header_style)));
    for &(key, desc) in cli {
        push_row(&mut lines, key, desc);
    }

    // Sized to the content plus a blank spacer, the pinned footer row and
    // the borders. On a short terminal centered_popup clamps the height and
    // the content scrolls above the footer (#798).
    let total = lines.len();
    let pref_height = u16::try_from(total + 4).unwrap_or(u16::MAX);
    let (popup_area, block) = centered_popup(frame, area, pref_width, pref_height, " Help ", theme);
    let inner = block.inner(popup_area);
    let content_rows = inner.height.saturating_sub(1);
    let content_height = usize::from(content_rows);

    // Clamp here, where the heights are known, and write it back so the
    // key handler pages from the real position after a resize or `G`.
    let offset = app
        .scroll
        .help
        .offset
        .min(total.saturating_sub(content_height));
    app.scroll.help.offset = offset;
    app.scroll.help.content_height = content_height;

    let overflows = total > content_height;
    let (footer, block) = if overflows {
        let last = (offset + content_height).min(total);
        let position = format!(" {}–{last}/{total} ", offset + 1);
        (
            "  j/k ↑/↓ PgUp/PgDn scroll · any other key closes",
            block.title_bottom(Line::styled(position, muted_style).right_aligned()),
        )
    } else {
        ("  Press any key to close", block)
    };

    frame.render_widget(block, popup_area);
    let content_area = Rect {
        height: content_rows,
        ..inner
    };
    let scroll_y = u16::try_from(offset).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(lines).scroll((scroll_y, 0)), content_area);
    let footer_area = Rect {
        y: inner.y + content_rows,
        height: inner.height.min(1),
        ..inner
    };
    // No wrap: a footer wider than the popup is cut at the border.
    frame.render_widget(
        Paragraph::new(Span::styled(footer, muted_style)),
        footer_area,
    );
}
