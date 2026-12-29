//! A canvas of light: two square-ish pixels per terminal cell, added up in floating point
//! and shown with half blocks.
use super::buffer::Buffer;
use crate::proto::{Cell, Color};

pub type Light = [f32; 3];

pub fn dim(c: Light, f: f32) -> Light {
    [c[0] * f, c[1] * f, c[2] * f]
}

pub fn blend(a: Light, b: Light, t: f32) -> Light {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

pub fn light(c: (u8, u8, u8)) -> Light {
    [c.0 as f32 / 255.0, c.1 as f32 / 255.0, c.2 as f32 / 255.0]
}

#[derive(Default)]
pub struct Pixels {
    pub w: usize,
    pub h: usize,
    pub data: Vec<Light>,
    scratch: Vec<Light>,
}

impl Pixels {
    pub fn resize(&mut self, w: usize, h: usize) {
        (self.w, self.h) = (w, h);
        self.data.resize(w * h, [0.0; 3]);
    }

    pub fn clear(&mut self, c: Light) {
        self.data.fill(c);
    }

    pub fn add(&mut self, x: i32, y: i32, c: Light) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let p = &mut self.data[y as usize * self.w + x as usize];
            for k in 0..3 {
                p[k] += c[k];
            }
        }
    }

    pub fn get(&self, x: i32, y: i32) -> Light {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.data[y as usize * self.w + x as usize]
        } else {
            [0.0; 3]
        }
    }

    /// A point of light between pixels: spread over the four around it, so it glides.
    pub fn splat(&mut self, x: f32, y: f32, c: Light) {
        let (x, y) = (x - 0.5, y - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        for (dx, dy, f) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            self.add(ix + dx, iy + dy, dim(c, f));
        }
    }

    /// Like `splat`, but gathered in the nearest pixel: small and crisp.
    pub fn spark(&mut self, x: f32, y: f32, c: Light) {
        let (x, y) = (x - 0.5, y - 0.5);
        let sharp = |f: f32| f * f * f / (f * f * f + (1.0 - f).powi(3));
        let (fx, fy) = (sharp(x - x.floor()), sharp(y - y.floor()));
        self.splat(x.floor() + fx + 0.5, y.floor() + fy + 0.5, c);
    }

    /// A line that fades from `a` (light `from`) to `b` (light `to`).
    pub fn streak(&mut self, a: (f32, f32), b: (f32, f32), from: Light, to: Light) {
        let len = (b.0 - a.0).abs().max((b.1 - a.1).abs());
        let n = (len.ceil() as usize).clamp(1, 400);
        // The same light per pixel however short the piece, so that a curve made of many
        // pieces is as bright as one long line.
        let share = (len / n as f32).clamp(0.05, 1.0);
        for i in 0..n {
            let t = (i as f32 + 0.5) / n as f32;
            self.splat(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, dim(blend(from, to, t), share));
        }
    }

    /// A circle outline of the given thickness; `squash` flattens it.
    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, thick: f32, squash: f32, c: Light) {
        let reach = r + thick * 2.0;
        let (x0, x1) = ((cx - reach).max(0.0) as i32, (cx + reach).min(self.w as f32) as i32);
        let (y0, y1) = ((cy - reach * squash).max(0.0) as i32, (cy + reach * squash).min(self.h as f32) as i32);
        for y in y0..y1 {
            let dy = (y as f32 + 0.5 - cy) / squash;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let off = ((dx * dx + dy * dy).sqrt() - r) / thick;
                if off.abs() < 2.0 {
                    self.add(x, y, dim(c, (-off * off * 1.5).exp()));
                }
            }
        }
    }

    /// Lets bright areas glow into their surroundings.
    pub fn bloom(&mut self, threshold: f32, amount: f32) {
        // Half resolution is plenty for something blurry, and four times cheaper.
        let (w, h) = (self.w / 2, self.h / 2);
        if w < 2 || h < 2 {
            return;
        }
        let mut a = std::mem::take(&mut self.scratch);
        a.clear();
        a.resize(w * h * 2, [0.0; 3]);
        let (small, tmp) = a.split_at_mut(w * h);
        for y in 0..h {
            for x in 0..w {
                let i = y * 2 * self.w + x * 2;
                let mut s = [0.0; 3];
                for j in [i, i + 1, i + self.w, i + self.w + 1] {
                    for k in 0..3 {
                        s[k] += (self.data[j][k] - threshold).clamp(0.0, 4.0) * 0.25;
                    }
                }
                small[y * w + x] = s;
            }
        }
        const KERNEL: [f32; 6] = [0.20, 0.17, 0.115, 0.063, 0.03, 0.012];
        let blur = |src: &[Light], dst: &mut [Light], step: usize, along: usize, across: usize, other: usize| {
            for o in 0..across {
                for i in 0..along {
                    let mut s = dim(src[o * other + i * step], KERNEL[0]);
                    for (d, k) in KERNEL.iter().enumerate().skip(1) {
                        let (p, q) = (src[o * other + i.saturating_sub(d) * step], src[o * other + (i + d).min(along - 1) * step]);
                        for c in 0..3 {
                            s[c] += (p[c] + q[c]) * k;
                        }
                    }
                    dst[o * other + i * step] = s;
                }
            }
        };
        blur(small, tmp, 1, w, h, w);
        blur(tmp, small, w, h, w, 1);
        for y in 0..self.h.min(h * 2) {
            for x in 0..self.w.min(w * 2) {
                let g = small[(y / 2) * w + x / 2];
                let p = &mut self.data[y * self.w + x];
                for k in 0..3 {
                    p[k] += g[k] * amount;
                }
            }
        }
        self.scratch = a;
    }

    /// Fills the buffer with half blocks.
    pub fn show(&self, b: &mut Buffer) {
        for y in 0..b.h.min((self.h / 2) as u16) {
            let top = &self.data[y as usize * 2 * self.w..][..self.w];
            let bottom = &self.data[(y as usize * 2 + 1) * self.w..][..self.w];
            for (x, cell) in b.row_mut(y).iter_mut().enumerate().take(self.w) {
                let (t, u) = (tone(top[x]), tone(bottom[x]));
                let same = t == u;
                *cell = Cell {
                    ch: if same { ' ' } else { '▀' },
                    fg: Color::Rgb(t.0, t.1, t.2),
                    bg: Color::Rgb(u.0, u.1, u.2),
                    attrs: 0,
                    extra: None,
                };
            }
        }
    }
}

