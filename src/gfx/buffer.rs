//! The frame being composed, and the painter that turns the difference between two frames
//! into terminal output.

use super::color;
use crate::proto::{attr, Cell, Color, Cursor, CursorShape};
use std::fmt::Write;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Buffer {
    pub w: u16,
    pub h: u16,
    cells: Vec<Cell>,
}

impl Buffer {
    pub fn new(w: u16, h: u16) -> Buffer {
        Buffer { w, h, cells: vec![Cell::default(); w as usize * h as usize] }
    }

    fn at(&self, x: u16, y: u16) -> usize {
        y as usize * self.w as usize + x as usize
    }

    pub fn get(&self, x: u16, y: u16) -> &Cell {
        &self.cells[self.at(x, y)]
    }

    /// Raw access. The caller keeps wide characters whole.
    pub fn row_mut(&mut self, y: u16) -> &mut [Cell] {
        let (a, w) = (self.at(0, y), self.w as usize);
        &mut self.cells[a..a + w]
    }

    pub fn fill(&mut self, s: Style) {
        self.cells.fill(Cell { ch: ' ', fg: s.fg, bg: s.bg, attrs: s.attrs, extra: None });
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, s: Style) {
        for yy in y.max(0)..(y + h).min(self.h as i32) {
            for xx in x.max(0)..(x + w).min(self.w as i32) {
                self.put(xx, yy, ' ', s);
            }
        }
    }

    /// Replaces a cell. Out of bounds is ignored; a wide character at the last column too.
    pub fn set(&mut self, x: i32, y: i32, cell: Cell) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let i = self.at(x as u16, y as u16);
        let wide = cell.ch.width() == Some(2);
        if wide && x + 1 >= self.w as i32 {
            return;
        }
        self.unpair(i, x as u16);
        if wide {
            self.unpair(i + 1, x as u16 + 1);
            self.cells[i + 1] = Cell { ch: '\0', fg: Color::Default, bg: cell.bg, attrs: 0, extra: None };
        }
        self.cells[i] = cell;
    }

    /// Blanks the other half of the wide character that cell `i` belongs to.
    fn unpair(&mut self, i: usize, x: u16) {
        if self.cells[i].ch == '\0' && x > 0 {
            self.cells[i - 1].ch = ' ';
            self.cells[i - 1].extra = None;
        } else if x + 1 < self.w && self.cells[i + 1].ch == '\0' {
            self.cells[i + 1].ch = ' ';
        }
    }

    pub fn put(&mut self, x: i32, y: i32, ch: char, s: Style) {
        self.set(x, y, Cell { ch, fg: s.fg, bg: s.bg, attrs: s.attrs, extra: None });
    }

    /// Writes text and returns the columns it used. Stops at the right edge.
    pub fn text(&mut self, x: i32, y: i32, text: &str, s: Style) -> i32 {
        self.write(x, y, text, |_| s)
    }

    /// Like `text`, but keeps the background that is already there.
    pub fn text_over(&mut self, x: i32, y: i32, text: &str, fg: Color, attrs: u16) -> i32 {
        self.write(x, y, text, |under| Style { fg, bg: under, attrs })
    }

    /// Whether the character here takes the next cell, too.
    fn is_wide(&self, x: u16, y: u16) -> bool {
        x + 1 < self.w && self.get(x, y).ch != '\0' && self.get(x + 1, y).ch == '\0'
    }

    fn write(&mut self, x: i32, y: i32, text: &str, style: impl Fn(Color) -> Style) -> i32 {
        let mut at = x;
        let mut last = None;
        for ch in text.chars() {
            let width = ch.width().unwrap_or(0) as i32;
            if width == 0 {
                if let Some(i) = last.filter(|_| !ch.is_control()) {
                    let cell: &mut Cell = &mut self.cells[i];
                    let mut e = cell.extra.take().map(String::from).unwrap_or_default();
                    e.push(ch);
                    cell.extra = Some(e.into());
                }
                continue;
            }
            if at + width > self.w as i32 {
                break;
            }
            if at >= 0 && y >= 0 && y < self.h as i32 {
                let i = self.at(at as u16, y as u16);
                let s = style(self.cells[i].ground());
                self.put(at, y, ch, s);
                last = Some(i);
            } else {
                last = None;
            }
            at += width;
        }
        at - x
    }
}

