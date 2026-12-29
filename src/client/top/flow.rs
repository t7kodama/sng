//! What the agents say, on its way into the core: their real output, letter by letter,
//! spiraling in and torn into light.
use super::hole::Hole;
use crate::client::theme::{rgb, Rgb};
use crate::gfx::buffer::Buffer;
use crate::gfx::color::mix;
use crate::gfx::pixels::{blend, dim, light, Light, Pixels};
use crate::proto::attr;

/// A path from a card into the hole: straight at first, then around with the disk.
#[derive(Clone, Copy)]
pub struct Path {
    r: f32,
    angle: f32,
    cx: f32,
    cy: f32,
    end: f32,
    /// Radians it circles the hole on its way.
    twist: f32,
}

impl Path {
    pub fn new(hole: &Hole, x: f32, y: f32) -> Path {
        let (dx, dy) = (x - hole.cx, y - hole.cy);
        Path { r: (dx * dx + dy * dy).sqrt(), angle: dy.atan2(dx), cx: hole.cx, cy: hole.cy, end: hole.shadow() * 1.25, twist: 3.4 }
    }

    /// The same fall with a different ending, so that not everything ends in one spot.
    pub fn varied(mut self, a: f32, b: f32) -> Path {
        self.twist = 1.6 + 4.4 * a;
        self.end *= 0.95 + 0.75 * b;
        self
    }

    /// Position at `t` (0 at the card, 1 at the horizon).
    pub fn at(&self, t: f32) -> (f32, f32) {
        let fall = t.powf(1.55);
        let r = self.r + (self.end - self.r) * fall;
        let a = self.angle - self.twist * t.powf(3.2);
        // Sinks into the plane of the disk.
        let flat = 1.0 - 0.80 * t.powf(1.8);
        (self.cx + a.cos() * r, self.cy + a.sin() * r * flat)
    }
}

struct Mote {
    path: Path,
    t: f32,
    speed: f32,
    glyph: char,
    color: Rgb,
    /// Seconds until it leaves.
    wait: f32,
    strong: bool,
}

#[derive(Default)]
pub struct Flow {
    motes: Vec<Mote>,
}

impl Flow {
    pub fn len(&self) -> usize {
        self.motes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.motes.is_empty()
    }

    /// Sends a run of characters along one path, spaced so that it can still be read as
    /// it leaves the card.
    pub fn send(&mut self, path: Path, text: &[char], color: Rgb, seconds: f32, strong: bool) {
        // Flying right, the last letter has to go first.
        let rightward = path.at(0.1).0 > path.at(0.0).0;
        // Time to cover one cell at the start of the path.
        let (a, b) = (path.at(0.12), path.at(0.17));
        let pace = ((b.0 - a.0).abs().max((b.1 - a.1).abs() * 0.6) / 0.05 / seconds).max(6.0);
        let mut at = 0.0;
        let n = text.len();
        for i in 0..n {
            let c = if rightward { text[n - 1 - i] } else { text[i] };
            self.motes.push(Mote { path, t: 0.0, speed: 1.0 / seconds, glyph: c, color, wait: at, strong });
            at += crate::gfx::buffer::width(c.encode_utf8(&mut [0; 4])).max(1) as f32 / pace;
        }
    }

    /// One character from anywhere, without company.
    pub fn drop_in(&mut self, path: Path, glyph: char, color: Rgb, seconds: f32, wait: f32) {
        self.motes.push(Mote { path, t: 0.0, speed: 1.0 / seconds, glyph, color, wait, strong: true });
    }

    /// Returns how much was swallowed.
    pub fn update(&mut self, dt: f32) -> usize {
        for m in &mut self.motes {
            if m.wait > 0.0 {
                m.wait -= dt;
            } else {
                m.t += m.speed * dt;
            }
        }
        let before = self.motes.len();
        self.motes.retain(|m| m.t < 1.0);
        before - self.motes.len()
    }

