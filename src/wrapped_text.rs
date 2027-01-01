//! Word-wrapped text that stays inside its area.
//!
//! [`WrappedText`] stands in for ratatui's `Paragraph` with
//! `Wrap { trim: false }`, and [`line_count`] for its `line_count`. Use them
//! for all text that wraps. The wrapper of ratatui 0.30.2 (ratatui-widgets
//! 0.3.2) miscounts some mixes of wide and zero-width characters: a row can
//! come out wider than the area, and is then drawn over what is beside it.
//!
//! [`WordWrapper`] is the fixed `WordWrapper` from ratatui's main branch,
//! commit 6db589aae4b03d43382bbebc1c85b706ca4a25a6 (`ratatui-widgets/src/
//! reflow.rs`), without the parts for `trim: true`. Drawing follows
//! `paragraph.rs` there, and in addition never leaves the area, whatever the
//! wrapper returns. Once a ratatui release has that fix, this module can go
//! and `Paragraph` come back. The tests are worth keeping.
//!
//! The ported code is under ratatui's licence:
//!
//! The MIT License (MIT)
//!
//! Copyright (c) 2016-2022 Florian Dehau
//! Copyright (c) 2023-2026 The Ratatui Developers
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions:
//!
//! The above copyright notice and this permission notice shall be included in all
//! copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
//! FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
//! AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//! LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
//! OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
//! SOFTWARE.

use std::collections::VecDeque;
use std::mem;

use ratatui::{
    buffer::{Buffer, CellWidth},
    layout::{Alignment, Rect},
    style::Style,
    text::{Line, StyledGrapheme, Text},
    widgets::Widget,
};

/// Text wrapped between words to the width of its area. Indentation is kept.
pub struct WrappedText<'a> {
    text: Text<'a>,
    scroll: usize,
}

impl<'a> WrappedText<'a> {
    pub fn new(text: impl Into<Text<'a>>) -> Self {
        Self {
            text: text.into(),
            scroll: 0,
        }
    }

    /// Leave out this many rows at the top, counted after wrapping.
    pub fn scroll(mut self, rows: usize) -> Self {
        self.scroll = rows;
        self
    }
}

impl Widget for WrappedText<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        let mut skip = self.scroll;
        let mut screen_rows = area.rows();
        let mut wrapper = WordWrapper::new(area.width);
        for line in &self.text.lines {
            let alignment = line.alignment.or(self.text.alignment).unwrap_or_default();
            wrapper.wrap(line.styled_graphemes(self.text.style));
            for row in wrapper.rows.drain(..) {
                if skip > 0 {
                    skip -= 1;
                } else if let Some(row_area) = screen_rows.next() {
                    draw_row(&row, alignment, row_area, buf);
                } else {
                    return;
                }
            }
        }
    }
}

/// How many rows [`WrappedText`] takes to draw `line` at `width`.
pub fn line_count(line: &Line<'_>, width: u16) -> usize {
    let mut wrapper = WordWrapper::new(width);
    wrapper.wrap(line.styled_graphemes(Style::default()));
    wrapper.rows.len()
}

