//! The top screen.
pub mod calm;
pub mod cards;
pub mod flow;
pub mod hole;
pub mod hud;
pub mod layout;
pub mod scene;
pub mod sky;

use super::lang::tr;
use super::theme::{self, rgb, Rgb};
use super::world::World;
use crate::config::Fx;
use crate::gfx::buffer::{width, Buffer, Style};
use crate::gfx::color::mix;
use crate::gfx::font;
use crate::gfx::pixels::{blend, tone};
use crate::layout::{Rect, Toward};
use crate::proto::*;
use scene::Scene;
use std::collections::{HashMap, HashSet};

/// Something on the top screen that reacts to a click.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Pane(PaneId),
    Flow,
    Find,
    Instruct,
    New,
    NextBlocked,
    End,
    Effects,
    Help,
    Leave,
    NextPage,
}

const GROUND: Rgb = (3, 4, 10);
pub const HEADER: u16 = 2;
const FOOTER: u16 = 1;
/// How long a card takes to unfold.
const UNFOLD: f32 = 0.45;

/// What the human is up to with many agents.
#[derive(Default)]
pub struct Ops {
    /// Who waits, in the order they will be shown.
    pub queue: Vec<PaneId>,
    /// Chosen for a common instruction.
    pub marks: HashSet<PaneId>,
    /// FLOW is on and will open the next one by itself.
    pub flow: bool,
    /// The first digit of a number, while the second may still come.
    pub digits: Option<usize>,
}

pub struct Top {
    pub ops: Ops,
    /// Load of the machine, 0 to 1.
    pub cpu: f32,
    /// Put the show on hold when it is hidden or in the way.
    pub auto_calm: bool,
    /// There is a herdr session that could move in.
    pub herdr: bool,
    calm: calm::Calm,
    /// Share of the core that no card covers; none if the cards are in need of its room.
    visible: f32,
    /// For how many agents and which size that was worked out.
    judged: (usize, (u16, u16)),
    /// What the human has asked for.
    fx: Fx,
    selected: Option<PaneId>,
    page: usize,
    pages: usize,
    /// The rows at the bottom belong to the queue.
    below: bool,
    size: (u16, u16),
    /// Where the cards belong.
    cards: Vec<(PaneId, usize, Rect)>,
    /// Where they are on their way there.
    moving: HashMap<PaneId, Moving>,
    zones: Vec<(Rect, Hit)>,
    time: f32,
    scene: Scene,
}

struct Moving {
    at: [f32; 4],
    /// Seconds since it began to unfold; negative while it waits.
    age: f32,
    /// A colored flash after something happened to it.
    flash: (f32, Rgb),
}

impl Moving {
    fn rect(&self) -> Rect {
        let [x, y, w, h] = self.at.map(|v| v.round().max(0.0) as u16);
        Rect { x, y, w, h }
    }
}

fn floats(r: Rect) -> [f32; 4] {
    [r.x as f32, r.y as f32, r.w as f32, r.h as f32]
}

impl Top {
    pub fn new(fx: Fx) -> Top {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        Top { ops: Ops::default(), cpu: 0.0, auto_calm: true, herdr: false, calm: calm::Calm::default(), visible: 1.0, judged: (0, (0, 0)), fx, selected: None, page: 0, pages: 1, below: false, size: (0, 0), cards: Vec::new(), moving: HashMap::new(), zones: Vec::new(), time: 0.0, scene: Scene::new(seed) }
    }

    pub fn fx(&self) -> Fx {
        self.fx
    }

    /// What is on right now, and why, if it is less than asked for.
    pub fn show(&self) -> Fx {
        if self.paused().is_some() { Fx::Off } else { self.fx }
    }

    pub fn paused(&self) -> Option<calm::Why> {
        self.calm.why().filter(|_| self.auto_calm && self.fx != Fx::Off)
    }

    pub fn set_fx(&mut self, fx: Fx) {
        self.fx = fx;
    }

    /// Whether the screen moves by itself.
    pub fn alive(&self) -> bool {
        self.show() != Fx::Off
    }

    /// Plays the opening. The screen can be used all the while.
    pub fn begin(&mut self) {
        if self.alive() {
            self.scene.intro = Some(0.0);
        }
    }

    pub fn skip_intro(&mut self) {
        self.scene.intro = None;
        for m in self.moving.values_mut() {
            m.age = m.age.max(0.0);
        }
    }

    pub fn event(&mut self, pane: PaneId, event: &Event, world: &World) {
        let text = match event {
            Event::Closed => world.screens.get(&pane).map(|s| s.text()).unwrap_or_default(),
            _ => Vec::new(),
        };
        if self.alive() {
            self.scene.event(event, self.card(pane), world.pane(pane), &text);
        }
        let color = match event {
            Event::Blocked => theme::RED,
            Event::Done => theme::GREEN,
            Event::Prompted => theme::WHITE,
            _ => return,
        };
        if let Some(m) = self.moving.get_mut(&pane) {
            m.flash = (1.0, color);
        }
    }

