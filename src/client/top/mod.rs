//! The top screen.
pub mod cards;
pub mod layout;

use super::theme::{self, rgb, Rgb};
use super::world::World;
use crate::config::Fx;
use crate::gfx::buffer::{width, Buffer, Style};
use crate::layout::{Rect, Toward};
use crate::proto::*;

/// Something on the top screen that reacts to a click.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Pane(PaneId),
    New,
    NextBlocked,
    End,
    Effects,
    Help,
    Leave,
    NextPage,
}

const GROUND: Rgb = (3, 4, 10);
const HEADER: u16 = 2;
const FOOTER: u16 = 1;

pub struct Top {
    fx: Fx,
    selected: Option<PaneId>,
    page: usize,
    pages: usize,
    size: (u16, u16),
    cards: Vec<(PaneId, usize, Rect)>,
    zones: Vec<(Rect, Hit)>,
    time: f32,
}

impl Top {
    pub fn new(fx: Fx) -> Top {
        Top { fx, selected: None, page: 0, pages: 1, size: (0, 0), cards: Vec::new(), zones: Vec::new(), time: 0.0 }
    }

    pub fn fx(&self) -> Fx {
        self.fx
    }

    pub fn set_fx(&mut self, fx: Fx) {
        self.fx = fx;
    }

    /// Whether the screen moves by itself.
    pub fn alive(&self) -> bool {
        self.fx != Fx::Off
    }

    pub fn event(&mut self, _pane: PaneId, _event: &Event, _world: &World) {}

    pub fn update(&mut self, dt: f32, world: &World, size: (u16, u16)) {
        self.time += dt;
        self.size = size;
        self.place(world);
    }

    fn place(&mut self, world: &World) {
        let (w, h) = self.size;
        let area = Rect { x: 0, y: HEADER.min(h), w, h: h.saturating_sub(HEADER + FOOTER) };
        let mut order: Vec<(usize, PaneId)> = world.order().into_iter().enumerate().map(|(i, id)| (i + 1, id)).collect();
        let per_page = layout::arrange(order.len(), area).per_page.max(1);
        self.pages = order.len().div_ceil(per_page).max(1);
        self.page = self.page.min(self.pages - 1);
        if self.pages > 1 {
            // Nobody has to turn pages to find out who is waiting.
            order.sort_by_key(|(_, id)| world.pane(*id).is_none_or(|p| p.status != Status::Blocked));
        }
        let page: Vec<_> = order.into_iter().skip(self.page * per_page).take(per_page).collect();
        let rects = layout::arrange(page.len(), area).cards;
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
        self.cards.iter().find(|c| c.0 == id).map(|c| c.2)
    }

    pub fn hit(&self, x: u16, y: u16) -> Option<Hit> {
        let card = self.cards.iter().find(|c| c.2.contains(x, y)).map(|c| Hit::Pane(c.0));
        self.zones.iter().rev().find(|z| z.0.contains(x, y)).map(|z| z.1).or(card)
    }

    pub fn draw(&mut self, world: &World, b: &mut Buffer) {
        self.zones.clear();
        b.fill(Style { bg: rgb(GROUND), ..Style::default() });
        let selected = self.selected(world);
        let age = world.at.elapsed().as_millis() as u64;
        for (id, number, r) in &self.cards {
            let Some(info) = world.pane(*id) else { continue };
            let card = cards::Card {
                number: *number,
                info,
                since_ms: info.since_ms + age,
                screen: world.screens.get(id),
                activity: world.activity.get(id),
                selected: selected == Some(*id),
                pulse: 1.0,
                comet: None,
            };
            cards::draw(b, *r, &card, &|_, _| GROUND);
        }
        if world.state.panes.is_empty() {
            let s = "no agents yet — press n to wake the first one";
            b.text_over((b.w as i32 - width(s) as i32) / 2, b.h as i32 / 2, s, rgb(theme::WHITE), attr::BOLD);
        }
        self.header(world, b);
        self.footer(world, b);
    }

    fn header(&mut self, world: &World, b: &mut Buffer) {
        let blocked = world.count(Status::Blocked);
        let mut x = b.text_over(1, 0, "◉ SINGULARITY", rgb(theme::CYAN), attr::BOLD) + 4;
        let facts = [
            (format!("AGENTS {}", world.state.panes.len()), theme::WHITE),
            (format!("ACTIVE {}", world.count(Status::Working)), theme::CYAN),
            (format!("BLOCKED {blocked}"), if blocked > 0 { theme::RED } else { theme::SLATE }),
            (format!("{} ch/s", thousands(world.total_rate() as u64)), theme::WHITE),
        ];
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
        let mut items = vec![("n new".to_string(), Hit::New)];
        if self.pages > 1 {
            items.push((format!("tab page {}/{}", self.page + 1, self.pages), Hit::NextPage));
        }
        if world.count(Status::Blocked) > 0 {
            items.push(("b next blocked".into(), Hit::NextBlocked));
        }
        if !world.state.panes.is_empty() {
            items.push(("x end".into(), Hit::End));
        }
        items.push((format!("f effects:{}", format!("{:?}", self.fx).to_lowercase()), Hit::Effects));
        items.push(("? keys".into(), Hit::Help));
        items.push(("q leave".into(), Hit::Leave));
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

/// 12480 → `12,480`
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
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
        let tabs = panes.iter().map(|p| TabInfo { id: p.tab, root: Node::Leaf(p.id), focus: p.id, zoom: None }).collect();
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
                    for e in [Event::Spawned, Event::Blocked, Event::Done, Event::Closed, Event::ToolStart { name: "Bash".into(), detail: "ls".into() }] {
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
