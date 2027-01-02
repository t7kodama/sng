//! Questions the program asks: what to start, whether to end something, a new name.

use crate::lang::{say, tr};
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
    command: Field,
    dir: Field,
    split: Option<(PaneId, Dir)>,
    error: String,
    zones: Vec<(Rect, usize)>,
    frame: Rect,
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
    pub fn launch(config: &Config, cwd: PathBuf, split: Option<(PaneId, Dir)>) -> Dialog {
        let presets = config.agents.iter().map(|p| Preset { name: p.name.clone(), installed: p.command.first().is_none_or(|c| on_path(c)), argv: p.command.clone() });
        Dialog::Launch(Launcher {
            presets: presets.collect(),
            row: 0,
            command: Field::default(),
            dir: Field::new(&cwd.to_string_lossy()),
            split,
            error: String::new(),
            zones: Vec::new(),
            frame: Rect::default(),
        })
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
        if e.code == KeyCode::Esc || (e.code == KeyCode::Char('c') && e.modifiers.contains(KeyModifiers::CONTROL)) {
            return Outcome::Close;
        }
        match self {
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
            Dialog::Launch(l) => match l.field() {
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

    pub fn click(&mut self, x: u16, y: u16) -> Outcome {
        match self {
            Dialog::Launch(l) if l.frame.contains(x, y) => match l.zones.iter().find(|z| z.0.contains(x, y)).map(|z| z.1) {
                Some(row) => {
                    l.row = row;
                    if row < l.presets.len() {
                        l.start()
                    } else {
                        Outcome::Stay
                    }
                }
                None => Outcome::Stay,
            },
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
        match self.row.checked_sub(self.presets.len()) {
            Some(0) => Some(&mut self.command),
            Some(_) => Some(&mut self.dir),
            None => None,
        }
    }

    fn key(&mut self, e: &KeyEvent) -> Outcome {
        self.error.clear();
        let dir_row = self.rows() - 1;
        match e.code {
            KeyCode::Enter => return self.start(),
            KeyCode::Up => self.row = (self.row + self.rows() - 1) % self.rows(),
            KeyCode::Down => self.row = (self.row + 1) % self.rows(),
            KeyCode::BackTab => self.row = (self.row + self.rows() - 1) % self.rows(),
            KeyCode::Tab if self.row == dir_row => {
                if let Some(done) = complete_dir(&self.dir.value()) {
                    self.dir = Field::new(&done);
                }
            }
            KeyCode::Tab => self.row = dir_row,
            KeyCode::Char(c @ '1'..='9') if self.row < self.presets.len() => {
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

    fn start(&mut self) -> Outcome {
        let typed = split_command(&self.command.value());
        // From the directory field, start what was chosen above it.
        let argv = match (self.presets.get(self.row), typed) {
            (Some(p), _) => p.argv.clone(),
            (None, Err(e)) => {
                self.error = e;
                return Outcome::Stay;
            }
            (None, Ok(argv)) if !argv.is_empty() => argv,
            (None, Ok(_)) if self.row == self.presets.len() => {
                self.error = tr("type a command, or choose one above", "コマンドを入力するか、上から選んでください").into();
                return Outcome::Stay;
            }
            _ => self.presets.first().map(|p| p.argv.clone()).unwrap_or_default(),
        };
        let dir = expand(&self.dir.value());
        if !dir.is_dir() {
            self.error = format!("{}: {}", tr("no such directory", "フォルダがありません"), dir.display());
            return Outcome::Stay;
        }
        Outcome::Do(ClientMsg::Spawn(SpawnSpec { argv, cwd: Some(dir), name: None, split: self.split, env: crate::cli::environment() }))
    }

    fn draw(&mut self, b: &mut Buffer, plain: Style) -> Option<Cursor> {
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
        let row_style = |on: bool| if on { Style { fg: Color::Rgb(8, 12, 22), bg: rgb(theme::CYAN), attrs: attr::BOLD } } else { plain };
        let inside = |y: i32| y > r.y as i32 && y < (r.y + r.h) as i32 - 1;
        for (i, p) in self.presets.iter().enumerate() {
            let y = r.y as i32 + 2 + i as i32;
            if !inside(y) {
                break;
            }
            let note = if p.installed { "" } else { tr("  (not found on PATH)", "  （PATH にありません）") };
            let s = format!(" {}  {}{note}", i + 1, p.name);
            b.text(x, y, &" ".repeat(w), row_style(self.row == i));
            b.text(x, y, &fit(&s, w), row_style(self.row == i));
            self.zones.push((Rect { x: x as u16, y: y as u16, w: w as u16, h: 1 }, i));
        }
        for (i, label, field) in [(n, tr("command", "コマンド"), &self.command), (n + 1, tr("directory", "フォルダ"), &self.dir)] {
            let y = r.y as i32 + 3 + i as i32;
            if !inside(y) {
                break;
            }
            let on = self.row == i;
            b.text(x, y, &fit(label, w), Style { fg: rgb(if on { theme::CYAN } else { theme::SLATE }), ..plain });
            let cx = field.draw(b, x + 11, y, w.saturating_sub(11), FIELD);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crossterm::event::KeyModifiers;

    fn press(d: &mut Dialog, code: KeyCode) -> Outcome {
        d.key(&KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn launch(dir: &std::path::Path) -> Dialog {
        Dialog::launch(&Config::default(), dir.to_path_buf(), None)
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
        for _ in 0..3 {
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
