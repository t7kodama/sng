//! Everything that moves behind and between the cards.
use super::cards::level;
use super::flow::{channel, Flow, Path};
use super::hole::Hole;
use super::hud::Hud;
use super::sky::{random_glyph, Sky};
use crate::client::theme::{self, status_color, Rgb};
use crate::client::world::World;
use crate::config::Fx;
use crate::gfx::buffer::Buffer;
use crate::gfx::font;
use crate::gfx::pixels::{blend, dim, light, Light, Pixels};
use crate::gfx::rng::Rng;
use crate::layout::Rect;
use crate::proto::*;
use std::collections::HashMap;

/// What each level of effects includes.
struct Budget {
    stars: usize,
    drops: usize,
    motes: usize,
    bloom: f32,
    jets: f32,
}

fn budget(fx: Fx) -> Budget {
    match fx {
        Fx::Off | Fx::Low => Budget { stars: 40, drops: 0, motes: 140, bloom: 0.0, jets: 0.0 },
        Fx::High => Budget { stars: 130, drops: 22, motes: 600, bloom: 0.75, jets: 0.6 },
        Fx::Max => Budget { stars: 260, drops: 55, motes: 1300, bloom: 1.05, jets: 1.2 },
    }
}

/// A ring of light running outward.
struct Wave {
    x: f32,
    y: f32,
    age: f32,
    life: f32,
    speed: f32,
    color: Light,
}

/// A light shooting from the core to where a new card is about to appear.
struct Comet {
    to: (f32, f32),
    age: f32,
}

const COMET: f32 = 0.40;
/// When the intro turns from gathering to the flash, and when it is over.
pub const FLASH: f32 = 0.62;
pub const INTRO: f32 = 2.9;

pub struct Scene {
    pub pixels: Pixels,
    pub hole: Option<Hole>,
    /// How long the size has been stable; the hole is expensive to rebuild.
    settled: f32,
    size: (u16, u16),
    sky: Sky,
    flow: Flow,
    pub hud: Hud,
    waves: Vec<Wave>,
    comets: Vec<Comet>,
    emit: HashMap<PaneId, f32>,
    pub rng: Rng,
    time: f32,
    spin: f32,
    pub energy: f32,
    /// Extra energy from events, fading.
    kick: f32,
    /// Seconds into the intro.
    pub intro: Option<f32>,
}

impl Scene {
    pub fn new(seed: u64) -> Scene {
        Scene {
            pixels: Pixels::default(),
            hole: None,
            settled: 1.0,
            size: (0, 0),
            sky: Sky::default(),
            flow: Flow::default(),
            hud: Hud::default(),
            waves: Vec::new(),
            comets: Vec::new(),
            emit: HashMap::new(),
            rng: Rng::new(seed),
            time: 0.0,
            spin: 0.0,
            energy: 0.2,
            kick: 0.0,
            intro: None,
        }
    }

    pub fn center(&self) -> (f32, f32) {
        self.hole.as_ref().map_or((self.size.0 as f32 / 2.0, self.size.1 as f32), |h| (h.cx, h.cy))
    }

    pub fn update(&mut self, dt: f32, fx: Fx, world: &World, cards: &[(PaneId, Rect)], size: (u16, u16)) {
        let limits = budget(fx);
        self.time += dt;
        if size != self.size {
            // Wait for the window to come to rest, but do not keep a new screen waiting.
            self.settled = if self.hole.is_none() { 1.0 } else { 0.0 };
            (self.hole, self.size) = (None, size);
            self.pixels.resize(size.0 as usize, size.1 as usize * 2);
        }
        self.settled += dt;
        if self.hole.is_none() && self.settled > 0.12 {
            self.hole = Some(Hole::new(self.pixels.w, self.pixels.h));
        }

        let active = world.count(Status::Working) as f32;
        let goal = 0.30 + 0.70 * (level(world.total_rate() / 10.0) * 0.85 + active * 0.05).min(1.0);
        self.energy += (goal - self.energy) * (1.0 - (-dt * 1.6).exp());
        self.kick *= (-dt * 2.2).exp();
        self.spin += dt * (0.55 + 1.25 * self.energy + self.kick);
        self.hud.update(dt, world);
        for w in &mut self.waves {
            w.age += dt;
        }
        self.waves.retain(|w| w.age < w.life);
        for c in &mut self.comets {
            c.age += dt;
        }
        self.comets.retain(|c| c.age < COMET + 0.25);

        let speed = self.energy + self.kick;
        let whole = (self.pixels.w, self.pixels.h);
        self.sky.update(dt, whole, speed, limits.stars, limits.drops, &mut self.rng);
        self.flow.update(dt);
        self.run_intro(dt, whole);
        if self.intro.is_none_or(|t| t > FLASH + 0.6) {
            self.emit(dt, world, cards, limits.motes);
        }
    }

