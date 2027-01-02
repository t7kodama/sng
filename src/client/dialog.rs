//! Questions the program asks: what to start, whether to end something, a new name.

use crate::lang::{say, tr};
use super::history::{Entry, History};
use super::theme::{self, rgb};
use crate::config::Config;
use crate::gfx::buffer::{fit, width, Buffer, Style};
use crate::layout::{Dir, Rect};
use crate::proto::*;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    Do(ClientMsg),
    Open(PaneId),
}

pub enum Dialog {
    Launch(Launcher),
    Confirm { text: String, act: ClientMsg },
    Rename { pane: PaneId, name: Field },
    Help { prefix: String, next: String },
    Find(Finder),
    Instruct { panes: Vec<PaneId>, names: String, text: Field },
}

/// Finds an agent by anything known about it.
pub struct Finder {
    rows: Vec<Candidate>,
    query: Field,
    at: usize,
    zones: Vec<(Rect, PaneId)>,
}

pub struct Candidate {
    pub pane: PaneId,
    pub sign: char,
    pub color: theme::Rgb,
    pub name: String,
    pub about: String,
}

impl Finder {
    fn found(&self) -> Vec<&Candidate> {
        let query = self.query.value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let fits = |c: &&Candidate| {
            let all = format!("{} {}", c.name, c.about).to_lowercase();
            words.iter().all(|w| all.contains(w))
        };
        self.rows.iter().filter(fits).collect()
    }

    fn key(&mut self, e: &KeyEvent) -> Outcome {
        let n = self.found().len().max(1);
        let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
        match e.code {
            KeyCode::Enter => return self.found().get(self.at).map_or(Outcome::Stay, |c| Outcome::Open(c.pane)),
            KeyCode::Up => self.at = (self.at + n - 1) % n,
            KeyCode::Down | KeyCode::Tab => self.at = (self.at + 1) % n,
            KeyCode::Char('p') if ctrl => self.at = (self.at + n - 1) % n,
            KeyCode::Char('n') if ctrl => self.at = (self.at + 1) % n,
            _ => {
                self.query.key(e);
                self.at = 0;
            }
        }
        Outcome::Stay
    }

    fn draw(&mut self, b: &mut Buffer, plain: Style) -> Option<Cursor> {
        let h = (self.rows.len() as u16 + 6).min(b.h.saturating_sub(2)).max(6);
        let r = panel(b, 100.min(b.w.saturating_sub(4)), h, tr("FIND", "検索"), theme::CYAN);
        let (x, w) = (r.x as i32 + 3, r.w.saturating_sub(6) as usize);
        let cx = self.query.draw(b, x, r.y as i32 + 2, w, FIELD);
        let room = r.h.saturating_sub(5) as usize;
        let first = self.at.saturating_sub(room.saturating_sub(1));
        let mut zones = Vec::new();
        for (i, c) in self.found().into_iter().enumerate().skip(first).take(room) {
            let y = r.y as i32 + 4 + (i - first) as i32;
            let on = i == self.at;
            let ground = if on { Color::Rgb(34, 50, 84) } else { PANEL };
            b.text(x, y, &" ".repeat(w), Style { bg: ground, ..plain });
            let used = b.text(x, y, &fit(&format!(" {} {} ", c.sign, c.name), w), Style { fg: rgb(if on { theme::WHITE } else { c.color }), bg: ground, attrs: attr::BOLD });
            let at = (used as usize).max(28.min(w / 2));
            b.text(x + at as i32, y, &fit(&c.about, w.saturating_sub(at)), Style { fg: rgb(theme::SLATE), bg: ground, attrs: 0 });
            zones.push((Rect { x: x as u16, y: y as u16, w: w as u16, h: 1 }, c.pane));
        }
        if zones.is_empty() && room > 0 {
            b.text(x, r.y as i32 + 4, tr("nobody matches", "見つかりません"), Style { fg: rgb(theme::SLATE), ..plain });
        }
        self.zones = zones;
        cursor(b, cx, r.y as i32 + 2)
    }
}

/// A line of text being edited.
#[derive(Default)]
pub struct Field {
    text: Vec<char>,
    at: usize,
}

pub struct Launcher {
    presets: Vec<Preset>,
    row: usize,
    /// The row that starts from the directory: a preset, or the command line.
    chosen: usize,
    /// Nothing has been touched yet: a digit is meant for the presets, wherever the cursor is.
    fresh: bool,
    command: Field,
    dir: Field,
    split: Option<(PaneId, Dir)>,
    error: String,
    zones: Vec<(Rect, usize)>,
    frame: Rect,
    history: History,
    /// The entry under the cursor while the history is open.
    browsing: Option<usize>,
    /// Asks whether to remove them all.
    wiping: bool,
    /// Opens the history.
    button: Rect,
    /// What to remember once it has started.
    launched: Option<Entry>,
}

struct Preset {
    name: String,
    argv: Vec<String>,
    installed: bool,
}

/// Key, what it does in English, and in Japanese. `{p}` is the prefix.
const KEYS: &[(&str, &str, &str)] = &[
    ("", "FLOW — everyone who waits, one after another", "FLOW — 返事待ちを次々に捌く"),
    ("space", "start from the top screen; answer, and it goes on", "トップ画面で開始。答えると自動で次へ"),
    ("{n}", "next; finished ones are settled, questions go last", "次へ（完了は片付き、質問は最後に回る）"),
    ("{p} u l f", "one back / keep for later / FLOW on or off", "1 つ戻る / 後回し / FLOW の入切"),
    ("", "TOP SCREEN — directly", "トップ画面 — そのまま押す"),
    ("1-99  enter", "open an agent, or click a card", "開く（カードのクリックでも可）"),
    ("/  b", "find / whoever has been waiting longest", "検索 / いちばん長く待っている相手へ"),
    ("m a i", "mark one, mark all who are free, instruct them", "印、手の空いた全員に印、まとめて指示"),
    ("n x r f q", "new, end, rename, effects, leave", "新規、終了、名前、演出、離れる"),
    ("", "IN A TERMINAL — press {p}, then", "端末の中 — {p} に続けて"),
    ("space", "top screen", "トップ画面へ"),
    ("1-99 n p b /", "go to an agent, next, previous, longest, find", "番号、次、前、待ち最長、検索"),
    ("c x r d", "new, end, rename, leave", "新規、終了、名前を変更、離れる"),
    ("% \" z o", "split side by side / stacked, zoom, other pane", "左右 / 上下に分割、全画面、隣のペイン"),
    ("pgup", "scroll back (or shift+pgup, or the wheel)", "さかのぼる（shift+pgup、ホイールでも可）"),
    ("{p}", "send {p} itself", "{p} そのものを送る"),
    ("", "MOUSE", "マウス"),
    ("drag", "select and copy; with shift if the app wants it", "選択してコピー（アプリがマウスを使うなら shift も）"),
];