    pub fn update(&mut self, dt: f32, world: &World, size: (u16, u16)) {
        self.time += dt;
        let resized = size != self.size;
        self.size = size;
        self.place(world);
        if self.scene.intro.is_none() {
            self.calm.update(dt, self.visible, self.cpu);
        }
        let still = !self.alive();
        let mut newborn = Vec::new();
        for (i, (id, _, r)) in self.cards.iter().enumerate() {
            let m = self.moving.entry(*id).or_insert_with(|| {
                newborn.push((*id, i, *r));
                Moving { at: floats(*r), age: 0.0, flash: (0.0, theme::WHITE) }
            });
            m.age += dt;
            m.flash.0 = (m.flash.0 - dt * 1.4).max(0.0);
            let pull = if resized || still { 1.0 } else { 1.0 - (-dt * 9.0).exp() };
            for (at, to) in m.at.iter_mut().zip(floats(*r)) {
                *at += (to - *at) * pull;
                if (to - *at).abs() < 0.3 {
                    *at = to;
                }
            }
        }
        let cards = &self.cards;
        self.moving.retain(|id, _| cards.iter().any(|c| c.0 == *id));
        if !self.alive() {
            return;
        }
        for (id, i, r) in newborn {
            let wait = match self.scene.intro {
                // One after the other, once the name has burned in.
                Some(t) => (scene::INTRO - 1.3 - t).max(0.0) + i as f32 * 0.07,
                // The first look at agents that were there before us needs no birth.
                None if self.time <= dt => -UNFOLD,
                None => self.scene.born(r),
            };
            if let Some(m) = self.moving.get_mut(&id) {
                m.age = -wait;
            }
        }
        let now = self.positions();
        self.scene.update(dt, self.show(), world, &now, size);
    }

    fn positions(&self) -> Vec<(PaneId, Rect)> {
        self.cards.iter().filter_map(|c| self.moving.get(&c.0).filter(|m| m.age >= 0.0).map(|m| (c.0, m.rect()))).collect()
    }

    fn place(&mut self, world: &World) {
        let (w, h) = self.size;
        let area = Rect { x: 0, y: HEADER.min(h), w, h: h.saturating_sub(HEADER + FOOTER) };
        let mut order: Vec<(usize, PaneId)> = world.order().into_iter().enumerate().map(|(i, id)| (i + 1, id)).collect();
        // Who waits must be on screen at any size: between the cards, or else below them.
        let n = order.len();
        let strip = |yes: bool| yes && area.h >= layout::QUEUE_ROWS * 2;
        let above = |yes: bool| if yes { Rect { h: area.h - layout::QUEUE_ROWS, ..area } } else { area };
        let below = strip(middle_room(&layout::arrange(n, area).cards, self.size, 96).is_none());
        if self.judged != (n, self.size) {
            self.judged = (n, self.size);
            let usual = layout::arrange(n, above(below));
            self.visible = if layout::is_cramped(n, above(below)) { 0.0 } else { core_in_view(&usual.cards, self.size) };
        }
        // Without the show, the middle belongs to the cards as well.
        let crowd = self.paused() == Some(calm::Why::Crowded);
        self.below = if crowd { strip(true) } else { below };
        let area = above(self.below);
        let arrange = if crowd { layout::fill } else { layout::arrange };
        let per_page = arrange(n, area).per_page.max(1);
        self.pages = order.len().div_ceil(per_page).max(1);
        self.page = self.page.min(self.pages - 1);
        if self.pages > 1 {
            // Nobody has to turn pages to find out who is waiting.
            order.sort_by_key(|(_, id)| world.pane(*id).is_none_or(|p| p.status != Status::Blocked));
        }
        let page: Vec<_> = order.into_iter().skip(self.page * per_page).take(per_page).collect();
        let rects = arrange(page.len(), area).cards;
        self.cards = page.into_iter().zip(rects).map(|((n, id), r)| (id, n, r)).collect();
    }

    pub fn turn_page(&mut self, by: i32) {
        self.page = (self.page as i32 + by).rem_euclid(self.pages as i32) as usize;
    }

    pub fn selected(&self, world: &World) -> Option<PaneId> {
        self.selected.filter(|s| world.pane(*s).is_some()).or(self.cards.first().map(|c| c.0))
    }

    pub fn select(&mut self, id: PaneId) {
        self.selected = Some(id);
    }

    /// Selects the nearest card in a direction.
    pub fn go(&mut self, toward: Toward, world: &World) {
        let Some(from) = self.selected(world).and_then(|s| self.card(s)) else { return };
        let center = |r: Rect| ((r.x + r.w / 2) as f32, (r.y + r.h / 2) as f32 * 2.0);
        let (fx, fy) = center(from);
        let distance = |r: Rect| {
            let (x, y) = center(r);
            let (ahead, aside) = match toward {
                Toward::Left => (fx - x, y - fy),
                Toward::Right => (x - fx, y - fy),
                Toward::Up => (fy - y, x - fx),
                Toward::Down => (y - fy, x - fx),
            };
            // Only what lies in that direction rather than beside it.
            (ahead > 0.5 && aside.abs() <= ahead).then(|| ahead + 3.0 * aside.abs())
        };
        let next = self.cards.iter().filter_map(|c| Some((distance(c.2)?, c.0))).min_by(|a, b| a.0.total_cmp(&b.0));
        match (next, toward) {
            (Some((_, id)), _) => self.selected = Some(id),
            (None, Toward::Down | Toward::Right) if self.pages > 1 => self.turn_page(1),
            (None, Toward::Up | Toward::Left) if self.pages > 1 => self.turn_page(-1),
            _ => {}
        }
    }

