//! Composer (input box) rendering.
//!
//! Draws the bordered text input pane at the bottom of the chat area:
//! mode-coloured border, optional `replying:` / `editing…` title,
//! optional attachment badge, the buffer text with horizontal +
//! vertical scrolling tied to the cursor position, and the placeholder
//! shown when both buffer and badge are empty. Sets the terminal
//! cursor position only in Insert mode and writes
//! `app.mouse.input_prefix_len` so click-to-position routing knows
//! where the prefix ends and the editable text begins.

use std::path::Path;

use ratatui::{
    Frame,
    buffer::CellWidth,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Paragraph},
};
use unicode_segmentation::UnicodeSegmentation;

use super::truncate;
use crate::app::{App, InputMode};

/// Topmost buffer line to render so that `cursor_line` stays visible in a
/// composer with `visible_lines` interior rows.
///
/// Guards the degenerate case behind #699. When the composer has no interior
/// rows at all -- a terminal reporting 0x0, as a pty opened without a size
/// does -- `visible_lines` is 0, so the old `cursor_line >= visible_lines`
/// test was trivially true for `usize` and the scroll came out as
/// `cursor_line + 1`. The caller's `cursor_line - scroll` then underflowed and
/// panicked, unwinding past the raw-mode restore and stranding the terminal.
///
/// Saturating arithmetic keeps the result `<= cursor_line` for every input
/// while staying identical to the old formula at every usable size.
fn vertical_scroll_for(cursor_line: usize, visible_lines: usize) -> usize {
    cursor_line.saturating_sub(visible_lines.saturating_sub(1))
}

/// How many cells `cluster` (one drawn character, maybe several `char`s, such
/// as ❤️ or 👍🏽) takes. Measured by ratatui, which counts half-width katakana
/// marks (ｶﾞ) differently from `unicode-width` and skips control characters.
fn cluster_cols(cluster: &str) -> usize {
    if cluster.contains(char::is_control) {
        0
    } else {
        cluster.cell_width().into()
    }
}

fn span_cols(text: &str) -> usize {
    text.graphemes(true).map(cluster_cols).sum()
}

struct ComposerLayout {
    /// Byte range of each row that holds text or an explicit blank line.
    rows: Vec<(usize, usize)>,
    cursor_row: usize,
    cursor_col: usize,
}

impl ComposerLayout {
    fn display_rows(&self) -> usize {
        self.rows.len().max(self.cursor_row + 1)
    }
}

/// Soft-wrap `buffer` to `text_width` display columns, moving a word that does
/// not fit to the next row. Only a plain space separates words; a word longer
/// than a row is split between characters.
///
/// Spaces stay at the end of their row and take a cell each, so every byte has
/// somewhere for the cursor to go: a word followed by a space that would cross
/// the edge moves down with it. A full row puts the cursor on the next row so
/// it stays inside the box.
fn layout_composer(buffer: &str, cursor: usize, text_width: usize) -> ComposerLayout {
    let cursor = cursor.min(buffer.len());
    let mut rows: Vec<(usize, usize)> = Vec::new();
    let mut row_start = 0usize;
    let mut col = 0usize;
    // Where the last word of this row starts, if a space comes before it.
    let mut word_start = None;
    let mut after_space = false;

    for (idx, cluster) in buffer.grapheme_indices(true) {
        if cluster.ends_with('\n') {
            rows.push((row_start, idx));
            row_start = idx + cluster.len();
            col = 0;
            word_start = None;
            after_space = false;
            continue;
        }
        let is_space = cluster == " ";
        if after_space && !is_space {
            word_start = Some(idx);
        }
        let cols = cluster_cols(cluster);
        if text_width > 0 && col > 0 && col + cols > text_width {
            // A run of spaces breaks where it is, leaving the word before it.
            if let Some(start) = word_start.take().filter(|_| !(is_space && after_space)) {
                rows.push((row_start, start));
                row_start = start;
                col = span_cols(&buffer[start..idx]);
            }
            if col > 0 && col + cols > text_width {
                rows.push((row_start, idx));
                row_start = idx;
                col = 0;
            }
        }
        col += cols;
        after_space = is_space;
    }
    rows.push((row_start, buffer.len()));

    let mut cursor_row = rows
        .iter()
        .rposition(|&(start, _)| start <= cursor)
        .unwrap_or(0);
    let (start, end) = rows[cursor_row];
    // Between the `char`s of one cluster, the cursor is on the cluster.
    let mut cursor_col = buffer[start..end]
        .grapheme_indices(true)
        .take_while(|(idx, cluster)| start + idx + cluster.len() <= cursor)
        .map(|(_, cluster)| cluster_cols(cluster))
        .sum();
    if text_width > 0 && cursor_col >= text_width {
        if cursor == buffer.len() {
            cursor_row += 1;
            cursor_col = 0;
        } else {
            // The newline ending a full row: stay off the border.
            cursor_col = text_width - 1;
        }
    }

    ComposerLayout {
        rows,
        cursor_row,
        cursor_col,
    }
}