/// Maps unbounded light to a color. Very bright light turns white instead of clipping.
pub fn tone(c: Light) -> (u8, u8, u8) {
    let peak = c[0].max(c[1]).max(c[2]);
    let c = if peak > 1.0 {
        // The excess spills over into the other channels.
        let spill = (peak - 1.0) * 0.35;
        [c[0] + spill, c[1] + spill, c[2] + spill]
    } else {
        c
    };
    let f = |v: f32| {
        let v = v.max(0.0);
        // Straight at first, then a shoulder that never quite reaches one.
        let v = if v < 0.7 { v } else { 0.7 + 0.3 * (1.0 - (-(v - 0.7) / 0.3).exp()) };
        (v * 255.0) as u8
    };
    (f(c[0]), f(c[1]), f(c[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_blocks_show_two_pixels() {
        let mut p = Pixels::default();
        p.resize(2, 2);
        p.clear([0.0; 3]);
        p.add(0, 0, [0.5, 0.0, 0.0]);
        p.add(1, 1, [0.0, 0.5, 0.0]);
        let mut b = Buffer::new(2, 1);
        p.show(&mut b);
        assert_eq!((b.get(0, 0).ch, b.get(0, 0).fg, b.get(0, 0).bg), ('▀', Color::Rgb(127, 0, 0), Color::Rgb(0, 0, 0)));
        assert_eq!(b.get(1, 0).bg, Color::Rgb(0, 127, 0));
    }

    #[test]
    fn light_is_never_lost_when_gliding() {
        let mut p = Pixels::default();
        p.resize(8, 8);
        p.splat(3.3, 4.8, [1.0; 3]);
        let sum: f32 = p.data.iter().map(|c| c[0]).sum();
        assert!((sum - 1.0).abs() < 1e-4);
    }

    #[test]
    fn drawing_outside_is_harmless() {
        let mut p = Pixels::default();
        for (w, h) in [(0, 0), (1, 1), (3, 5), (40, 20)] {
            p.resize(w, h);
            p.streak((-50.0, -3.0), (90.0, 80.0), [1.0; 3], [0.0; 3]);
            p.ring(-4.0, 3.0, 30.0, 2.0, 0.5, [1.0; 3]);
            p.bloom(0.1, 1.0);
            p.show(&mut Buffer::new(5, 5));
        }
    }

    #[test]
    fn a_curve_of_many_pieces_is_no_brighter_than_a_line() {
        let sum = |pieces: usize| {
            let mut p = Pixels::default();
            p.resize(40, 8);
            for i in 0..pieces {
                let x = |i: usize| 5.0 + 30.0 * i as f32 / pieces as f32;
                p.streak((x(i), 4.0), (x(i + 1), 4.0), [1.0; 3], [1.0; 3]);
            }
            p.data.iter().map(|c| c[0]).sum::<f32>()
        };
        assert!((sum(1) - 30.0).abs() < 0.5 && (sum(100) - 30.0).abs() < 0.5, "{} {}", sum(1), sum(100));
    }

    #[test]
    fn overexposed_light_turns_white() {
        let (r, g, b) = tone([0.0, 4.0, 8.0]);
        assert!(r > 200 && g > 240 && b > 240, "{r} {g} {b}");
        assert_eq!(tone([0.2, 0.0, 0.0]), (51, 0, 0));
    }
}
