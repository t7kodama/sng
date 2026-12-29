//! The client's copy of everything the server told it.

use crate::proto::*;
use std::collections::{HashMap, VecDeque};
use std::time::Instant;

/// Length of the activity history, one bar per beat (100 ms).
pub const BARS: usize = 96;
const BEAT: f32 = 0.1;

#[derive(Clone, Default)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<Row>,
    pub cursor: Cursor,
    pub modes: u32,
    pub offset: u32,
    pub history: u32,
}

impl Screen {
    pub fn text(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.iter().filter(|c| c.ch != '\0').map(|c| c.ch).collect()).collect()
    }
}

pub struct Activity {
    /// Characters per beat, oldest first.
    pub bars: VecDeque<f32>,
    /// Characters per second, smoothed.
    pub rate: f32,
    /// Recently printed characters, for the visuals to use up.
    pub glyphs: VecDeque<char>,
    current: f32,
    clock: f32,
}

impl Default for Activity {
    fn default() -> Self {
        Activity { bars: VecDeque::from(vec![0.0; BARS]), rate: 0.0, glyphs: VecDeque::new(), current: 0.0, clock: 0.0 }
    }
}

pub struct World {
    pub state: State,
    /// When `state` arrived; its ages count from here.
    pub at: Instant,
    pub screens: HashMap<PaneId, Screen>,
    pub activity: HashMap<PaneId, Activity>,
    /// Everything printed since we started looking.
    pub total: u64,
}

impl Default for World {
    fn default() -> Self {
        World { state: State::default(), at: Instant::now(), screens: HashMap::new(), activity: HashMap::new(), total: 0 }
    }
}

impl World {
    pub fn apply(&mut self, m: &ServerMsg) {
        match m {
            ServerMsg::State(s) => {
                self.state = s.clone();
                self.at = Instant::now();
                let alive = |id: &PaneId| s.panes.iter().any(|p| p.id == *id);
                self.screens.retain(|id, _| alive(id));
                self.activity.retain(|id, _| alive(id));
            }
            ServerMsg::Screen(u) => {
                let s = self.screens.entry(u.pane).or_default();
                (s.cols, s.rows, s.cursor, s.modes, s.offset, s.history) = (u.cols, u.rows, u.cursor, u.modes, u.offset, u.history);
                s.lines.resize(u.rows as usize, Row::new());
                for (y, row) in &u.lines {
                    if let Some(l) = s.lines.get_mut(*y as usize) {
                        l.clone_from(row);
                    }
                }
            }
            ServerMsg::Beat(beats) => {
                for b in beats {
                    let a = self.activity.entry(b.pane).or_default();
                    a.current += b.chars as f32;
                    a.glyphs.extend(b.sample.chars());
                    let extra = a.glyphs.len().saturating_sub(256);
                    a.glyphs.drain(..extra);
                    self.total += b.chars as u64;
                }
            }
            _ => {}
        }
    }

    /// Moves the activity history along by `dt` seconds.
    pub fn tick(&mut self, dt: f32) {
        for a in self.activity.values_mut() {
            a.clock += dt;
            while a.clock >= BEAT * 0.999 {
                a.clock -= BEAT;
                // Beats arrive about as often as we tick; do not show a gap where one was
                // merely a little late.
                let last = a.bars.back().copied().unwrap_or(0.0);
                let shown = if a.current == 0.0 { last * 0.55 } else { a.current };
                a.bars.pop_front();
                a.bars.push_back(if shown < 1.0 { 0.0 } else { shown });
                // Rises within a beat or two, fades over about a second.
                let now = a.current / BEAT;
                a.rate += (now - a.rate) * if now > a.rate { 0.5 } else { 0.12 };
                a.current = 0.0;
            }
        }
    }

    /// All panes, tab by tab: the order of the number keys.
    pub fn order(&self) -> Vec<PaneId> {
        self.state.tabs.iter().flat_map(|t| t.root.panes()).filter(|id| self.pane(*id).is_some()).collect()
    }

    pub fn pane(&self, id: PaneId) -> Option<&PaneInfo> {
        self.state.panes.iter().find(|p| p.id == id)
    }

    pub fn tab(&self, id: TabId) -> Option<&TabInfo> {
        self.state.tabs.iter().find(|t| t.id == id)
    }