impl Field {
    pub fn new(s: &str) -> Field {
        let text: Vec<char> = s.chars().collect();
        Field { at: text.len(), text }
    }

    pub fn value(&self) -> String {
        self.text.iter().collect()
    }

    fn key(&mut self, e: &KeyEvent) {
        let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
        match e.code {
            KeyCode::Char('u') if ctrl => {
                self.text.drain(..self.at);
                self.at = 0;
            }
            KeyCode::Char('a') if ctrl => self.at = 0,
            KeyCode::Char('e') if ctrl => self.at = self.text.len(),
            KeyCode::Char('w') if ctrl => {
                let word = |c: &char| !matches!(c, ' ' | '/' | '\\');
                let mut i = self.at;
                while i > 0 && !word(&self.text[i - 1]) {
                    i -= 1;
                }
                while i > 0 && word(&self.text[i - 1]) {
                    i -= 1;
                }
                self.text.drain(i..self.at);
                self.at = i;
            }
            KeyCode::Char(c) if !ctrl => {
                self.text.insert(self.at, c);
                self.at += 1;
            }
            KeyCode::Backspace if self.at > 0 => {
                self.at -= 1;
                self.text.remove(self.at);
            }
            KeyCode::Delete if self.at < self.text.len() => {
                self.text.remove(self.at);
            }
            KeyCode::Left => self.at = self.at.saturating_sub(1),
            KeyCode::Right => self.at = (self.at + 1).min(self.text.len()),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = self.text.len(),
            _ => {}
        }
    }

    /// Draws the end of the text that contains the cursor; returns the cursor column.
    fn draw(&self, b: &mut Buffer, x: i32, y: i32, w: usize, s: Style) -> i32 {
        let before: String = self.text[..self.at].iter().collect();
        let mut skip = 0;
        while width(&before.chars().skip(skip).collect::<String>()) + 1 > w && skip < self.at {
            skip += 1;
        }
        let mut shown = String::new();
        for c in self.text.iter().skip(skip) {
            shown.push(*c);
            if width(&shown) > w {
                shown.pop();
                break;
            }
        }
        b.text(x, y, &" ".repeat(w), s);
        b.text(x, y, &shown, s);
        x + width(&before.chars().skip(skip).collect::<String>()) as i32
    }
}

impl Dialog {
    /// A new agent begins with what was started last, a split with the place it is made in.
    pub fn launch(config: &Config, cwd: PathBuf, split: Option<(PaneId, Dir)>, history: History) -> Dialog {
        let presets = config.agents.iter().map(|p| Preset { name: p.name.clone(), installed: p.command.first().is_none_or(|c| on_path(c)), argv: p.command.clone() });
        let mut presets: Vec<Preset> = presets.collect();
        let shell = |argv: &[String]| argv.is_empty();
        if history.entries().iter().any(|e| shell(&e.argv)) && !presets.iter().any(|p| shell(&p.argv)) {
            presets.push(Preset { name: "Shell".into(), installed: true, argv: Vec::new() });
        }
        let last = history.entries().first().filter(|_| split.is_none()).cloned();
        let dir = last.as_ref().map(|e| e.dir.clone()).filter(|d| d.is_dir()).unwrap_or(cwd);
        let mut l = Launcher {
            presets,
            row: 0,
            chosen: 0,
            fresh: true,
            command: Field::default(),
            dir: Field::new(&dir.to_string_lossy()),
            split,
            error: String::new(),
            zones: Vec::new(),
            frame: Rect::default(),
            history,
            browsing: None,
            wiping: false,
            button: Rect::default(),
            launched: None,
        };
        if let Some(e) = last {
            l.choose(&e.argv);
        }
        Dialog::Launch(l)
    }

    /// What to remember once the thing it has asked for has started.
    pub fn launched(&mut self) -> Option<Entry> {
        match self {
            Dialog::Launch(l) => l.launched.take(),
            _ => None,
        }
    }

    pub fn confirm(text: impl Into<String>, act: ClientMsg) -> Dialog {
        Dialog::Confirm { text: text.into(), act }
    }

    pub fn rename(pane: PaneId, name: &str) -> Dialog {
        Dialog::Rename { pane, name: Field::new(name) }
    }

    pub fn key(&mut self, e: &KeyEvent) -> Outcome {
        if e.kind == KeyEventKind::Release {
            return Outcome::Stay;
        }
        if e.code == KeyCode::Char('c') && e.modifiers.contains(KeyModifiers::CONTROL) {
            return Outcome::Close;
        }
        match self {
            Dialog::Launch(l) if l.browsing.is_some() => l.browse(e),
            _ if e.code == KeyCode::Esc => Outcome::Close,
            Dialog::Help { .. } => Outcome::Close,
            Dialog::Confirm { act, .. } => match e.code {
                KeyCode::Char('y' | 'Y') => Outcome::Do(act.clone()),
                _ => Outcome::Close,
            },
            Dialog::Rename { pane, name } => {
                if e.code != KeyCode::Enter {
                    name.key(e);
                    return Outcome::Stay;
                }
                match name.value().trim() {
                    "" => Outcome::Close,
                    s => Outcome::Do(ClientMsg::Rename { pane: *pane, name: s.to_string() }),
                }
            }
            Dialog::Launch(l) => l.key(e),
            Dialog::Find(f) => f.key(e),
            Dialog::Instruct { panes, text, .. } => {
                if e.code != KeyCode::Enter {
                    text.key(e);
                    return Outcome::Stay;
                }
                match text.value().trim() {
                    "" => Outcome::Close,
                    s => Outcome::Do(ClientMsg::Prompt { panes: panes.clone(), text: s.to_string() }),
                }
            }
        }
    }

    /// `rows` in the order to show them.
    pub fn find(rows: Vec<Candidate>) -> Dialog {
        Dialog::Find(Finder { rows, query: Field::default(), at: 0, zones: Vec::new() })
    }

    pub fn instruct(panes: Vec<PaneId>, names: String) -> Dialog {
        Dialog::Instruct { panes, names, text: Field::default() }
    }

