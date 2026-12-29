//! The core: a black hole with its accretion disk, seen through its own gravity.
//!
//! Light rays around a black hole bend, so the far side of the disk shows up above and
//! below the shadow. The paths are integrated once per screen size (Schwarzschild null
//! geodesics); every frame then only looks up where on the rotating disk each ray ends.
use crate::gfx::pixels::{blend, dim, Light, Pixels};
use crate::gfx::rng::Rng;

/// In units of the Schwarzschild radius.
const INNER: f32 = 2.7;
const OUTER: f32 = 11.5;
const CAMERA: f32 = 34.0;
/// Height of the camera above the disk plane, radians.
const TILT: f32 = 0.165;
/// Apparent radius of the shadow.
const SHADOW: f32 = 2.6;

const TEX_W: usize = 512;
const TEX_H: usize = 96;

/// One place where a ray meets the disk.
#[derive(Clone, Copy)]
struct Hit {
    /// Around the disk (0..1) and across it (0..1).
    phi: f32,
    across: f32,
    /// Turns per second.
    spin: f32,
    color: Light,
}

pub struct Hole {
    pub w: usize,
    pub h: usize,
    pub cx: f32,
    pub cy: f32,
    /// Pixels per Schwarzschild radius.
    pub unit: f32,
    /// For each pixel, where its hits start; the last entry ends the list.
    index: Vec<u32>,
    hits: Vec<Hit>,
    /// How much of the sky behind comes through.
    sky: Vec<f32>,
    /// The thin ring of light that went around the hole.
    ring: Vec<f32>,
    texture: Vec<f32>,
}

impl Hole {
    /// The radius of the shadow for a screen of `w`×`h` pixels.
    fn unit(w: usize, h: usize) -> f32 {
        let shadow = (h as f32 * 0.165).min(w as f32 * 0.085).max(2.0);
        shadow / SHADOW
    }

    /// Center and shadow radius for a screen of that size.
    pub fn geometry(w: usize, h: usize) -> (f32, f32, f32) {
        (w as f32 / 2.0, h as f32 * 0.49, Hole::unit(w, h) * SHADOW)
    }

    pub fn shadow(&self) -> f32 {
        self.unit * SHADOW
    }

    pub fn new(w: usize, h: usize) -> Hole {
        let unit = Hole::unit(w, h);
        let (cx, cy, _) = Hole::geometry(w, h);
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
        let rows = h.div_ceil(threads).max(1);
        let strips: Vec<_> = std::thread::scope(|s| {
            let jobs: Vec<_> = (0..threads)
                .map(|t| s.spawn(move || trace_rows(w, (t * rows).min(h)..((t + 1) * rows).min(h), cx, cy, unit)))
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
        });
        let mut hole = Hole { w, h, cx, cy, unit, index: vec![0], hits: Vec::new(), sky: Vec::new(), ring: Vec::new(), texture: texture() };
        for strip in strips {
            for p in strip {
                hole.hits.extend(p.hits);
                hole.index.push(hole.hits.len() as u32);
                hole.sky.push(p.sky);
                hole.ring.push(p.ring);
            }
        }
        hole
    }

    fn sample(&self, phi: f32, across: f32) -> f32 {
        let x = (phi - phi.floor()) * TEX_W as f32;
        let y = across * (TEX_H - 1) as f32;
        let (x0, y0) = (x as usize % TEX_W, y as usize);
        let (x1, y1) = ((x0 + 1) % TEX_W, (y0 + 1).min(TEX_H - 1));
        let (fx, fy) = (x.fract(), y.fract());
        let t = |x: usize, y: usize| self.texture[y * TEX_W + x];
        (t(x0, y0) * (1.0 - fx) + t(x1, y0) * fx) * (1.0 - fy) + (t(x0, y1) * (1.0 - fx) + t(x1, y1) * fx) * fy
    }

