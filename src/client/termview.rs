//! The terminal view: panes exactly as their applications drew them, below one status line.

use super::keys::{encode_key, encode_mouse};
use crate::lang::{say, tr};
use super::theme::{self, rgb, status_color, status_sign};
use super::world::{Screen, World};
use crate::cli::duration;
use crate::gfx::buffer::{fit, width, Buffer, Style};
use crate::gfx::color::mix;
use crate::layout::{Border, Dir, Rect};
use crate::proto::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::time::{Duration, Instant};

/// Rows the status line takes from the panes.
pub const BAND: u16 = 1;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const WHEEL: i32 = 3;
const LOGO: &str = " ◉ SINGULARITY ";

/// What the view wants done.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Top,
    Open(PaneId),
    Send(ClientMsg),
    Copy(String),
    /// FLOW: on to the next one.
    Next,
}

/// What the status line shows in FLOW. It keeps its height: another one would change the
/// size of every terminal, and make twenty agents redraw at once.
pub struct FlowBand {
    pub queue: Vec<PaneId>,
    /// 1 right after a switch, fading to 0.
    pub flash: f32,
    pub next_key: String,
    /// Why FLOW stays, if that needs to be said.
    pub note: Option<(&'static str, theme::Rgb)>,
}

pub struct TermView {
    pub tab: TabId,
    pub flow: Option<FlowBand>,
    size: (u16, u16),
    band: Vec<(u16, u16, Act)>,
    selection: Option<Selection>,
    drag: Option<Drag>,
    /// The screen being selected from, as it was when the button went down.
    held: Option<(PaneId, Screen)>,
    clicks: (u8, u16, u16, Instant),
}

/// In cells of the pane's screen, both ends included.
#[derive(Clone, Copy)]
struct Selection {
    pane: PaneId,
    from: (u16, u16),
    to: (u16, u16),
}

enum Drag {
    /// Started in this pane; not a selection until the pointer moves.
    Select { pane: PaneId, from: (u16, u16) },
    /// A finished double or triple click, copied on release.
    Clicked,
    Border(Border),
    /// The application in this pane follows the pointer itself.
    App(PaneId),
}

impl Selection {
    fn ordered(&self) -> ((u16, u16), (u16, u16)) {
        let key = |p: (u16, u16)| (p.1, p.0);
        if key(self.from) <= key(self.to) {
            (self.from, self.to)
        } else {
            (self.to, self.from)
        }
    }

    /// First and last selected column of a row.
    fn columns(&self, y: u16) -> Option<(u16, u16)> {
        let (a, b) = self.ordered();
        (a.1..=b.1).contains(&y).then_some((if y == a.1 { a.0 } else { 0 }, if y == b.1 { b.0 } else { u16::MAX }))
    }

    fn text(&self, s: &Screen) -> String {
        let (a, b) = self.ordered();
        let mut out = String::new();
        for y in a.1..=b.1 {
            let Some(row) = s.lines.get(y as usize) else { break };
            let (x0, x1) = self.columns(y).unwrap_or((0, 0));
            let mut x0 = x0 as usize;
            if row.get(x0).is_some_and(|c| c.ch == '\0') {
                x0 = x0.saturating_sub(1);
            }
            let mut line = String::new();
            for c in row.iter().take((x1 as usize).saturating_add(1)).skip(x0).filter(|c| c.ch != '\0' && c.attrs & attr::PAD == 0) {
                line.push(c.ch);
                line.extend(c.extra.iter().flat_map(|e| e.chars()));
            }
            let wrapped = row.last().is_some_and(|c| c.attrs & attr::WRAPPED != 0);
            out.push_str(if wrapped { &line } else { line.trim_end() });
            if y != b.1 && !wrapped {
                out.push('\n');
            }
        }
        out
    }
}

impl TermView {
    pub fn new(tab: TabId) -> TermView {
        TermView { tab, flow: None, size: (0, 0), band: Vec::new(), selection: None, drag: None, held: None, clicks: (0, 0, 0, Instant::now()) }
    }

    /// Where panes go on a terminal of this size.
    pub fn area(size: (u16, u16)) -> Rect {
        Rect { x: 0, y: BAND.min(size.1), w: size.0, h: size.1.saturating_sub(BAND) }
    }

    pub fn panes(&self, world: &World) -> Vec<(PaneId, Rect)> {
        let area = TermView::area(self.size);
        match world.tab(self.tab) {
            Some(TabInfo { zoom: Some(z), .. }) => vec![(*z, area)],
            Some(t) => t.root.rects(area),
            None => Vec::new(),
        }
    }