    pub fn paste(&mut self, text: &str) {
        let field = match self {
            Dialog::Rename { name, .. } => name,
            Dialog::Instruct { text, .. } => text,
            Dialog::Find(f) => &mut f.query,
            Dialog::Launch(l) if l.browsing.is_none() => match l.field() {
                Some(f) => f,
                None => return,
            },
            _ => return,
        };
        for c in text.chars().map(|c| if c == '\n' { ' ' } else { c }).filter(|c| !c.is_control()) {
            field.text.insert(field.at, c);
            field.at += 1;
        }
    }

    /// The wheel goes through the history.
    pub fn wheel(&mut self, down: bool) {
        if let Dialog::Launch(l) = self {
            let last = l.history.entries().len().saturating_sub(1);
            if let Some(at) = l.browsing {
                l.turn(Some(if down { (at + 3).min(last) } else { at.saturating_sub(3) }));
            }
        }
    }

    pub fn click(&mut self, x: u16, y: u16) -> Outcome {
        match self {
            Dialog::Launch(l) if l.frame.contains(x, y) => l.click(x, y),
            Dialog::Find(f) => f.zones.iter().find(|z| z.0.contains(x, y)).map_or(Outcome::Close, |z| Outcome::Open(z.1)),
            _ => Outcome::Close,
        }
    }

    /// Draws the dialog in the middle and returns the cursor.
    pub fn draw(&mut self, b: &mut Buffer) -> Option<Cursor> {
        let plain = Style { fg: rgb(theme::WHITE), bg: PANEL, attrs: 0 };
        match self {
            Dialog::Help { prefix, next } => {
                let r = panel(b, 72, KEYS.len() as u16 + 4, tr("KEYS", "操作"), theme::CYAN);
                for (i, (k, en, ja)) in KEYS.iter().enumerate() {
                    let name = |s: &str| s.replace("{p}", prefix).replace("{n}", next);
                    let (k, what) = (&name(k), &name(tr(en, ja)));
                    let y = r.y as i32 + 2 + i as i32;
                    if y >= (r.y + r.h) as i32 - 1 {
                        break;
                    }
                    let w = r.w.saturating_sub(4) as usize;
                    if k.is_empty() {
                        b.text(r.x as i32 + 2, y, &fit(what, w), Style { fg: rgb(theme::VIOLET), attrs: attr::BOLD, ..plain });
                    } else {
                        b.text(r.x as i32 + 4, y, &fit(k, w), Style { fg: rgb(theme::CYAN), attrs: attr::BOLD, ..plain });
                        b.text(r.x as i32 + 19, y, &fit(what, w.saturating_sub(17)), plain);
                    }
                }
                None
            }
            Dialog::Confirm { text, .. } => {
                let r = panel(b, width(text).max(24) as u16 + 6, 6, tr("CONFIRM", "確認"), theme::RED);
                let w = r.w.saturating_sub(6) as usize;
                b.text(r.x as i32 + 3, r.y as i32 + 2, &fit(text, w), Style { attrs: attr::BOLD, ..plain });
                b.text(r.x as i32 + 3, r.y as i32 + 3, &fit(tr("y yes   n no", "y はい   n いいえ"), w), HINT);
                None
            }
            Dialog::Rename { name, .. } => {
                let r = panel(b, 46, 5, tr("RENAME", "名前を変更"), theme::CYAN);
                let x = name.draw(b, r.x as i32 + 3, r.y as i32 + 2, r.w.saturating_sub(6) as usize, FIELD);
                cursor(b, x, r.y as i32 + 2)
            }
            Dialog::Launch(l) => l.draw(b, plain),
            Dialog::Find(f) => f.draw(b, plain),
            Dialog::Instruct { panes, names, text } => {
                let n = panes.len();
            let title = say!("INSTRUCT {n}", "{n} 体に指示");
                let r = panel(b, 90.min(b.w.saturating_sub(4)), 7, &title, theme::GREEN);
                let w = r.w.saturating_sub(6) as usize;
                // Whom: the most important thing to know before sending.
                b.text(r.x as i32 + 3, r.y as i32 + 2, &fit(names, w), Style { fg: rgb(theme::WHITE), ..plain });
                let x = text.draw(b, r.x as i32 + 3, r.y as i32 + 3, w, FIELD);
                let hint = tr("enter send to all of them   esc cancel", "enter 全員に送る   esc やめる");
                b.text(r.x as i32 + 3, r.y as i32 + 5, &fit(hint, w), HINT);
                cursor(b, x, r.y as i32 + 3)
            }
        }
    }
}

const PANEL: Color = Color::Rgb(14, 18, 32);
/// What the keys do: quieter than the rest, but easy to read.
const HINT: Style = Style { fg: Color::Rgb(172, 187, 210), bg: PANEL, attrs: 0 };
const FIELD: Style = Style { fg: Color::Rgb(235, 245, 255), bg: Color::Rgb(34, 42, 68), attrs: 0 };

fn cursor(b: &Buffer, x: i32, y: i32) -> Option<Cursor> {
    (x >= 0 && y >= 0 && x < b.w as i32 && y < b.h as i32).then_some(Cursor { x: x as u16, y: y as u16, visible: true, shape: CursorShape::Bar })
}

/// A framed box in the middle of the screen, as large as wanted or possible.
fn panel(b: &mut Buffer, w: u16, h: u16, title: &str, color: theme::Rgb) -> Rect {
    let (w, h) = (w.min(b.w), h.min(b.h));
    let r = Rect { x: (b.w - w) / 2, y: (b.h - h) / 2, w, h };
    let (x, y, iw) = (r.x as i32, r.y as i32, w.saturating_sub(2) as usize);
    b.fill_rect(x, y, w as i32, h as i32, Style { bg: PANEL, ..Style::default() });
    if w < 4 || h < 3 {
        return r;
    }
    let s = Style { fg: rgb(color), bg: PANEL, attrs: 0 };
    b.text(x, y, &format!("╭{}╮", "─".repeat(iw)), s);
    b.text(x, y + h as i32 - 1, &format!("╰{}╯", "─".repeat(iw)), s);
    for i in 1..h as i32 - 1 {
        b.put(x, y + i, '│', s);
        b.put(x + w as i32 - 1, y + i, '│', s);
    }
    b.text(x + 2, y, &fit(&format!(" {title} "), iw.saturating_sub(2)), Style { attrs: attr::BOLD, ..s });
    r
}

