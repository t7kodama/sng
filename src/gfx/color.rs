//! Color math.

/// `a` with a share `t` (0..1) of `b`.
pub fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

pub fn scale(c: (u8, u8, u8), f: f32) -> (u8, u8, u8) {
    let m = |v: u8| (v as f32 * f).clamp(0.0, 255.0) as u8;
    (m(c.0), m(c.1), m(c.2))
}

/// The standard xterm palette.
pub fn xterm(i: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ];
    match i {
        0..=15 => BASE[i as usize],
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        _ => {
            let v = 8 + 10 * (i - 232);
            (v, v, v)
        }
    }
}

/// The nearest entry of the fixed part of the 256-color palette.
pub fn to_palette(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| if v < 48 { 0 } else if v < 115 { 1 } else { (v - 35) / 40 };
    let cube = 16 + 36 * level(r) + 6 * level(g) + level(b);
    let gray = 232 + ((r as u16 + g as u16 + b as u16) / 3).saturating_sub(3).min(238) as u8 / 10;
    let off = |i: u8| {
        let (x, y, z) = xterm(i);
        [(r, x), (g, y), (b, z)].iter().map(|(p, q)| (*p as i32 - *q as i32).pow(2)).sum::<i32>()
    };
    if off(gray) < off(cube) {
        gray
    } else {
        cube
    }
}