    /// Dims what is behind and adds the disk. `spin` is the disk's own clock in seconds,
    /// `energy` 0..1.5 its brightness, `hot` tints it towards white.
    pub fn draw(&self, p: &mut Pixels, spin: f32, energy: f32, hot: f32, tint: Light) {
        if (p.w, p.h) != (self.w, self.h) {
            return;
        }
        // The inner disk turns faster, which would wind the pattern up without end. Two
        // copies that restart in turns, faded into each other, hide the restarts.
        const CYCLE: f32 = 9.0;
        let phase = |off: f32| ((spin / CYCLE + off).fract(), (spin / CYCLE + off).floor());
        let ((a, na), (b, nb)) = (phase(0.0), phase(0.5));
        let weight = 1.0 - (2.0 * a - 1.0).abs();
        for i in 0..self.w * self.h {
            let hits = &self.hits[self.index[i] as usize..self.index[i + 1] as usize];
            let out = &mut p.data[i];
            *out = dim(*out, self.sky[i]);
            let ring = self.ring[i];
            if ring > 0.0 {
                let c = blend(tint, [1.0; 3], 0.75);
                *out = add(*out, dim(c, ring * (0.35 + 0.8 * energy)));
            }
            for h in hits {
                let at = |t: f32, n: f32| self.sample(h.phi + h.spin * (t - 0.5) * CYCLE + n * 0.37, h.across);
                let gas = at(a, na) * weight + at(b, nb) * (1.0 - weight);
                let glow = (0.08 + 1.15 * gas * gas) * (0.40 + 1.15 * energy);
                let c = blend(h.color, [h.color[2]; 3], hot * (1.0 - h.across) * 0.8);
                *out = add(*out, dim(c, glow));
            }
        }
    }

    /// Brightness of the disk pattern is even in all directions; this is how far a point
    /// is from the center in shadow radii, for effects that keep out of the hole.
    pub fn distance(&self, x: f32, y: f32) -> f32 {
        ((x - self.cx).powi(2) + (y - self.cy).powi(2)).sqrt() / self.shadow()
    }

    /// Where a star straight behind (`x`,`y`) is seen: pushed outward by the lens.
    pub fn bend(&self, x: f32, y: f32) -> (f32, f32, f32) {
        let (dx, dy) = (x - self.cx, y - self.cy);
        let r = (dx * dx + dy * dy).sqrt().max(0.01);
        let e = self.shadow() * 1.55;
        let seen = (r + (r * r + 4.0 * e * e).sqrt()) / 2.0;
        // Lensed light is also magnified.
        (self.cx + dx / r * seen, self.cy + dy / r * seen, (seen / r).min(4.0))
    }
}

fn add(a: Light, b: Light) -> Light {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[derive(Default)]
struct Traced {
    hits: Vec<Hit>,
    sky: f32,
    ring: f32,
}

fn trace_rows(w: usize, rows: std::ops::Range<usize>, cx: f32, cy: f32, unit: f32) -> Vec<Traced> {
    const SUB: [(f32, f32); 4] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];
    let mut out = Vec::with_capacity(w * rows.len());
    for y in rows {
        for x in 0..w {
            let mut t = Traced::default();
            for (sx, sy) in SUB {
                let u = (x as f32 + sx - cx) / unit;
                let v = (cy - y as f32 - sy) / unit;
                let share = 1.0 / SUB.len() as f32;
                let b = (u * u + v * v).sqrt();
                // Far out nothing bends enough to matter and there is no disk.
                if b > OUTER * 1.7 {
                    t.sky += share;
                    continue;
                }
                let (hits, escaped) = trace(u, v);
                let mut clear = if escaped { 1.0 } else { 0.0 };
                let mut through = 1.0;
                for mut h in hits.into_iter().flatten() {
                    h.color = dim(h.color, share * through);
                    // Dense near the hole, a veil at the rim.
                    let veil = 0.75 * (1.0 - h.across).powf(0.6);
                    through *= 1.0 - veil;
                    clear *= 1.0 - veil;
                    t.hits.push(h);
                }
                t.sky += share * clear;
                // The disk in front covers the ring.
                let off = (b - SHADOW * 1.03) * unit;
                t.ring += share * through * through * (-(off * off) / 0.5).exp() * 0.8;
            }
            out.push(t);
        }
    }
    out
}