impl Cell {
    /// The color behind a character put here: half-block pixels blend into one.
    pub fn ground(&self) -> Color {
        match (self.ch, self.fg, self.bg) {
            ('▀' | '▄', Color::Rgb(a, b, c), Color::Rgb(x, y, z)) => {
                let mid = |p: u8, q: u8| ((p as u16 + q as u16) / 2) as u8;
                Color::Rgb(mid(a, x), mid(b, y), mid(c, z))
            }
            _ => self.bg,
        }
    }
}

/// Columns a text takes.
pub fn width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// The start of a text that fits into `max` columns, with `…` where it was cut.
pub fn fit(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 1;
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > max {
            break;
        }
        out.push(c);
    }
    if max > 0 {
        out.push('…');
    }
    out
}

/// Breaks a text into lines of at most `max` columns, between words where it has words.
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0;
    for word in text.split_inclusive(' ') {
        let w = width(word.trim_end());
        if used > 0 && used + w > max && w <= max {
            lines.push(String::new());
            used = 0;
        }
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if used + cw > max {
                if c == ' ' {
                    continue;
                }
                lines.push(String::new());
                used = 0;
            }
            if let Some(l) = lines.last_mut() {
                l.push(c);
            }
            used += cw;
        }
    }
    lines.iter().map(|l| l.trim_end().to_string()).filter(|l| !l.is_empty()).collect()
}

/// What the user's terminal can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    True,
    Palette,
}

pub struct Painter {
    depth: Depth,
    /// What is on the terminal right now. Zero-sized: unknown.
    shown: Buffer,
    pen: Option<Style>,
    cursor: Option<Cursor>,
}

impl Painter {
    pub fn new(depth: Depth) -> Painter {
        Painter { depth, shown: Buffer::new(0, 0), pen: None, cursor: None }
    }

    /// Forget what is on the terminal; the next frame is painted in full.
    pub fn invalidate(&mut self) {
        self.shown = Buffer::new(0, 0);
    }

    /// The bytes that bring the terminal from what it shows to `next`. Colors within
    /// `tolerance` of what is already there are left alone. `cursor: None` hides it.
    pub fn present(&mut self, next: &Buffer, cursor: Option<Cursor>, tolerance: u8) -> Vec<u8> {
        let mut out = String::new();
        if (self.shown.w, self.shown.h) != (next.w, next.h) {
            self.shown = Buffer::new(next.w, next.h);
            // Unlike any cell, so that blanks are painted too: see client::console.
            self.shown.cells.iter_mut().for_each(|c| c.ch = '\u{1}');
            (self.pen, self.cursor) = (None, None);
            out.push_str("\x1b[?25l\x1b[0m\x1b[2J");
        }
        let start = out.len();
        let mut hit = false;
        for y in 0..next.h {
            hit = self.paint_row(next, y, tolerance, hit, &mut out);
        }
        let painted = out.len() > start;
        let hidden = self.cursor.is_none_or(|c| !c.visible);
        if painted && !hidden {
            out.insert_str(start, "\x1b[?25l");
        }
        if let Some(c) = cursor {
            let moved = self.cursor.is_none_or(|o| (o.x, o.y) != (c.x, c.y));
            if painted || moved {
                let _ = write!(out, "\x1b[{};{}H", c.y + 1, c.x + 1);
            }
            if c.visible && self.cursor.is_none_or(|o| o.shape != c.shape || !o.visible) {
                let shape = match c.shape {
                    CursorShape::Block => 2,
                    CursorShape::Underline => 4,
                    CursorShape::Bar => 6,
                };
                let _ = write!(out, "\x1b[{shape} q");
            }
            if c.visible && (painted || hidden) {
                out.push_str("\x1b[?25h");
            } else if !c.visible && !hidden && !painted {
                out.push_str("\x1b[?25l");
            }
        } else if !hidden && !painted {
            out.push_str("\x1b[?25l");
        }
        self.cursor = cursor;
        if out.is_empty() {
            return Vec::new();
        }
        // Synchronized update: terminals that know it show the frame in one go.
        format!("\x1b[?2026h{out}\x1b[?2026l").into_bytes()
    }