    /// Whether the human is in the middle of something with the mouse, or reads what has
    /// scrolled by.
    pub fn engaged(&self, world: &World) -> bool {
        self.drag.is_some() || self.selection.is_some() || self.scrolled(world)
    }

    pub fn scrolled(&self, world: &World) -> bool {
        self.panes(world).iter().any(|p| world.screens.get(&p.0).is_some_and(|s| s.offset > 0))
    }

    pub fn focus(&self, world: &World) -> Option<PaneId> {
        world.tab(self.tab).map(|t| t.focus)
    }

    /// Draws everything and returns the cursor.
    pub fn draw(&mut self, world: &World, b: &mut Buffer) -> Option<Cursor> {
        self.size = (b.w, b.h);
        match &self.flow {
            Some(_) => self.draw_flow_band(world, b),
            None => self.draw_band(world, b),
        }
        let focus = self.focus(world);
        let mut cursor = None;
        for (id, r) in self.panes(world) {
            let held = self.held.as_ref().filter(|h| h.0 == id).map(|h| &h.1);
            let Some(s) = held.or(world.screens.get(&id)) else { continue };
            let selection = self.selection.filter(|x| x.pane == id);
            draw_screen(s, r, selection, b);
            if s.offset > 0 {
                let label = format!(" ↑ {} / {} ", s.offset, s.history);
                let x = (r.x + r.w) as i32 - width(&label) as i32;
                b.text(x.max(r.x as i32), r.y as i32, &label, Style { fg: Color::Rgb(0, 0, 0), bg: rgb(theme::AMBER), attrs: 0 });
            }
            if let Some(code) = world.pane(id).and_then(|p| p.exit_code) {
                let label = say!(" exit {code} — enter: close   r: restart ", " 終了コード {code} — enter: 閉じる   r: 再実行 ");
                let y = (r.y + r.h) as i32 - 1;
                b.text(r.x as i32, y, &fit(&label, r.w as usize), Style { fg: Color::Rgb(0, 0, 0), bg: rgb(theme::AMBER), attrs: 0 });
            } else if focus == Some(id) && r.w > 0 && r.h > 0 {
                let c = s.cursor;
                cursor = Some(Cursor { x: r.x + c.x.min(r.w - 1), y: r.y + c.y.min(r.h - 1), ..c });
            }
        }
        self.draw_borders(world, focus, b);
        cursor
    }

    fn borders(&self, world: &World) -> Vec<Border> {
        match world.tab(self.tab) {
            Some(t) if t.zoom.is_none() => t.root.borders(TermView::area(self.size)),
            _ => Vec::new(),
        }
    }

    fn draw_borders(&self, world: &World, focus: Option<PaneId>, b: &mut Buffer) {
        let panes = self.panes(world);
        let focused = panes.iter().find(|p| Some(p.0) == focus).map(|p| p.1);
        let near = |x: u16, y: u16| focused.is_some_and(|r| x + 1 >= r.x && x <= r.x + r.w && y + 1 >= r.y && y <= r.y + r.h);
        for border in self.borders(world) {
            let r = border.rect;
            for y in r.y..r.y + r.h {
                for x in r.x..r.x + r.w {
                    let fg = if near(x, y) { rgb(theme::CYAN) } else { Color::Rgb(60, 70, 90) };
                    b.put(x as i32, y as i32, if border.dir == Dir::Right { '│' } else { '─' }, Style { fg, ..Style::default() });
                }
            }
            if border.dir == Dir::Down {
                // The line above a pane carries its name.
                if let Some(p) = panes.iter().find(|p| p.1.y == r.y + 1 && p.1.x == r.x).and_then(|p| world.pane(p.0)) {
                    let label = format!(" {} {} ", status_sign(p.status), p.name);
                    b.text(r.x as i32 + 1, r.y as i32, &fit(&label, r.w.saturating_sub(2) as usize), Style { fg: rgb(status_color(p.status)), ..Style::default() });
                }
            }
        }
    }