impl Launcher {
    /// Rows: the presets, then the command line, then the directory.
    fn rows(&self) -> usize {
        self.presets.len() + 2
    }

    fn field(&mut self) -> Option<&mut Field> {
        self.fresh = false;
        match self.row.checked_sub(self.presets.len()) {
            Some(0) => Some(&mut self.command),
            Some(_) => Some(&mut self.dir),
            None => None,
        }
    }

    fn key(&mut self, e: &KeyEvent) -> Outcome {
        self.error.clear();
        let fresh = std::mem::take(&mut self.fresh);
        let dir_row = self.rows() - 1;
        match e.code {
            KeyCode::Enter => return self.start(),
            KeyCode::Up | KeyCode::BackTab => self.go((self.row + self.rows() - 1) % self.rows()),
            KeyCode::Down => self.go((self.row + 1) % self.rows()),
            KeyCode::Tab if self.row == dir_row => {
                if let Some(done) = complete_dir(&self.dir.value()) {
                    self.dir = Field::new(&done);
                }
            }
            KeyCode::Tab => self.go(dir_row),
            KeyCode::Char('r') if e.modifiers.contains(KeyModifiers::CONTROL) => self.open_history(),
            KeyCode::Char(c @ '1'..='9') if self.row < self.presets.len() || (fresh && self.presets.len() > c as usize - '1' as usize) => {
                let n = c as usize - '1' as usize;
                if n < self.presets.len() {
                    self.row = n;
                    return self.start();
                }
            }
            _ => {
                if let Some(f) = self.field() {
                    f.key(e);
                }
            }
        }
        Outcome::Stay
    }

    fn go(&mut self, row: usize) {
        if self.row <= self.presets.len() {
            self.chosen = self.row;
        }
        self.row = row;
    }

    fn start(&mut self) -> Outcome {
        // From the directory field, start what was chosen above it.
        let row = if self.row > self.presets.len() { self.chosen } else { self.row };
        // As in a shell, a blank in front keeps a command out of the history.
        let mut secret = false;
        let argv = match (self.presets.get(row), split_command(&self.command.value())) {
            (Some(p), _) => p.argv.clone(),
            (None, Err(e)) => {
                self.error = e;
                return Outcome::Stay;
            }
            (None, Ok(argv)) if argv.is_empty() => {
                self.error = tr("type a command, or choose one above", "コマンドを入力するか、上から選んでください").into();
                return Outcome::Stay;
            }
            (None, Ok(argv)) => {
                secret = self.command.text[0].is_whitespace();
                argv
            }
        };
        let dir = expand(&self.dir.value());
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        if !dir.is_dir() {
            self.error = format!("{}: {}", tr("no such directory", "フォルダがありません"), dir.display());
            return Outcome::Stay;
        }
        self.launched = (!secret).then(|| Entry { argv: argv.clone(), dir: dir.clone() });
        Outcome::Do(ClientMsg::Spawn(SpawnSpec { argv, cwd: Some(dir), name: None, split: self.split, env: crate::cli::environment(), private: secret }))
    }

    fn click(&mut self, x: u16, y: u16) -> Outcome {
        self.fresh = false;
        let hit = self.zones.iter().find(|z| z.0.contains(x, y)).map(|z| (z.1, x + 3 >= z.0.x + z.0.w));
        if self.browsing.is_some() {
            match hit {
                _ if std::mem::take(&mut self.wiping) => {}
                Some((i, true)) => self.forget(i),
                Some((i, false)) => self.recall(i),
                None => {}
            }
        } else if self.button.contains(x, y) {
            self.open_history();
        } else if let Some((row, _)) = hit {
            self.go(row);
            if row < self.presets.len() {
                return self.start();
            }
        }
        Outcome::Stay
    }

    fn choose(&mut self, argv: &[String]) {
        let preset = self.presets.iter().position(|p| p.argv == argv);
        self.row = preset.unwrap_or(self.presets.len());
        self.chosen = self.row;
        self.command = if preset.is_some() { Field::default() } else { Field::new(&join_command(argv)) };
    }

    fn open_history(&mut self) {
        self.turn((!self.history.entries().is_empty()).then_some(0));
    }

    /// Opens, changes or leaves the history. Until that is drawn, a click must not hit what
    /// was there before.
    fn turn(&mut self, browsing: Option<usize>) {
        self.browsing = browsing;
        self.zones.clear();
        self.button = Rect::default();
    }

    /// A key while the history is open.
    fn browse(&mut self, e: &KeyEvent) -> Outcome {
        self.error.clear();
        let (at, n) = (self.browsing.unwrap_or(0), self.history.entries().len().max(1));
        if std::mem::take(&mut self.wiping) {
            if matches!(e.code, KeyCode::Char('y' | 'Y')) {
                let done = self.history.clear();
                self.forgotten(done);
            }
            return Outcome::Stay;
        }
        match e.code {
            KeyCode::Esc => self.turn(None),
            KeyCode::Enter => self.recall(at),
            KeyCode::Up | KeyCode::BackTab => self.turn(Some((at + n - 1) % n)),
            KeyCode::Down | KeyCode::Tab => self.turn(Some((at + 1) % n)),
            KeyCode::Delete if e.modifiers.contains(KeyModifiers::SHIFT) => self.wiping = true,
            KeyCode::Delete | KeyCode::Backspace => self.forget(at),
            _ => {}
        }
        Outcome::Stay
    }

    fn recall(&mut self, i: usize) {
        if let Some(e) = self.history.entries().get(i).cloned() {
            self.dir = Field::new(&e.dir.to_string_lossy());
            self.choose(&e.argv);
        }
        self.turn(None);
    }

    fn forget(&mut self, i: usize) {
        if let Some(e) = self.history.entries().get(i).cloned() {
            let done = self.history.remove(&e);
            self.forgotten(done);
        }
    }

    fn forgotten(&mut self, done: std::io::Result<()>) {
        if let Err(e) = done {
            self.error = e.to_string();
        }
        let n = self.history.entries().len();
        self.turn(self.browsing.filter(|_| n > 0).map(|at| at.min(n - 1)));
    }