    /// Paints what has changed in a row, and its first two cells if something has run into them.
    /// Returns whether this row may have run into the next one.
    fn paint_row(&mut self, next: &Buffer, y: u16, tolerance: u8, hit: bool, out: &mut String) -> bool {
        let row = next.at(0, y)..next.at(0, y) + next.w as usize;
        if !hit && row.clone().all(|i| same(&next.cells[i], &self.shown.cells[i], tolerance)) {
            return false;
        }
        let forced = self.tangled(&next.cells[row.clone()], &self.shown.cells[row], tolerance, hit);
        // Column the terminal's cursor is known to be at.
        let mut at = None;
        let mut x = 0;
        while x < next.w {
            let i = next.at(x, y);
            let wide = next.is_wide(x, y);
            let forced = forced.get(x as usize) == Some(&true);
            if !forced && same(&next.cells[i], &self.shown.cells[i], tolerance) && (!wide || self.shown.cells[i + 1].ch == '\0') {
                x += 1 + wide as u16;
            } else if ambiguous(next.cells[i].ch) {
                x = self.paint_run(next, x, y, out);
                at = None;
            } else {
                x = self.paint_cell(next, x, y, &mut at, out);
            }
        }
        forced.last() == Some(&true) && ambiguous(next.get(next.w - 1, y).ch)
    }

    /// Which cells of a row to paint even if they have not changed; empty if none. Where signs
    /// take two columns, nobody knows where the text of a run is: paint all of it or nothing.
    fn tangled(&self, new: &[Cell], old: &[Cell], tolerance: u8, hit: bool) -> Vec<bool> {
        let w = new.len();
        if !hit && !new.iter().zip(old).any(|(a, b)| ambiguous(a.ch) || ambiguous(b.ch)) {
            return Vec::new();
        }
        let mut forced = vec![false; w];
        forced[..w.min(2)].fill(hit);
        let mut x = 0;
        while x < w {
            // Runs that overlap, before and now, belong together.
            let (from, mut end, mut nexts) = (x, x, [x; 2]);
            while x == from || x < end {
                for (cells, next) in [new, old].into_iter().zip(&mut nexts) {
                    if x >= *next && ambiguous(cells[x].ch) {
                        let reach;
                        (_, *next, reach) = run(cells, x);
                        end = end.max(reach);
                    }
                }
                x += 1;
            }
            if end > from && (from..x).any(|i| forced[i] || !same(&new[i], &old[i], tolerance)) {
                forced[from..x].fill(true);
            }
        }
        forced
    }

    /// Paints a run and returns where to go on. Where signs take two columns they push the text
    /// into the gap behind it, so the blanks there go first.
    fn paint_run(&mut self, next: &Buffer, x: u16, y: u16, out: &mut String) -> u16 {
        let row = next.at(0, y);
        let (end, go_on, _) = run(&next.cells[row..row + next.w as usize], x as usize);
        let (start, mut at, mut pushed) = (x, None, 0);
        let mut x = x;
        while (x as usize) < end {
            let sign = may_grow(next.get(x, y)) as u16;
            pushed += sign;
            let beyond = x + next.is_wide(x, y) as u16 + pushed >= next.w;
            if x == start || beyond {
                // What might end up beyond the edge goes back to where it belongs.
                (at, pushed) = (None, sign);
                for blank in end..go_on {
                    self.paint_cell(next, blank as u16, y, &mut at, out);
                }
                at = None;
            }
            x = self.paint_cell(next, x, y, &mut at, out);
            // Stay behind what has been painted, wherever that is: the place the next character
            // should have may be taken.
            at = Some(x);
        }
        go_on as u16
    }