/// Follows a ray from the camera through the point (`u`,`v`) of the plane facing it.
/// Returns up to three crossings of the disk, nearest first, and whether it got away.
fn trace(u: f32, v: f32) -> ([Option<Hit>; 3], bool) {
    let (s, c) = TILT.sin_cos();
    // Camera at a height, looking at the center; x to the right, y up out of the disk.
    let mut p = [0.0, CAMERA * s, -CAMERA * c];
    let target = [u, v * c, v * s];
    let mut d = norm([target[0] - p[0], target[1] - p[1], target[2] - p[2]]);
    let l = cross(p, d);
    let h2 = dot(l, l);
    let mut hits = [None; 3];
    let mut n = 0;
    for _ in 0..600 {
        let r2 = dot(p, p);
        let r = r2.sqrt();
        if r < 1.01 {
            return (hits, false);
        }
        if r > CAMERA * 1.05 && dot(p, d) > 0.0 {
            return (hits, true);
        }
        let step = (0.07 * r).clamp(0.02, 1.2);
        let pull = -1.5 * h2 / (r2 * r2 * r);
        for k in 0..3 {
            d[k] += p[k] * pull * step;
        }
        let q = [p[0] + d[0] * step, p[1] + d[1] * step, p[2] + d[2] * step];
        if (p[1] > 0.0) != (q[1] > 0.0) && n < 3 {
            let t = p[1] / (p[1] - q[1]);
            let (x, z) = (p[0] + (q[0] - p[0]) * t, p[2] + (q[2] - p[2]) * t);
            let r = (x * x + z * z).sqrt();
            if (INNER..OUTER).contains(&r) {
                hits[n] = Some(shade(x, z, r, d));
                n += 1;
            }
        }
        p = q;
    }
    (hits, true)
}