    /// Where a pane's card is right now.
    pub fn card(&self, id: PaneId) -> Option<Rect> {
        self.moving.get(&id).map(|m| m.rect())
    }

    pub fn hit(&self, x: u16, y: u16) -> Option<Hit> {
        let card = self.cards.iter().find(|c| c.2.contains(x, y)).map(|c| Hit::Pane(c.0));
        self.zones.iter().rev().find(|z| z.0.contains(x, y)).map(|z| z.1).or(card)
    }

    pub fn draw(&mut self, world: &World, b: &mut Buffer) {
        self.zones.clear();
        b.fill(Style { bg: rgb(GROUND), ..Style::default() });
        if self.alive() {
            let now = self.positions();
            self.scene.draw(self.show(), world, &now, b);
        }
        for i in 0..self.cards.len() {
            self.draw_card(i, world, b);
        }
        self.instruments(world, b);
        if world.state.panes.is_empty() {
            let s = tr(" no agents yet — press n to wake the first one ", " まだ誰もいません — n で最初のエージェントを起動 ");
            let y = if self.alive() { b.h as i32 * 4 / 5 } else { b.h as i32 / 2 };
            b.text_over((b.w as i32 - width(s) as i32) / 2, y, s, rgb(theme::WHITE), attr::BOLD);
            if self.herdr {
                let s = tr(" coming from herdr? leave with q and run: sng import herdr ", " herdr から移すには、q で離れて sng import herdr ");
                b.text_over((b.w as i32 - width(s) as i32) / 2, y + 1, s, rgb(theme::SLATE), 0);
            }
        }
        // The opening begins in the dark.
        if self.scene.intro.is_none_or(|t| t > scene::FLASH + 0.5) || !self.alive() {
            self.header(world, b);
            self.footer(world, b);
        }
    }

    fn draw_card(&mut self, i: usize, world: &World, b: &mut Buffer) {
        let (id, number, _) = self.cards[i];
        let (Some(info), Some(m)) = (world.pane(id), self.moving.get(&id)) else { return };
        if m.age < 0.0 {
            return;
        }
        let r = m.rect();
        let r = Rect { w: r.w.min(b.w.saturating_sub(r.x)), h: r.h.min(b.h.saturating_sub(r.y)), ..r };
        let alive = self.alive();
        let blocked = info.status == Status::Blocked;
        let busy = info.status == Status::Working || (info.status == Status::Shell && world.rate(id) > 20.0);
        let (flash, flash_color) = m.flash;
        // Dark glass: the light behind shines through a little.
        let mut ground = vec![GROUND; r.w as usize * r.h as usize];
        let mut saved = Vec::new();
        if alive {
            let p = &self.scene.pixels;
            for y in 0..r.h {
                for x in 0..r.w {
                    let (px, py) = ((r.x + x) as i32, (r.y + y) as i32 * 2);
                    let behind = tone(blend(p.get(px, py), p.get(px, py + 1), 0.5));
                    let g = mix((5, 8, 18), behind, 0.13);
                    ground[y as usize * r.w as usize + x as usize] = mix(g, flash_color, flash * flash * 0.35);
                    if m.age < UNFOLD {
                        saved.push(b.get(r.x + x, r.y + y).clone());
                    }
                }
            }
        }
        let card = cards::Card {
            number,
            info,
            since_ms: info.since_ms + world.at.elapsed().as_millis() as u64,
            screen: world.screens.get(&id),
            activity: world.activity.get(&id),
            selected: self.selected(world) == Some(id),
            marked: self.ops.marks.contains(&id),
            pulse: if !alive { 1.0 } else if blocked { 0.5 + 0.5 * (self.time * 5.5).sin() } else { flash },
            comet: (alive && busy).then_some(self.time * 0.30 + id as f32 * 0.137),
        };
        cards::draw(b, r, &card, &|x, y| ground[(y - r.y) as usize * r.w as usize + (x - r.x) as usize]);

        if m.age < UNFOLD && !saved.is_empty() {
            // Opens from its middle line, its characters still settling.
            let open = (m.age / UNFOLD).powf(0.6) * r.h as f32 / 2.0 + 0.5;
            let noise = 1.0 - m.age / UNFOLD;
            let color = rgb(theme::status_color(info.status));
            for y in 0..r.h {
                let off = (y as f32 + 0.5 - r.h as f32 / 2.0).abs();
                for x in 0..r.w {
                    let (cx, cy) = ((r.x + x) as i32, (r.y + y) as i32);
                    if off > open {
                        b.set(cx, cy, saved[y as usize * r.w as usize + x as usize].clone());
                    } else if off > open - 1.0 || self.scene.rng.unit() < noise * 0.5 {
                        let g = sky::random_glyph(&mut self.scene.rng);
                        b.text_over(cx, cy, g.encode_utf8(&mut [0; 4]), color, 0);
                    }
                }
            }
        }
    }

