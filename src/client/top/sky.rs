//! Behind everything: stars streaming past the hole, and falling characters.
use super::hole::Hole;
use crate::client::theme::{rgb, Rgb};
use crate::gfx::buffer::Buffer;
use crate::gfx::color::{mix, scale};
use crate::gfx::pixels::{dim, light, Light, Pixels};
use crate::gfx::rng::Rng;
use std::f32::consts::TAU;

struct Star {
    angle: f32,
    /// Distance from the center in screen widths.
    r: f32,
    depth: f32,
    color: Light,
}

struct Drop {
    x: u16,
    y: f32,
    speed: f32,
    len: u16,
    seed: u32,
}

#[derive(Default)]
pub struct Sky {
    stars: Vec<Star>,
    drops: Vec<Drop>,
}

const KANA: &[char] = &['ｱ', 'ｲ', 'ｳ', 'ｴ', 'ｵ', 'ｶ', 'ｷ', 'ｸ', 'ｹ', 'ｺ', 'ｻ', 'ｼ', 'ｽ', 'ﾀ', 'ﾂ', 'ﾃ', 'ﾅ', 'ﾆ', 'ﾇ', 'ﾈ', 'ﾊ', 'ﾋ', 'ﾌ', 'ﾎ', 'ﾏ', 'ﾐ', 'ﾑ', 'ﾒ', 'ﾓ', 'ﾔ', 'ﾕ', 'ﾗ', 'ﾘ', 'ﾜ', '0', '1', '7', '9', ':', '+', '=', '<', '>', '*'];

pub fn random_glyph(rng: &mut Rng) -> char {
    rng.pick(KANA)
}

impl Sky {
    /// `speed` 0..1.5: how fast we fall; `stars` and `drops` per 100 columns.
    pub fn update(&mut self, dt: f32, size: (usize, usize), speed: f32, stars: usize, drops: usize, rng: &mut Rng) {
        let (w, h) = size;
        let (stars, drops) = (stars * w / 100, drops * w / 100);
        self.stars.truncate(stars);
        while self.stars.len() < stars {
            self.stars.push(Star { angle: rng.unit() * TAU, r: rng.unit().sqrt() * 0.75, depth: rng.range(0.25, 1.0), color: star_color(rng) });
        }
        let edge = 0.5 * (1.0 + (h as f32 / w.max(1) as f32).powi(2)).sqrt() + 0.02;
        for s in &mut self.stars {
            s.r += (0.012 + s.r * 0.55) * s.depth * (0.10 + 0.85 * speed) * dt;
            s.angle += 0.010 * dt;
            if s.r > edge {
                *s = Star { angle: rng.unit() * TAU, r: rng.range(0.0, 0.12), depth: rng.range(0.25, 1.0), color: star_color(rng) };
            }
        }
        let rows = (h / 2) as f32;
        self.drops.truncate(drops);
        while self.drops.len() < drops {
            self.drops.push(Drop { x: rng.below(w.max(1)) as u16, y: rng.range(-rows, rows), speed: rng.range(5.0, 17.0), len: 4 + rng.below(12) as u16, seed: rng.bits() as u32 });
        }
        for d in &mut self.drops {
            d.y += d.speed * (0.45 + 0.8 * speed) * dt;
            if d.y - d.len as f32 > rows {
                *d = Drop { x: rng.below(w.max(1)) as u16, y: -rng.range(0.0, 12.0), speed: rng.range(5.0, 17.0), len: 4 + rng.below(12) as u16, seed: rng.bits() as u32 };
            }
        }
    }

    pub fn draw_stars(&self, p: &mut Pixels, hole: Option<&Hole>, speed: f32) {
        let (cx, cy) = hole.map_or((p.w as f32 / 2.0, p.h as f32 / 2.0), |h| (h.cx, h.cy));
        let w = p.w as f32;
        for s in &self.stars {
            let at = |r: f32| {
                let (x, y) = (cx + s.angle.cos() * r * w, cy + s.angle.sin() * r * w);
                hole.map_or((x, y, 1.0), |h| h.bend(x, y))
            };
            let (x, y, gain) = at(s.r);
            let bright = (s.r * 4.0).min(1.0) * s.depth * s.depth * 0.8 * gain.min(1.8);
            let c = dim(s.color, bright);
            // The faster we go, the longer the trail.
            let tail = s.r * 0.085 * s.depth * (speed - 0.45).max(0.0);
            if tail * w > 0.7 {
                let (x0, y0, _) = at((s.r - tail).max(0.0));
                p.streak((x0, y0), (x, y), [0.0; 3], dim(c, 0.8));
            } else {
                p.spark(x, y, c);
            }
        }
    }

    /// Characters go straight into the cells; they keep away from the light of the core.
    pub fn draw_rain(&self, b: &mut Buffer, p: &Pixels, hole: Option<&Hole>, time: f32, color: Rgb) {
        for d in &self.drops {
            for i in 0..d.len {
                let y = d.y as i32 - i as i32;
                if y < super::HEADER as i32 || y >= b.h as i32 || d.x >= b.w {
                    continue;
                }
                if hole.is_some_and(|h| h.distance(d.x as f32, y as f32 * 2.0) < 1.6) {
                    continue; // nothing comes out of there
                }
                let behind = p.get(d.x as i32, y * 2);
                let glare = behind[0].max(behind[1]).max(behind[2]);
                if glare > 0.22 {
                    continue;
                }
                // Each cell keeps its character for a while, then flickers to another.
                let slot = (time * 2.5 + (d.seed % 97) as f32 * 0.1) as u32;
                let g = KANA[((d.seed ^ (y as u32).wrapping_mul(0x9E37_79B1) ^ slot.wrapping_mul((i as u32).is_multiple_of(3) as u32 * 0x85EB_CA6B)) >> 7) as usize % KANA.len()];
                let fade = 1.0 - i as f32 / d.len as f32;
                let c = if i == 0 { mix(color, (255, 255, 255), 0.5) } else { color };
                let strength = if i == 0 { 0.75 } else { 0.07 + 0.36 * fade * fade };
                b.text_over(d.x as i32, y, g.encode_utf8(&mut [0; 4]), rgb(scale(c, strength * (1.0 - glare * 4.0))), 0);
            }
        }
    }
}

fn star_color(rng: &mut Rng) -> Light {
    light(rng.pick(&[(255, 255, 255), (190, 225, 255), (150, 200, 255), (205, 170, 255), (255, 190, 235)]))
}