fn attachment_badge(path: &Path) -> String {
    let fname = path
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let type_hint = match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" => "image",
        "mp4" | "mov" | "avi" | "mkv" | "webm" => "video",
        "mp3" | "ogg" | "flac" | "wav" | "m4a" | "aac" => "audio",
        "pdf" | "doc" | "docx" | "txt" | "md" => "doc",
        _ => "file",
    };
    format!("[{type_hint}: {fname}] ")
}

pub(crate) fn composer_prefix_cols(app: &App) -> usize {
    let badge = app
        .pending_attachment
        .as_ref()
        .map(|path| attachment_badge(path).cell_width().into())
        .unwrap_or(0);
    2 + badge
}

pub(crate) fn composer_text_cols(area_width: u16, prefix_cols: usize) -> usize {
    (area_width as usize)
        .saturating_sub(2)
        .saturating_sub(prefix_cols)
}

/// Outer height of the composer, including its border, so wrapped rows fit.
pub(crate) fn composer_outer_height(app: &App, area_width: u16, max_height: u16) -> u16 {
    let prefix = composer_prefix_cols(app);
    let text_width = composer_text_cols(area_width, prefix);
    let rows = layout_composer(&app.input.buffer, app.input.cursor, text_width).display_rows();
    let height = u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2);
    height.clamp(3, max_height.max(3))
}

/// Byte offset for a click at terminal `(col, row)` inside the composer.
pub(crate) fn cursor_byte_for_click(
    buffer: &str,
    cursor: usize,
    area: Rect,
    prefix_cols: usize,
    col: u16,
    row: u16,
) -> usize {
    let text_width = composer_text_cols(area.width, prefix_cols);
    let layout = layout_composer(buffer, cursor, text_width);
    let visible = area.height.saturating_sub(2) as usize;
    let scroll = vertical_scroll_for(layout.cursor_row, visible);
    let inner_top = area.y.saturating_add(1);
    let clicked_row = (row.saturating_sub(inner_top) as usize).saturating_add(scroll);
    let content_start = area.x.saturating_add(1).saturating_add(prefix_cols as u16);
    let target_col = if col >= content_start {
        (col - content_start) as usize
    } else {
        0
    };
    byte_at_visual(buffer, text_width, clicked_row, target_col)
}

fn byte_at_visual(buffer: &str, text_width: usize, visual_row: usize, visual_col: usize) -> usize {
    let layout = layout_composer(buffer, buffer.len(), text_width);
    let Some(&(start, end)) = layout.rows.get(visual_row) else {
        return buffer.len();
    };
    let mut col = 0usize;
    for (idx, cluster) in buffer[start..end].grapheme_indices(true) {
        let cols = cluster_cols(cluster);
        if col >= visual_col || (cols > 0 && col + cols > visual_col) {
            return start + idx;
        }
        col += cols;
    }
    // Past the end of a row broken after a space, `end` belongs to the next
    // row, so stop on the space.
    if end < buffer.len() && buffer[start..end].ends_with(' ') && !buffer[end..].starts_with('\n') {
        return end - 1;
    }
    end
}

