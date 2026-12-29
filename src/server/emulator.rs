//! A pane's screen: bytes from the PTY in, rows of cells out.

use crate::proto::{attr, mode, Cell, Color, Cursor, CursorShape, Row};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell as TermCell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, NamedColor, Processor, Rgb};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Instant;

/// How many characters of real output a beat carries for the visuals.
const SAMPLE_CHARS: usize = 96;
/// Applications can make these as long as they like; nobody needs them longer.
const MAX_TITLE: usize = 256;
const MAX_COMBINING: usize = 8;
const MAX_CLIPBOARD: usize = 1 << 20;
/// The parser collects a control string until it ends. If it never does, give up here.
const MAX_STRING: usize = 4 << 20;

pub struct Emulator {
    term: Term<Sink>,
    parser: Processor,
    sink: Sink,
    title: String,
    signals: Signals,
    replies: Vec<u8>,
    size: Size,
    counter: Counter,
    /// Changes whenever the view may have.
    generation: u64,
}

/// Things an application asked the outside world for.
#[derive(Default)]
pub struct Signals {
    pub bell: bool,
    pub clipboard: Option<String>,
}

pub struct View {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<Row>,
    pub cursor: Cursor,
    pub modes: u32,
    pub offset: u32,
    pub history: u32,
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<Event>>>);

impl EventListener for Sink {
    fn send_event(&self, event: Event) {
        self.0.lock().push(event);
    }
}

#[derive(Clone, Copy)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

impl Size {
    fn clamped(cols: u16, rows: u16) -> Size {
        Size { cols: cols.max(2) as usize, rows: rows.max(1) as usize }
    }
}

impl Emulator {
    pub fn new(cols: u16, rows: u16, scrollback: usize) -> Emulator {
        let size = Size::clamped(cols, rows);
        let config = Config { scrolling_history: scrollback, kitty_keyboard: true, ..Config::default() };
        let sink = Sink::default();
        Emulator {
            term: Term::new(config, &size, sink.clone()),
            parser: Processor::new(),
            sink,
            title: String::new(),
            signals: Signals::default(),
            replies: Vec::new(),
            size,
            counter: Counter::default(),
            generation: 1,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut from = 0;
        for (i, b) in bytes.iter().enumerate() {
            let before = self.counter.overlong();
            self.counter.byte(*b);
            match (before, self.counter.overlong()) {
                (false, true) => {
                    self.parser.advance(&mut self.term, &bytes[from..i]);
                    self.parser = Processor::new(); // forgets the string
                }
                (true, false) => from = i + 1,
                _ => {}
            }
        }
        if !self.counter.overlong() {
            self.parser.advance(&mut self.term, &bytes[from..]);
        }
        self.handle_events();
        self.generation += 1;
    }

    /// Shows a synchronized frame whose end never came. True if there was one.
    pub fn flush_stale_sync(&mut self) -> bool {
        let stale = self.parser.sync_timeout().sync_timeout().is_some_and(|t| t <= Instant::now());
        if stale {
            self.parser.stop_sync(&mut self.term);
            self.handle_events();
            self.generation += 1;
        }
        stale
    }

    /// Bytes the terminal owes the application: answers to its queries.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }

    fn handle_events(&mut self) {
        let out = &mut self.replies;
        for event in std::mem::take(&mut *self.sink.0.lock()) {
            match event {
                Event::PtyWrite(s) => out.extend_from_slice(s.as_bytes()),
                Event::ColorRequest(i, reply) => out.extend_from_slice(reply(palette_answer(i)).as_bytes()),
                Event::TextAreaSizeRequest(reply) => {
                    let size = WindowSize { num_lines: self.size.rows as u16, num_cols: self.size.cols as u16, cell_width: 8, cell_height: 16 };
                    out.extend_from_slice(reply(size).as_bytes());
                }
                Event::Title(t) => self.title = t.chars().filter(|c| !c.is_control()).take(MAX_TITLE).collect(),
                Event::ResetTitle => self.title.clear(),
                Event::Bell => self.signals.bell = true,
                Event::ClipboardStore(_, text) if text.len() <= MAX_CLIPBOARD => self.signals.clipboard = Some(text),
                _ => {}
            }
        }
    }

    pub fn take_signals(&mut self) -> Signals {
        std::mem::take(&mut self.signals)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = Size::clamped(cols, rows);
        self.term.resize(self.size);
        self.generation += 1;
    }

    /// Positive goes back into history.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
        self.generation += 1;
    }