    fn emit(&mut self, dt: f32, world: &World, cards: &[(PaneId, Rect)], cap: usize) {
        self.emit.retain(|id, _| cards.iter().any(|c| c.0 == *id));
        for (id, r) in cards {
            let (Some(p), Some(a)) = (world.pane(*id), world.activity.get(id)) else { continue };
            let lvl = level(a.rate / 10.0);
            if a.glyphs.is_empty() || lvl < 0.02 || matches!(p.status, Status::Blocked | Status::Exited) {
                continue;
            }
            let due = self.emit.entry(*id).or_insert(0.5);
            *due += dt * (0.5 + 4.2 * lvl);
            if *due < 1.0 {
                continue;
            }
            *due = due.fract();
            if self.flow.len() > cap {
                continue;
            }
            let n = (5 + self.rng.below(11)).min(a.glyphs.len());
            let from = self.rng.below(a.glyphs.len() - n + 1);
            let run: Vec<char> = a.glyphs.iter().skip(from).take(n).copied().collect();
            let at = self.port(*r);
            if let Some(path) = self.path(at) {
                self.flow.send(path, &run, status_color(p.status), 2.5 - 1.0 * lvl, false);
            }
        }
    }

    /// A random spot on the side of a card that faces the core.
    fn port(&mut self, r: Rect) -> (f32, f32) {
        let (cx, _) = self.center();
        let y = r.y as f32 + 0.5 + self.rng.below(r.h.max(1) as usize) as f32;
        let x = if (r.x + r.w / 2) as f32 <= cx { (r.x + r.w) as f32 + 0.5 } else { r.x as f32 - 0.5 };
        (x, y * 2.0)
    }

    fn path(&mut self, from: (f32, f32)) -> Option<Path> {
        let hole = self.hole.as_ref()?;
        Some(Path::new(hole, from.0, from.1).varied(self.rng.unit(), self.rng.unit()))
    }

    fn wave(&mut self, x: f32, y: f32, color: Rgb, strength: f32, speed: f32, life: f32) {
        self.waves.push(Wave { x, y, age: 0.0, life, speed, color: dim(light(color), strength) });
        let extra = self.waves.len().saturating_sub(24);
        self.waves.drain(..extra);
    }

    /// A card has appeared; its content follows `COMET` seconds later.
    pub fn born(&mut self, r: Rect) -> f32 {
        let to = ((r.x + r.w / 2) as f32, (r.y * 2 + r.h) as f32);
        self.comets.push(Comet { to, age: 0.0 });
        self.kick += 0.15;
        let (cx, cy) = self.center();
        self.wave(cx, cy, theme::WHITE, 0.5, 90.0, 0.8);
        COMET
    }