pub(super) fn draw_input(frame: &mut Frame, app: &mut App, area: Rect) {
    let theme = &app.theme;
    let border_color = match app.mode {
        InputMode::Insert => theme.input_insert,
        InputMode::Normal => theme.input_normal,
    };

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color));

    // Show reply/edit indicator as block title
    if let Some((_, ref snippet, _)) = app.reply_target {
        let label = format!(" replying: {}… ", truncate(snippet, 30));
        block = block.title(Line::from(Span::styled(
            label,
            Style::default()
                .fg(theme.fg_muted)
                .add_modifier(Modifier::ITALIC),
        )));
    } else if app.editing_message.is_some() {
        block = block.title(Line::from(Span::styled(
            " editing… ",
            Style::default()
                .fg(theme.accent_secondary)
                .add_modifier(Modifier::ITALIC),
        )));
    } else if let Some(ref preview) = app.media.pending_preview {
        // A fetched /preview waiting to attach to the next message (#267).
        let label = format!(
            " preview: {} ",
            truncate(preview.title.as_deref().unwrap_or(&preview.url), 30)
        );
        block = block.title(Line::from(Span::styled(
            label,
            Style::default()
                .fg(theme.fg_muted)
                .add_modifier(Modifier::ITALIC),
        )));
    }

    let badge = app
        .pending_attachment
        .as_ref()
        .map(|path| attachment_badge(path));
    let prefix = "> ";
    let prefix_len = composer_prefix_cols(app);
    app.mouse.input_prefix_len = prefix_len as u16;
    let text_width = composer_text_cols(area.width, prefix_len);

    if app.input.buffer.is_empty() && badge.is_none() {
        // With no conversation open there is nowhere to send a message, so the
        // hint points at slash commands (the only thing typing does here).
        let no_conversation = app.active_conversation.is_none();
        let placeholder = match app.mode {
            InputMode::Normal => "  Press i to type, / for commands",
            InputMode::Insert if no_conversation => "  Type / for commands...",
            InputMode::Insert => "  Type a message...",
        };
        let input = Paragraph::new(Span::styled(
            placeholder,
            Style::default().fg(theme.fg_muted),
        ))
        .block(block);
        frame.render_widget(input, area);
    } else {
        let layout = layout_composer(&app.input.buffer, app.input.cursor, text_width);
        let visible_lines = area.height.saturating_sub(2) as usize;
        let vertical_scroll = vertical_scroll_for(layout.cursor_row, visible_lines);

        let mut text_lines: Vec<Line> = Vec::new();
        for (i, &(start, end)) in layout.rows.iter().enumerate() {
            let mut spans: Vec<Span> = Vec::new();
            if i == 0 {
                if let Some(ref badge_text) = badge {
                    spans.push(Span::styled(
                        badge_text.clone(),
                        Style::default()
                            .fg(theme.mention)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                spans.push(Span::styled(prefix, Style::default().fg(theme.fg)));
            } else {
                spans.push(Span::styled(
                    " ".repeat(prefix_len),
                    Style::default().fg(theme.fg),
                ));
            }
            spans.push(Span::styled(
                &app.input.buffer[start..end],
                Style::default().fg(theme.fg),
            ));
            text_lines.push(Line::from(spans));
        }
        if layout.cursor_row >= layout.rows.len() {
            text_lines.push(Line::from(Span::styled(
                " ".repeat(prefix_len),
                Style::default().fg(theme.fg),
            )));
        }

        let input = Paragraph::new(Text::from(text_lines))
            .block(block)
            .scroll((vertical_scroll as u16, 0));
        frame.render_widget(input, area);
    }

    // Place cursor (only visible in Insert mode)
    if app.mode == InputMode::Insert {
        let layout = layout_composer(&app.input.buffer, app.input.cursor, text_width);
        let visible_lines = area.height.saturating_sub(2) as usize;
        let vertical_scroll = vertical_scroll_for(layout.cursor_row, visible_lines);
        // A composer with no interior has nowhere to put a cursor, and
        // placing one outside `area` would be meaningless (#699).
        if visible_lines > 0 && text_width > 0 && layout.cursor_row >= vertical_scroll {
            let cursor_x = area.x + 1 + prefix_len as u16 + layout.cursor_col as u16;
            let cursor_y = area.y + 1 + (layout.cursor_row - vertical_scroll) as u16;
            frame.set_cursor_position((cursor_x, cursor_y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[test]
    fn short_line_stays_on_one_row() {
        let layout = layout_composer("hello", 5, 20);
        assert_eq!(layout.rows, vec![(0, 5)]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (0, 5));
        assert_eq!(layout.display_rows(), 1);
    }

    #[test]
    fn long_line_wraps_onto_a_second_row() {
        let layout = layout_composer("hello!", 6, 5);
        assert_eq!(layout.rows, vec![(0, 5), (5, 6)]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 1));
        assert_eq!(layout.display_rows(), 2);
    }

    #[test]
    fn full_row_drops_the_cursor_to_the_next_line() {
        let layout = layout_composer("hello", 5, 5);
        assert_eq!(layout.rows, vec![(0, 5)]);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 0));
        assert_eq!(layout.display_rows(), 2);
    }

    #[test]
    fn wide_emoji_wraps_before_it_crosses_the_edge() {
        let text = "abcd🔥";
        let layout = layout_composer(text, text.len(), 5);
        let split = "abcd".len();
        assert_eq!(layout.rows, vec![(0, split), (split, text.len())]);
        assert_eq!(layout.cursor_row, 1);
    }

    #[test]
    fn newline_still_breaks_and_does_not_double_wrap() {
        let layout = layout_composer("hello\nworld", 6, 5);
        assert_eq!(layout.rows.len(), 2);
        assert_eq!(&"hello\nworld"[layout.rows[0].0..layout.rows[0].1], "hello");
        assert_eq!(&"hello\nworld"[layout.rows[1].0..layout.rows[1].1], "world");
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 0));
    }

    #[test]
    fn click_on_the_wrapped_row_lands_on_that_byte() {
        let buffer = "hello world";
        let area = Rect::new(10, 20, 9, 4); // inner width 7, prefix 2 -> text width 5
        let byte = cursor_byte_for_click(buffer, 0, area, 2, 13, 22);
        // row 22 is the second inner row; column 13 is the first text cell (" ").
        assert_eq!(byte, 5);
    }

    #[test]
    fn click_roundtrips_a_cursor_in_the_middle() {
        let buffer = "hello world";
        let area = Rect::new(0, 0, 40, 3);
        let byte = cursor_byte_for_click(buffer, 0, area, 2, 8, 1);
        // content starts at x = 1 + 2 = 3, click col 8 -> text col 5.
        assert_eq!(byte, 5);
    }

    #[test]
    fn a_click_never_lands_inside_an_emoji() {
        let buffer = "a👍🏽b";
        let area = Rect::new(0, 0, 40, 3);
        // Text starts at x = 3: `a`, two cells of thumb, `b`.
        let clicked = |x| cursor_byte_for_click(buffer, 0, area, 2, x, 1);
        let b = buffer.len() - 1;
        assert_eq!([3, 4, 5, 6, 7].map(clicked), [0, 1, 1, b, b + 1]);
    }

    fn row_texts(buffer: &str, text_width: usize) -> Vec<&str> {
        layout_composer(buffer, 0, text_width)
            .rows
            .iter()
            .map(|&(start, end)| &buffer[start..end])
            .collect()
    }

    #[rstest]
    #[case::issue_1037("hola como estas", 13, &["hola como ", "estas"])]
    #[case::word_ends_at_the_edge("hola como", 9, &["hola como"])]
    #[case::space_after_it("hola como estas", 9, &["hola ", "como ", "estas"])]
    #[case::long_word("ab cdefghijkl", 5, &["ab ", "cdefg", "hijkl"])]
    #[case::multiple_spaces("abc    de", 5, &["abc  ", "  de"])]
    #[case::spaces_after_a_later_word("a bc  d", 5, &["a bc ", " d"])]
    #[case::only_spaces("       ", 3, &["   ", "   ", " "])]
    #[case::leading_spaces("  abcd", 5, &["  ", "abcd"])]
    #[case::emoji("hi 👍🏽👍🏽", 5, &["hi ", "👍🏽👍🏽"])]
    #[case::wide_word_after_a_move("a bbbb🔥", 5, &["a ", "bbbb", "🔥"])]
    #[case::non_breaking_space("ab c\u{a0}de", 5, &["ab ", "c\u{a0}de"])]
    #[case::newline("ab cd\nef gh", 4, &["ab ", "cd", "ef ", "gh"])]
    fn rows_break_between_words(
        #[case] buffer: &str,
        #[case] text_width: usize,
        #[case] rows: &[&str],
    ) {
        assert_eq!(row_texts(buffer, text_width), rows);
    }

    #[test]
    fn the_cursor_moves_down_with_its_word() {
        // Before the `s` of "estas", already typed past the edge.
        let layout = layout_composer("hola como est", 12, 12);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 2));
        let layout = layout_composer("hola como estas", 10, 13);
        assert_eq!((layout.cursor_row, layout.cursor_col), (1, 0));
    }

    #[rstest]
    #[case("hola como estas y  tu     que tal")]
    #[case("abcdefghijkl mn\nopqrs tu\n\n  v")]
    #[case("hi 👍🏽 日本語 ❤️ ok 🇯🇴🇯🇴🇯🇴")]
    fn every_position_is_in_the_box_and_clickable(#[case] buffer: &str) {
        for width in 4..12u16 {
            let area = Rect::new(0, 0, width + 4, 60);
            let boundaries = buffer
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([buffer.len()]);
            for cursor in boundaries {
                let layout = layout_composer(buffer, cursor, width.into());
                assert!(layout.cursor_col < usize::from(width));
                // A newline after a full row has no cell of its own.
                let (start, end) = layout.rows[layout.cursor_row.min(layout.rows.len() - 1)];
                if buffer[cursor..].starts_with('\n')
                    && span_cols(&buffer[start..end]) >= width.into()
                {
                    continue;
                }
                let x = 3 + layout.cursor_col as u16;
                let y = 1 + layout.cursor_row as u16;
                let clicked = cursor_byte_for_click(buffer, 0, area, 2, x, y);
                assert_eq!(clicked, cursor, "width {width}");
            }
        }
    }

    #[test]
    fn a_click_past_a_wrapped_word_stays_on_that_row() {
        let buffer = "hola como estas";
        let area = Rect::new(0, 0, 17, 4); // text width 13
        assert_eq!(cursor_byte_for_click(buffer, 0, area, 2, 15, 1), 9);
        assert_eq!(cursor_byte_for_click(buffer, 0, area, 2, 3, 2), 10);
    }

    #[test]
    fn the_badge_narrows_the_first_row_and_indents_the_rest() {
        let db = crate::db::Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, Path::new(""));
        app.pending_attachment = Some("a.png".into());
        app.input.buffer = "hola como estas".to_string();
        app.input.cursor = app.input.buffer.len();
        let area = Rect::new(0, 0, 32, 4);
        let prefix = composer_prefix_cols(&app);
        assert_eq!(composer_outer_height(&app, area.width, 6), 4);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(32, 4)).unwrap();
        terminal
            .draw(|frame| draw_input(frame, &mut app, area))
            .unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        assert_eq!((cursor.x, cursor.y), (1 + prefix as u16 + 5, 2));
        let screen = terminal.backend().buffer();
        assert_eq!(screen[(1 + prefix as u16, 2)].symbol(), "e");
    }

    /// What is drawn for `text` with the cursor after it: the cursor's cell,
    /// and the cell after the last drawn one, both from the text's start.
    fn drawn(text: &str) -> ((u16, u16), (u16, u16)) {
        let db = crate::db::Database::open_in_memory().unwrap();
        let mut app = App::new("+10000000000".to_string(), db, Path::new(""));
        app.input.buffer = text.to_string();
        app.input.cursor = text.len();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(14, 8)).unwrap();
        terminal
            .draw(|frame| draw_input(frame, &mut app, Rect::new(0, 0, 14, 8)))
            .unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        let buffer = terminal.backend().buffer();
        let mut end = (0, 0);
        for y in 1..7 {
            for x in 3..13 {
                let symbol = buffer[(x, y)].symbol();
                if symbol != " " {
                    end = (x - 3 + Span::raw(symbol).width() as u16, y - 1);
                }
            }
        }
        ((cursor.x - 3, cursor.y - 1), end)
    }

    /// The box is 10 cells wide inside.
    #[rstest]
    #[case::plain("hello", (5, 0))]
    #[case::wrapped("hello world", (5, 1))]
    #[case::word_at_the_edge("abcd efghi j", (7, 1))]
    #[case::long_word("abcdefghijkl", (2, 1))]
    #[case::full_row("0123456789", (0, 1))]
    #[case::wide("ab🔥", (4, 0))]
    #[case::cjk("日本語", (6, 0))]
    #[case::half_width_katakana("ｶﾞﾊﾟb", (5, 0))]
    #[case::variation_selector("ab❤️", (4, 0))]
    #[case::family("ab👨‍👩‍👧", (4, 0))]
    #[case::flag("ab🇯🇴", (4, 0))]
    #[case::skin_tone("ab👍🏽", (4, 0))]
    #[case::accent("abe\u{301}", (3, 0))]
    #[case::tab("a\tb", (2, 0))]
    #[case::heart_at_the_edge("012345678❤️", (2, 1))]
    fn the_cursor_is_right_after_the_drawn_text(#[case] text: &str, #[case] at: (u16, u16)) {
        let (cursor, end) = drawn(text);
        assert_eq!(cursor, at);
        if at != (0, 1) {
            assert_eq!(end, cursor, "drawn up to the cursor");
        }
    }

    /// The old formula, kept here as the reference the fix must match at every
    /// size where it was actually correct.
    fn legacy(cursor_line: usize, visible_lines: usize) -> usize {
        if cursor_line >= visible_lines {
            cursor_line - visible_lines + 1
        } else {
            0
        }
    }

    #[rstest]
    #[case(0, 1)]
    #[case(5, 1)]
    #[case(0, 3)]
    #[case(2, 3)]
    #[case(3, 3)]
    #[case(9, 3)]
    #[case(0, 40)]
    #[case(39, 40)]
    #[case(40, 40)]
    #[case(200, 40)]
    fn matches_the_legacy_formula_at_every_usable_size(
        #[case] cursor_line: usize,
        #[case] visible_lines: usize,
    ) {
        assert_eq!(
            vertical_scroll_for(cursor_line, visible_lines),
            legacy(cursor_line, visible_lines),
        );
    }

    /// #699: the caller computes `cursor_line - scroll`, so the scroll must
    /// never exceed `cursor_line` -- at any size, including none at all.
    #[rstest]
    #[case(0, 0)]
    #[case(1, 0)]
    #[case(7, 0)]
    #[case(usize::MAX, 0)]
    #[case(usize::MAX, 1)]
    #[case(usize::MAX, usize::MAX)]
    fn never_exceeds_cursor_line(#[case] cursor_line: usize, #[case] visible_lines: usize) {
        let scroll = vertical_scroll_for(cursor_line, visible_lines);
        assert!(
            scroll <= cursor_line,
            "scroll {scroll} > cursor_line {cursor_line}"
        );
        // The subtraction the caller performs must not underflow.
        let _ = cursor_line - scroll;
    }

    /// Pins *why* the fix was needed: with no interior rows the legacy formula
    /// overshot to `cursor_line + 1`, which is what made the caller underflow.
    /// (Kept off `usize::MAX`, where the legacy `+ 1` overflows outright --
    /// the same defect, one step further along.)
    #[rstest]
    #[case(0)]
    #[case(1)]
    #[case(7)]
    fn legacy_overshot_when_there_were_no_visible_rows(#[case] cursor_line: usize) {
        assert_eq!(legacy(cursor_line, 0), cursor_line + 1);
        assert!(vertical_scroll_for(cursor_line, 0) <= cursor_line);
    }
}