    /// The gauges in the free space above and below the core.
    fn instruments(&mut self, world: &World, b: &mut Buffer) {
        if self.scene.intro.is_some() {
            return;
        }
        let (cx, cy, shadow) = hole::Hole::geometry(b.w as usize, b.h as usize * 2);
        let rects: Vec<Rect> = self.cards.iter().map(|c| c.2).collect();

        let top_rows = ((cy - shadow * 2.0) / 2.0) as i32 - HEADER as i32;
        let text = format!("{:.1}%", self.scene.hud.index);
        let (x, w) = gap(&rects, b.w, (HEADER, HEADER + 6), 44);
        if self.alive() && top_rows >= 5 && w as usize >= font::width(&text) + 2 {
            let label = "SINGULARITY INDEX";
            b.text_over(x as i32 + (w as i32 - label.len() as i32) / 2, HEADER as i32, label, rgb(theme::SLATE), 0);
            let gx = cx as i32 - font::width(&text) as i32 / 2;
            digits(b, gx, HEADER as i32 + 1, &text);
        }

        let (y0, y1) = below_core((b.w, b.h));
        let rows = y1.saturating_sub(y0);
        let (x, w) = gap(&rects, b.w, (y0, y1), 64);
        if !self.ops.queue.is_empty() || self.ops.flow {
            // Who waits matters more than who did what. Above the skyline if there is
            // room for both; and if the middle is taken, below everyone.
            let r = if let Some(Rect { x, w, .. }) = middle_room(&rects, (b.w, b.h), 96).filter(|_| !self.below) {
                let bars = if self.alive() && rows >= 12 { 4 } else { 0 };
                if bars > 0 {
                    self.scene.hud.draw_total(b, Rect { x: x + w / 6, y: y1 - 3, w: w * 2 / 3, h: 3 });
                }
                Rect { x, y: y0, w, h: rows - bars }
            } else {
                let h = layout::QUEUE_ROWS.min(b.h.saturating_sub(HEADER + FOOTER));
                let y = match rects.iter().map(|r| r.y + r.h).max() {
                    // Nothing else is there while the show is paused.
                    Some(end) if self.below && self.paused().is_some() => (end + 1).min(y1 + 1 - h),
                    _ => y1 + 1 - h,
                };
                let h = y1 + 1 - y;
                let (x, w) = if self.below { gap(&rects, b.w, (y, y1), 120) } else { (1, b.w.saturating_sub(2)) };
                Rect { x, y, w, h }
            };
            if !self.cards.iter().any(|c| c.2.y + c.2.h > r.y && c.2.y < r.y + r.h && c.2.x + c.2.w > r.x && c.2.x < r.x + r.w) {
                self.waiting(world, b, r);
            }
            return;
        }
        if !self.alive() {
            return;
        }
        if rows >= 3 && w >= 24 && !world.state.panes.is_empty() {
            let bars = if rows >= 8 { 3 } else { rows.saturating_sub(3).min(2) };
            let log = (rows - bars - (bars > 0) as u16).min(8);
            let calm = self.show() < Fx::High;
            self.scene.hud.draw_total(b, Rect { x, y: y1 - bars, w, h: bars });
            let mut rng = self.scene.rng.clone();
            self.scene.hud.draw_log(b, Rect { x, y: y1 - bars - (bars > 0) as u16 - log, w, h: log }, &mut rng, calm);
        }
    }

    /// The queue: who waits, for how long, and what for.
    fn waiting(&mut self, world: &World, b: &mut Buffer, r: Rect) {
        let n = self.ops.queue.len();
        let title = match (n, self.ops.flow) {
            (0, _) => tr("everyone is at work — FLOW opens the next one who waits", "全員稼働中 — 返事待ちが出たら自動で開きます").to_string(),
            (_, true) => format!("WAITING {n}  ▸ FLOW"),
            _ => format!("WAITING {n}"),
        };
        let age = world.at.elapsed().as_millis() as u64;
        let color = if n == 0 { theme::GREEN } else { theme::WHITE };
        let x = r.x as i32;
        b.text_over(x, r.y as i32, &crate::gfx::buffer::fit(&title, r.w as usize), rgb(color), attr::BOLD);
        let order = world.order();
        let room = r.h.saturating_sub(1) as usize;
        // The last row says how many more there are, if there are more.
        let shown = if n > room { room.saturating_sub(1) } else { n };
        for (i, id) in self.ops.queue.iter().take(shown).enumerate() {
            let Some(p) = world.pane(*id) else { continue };
            let y = (r.y + 1) as i32 + i as i32;
            let c = theme::status_color(p.status);
            let number = order.iter().position(|o| o == id).map_or(0, |i| i + 1);
            let head = format!("{} {number:>2} ", theme::status_sign(p.status));
            let time = format!(" {:>3} ", crate::cli::duration(p.since_ms + age));
            let who = (r.w as usize / 3).clamp(8, 34);
            let mut at = x + b.text_over(x, y, &head, rgb(c), attr::BOLD);
            let name = cards::short_name(&p.name, if p.topic.is_empty() { who - 1 } else { (who / 2).max(7) });
            let used = b.text_over(at, y, &name, rgb(theme::WHITE), attr::BOLD) + 1;
            b.text_over(at + used, y, &crate::gfx::buffer::fit(&p.topic, (who - 1).saturating_sub(used as usize)), rgb(theme::SLATE), 0);
            at += who as i32;
            at += b.text_over(at, y, &time, rgb(mix(c, theme::WHITE, 0.3)), 0);
            let left = (x + r.w as i32 - at).max(0) as usize;
            let gist = cards::gist(p, world.screens.get(id));
            b.text_over(at, y, &crate::gfx::buffer::fit(&gist, left), rgb(mix(c, theme::WHITE, 0.62)), 0);
            self.zones.push((Rect { x: r.x, y: y as u16, w: r.w, h: 1 }, Hit::Pane(*id)));
        }
        if n > shown && room > 0 {
            b.text_over(x, (r.y + r.h) as i32 - 1, &format!("+{}", n - shown), rgb(theme::SLATE), 0);
        }
    }