    pub fn scroll_to_bottom(&mut self) {
        if self.term.grid().display_offset() != 0 {
            self.term.scroll_display(Scroll::Bottom);
            self.generation += 1;
        }
    }

    pub fn view(&self) -> View {
        let grid = self.term.grid();
        let offset = grid.display_offset();
        let (cols, rows) = (grid.columns(), grid.screen_lines());
        let lines = (0..rows)
            .map(|y| {
                let row = &grid[Line(y as i32 - offset as i32)];
                let mut out: Row = (0..cols).map(|x| convert(&row[Column(x)])).collect();
                let blank = Cell::default();
                let keep = out.iter().rposition(|c| *c != blank).map_or(0, |i| i + 1);
                out.truncate(keep);
                out
            })
            .collect();
        let modes = *self.term.mode();
        let point = grid.cursor.point;
        let y = point.line.0 + offset as i32;
        let cursor = Cursor {
            x: point.column.0 as u16,
            y: y.clamp(0, rows as i32 - 1) as u16,
            visible: modes.contains(TermMode::SHOW_CURSOR) && y < rows as i32,
            shape: match self.term.cursor_style().shape {
                ansi::CursorShape::Underline => CursorShape::Underline,
                ansi::CursorShape::Beam => CursorShape::Bar,
                _ => CursorShape::Block,
            },
        };
        View { cols: cols as u16, rows: rows as u16, lines, cursor, modes: convert_modes(modes), offset: offset as u32, history: grid.history_size() as u32 }
    }

    /// The live screen as text, wherever the human has scrolled to.
    pub fn bottom_text(&self) -> Vec<String> {
        let grid = self.term.grid();
        (0..grid.screen_lines())
            .map(|y| {
                let row = &grid[Line(y as i32)];
                let s: String = (0..grid.columns())
                    .map(|x| &row[Column(x)])
                    .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                    .map(|c| c.c)
                    .collect();
                s.trim_end().to_string()
            })
            .collect()
    }

    /// Printable characters since the last call, and a sample of them.
    pub fn take_beat(&mut self) -> (u32, String) {
        (std::mem::take(&mut self.counter.chars), std::mem::take(&mut self.counter.sample))
    }
}

fn convert(c: &TermCell) -> Cell {
    let f = c.flags;
    if f.contains(Flags::WIDE_CHAR_SPACER) {
        let attrs = if f.contains(Flags::WRAPLINE) { attr::WRAPPED } else { 0 };
        return Cell { ch: '\0', bg: convert_color(c.bg), attrs, ..Cell::default() };
    }
    let mut attrs = 0;
    for (flag, bit) in [
        (Flags::BOLD, attr::BOLD),
        (Flags::DIM, attr::DIM),
        (Flags::ITALIC, attr::ITALIC),
        (Flags::INVERSE, attr::REVERSE),
        (Flags::HIDDEN, attr::HIDDEN),
        (Flags::STRIKEOUT, attr::STRIKE),
        (Flags::UNDERCURL, attr::UNDERCURL),
    ] {
        if f.contains(flag) {
            attrs |= bit;
        }
    }
    if f.contains(Flags::WRAPLINE) {
        attrs |= attr::WRAPPED;
    }
    if f.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        attrs |= attr::PAD;
    }
    if f.intersects(Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE | Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
        attrs |= attr::UNDERLINE;
    }
    Cell {
        ch: if c.c.is_control() { ' ' } else { c.c },
        fg: convert_color(c.fg),
        bg: convert_color(c.bg),
        attrs,
        extra: c.zerowidth().map(|z| z.iter().take(MAX_COMBINING).collect::<String>().into_boxed_str()),
    }
}

