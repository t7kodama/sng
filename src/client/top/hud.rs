//! Instruments around the core: the index, the event log, the total output.
use super::cards::level;
use super::sky::random_glyph;
use crate::client::theme::{self, rgb, Rgb};
use crate::client::world::World;
use crate::gfx::buffer::{fit, width, Buffer};
use crate::gfx::color::{mix, scale};
use crate::gfx::rng::Rng;
use crate::layout::Rect;
use crate::proto::*;
use std::collections::VecDeque;

const LOG: usize = 24;
pub const HISTORY: usize = 256;

pub struct Hud {
    log: VecDeque<Entry>,
    /// Total output per beat, oldest first.
    pub total: VecDeque<f32>,
    clock: f32,
    /// 0..100, how close it feels.
    pub index: f32,
}

struct Entry {
    who: String,
    what: String,
    color: Rgb,
    age: f32,
}

impl Default for Hud {
    fn default() -> Self {
        Hud { log: VecDeque::new(), total: VecDeque::from(vec![0.0; HISTORY]), clock: 0.0, index: 0.0 }
    }
}

impl Hud {
    pub fn update(&mut self, dt: f32, world: &World) {
        for e in &mut self.log {
            e.age += dt;
        }
        self.clock += dt;
        while self.clock >= 0.1 {
            self.clock -= 0.1;
            self.total.pop_front();
            self.total.push_back(world.activity.values().map(|a| a.bars.back().copied().unwrap_or(0.0)).sum());
        }
        // A gauge for the show, but an honest one: it follows how many agents work and
        // how much they write.
        let active = world.count(Status::Working) as f32;
        let push = active * 0.22 + level(world.total_rate() / 10.0) * 0.60 + world.state.panes.len() as f32 * 0.02;
        let goal = 100.0 * (1.0 - (-push).exp()) * 0.999;
        self.index += (goal - self.index) * (1.0 - (-dt * 1.2).exp());
    }

    pub fn note(&mut self, who: &str, event: &Event) {
        let (what, color) = match event {
            Event::Spawned { .. } => ("awakened".to_string(), theme::WHITE),
            Event::ToolStart { name, detail } if detail.is_empty() => (name.clone(), theme::CYAN),
            Event::ToolStart { name, detail } => (format!("{name} {detail}"), theme::CYAN),
            Event::ToolFailed => ("tool failed, adapting".into(), theme::AMBER),
            Event::SubagentStart { kind } => (format!("spawned a mind of its own: {kind}"), theme::VIOLET),
            Event::SubagentStop => ("absorbed a subagent".into(), theme::VIOLET),
            Event::Prompted => ("received a directive".into(), theme::WHITE),
            Event::Blocked => ("needs a human".into(), theme::RED),
            Event::Done => ("task complete".into(), theme::GREEN),
            Event::Exited { code: 0 } => ("finished".into(), theme::GREEN),
            Event::Exited { code } => (format!("ended with {code}"), theme::AMBER),
            Event::Closed => ("crossed the horizon".into(), theme::SLATE),
            Event::Bell | Event::Clipboard(_) => return,
        };
        self.log.push_front(Entry { who: who.into(), what, color, age: 0.0 });
        self.log.truncate(LOG);
    }

    /// The newest events, newest at the bottom, older ones fading. Fresh lines decrypt.
    pub fn draw_log(&self, b: &mut Buffer, r: Rect, rng: &mut Rng, calm: bool) {
        for (i, e) in self.log.iter().take(r.h as usize).enumerate() {
            let y = (r.y + r.h) as i32 - 1 - i as i32;
            let fade = (1.0 - i as f32 / r.h as f32).powf(0.8) * (1.0 - (e.age - 20.0) / 20.0).clamp(0.25, 1.0);
            let time = if e.age < 1.0 { "now".into() } else { crate::cli::duration((e.age * 1000.0) as u64) };
            let who = fit(&e.who, (r.w as usize / 3).max(6));
            let room = (r.w as usize).saturating_sub(5 + width(&who) + 2);
            let mut what = fit(&e.what, room);
            if e.age < 0.45 && !calm {
                let known = (e.age / 0.45 * what.chars().count() as f32) as usize;
                what = what.chars().enumerate().map(|(i, c)| if i < known || c == ' ' || width(c.encode_utf8(&mut [0; 4])) != 1 { c } else { random_glyph(rng) }).collect();
            }
            let mut x = r.x as i32;
            b.text_over(x, y, &format!("{time:>3}"), rgb(scale(theme::SLATE, fade)), 0);
            x += 5;
            x += b.text_over(x, y, &who, rgb(scale(theme::WHITE, fade * 0.9)), attr::BOLD) + 2;
            b.text_over(x, y, &what, rgb(scale(e.color, fade)), 0);
        }
    }

    /// Everything all agents wrote, as a skyline growing from the middle.
    pub fn draw_total(&self, b: &mut Buffer, r: Rect) {
        const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let peak = self.total.iter().copied().fold(60.0, f32::max);
        let half = r.w as usize / 2;
        for i in 0..r.w as usize {
            let back = i.abs_diff(half);
            let Some(v) = self.total.len().checked_sub(1 + back).map(|j| self.total[j]) else { continue };
            let edge = 1.0 - back as f32 / (half + 1) as f32;
            let tall = (v / peak).powf(0.6) * r.h as f32 * (0.35 + 0.65 * edge);
            for row in 0..r.h {
                let part = (tall - row as f32).clamp(0.0, 1.0);
                if part <= 0.02 {
                    break;
                }
                let c = mix(theme::VIOLET, theme::CYAN, edge * 1.2);
                let c = scale(mix(c, theme::WHITE, 0.25 * row as f32 / r.h as f32 + 0.25 * edge * edge), 0.25 + 0.75 * edge);
                let ch = BARS[((part * 8.0) as usize).min(7)];
                b.text_over((r.x + i as u16) as i32, (r.y + r.h - 1 - row) as i32, ch.encode_utf8(&mut [0; 4]), rgb(c), 0);
            }
        }
    }
}