    fn header(&mut self, world: &World, b: &mut Buffer) {
        let blocked = world.count(Status::Blocked);
        let mut logo = "◉ SINGULARITY".to_string();
        // Now and then the name slips.
        let slip = (self.time * 0.21).fract();
        if self.show() >= Fx::High && slip < 0.035 {
            let mut rng = self.scene.rng.clone();
            logo = logo.chars().map(|c| if c != ' ' && rng.unit() < 0.35 { sky::random_glyph(&mut rng) } else { c }).collect();
        }
        let mut x = b.text_over(1, 0, &logo, rgb(theme::CYAN), attr::BOLD) + 4;
        if self.alive() && b.h > 6 {
            // A light sweeping along below.
            for i in 0..b.w {
                let at = i as f32 / b.w.max(1) as f32;
                let near = 1.0 - ((at - (self.time * 0.13).fract()).rem_euclid(1.0) * 5.0).min(1.0);
                let c = mix((18, 30, 52), theme::CYAN, near.powi(3) * 0.8);
                b.text_over(i as i32, 1, "─", rgb(c), 0);
            }
        }
        let facts = [
            (format!("AGENTS {}", world.state.panes.len()), theme::WHITE),
            (format!("ACTIVE {}", world.count(Status::Working)), theme::CYAN),
            (format!("BLOCKED {blocked}"), if blocked > 0 { theme::RED } else { theme::SLATE }),
        ];
        let mut facts = facts.to_vec();
        let done = world.count(Status::Done);
        if done > 0 {
            facts.push((format!("DONE {done}"), theme::GREEN));
        }
        let age = world.at.elapsed().as_millis() as u64;
        if let Some(ms) = self.ops.queue.iter().filter_map(|p| world.pane(*p)).map(|p| p.since_ms + age).max() {
            // Waiting agents cost the most after a while; say so more and more loudly.
            let heat = (ms as f32 / 180_000.0).min(1.0);
            facts.push((format!("OLDEST {}", crate::cli::duration(ms)), mix(theme::AMBER, theme::RED, heat)));
        }
        let agents = world.state.panes.iter().filter(|p| p.kind != Kind::Other).count();
        if let Some(load) = (world.count(Status::Working) * 100).checked_div(agents) {
            facts.push((format!("LOAD {load}%"), theme::CYAN));
        }
        facts.push((format!("{} ch/s", thousands(world.total_rate() as u64)), theme::WHITE));
        if self.ops.flow {
            facts.insert(0, ("▸ FLOW".into(), theme::GREEN));
        }
        for (s, c) in facts {
            if x as usize + width(&s) > b.w as usize {
                break;
            }
            if s.starts_with("BLOCKED") && blocked > 0 {
                self.zones.push((Rect { x: x as u16, y: 0, w: width(&s) as u16, h: 1 }, Hit::NextBlocked));
            }
            x += b.text_over(x, 0, &s, rgb(c), attr::BOLD) + 3;
        }
    }

    fn footer(&mut self, world: &World, b: &mut Buffer) {
        let Some(y) = b.h.checked_sub(1) else { return };
        let mut items = vec![];
        if !world.state.panes.is_empty() {
            items.push((format!("space {}", if self.ops.flow { tr("stop FLOW", "FLOW を止める") } else { "FLOW" }), Hit::Flow));
            items.push((tr("/ find", "/ 検索").to_string(), Hit::Find));
        }
        if !self.ops.marks.is_empty() {
            items.push((format!("i {}", tr("instruct {}", "{} 体に指示").replace("{}", &self.ops.marks.len().to_string())), Hit::Instruct));
        }
        if let Some(d) = self.ops.digits {
            items.insert(0, (format!("{d}_ …"), Hit::Help));
        }
        items.push((tr("n new", "n 新規").to_string(), Hit::New));
        if self.pages > 1 {
            items.push((format!("tab {} {}/{}", tr("page", "ページ"), self.page + 1, self.pages), Hit::NextPage));
        }
        if world.count(Status::Blocked) > 0 {
            items.push((tr("b next blocked", "b 返事待ちへ").into(), Hit::NextBlocked));
        }
        if !world.state.panes.is_empty() {
            items.push((tr("x end", "x 終了").into(), Hit::End));
        }
        let paused = if self.paused().is_some() { tr(" (paused)", "（休止中）") } else { "" };
        items.push((format!("f {}:{}{paused}", tr("effects", "演出"), format!("{:?}", self.fx).to_lowercase()), Hit::Effects));
        items.push((tr("? keys", "? 操作").into(), Hit::Help));
        items.push((tr("q leave", "q 離れる").into(), Hit::Leave));
        let mut x = 1;
        for (s, hit) in items {
            if x as usize + width(&s) > b.w as usize {
                break;
            }
            let (key, rest) = s.split_once(' ').unwrap_or((&s, ""));
            let start = x;
            x += b.text_over(x, y as i32, key, rgb(theme::CYAN), attr::BOLD);
            x += b.text_over(x, y as i32, &format!(" {rest}"), rgb(theme::SLATE), 0);
            self.zones.push((Rect { x: start as u16, y, w: (x - start) as u16, h: 1 }, hit));
            x += 3;
        }
    }
}

