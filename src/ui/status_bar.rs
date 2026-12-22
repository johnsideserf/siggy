//! Status bar rendering: mode, connection, conversation, scroll position.
//!
//! Renders the bottom status line with the input-mode indicator
//! (`[NORMAL]` / `[INSERT]`), connection dot and label, current
//! conversation name with `#` prefix for groups, conversation count,
//! and a scroll-position indicator (`↑N` plus focused-message
//! timestamp) when scrolled up. The sync progress banner short-circuits
//! the normal layout. The `[+]` glyph signals an auto-hidden sidebar.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::app::{App, InputMode};
use crate::domain::EngineStart;

pub(super) fn draw_status_bar(frame: &mut Frame, app: &App, area: Rect, sidebar_auto_hidden: bool) {
    let theme = &app.theme;

    // Sync progress indicator (overrides normal status bar, except when the
    // engine is down or not up again yet, #918)
    let stopped = app.connection_error.is_some() || app.pending.engine_start.is_some();
    if app.sync.active && app.sync.message_count > 0 && !stopped {
        let bar = Line::from(vec![
            Span::styled(
                " Syncing... ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("({} messages received)", app.sync.message_count),
                Style::default().fg(theme.statusbar_fg),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(bar).style(Style::default().bg(theme.statusbar_bg)),
            area,
        );
        return;
    }

    let mut segments: Vec<Span> = Vec::new();

    // Mode indicator
    match app.mode {
        InputMode::Normal => {
            let label = if let Some(pk) = app.pending_normal_key {
                format!(" [NORMAL] {pk}")
            } else {
                " [NORMAL] ".to_string()
            };
            segments.push(Span::styled(
                label,
                Style::default()
                    .fg(theme.accent_secondary)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        InputMode::Insert => {
            segments.push(Span::styled(
                " [INSERT] ",
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    segments.push(Span::styled("│ ", Style::default().fg(theme.fg_muted)));

    // Transient notice (#643 Tier-3 finding): status_message stopped
    // rendering when this bar became composed segments (b1a120a), making
    // every capability/error copy write-only. Ambient lines (the
    // AMBIENT_STATUS_PREFIX family update_status writes) stay hidden -
    // the bar already renders that content via its own segments; anything
    // else is a notice.
    let notice = Some(app.status_message.as_str())
        .filter(|s| !s.is_empty() && !s.starts_with(crate::app::AMBIENT_STATUS_PREFIX));

    // Connection status dot
    if let Some(ref err) = app.connection_error {
        segments.push(Span::styled(" ● error: ", Style::default().fg(theme.error)));
        // The notice after it says what happens next or what to do, so a
        // long reason makes room for it (#918).
        let notice_width = notice.map_or(0, |n| n.chars().count() + 3);
        let used: usize = segments.iter().map(Span::width).sum();
        let room = usize::from(area.width).saturating_sub(used + notice_width);
        segments.push(Span::styled(
            super::truncate(err, room.clamp(10, 60)),
            Style::default().fg(theme.error),
        ));
    } else if app.connected || app.pending.engine_start.is_some() {
        // Started but not answered yet is not an error, and not a connection
        // either (#918).
        let (color, label) = match app.pending.engine_start {
            Some(EngineStart::First) => (theme.warning, "connecting".to_string()),
            Some(EngineStart::Retry { attempt, max }) => {
                (theme.warning, format!("reconnecting ({attempt}/{max})"))
            }
            Some(EngineStart::SlowRetry) => (theme.warning, "reconnecting".to_string()),
            None => (theme.success, "connected".to_string()),
        };
        segments.push(Span::styled(" ● ", Style::default().fg(color)));
        segments.push(Span::styled(label, Style::default().fg(theme.statusbar_fg)));
        if app.incognito {
            segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
            segments.push(Span::styled(
                "incognito",
                Style::default()
                    .fg(theme.mention)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    } else {
        segments.push(Span::styled(" ● ", Style::default().fg(theme.error)));
        segments.push(Span::styled(
            "disconnected",
            Style::default().fg(theme.statusbar_fg),
        ));
    }

    if let Some(notice) = notice {
        segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
        segments.push(Span::styled(
            notice,
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }

    // Pipe separator
    segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));

    // Current conversation
    if let Some(ref id) = app.active_conversation {
        if let Some(conv) = app.store.conversations.get(id) {
            let prefix = if conv.is_group { "#" } else { "" };
            segments.push(Span::styled(
                format!("{}{}", prefix, conv.name),
                Style::default().fg(theme.accent),
            ));
        }
    } else {
        segments.push(Span::styled(
            "no conversation",
            Style::default().fg(theme.fg_muted),
        ));
    }

    // Pipe separator + conversation count
    if !app.store.conversation_order.is_empty() {
        segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
        segments.push(Span::styled(
            format!("{} chats", app.store.conversation_order.len()),
            Style::default().fg(theme.fg_secondary),
        ));
    }

    // Scroll offset indicator + focused message timestamp
    if app.scroll.offset > 0 {
        segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
        segments.push(Span::styled(
            format!("↑{}", app.scroll.offset),
            Style::default().fg(theme.warning),
        ));
        if let Some(ref ts) = app.scroll.focused_time {
            let local = ts.with_timezone(&chrono::Local);
            segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
            segments.push(Span::styled(
                local.format("%a %b %d, %Y %I:%M:%S %p").to_string(),
                Style::default().fg(theme.statusbar_fg),
            ));
        }
    }

    // Auto-hidden sidebar indicator
    if sidebar_auto_hidden && app.sidebar_visible {
        segments.push(Span::styled(" │ ", Style::default().fg(theme.fg_muted)));
        segments.push(Span::styled("[+]", Style::default().fg(theme.fg_muted)));
    }

    // Pad the rest with background
    let status = Paragraph::new(Line::from(segments)).style(
        Style::default()
            .fg(theme.statusbar_fg)
            .bg(theme.statusbar_bg),
    );
    frame.render_widget(status, area);
}