fn convert_color(c: ansi::Color) -> Color {
    match c {
        ansi::Color::Spec(Rgb { r, g, b }) => Color::Rgb(r, g, b),
        ansi::Color::Indexed(i) => Color::Idx(i),
        ansi::Color::Named(n) => match n as usize {
            i @ 0..=15 => Color::Idx(i as u8),
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => Color::Idx((i - NamedColor::DimBlack as usize) as u8),
            _ => Color::Default,
        },
    }
}

fn convert_modes(m: TermMode) -> u32 {
    [
        (TermMode::APP_CURSOR, mode::APP_CURSOR),
        (TermMode::BRACKETED_PASTE, mode::BRACKETED_PASTE),
        (TermMode::MOUSE_REPORT_CLICK, mode::MOUSE_CLICK),
        (TermMode::MOUSE_DRAG, mode::MOUSE_DRAG),
        (TermMode::MOUSE_MOTION, mode::MOUSE_MOTION),
        (TermMode::SGR_MOUSE, mode::MOUSE_SGR),
        (TermMode::ALT_SCREEN, mode::ALT_SCREEN),
        (TermMode::ALTERNATE_SCROLL, mode::ALT_SCROLL),
        (TermMode::FOCUS_IN_OUT, mode::FOCUS),
        (TermMode::DISAMBIGUATE_ESC_CODES, mode::KITTY_DISAMBIGUATE),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, mode::KITTY_ALL_KEYS),
    ]
    .iter()
    .fold(0, |acc, (t, bit)| if m.contains(*t) { acc | bit } else { acc })
}

/// Colors reported to applications that ask. We cannot see the outer terminal's theme
/// from the server, so this is a neutral dark one.
fn palette_answer(index: usize) -> Rgb {
    let (r, g, b) = match index {
        0..=255 => crate::gfx::color::xterm(index as u8),
        i if i == NamedColor::Background as usize => (12, 12, 16),
        _ => (220, 220, 228),
    };
    Rgb { r, g, b }
}

/// Counts what an application prints, looking through escape sequences.
#[derive(Default)]
struct Counter {
    state: Scan,
    utf8: Vec<u8>,
    chars: u32,
    sample: String,
    sampled: usize,
    /// Bytes of the control string being received.
    string: usize,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Scan {
    #[default]
    Text,
    Escape,
    Csi,
    /// OSC, DCS and friends: until BEL or ST.
    String,
    StringEscape,
}

impl Counter {
    /// Inside a control string that is too long to be meant seriously.
    fn overlong(&self) -> bool {
        self.string > MAX_STRING
    }

    fn byte(&mut self, b: u8) {
        self.state = {
            match (self.state, b) {
                (Scan::String, 0x07) => Scan::Text,
                (Scan::String, 0x1b) => Scan::StringEscape,
                (Scan::String, _) => Scan::String,
                (Scan::StringEscape, b'\\') => Scan::Text,
                (Scan::StringEscape, _) => Scan::String,
                (_, 0x1b) => Scan::Escape,
                (Scan::Escape, b'[') => Scan::Csi,
                (Scan::Escape, b']' | b'P' | b'_' | b'^' | b'X') => Scan::String,
                (Scan::Escape, 0x20..=0x2f) => Scan::Escape,
                (Scan::Escape, _) => Scan::Text,
                (Scan::Csi, 0x40..=0x7e) => Scan::Text,
                (Scan::Csi, _) => Scan::Csi,
                (Scan::Text, _) => {
                    self.text(b);
                    Scan::Text
                }
            }
        };
        match self.state {
            Scan::String | Scan::StringEscape => self.string += 1,
            _ => self.string = 0,
        }
    }

    fn text(&mut self, b: u8) {
        if b < 0x80 {
            self.utf8.clear();
            if b > b' ' && b != 0x7f {
                self.count(b as char);
            }
            return;
        }
        if b >= 0xc0 {
            self.utf8.clear();
        }
        self.utf8.push(b);
        if let Ok(s) = std::str::from_utf8(&self.utf8) {
            let c = s.chars().next();
            self.utf8.clear();
            if let Some(c) = c {
                self.count(c);
            }
        } else if self.utf8.len() >= 4 {
            self.utf8.clear();
        }
    }