    fn draw_band(&mut self, world: &World, b: &mut Buffer) {
        self.band.clear();
        let bg = Color::Rgb(16, 20, 34);
        b.fill_rect(0, 0, b.w as i32, BAND as i32, Style { bg, ..Style::default() });
        let logo = if (b.w as usize) < 50 { " ◉ " } else { LOGO };
        let mut x = b.text(0, 0, logo, Style { fg: rgb(theme::CYAN), bg, attrs: attr::BOLD });
        self.band.push((0, x as u16, Act::Top));

        let shown: Vec<PaneId> = world.tab(self.tab).map(|t| t.root.panes()).unwrap_or_default();
        let all: Vec<(usize, &PaneInfo)> = world.order().into_iter().enumerate().filter_map(|(i, id)| Some((i + 1, world.pane(id)?))).collect();
        let important = |p: &PaneInfo| p.status == Status::Blocked || shown.contains(&p.id);
        let full = |n: usize, p: &PaneInfo| {
            let call = if p.status == Status::Blocked { " NEEDS YOU" } else { "" };
            format!(" {n} {} {}{call} ", status_sign(p.status), p.name)
        };
        let brief = |n: usize, p: &PaneInfo| format!(" {n}{} ", status_sign(p.status));
        let room = (b.w as i32 - x).max(0) as usize;
        let total = |f: &dyn Fn(usize, &PaneInfo) -> String| all.iter().map(|(n, p)| width(&f(*n, p))).sum::<usize>();

        // Everyone in full if possible; otherwise names only where they matter; otherwise
        // the unimportant ones make way.
        let mut labels: Vec<(String, &PaneInfo)> = if total(&full) <= room {
            all.iter().map(|(n, p)| (full(*n, p), *p)).collect()
        } else {
            all.iter().map(|(n, p)| (if important(p) { full(*n, p) } else { brief(*n, p) }, *p)).collect()
        };
        let mut dropped = 0;
        while labels.iter().map(|l| width(&l.0)).sum::<usize>() + if dropped > 0 { 5 } else { 0 } > room {
            let Some(i) = labels.iter().rposition(|l| !important(l.1)) else { break };
            labels.remove(i);
            dropped += 1;
        }
        for (label, p) in labels {
            let color = status_color(p.status);
            let style = if p.status == Status::Blocked {
                Style { fg: Color::Rgb(255, 255, 255), bg: rgb(theme::RED), attrs: attr::BOLD }
            } else if shown.contains(&p.id) {
                Style { fg: Color::Rgb(10, 14, 24), bg: rgb(color), attrs: attr::BOLD }
            } else {
                Style { fg: rgb(color), bg, attrs: 0 }
            };
            let used = b.text(x, 0, &label, style);
            self.band.push((x as u16, (x + used) as u16, Act::Open(p.id)));
            x += used;
        }
        if dropped > 0 {
            let used = b.text(x, 0, &format!(" +{dropped} "), Style { fg: rgb(theme::SLATE), bg, attrs: 0 });
            self.band.push((x as u16, (x + used) as u16, Act::Top));
        }
    }

    /// Who this is, who is next, and how the others are doing.
    fn draw_flow_band(&mut self, world: &World, b: &mut Buffer) {
        let Some(flow) = &self.flow else { return };
        self.band.clear();
        let bg = Color::Rgb(16, 20, 34);
        b.fill_rect(0, 0, b.w as i32, BAND as i32, Style { bg, ..Style::default() });
        let mut x = b.text(0, 0, " ◉ FLOW ", Style { fg: rgb(theme::GREEN), bg, attrs: attr::BOLD });
        self.band.push((0, x as u16, Act::Top));

        let age = world.at.elapsed().as_millis() as u64;
        let current = self.focus(world);
        if let Some(p) = current.and_then(|c| world.pane(c)) {
            // The name lights up when the screen has changed: look whom you are talking to.
            let color = mix(status_color(p.status), theme::WHITE, flow.flash);
            let topic = if p.topic.is_empty() || b.w < 90 { String::new() } else { format!(" · {}", fit(&p.topic, 36)) };
            let s = format!(" {} {}{topic}  {} ", status_sign(p.status), p.name, duration(p.since_ms + age));
            x += b.text(x, 0, &s, Style { fg: Color::Rgb(8, 10, 20), bg: rgb(color), attrs: attr::BOLD });
        }

        let working = world.count(Status::Working);
        let rest: Vec<&PaneInfo> = flow.queue.iter().filter(|q| Some(**q) != current).filter_map(|q| world.pane(*q)).collect();
        let next = format!(" {} {} ", flow.next_key, tr("next", "次へ"));
        let load = format!(" ●{working}/{} ", world.state.panes.len());
        let mut end = b.w as i32;
        for (s, act, fg) in [(next, Act::Next, theme::WHITE), (load, Act::Top, theme::CYAN)] {
            let w = width(&s) as i32;
            if end - w > x + 4 {
                end -= w;
                b.text(end, 0, &s, Style { fg: rgb(fg), bg, attrs: 0 });
                self.band.push((end as u16, (end + w) as u16, act));
            }
        }
        if let Some((s, color)) = flow.note.filter(|n| x + width(n.0) as i32 + 2 <= end) {
            x += b.text(x, 0, &format!(" {s} "), Style { fg: rgb(color), bg, attrs: 0 });
        }
        for (i, p) in rest.iter().enumerate() {
            let s = format!(" {} {} {} ", status_sign(p.status), p.name, duration(p.since_ms + age));
            let more = format!(" +{} ", rest.len() - i);
            let last = i + 1 == rest.len();
            if x + width(&s) as i32 + if last { 0 } else { width(&more) as i32 } > end {
                if x + width(&more) as i32 <= end {
                    b.text(x, 0, &more, Style { fg: rgb(theme::SLATE), bg, attrs: 0 });
                }
                break;
            }
            let used = b.text(x, 0, &s, Style { fg: rgb(status_color(p.status)), bg, attrs: 0 });
            self.band.push((x as u16, (x + used) as u16, Act::Open(p.id)));
            x += used;
        }
    }