    /// Paints one character and returns the column after it.
    fn paint_cell(&mut self, next: &Buffer, x: u16, y: u16, at: &mut Option<u16>, out: &mut String) -> u16 {
        let i = next.at(x, y);
        let cell = &next.cells[i];
        let end = x + 1 + next.is_wide(x, y) as u16;
        if *at != Some(x) {
            let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
        }
        self.set_pen(Style { fg: cell.fg, bg: cell.bg, attrs: cell.attrs & !(attr::WRAPPED | attr::PAD) }, out);
        // A sign in the last corner would scroll a console that gives it two columns.
        let corner = end == next.w && y + 1 == next.h && ambiguous(cell.ch);
        out.push(if cell.ch == '\0' || corner { ' ' } else { cell.ch });
        if let Some(e) = &cell.extra {
            out.push_str(e);
        }
        // Terminals disagree about the width of some characters; do not rely on it.
        *at = (!width_varies(cell)).then_some(end);
        for x in x..end {
            let i = next.at(x, y);
            self.shown.cells[i] = next.cells[i].clone();
        }
        end
    }

    fn set_pen(&mut self, s: Style, out: &mut String) {
        if self.pen == Some(s) {
            return;
        }
        let mut codes = String::new();
        let old = match self.pen {
            Some(p) if p.attrs == s.attrs => p,
            _ => {
                codes.push_str("0;");
                for (bit, code) in [
                    (attr::BOLD, "1;"),
                    (attr::DIM, "2;"),
                    (attr::ITALIC, "3;"),
                    (attr::UNDERLINE, "4;"),
                    (attr::UNDERCURL, "4:3;"),
                    (attr::REVERSE, "7;"),
                    (attr::HIDDEN, "8;"),
                    (attr::STRIKE, "9;"),
                ] {
                    if s.attrs & bit != 0 {
                        codes.push_str(code);
                    }
                }
                Style::default()
            }
        };
        if old.fg != s.fg {
            self.color(&mut codes, s.fg, 30);
        }
        if old.bg != s.bg {
            self.color(&mut codes, s.bg, 40);
        }
        if codes.ends_with(';') {
            codes.pop();
        }
        let _ = write!(out, "\x1b[{codes}m");
        self.pen = Some(s);
    }

    fn color(&self, out: &mut String, c: Color, base: u8) {
        let _ = match c {
            Color::Default => write!(out, "{};", base + 9),
            Color::Idx(i @ 0..=7) => write!(out, "{};", base + i),
            Color::Idx(i @ 8..=15) => write!(out, "{};", base + 60 + i - 8),
            Color::Idx(i) => write!(out, "{};5;{i};", base + 8),
            Color::Rgb(r, g, b) if self.depth == Depth::True => write!(out, "{};2;{r};{g};{b};", base + 8),
            Color::Rgb(r, g, b) => write!(out, "{};5;{};", base + 8, color::to_palette(r, g, b)),
        };
    }
}

fn same(a: &Cell, b: &Cell, tolerance: u8) -> bool {
    if tolerance == 0 {
        return a == b;
    }
    let near = |a: Color, b: Color| match (a, b) {
        (Color::Rgb(r, g, b), Color::Rgb(x, y, z)) => r.abs_diff(x) <= tolerance && g.abs_diff(y) <= tolerance && b.abs_diff(z) <= tolerance,
        _ => a == b,
    };
    a.ch == b.ch && a.attrs == b.attrs && a.extra == b.extra && near(a.bg, b.bg) && (a.ch == ' ' && a.attrs == 0 || near(a.fg, b.fg))
}

/// The text from a sign on, up to a line, or to a gap with room for the columns it might gain:
/// where it ends, where what follows starts, and how far it might reach.
fn run(cells: &[Cell], x: usize) -> (usize, usize, usize) {
    let (mut end, mut reach) = (x, x);
    loop {
        reach = cells.len().min(reach + 1 + may_grow(&cells[end]) as usize);
        end += 1;
        if cells[end..reach].iter().all(|c| c.ch == ' ') {
            return (end, reach, reach);
        }
        if matches!(cells[end].ch, '─'..='▟') {
            return (end, end, reach);
        }
    }
}