    fn draw_history(&mut self, b: &mut Buffer, plain: Style, at: usize) {
        let h = (self.history.entries().len() as u16 + 5).min(b.h.saturating_sub(2)).max(6);
        let r = panel(b, 100.min(b.w.saturating_sub(4)), h, tr("STARTED BEFORE", "起動履歴"), theme::CYAN);
        self.frame = r;
        self.zones.clear();
        let (x, w) = (r.x as i32 + 3, r.w.saturating_sub(6) as usize);
        let room = r.h.saturating_sub(5) as usize;
        let first = at.saturating_sub(room.saturating_sub(1));
        for (i, e) in self.history.entries().iter().enumerate().skip(first).take(room) {
            let y = r.y as i32 + 2 + (i - first) as i32;
            let ground = Style { bg: if i == at { Color::Rgb(34, 50, 84) } else { PANEL }, ..plain };
            let what = match self.presets.iter().find(|p| p.argv == e.argv) {
                Some(p) => p.name.clone(),
                None => join_command(&e.argv),
            };
            let dir = crate::paths::short(&e.dir);
            let half = w / 2;
            b.text(x, y, &" ".repeat(w), ground);
            b.text(x, y, &fit(&format!(" {what}"), half), Style { attrs: attr::BOLD, ..ground });
            b.text(x + half as i32 + 1, y, &fit_end(&dir, w.saturating_sub(half + 5)), Style { fg: HINT.fg, ..ground });
            b.text(x + w as i32 - 2, y, "x", Style { fg: HINT.fg, ..ground });
            self.zones.push((Rect { x: x as u16, y: y as u16, w: w as u16, h: 1 }, i));
        }
        let alarm = Style { fg: rgb(theme::RED), attrs: attr::BOLD, ..plain };
        let (hint, style) = match () {
            _ if self.wiping => (tr("remove them all?   y yes   n no", "すべて削除しますか？   y はい   n いいえ"), alarm),
            _ if !self.error.is_empty() => (self.error.as_str(), alarm),
            _ => (tr("enter choose   del remove   shift+del remove all   esc back", "enter 選択   del 削除   shift+del すべて削除   esc 戻る"), HINT),
        };
        b.text(x, (r.y + r.h) as i32 - 2, &fit(hint, w), style);
    }

    fn draw(&mut self, b: &mut Buffer, plain: Style) -> Option<Cursor> {
        if let Some(at) = self.browsing {
            self.draw_history(b, plain, at);
            return None;
        }
        let title = match self.split {
            None => tr("NEW AGENT", "エージェントを起動"),
            Some((_, Dir::Right)) => tr("SPLIT SIDE BY SIDE", "左右に分割"),
            Some((_, Dir::Down)) => tr("SPLIT STACKED", "上下に分割"),
        };
        let n = self.presets.len();
        let r = panel(b, 64, n as u16 + 9, title, theme::CYAN);
        self.frame = r;
        self.zones.clear();
        let (x, w) = (r.x as i32 + 3, r.w.saturating_sub(6) as usize);
        let mut at = None;
        // While the directory is edited, what it is for stays marked.
        let chosen = (self.row > n).then_some(self.chosen);
        let row_style = |i: usize| match i {
            _ if self.row == i => Style { fg: Color::Rgb(8, 12, 22), bg: rgb(theme::CYAN), attrs: attr::BOLD },
            _ if chosen == Some(i) => Style { fg: rgb(theme::CYAN), attrs: attr::BOLD, ..plain },
            _ => plain,
        };
        let inside = |y: i32| y > r.y as i32 && y < (r.y + r.h) as i32 - 1;
        for (i, p) in self.presets.iter().enumerate() {
            let y = r.y as i32 + 2 + i as i32;
            if !inside(y) {
                break;
            }
            let note = if p.installed { "" } else { tr("  (not found on PATH)", "  （PATH にありません）") };
            let s = format!(" {}  {}{note}", i + 1, p.name);
            b.text(x, y, &" ".repeat(w), row_style(i));
            b.text(x, y, &fit(&s, w), row_style(i));
            self.zones.push((Rect { x: x as u16, y: y as u16, w: w as u16, h: 1 }, i));
        }
        self.button = Rect::default();
        for (i, label, field) in [(n, tr("command", "コマンド"), &self.command), (n + 1, tr("directory", "フォルダ"), &self.dir)] {
            let y = r.y as i32 + 3 + i as i32;
            if !inside(y) {
                break;
            }
            let on = self.row == i;
            b.text(x, y, &fit(label, w), Style { fg: rgb(if on || chosen == Some(i) { theme::CYAN } else { theme::SLATE }), ..plain });
            let mut room = w.saturating_sub(11);
            if i == n && !self.history.entries().is_empty() && room > 20 {
                room -= 9;
                self.button = Rect { x: x as u16 + 12 + room as u16, y: y as u16, w: 8, h: 1 };
                b.text(self.button.x as i32, y, "ctrl+r ▾", HINT);
            }
            let cx = field.draw(b, x + 11, y, room, FIELD);
            self.zones.push((Rect { x: x as u16, y: y as u16, w: w as u16, h: 1 }, i));
            if on {
                at = cursor(b, cx, y);
            }
        }
        let y = r.y as i32 + n as i32 + 6;
        if inside(y) {
            if self.error.is_empty() {
                let hint = if self.row == n + 1 { tr("tab complete   enter start   esc cancel", "tab 補完   enter 起動   esc やめる") } else { tr("↑↓ choose   enter start   tab directory   esc cancel", "↑↓ 選択   enter 起動   tab フォルダ   esc やめる") };
                b.text(x, y, &fit(hint, w), HINT);
            } else {
                b.text(x, y, &fit(&self.error, w), Style { fg: rgb(theme::RED), attrs: attr::BOLD, ..plain });
            }
        }
        at
    }
}

fn expand(s: &str) -> PathBuf {
    let s = s.trim();
    match s.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => crate::paths::home().join(rest.trim_start_matches(['/', '\\'])),
        _ => PathBuf::from(s),
    }
}

/// Extends a path by what all matching directories have in common.
fn complete_dir(typed: &str) -> Option<String> {
    let cut = typed.rfind(std::path::is_separator)? + 1;
    let (base, start) = typed.split_at(cut);
    let mut names: Vec<String> = std::fs::read_dir(expand(base))
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(start) && (start.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    let (first, last) = (names.first()?, names.last()?);
    let common: String = first.chars().zip(last.chars()).take_while(|(a, b)| a == b).map(|x| x.0).collect();
    (common.len() > start.len()).then(|| format!("{base}{common}"))
}

pub fn on_path(program: &str) -> bool {
    if Path::new(program).components().count() > 1 {
        return Path::new(program).is_file();
    }
    let ext: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat", ".ps1"] } else { &[""] };
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| ext.iter().any(|e| d.join(format!("{program}{e}")).is_file())))
}