    /// A key for the focused pane.
    pub fn key(&mut self, e: &KeyEvent, world: &World) -> Vec<Act> {
        let Some(id) = self.focus(world) else { return Vec::new() };
        let Some(s) = world.screens.get(&id) else { return Vec::new() };
        (self.selection, self.drag, self.held) = (None, None, None);
        if world.pane(id).is_some_and(|p| p.exit_code.is_some()) {
            return match e.code {
                KeyCode::Enter => vec![Act::Send(ClientMsg::Kill { pane: id })],
                KeyCode::Char('r') => vec![Act::Send(ClientMsg::Restart { pane: id })],
                _ => Vec::new(),
            };
        }
        let page = s.rows.saturating_sub(2).max(1) as i32;
        if e.modifiers == KeyModifiers::SHIFT && s.modes & mode::ALT_SCREEN == 0 {
            match e.code {
                KeyCode::PageUp => return vec![Act::Send(ClientMsg::Scroll { pane: id, lines: page })],
                KeyCode::PageDown => return vec![Act::Send(ClientMsg::Scroll { pane: id, lines: -page })],
                _ => {}
            }
        }
        let data = encode_key(e, s.modes);
        if data.is_empty() {
            return Vec::new();
        }
        vec![Act::Send(ClientMsg::Input { pane: id, data })]
    }

