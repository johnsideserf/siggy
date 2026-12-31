//! Crossterm backend that draws VS16 emoji without shifting the row.
//!
//! ratatui-crossterm 0.1.2 skips `MoveTo` when an update is at `x + 1` of the
//! previous one. For an emoji with a variation selector (U+FE0F, such as ❤️ or
//! 🕹️) the buffer diff emits the emoji at `x` and then the cell it covers at
//! `x + 1`, but the terminal cursor is already at `x + 2`. That write and the
//! contiguous ones after it land one column late, e.g. a popup border one cell
//! to the right. ratatui doesn't know, so no later diff clears it.
//!
//! Moving the cursor back to `x + 1` after the emoji would not do: writing on
//! the right half of a wide glyph erases it. So the covered cell is drawn
//! first and the emoji over it. A terminal that renders the emoji one column
//! wide still gets the covered cell cleared.

use std::io::{self, Write};

use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};

/// The backend behind the application's terminal.
pub type AppBackend = WideGlyphBackend<io::Stdout>;

/// [`CrosstermBackend`] that draws the cell under a VS16 emoji before the
/// emoji. Everything else is forwarded unchanged.
pub struct WideGlyphBackend<W: Write> {
    inner: CrosstermBackend<W>,
}

impl<W: Write> WideGlyphBackend<W> {
    pub fn new(writer: W) -> Self {
        Self {
            inner: CrosstermBackend::new(writer),
        }
    }
}

impl<W: Write> Write for WideGlyphBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

impl<W: Write> Backend for WideGlyphBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut content = content.peekable();
        let mut held = None;
        self.inner.draw(std::iter::from_fn(move || {
            if let Some(emoji) = held.take() {
                return Some(emoji);
            }
            let update = content.next()?;
            let (x, y, cell) = update;
            if cell.symbol().contains('\u{fe0f}')
                && let Some(covered) = content.next_if(|&(nx, ny, _)| nx == x + 1 && ny == y)
            {
                held = Some(update);
                return Some(covered);
            }
            Some(update)
        }))
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{buffer::Buffer, layout::Rect, style::Style};
    use unicode_width::UnicodeWidthChar;

    use super::*;

    const WIDTH: u16 = 8;

    /// A one-row terminal that, like tmux, draws `x` + U+FE0F two columns wide
    /// and erases a wide glyph when either half of it is written over. It
    /// understands cursor positioning and ignores every other sequence.
    fn apply(screen: &mut [String], bytes: &[u8]) {
        let mut chars = std::str::from_utf8(bytes).unwrap().chars();
        let (mut col, mut last_width) = (0, 0);
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                assert_eq!(chars.next(), Some('['));
                let mut params = String::new();
                let end = loop {
                    let c = chars.next().unwrap();
                    if c.is_ascii_alphabetic() {
                        break c;
                    }
                    params.push(c);
                };
                if end == 'H' {
                    col = params.split_once(';').unwrap().1.parse::<usize>().unwrap() - 1;
                }
            } else if c == '\u{fe0f}' {
                screen[col - last_width].push(c);
                if last_width == 1 {
                    put(screen, col, String::new());
                    col += 1;
                    last_width = 2;
                }
            } else {
                last_width = c.width().unwrap();
                put(screen, col, c.to_string());
                if last_width == 2 {
                    put(screen, col + 1, String::new());
                }
                col += last_width;
            }
        }
    }

    /// Write one column; an empty `symbol` is the right half of a wide glyph.
    fn put(screen: &mut [String], col: usize, symbol: String) {
        if !symbol.is_empty() {
            if screen[col].is_empty() {
                screen[col - 1] = " ".to_string();
            }
            if screen.get(col + 1).is_some_and(String::is_empty) {
                screen[col + 1] = " ".to_string();
            }
        }
        screen[col] = symbol;
    }

    fn row(text: &str) -> Buffer {
        let mut buffer = Buffer::empty(Rect::new(0, 0, WIDTH, 1));
        buffer.set_string(0, 0, text, Style::new());
        buffer
    }

    /// The bytes the backend writes to get from `prev` to `next`.
    fn render(prev: &Buffer, next: &Buffer) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut backend = WideGlyphBackend::new(&mut bytes);
        backend.draw(prev.diff(next).into_iter()).unwrap();
        bytes
    }

    /// Opening and closing a popup over text must leave the text as it was.
    #[test]
    fn vs16_emoji_leaves_no_border_behind() {
        for emoji in ["❤\u{fe0f}", "🕹\u{fe0f}"] {
            let chat = row("abcdef");
            let popup = row(&format!("{emoji} │"));
            let mut screen = vec![" ".to_string(); usize::from(WIDTH)];

            apply(&mut screen, &render(&row(""), &chat));
            apply(&mut screen, &render(&chat, &popup));
            assert_eq!(screen.concat(), format!("{emoji} │    "), "popup open");

            apply(&mut screen, &render(&popup, &chat));
            assert_eq!(screen.concat(), "abcdef  ", "popup closed");
        }
    }
}