/// Draws one wrapped row, and nothing outside `area`.
fn draw_row(row: &[StyledGrapheme<'_>], alignment: Alignment, area: Rect, buf: &mut Buffer) {
    let row_width = row_width(row);
    let indent = match alignment {
        Alignment::Left => 0,
        Alignment::Center => (area.width / 2).saturating_sub(row_width / 2),
        Alignment::Right => area.width.saturating_sub(row_width),
    };
    let mut x = area.x + indent;
    for StyledGrapheme { symbol, style } in row {
        let width = symbol.cell_width();
        if width == 0 {
            continue;
        }
        if width > area.right() - x {
            break;
        }
        buf[(x, area.y)].set_symbol(symbol).set_style(*style);
        x += width;
    }
}

fn row_width(row: &[StyledGrapheme<'_>]) -> u16 {
    row.iter()
        .map(|grapheme| grapheme.symbol.cell_width())
        .fold(0, u16::saturating_add)
}

/// Whether `widths` together are more than `max_width`.
fn overflows(max_width: u16, widths: &[u16]) -> bool {
    let mut remaining = max_width;
    for &width in widths {
        let Some(left) = remaining.checked_sub(width) else {
            return true;
        };
        remaining = left;
    }
    false
}

/// Splits lines into rows between words.
struct WordWrapper<'a> {
    max_width: u16,
    /// The result of [`Self::wrap`].
    rows: Vec<Vec<StyledGrapheme<'a>>>,
    // Empty between two calls, kept for their allocations.
    word: Vec<StyledGrapheme<'a>>,
    whitespace: VecDeque<StyledGrapheme<'a>>,
}

impl<'a> WordWrapper<'a> {
    fn new(max_width: u16) -> Self {
        Self {
            max_width,
            rows: Vec::new(),
            word: Vec::new(),
            whitespace: VecDeque::new(),
        }
    }

    /// Adds the rows of one line to [`Self::rows`]: at least one, unless
    /// there is no width at all.
    ///
    /// `row_width + whitespace_width + word_width` never exceeds the maximum,
    /// so no row can.
    fn wrap(&mut self, line: impl Iterator<Item = StyledGrapheme<'a>>) {
        if self.max_width == 0 {
            return;
        }
        let rows_before = self.rows.len();
        let mut row = Vec::new();
        let mut row_width = 0;
        let mut word_width = 0;
        let mut whitespace_width = 0;
        let mut after_word = false;

        for grapheme in line {
            let is_whitespace = grapheme.is_whitespace();
            let width = grapheme.symbol.cell_width();

            // Wider than a whole row: there is no place for it.
            if width > self.max_width {
                continue;
            }

            // A finished word goes to the row, and so does the part of a word
            // that fills a row by itself.
            let word_ends = after_word && is_whitespace;
            let word_fills_row =
                row_width == 0 && overflows(self.max_width, &[word_width, whitespace_width, width]);
            if word_ends || word_fills_row {
                row.extend(self.whitespace.drain(..));
                row.append(&mut self.word);
                row_width += whitespace_width + word_width;
                whitespace_width = 0;
                word_width = 0;
            }

            let row_is_full = row_width >= self.max_width;
            let pending_overflows = width > 0
                && overflows(
                    self.max_width,
                    &[row_width, whitespace_width, word_width, width],
                );
            if row_is_full || pending_overflows {
                let mut remaining = self.max_width.saturating_sub(row_width);
                self.rows.push(mem::take(&mut row));
                row_width = 0;

                // The whitespace up to the end of the row goes with it.
                while let Some(space) = self.whitespace.front() {
                    let width = space.symbol.cell_width();
                    if width > remaining {
                        break;
                    }
                    whitespace_width -= width;
                    remaining -= width;
                    self.whitespace.pop_front();
                }

                // The whitespace that caused the break isn't an indentation.
                if is_whitespace && self.whitespace.is_empty() {
                    continue;
                }

                // The word moves to the next row, where it has to leave room
                // for this character. If it doesn't, it is a row by itself.
                if word_width > 0 && overflows(self.max_width, &[word_width, width]) {
                    self.rows.push(mem::take(&mut self.word));
                    word_width = 0;
                }
            }

            if is_whitespace {
                whitespace_width += width;
                self.whitespace.push_back(grapheme);
            } else {
                word_width += width;
                self.word.push(grapheme);
            }
            after_word = !is_whitespace;
        }

        row.extend(self.whitespace.drain(..));
        row.append(&mut self.word);
        if !row.is_empty() || self.rows.len() == rows_before {
            self.rows.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{
        buffer::Cell,
        style::{Color, Modifier},
        text::Span,
        widgets::{Paragraph, Wrap},
    };
    use rstest::rstest;

    /// A cell that no test text draws.
    const UNTOUCHED: &str = "~";

    /// Draws `text` into the left `width` columns of a wider buffer, and
    /// returns its rows without trailing spaces. Nothing may be drawn beside
    /// them.
    fn drawn<'a>(text: impl Into<Text<'a>>, width: u16, height: u16) -> Vec<String> {
        let text = text.into();
        let area = Rect::new(0, 0, width, height);
        let mut buffer = Buffer::filled(Rect::new(0, 0, width + 8, height), Cell::new(UNTOUCHED));
        buffer.set_style(area, Style::default());
        for position in area.positions() {
            buffer[position].set_symbol(" ");
        }
        WrappedText::new(text.clone()).render(area, &mut buffer);
        let row = |y| {
            let beside = (width..width + 8).find(|&x| buffer[(x, y)].symbol() != UNTOUCHED);
            assert_eq!(beside, None, "drawn beside {width} columns: {text:?}");
            let cells: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
            cells.trim_end().to_string()
        };
        (0..height).map(row).collect()
    }

    /// Rows of `text` at `width`, checked against [`line_count`].
    fn rows(text: &str, width: u16) -> Vec<String> {
        let count = line_count(&Line::from(text), width);
        drawn(text, width, count as u16)
    }

    // The cases below are from ratatui's own tests, for `trim: false`.

    #[test]
    fn a_wide_character_in_a_word_starts_a_new_row() {
        // A wide character is followed by the blank cell that it covers.
        assert_eq!(rows("a🌞b", 2), ["a", "🌞", "b"]);
        assert_eq!(rows("  a界界", 3), ["  a", "界", "界"]);
    }

    #[test]
    fn a_leading_combining_mark_takes_no_column() {
        assert_eq!(
            rows("\u{301} 🌞日日日🌞🌞a", 8),
            [" 🌞 日 日", "日 🌞 🌞 a"]
        );
    }

    #[rstest]
    #[case("AAAAAAAAAAAAAAAAAAAA    AAA", 20, &["AAAAAAAAAAAAAAAAAAAA", "   AAA"])]
    #[case("AAA AAA AAAAA AA AAAAAA", 10, &["AAA AAA", "AAAAA AA", "AAAAAA"])]
    #[case("               4 Indent", 10, &["", "    4", "Indent"])]
    #[case("   D", 10, &["   D"])]
    fn indentation_is_kept(#[case] text: &str, #[case] width: u16, #[case] expected: &[&str]) {
        assert_eq!(rows(text, width), expected);
    }

    #[test]
    fn a_word_longer_than_a_row_is_split() {
        assert_eq!(rows("abcdefgh", 3), ["abc", "def", "gh"]);
    }

    #[test]
    fn a_zero_width_space_separates_words_and_a_no_break_space_does_not() {
        assert_eq!(rows("foo\u{200b}bar", 3), ["foo", "bar"]);
        assert_eq!(rows("foo bar\u{a0}ab", 7), ["foo", "bar\u{a0}ab"]);
    }

    #[test]
    fn no_width_and_no_text() {
        assert_eq!(line_count(&Line::from("text"), 0), 0);
        assert_eq!(line_count(&Line::from(""), 5), 1);
        // Narrower than the character: it is left out.
        assert_eq!(rows("日", 1), [""]);
        WrappedText::new("text").render(Rect::ZERO, &mut Buffer::empty(Rect::ZERO));
    }

    /// A word that ends in a wide character, for every length near the edge.
    #[test]
    fn a_wide_character_at_the_edge_stays_inside() {
        for width in 2..=130u16 {
            for letters in width.saturating_sub(3)..=width {
                let text = "a".repeat(letters.into()) + "日";
                let rows = rows(&text, width);
                let expected = if letters + 2 <= width { 1 } else { 2 };
                assert_eq!(rows.len(), expected, "{letters} letters in {width} columns");
            }
        }
    }

    /// A text that the wrapper of ratatui 0.30.2 puts two columns past a row
    /// of `width`.
    #[test]
    fn a_wide_word_after_a_zero_width_space_stays_inside() {
        for width in 4..=130 {
            let text = crate::test_support::wide_text_for(width);
            rows(&format!("  {text}"), width);
        }
    }

    /// Fixed seed, so a failure repeats.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }

        fn pick<T: Copy>(&mut self, from: &[T]) -> T {
            from[self.below(from.len())]
        }
    }

    /// Any text at any width: nothing is drawn beside the area, no visible
    /// character is lost, and the next line starts where [`line_count`] says,
    /// which the chat pane relies on to place images.
    #[test]
    fn random_texts_stay_inside_and_complete() {
        const FILL: [&str; 6] = ["日", "a", "👍", "a ", "日 ", " "];
        const PARTS: [&str; 18] = [
            "a",
            " ",
            "  ",
            "日",
            "👍",
            "❤\u{fe0f}",
            "ｶﾞ",
            "\u{301}",
            "\u{200b}",
            "\u{3000}",
            "ﾞ",
            "\u{200d}",
            "word",
            "\u{a0}",
            "한",
            "ᄒ",
            "🇬🇧",
            "\t",
        ];
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for round in 0..30 {
            for width in 1..=130u16 {
                let mut text = String::from(random.pick(&["", "  ", "[02:09] <Alice> "]));
                for _ in 0..=random.below(3) {
                    let fill = random.pick(&FILL);
                    let columns = usize::from(width) + 4;
                    let times = columns.saturating_sub(random.below(columns.min(14)));
                    text.push_str(&fill.repeat(times / usize::from(fill.cell_width())));
                    for _ in 0..random.below(7) {
                        text.push_str(random.pick(&PARTS));
                    }
                }

                let line = Line::from(text.as_str());
                let count = line_count(&line, width);
                let next = Line::from("E");
                let rows = drawn(vec![line.clone(), next], width, count as u16 + 1);
                let (last, rows) = rows.split_last().unwrap();
                assert_eq!(last, "E", "round {round}, {width} columns: {text:?}");

                let shown: String = rows.concat();
                let expected: String = line
                    .styled_graphemes(Style::default())
                    .map(|grapheme| grapheme.symbol)
                    .filter(|symbol| (1..=width).contains(&symbol.cell_width()))
                    .collect();
                let visible = |text: &str| text.replace(char::is_whitespace, "");
                // A zero-width space can hang on to a visible character.
                assert_eq!(
                    visible(&shown),
                    visible(&expected),
                    "round {round}, {width} columns"
                );
            }
        }
    }

    /// For text without wide characters nothing changes: cell for cell what
    /// ratatui's `Paragraph` draws, with styles, alignment and scrolling.
    #[test]
    fn narrow_text_is_drawn_as_by_ratatui() {
        let mut random = Random(42);
        for width in 1..=130u16 {
            let mut lines = Vec::new();
            for _ in 0..4 {
                let spans = (0..random.below(6)).map(|_| {
                    let words = ["word ", "a", " ", "   ", "longer-word", "é", "ok. "];
                    let text = random.pick(&words).repeat(1 + random.below(9));
                    let color = random.pick(&[Color::Red, Color::Reset, Color::Blue]);
                    Span::styled(text, Style::default().fg(color))
                });
                let mut line = Line::from(spans.collect::<Vec<_>>());
                line.alignment = random.pick(&[
                    None,
                    Some(Alignment::Left),
                    Some(Alignment::Center),
                    Some(Alignment::Right),
                ]);
                line.style = Style::default().bg(random.pick(&[Color::Green, Color::Reset]));
                let paragraph = Paragraph::new(line.clone()).wrap(Wrap { trim: false });
                assert_eq!(line_count(&line, width), paragraph.line_count(width));
                lines.push(line);
            }
            let mut text = Text::from(lines).style(Modifier::BOLD);
            text.alignment = random.pick(&[None, Some(Alignment::Right)]);
            let scroll = random.below(5);

            let area = Rect::new(3, 1, width, 12);
            let mut ours = Buffer::empty(Rect::new(0, 0, width + 5, 14));
            let mut ratatuis = ours.clone();
            WrappedText::new(text.clone())
                .scroll(scroll)
                .render(area, &mut ours);
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .scroll((scroll as u16, 0))
                .render(area, &mut ratatuis);
            assert_eq!(ours, ratatuis, "{width} columns");
        }
    }

    /// Even if the wrapper returned a row that is too wide.
    #[test]
    fn a_row_wider_than_its_area_is_cut_off() {
        let untouched = Buffer::filled(Rect::new(0, 0, 8, 3), Cell::new(UNTOUCHED));
        for (text, expected) in [("abcdef", "~~abcd~~"), ("abc日", "~~abc~~~")] {
            for alignment in [Alignment::Left, Alignment::Center, Alignment::Right] {
                let line = Line::from(text);
                let row: Vec<_> = line.styled_graphemes(Style::default()).collect();
                let mut buffer = untouched.clone();
                draw_row(&row, alignment, Rect::new(2, 1, 4, 1), &mut buffer);
                let cells = |y| (0..8).map(|x| buffer[(x, y)].symbol()).collect::<String>();
                assert_eq!(
                    [cells(0), cells(1), cells(2)],
                    ["~~~~~~~~", expected, "~~~~~~~~"]
                );
            }
        }
    }

    #[test]
    fn scrolling_past_the_end_draws_nothing() {
        let area = Rect::new(0, 0, 5, 2);
        let mut buffer = Buffer::empty(area);
        WrappedText::new("a b c")
            .scroll(70_000)
            .render(area, &mut buffer);
        assert_eq!(buffer, Buffer::empty(area));
    }
}
