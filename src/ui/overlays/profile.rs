//! Profile editor overlay.
//!
//! Edit your own Signal profile: given/family name, about line, and
//! about-emoji. Each field can be selected and entered for editing
//! (block-cursor visible while typing). A `[ Save ]` button after them
//! commits the changed fields (`handlers::profile`). With a backend that
//! can't change the profile (#999) it only shows the fields.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::super::{PROFILE_POPUP_WIDTH, centered_popup};
use crate::app::App;
use crate::handlers::profile::SAVE_INDEX;

/// What the borders and the label column leave for a value.
const VALUE_WIDTH: usize = PROFILE_POPUP_WIDTH as usize - 2 - 17;

pub(in crate::ui) fn draw_profile(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.theme;
    let labels = ["Given name", "Family name", "About", "About emoji"];

    let mut lines: Vec<Line> = Vec::new();

    for (i, label) in labels.iter().enumerate() {
        let is_selected = i == app.profile.index;
        let is_editing = is_selected && app.profile.editing;

        let label_style = if is_selected {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg_secondary)
        };

        // "(empty)" only when we know that it is (#917).
        let (text, is_placeholder) = match (app.profile.change(i), app.profile.known(i)) {
            (Some(""), _) => ("(will be cleared)", true),
            (Some(new), _) => (new, false),
            (None, Some("")) => ("(empty)", true),
            (None, Some(current)) => (current, false),
            (None, None) => ("(unchanged)", true),
        };
        let value = if is_editing {
            // Typing happens at the end, so that part must fit.
            let mut start = app.profile.edit_buffer.chars();
            while Span::raw(start.as_str()).width() >= VALUE_WIDTH {
                start.next();
            }
            format!("{}\u{2588}", start.as_str()) // block cursor
        } else {
            text.to_string()
        };

        let value_style = if is_editing || is_selected {
            Style::default().bg(theme.bg_selected).fg(theme.fg)
        } else if is_placeholder {
            Style::default().fg(theme.fg_muted)
        } else {
            Style::default().fg(theme.fg)
        };

        let row_style = if is_selected {
            Style::default().bg(theme.bg_selected)
        } else {
            Style::default()
        };

        lines.push(Line::from(vec![
            Span::styled(format!("  {:<14} ", label), label_style),
            Span::styled(value, value_style),
            // Pad remaining width with bg color for selected row
            Span::styled("", row_style),
        ]));
    }

    // Save button
    let saving = app.profile.save.is_some();
    let save_selected = app.profile.index == SAVE_INDEX;
    let save_style = if save_selected {
        Style::default()
            .bg(theme.bg_selected)
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.fg_secondary)
    };
    let unsaved = !saving && app.profile.has_changes();
    let save_label = if saving {
        "  [ Saving... ]"
    } else {
        "  [ Save ]"
    };
    let mut save_line = vec![Span::styled(save_label, save_style)];
    if unsaved {
        save_line.push(Span::styled(
            "  not saved yet",
            Style::default().fg(theme.warning),
        ));
    }
    if !app.profile.read_only {
        lines.push(Line::from(""));
        lines.push(Line::from(save_line));
    }

    // Footer
    lines.push(Line::from(""));
    let footer = if app.profile.read_only {
        "  Change it on your phone | Esc close"
    } else if app.profile.confirming_close {
        "  Save changes? Enter save | Esc discard"
    } else if app.profile.editing {
        "  Type to edit | Enter confirm | Esc cancel"
    } else if saving {
        "  Esc close"
    } else {
        "  j/k move | Enter edit | x clear | Esc close"
    };
    lines.push(Line::from(Span::styled(
        footer,
        Style::default().fg(theme.fg_muted),
    )));

    let pref_height = lines.len() as u16 + 2; // +2 for borders
    let (popup_area, block) = centered_popup(
        frame,
        area,
        PROFILE_POPUP_WIDTH,
        pref_height,
        if app.profile.read_only {
            " Your Profile "
        } else {
            " Edit Profile "
        },
        theme,
    );

    let popup = Paragraph::new(lines).block(block);
    frame.render_widget(popup, popup_area);
}