/// Signs like `●`, `→` and `…`, to which consoles with a Japanese font give two columns.
/// So do they to Greek and Cyrillic, which `width_cjk` leaves out. Lines and blocks stay
/// narrow there, and the top screen is made of them.
fn ambiguous(ch: char) -> bool {
    match ch {
        ..='~' | '─'..='▟' => false,
        '\u{391}'..='\u{3C9}' | '\u{401}'..='\u{451}' => true,
        _ => ch.width() == Some(1) && ch.width_cjk() == Some(2),
    }
}

/// Whether some terminals give it a column more than we do.
fn may_grow(c: &Cell) -> bool {
    ambiguous(c.ch) || width_varies(c)
}

fn width_varies(c: &Cell) -> bool {
    c.extra.is_some() || matches!(c.ch, '\u{2300}'..='\u{23FF}' | '\u{2600}'..='\u{27BF}' | '\u{2B00}'..='\u{2BFF}' | '\u{E000}'..='\u{F8FF}' | '\u{1F000}'..)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{attr, Color, Cursor, CursorShape};
    use crate::server::emulator::Emulator;

    const RED: Style = Style { fg: Color::Rgb(255, 0, 0), bg: Color::Default, attrs: 0 };

    /// Our own emulator stands in for the user's terminal.
    struct Outer(Emulator, Painter);
    impl Outer {
        fn new(w: u16, h: u16) -> Outer {
            Outer(Emulator::new(w, h, 0), Painter::new(Depth::True))
        }
        fn show(&mut self, b: &Buffer) -> usize {
            let bytes = self.1.present(b, None, 0);
            self.0.feed(&bytes);
            bytes.len()
        }
        fn assert_shows(&self, b: &Buffer) {
            let v = self.0.view();
            for y in 0..b.h {
                let mut row = v.lines[y as usize].clone();
                row.resize(b.w as usize, Default::default());
                for x in 0..b.w {
                    assert_eq!(row[x as usize], *b.get(x, y), "cell {x},{y}");
                }
            }
        }
    }

    #[test]
    fn text_is_clipped_and_wide_aware() {
        let mut b = Buffer::new(6, 2);
        assert_eq!(b.text(1, 0, "日本語", RED), 4, "the third character would stick out");
        assert_eq!((b.get(1, 0).ch, b.get(2, 0).ch, b.get(3, 0).ch, b.get(5, 0).ch), ('日', '\0', '本', ' '));
        b.text(0, 5, "off screen", RED);
        b.text(9, 0, "off screen", RED);
    }

    #[test]
    fn text_wraps_between_words_and_wide_characters() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("README を更新しました", 10), ["README を", "更新しまし", "た"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert!(wrap("", 5).is_empty() && wrap("日本", 1).len() <= 2);
        for line in wrap("混ぜた mixed テキスト text を折り返す", 9) {
            assert!(width(&line) <= 9);
        }
    }

    #[test]
    fn overwriting_half_of_a_wide_char_clears_the_other() {
        let mut b = Buffer::new(6, 1);
        b.text(0, 0, "日本", RED);
        b.text(1, 0, "x", RED);
        assert_eq!((b.get(0, 0).ch, b.get(1, 0).ch, b.get(2, 0).ch), (' ', 'x', '本'));
        b.text(2, 0, "y", RED);
        assert_eq!((b.get(2, 0).ch, b.get(3, 0).ch), ('y', ' '));
    }

    /// Pseudo-random edits of a buffer of 40 x 10.
    fn scribble(b: &mut Buffer, rng: &mut crate::gfx::rng::Rng) {
        let words = ["a", "xyz ", "日本", "が\u{3099}", "▀▄", "ﾈｵ", "—", "✻ go", "● ", "↑↓", "…", "──", "→e\u{301}x", "★ok", "●✓z"];
        for _ in 0..rng.below(12) {
            let style = Style {
                fg: [Color::Default, Color::Idx(3), Color::Idx(200), Color::Rgb(9, 200, 30)][rng.below(4)],
                bg: [Color::Default, Color::Idx(12), Color::Rgb(1, 2, 3)][rng.below(3)],
                attrs: [0, attr::BOLD, attr::UNDERLINE | attr::ITALIC, attr::REVERSE | attr::DIM][rng.below(4)],
            };
            b.text(rng.below(40) as i32, rng.below(10) as i32, words[rng.below(words.len())], style);
        }
    }

    #[test]
    fn diff_replay_matches_buffer() {
        // Replayed through a terminal, the edits must always end up identical.
        let mut rng = crate::gfx::rng::Rng::new(7);
        let mut o = Outer::new(40, 10);
        let mut b = Buffer::new(40, 10);
        for _ in 0..300 {
            scribble(&mut b, &mut rng);
            b.text(39, 9, " ", Style::default()); // no sign is painted there
            o.show(&b);
            o.assert_shows(&b);
        }
    }

    /// Consoles with a Japanese font give these two columns...
    const SIGNS: &[char] = &['●', '↑', '↓', '→', '…', '—', 'Д', 'а', '★'];
    /// ...and some terminals these.
    const EMOJI: &[char] = &['✓', '❤'];

    /// What is shown where these characters take two columns.
    fn show_wide(o: &mut Outer, b: &Buffer, wide: &[char]) -> Vec<Vec<Cell>> {
        let bytes = String::from_utf8(o.1.present(b, None, 0)).unwrap();
        o.0.feed(bytes.replace(wide, "国").as_bytes());
        o.0.view().lines.clone()
    }

    #[test]
    fn nothing_is_left_behind_where_signs_take_two_columns() {
        let mut rng = crate::gfx::rng::Rng::new(7);
        let mut o = Outer::new(40, 10);
        let mut b = Buffer::new(40, 10);
        for round in 0..300 {
            scribble(&mut b, &mut rng);
            let (after_edits, afresh) = (show_wide(&mut o, &b, SIGNS), show_wide(&mut Outer::new(40, 10), &b, SIGNS));
            for (y, (a, b)) in after_edits.iter().zip(&afresh).enumerate() {
                let chars = |r: &[Cell]| r.iter().map(|c| (c.ch, c.fg, c.bg)).collect::<Vec<_>>();
                assert_eq!(chars(a), chars(b), "round {round}, row {y}");
            }
            for (x, y) in (0..400).map(|i| (i % 40, i / 40)) {
                let line = b.get(x, y).ch;
                if matches!(line, '─'..='▟') {
                    assert_eq!(after_edits[y as usize][x as usize].ch, line, "round {round}: {x},{y}");
                }
            }
        }
    }

    #[test]
    fn signs_that_take_two_columns_hide_no_text() {
        let mut b = Buffer::new(24, 8);
        b.text(0, 0, "● ann  設定→保存 ok", RED);
        b.text(0, 1, "●3/10  a…", RED);
        b.text(0, 2, "↑↓… を  ok", RED);
        b.text(0, 3, "→Да  ok", RED);
        b.text(0, 4, "→→abcdefghijklmnopqrstu", RED);
        // Nor where terminals disagree about other characters as well.
        b.text(0, 5, "●e\u{301}b  ok", RED);
        b.text(0, 6, "★ab  ok", RED);
        b.text(0, 7, "→✓❤\u{fe0f}b   ok", RED);
        let rows = show_wide(&mut Outer::new(24, 8), &b, SIGNS);
        let text = |r: &[Cell]| r.iter().map(|c| c.ch).filter(|c| *c != '\0').collect::<String>().trim_end().to_string();
        assert_eq!([0, 1, 2, 3].map(|y| text(&rows[y])), ["国ann  設定国保存ok", "国3/10 a国", "国国国 を  ok", "国国国  ok"]);
        assert!(rows[4].get(23).is_none_or(|c| c.ch == ' '), "pushed beyond its end");
        assert_eq!([5, 6, 7].map(|y| text(&rows[y])), ["国eb ok", "国ab ok", "国✓❤b  ok"]);
        // The other way round, and next to what has been there before.
        for (after, shown) in [("→❤b   ok", "→国b  ok......"), ("→❤✓bcd   ok  ", "→国国bcd ok  .")] {
            let (mut o, mut b) = (Outer::new(14, 1), Buffer::new(14, 1));
            b.text(0, 0, "..............", RED);
            show_wide(&mut o, &b, EMOJI);
            b.text(0, 0, after, RED);
            assert_eq!(text(&show_wide(&mut o, &b, EMOJI)[0]), shown);
        }
    }

    #[test]
    fn a_sign_in_the_last_corner_does_not_scroll() {
        let mut o = Outer::new(8, 3);
        let mut b = Buffer::new(8, 3);
        b.text(0, 0, "top", RED);
        for text in ["→→→", "x→→", "  →"] {
            b.text(5, 2, text, RED);
            assert_eq!(show_wide(&mut o, &b, SIGNS)[0].iter().map(|c| c.ch).collect::<String>().trim_end(), "top", "{text}");
        }
    }

    #[test]
    fn diff_only_emits_changes() {
        let mut o = Outer::new(80, 24);
        let mut b = Buffer::new(80, 24);
        b.fill(Style { bg: Color::Rgb(10, 0, 20), ..RED });
        let full = o.show(&b);
        assert!(o.show(&b) == 0, "an unchanged frame costs nothing");
        b.text(3, 3, "hi", RED);
        let small = o.show(&b);
        assert!(small < 80 && full > 1500, "{small} vs {full}");
    }

    #[test]
    fn tolerance_skips_imperceptible_changes_without_drifting() {
        let mut p = Painter::new(Depth::True);
        let mut b = Buffer::new(4, 1);
        let shade = |v| Style { bg: Color::Rgb(v, v, v), ..Style::default() };
        b.fill(shade(100));
        p.present(&b, None, 5);
        b.fill(shade(104));
        assert!(p.present(&b, None, 5).is_empty());
        b.fill(shade(108));
        assert!(!p.present(&b, None, 5).is_empty(), "compared with what is on screen, not with the last frame");
    }

    #[test]
    fn a_full_frame_has_its_blanks_too() {
        let s = String::from_utf8(Painter::new(Depth::True).present(&Buffer::new(4, 2), None, 0)).unwrap();
        assert_eq!(s.matches(' ').count(), 8, "{s:?}");
    }

    #[test]
    fn resize_repaints_everything() {
        let mut o = Outer::new(10, 3);
        let mut b = Buffer::new(10, 3);
        b.text(0, 0, "abc", RED);
        o.show(&b);
        o.0.resize(12, 4);
        o.0.feed(b"garbage");
        let mut b = Buffer::new(12, 4);
        b.text(1, 1, "abc", RED);
        o.show(&b);
        o.assert_shows(&b);
    }

    #[test]
    fn cursor_follows_even_when_hidden() {
        let mut o = Outer::new(10, 3);
        let b = Buffer::new(10, 3);
        let at = |x, visible| Some(Cursor { x, y: 1, visible, shape: CursorShape::Bar });
        let bytes = o.1.present(&b, at(4, true), 0);
        o.0.feed(&bytes);
        assert_eq!(o.0.view().cursor, at(4, true).unwrap());
        let bytes = o.1.present(&b, at(5, false), 0);
        o.0.feed(&bytes);
        let c = o.0.view().cursor;
        assert_eq!((c.x, c.y, c.visible), (5, 1, false), "input methods open their window here");
        assert!(o.1.present(&b, at(5, false), 0).is_empty());
    }

    #[test]
    fn limited_terminals_get_palette_colors() {
        let mut p = Painter::new(Depth::Palette);
        let mut b = Buffer::new(2, 1);
        b.text(0, 0, "x", RED);
        let s = String::from_utf8(p.present(&b, None, 0)).unwrap();
        assert!(s.contains("38;5;196") && !s.contains("38;2;"), "{s:?}");
    }
}