    pub fn event(&mut self, event: &Event, card: Option<Rect>, info: Option<&PaneInfo>, text: &[String]) {
        let name = match event {
            Event::Spawned { name } => name,
            _ => info.map_or("agent", |p| &p.name),
        };
        self.hud.note(name, event);
        let Some(r) = card else { return };
        let (x, y) = ((r.x + r.w / 2) as f32, (r.y * 2 + r.h) as f32);
        match event {
            Event::ToolStart { name, detail } => {
                // The name of the tool travels in one piece, brighter than the rest.
                let run: Vec<char> = format!("{name} {detail}").trim().chars().take(26).collect();
                let at = self.port(r);
                if let Some(path) = self.path(at) {
                    self.flow.send(path, &run, theme::WHITE, 2.1, true);
                }
                self.kick = (self.kick + 0.06).min(0.6);
            }
            Event::SubagentStart { .. } => self.wave(x, y, theme::VIOLET, 0.55, 34.0, 1.0),
            Event::Blocked => {
                self.wave(x, y, theme::RED, 1.0, 62.0, 1.8);
                self.wave(x, y, theme::RED, 0.6, 40.0, 1.8);
            }
            Event::Done => {
                self.wave(x, y, theme::GREEN, 0.9, 55.0, 1.5);
                self.kick = (self.kick + 0.2).min(0.6);
            }
            Event::Exited { code } if *code != 0 => self.wave(x, y, theme::AMBER, 0.8, 45.0, 1.4),
            Event::Closed => {
                // The card falls in, character by character.
                let chars: Vec<char> = text.iter().flat_map(|l| l.chars()).filter(|c| !c.is_whitespace()).collect();
                let color = info.map_or(theme::SLATE, |p| status_color(p.status));
                for _ in 0..110 {
                    let g = if chars.is_empty() { random_glyph(&mut self.rng) } else { self.rng.pick(&chars) };
                    let at = (r.x as f32 + self.rng.unit() * r.w as f32, (r.y as f32 + self.rng.unit() * r.h as f32) * 2.0);
                    let (secs, wait) = (self.rng.range(0.9, 1.9), self.rng.unit() * 0.25);
                    if let Some(path) = self.path(at) {
                        self.flow.drop_in(path, g, color, secs, wait);
                    }
                }
                self.kick = (self.kick + 0.4).min(0.8);
            }
            _ => {}
        }
    }

    fn run_intro(&mut self, dt: f32, (w, h): (usize, usize)) {
        let Some(t) = &mut self.intro else { return };
        let before = *t;
        *t += dt;
        let now = *t;
        if now < FLASH - 0.12 {
            // Characters from everywhere fall into one point.
            for _ in 0..(w as f32 * dt * 5.0) as usize + 1 {
                let edge = self.rng.unit() * std::f32::consts::TAU;
                let far = w as f32 * self.rng.range(0.35, 0.62);
                let at = (w as f32 / 2.0 + edge.cos() * far, h as f32 / 2.0 + edge.sin() * far * 0.7);
                let g = random_glyph(&mut self.rng);
                let color = self.rng.pick(&[theme::CYAN, theme::VIOLET, theme::WHITE]);
                if let Some(path) = self.path(at) {
                    self.flow.drop_in(path, g, color, FLASH - now + 0.12, 0.0);
                }
            }
        }
        if before < FLASH && now >= FLASH {
            let (cx, cy) = self.center();
            for (c, speed, life) in [(theme::WHITE, 170.0, 1.2), (theme::CYAN, 110.0, 1.6), (theme::VIOLET, 70.0, 2.0)] {
                self.wave(cx, cy, c, 1.1, speed, life);
            }
            self.kick = 1.1;
        }
        if now >= INTRO {
            self.intro = None;
        }
    }

