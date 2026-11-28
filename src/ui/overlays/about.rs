//! About overlay: version, author, license, repo link, and the manual
//! "Check for updates" result (#753).

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::super::{ABOUT_POPUP_WIDTH, centered_popup};
use crate::app::App;
use crate::update_check::{CHECKING_MESSAGE, UpgradeHint};

/// Wider popup once an update check is showing: release URLs, paths and the
/// install.sh one-liner (89 chars) don't fit in 50 columns. Clamped to the
/// terminal; anything still too long wraps.
const ABOUT_UPDATE_POPUP_WIDTH: u16 = 96;

/// Greedy word wrap to `width` columns: `first` prefixes the first line,
/// `cont` the rest. Words longer than a line (URLs, paths) are hard-split.
fn wrap(text: &str, first: &str, cont: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = first.to_string();
    let mut line_len = first.chars().count();
    let mut line_has_word = false;
    let cont_len = cont.chars().count();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        loop {
            let sep = usize::from(line_has_word);
            if line_len + sep + word.len() <= width {
                if line_has_word {
                    line.push(' ');
                }
                line.extend(word.iter());
                line_len += sep + word.len();
                line_has_word = true;
                break;
            }
            if line_has_word {
                lines.push(std::mem::replace(&mut line, cont.to_string()));
                line_len = cont_len;
                line_has_word = false;
                continue;
            }
            // Word alone is too long for an empty line: split it.
            let room = width.saturating_sub(line_len).max(1);
            let rest = word.split_off(room.min(word.len()));
            line.extend(word.iter());
            lines.push(std::mem::replace(&mut line, cont.to_string()));
            line_len = cont_len;
            word = rest;
            if word.is_empty() {
                break;
            }
        }
    }
    if line_has_word || lines.is_empty() {
        lines.push(line);
    }
    lines
}

pub(in crate::ui) fn draw_about(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.theme;
    let version = env!("CARGO_PKG_VERSION");
    let update = &app.media.update_check;
    let showing_update = update.enabled && (update.is_checking() || update.result.is_some());

    let pref_width = if showing_update {
        ABOUT_UPDATE_POPUP_WIDTH
    } else {
        ABOUT_POPUP_WIDTH
    };
    // Mirror centered_popup's clamp so wrapping matches the drawn width.
    let inner_width = pref_width
        .min(area.width.saturating_sub(4))
        .saturating_sub(2) as usize;

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  siggy v{version}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  A terminal Signal messenger client",
            Style::default().fg(theme.fg),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Created by John Sideserf",
            Style::default().fg(theme.fg_secondary),
        )),
        Line::from(Span::styled(
            "  License: AGPL-3.0",
            Style::default().fg(theme.fg_secondary),
        )),
        Line::from(Span::styled(
            "  github.com/johnsideserf/siggy",
            Style::default().fg(theme.link),
        )),
    ];

    let mut push = |text: &str, label: &str, style: Style| {
        let first = format!("  {label}");
        for l in wrap(text, &first, "    ", inner_width) {
            lines.push(Line::from(Span::styled(l, style)));
        }
    };

    if showing_update {
        push("", "", Style::default());
        if update.is_checking() {
            push(CHECKING_MESSAGE, "", Style::default().fg(theme.fg_muted));
        } else {
            match &update.result {
                Some(Ok(report)) => {
                    let headline_style = if report.update_available() {
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.success)
                    };
                    push(&report.headline(), "", headline_style);
                    push(
                        &report.release_url,
                        "Release: ",
                        Style::default().fg(theme.link),
                    );
                    push(
                        &report.detection_line,
                        "",
                        Style::default().fg(theme.fg_secondary),
                    );
                    // Command on its own line so it copies/reads as one piece.
                    push("Upgrade:", "", Style::default().fg(theme.fg_secondary));
                    push(
                        report.upgrade_hint().text(),
                        "  ",
                        Style::default().fg(theme.fg),
                    );
                }
                Some(Err(e)) => push(e, "", Style::default().fg(theme.error)),
                None => {}
            }
        }
    }

    let hint = if !update.enabled {
        "Press any key to close".to_string()
    } else {
        let copy = match &update.result {
            Some(Ok(report)) => match report.upgrade_hint() {
                UpgradeHint::Command(_) => "  c: copy command",
                UpgradeHint::Note(_) => "  c: copy link",
            },
            _ => "",
        };
        let check = if update.result.is_some() {
            "u: check again"
        } else {
            "u: check for updates"
        };
        format!("{check}{copy}  any other key: close")
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("  {hint}"),
        Style::default().fg(theme.fg_muted),
    )));

    let pref_height = lines.len() as u16 + 2; // +2 for borders
    let (popup_area, block) =
        centered_popup(frame, area, pref_width, pref_height, " About ", theme);

    let popup = Paragraph::new(lines).block(block);
    frame.render_widget(popup, popup_area);
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn wrap_breaks_on_words_and_splits_long_tokens() {
        assert_eq!(wrap("a b c", "  ", "    ", 20), vec!["  a b c"]);
        assert_eq!(
            wrap("alpha beta gamma", "  ", "    ", 12),
            vec!["  alpha beta", "    gamma"]
        );
        let lines = wrap("x https://example.com/very/long/path", "  ", "    ", 16);
        assert!(lines.iter().all(|l| l.chars().count() <= 16), "{lines:?}");
        assert_eq!(
            lines.concat().replace(' ', ""),
            "xhttps://example.com/very/long/path"
        );
        assert_eq!(wrap("", "  ", "    ", 10), vec!["  "]);
    }
}