    pub fn draw_light(&self, p: &mut Pixels) {
        for m in self.motes.iter().filter(|m| m.wait <= 0.0) {
            let base = light(m.color);
            let heat = ((m.t - 0.45) / 0.5).clamp(0.0, 1.0);
            let c = blend(base, [0.9, 1.0, 1.0], heat);
            let tail = 0.012 + 0.060 * m.t * m.t;
            let gain = (if m.strong { 0.40 } else { 0.14 }) + 0.34 * heat;
            // Falling faster and faster, a letter becomes a line.
            let steps = if m.t > 0.55 { 4 } else { 2 };
            let mut from = m.path.at((m.t - tail).max(0.0));
            for s in 1..=steps {
                let to = m.path.at((m.t - tail * (1.0 - s as f32 / steps as f32)).max(0.0));
                let f = s as f32 / steps as f32;
                p.streak(from, to, dim(c, gain * (f - 1.0 / steps as f32) * 0.6), dim(c, gain * f * 0.6));
                from = to;
            }
        }
    }

    pub fn draw_glyphs(&self, b: &mut Buffer) {
        for m in self.motes.iter().filter(|m| m.wait <= 0.0 && m.t < 0.80) {
            let (x, y) = m.path.at(m.t);
            let glow = if m.strong { 0.55 } else { 0.12 } + 0.6 * m.t;
            let c = mix(m.color, (255, 255, 255), glow);
            let c = if m.strong { c } else { mix((0, 0, 0), c, 0.55 + 0.45 * m.t) };
            b.text_over(x as i32, (y / 2.0) as i32, m.glyph.encode_utf8(&mut [0; 4]), rgb(c), if m.strong { attr::BOLD } else { 0 });
        }
    }
}

/// The faint channel between a card and the core, with light running along it.
pub fn channel(p: &mut Pixels, path: &Path, time: f32, level: f32, color: Light, broken: bool) {
    const N: usize = 40;
    let mut from = path.at(0.0);
    for i in 1..=N {
        let t = i as f32 / N as f32 * 0.93;
        let to = path.at(t);
        let c = if broken {
            // Nothing gets through: dashes, breathing.
            if (i / 2) % 2 == 0 {
                0.0
            } else {
                0.20 + 0.14 * (time * 5.0).sin()
            }
        } else {
            let wave = ((t * 5.0 - time * (0.5 + 1.1 * level)).rem_euclid(1.0) - 0.5).abs() * 2.0;
            0.035 + 0.05 * level + 0.34 * level * wave.powi(10)
        };
        // Lost in the glow of the disk before it gets there.
        let c = c * ((0.86 - t) / 0.35).clamp(0.0, 1.0);
        if c > 0.0 {
            p.streak(from, to, dim(color, c), dim(color, c));
        }
        from = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_stay_faint() {
        let hole = Hole::new(120, 60);
        for time in [0.0, 1.0, 7.3, 1000.0] {
            for broken in [false, true] {
                let mut p = Pixels::default();
                p.resize(120, 60);
                channel(&mut p, &Path::new(&hole, 10.0, 10.0), time, 1.0, [1.0; 3], broken);
                let peak = p.data.iter().map(|c| c[0]).fold(0.0, f32::max);
                assert!(peak > 0.02 && peak < 0.9, "{peak} at {time}");
            }
        }
    }

    #[test]
    fn text_can_be_read_as_it_leaves() {
        let hole = Hole::new(200, 100);
        for (x, word) in [(20.0, "hello"), (180.0, "hello")] {
            let mut f = Flow::default();
            f.send(Path::new(&hole, x, 50.0), &word.chars().collect::<Vec<_>>(), (255, 255, 255), 2.0, true);
            for _ in 0..20 {
                f.update(0.03);
            }
            let mut b = Buffer::new(200, 50);
            f.draw_glyphs(&mut b);
            let seen: String = (0..50).flat_map(|y| (0..200).map(move |x| (x, y))).map(|(x, y)| b.get(x, y).ch).filter(|c| *c != ' ').collect();
            assert_eq!(seen, word, "from x {x}");
        }
    }
}
