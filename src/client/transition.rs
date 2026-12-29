//! Diving from a card into its terminal, and surfacing again. Purely a picture: keys go
//! to the terminal from the first moment.
use super::theme::{self, rgb};
use super::top::sky::random_glyph;
use crate::gfx::buffer::Buffer;
use crate::gfx::color::{mix, scale};
use crate::gfx::rng::Rng;
use crate::layout::Rect;
use crate::proto::*;

/// Seconds. Long enough to be felt, too short to wait for.
const DIVE: f32 = 0.30;
const SURFACE: f32 = 0.24;
const SLIDE: f32 = 0.14;

pub struct Transition {
    card: Rect,
    t: f32,
    kind: Kind,
    rng: Rng,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Dive,
    Surface,
    Slide,
}

impl Transition {
    pub fn dive(card: Rect) -> Transition {
        Transition { card, t: 0.0, kind: Kind::Dive, rng: Rng::new(card.x as u64 * 7919 + card.y as u64) }
    }

    pub fn surface(card: Rect) -> Transition {
        Transition { kind: Kind::Surface, ..Transition::dive(card) }
    }

    /// From one terminal to the next, below the status line.
    pub fn slide() -> Transition {
        Transition { kind: Kind::Slide, ..Transition::dive(Rect::default()) }
    }

    pub fn is_slide(&self) -> bool {
        self.kind == Kind::Slide
    }

    /// `out` holds the new terminal, which pushes the old one out to the left.
    pub fn draw_slide(&self, old: &Buffer, out: &mut Buffer) {
        if (old.w, old.h) != (out.w, out.h) || out.w < 4 {
            return;
        }
        let t = 1.0 - (1.0 - self.t.clamp(0.0, 1.0)).powi(3);
        let shift = (out.w as f32 * t) as usize;
        let w = out.w as usize;
        for y in super::termview::BAND..out.h {
            let row = out.row_mut(y);
            let mut next: Vec<Cell> = (shift..w).map(|x| old.get(x as u16, y).clone()).chain(row[..shift].iter().cloned()).collect();
            // Halves of wide characters at the seam and the edges.
            for i in [0, w - shift] {
                if next.get(i).is_some_and(|c| c.ch == '\0') {
                    next[i] = Cell::default();
                }
            }
            for i in [w - shift, w] {
                if i > 0 && next.get(i).is_none_or(|c| c.ch != '\0') && wide(&next[i - 1]) {
                    next[i - 1] = Cell::default();
                }
            }
            if shift > 0 && shift < w {
                next[w - shift] = Cell { ch: '▏', fg: rgb(theme::GREEN), ..Cell::default() };
                if next.get(w - shift + 1).is_some_and(|c| c.ch == '\0') {
                    next[w - shift + 1] = Cell::default();
                }
            }
            row.clone_from_slice(&next);
        }
    }

    pub fn advance(&mut self, dt: f32) {
        self.t += dt / match self.kind {
            Kind::Dive => DIVE,
            Kind::Surface => SURFACE,
            Kind::Slide => SLIDE,
        };
    }

    pub fn done(&self) -> bool {
        self.t >= 1.0
    }

    /// How far the window is open: 0 the card, 1 the whole screen.
    fn open(&self) -> f32 {
        let t = self.t.clamp(0.0, 1.0);
        if self.kind == Kind::Dive {
            // Hesitates, then falls.
            t * t * (3.0 - 2.0 * t) * t.sqrt()
        } else {
            1.0 - (1.0 - (1.0 - t).powi(3))
        }
    }

    /// `out` holds the top screen; the terminal appears through a window in it.
    pub fn draw(&mut self, terminal: &Buffer, out: &mut Buffer) {
        if (terminal.w, terminal.h) != (out.w, out.h) || out.w == 0 || out.h == 0 {
            return;
        }
        let o = self.open();
        let to = |a: u16, b: u16| a as f32 + (b as f32 - a as f32) * o;
        let c = self.card;
        let (x0, y0) = (to(c.x, 0), to(c.y, 0));
        let (x1, y1) = (to(c.x + c.w, out.w), to(c.y + c.h, out.h));
        let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        for y in 0..out.h {
            for x in 0..out.w {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                // Cells to the edge of the window; positive inside.
                let inside = (fx - x0).min(x1 - fx).min((fy - y0) * 2.0).min((y1 - fy) * 2.0);
                let (px, py) = (x as i32, y as i32);
                if inside > 3.0 || (inside > 0.0 && self.rng.unit() < inside / 3.0) {
                    let cell = terminal.get(x, y);
                    // A wide character comes whole or not at all.
                    let whole = cell.ch != '\0' && !(x + 1 < out.w && terminal.get(x + 1, y).ch == '\0' && inside < 4.0);
                    if whole {
                        out.set(px, py, cell.clone());
                    } else if cell.ch != '\0' {
                        out.put(px, py, ' ', Default::default());
                    }
                } else if inside > -0.5 {
                    // The rim is made of characters that have not decided yet.
                    let heat = 1.0 - (inside / 3.0).clamp(0.0, 1.0);
                    let g = random_glyph(&mut self.rng);
                    out.text_over(px, py, g.encode_utf8(&mut [0; 4]), rgb(mix(theme::CYAN, theme::WHITE, heat)), attr::BOLD);
                } else {
                    // Outside, space rushes past, away from where we fall.
                    let (dx, dy) = (fx - mx, (fy - my) * 2.0);
                    let r = (dx * dx + dy * dy).sqrt();
                    let ray = ((dy.atan2(dx) * 23.0).sin() * 43758.547).fract().abs();
                    let run = (r * 0.07 - self.t * 5.0 * if self.kind == Kind::Dive { 1.0 } else { -1.0 } + ray * 7.0).rem_euclid(1.0);
                    let near = 1.0 - (o * 0.55);
                    let cell = out.get(x, y).clone();
                    let dimmed = Cell { fg: shade(cell.fg, near), bg: shade(cell.bg, near), ..cell };
                    out.row_mut(y)[x as usize] = dimmed;
                    if ray > 0.80 && run > 0.72 && o > 0.04 {
                        let s = if dx.abs() > dy.abs() * 1.6 { "─" } else if dy.abs() > dx.abs() * 1.6 { "│" } else if dx * dy > 0.0 { "╲" } else { "╱" };
                        out.text_over(px, py, s, rgb(scale(theme::WHITE, 0.25 + 0.7 * (run - 0.72) / 0.28)), 0);
                    }
                }
            }
        }
    }
}