/// Splits a command line at spaces, honoring quotes and backslashes.
pub fn split_command(s: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') if !cfg!(windows) => word.get_or_insert_default().extend(chars.next()),
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err(tr("a quote is not closed", "引用符が閉じていません").into());
    }
    out.extend(word);
    Ok(out)
}

/// Shortens a path at its beginning: the end is what tells folders apart.
fn fit_end(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.into();
    }
    let mut rest = s.chars();
    while width(rest.as_str()) + 1 > w && rest.next().is_some() {}
    format!("…{}", rest.as_str())
}

/// The command line that `split_command` takes apart like this.
fn join_command(argv: &[String]) -> String {
    let special = |c: char| c.is_whitespace() || matches!(c, '"' | '\'') || (c == '\\' && !cfg!(windows));
    let quoted = |w: &String| match w.is_empty() || w.contains(special) {
        true => format!("'{}'", w.replace('\'', r#"'"'"'"#)),
        false => w.clone(),
    };
    argv.iter().map(quoted).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crossterm::event::KeyModifiers;

    fn press(d: &mut Dialog, code: KeyCode) -> Outcome {
        d.key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn launch(dir: &std::path::Path) -> Dialog {
        Dialog::launch(&Config::default(), dir.to_path_buf(), None, History::default())
    }

    /// What was started before, the last one first, each in a folder of that name.
    fn remembered(root: &Path, all: &[(&[&str], &str)]) -> History {
        let mut h = History::load(root);
        for (argv, dir) in all.iter().rev() {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            h.add(Entry { argv: argv.iter().map(|s| s.to_string()).collect(), dir: root.join(dir) }).unwrap();
        }
        h
    }

    fn started(o: Outcome) -> (Vec<String>, String) {
        let s = spec(o);
        (s.argv, s.cwd.unwrap().file_name().unwrap().to_string_lossy().into_owned())
    }

    fn what(argv: &[&str], dir: &str) -> (Vec<String>, String) {
        (argv.iter().map(|s| s.to_string()).collect(), dir.into())
    }

    fn with(d: &mut Dialog, code: KeyCode, m: KeyModifiers) -> Outcome {
        d.key(&KeyEvent::new(code, m))
    }

    /// Draws the dialog and finds a text in it.
    fn find(d: &mut Dialog, text: &str) -> Option<(u16, u16)> {
        let mut b = Buffer::new(100, 30);
        d.draw(&mut b);
        (0..30).find_map(|y| {
            let row: String = (0..100).map(|x| b.get(x, y).ch).filter(|c| *c != '\0').collect();
            row.contains(text).then(|| (0..100).find(|x| (*x..100).map(|x| b.get(x, y).ch).filter(|c| *c != '\0').collect::<String>().starts_with(text)).unwrap()).map(|x| (x, y))
        })
    }

    #[test]
    fn a_new_agent_begins_with_the_last_one() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let open = |all: &[(&[&str], &str)], split| {
            let _ = std::fs::remove_file(root.join("launches.json"));
            Dialog::launch(&Config::default(), root.to_path_buf(), split, remembered(root, all))
        };
        let here = root.file_name().unwrap().to_str().unwrap();
        let last: &[(&[&str], &str)] = &[(&["codex"], "shop"), (&["claude"], "api")];
        assert_eq!(started(press(&mut open(last, None), KeyCode::Enter)), what(&["codex"], "shop"));
        assert_eq!(started(press(&mut open(last, None), KeyCode::Char('1'))), what(&["claude"], "shop"), "digits go on working");
        assert_eq!(started(press(&mut open(last, Some((1, Dir::Right))), KeyCode::Enter)), what(&["claude"], here), "a split stays where it is");
        // The same one somewhere else.
        let mut d = open(last, None);
        press(&mut d, KeyCode::Tab);
        with(&mut d, KeyCode::Char('w'), KeyModifiers::CONTROL);
        "api".chars().for_each(|c| drop(press(&mut d, KeyCode::Char(c))));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["codex"], "api"));
        // A command line comes back as one, to be edited.
        let typed: &[(&[&str], &str)] = &[(&["npm", "run dev"], "shop")];
        let mut d = open(typed, None);
        press(&mut d, KeyCode::Char('!'));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "run dev!"], "shop"));
        // A digit still chooses at once, until something has been edited.
        assert_eq!(started(press(&mut open(typed, None), KeyCode::Char('2'))), what(&["codex"], "shop"));
        let mut d = open(typed, None);
        press(&mut d, KeyCode::End);
        press(&mut d, KeyCode::Char('2'));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "run dev2"], "shop"));
        let mut d = open(typed, None);
        d.paste(" x");
        press(&mut d, KeyCode::Char('2'));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "run dev", "x2"], "shop"));
        let mut d = open(typed, None);
        press(&mut d, KeyCode::Char('9'));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "run dev9"], "shop"), "there is no ninth");
        // Its folder is gone.
        let mut d = open(typed, None);
        assert!(find(&mut d, "shop").is_some());
        std::fs::remove_dir(root.join("shop")).unwrap();
        let mut d = Dialog::launch(&Config::default(), root.to_path_buf(), None, History::load(root));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "run dev"], here));
    }

    #[test]
    fn the_history_is_used_by_keys() {
        let t = tempfile::tempdir().unwrap();
        let all: &[(&[&str], &str)] = &[(&["claude"], "a"), (&["npm", "test"], "b"), (&[], "c"), (&["codex"], "d")];
        let mut d = Dialog::launch(&Config::default(), t.path().to_path_buf(), None, remembered(t.path(), all));
        let left = || History::load(t.path()).entries().iter().map(|e| e.dir.file_name().unwrap().to_string_lossy().into_owned()).collect::<String>();
        let open = |d: &mut Dialog| with(d, KeyCode::Char('r'), KeyModifiers::CONTROL);
        open(&mut d);
        press(&mut d, KeyCode::Down);
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Stay, "it can still be edited");
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["npm", "test"], "b"));
        // Back to the dialog, not out of it.
        open(&mut d);
        assert_eq!(press(&mut d, KeyCode::Esc), Outcome::Stay);
        assert_eq!(press(&mut d, KeyCode::Esc), Outcome::Close);
        open(&mut d);
        press(&mut d, KeyCode::Up);
        press(&mut d, KeyCode::Delete);
        assert_eq!(left(), "abc");
        press(&mut d, KeyCode::Up);
        press(&mut d, KeyCode::Backspace);
        assert_eq!(left(), "ac");
        // All of them only after a yes.
        for (answer, kept) in [(KeyCode::Char('n'), "ac"), (KeyCode::Enter, "ac"), (KeyCode::Char('y'), "")] {
            with(&mut d, KeyCode::Delete, KeyModifiers::SHIFT);
            assert_eq!(press(&mut d, answer), Outcome::Stay);
            assert_eq!(left(), kept, "{answer:?}");
        }
        assert!(find(&mut d, "ctrl+r").is_none(), "nothing to open");
        open(&mut d);
        assert_eq!(press(&mut d, KeyCode::Esc), Outcome::Close);
    }

    #[test]
    fn the_history_is_used_by_mouse() {
        let t = tempfile::tempdir().unwrap();
        let all: &[(&[&str], &str)] = &[(&["claude"], "first"), (&["npm", "test"], "second"), (&["make"], "third")];
        let mut d = Dialog::launch(&Config::default(), t.path().to_path_buf(), None, remembered(t.path(), all));
        let click = |d: &mut Dialog, text: &str| {
            let (x, y) = find(d, text).unwrap_or_else(|| panic!("no {text}"));
            assert_eq!(d.click(x, y), Outcome::Stay);
            (x, y)
        };
        click(&mut d, "▾");
        let (_, y) = find(&mut d, "npm test").unwrap();
        let right = (0..100).rev().find(|x| matches!(&d, Dialog::Launch(l) if l.zones[1].0.contains(*x, y))).unwrap();
        // Twice, as by a nervous finger: what moves up is not hit.
        d.click(right - 1, y);
        d.click(right - 1, y);
        assert_eq!(History::load(t.path()).entries().len(), 2);
        click(&mut d, "make");
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["make"], "third"));
    }

    #[test]
    fn the_wheel_reaches_what_does_not_fit() {
        let t = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..40).map(|i| format!("no{i}.")).collect();
        let argv: Vec<[&str; 1]> = names.iter().map(|n| [n.as_str()]).collect();
        let all: Vec<(&[&str], &str)> = argv.iter().map(|a| (&a[..], "a")).collect();
        let mut d = Dialog::launch(&Config::default(), t.path().into(), None, remembered(t.path(), &all));
        d.wheel(true);
        assert!(find(&mut d, "▾").is_some(), "only the history moves");
        with(&mut d, KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert!(find(&mut d, "no39.").is_none());
        (0..20).for_each(|_| d.wheel(true));
        let (x, y) = find(&mut d, "no39.").unwrap();
        (0..20).for_each(|_| d.wheel(false));
        assert!(find(&mut d, "no0.").is_some());
        (0..20).for_each(|_| d.wheel(true));
        find(&mut d, "no39.");
        d.click(x, y);
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["no39."], "a"));
    }

    fn zone(d: &mut Dialog, row: usize) -> Rect {
        d.draw(&mut Buffer::new(100, 30));
        let Dialog::Launch(l) = d else { panic!() };
        l.zones[row].0
    }

    #[test]
    fn the_folder_starts_what_was_chosen_last_however_it_is_reached() {
        let t = tempfile::tempdir().unwrap();
        let here = t.path().file_name().unwrap().to_str().unwrap();
        let mut d = launch(t.path());
        press(&mut d, KeyCode::Down);
        let dir = zone(&mut d, 5);
        d.click(dir.x, dir.y);
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["codex"], here), "by mouse");
        let mut d = Dialog::launch(&Config::default(), t.path().into(), None, remembered(t.path(), &[(&["codex"], "a")]));
        press(&mut d, KeyCode::Up);
        press(&mut d, KeyCode::Up);
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&["claude"], "a"), "by arrows");
        let mut d = launch(t.path());
        (0..5).for_each(|_| drop(press(&mut d, KeyCode::Down)));
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Stay, "past an empty command line");
    }

    #[test]
    fn a_click_does_not_hit_what_is_no_longer_there() {
        let t = tempfile::tempdir().unwrap();
        let all: &[(&[&str], &str)] = &[(&["a"], "a"), (&["b"], "b"), (&["c"], "c"), (&["d"], "d"), (&["e"], "e")];
        let mut d = Dialog::launch(&Config::default(), t.path().into(), None, remembered(t.path(), all));
        let (x, y) = find(&mut d, "▾").unwrap();
        d.click(x, y);
        d.click(x, y); // before the history is drawn
        assert_eq!(History::load(t.path()).entries().len(), 5);
        let row = zone(&mut d, 1);
        for back in [KeyCode::Esc, KeyCode::Enter] {
            press(&mut d, back);
            assert_eq!(d.click(row.x, row.y), Outcome::Stay, "{back:?}");
            with(&mut d, KeyCode::Char('r'), KeyModifiers::CONTROL);
            zone(&mut d, 1);
        }
    }

    #[test]
    fn a_shell_can_be_started_again_without_its_preset() {
        let t = tempfile::tempdir().unwrap();
        let config = Config::parse("[[agents]]\nname = \"Gemini\"\ncommand = [\"gemini\"]\n").unwrap();
        let mut d = Dialog::launch(&config, t.path().into(), None, remembered(t.path(), &[(&[], "a")]));
        assert_eq!(started(press(&mut d, KeyCode::Enter)), what(&[], "a"));
    }

    #[test]
    fn a_blank_in_front_keeps_it_out_of_the_history() {
        let dir = tempfile::tempdir().unwrap();
        for (typed, kept) in [("deploy --key 1", true), (" deploy --key 1", false), ("\u{3000}deploy --key 1", false)] {
            let mut d = launch(dir.path());
            (0..4).for_each(|_| drop(press(&mut d, KeyCode::Down)));
            assert!(d.launched().is_none());
            typed.chars().for_each(|c| drop(press(&mut d, KeyCode::Char(c))));
            let spec = spec(press(&mut d, KeyCode::Enter));
            assert_eq!(spec.argv, ["deploy", "--key", "1"]);
            assert_eq!(spec.private, !kept, "{typed:?}");
            assert_eq!(d.launched().is_some(), kept, "{typed:?}");
        }
    }

    #[test]
    fn a_long_path_keeps_its_end() {
        for (s, w, short) in [("/a/b", 4, "/a/b"), ("/long/shop", 6, "…/shop"), ("/仕事/店", 4, "…/店")] {
            assert_eq!(fit_end(s, w), short);
        }
    }

    #[test]
    fn a_joined_command_splits_into_the_same() {
        let argv: Vec<String> = ["", "plain", "two words", "it's", r#"say "hi" it's"#, r"C:\x y\z", r"back\slash", "日本 語"].map(String::from).to_vec();
        assert_eq!(split_command(&join_command(&argv)), Ok(argv));
    }

    fn spec(o: Outcome) -> SpawnSpec {
        match o {
            Outcome::Do(ClientMsg::Spawn(s)) => s,
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn dialog_spawns_selected_preset() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = launch(dir.path());
        press(&mut d, KeyCode::Down);
        let s = spec(press(&mut d, KeyCode::Enter));
        assert_eq!(s.argv, ["codex"]);
        assert_eq!(s.cwd.as_deref(), Some(dir.path()));
        assert!(!s.env.is_empty());
        assert_eq!(spec(press(&mut launch(dir.path()), KeyCode::Char('3'))).argv, Vec::<String>::new(), "digits choose at once");
    }

    #[test]
    fn dialog_rejects_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = launch(dir.path());
        press(&mut d, KeyCode::Tab);
        for c in "/nope".chars() {
            press(&mut d, KeyCode::Char(c));
        }
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Stay);
        let mut b = Buffer::new(80, 24);
        d.draw(&mut b);
        let s: String = (0..24).flat_map(|y| (0..80).map(move |x| (x, y))).map(|(x, y)| b.get(x, y).ch).collect();
        assert!(s.contains("no such directory"));
    }

    #[test]
    fn directory_is_completed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project-one")).unwrap();
        std::fs::write(dir.path().join("project-file"), "").unwrap();
        let mut d = launch(dir.path());
        press(&mut d, KeyCode::Tab);
        for c in "/pro".chars() {
            press(&mut d, KeyCode::Char(c));
        }
        press(&mut d, KeyCode::Tab);
        assert_eq!(spec(press(&mut d, KeyCode::Enter)).cwd.unwrap(), dir.path().join("project-one"));
    }

    #[test]
    fn a_custom_command_line_is_split_like_a_shell_would() {
        let words = |v: &[&str]| Ok(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(split_command(r#"aider --model "gpt 5" 'a b'"#), words(&["aider", "--model", "gpt 5", "a b"]));
        // On Windows the backslash separates directories instead.
        let path = if cfg!(windows) { words(&[r"C:\tools\x.exe", "y"]) } else { words(&["C:toolsx.exe", "y"]) };
        assert_eq!(split_command(r"C:\tools\x.exe y"), path);
        assert!(split_command("oops 'unfinished").is_err());
    }

    #[test]
    fn command_can_be_typed() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = launch(dir.path());
        for _ in 0..4 {
            press(&mut d, KeyCode::Down);
        }
        for c in "npm test".chars() {
            press(&mut d, KeyCode::Char(c));
        }
        assert_eq!(spec(press(&mut d, KeyCode::Enter)).argv, ["npm", "test"]);
    }

    #[test]
    fn confirm_needs_an_explicit_yes() {
        let mut d = Dialog::confirm("end alpha?", ClientMsg::Kill { pane: 1 });
        // Someone who was typing something else must not get as far as a "y" in it.
        for other in [KeyCode::Char('q'), KeyCode::Char('n'), KeyCode::Enter, KeyCode::Char(' ')] {
            assert_eq!(press(&mut d, other), Outcome::Close, "{other:?}");
        }
        assert_eq!(press(&mut d, KeyCode::Char('y')), Outcome::Do(ClientMsg::Kill { pane: 1 }));
    }

    #[test]
    fn rename_edits_the_old_name() {
        let mut d = Dialog::rename(4, "claude:日本");
        press(&mut d, KeyCode::Backspace);
        press(&mut d, KeyCode::Char('x'));
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Do(ClientMsg::Rename { pane: 4, name: "claude:日x".into() }));
        let mut d = Dialog::rename(4, "");
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Close, "an empty name changes nothing");
    }

    #[test]
    fn search_narrows_down() {
        let c = |pane, name: &str, about: &str| Candidate { pane, sign: '●', color: theme::CYAN, name: name.into(), about: about.into() };
        let mut d = Dialog::find(vec![c(1, "claude:api", "~/api ログインを直す"), c(2, "codex:web", "~/web tests"), c(3, "claude:web", "~/web ログインの見た目")]);
        for ch in "ログイン WEB".chars() {
            press(&mut d, KeyCode::Char(ch));
        }
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Open(3));
        press(&mut d, KeyCode::Char('x'));
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Stay, "nothing found");
        let mut d = Dialog::find(vec![c(1, "a", ""), c(2, "b", "")]);
        press(&mut d, KeyCode::Down);
        assert_eq!(press(&mut d, KeyCode::Enter), Outcome::Open(2));
    }

    #[test]
    fn clicks_choose_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut d = launch(dir.path());
        let mut b = Buffer::new(80, 24);
        d.draw(&mut b);
        let (x, y) = (0..24).flat_map(|y| (0..70).map(move |x| (x, y))).find(|&(x, y)| (0..5).map(|i| b.get(x + i, y).ch).collect::<String>() == "Codex").unwrap();
        assert_eq!(spec(d.click(x, y)).argv, ["codex"]);
        assert_eq!(launch(dir.path()).click(0, 0), Outcome::Close, "a click elsewhere dismisses");
    }

    #[test]
    fn help_fits_its_frame_in_every_language() {
        for (k, en, ja) in KEYS {
            assert!(width(&k.replace("{p}", "ctrl+b").replace("{n}", "ctrl+]")) <= 14, "{k}");
            for s in [en, ja] {
                let room = if k.is_empty() { 68 } else { 51 };
                assert!(width(&s.replace("{p}", "ctrl+space")) <= room, "{s} takes {}", width(s));
            }
        }
    }

    #[test]
    fn tiny_sizes_never_panic() {
        let dir = tempfile::tempdir().unwrap();
        for mut d in [launch(dir.path()), Dialog::Help { prefix: "ctrl+b".into(), next: "ctrl+]".into() }, Dialog::instruct(vec![1], "x".into()), Dialog::find(vec![Candidate { pane: 1, sign: '▲', color: theme::RED, name: "x".into(), about: "日本語".into() }]), Dialog::rename(1, "x"), Dialog::confirm("?", ClientMsg::List)] {
            for w in 0..20 {
                for h in 0..12 {
                    d.draw(&mut Buffer::new(w, h));
                    d.click(3, 3);
                }
            }
        }
    }
}