/// Color of the disk at a point, for light that leaves against direction `d`.
fn shade(x: f32, z: f32, r: f32, d: [f32; 3]) -> Hit {
    let across = (r - INNER) / (OUTER - INNER);
    let speed = (0.5 / (r - 1.0)).sqrt().min(0.55);
    let d = norm(d);
    // Orbiting counterclockwise seen from above, so the left side comes towards us.
    let v = [-z / r * speed, 0.0, x / r * speed];
    let towards = -(v[0] * d[0] + v[2] * d[2]);
    let gamma = 1.0 / (1.0 - speed * speed).sqrt();
    let shift = 1.0 / (gamma * (1.0 - towards)) * (1.0 - 1.0 / r).sqrt();
    // Hot white core, cyan body, violet and magenta rim; bluer when it approaches.
    const RAMP: [(f32, Light); 6] = [
        (0.0, [1.05, 1.20, 1.30]),
        (0.08, [0.45, 1.05, 1.30]),
        (0.24, [0.05, 0.70, 1.15]),
        (0.42, [0.20, 0.28, 1.15]),
        (0.62, [0.62, 0.12, 1.00]),
        (1.0, [0.95, 0.05, 0.55]),
    ];
    let at = (across + (0.85 - shift) * 0.30).clamp(0.0, 1.0);
    let i = RAMP.iter().rposition(|(p, _)| *p <= at).unwrap_or(0).min(RAMP.len() - 2);
    let ((p0, c0), (p1, c1)) = (RAMP[i], RAMP[i + 1]);
    let color = blend(c0, c1, (at - p0) / (p1 - p0));
    // Fades out softly at both edges.
    let edge = (across / 0.04).min(1.0) * ((1.0 - across) / 0.40).min(1.0).powf(1.1);
    let power = shift.powf(1.75).min(1.75) * (0.52 + 0.75 * (1.0 - across).powf(1.6)) * edge;
    Hit { phi: z.atan2(x) / std::f32::consts::TAU + 0.5, across, spin: 0.62 * (INNER / r).powf(1.5), color: dim(color, power) }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

/// Gas drawn out into streaks around the disk: noise that is long one way, fine the other.
fn texture() -> Vec<f32> {
    let mut rng = Rng::new(0x51_7E);
    let mut out = vec![0.0f32; TEX_W * TEX_H];
    let mut total = 0.0;
    for (nx, ny, amp) in [(6, 5, 1.0), (12, 14, 0.9), (26, 34, 0.7), (64, 60, 0.45)] {
        total += amp;
        let grid: Vec<f32> = (0..nx * (ny + 1)).map(|_| rng.unit()).collect();
        for y in 0..TEX_H {
            let gy = y as f32 / (TEX_H - 1) as f32 * (ny as f32 - 0.001);
            for x in 0..TEX_W {
                let gx = x as f32 / TEX_W as f32 * nx as f32;
                let (ix, iy) = (gx as usize, gy as usize);
                let s = |t: f32| t * t * (3.0 - 2.0 * t);
                let (fx, fy) = (s(gx.fract()), s(gy.fract()));
                let g = |x: usize, y: usize| grid[y * nx + x % nx];
                let top = g(ix, iy) * (1.0 - fx) + g(ix + 1, iy) * fx;
                let bottom = g(ix, iy + 1) * (1.0 - fx) + g(ix + 1, iy + 1) * fx;
                out[y * TEX_W + x] += amp * (top * (1.0 - fy) + bottom * fy);
            }
        }
    }
    // More contrast: dark lanes and bright filaments.
    for v in &mut out {
        *v = ((*v / total - 0.30) / 0.42).clamp(0.0, 1.35);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: usize, h: usize) -> (Hole, Pixels) {
        let hole = Hole::new(w, h);
        let mut p = Pixels::default();
        p.resize(w, h);
        p.clear([0.0; 3]);
        hole.draw(&mut p, 1.0, 0.8, 0.0, [0.4, 0.9, 1.0]);
        (hole, p)
    }

    fn sum(c: Light) -> f32 {
        c[0] + c[1] + c[2]
    }

    #[test]
    fn the_shadow_is_dark_and_the_disk_bright() {
        let (hole, p) = picture(160, 90);
        let (cx, cy, r) = (hole.cx as i32, hole.cy as i32, hole.shadow());
        // The disk crosses in front of the lower half, so look above the middle.
        assert!(sum(p.get(cx, cy - (r * 0.45) as i32)) < 0.15, "{:?}", p.get(cx, cy - (r * 0.45) as i32));
        let row: f32 = (0..160).map(|x| sum(p.get(x, cy + 2))).fold(0.0, f32::max);
        assert!(row > 1.5, "{row}");
    }

    #[test]
    fn the_far_side_is_seen_over_the_top() {
        let (hole, p) = picture(160, 90);
        let above = (1..40).map(|d| sum(p.get(hole.cx as i32, (hole.cy - hole.shadow()) as i32 - d / 4))).fold(0.0, f32::max);
        assert!(above > 0.4, "light bent over the shadow: {above}");
    }

    #[test]
    fn the_approaching_side_is_brighter() {
        let (hole, p) = picture(160, 90);
        let side = |s: i32| -> f32 { (20..40).map(|d| sum(p.get(hole.cx as i32 + s * d, hole.cy as i32 + 1))).sum() };
        assert!(side(-1) > side(1) * 1.3, "{} {}", side(-1), side(1));
    }

    #[test]
    fn it_moves() {
        let hole = Hole::new(80, 50);
        let shot = |t| {
            let mut p = Pixels::default();
            p.resize(80, 50);
            hole.draw(&mut p, t, 0.8, 0.0, [1.0; 3]);
            p.data
        };
        let (a, b) = (shot(1.0), shot(1.2));
        assert!(a.iter().zip(&b).filter(|(a, b)| (sum(**a) - sum(**b)).abs() > 0.05).count() > 100);
    }

    #[test]
    fn small_screens_work() {
        for (w, h) in [(1, 2), (2, 2), (7, 6), (20, 8)] {
            picture(w, h);
        }
    }
}