fn wide(c: &Cell) -> bool {
    unicode_width::UnicodeWidthChar::width(c.ch) == Some(2)
}

fn shade(c: Color, f: f32) -> Color {
    match c {
        Color::Rgb(r, g, b) => rgb(scale((r, g, b), f)),
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::buffer::Style;

    fn screens() -> (Buffer, Buffer) {
        let mut top = Buffer::new(80, 24);
        top.fill(Style { bg: Color::Rgb(1, 2, 3), ..Style::default() });
        let mut term = Buffer::new(80, 24);
        for y in 0..24 {
            term.text(0, y, &"端末 terminal ".repeat(6), Style::default());
        }
        (top, term)
    }

    #[test]
    fn dive_finishes_within_350ms() {
        for mut t in [Transition::dive(Rect { x: 5, y: 5, w: 20, h: 6 }), Transition::surface(Rect { x: 5, y: 5, w: 20, h: 6 })] {
            t.advance(0.35);
            assert!(t.done());
        }
    }

    #[test]
    fn it_ends_exactly_on_the_terminal() {
        let (top, term) = screens();
        let mut t = Transition::dive(Rect { x: 5, y: 5, w: 20, h: 6 });
        t.t = 0.999_9;
        let mut out = top.clone();
        t.draw(&term, &mut out);
        // All but the rim, which lies on the edge of the screen.
        for y in 3..21 {
            for x in 6..74 {
                assert_eq!(out.get(x, y).ch, term.get(x, y).ch, "{x},{y}");
            }
        }
    }

    #[test]
    fn it_starts_from_the_top_screen() {
        let (top, term) = screens();
        let mut out = top.clone();
        Transition::dive(Rect { x: 5, y: 5, w: 20, h: 6 }).draw(&term, &mut out);
        assert_eq!(out.get(70, 20), top.get(70, 20));
    }

    #[test]
    fn wide_characters_are_never_torn() {
        let (top, term) = screens();
        for i in 0..40 {
            let mut t = Transition::dive(Rect { x: 30, y: 10, w: 20, h: 6 });
            t.t = i as f32 / 40.0;
            let mut out = top.clone();
            t.draw(&term, &mut out);
            for y in 0..24 {
                for x in 0..80 {
                    let wide = unicode_width::UnicodeWidthChar::width(out.get(x, y).ch) == Some(2);
                    if wide {
                        assert_eq!(out.get(x + 1, y).ch, '\0', "{x},{y}");
                    } else if out.get(x, y).ch == '\0' {
                        assert!(x > 0 && unicode_width::UnicodeWidthChar::width(out.get(x - 1, y).ch) == Some(2), "orphan at {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn sliding_never_tears_wide_characters() {
        let (_, term) = screens();
        let mut old = Buffer::new(80, 24);
        for y in 0..24 {
            old.text(1, y, &"漢字ばかり".repeat(8), Style::default());
        }
        for i in 0..=30 {
            let mut t = Transition::slide();
            t.t = i as f32 / 30.0;
            let mut out = term.clone();
            t.draw_slide(&old, &mut out);
            for y in 0..24 {
                for x in 0..80 {
                    let second = x + 1 < 80 && out.get(x + 1, y).ch == '\0';
                    assert_eq!(wide(out.get(x, y)), second, "{i}: {x},{y}");
                }
            }
        }
        let mut t = Transition::slide();
        t.t = 1.0;
        let mut out = term.clone();
        t.draw_slide(&old, &mut out);
        assert_eq!(out, term);
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        for (w, h) in [(0, 0), (1, 1), (3, 2)] {
            let mut t = Transition::dive(Rect { x: 0, y: 0, w: 50, h: 50 });
            t.advance(0.1);
            t.draw(&Buffer::new(w, h), &mut Buffer::new(w, h));
            t.draw(&Buffer::new(9, 9), &mut Buffer::new(w, h));
        }
    }
}