    /// Paints everything behind the cards.
    pub fn draw(&mut self, fx: Fx, world: &World, cards: &[(PaneId, Rect)], b: &mut Buffer) {
        let limits = budget(fx);
        let mut p = std::mem::take(&mut self.pixels);
        if (p.w, p.h) != (b.w as usize, b.h as usize * 2) {
            p.resize(b.w as usize, b.h as usize * 2);
        }
        let speed = self.energy + self.kick;
        p.clear([0.010, 0.013, 0.035]);
        let lit = self.intro.map_or(1.0, |t| ((t - FLASH + 0.05) / 0.25).clamp(0.0, 1.0));

        self.sky.draw_stars(&mut p, self.hole.as_ref(), speed);
        let blocked = world.count(Status::Blocked) > 0;
        if blocked && lit >= 1.0 {
            self.alarm(&mut p);
        }
        if let Some(hole) = &self.hole {
            if lit > 0.0 {
                let e = (self.energy * 0.85 + self.kick * 0.5) * lit;
                if limits.jets > 0.0 {
                    jets(&mut p, hole, ((e - 0.45) * limits.jets).clamp(0.0, 1.3), self.time);
                }
                hole.draw(&mut p, self.spin, e.min(1.5), (e - 0.4).clamp(0.0, 0.7), [0.45, 0.9, 1.0]);
            }
            for (id, r) in cards {
                let (Some(info), true) = (world.pane(*id), lit >= 1.0) else { continue };
                let left = ((r.x + r.w / 2) as f32) <= hole.cx;
                let x = if left { (r.x + r.w) as f32 } else { r.x as f32 };
                let path = Path::new(hole, x, (r.y * 2 + r.h) as f32);
                let broken = info.status == Status::Blocked;
                channel(&mut p, &path, self.time + *id as f32 * 0.37, level(world.rate(*id) / 10.0), light(status_color(info.status)), broken);
            }
        }
        for (id, r) in cards {
            if let Some(info) = world.pane(*id).filter(|_| lit >= 1.0) {
                satellites(&mut p, *r, info.subagents.len(), self.time + *id as f32);
            }
        }
        for w in &self.waves {
            let left = 1.0 - w.age / w.life;
            let r = w.speed * w.age.powf(0.8);
            p.ring(w.x, w.y, r, 1.0 + 1.6 * left, 1.0, dim(w.color, left * left));
        }
        self.flow.draw_light(&mut p);
        let (cx, cy) = self.center();
        for c in &self.comets {
            let at = |t: f32| {
                let t = t.clamp(0.0, 1.0);
                let t = 1.0 - (1.0 - t).powi(3);
                (cx + (c.to.0 - cx) * t, cy + (c.to.1 - cy) * t)
            };
            let t = c.age / COMET;
            let glow = (1.0 - (t - 1.0).max(0.0) * 1.6).max(0.0);
            for off in [-0.6, 0.0, 0.6] {
                let (a, z) = (at(t - 0.45), at(t));
                p.streak((a.0, a.1 + off), (z.0, z.1 + off), [0.0; 3], dim([0.6, 1.0, 1.2], glow * 0.8));
            }
        }
        if let Some(t) = self.intro {
            self.draw_intro(&mut p, t);
        }
        if limits.bloom > 0.0 {
            p.bloom(0.42, limits.bloom);
        }
        p.show(b);
        if limits.drops > 0 && lit >= 1.0 {
            let color = if blocked { (190, 60, 110) } else { (40, 170, 220) };
            self.sky.draw_rain(b, &p, self.hole.as_ref(), self.time, color);
        }
        self.flow.draw_glyphs(b);
        self.pixels = p;
    }

    /// A red breath at the edges of the screen while someone waits for the human.
    fn alarm(&self, p: &mut Pixels) {
        let breath = 0.5 + 0.5 * (self.time * 4.2).sin();
        let reach = (p.w / 14).max(3);
        for x in 0..reach.min(p.w) {
            let f = (1.0 - x as f32 / reach as f32).powi(2) * (0.03 + 0.13 * breath);
            for y in 0..p.h {
                p.add(x as i32, y as i32, [f, f * 0.08, f * 0.2]);
                p.add((p.w - 1 - x) as i32, y as i32, [f, f * 0.08, f * 0.2]);
            }
        }
    }