    pub fn mouse(&mut self, e: &MouseEvent, world: &World) -> Vec<Act> {
        if e.row < BAND && self.drag.is_none() {
            return match e.kind {
                MouseEventKind::Down(MouseButton::Left) => self.band.iter().filter(|(a, b, _)| (*a..*b).contains(&e.column)).map(|x| x.2.clone()).collect(),
                _ => Vec::new(),
            };
        }
        let panes = self.panes(world);
        let local = |r: &Rect| (e.column.clamp(r.x, r.x + r.w.max(1) - 1) - r.x, e.row.clamp(r.y, r.y + r.h.max(1) - 1) - r.y);
        let rect = |id: PaneId| panes.iter().find(|p| p.0 == id).map(|p| p.1);
        let modes = |id: PaneId| world.screens.get(&id).map_or(0, |s| s.modes);
        let input = |id: PaneId, (x, y): (u16, u16)| encode_mouse(e, x, y, modes(id)).map(|data| Act::Send(ClientMsg::Input { pane: id, data }));

        match (e.kind, &self.drag) {
            (MouseEventKind::Drag(_) | MouseEventKind::Up(_), Some(drag)) => {
                let up = matches!(e.kind, MouseEventKind::Up(_));
                let mut acts = Vec::new();
                match drag {
                    Drag::Border(border) => {
                        if !up {
                            acts.push(Act::Send(ClientMsg::Ratio { tab: self.tab, path: border.path.clone(), ratio: border.ratio_at(e.column, e.row) }));
                        }
                    }
                    Drag::App(id) => acts.extend(rect(*id).and_then(|r| input(*id, local(&r)))),
                    Drag::Select { pane, from } => {
                        if let Some(to) = rect(*pane).map(|r| local(&r)).filter(|to| to != from || self.selection.is_some()) {
                            self.selection = Some(Selection { pane: *pane, from: *from, to });
                        }
                        if up {
                            acts.extend(self.copy(world));
                        }
                    }
                    Drag::Clicked => {
                        if up {
                            acts.extend(self.copy(world));
                        }
                    }
                }
                if up {
                    (self.drag, self.held, self.selection) = (None, None, None);
                }
                acts
            }
            (MouseEventKind::Down(button), _) => {
                (self.selection, self.drag, self.held) = (None, None, None);
                if button == MouseButton::Left {
                    if let Some(border) = self.borders(world).into_iter().find(|b| b.rect.contains(e.column, e.row)) {
                        self.drag = Some(Drag::Border(border));
                        return Vec::new();
                    }
                }
                let Some(&(id, r)) = panes.iter().find(|p| p.1.contains(e.column, e.row)) else { return Vec::new() };
                let mut acts = Vec::new();
                if self.focus(world) != Some(id) {
                    acts.push(Act::Send(ClientMsg::Focus { pane: id }));
                }
                let at = local(&r);
                if modes(id) & mode::MOUSE_ANY != 0 && !e.modifiers.contains(KeyModifiers::SHIFT) {
                    self.drag = Some(Drag::App(id));
                    acts.extend(input(id, at));
                } else if button == MouseButton::Left {
                    self.click(id, at, world);
                }
                acts
            }
            (kind @ (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown), _) => {
                let Some(&(id, r)) = panes.iter().find(|p| p.1.contains(e.column, e.row)) else { return Vec::new() };
                let up = kind == MouseEventKind::ScrollUp;
                let m = modes(id);
                if m & mode::MOUSE_ANY != 0 && !e.modifiers.contains(KeyModifiers::SHIFT) {
                    input(id, local(&r)).into_iter().collect()
                } else if m & mode::ALT_SCREEN != 0 {
                    if m & mode::ALT_SCROLL == 0 {
                        return Vec::new();
                    }
                    let key = KeyEvent::new(if up { KeyCode::Up } else { KeyCode::Down }, KeyModifiers::NONE);
                    vec![Act::Send(ClientMsg::Input { pane: id, data: encode_key(&key, m).repeat(WHEEL as usize) })]
                } else {
                    self.selection = None;
                    vec![Act::Send(ClientMsg::Scroll { pane: id, lines: if up { WHEEL } else { -WHEEL } })]
                }
            }
            (MouseEventKind::Moved, _) => {
                let hit = panes.iter().find(|p| p.1.contains(e.column, e.row));
                // Not `Input`: brushing over a question does not answer it.
                hit.and_then(|(id, r)| Some(Act::Send(ClientMsg::Report { pane: *id, data: encode_mouse(e, local(r).0, local(r).1, modes(*id))? }))).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// One click starts a selection, two take a word, three a line.
    fn click(&mut self, pane: PaneId, at: (u16, u16), world: &World) {
        let (n, x, y, when) = self.clicks;
        let again = (x, y) == at && when.elapsed() < DOUBLE_CLICK && n < 3;
        let n = if again { n + 1 } else { 1 };
        self.clicks = (n, at.0, at.1, Instant::now());
        self.held = world.screens.get(&pane).map(|s| (pane, s.clone()));
        let row = world.screens.get(&pane).and_then(|s| s.lines.get(at.1 as usize));
        let range = match (n, row) {
            (2, Some(row)) => word_at(row, at.0),
            (3, Some(row)) if !row.is_empty() => Some((0, row.len() as u16 - 1)),
            _ => None,
        };
        self.drag = Some(match range {
            Some((a, b)) => {
                self.selection = Some(Selection { pane, from: (a, at.1), to: (b, at.1) });
                Drag::Clicked
            }
            None => Drag::Select { pane, from: at },
        });
    }

    fn copy(&self, world: &World) -> Option<Act> {
        let s = self.selection?;
        let held = self.held.as_ref().filter(|h| h.0 == s.pane).map(|h| &h.1);
        let text = s.text(held.or(world.screens.get(&s.pane))?);
        (!text.is_empty()).then_some(Act::Copy(text))
    }
}

fn word_at(row: &Row, x: u16) -> Option<(u16, u16)> {
    let part = |c: &Cell| c.ch == '\0' || !(c.ch.is_whitespace() || "\"'`()[]{}<>|,;│".contains(c.ch));
    let x = x as usize;
    part(row.get(x)?).then(|| {
        let a = (0..x).rev().take_while(|&i| part(&row[i])).last().unwrap_or(x);
        let b = (x..row.len()).take_while(|&i| part(&row[i])).last().unwrap_or(x);
        (a as u16, b as u16)
    })
}

/// Copies a pane's cells to the frame.
fn draw_screen(s: &Screen, r: Rect, selection: Option<Selection>, b: &mut Buffer) {
    let w = r.w.min(b.w.saturating_sub(r.x)) as usize;
    for y in 0..r.h.min(b.h.saturating_sub(r.y)) {
        let empty = Row::new();
        let line = s.lines.get(y as usize).unwrap_or(&empty);
        let out = &mut b.row_mut(r.y + y)[r.x as usize..][..w];
        let n = line.len().min(w);
        out[..n].clone_from_slice(&line[..n]);
        out[n..].fill(Cell::default());
        // The pane may be narrower than its screen for a moment while resizing.
        if n > 0 && n < line.len() && line[n].ch == '\0' {
            out[n - 1] = Cell::default();
        }
        if let Some((x0, x1)) = selection.and_then(|s| s.columns(y)) {
            for c in out.iter_mut().take((x1 as usize).saturating_add(1).min(n)).skip(x0 as usize) {
                c.bg = Color::Rgb(38, 84, 130);
                c.fg = Color::Rgb(255, 255, 255);
                c.attrs &= !attr::REVERSE;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::world::{fake_pane, fake_screen};
    use crate::layout::Node;
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind::*};

    /// One tab with 1 | 2, another with 3, which is blocked.
    fn world(w: u16, h: u16) -> World {
        let mut world = World::default();
        let mut root = Node::Leaf(1);
        root.split(1, 2, Dir::Right);
        world.apply(&ServerMsg::State(State {
            panes: vec![fake_pane(1, 10, "claude:api", Status::Working), fake_pane(2, 10, "sh:api", Status::Shell), fake_pane(3, 11, "codex:web", Status::Blocked)],
            tabs: vec![TabInfo { id: 10, root, focus: 1, zoom: None, viewers: 0 }, TabInfo { id: 11, root: Node::Leaf(3), focus: 3, zoom: None, viewers: 0 }],
        }));
        let half = (w - 1) / 2;
        world.apply(&fake_screen(1, half, h - 1, &["left pane", "第二行 wide", "https://example.com/very/long"]));
        world.apply(&fake_screen(2, w - 1 - half, h - 1, &["right pane"]));
        world.apply(&fake_screen(3, w, h - 1, &["codex"]));
        world
    }

    fn line(b: &Buffer, y: u16) -> String {
        (0..b.w).map(|x| b.get(x, y).ch).filter(|c| *c != '\0').collect()
    }

    fn mouse(kind: crossterm::event::MouseEventKind, x: u16, y: u16) -> MouseEvent {
        MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE }
    }

    #[test]
    fn panes_are_drawn_untouched() {
        let w = world(81, 20);
        let mut b = Buffer::new(81, 20);
        TermView::new(10).draw(&w, &mut b);
        for (id, x0) in [(1, 0), (2, 41)] {
            let s = &w.screens[&id];
            for (y, row) in s.lines.iter().enumerate() {
                for (x, cell) in row.iter().enumerate() {
                    assert_eq!(b.get(x0 + x as u16, 1 + y as u16), cell);
                }
            }
        }
        assert_eq!(b.get(40, 5).ch, '│');
    }

    #[test]
    fn band_names_everyone_and_shouts_blocked() {
        let w = world(100, 20);
        let mut b = Buffer::new(100, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut b);
        let band = line(&b, 0);
        assert!(band.contains("1 ") && band.contains("claude:api") && band.contains("codex:web NEEDS YOU"), "{band}");
        let x = band.find("codex").unwrap() as u16;
        assert_eq!(v.mouse(&mouse(Down(MouseButton::Left), x, 0), &w), [Act::Open(3)]);
        assert_eq!(v.mouse(&mouse(Down(MouseButton::Left), 2, 0), &w), [Act::Top]);
    }

    #[test]
    fn the_flow_band_says_who_is_next() {
        let mut w = world(110, 20);
        w.state.panes[1].status = Status::Done;
        let mut v = TermView::new(10);
        v.flow = Some(FlowBand { queue: vec![3, 1, 2], flash: 0.0, next_key: "ctrl+]".into(), note: Some(("why", theme::AMBER)) });
        let mut b = Buffer::new(110, 20);
        v.draw(&w, &mut b);
        let band = line(&b, 0);
        let at = |s: &str| band.find(s).unwrap_or_else(|| panic!("{s} in {band}"));
        assert!(at("claude:api") < at("why") && at("why") < at("codex:web"), "{band}");
        assert!(at("claude:api") < at("codex:web") && at("codex:web") < at("sh:api") && at("sh:api") < at("ctrl+] next"));
        let x = b.w - 3;
        assert_eq!(v.mouse(&mouse(Down(MouseButton::Left), x, 0), &w), [Act::Next]);
        for cols in 1..60 {
            v.draw(&w, &mut Buffer::new(cols, 5));
        }
    }

    #[test]
    fn blocked_agents_survive_a_crowded_band() {
        let mut w = world(60, 10);
        let mut s = w.state.clone();
        for i in 20..40 {
            s.panes.insert(0, fake_pane(i, 100 + i, "claude:some-long-project", Status::Working));
            s.tabs.insert(0, TabInfo { id: 100 + i, root: Node::Leaf(i), focus: i, zoom: None, viewers: 0 });
        }
        w.apply(&ServerMsg::State(s));
        let mut b = Buffer::new(60, 10);
        TermView::new(10).draw(&w, &mut b);
        let band = line(&b, 0);
        assert!(band.contains("codex:web") && band.contains("claude:api"), "who is blocked and who is shown: {band}");
    }

    #[test]
    fn cursor_is_the_focused_panes() {
        let mut w = world(81, 20);
        let mut b = Buffer::new(81, 20);
        w.state.tabs[0].focus = 2;
        w.screens.get_mut(&2).unwrap().cursor = Cursor { x: 3, y: 2, visible: false, shape: CursorShape::Bar };
        let c = TermView::new(10).draw(&w, &mut b).unwrap();
        assert_eq!((c.x, c.y, c.visible), (41 + 3, 1 + 2, false), "hidden cursors keep their place for input methods");
    }

    #[test]
    fn dragging_selects_and_copies() {
        let w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        v.mouse(&mouse(Down(MouseButton::Left), 5, 1), &w);
        v.mouse(&mouse(Drag(MouseButton::Left), 5, 2), &w);
        let mut b = Buffer::new(81, 20);
        v.draw(&w, &mut b);
        assert_ne!(b.get(6, 1), &w.screens[&1].lines[0][6], "the selection is visible");
        let acts = v.mouse(&mouse(Up(MouseButton::Left), 5, 2), &w);
        assert_eq!(acts, [Act::Copy("pane\n第二行".into())], "a wide character is taken whole");
    }

    #[test]
    fn a_plain_click_copies_nothing() {
        let w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        assert_eq!(v.mouse(&mouse(Down(MouseButton::Left), 50, 3), &w), [Act::Send(ClientMsg::Focus { pane: 2 })]);
        assert_eq!(v.mouse(&mouse(Up(MouseButton::Left), 50, 3), &w), []);
    }

    #[test]
    fn double_click_takes_a_word_and_triple_a_line() {
        let w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        let mut click = |x, y| {
            v.mouse(&mouse(Down(MouseButton::Left), x, y), &w);
            v.mouse(&mouse(Up(MouseButton::Left), x, y), &w)
        };
        click(12, 3);
        assert_eq!(click(12, 3), [Act::Copy("https://example.com/very/long".into())]);
        assert_eq!(click(12, 3), [Act::Copy("https://example.com/very/long".into())]);
        click(1, 1);
        assert_eq!(click(1, 1), [Act::Copy("left".into())]);
        assert_eq!(click(1, 1), [Act::Copy("left pane".into())]);
    }

    #[test]
    fn wrapped_lines_are_copied_as_one() {
        let mut w = world(81, 20);
        let s = w.screens.get_mut(&1).unwrap();
        s.lines[0].truncate(4);
        s.lines[0][3].attrs = attr::WRAPPED;
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        v.mouse(&mouse(Down(MouseButton::Left), 0, 1), &w);
        assert_eq!(v.mouse(&mouse(Up(MouseButton::Left), 5, 2), &w), [Act::Copy("left第二行".into())]);
    }

    #[test]
    fn padding_is_not_copied() {
        let mut w = world(81, 20);
        let s = w.screens.get_mut(&1).unwrap();
        // "日本" and a column too narrow for "語", which went to the next row.
        let cell = |ch, attrs| Cell { ch, attrs, ..Cell::default() };
        s.lines[0] = vec![cell('日', 0), cell('\0', 0), cell('本', 0), cell('\0', 0), cell(' ', attr::PAD | attr::WRAPPED)];
        s.lines[1] = vec![cell('語', 0), cell('\0', 0)];
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        v.mouse(&mouse(Down(MouseButton::Left), 0, 1), &w);
        assert_eq!(v.mouse(&mouse(Up(MouseButton::Left), 1, 2), &w), [Act::Copy("日本語".into())]);
    }

    #[test]
    fn output_during_a_selection_does_not_change_it() {
        let mut w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        v.mouse(&mouse(Down(MouseButton::Left), 0, 1), &w);
        v.mouse(&mouse(Drag(MouseButton::Left), 3, 1), &w);
        w.apply(&fake_screen(1, 40, 19, &["something else entirely"]));
        let mut b = Buffer::new(81, 20);
        v.draw(&w, &mut b);
        assert_eq!(b.get(0, 1).ch, 'l', "what is being selected holds still");
        assert_eq!(v.mouse(&mouse(Up(MouseButton::Left), 3, 1), &w), [Act::Copy("left".into())]);
        v.draw(&w, &mut b);
        assert_eq!(b.get(0, 1).ch, 's', "and catches up afterwards");
    }

    #[test]
    fn applications_that_want_the_mouse_get_it() {
        let mut w = world(81, 20);
        w.screens.get_mut(&1).unwrap().modes = mode::MOUSE_CLICK | mode::MOUSE_SGR;
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        let click = mouse(Down(MouseButton::Left), 5, 3);
        assert_eq!(v.mouse(&click, &w), [Act::Send(ClientMsg::Input { pane: 1, data: b"\x1b[<0;6;3M".to_vec() })]);
        let shifted = MouseEvent { modifiers: KeyModifiers::SHIFT, ..click };
        assert_eq!(v.mouse(&shifted, &w), [], "shift selects anyway");
    }

    #[test]
    fn wheel_scrolls_history_or_moves_in_pagers() {
        let mut w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        assert_eq!(v.mouse(&mouse(ScrollUp, 5, 3), &w), [Act::Send(ClientMsg::Scroll { pane: 1, lines: 3 })]);
        w.screens.get_mut(&1).unwrap().modes = mode::ALT_SCREEN | mode::ALT_SCROLL;
        assert_eq!(v.mouse(&mouse(ScrollDown, 5, 3), &w), [Act::Send(ClientMsg::Input { pane: 1, data: b"\x1b[B\x1b[B\x1b[B".to_vec() })]);
    }

    #[test]
    fn borders_can_be_dragged() {
        let w = world(81, 20);
        let mut v = TermView::new(10);
        v.draw(&w, &mut Buffer::new(81, 20));
        assert_eq!(v.mouse(&mouse(Down(MouseButton::Left), 40, 8), &w), []);
        let acts = v.mouse(&mouse(Drag(MouseButton::Left), 20, 8), &w);
        let [Act::Send(ClientMsg::Ratio { tab: 10, path, ratio })] = &acts[..] else { panic!("{acts:?}") };
        assert!(path.is_empty() && (ratio - 0.25).abs() < 0.01);
    }

    #[test]
    fn exited_panes_say_what_to_do() {
        let mut w = world(81, 20);
        w.state.panes[0].status = Status::Exited;
        w.state.panes[0].exit_code = Some(7);
        let mut b = Buffer::new(81, 20);
        TermView::new(10).draw(&w, &mut b);
        let all: String = (0..20).map(|y| line(&b, y)).collect();
        assert!(all.contains("exit 7") && all.contains("restart"), "{all}");
    }

    #[test]
    fn tiny_sizes_never_panic() {
        let w = world(81, 20);
        for cols in 0..12 {
            for rows in 0..5 {
                let mut v = TermView::new(10);
                v.draw(&w, &mut Buffer::new(cols, rows));
                for x in 0..12 {
                    v.mouse(&mouse(Down(MouseButton::Left), x, 1), &w);
                    v.mouse(&mouse(Drag(MouseButton::Left), 0, 0), &w);
                    v.mouse(&mouse(Up(MouseButton::Left), 11, 4), &w);
                }
            }
        }
    }
}