    pub fn rate(&self, id: PaneId) -> f32 {
        self.activity.get(&id).map_or(0.0, |a| a.rate)
    }

    pub fn total_rate(&self) -> f32 {
        self.activity.values().map(|a| a.rate).sum()
    }

    pub fn count(&self, s: Status) -> usize {
        self.state.panes.iter().filter(|p| p.status == s).count()
    }

    /// Who has been waiting for the human the longest.
    pub fn next_blocked(&self) -> Option<PaneId> {
        self.state.panes.iter().filter(|p| p.status == Status::Blocked).max_by_key(|p| p.since_ms).map(|p| p.id)
    }
}

#[cfg(test)]
pub fn fake_pane(id: PaneId, tab: TabId, name: &str, status: Status) -> PaneInfo {
    let kind = match name.split(':').next() {
        Some("claude") => Kind::Claude,
        Some("codex") => Kind::Codex,
        _ => Kind::Other,
    };
    PaneInfo {
        id,
        tab,
        name: name.into(),
        kind,
        title: String::new(),
        topic: String::new(),
        cwd: "/home/me/api".into(),
        argv: vec![],
        status,
        since_ms: 1000,
        age_ms: 5000,
        exit_code: None,
        tool: None,
        subagents: vec![],
        gist: String::new(),
        cpu: 1.0,
        mem: 1 << 20,
    }
}

#[cfg(test)]
pub fn fake_screen(pane: PaneId, cols: u16, rows: u16, lines: &[&str]) -> ServerMsg {
    let mut b = crate::gfx::buffer::Buffer::new(cols, rows);
    for (y, l) in lines.iter().enumerate() {
        b.text(0, y as i32, l, Default::default());
    }
    let lines = (0..rows).map(|y| (y, trimmed(b.row_mut(y)))).collect();
    ServerMsg::Screen(ScreenUpdate { pane, cols, rows, lines, ..Default::default() })
}

#[cfg(test)]
fn trimmed(row: &[Cell]) -> Row {
    let n = row.iter().rposition(|c| *c != Cell::default()).map_or(0, |i| i + 1);
    row[..n].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Node;

    #[test]
    fn screens_are_patched_row_by_row() {
        let mut w = World::default();
        let row = |s: &str| s.chars().map(|ch| Cell { ch, ..Cell::default() }).collect::<Row>();
        let up = |lines, rows| ServerMsg::Screen(ScreenUpdate { pane: 1, cols: 9, rows, lines, ..Default::default() });
        w.apply(&up(vec![(0, row("one")), (1, row("two"))], 2));
        w.apply(&up(vec![(1, row("2"))], 2));
        assert_eq!(w.screens[&1].text(), ["one", "2"]);
        w.apply(&up(vec![(0, row("x"))], 1));
        assert_eq!(w.screens[&1].text(), ["x"]);
        w.apply(&up(vec![(7, row("beyond"))], 1)); // nonsense from a confused server
    }

    #[test]
    fn activity_rises_and_fades() {
        let mut w = World::default();
        w.apply(&ServerMsg::Beat(vec![Beat { pane: 1, chars: 100, sample: "abc".into() }]));
        w.tick(0.1);
        assert!(w.activity[&1].rate > 100.0);
        assert_eq!(w.activity[&1].bars.back(), Some(&100.0));
        for _ in 0..100 {
            w.tick(0.1);
        }
        assert!(w.activity[&1].rate < 1.0);
        assert_eq!(w.activity[&1].bars.len(), BARS);
    }

    #[test]
    fn panes_come_in_tab_order_and_leftovers_are_dropped() {
        let mut w = World::default();
        let pane = |id, tab| fake_pane(id, tab, "x", Status::Idle);
        let tab = |id, root| TabInfo { id, focus: 1, zoom: None, viewers: 0, root };
        let mut split = Node::Leaf(3);
        split.split(3, 1, crate::layout::Dir::Right);
        w.apply(&ServerMsg::Beat(vec![Beat { pane: 9, chars: 1, sample: String::new() }]));
        w.apply(&ServerMsg::State(State { panes: vec![pane(1, 10), pane(2, 11), pane(3, 10)], tabs: vec![tab(10, split), tab(11, Node::Leaf(2))] }));
        assert_eq!(w.order(), [3, 1, 2]);
        assert!(!w.activity.contains_key(&9));
    }
}