    fn draw_intro(&mut self, p: &mut Pixels, t: f32) {
        let (cx, cy) = self.center();
        if t < FLASH {
            // Matter piling up until it cannot hold.
            let r = 0.6 + 5.0 * (t / FLASH).powi(3);
            for y in -14..=14 {
                for x in -14..=14 {
                    let d = ((x * x + y * y) as f32).sqrt() / r;
                    p.add(cx as i32 + x, cy as i32 + y, dim([0.8, 1.0, 1.2], (-d * d).exp() * 1.4));
                }
            }
            return;
        }
        let after = t - FLASH;
        let flash = (1.0 - after / 0.45).max(0.0).powi(2);
        if flash > 0.0 {
            for c in &mut p.data {
                *c = blend(*c, [1.1, 1.3, 1.5], flash * 0.92);
            }
        }
        // The name, burning itself in from left to right and out again.
        let word = "SINGULARITY";
        let scale = (p.w * 7 / 10 / font::width(word)).clamp(1, 3);
        let (w, h) = (font::width(word) * scale, font::HEIGHT * scale);
        let (x, y) = ((p.w as i32 - w as i32) / 2, (cy as i32 - h as i32 / 2).max(0));
        let gone = ((t - (INTRO - 0.7)) / 0.7).clamp(0.0, 1.0);
        let n = word.len() as f32;
        let rng = &mut self.rng;
        let noise: Vec<f32> = (0..word.len() * 35).map(|_| rng.unit()).collect();
        font::draw(p, x, y, scale, word, |i, gx, gy| {
            let on = ((after - 0.10) * 2.2 - i as f32 / n).clamp(0.0, 0.35) / 0.35;
            let grain = noise[i * 35 + gy * 5 + gx];
            if grain > on * 1.05 || grain < gone * 1.05 {
                return [0.0; 3];
            }
            let heat = (1.0 - (after * 2.2 - i as f32 / n - 0.35)).clamp(0.0, 1.0);
            blend([0.35, 1.05, 1.35], [1.8, 1.9, 2.0], heat)
        });
    }
}


/// Subagents circle the card of the agent that sent them out.
fn satellites(p: &mut Pixels, r: Rect, n: usize, time: f32) {
    let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, (r.y * 2 + r.h) as f32);
    let (rx, ry) = (r.w as f32 * 0.5 + 3.5, r.h as f32 + 4.0);
    // Around a rectangle rather than through it: a rounded, not quite elliptic orbit.
    let at = |a: f32| {
        let round = |v: f32| v.signum() * v.abs().powf(0.45);
        (cx + rx * round(a.cos()), cy + ry * round(a.sin()))
    };
    let color = light(theme::VIOLET);
    for i in 0..n.min(8) {
        let a = time * 1.5 + i as f32 * std::f32::consts::TAU / n.min(8) as f32;
        const TAIL: usize = 14;
        for k in 0..TAIL {
            let t = 1.0 - k as f32 / TAIL as f32;
            p.streak(at(a - k as f32 * 0.055), at(a - (k + 1) as f32 * 0.055), dim(color, 0.9 * t * t), dim(color, 0.8 * t * t));
        }
        let (x, y) = at(a);
        p.splat(x, y, [1.5, 1.4, 1.8]);
        p.splat(x + 0.6, y, dim(color, 0.8));
        p.splat(x - 0.6, y, dim(color, 0.8));
    }
}

/// Two beams of light along the axis, for when it gets really busy.
fn jets(p: &mut Pixels, hole: &Hole, power: f32, time: f32) {
    if power <= 0.02 {
        return;
    }
    let start = hole.shadow() * 0.9;
    let len = hole.cy * 1.05;
    for up in [-1.0f32, 1.0] {
        let mut d = start;
        while d < len {
            let y = hole.cy + up * d;
            let t = d / len;
            // Knots travel outward.
            let knot = 0.60 + 0.40 * ((d * 0.33 - time * 26.0).sin() * (d * 0.11 - time * 9.0).sin());
            let width = 0.8 + 3.4 * t;
            let sway = (d * 0.05 - time * 2.2).sin() * 1.3 * t;
            let glow = power * 0.42 * (1.0 - t).powf(1.3) * knot;
            let reach = (width * 2.4) as i32 + 1;
            for x in -reach..=reach {
                let off = (x as f32 - sway) / width;
                p.add((hole.cx + x as f32) as i32, y as i32, dim([0.40, 0.75, 1.15], glow * (-off * off).exp()));
            }
            d += 1.0;
        }
    }
}
