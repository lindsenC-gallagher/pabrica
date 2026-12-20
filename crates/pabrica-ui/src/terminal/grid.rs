//! Pure screen logic on top of `alacritty_terminal`: colours, styled spans per row, selection,
//! grid size and replies to terminal queries. No GPUI windows here, so it is all unit-tested.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Config, TermMode, point_to_viewport, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};
use gpui::{Hsla, Pixels, rgb};
use pabrica_core::{PtySize, TerminalColors};

use crate::theme::hsla;

/// Lines kept above the screen. The spec asks for at least 5,000.
pub const SCROLLBACK: usize = 10_000;

/// The colours the grid paints with.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub fg: Hsla,
    pub bg: Hsla,
    pub ansi: [Hsla; 16],
}

impl Palette {
    /// `colors` from the theme, with `fallback` for anything missing or unparsable.
    pub fn new(colors: &TerminalColors, fallback: &TerminalColors) -> Self {
        let pick = |c: Option<&pabrica_core::Color>, f: Option<&pabrica_core::Color>| {
            c.and_then(hsla)
                .or_else(|| f.and_then(hsla))
                .unwrap_or_default()
        };
        Self {
            fg: pick(Some(&colors.foreground), Some(&fallback.foreground)),
            bg: pick(Some(&colors.background), Some(&fallback.background)),
            ansi: std::array::from_fn(|i| pick(colors.ansi.get(i), fallback.ansi.get(i))),
        }
    }

    /// An xterm colour: 16 themed, a 6x6x6 cube, then 24 greys.
    pub fn indexed(&self, i: u8) -> Hsla {
        const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
        match i {
            0..=15 => self.ansi[i as usize],
            16..=231 => {
                let n = u32::from(i - 16);
                let (r, g, b) = (
                    LEVELS[(n / 36) as usize],
                    LEVELS[(n / 6 % 6) as usize],
                    LEVELS[(n % 6) as usize],
                );
                rgb((r << 16) | (g << 8) | b).into()
            }
            _ => {
                let v = 8 + 10 * u32::from(i - 232);
                rgb((v << 16) | (v << 8) | v).into()
            }
        }
    }

    /// A cell colour. `set` holds colours a program changed with OSC 4/10/11.
    fn color(&self, c: Color, set: &Colors) -> Hsla {
        let index = match c {
            Color::Spec(c) => return from_rgb(c),
            Color::Indexed(i) => usize::from(i),
            Color::Named(n) => n as usize,
        };
        if let Some(c) = set[index] {
            return from_rgb(c);
        }
        match c {
            Color::Indexed(i) => self.indexed(i),
            Color::Named(n) => match n as usize {
                i @ 0..=15 => self.ansi[i],
                _ if n == NamedColor::Background => self.bg,
                // SGR 2 on a named colour arrives as Dim*; the dim flag fades it.
                i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                    .contains(&i) =>
                {
                    self.ansi[i - NamedColor::DimBlack as usize]
                }
                _ => self.fg,
            },
            Color::Spec(_) => self.fg,
        }
    }
}

fn from_rgb(c: Rgb) -> Hsla {
    rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)).into()
}

/// A run of cells in one row that share a style.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub col: u16,
    /// Width in cells; a wide character counts two.
    pub cells: u16,
    pub text: String,
    pub fg: Hsla,
    /// `None` when it is the terminal background.
    pub bg: Option<Hsla>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Span {
    fn same_style(&self, other: &Span) -> bool {
        self.fg == other.fg
            && self.bg == other.bg
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.strike == other.strike
    }
}

/// Gathers what the terminal asks of its host while bytes are processed.
#[derive(Clone, Default)]
pub struct Listener(Rc<RefCell<Outbox>>);

#[derive(Default)]
pub struct Outbox {
    /// Answers to queries such as ConPTY's and PSReadLine's cursor position request at start-up,
    /// which block the shell until answered.
    pub replies: Vec<u8>,
    /// Text a program copied with OSC 52.
    pub copied: Option<String>,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let mut out = self.0.borrow_mut();
        match event {
            TermEvent::PtyWrite(text) => out.replies.extend(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) => out.copied = Some(text),
            _ => {}
        }
    }
}

struct Dims(PtySize);

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        usize::from(self.0.rows.max(1))
    }
    fn columns(&self) -> usize {
        usize::from(self.0.cols.max(1))
    }
}

/// A terminal screen fed with the PTY's bytes.
pub struct Emulator {
    term: Term<Listener>,
    parser: Processor,
    listener: Listener,
    /// Where the current drag selection started, in buffer coordinates.
    anchor: Option<Point>,
}