/// Large digits made of half blocks, laid over whatever is there.
fn digits(b: &mut Buffer, x: i32, y: i32, text: &str) {
    let mut p = crate::gfx::pixels::Pixels::default();
    p.resize(font::width(text), font::HEIGHT + 1);
    font::draw(&mut p, 0, 0, 1, text, |_, _, _| [1.0; 3]);
    for cy in 0..(p.h / 2) as i32 {
        for cx in 0..p.w as i32 {
            let (up, down) = (p.get(cx, cy * 2)[0] > 0.0, p.get(cx, cy * 2 + 1)[0] > 0.0);
            let s = match (up, down) {
                (true, true) => "█",
                (true, false) => "▀",
                (false, true) => "▄",
                _ => continue,
            };
            let c = mix(theme::CYAN, theme::WHITE, 0.75 - cy as f32 * 0.22);
            b.text_over(x + cx, y + cy, s, rgb(c), 0);
        }
    }
}

/// 12480 → `12,480`
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The free columns between the cards on both sides in some rows, symmetric around the core.
fn gap(cards: &[Rect], screen: u16, (y0, y1): (u16, u16), max: u16) -> (u16, u16) {
    let (mut x0, mut x1, cx) = (1, screen.saturating_sub(1), screen / 2);
    for r in cards.iter().filter(|r| r.y < y1 && r.y + r.h > y0) {
        if r.x + r.w / 2 <= cx {
            x0 = x0.max(r.x + r.w + 2);
        } else {
            x1 = x1.min(r.x.saturating_sub(2));
        }
    }
    let half = cx.saturating_sub(x0).min(x1.saturating_sub(cx)).min(max / 2);
    (cx - half, half * 2)
}

/// How much of the core and its disk the cards leave uncovered, 0 to 1.
fn core_in_view(cards: &[Rect], (w, h): (u16, u16)) -> f32 {
    let (cx, cy, shadow) = hole::Hole::geometry(w as usize, h as usize * 2);
    let near = |x: u16, y: u16| ((x as f32 - cx) / 2.2).hypot(y as f32 * 2.0 - cy) < shadow * 1.8;
    let spots = (0..h).flat_map(|y| (0..w).step_by(3).map(move |x| (x, y))).filter(|(x, y)| near(*x, *y));
    let (all, free) = spots.fold((0, 0), |(all, free), (x, y)| (all + 1, free + !cards.iter().any(|c| c.contains(x, y)) as u32));
    if all == 0 { 1.0 } else { free as f32 / all as f32 }
}

/// The rows between the core and the footer.
fn below_core((w, h): (u16, u16)) -> (u16, u16) {
    let (_, cy, shadow) = hole::Hole::geometry(w as usize, h as usize * 2);
    (((cy + shadow * 1.75) / 2.0) as u16 + 1, h.saturating_sub(FOOTER + 1))
}

