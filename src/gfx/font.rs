//! A 5×7 pixel font for the few words that are drawn in light.
use super::pixels::{dim, Light, Pixels};

const GLYPHS: &[(char, [u8; 7])] = &[
    ('A', [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001]),
    ('G', [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111]),
    ('I', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111]),
    ('L', [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111]),
    ('N', [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001]),
    ('R', [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001]),
    ('S', [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('T', [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('U', [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110]),
    ('Y', [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100]),
    ('0', [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]),
    ('1', [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110]),
    ('2', [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111]),
    ('3', [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110]),
    ('4', [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010]),
    ('5', [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110]),
    ('6', [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110]),
    ('7', [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000]),
    ('8', [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110]),
    ('9', [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110]),
    ('.', [0, 0, 0, 0, 0, 0b01100, 0b01100]),
    ('%', [0b11001, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b10011]),
];

pub const HEIGHT: usize = 7;

/// Pixels a text takes at scale 1.
pub fn width(text: &str) -> usize {
    (text.chars().count() * 6).saturating_sub(1)
}

/// Draws a text; `at(i, x, y)` gives the light of pixel `x`,`y` of letter `i`.
pub fn draw(p: &mut Pixels, x: i32, y: i32, scale: usize, text: &str, at: impl Fn(usize, usize, usize) -> Light) {
    let scale = scale.max(1);
    for (i, c) in text.chars().enumerate() {
        let Some((_, rows)) = GLYPHS.iter().find(|g| g.0 == c) else { continue };
        for (gy, row) in rows.iter().enumerate() {
            for gx in (0..5).filter(|gx| row & (0b10000 >> gx) != 0) {
                for sy in 0..scale {
                    for sx in 0..scale {
                        let (px, py) = (x + ((i * 6 + gx) * scale + sx) as i32, y + (gy * scale + sy) as i32);
                        // Keep letters readable on top of the disk.
                        let ink = at(i, gx, gy);
                        if ink != [0.0; 3] {
                            let under = p.get(px, py);
                            p.add(px, py, dim(under, -0.7));
                            p.add(px, py, ink);
                        }
                    }
                }
            }
        }
    }
}