impl Emulator {
    pub fn new(size: PtySize) -> Self {
        let listener = Listener::default();
        let config = Config {
            scrolling_history: SCROLLBACK,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Dims(size), listener.clone()),
            parser: Processor::new(),
            listener,
            anchor: None,
        }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    /// When a synchronized update (`ESC[?2026h`) must be drawn even if its end never came.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Draws a synchronized update whose deadline has passed.
    pub fn flush_sync(&mut self, now: Instant) {
        if self.sync_deadline().is_some_and(|d| d <= now) {
            self.parser.stop_sync(&mut self.term);
        }
    }

    /// Takes the replies and copied text gathered so far.
    pub fn take_outbox(&self) -> Outbox {
        std::mem::take(&mut *self.listener.0.borrow_mut())
    }

    pub fn resize(&mut self, size: PtySize) {
        self.term.resize(Dims(size));
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    /// Rows scrolled back from the live screen.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    #[cfg(test)]
    pub fn history(&self) -> usize {
        self.term.grid().history_size()
    }

    /// Scrolls the view `rows` up into the scrollback, or down when negative.
    pub fn scroll(&mut self, rows: i32) {
        self.term.scroll_display(Scroll::Delta(rows));
    }

    pub fn scroll_to_bottom(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    fn point(&self, (row, col): (u16, u16)) -> Point {
        viewport_to_point(
            self.display_offset(),
            Point::new(usize::from(row), Column(usize::from(col))),
        )
    }

    /// Starts a selection at a visible cell.
    pub fn start_selection(&mut self, at: (u16, u16)) {
        self.anchor = Some(self.point(at));
        self.term.selection = None;
    }

    /// Stretches the selection to a visible cell; both end cells are included.
    pub fn extend_selection(&mut self, to: (u16, u16)) {
        let Some(anchor) = self.anchor else {
            return;
        };
        let head = self.point(to);
        let (a, h) = if head >= anchor {
            (Side::Left, Side::Right)
        } else {
            (Side::Right, Side::Left)
        };
        let mut sel = Selection::new(SelectionType::Simple, anchor, a);
        sel.update(head, h);
        self.term.selection = Some(sel);
    }

    /// Ends a drag. A click without a drag selects nothing.
    pub fn end_selection(&mut self) {
        self.anchor = None;
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
        self.term.selection = None;
    }

    #[cfg(test)]
    pub fn has_selection(&self) -> bool {
        self.term.selection.is_some()
    }

    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    /// The cursor's visible cell, or `None` when hidden or scrolled out of view.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        let content = self.term.renderable_content();
        if content.cursor.shape == CursorShape::Hidden {
            return None;
        }
        let p = point_to_viewport(content.display_offset, content.cursor.point)?;
        (p.line < self.term.screen_lines()).then_some((p.line as u16, p.column.0 as u16))
    }

    /// What to draw: styled spans per visible row. `cursor` is drawn as a block (inverse) cell.
    pub fn rows(&self, pal: &Palette, cursor: Option<(u16, u16)>) -> Vec<Vec<Span>> {
        let grid = self.term.grid();
        let offset = grid.display_offset();
        let selection = self
            .term
            .selection
            .as_ref()
            .and_then(|s| s.to_range(&self.term));
        let set = self.term.colors();
        let cols = grid.columns();
        (0..grid.screen_lines())
            .map(|r| {
                let line = Line(r as i32) - offset;
                let row = &grid[line];
                let mut spans: Vec<Span> = Vec::new();
                for c in 0..cols {
                    let cell: &Cell = &row[Column(c)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        continue;
                    }
                    let (r16, c16) = (r as u16, c as u16);
                    let mut fg = pal.color(cell.fg, set);
                    let mut bg = pal.color(cell.bg, set);
                    let flip = cell.flags.contains(Flags::INVERSE)
                        ^ selection.is_some_and(|s| s.contains(Point::new(line, Column(c))))
                        ^ (cursor == Some((r16, c16)));
                    if flip {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                    if cell.flags.contains(Flags::DIM) {
                        fg.a *= 0.6;
                    }
                    let mut text = String::new();
                    match cell.c {
                        _ if cell.flags.contains(Flags::HIDDEN) => text.push(' '),
                        // A tab is stored in the cell it was written to.
                        '\t' | '\0' => text.push(' '),
                        ch => {
                            text.push(ch);
                            text.extend(cell.zerowidth().into_iter().flatten());
                        }
                    }
                    let span = Span {
                        col: c16,
                        cells: if cell.flags.contains(Flags::WIDE_CHAR) {
                            2
                        } else {
                            1
                        },
                        text,
                        fg,
                        bg: (bg != pal.bg).then_some(bg),
                        bold: cell.flags.contains(Flags::BOLD),
                        italic: cell.flags.contains(Flags::ITALIC),
                        underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                        strike: cell.flags.contains(Flags::STRIKEOUT),
                    };
                    match spans.last_mut() {
                        Some(last) if last.same_style(&span) && last.col + last.cells == c16 => {
                            last.text.push_str(&span.text);
                            last.cells += span.cells;
                        }
                        _ => spans.push(span),
                    }
                }
                // Trailing plain blanks draw nothing.
                if let Some(last) = spans.last_mut()
                    && last.bg.is_none()
                    && !last.underline
                    && !last.strike
                {
                    let kept = last.text.trim_end_matches(' ').len();
                    last.cells -= (last.text.len() - kept) as u16;
                    last.text.truncate(kept);
                    if kept == 0 {
                        spans.pop();
                    }
                }
                spans
            })
            .collect()
    }
}

/// How many rows and columns fit in `width` x `height`.
pub fn grid_size(
    width: Pixels,
    height: Pixels,
    cell_width: Pixels,
    line_height: Pixels,
) -> PtySize {
    let fit = |len: Pixels, unit: Pixels| {
        if unit <= Pixels::ZERO {
            1
        } else {
            ((len / unit).floor() as u16).max(1)
        }
    };
    PtySize {
        rows: fit(height, line_height),
        cols: fit(width, cell_width),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    fn pal() -> Palette {
        let t = crate::theme::builtin(pabrica_core::Appearance::Dark).terminal;
        Palette::new(&t, &t)
    }

    fn emu(rows: u16, cols: u16, input: &[u8]) -> Emulator {
        let mut e = Emulator::new(PtySize { rows, cols });
        e.process(input);
        e
    }

    #[test]
    fn palette_falls_back_and_maps_xterm_indices() {
        let fallback = crate::theme::builtin(pabrica_core::Appearance::Dark).terminal;
        let broken = TerminalColors {
            foreground: pabrica_core::Color::from("nonsense"),
            background: fallback.background.clone(),
            ansi: Vec::new(),
        };
        let p = Palette::new(&broken, &fallback);
        assert_eq!(p.fg, hsla(&fallback.foreground).unwrap());
        assert_eq!(p.ansi[1], hsla(&fallback.ansi[1]).unwrap());
        assert_eq!(p.indexed(16), rgb(0x000000).into());
        assert_eq!(p.indexed(231), rgb(0xffffff).into());
        assert_eq!(p.indexed(196), rgb(0xff0000).into());
        assert_eq!(p.indexed(232), rgb(0x080808).into());
    }

    #[test]
    fn spans_group_cells_by_style() {
        let p = pal();
        let rows = emu(2, 20, b"ab\x1b[1;31mcd\x1b[0m ef").rows(&p, None);
        let row = &rows[0];
        assert_eq!(row.len(), 3);
        assert_eq!((row[0].col, row[0].text.as_str()), (0, "ab"));
        assert_eq!(
            (row[1].col, row[1].text.as_str(), row[1].bold),
            (2, "cd", true)
        );
        assert_eq!(row[1].fg, p.ansi[1]);
        assert_eq!((row[2].col, row[2].text.as_str()), (4, " ef"));
        assert!(rows[1].is_empty());
    }

    #[test]
    fn styles_and_256_colours() {
        let p = pal();
        let row = &emu(1, 20, b"\x1b[3;4;9;38;5;196;48;5;21mx\x1b[0m\x1b[2;32my").rows(&p, None)[0];
        assert!(row[0].italic && row[0].underline && row[0].strike);
        assert_eq!(row[0].fg, p.indexed(196));
        assert_eq!(row[0].bg, Some(p.indexed(21)));
        let mut dim = p.ansi[2];
        dim.a *= 0.6;
        assert_eq!(row[1].fg, dim);
    }

    #[test]
    fn starship_powerline_segment_keeps_true_colours_and_glyph() {
        let p = pal();
        let bytes = "\x1b[38;2;17;17;27m\x1b[48;2;243;139;168m LindsenC \x1b[0m\x1b[38;2;243;139;168m\u{e0b0}\x1b[0m";
        let row = &emu(1, 40, bytes.as_bytes()).rows(&p, None)[0];
        assert_eq!(row[0].text, " LindsenC ");
        assert_eq!(row[0].fg, rgb(0x11111b).into());
        assert_eq!(row[0].bg, Some(rgb(0xf38ba8).into()));
        assert_eq!((row[1].col, row[1].text.as_str()), (10, "\u{e0b0}"));
        assert_eq!(row[1].cells, 1);
        assert_eq!(row[1].fg, rgb(0xf38ba8).into());
        assert_eq!(row[1].bg, None);
    }

    #[test]
    fn inverse_cursor_and_selection_swap_colours() {
        let p = pal();
        let mut e = emu(1, 10, b"\x1b[7mx\x1b[0myz");
        e.start_selection((0, 2));
        e.extend_selection((0, 2));
        let row = &e.rows(&p, Some((0, 1)))[0];
        assert_eq!(row[0].bg, Some(p.fg));
        // x (inverse), y (cursor) and z (selected) share one inverted span.
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].text, "xyz");
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let p = pal();
        let row = &emu(1, 10, "日x".as_bytes()).rows(&p, None)[0];
        assert_eq!(row[0].cells, 3);
        assert_eq!(row[0].text, "日x");
    }

    #[test]
    fn selection_text_spans_rows_either_way() {
        let mut e = emu(3, 10, b"hello\r\nworld");
        e.start_selection((1, 2));
        e.extend_selection((0, 1));
        assert_eq!(e.selection_text().as_deref(), Some("ello\nwor"));
        e.start_selection((0, 1));
        e.extend_selection((1, 2));
        assert_eq!(e.selection_text().as_deref(), Some("ello\nwor"));
        e.clear_selection();
        assert!(!e.has_selection());
    }

    #[test]
    fn grid_size_fits_whole_cells() {
        let s = grid_size(px(805.), px(250.), px(10.), px(20.));
        assert_eq!(s, PtySize { rows: 12, cols: 80 });
        assert_eq!(
            grid_size(px(0.), px(0.), px(10.), px(20.)),
            PtySize { rows: 1, cols: 1 }
        );
    }

    #[test]
    fn answers_cursor_and_device_queries() {
        let mut e = emu(5, 10, b"\x1b[3;4H\x1b[6n");
        assert_eq!(e.take_outbox().replies, b"\x1b[3;4R");
        e.process(b"\x1b[5n\x1b[c");
        assert_eq!(e.take_outbox().replies, b"\x1b[0n\x1b[?6c");
        assert!(e.take_outbox().replies.is_empty());
    }

    #[test]
    fn osc52_copy_reaches_the_outbox() {
        let e = emu(1, 10, b"\x1b]52;c;aGk=\x07");
        assert_eq!(e.take_outbox().copied.as_deref(), Some("hi"));
    }

    #[test]
    fn modes_follow_the_program() {
        let mut e = emu(1, 10, b"");
        assert!(!e.mode().contains(TermMode::APP_CURSOR));
        e.process(b"\x1b[?1h\x1b[?2004h");
        assert!(
            e.mode()
                .contains(TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE)
        );
    }

    #[test]
    fn cursor_hides_and_moves() {
        let mut e = emu(3, 10, b"ab");
        assert_eq!(e.cursor(), Some((0, 2)));
        e.process(b"\x1b[?25l");
        assert_eq!(e.cursor(), None);
    }

    #[test]
    fn synchronized_update_draws_at_its_end_or_deadline() {
        let p = pal();
        let mut e = emu(1, 10, b"\x1b[?2026hab");
        assert!(e.rows(&p, None)[0].is_empty());
        let deadline = e.sync_deadline().unwrap();
        e.flush_sync(deadline);
        assert_eq!(e.rows(&p, None)[0][0].text, "ab");
        e.process(b"\x1b[?2026hc\x1b[?2026l");
        assert_eq!(e.rows(&p, None)[0][0].text, "abc");
        assert_eq!(e.sync_deadline(), None);
    }

    #[test]
    fn scrollback_keeps_old_lines_and_scrolls() {
        let p = pal();
        let mut e = emu(3, 10, b"");
        for i in 0..6000 {
            e.process(format!("{i}\r\n").as_bytes());
        }
        assert!(e.history() >= 5000);
        e.scroll(2);
        assert_eq!(e.display_offset(), 2);
        assert_eq!(e.rows(&p, None)[0][0].text, "5996");
        e.scroll_to_bottom();
        assert_eq!(e.display_offset(), 0);
    }
}