/// Where the queue fits below the core, between the cards.
fn middle_room(cards: &[Rect], size: (u16, u16), max: u16) -> Option<Rect> {
    let (y0, y1) = below_core(size);
    let (x, w) = gap(cards, size.0, (y0, y1), max);
    (y1.saturating_sub(y0) >= 6 && w >= 40).then(|| Rect { x, y: y0, w, h: y1 - y0 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::world::{fake_pane, fake_screen};
    use crate::config::Fx;
    use crate::layout::Node;

    pub fn world(n: u32) -> World {
        let mut w = World::default();
        let status = |i| [Status::Working, Status::Idle, Status::Done, Status::Shell, Status::Exited][i as usize % 5];
        let mut panes: Vec<PaneInfo> = (1..=n).map(|i| fake_pane(i, 100 + i, &format!("claude:p{i}"), status(i))).collect();
        for p in &mut panes {
            p.tool = Some(("Edit".into(), "日本語のファイル名.rs".into()));
            p.subagents = (0..p.id % 4).map(|i| Subagent { id: i.to_string(), kind: "Explore".into() }).collect();
        }
        let tabs = panes.iter().map(|p| TabInfo { id: p.tab, root: Node::Leaf(p.id), focus: p.id, zoom: None, viewers: 0 }).collect();
        w.apply(&ServerMsg::State(State { panes, tabs }));
        for i in 1..=n {
            w.apply(&fake_screen(i, 80, 24, &["● 認証モジュールを読んでいます", "", "  Reading 12 files…", "done"]));
            w.apply(&ServerMsg::Beat(vec![Beat { pane: i, chars: 100 * i, sample: "abc日本ﾈ".into() }]));
        }
        w
    }

    fn text(b: &Buffer) -> String {
        (0..b.h).map(|y| (0..b.w).map(|x| b.get(x, y).ch).filter(|c| *c != '\0').collect::<String>() + "\n").collect()
    }

    const LEVELS: [Fx; 4] = [Fx::Off, Fx::Low, Fx::High, Fx::Max];

    #[test]
    fn tiny_sizes_never_panic() {
        for fx in LEVELS {
            for n in [0, 1, 2, 5, 40] {
                let w = world(n);
                for (cols, rows) in [(0, 0), (1, 1), (2, 1), (1, 9), (7, 3), (20, 5), (60, 16), (80, 24), (300, 100), (300, 6), (12, 90)] {
                    let mut t = Top::new(fx);
                    for _ in 0..3 {
                        t.update(0.1, &w, (cols, rows));
                        t.draw(&w, &mut Buffer::new(cols, rows));
                    }
                    for e in [Event::Spawned { name: "x".into() }, Event::Blocked, Event::Done, Event::Closed, Event::ToolStart { name: "Bash".into(), detail: "ls".into() }] {
                        t.event(1, &e, &w);
                    }
                    t.update(0.5, &w, (cols, rows));
                    t.draw(&w, &mut Buffer::new(cols, rows));
                    t.hit(0, 0);
                }
            }
        }
    }

    #[test]
    fn every_agent_is_reachable_at_a_usable_size() {
        for (cols, rows) in [(60, 16), (80, 24), (120, 40), (220, 60)] {
            for n in [1, 3, 9, 40] {
                let w = world(n);
                let mut t = Top::new(Fx::High);
                let mut found = std::collections::BTreeSet::new();
                for _ in 0..40 {
                    t.update(0.03, &w, (cols, rows));
                    t.draw(&w, &mut Buffer::new(cols, rows));
                    let mut next = false;
                    for y in 0..rows {
                        for x in 0..cols {
                            match t.hit(x, y) {
                                Some(Hit::Pane(id)) => {
                                    found.insert(id);
                                }
                                Some(Hit::NextPage) => next = true,
                                _ => {}
                            }
                        }
                    }
                    if !next {
                        break;
                    }
                    t.turn_page(1);
                }
                assert_eq!(found.len(), n as usize, "{cols}x{rows} with {n}");
            }
        }
    }

    #[test]
    fn who_waits_is_listed_at_every_usual_size() {
        for (cols, rows) in [(80, 24), (100, 30), (120, 30), (120, 36), (170, 48), (200, 54), (250, 70)] {
            for n in [1, 3, 6, 12, 20, 30] {
                let w = world(n);
                let mut t = Top::new(Fx::Off);
                t.ops.queue = (1..=n).collect();
                let mut b = Buffer::new(cols, rows);
                t.update(0.1, &w, (cols, rows));
                t.draw(&w, &mut b);
                let s = text(&b);
                assert!(s.contains(&format!("WAITING {n}")), "{cols}x{rows} with {n}:\n{s}");
                // Not just one or two of many.
                let listed = (1..=n).filter(|i| t.zones.iter().any(|z| z.0.h == 1 && z.1 == Hit::Pane(*i))).count();
                assert!(listed >= (n as usize).min(4), "{cols}x{rows} with {n} lists {listed}:\n{s}");
            }
        }
    }

    fn settled(fx: Fx, n: u32, size: (u16, u16)) -> (Top, Buffer) {
        let w = world(n);
        let mut t = Top::new(fx);
        let mut b = Buffer::new(size.0, size.1);
        for _ in 0..40 {
            t.update(0.05, &w, size);
            t.draw(&w, &mut b);
        }
        (t, b)
    }

    #[test]
    fn the_show_goes_on_as_long_as_it_can_be_seen() {
        for (n, size) in [(4, (200, 55)), (20, (200, 55)), (40, (200, 55)), (4, (120, 30)), (20, (120, 30)), (6, (80, 24))] {
            let (t, _) = settled(Fx::High, n, size);
            assert!(t.alive(), "{n} agents at {size:?}: {}", t.visible);
        }
        for (n, size) in [(60, (200, 55)), (100, (200, 55)), (300, (200, 55)), (40, (120, 30))] {
            let (t, b) = settled(Fx::High, n, size);
            assert!(!t.alive() && t.fx() == Fx::High, "{n} agents at {size:?}: {}", t.visible);
            assert!(text(&b).contains("effects:high (paused)"), "{}", text(&b));
        }
    }

    #[test]
    fn cards_grow_into_the_room_of_the_show() {
        let (t, b) = settled(Fx::High, 60, (200, 55));
        assert!(t.cards.iter().all(|c| c.2.h >= 5 && c.2.w >= 18), "{:?}", t.cards[0].2);
        assert!(text(&b).matches("Edit").count() >= 50, "what they do can be read:\n{}", text(&b));
    }

    #[test]
    fn it_comes_back_when_the_crowd_has_left() {
        let (mut t, mut b) = settled(Fx::High, 100, (200, 55));
        let w = world(20);
        for _ in 0..200 {
            t.update(0.05, &w, (200, 55));
        }
        assert!(t.alive());
        t.draw(&w, &mut b);
        assert!(!text(&b).contains("paused"));
    }

    #[test]
    fn the_queue_takes_the_room_the_show_has_left() {
        let w = world(100);
        let mut t = Top::new(Fx::High);
        t.ops.queue = (1..=30).collect();
        let mut b = Buffer::new(200, 55);
        for _ in 0..40 {
            t.update(0.05, &w, (200, 55));
        }
        t.draw(&w, &mut b);
        let listed = t.zones.iter().filter(|z| z.0.h == 1 && matches!(z.1, Hit::Pane(_))).count();
        assert!(listed >= 9, "{listed}\n{}", text(&b));
    }

    #[test]
    fn it_can_be_told_to_go_on_regardless() {
        let w = world(100);
        let mut t = Top::new(Fx::High);
        t.auto_calm = false;
        for _ in 0..40 {
            t.update(0.05, &w, (200, 55));
        }
        assert!(t.alive());
    }

    #[test]
    fn names_and_numbers_are_on_screen() {
        for fx in LEVELS {
            let w = world(4);
            let mut t = Top::new(fx);
            let mut b = Buffer::new(120, 40);
            t.update(0.1, &w, (120, 40));
            t.draw(&w, &mut b);
            let s = text(&b);
            for want in ["claude:p1", "claude:p4", "AGENTS 4", "Edit"] {
                assert!(s.contains(want), "{fx:?} lacks {want}:\n{s}");
            }
        }
    }

    #[test]
    fn blocked_stands_out_at_every_level() {
        for fx in LEVELS {
            for n in [3, 40] {
                let mut w = world(n);
                w.state.panes.last_mut().unwrap().status = Status::Blocked;
                let mut t = Top::new(fx);
                let mut b = Buffer::new(100, 30);
                for _ in 0..5 {
                    t.update(0.1, &w, (100, 30));
                }
                t.draw(&w, &mut b);
                let s = text(&b);
                assert!(s.contains("NEEDS YOU") && s.contains(&format!("p{n}")), "{fx:?}, {n} agents: even on a crowded screen\n{s}");
                assert!(s.contains("BLOCKED 1"));
            }
        }
    }

    #[test]
    fn a_blocked_card_shows_the_question() {
        let mut w = world(2);
        w.state.panes[0].status = Status::Blocked;
        let rule = "─".repeat(80);
        w.apply(&fake_screen(1, 80, 24, &["old output", &rule, " Bash command", "", "   npm publish", "", " Do you want to proceed?", " ❯ 1. Yes", "   2. No", "", " Esc to cancel"]));
        let mut t = Top::new(Fx::Low);
        let mut b = Buffer::new(120, 40);
        t.update(0.1, &w, (120, 40));
        t.draw(&w, &mut b);
        let s = text(&b);
        assert!(s.contains("npm publish") && !s.contains("old output"), "{s}");
    }

    #[test]
    fn arrows_walk_over_all_cards() {
        let w = world(6);
        let mut t = Top::new(Fx::Off);
        t.update(0.1, &w, (120, 40));
        t.draw(&w, &mut Buffer::new(120, 40));
        let mut seen = std::collections::BTreeSet::new();
        use crate::layout::Toward::*;
        for go in [Right, Down, Left, Down, Right, Up, Up, Left] {
            seen.insert(t.selected(&w).unwrap());
            t.go(go, &w);
        }
        seen.insert(t.selected(&w).unwrap());
        assert_eq!(seen.len(), 6);
    }

    #[test]
    fn frames_fit_the_budget() {
        // A large window, a dozen busy agents, everything on.
        let w = world(12);
        let mut t = Top::new(Fx::Max);
        let mut b = Buffer::new(200, 50);
        let mut painter = crate::gfx::buffer::Painter::new(crate::gfx::buffer::Depth::True);
        let mut bytes = 0;
        let mut spent = std::time::Duration::ZERO;
        const N: u32 = 40;
        for i in 0..20 + N {
            let start = std::time::Instant::now();
            t.update(1.0 / 30.0, &w, (200, 50));
            t.draw(&w, &mut b);
            let out = painter.present(&b, None, 3);
            if i >= 20 {
                spent += start.elapsed();
                bytes += out.len();
            }
        }
        let each = spent / N;
        println!("{each:?} and {} bytes per frame", bytes / N as usize);
        // 8 ms in a release build; tests run almost unoptimized and next to each other.
        let limit = if cfg!(debug_assertions) { 60 } else { 8 };
        assert!(each.as_millis() < limit, "{each:?}");
    }

    #[test]
    fn no_agents_invites() {
        for fx in LEVELS {
            let w = World::default();
            let mut t = Top::new(fx);
            let mut b = Buffer::new(100, 30);
            t.update(0.1, &w, (100, 30));
            t.draw(&w, &mut b);
            assert!(text(&b).contains("press n"), "{}", text(&b));
        }
    }
}