    fn count(&mut self, c: char) {
        self.chars = self.chars.saturating_add(1);
        if self.sample.is_empty() {
            self.sampled = 0;
        }
        if self.sampled < SAMPLE_CHARS {
            self.sampled += 1;
            self.sample.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{attr, mode, Color};

    fn emu(cols: u16, rows: u16) -> Emulator {
        Emulator::new(cols, rows, 100)
    }

    fn text(row: &crate::proto::Row) -> String {
        row.iter().filter(|c| c.ch != '\0').map(|c| c.ch).collect()
    }

    #[test]
    fn plain_text_and_cursor() {
        let mut e = emu(20, 3);
        e.feed(b"hello\r\nworld");
        let v = e.view();
        assert_eq!((text(&v.lines[0]), text(&v.lines[1])), ("hello".into(), "world".into()));
        assert_eq!((v.cursor.x, v.cursor.y, v.cursor.visible), (5, 1, true));
        assert!(v.lines[2].is_empty(), "trailing blanks are trimmed");
    }

    #[test]
    fn wide_chars_keep_columns() {
        let mut e = emu(20, 2);
        e.feed("日本語x".as_bytes());
        let v = e.view();
        assert_eq!(v.lines[0].len(), 7, "three characters take six columns");
        assert_eq!(v.lines[0][0].ch, '日');
        assert_eq!(v.lines[0][1].ch, '\0');
        assert_eq!(v.lines[0][6].ch, 'x');
        assert_eq!(v.cursor.x, 7);
    }

    #[test]
    fn combining_marks_stay_with_their_base() {
        let mut e = emu(20, 2);
        e.feed("か\u{3099}".as_bytes());
        assert_eq!(e.view().lines[0][0].extra.as_deref(), Some("\u{3099}"));
    }

    #[test]
    fn colors_and_attributes() {
        let mut e = emu(20, 2);
        e.feed(b"\x1b[1;31;48;2;1;2;3mA\x1b[0;7mB\x1b[0m\x1b[44m  \x1b[0m");
        let r = &e.view().lines[0];
        assert_eq!((r[0].fg, r[0].bg, r[0].attrs), (Color::Idx(1), Color::Rgb(1, 2, 3), attr::BOLD));
        assert_eq!(r[1].attrs, attr::REVERSE);
        assert_eq!(r.len(), 4, "colored blanks are not trimmed");
    }

    #[test]
    fn wrapped_rows_are_marked() {
        let mut e = emu(4, 3);
        e.feed(b"abcdef\r\nxy");
        let v = e.view();
        assert_ne!(v.lines[0][3].attrs & attr::WRAPPED, 0);
        assert_eq!(v.lines[1][1].attrs & attr::WRAPPED, 0);
    }

    #[test]
    fn modes_are_reported() {
        let mut e = emu(20, 2);
        assert_eq!(e.view().modes & (mode::ALT_SCREEN | mode::MOUSE_ANY | mode::BRACKETED_PASTE), 0);
        e.feed(b"\x1b[?1049h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[>1u\x1b[?25l");
        let v = e.view();
        for m in [mode::ALT_SCREEN, mode::MOUSE_DRAG, mode::MOUSE_SGR, mode::BRACKETED_PASTE, mode::APP_CURSOR, mode::KITTY_DISAMBIGUATE] {
            assert!(v.modes & m != 0, "mode {m}");
        }
        assert!(!v.cursor.visible);
    }

    #[test]
    fn queries_are_answered() {
        let mut e = emu(20, 2);
        e.feed(b"\x1b[c");
        assert!(e.take_replies().starts_with(b"\x1b[?"), "device attributes");
        e.feed(b"\x1b]11;?\x07");
        assert!(String::from_utf8(e.take_replies()).unwrap().contains("rgb:"), "background color");
        e.feed(b"\x1b[6n");
        assert_eq!(e.take_replies(), b"\x1b[1;1R");
        assert!(e.take_replies().is_empty());
    }

    #[test]
    fn title_and_bell_and_clipboard() {
        let mut e = emu(20, 2);
        e.feed(b"\x1b]0;\xe2\x9c\xb3 fix login\x07");
        assert_eq!(e.title(), "✳ fix login");
        e.feed(b"\x07\x1b]52;c;aGk=\x07");
        let s = e.take_signals();
        assert!(s.bell);
        assert_eq!(s.clipboard.as_deref(), Some("hi"));
        assert!(!e.take_signals().bell);
    }

    #[test]
    fn scrollback_scrolls_and_returns() {
        let mut e = emu(20, 3);
        for i in 0..10 {
            e.feed(format!("line{i}\r\n").as_bytes());
        }
        assert_eq!(text(&e.view().lines[0]), "line8");
        e.scroll(3);
        let v = e.view();
        assert_eq!((text(&v.lines[0]), v.offset), ("line5".into(), 3));
        assert!(!v.cursor.visible, "the cursor is out of view");
        assert_eq!(e.bottom_text(), ["line8", "line9", ""], "detection always reads the live bottom");
        e.scroll_to_bottom();
        assert_eq!(e.view().offset, 0);
    }

    #[test]
    fn resize_reflows() {
        let mut e = emu(20, 4);
        e.feed(b"abcdefghij");
        e.resize(5, 4);
        assert_eq!((e.view().cols, text(&e.view().lines[0])), (5, "fghij".into()));
        e.scroll(1);
        assert_eq!(text(&e.view().lines[0]), "abcde", "what no longer fits is in the history");
        e.resize(0, 0); // clamped, never a panic
        assert!(e.view().cols >= 1);
    }

    #[test]
    fn beat_counts_printables_only() {
        let mut e = emu(80, 4);
        e.feed("\x1b[31mab\x1b[0m\r\n".as_bytes());
        e.feed(b"\x1b]0;title\x07c\x1b[");
        e.feed("1mあ".as_bytes());
        let (n, sample) = e.take_beat();
        assert_eq!((n, sample.as_str()), (4, "abcあ"));
        assert_eq!(e.take_beat().0, 0);
    }

    #[test]
    fn oversized_strings_are_cut_or_dropped() {
        let mut e = emu(20, 2);
        e.feed(format!("\x1b]0;{}\x07", "日".repeat(5000)).as_bytes());
        assert_eq!(e.title().chars().count(), MAX_TITLE);
        e.feed(b"\x1b]0;");
        for _ in 0..200 {
            e.feed(&[b'x'; 64 * 1024]);
        }
        e.feed(b"\x07ok");
        assert_eq!(text(&e.view().lines[0]), "ok", "text after an endless sequence is shown again");
        assert!(e.title().chars().count() <= MAX_TITLE);
        let mut e = emu(20, 2);
        e.feed(format!("a{}", "\u{0301}".repeat(1000)).as_bytes());
        assert!(e.view().lines[0][0].extra.as_ref().unwrap().chars().count() <= MAX_COMBINING);
    }

    #[test]
    fn padding_before_a_wrapped_wide_character_is_marked() {
        let mut e = emu(5, 3);
        e.feed("日本語".as_bytes());
        let v = e.view();
        assert_eq!(v.lines[0][4].attrs, attr::PAD | attr::WRAPPED);
    }

    #[test]
    fn synchronized_output_is_released() {
        let mut e = emu(20, 2);
        e.feed(b"\x1b[?2026hhalf");
        assert!(e.view().lines[0].is_empty(), "held back until the frame is complete");
        e.feed(b"\x1b[?2026l");
        assert_eq!(text(&e.view().lines[0]), "half");
        e.feed(b"\x1b[?2026h!");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(e.flush_stale_sync(), "an app that never ends its frame does not freeze the pane");
        assert_eq!(text(&e.view().lines[0]), "half!");
    }
}
