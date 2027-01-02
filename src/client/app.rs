//! The event loop: keys, mouse and server messages in, frames out.
//!
//! Frames are written by a thread of their own, one at a time. While the terminal is
//! still busy with a frame the next one is simply not made, so a slow terminal gets fewer
//! frames instead of a queue of old ones, and keys are never stuck behind drawing.
use super::conn::Conn;
use super::dialog::{Candidate, Dialog, Outcome};
use super::flow::{Flow, Key, Step};
use super::history::{Entry, History};
use super::keys::is_key;
use super::notify;
use super::termview::{Act, FlowBand, TermView};
use super::theme::{self, rgb};
use super::top::{cards, Hit, Top};
use super::top::calm::Why;
use super::transition::Transition;
use super::world::World;
use crate::lang::{s as plural, say, tr};
use crate::config::{Colors, Config, Fx};
use crate::gfx::buffer::{width, Buffer, Depth, Painter, Style};
use crate::layout::{Dir, Toward};
use crate::proto::*;
use anyhow::{bail, Result};
use crossterm::event::{self, Event as Input, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

enum Msg {
    Input(Input),
    /// So many characters follow that an input method has delivered at once.
    Commit(usize),
    /// The next key is one of several that came faster than anyone types, and maybe not the first.
    Burst { goes_on: bool },
    Server(ServerMsg),
    Gone,
    /// Someone asked the program to end.
    #[cfg(unix)]
    Quit,
    /// A frame has reached the terminal, after this long.
    Written(Duration),
}

/// Keys closer together than this are a paste. A key held down repeats every 33 ms at most.
const BURST: Duration = Duration::from_millis(20);
/// How long the prefix may wait before we show what could follow it.
const HINT: Duration = Duration::from_millis(700);
const TOAST: Duration = Duration::from_secs(5);
/// Silence that shows that the human has noticed that their terminal is gone.
const QUIET: Duration = Duration::from_millis(700);
/// How long to keep keys for an agent that takes its time to start.
const HOLD: Duration = Duration::from_secs(4);
/// Shortest time between two clipboard writes by applications.
const CLIPBOARD_REST: Duration = Duration::from_millis(250);

const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How long a number may wait for its second digit.
const SECOND_DIGIT: Duration = Duration::from_millis(450);
/// After a number was taken without a second digit, one may still be on its way.
const LATE_DIGIT: Duration = Duration::from_millis(1200);
/// The same after a number that cannot have a second digit: a slip of the finger.
const EXTRA_DIGIT: Duration = Duration::from_millis(300);
/// Who confirms a number with Enter, out of habit, does not mean the agent it opens.
const LATE_ENTER: Duration = Duration::from_millis(1000);
/// The next letter of a sentence follows within this time.
const DOUBT: Duration = Duration::from_millis(300);
/// A held key repeats faster than anyone presses.
const REPEAT: Duration = Duration::from_millis(100);
/// The name in the FLOW band glows this long after a switch.
const FLASH: Duration = Duration::from_millis(600);

/// Input that belongs to a pane that does not exist yet.
struct Held {
    since: Instant,
    pane: Option<PaneId>,
    inputs: Vec<Input>,
}

/// A number that has just opened an agent. The hands may not be done with it.
#[derive(Clone, Copy)]
struct Late {
    number: usize,
    /// Until when a digit belongs to it, if there is such a number.
    digits: Instant,
    /// Until when an Enter belongs to it.
    enter: Instant,
}

struct App {
    conn: Conn,
    /// Load of the machine, as the bits of an `f32`.
    load: Arc<AtomicU32>,
    config: Config,
    prefix: (KeyCode, KeyModifiers),
    next: (KeyCode, KeyModifiers),
    flow: Flow,
    /// A number that may still get a second digit.
    digits: Option<(usize, Instant)>,
    late: Option<Late>,
    /// A letter that is either a choice or the beginning of a sentence.
    doubt: Option<(Instant, PaneId, KeyEvent)>,
    /// The last time the key for the next one came.
    nexted: Option<Instant>,
    /// The frame that shows FLOW's last change is on its way to the terminal.
    arriving: bool,
    /// The button went down too early for the pane below; the rest of it goes nowhere.
    stray_click: bool,
    alerts: notify::Alerts,
    /// The last terminal frame, to slide out when FLOW goes on.
    shown: Buffer,
    cwd: PathBuf,
    size: (u16, u16),
    world: World,
    top: Top,
    /// The terminal on screen; `None` is the top screen.
    term: Option<TermView>,
    transition: Option<Transition>,
    /// The terminal's side of a transition; the last terminal while surfacing.
    other: Buffer,
    dialog: Option<Dialog>,
    prefixed: Option<Instant>,
    /// Whether the next key is part of a burst, and goes on with it, and whether the last letter
    /// went to the top screen: the rest of its burst is no answer to what it opened.
    burst: Option<bool>,
    commanded: bool,
    toast: Option<(String, theme::Rgb, Instant)>,
    window_focused: bool,
    /// Open the next pane that gets spawned.
    open_spawned: bool,
    /// What goes to the history once it has been spawned, in the order it was asked for.
    launched: VecDeque<Option<Entry>>,
    /// A tab we opened before the state that mentions it has arrived.
    awaited: Option<TabId>,
    /// The pane we asked the server to focus, until it says so too.
    focusing: Option<(PaneId, Instant)>,
    /// Set when the pane in use ends by itself. Whoever is still typing does not mean
    /// the thing that has taken its place, so keys are dropped until they pause.
    hush: Option<Instant>,
    /// A pane that ends because we asked for it.
    ending: Option<PaneId>,
    held: Option<Held>,
    /// The pane that was told that it has the focus.
    told: Option<PaneId>,
    clipboard_at: Instant,
    /// Extra bytes for the terminal: notifications, clipboard.
    extra: Vec<u8>,
    dirty: bool,
    quit: Option<String>,
}

pub fn run(config: Config) -> Result<()> {
    let (p, n) = (&config.prefix, &config.next);
    let prefix = super::keys::parse_key(p);
    let Some(prefix) = prefix else { bail!(say!("the prefix `{p}` in the configuration is not a key", "設定の prefix `{p}` はキーではありません")) };
    let next = super::keys::parse_key(n);
    let Some(next) = next else { bail!(say!("`next = {n:?}` in the configuration is not a key", "設定の `next = {n:?}` はキーではありません")) };
    let conn = Conn::open_or_start(&crate::paths::runtime())?;
    Conn::announce_language(&crate::paths::runtime());
    let mut server = conn.stream.try_clone()?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| crate::paths::home());

    let guard = TerminalGuard::enter()?;
    let (tx, rx) = channel();
    let frames = writer(tx.clone());
    {
        let tx = tx.clone();
        thread::spawn(move || {
            while let Ok(Some(m)) = read_msg::<ServerMsg>(&mut server) {
                if tx.send(Msg::Server(m)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Msg::Gone);
        });
    }
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let mut signals = signal_hook::iterator::Signals::new([SIGHUP, SIGINT, SIGTERM])?;
        let tx = tx.clone();
        thread::spawn(move || signals.forever().try_for_each(|_| tx.send(Msg::Quit)));
    }
    thread::spawn(move || read_input(tx));

    let size = crossterm::terminal::size()?;
    let mut app = App {
        top: Top::new(config.fx),
        load: super::machine::watch(),
        conn,
        config,
        prefix,
        next,
        flow: Flow::default(),
        digits: None,
        late: None,
        nexted: None,
        doubt: None,
        arriving: false,
        stray_click: false,
        alerts: notify::Alerts::default(),
        shown: Buffer::new(0, 0),
        cwd,
        size,
        world: World::default(),
        term: None,
        transition: None,
        other: Buffer::new(0, 0),
        dialog: None,
        prefixed: None,
        burst: None,
        commanded: false,
        toast: None,
        window_focused: true,
        open_spawned: false,
        launched: VecDeque::new(),
        awaited: None,
        focusing: None,
        hush: None,
        ending: None,
        held: None,
        told: None,
        clipboard_at: Instant::now() - CLIPBOARD_REST,
        extra: Vec::new(),
        dirty: true,
        quit: None,
    };
    app.top.auto_calm = app.config.auto_calm;
    app.top.herdr = crate::herdr::has_sessions();
    app.conn.send(&ClientMsg::Attach)?;
    app.tell_view()?;
    if app.config.intro {
        app.top.begin();
    }
    app.run(rx, frames)?;
    drop(guard);
    match app.quit {
        Some(m) if !m.is_empty() => bail!(m),
        _ => Ok(()),
    }
}

/// The thread that owns the terminal's output. It reports each frame it has written; the
/// loop hands it one at a time.
fn writer(done: Sender<Msg>) -> SyncSender<Vec<u8>> {
    let (tx, rx) = sync_channel::<Vec<u8>>(1);
    thread::spawn(move || {
        for frame in rx {
            let start = Instant::now();
            // Not longer than for one frame: whoever restores the terminal needs it too.
            let mut out = std::io::stdout().lock();
            if RESTORED.load(Ordering::SeqCst) || super::console::write(&mut out, &frame).is_err() {
                break;
            }
            if done.send(Msg::Written(start.elapsed())).is_err() {
                break;
            }
        }
        // Without an output there is no point in going on.
        let _ = done.send(Msg::Gone);
    });
    tx
}

fn read_input(tx: Sender<Msg>) {
    let zero = Duration::ZERO;
    let mut typed: Option<Instant> = None;
    while let Ok(first) = event::read() {
        let now = Instant::now();
        let mut batch = vec![first];
        // On Windows a paste comes as keys, with small gaps; get all of it.
        let gap = |n: usize| if cfg!(windows) && n > 8 { Duration::from_millis(25) } else { zero };
        while batch.len() < 65_536 && matches!(event::poll(gap(batch.len())), Ok(true)) {
            match event::read() {
                Ok(e) => batch.push(e),
                Err(_) => break,
            }
        }
        let batch = if cfg!(windows) { gather_paste(batch.into_iter().map(altgr).collect()) } else { batch };
        // Input methods hand over a whole text at once, long after it was begun.
        let composed = |e: &Input| matches!(e, Input::Key(k) if k.kind != KeyEventKind::Release && matches!(k.code, KeyCode::Char(c) if !c.is_ascii()));
        let chars = batch.iter().filter(|e| composed(e)).count();
        if chars > 0 && tx.send(Msg::Commit(chars)).is_err() {
            return;
        }
        // Elsewhere a paste says what it is.
        let typing = if cfg!(windows) { letters(&batch) } else { 0 };
        let mut goes_on = typed.is_some_and(|t| now.duration_since(t) < BURST);
        let burst = typing > 1 || (typing == 1 && goes_on);
        if typing > 0 {
            typed = Some(Instant::now());
        }
        for e in batch {
            if burst && letters(std::slice::from_ref(&e)) > 0 {
                if tx.send(Msg::Burst { goes_on }).is_err() {
                    return;
                }
                goes_on = true;
            }
            if tx.send(Msg::Input(e)).is_err() {
                return;
            }
        }
    }
    let _ = tx.send(Msg::Gone);
}

fn altgr(i: Input) -> Input {
    match i {
        Input::Key(k) => Input::Key(super::keys::resolve_altgr(k)),
        i => i,
    }
}

/// The character a key stands for in a text.
fn letter(e: &Input) -> Option<char> {
    match e {
        Input::Key(k) if k.modifiers.difference(KeyModifiers::SHIFT).is_empty() => match k.code {
            KeyCode::Char(c) => Some(c),
            KeyCode::Enter => Some('\n'),
            KeyCode::Tab => Some('\t'),
            _ => None,
        },
        _ => None,
    }
}

/// How many letters were typed; a paste is never just one.
fn letters(batch: &[Input]) -> usize {
    batch.iter().map(|e| if matches!(e, Input::Paste(_)) { 2 } else { (pressed(e) && letter(e).is_some()) as usize }).sum()
}

fn pressed(e: &Input) -> bool {
    !matches!(e, Input::Key(k) if k.kind == KeyEventKind::Release)
}

/// The Windows console delivers a paste as a burst of key presses. Typed one by one, the
/// line breaks in it would each submit a prompt, so turn such a burst back into a paste.
fn gather_paste(batch: Vec<Input>) -> Vec<Input> {
    // Control characters in it arrive as other keys: a line feed as Ctrl+J, an escape as Esc, or
    // as Alt with what follows, or as an arrow. None of them, nor a move of the mouse, may turn
    // the lines around it into prompts.
    let text = |e: &Input| match e {
        Input::Key(k) if k.code == KeyCode::Char('j') && k.modifiers == KeyModifiers::CONTROL => Some('\n'),
        Input::Key(k) => letter(&Input::Key(KeyEvent::new(k.code, k.modifiers.difference(KeyModifiers::ALT)))),
        _ => None,
    };
    let s: String = batch.iter().filter(|e| pressed(e)).filter_map(text).collect();
    if s.chars().count() < 6 || !s.trim_end().contains('\n') {
        return batch;
    }
    let others = batch.into_iter().filter(|e| !matches!(e, Input::Key(_)));
    std::iter::once(Input::Paste(s)).chain(others).collect()
}

/// Set once the terminal is back in its old state; nothing may be painted after that.
static RESTORED: AtomicBool = AtomicBool::new(false);

/// Puts the user's terminal into our state, and back again however we leave.
struct TerminalGuard {
    keyboard: bool,
}

impl TerminalGuard {
    fn enter() -> Result<TerminalGuard> {
        use crossterm::{event::*, execute, terminal::*};
        enable_raw_mode()?;
        let mut out = std::io::stdout();
        let keyboard = !cfg!(windows) && supports_keyboard_enhancement().unwrap_or(false);
        if !super::console::enter() {
            execute!(out, EnterAlternateScreen)?;
        }
        out.write_all(b"\x1b[22;2t")?; // remember the title
        execute!(out, EnableMouseCapture, EnableBracketedPaste, EnableFocusChange, SetTitle("sng"))?;
        if keyboard {
            execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        }
        let old = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            leave(keyboard);
            old(info);
        }));
        Ok(TerminalGuard { keyboard })
    }
}

fn leave(keyboard: bool) {
    use crossterm::{cursor::*, event::*, execute, terminal::*};
    let mut out = std::io::stdout().lock();
    if RESTORED.swap(true, Ordering::SeqCst) {
        return;
    }
    if keyboard {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableFocusChange, DisableBracketedPaste, DisableMouseCapture, SetCursorStyle::DefaultUserShape, Show);
    let _ = out.write_all(b"\x1b[23;2t").and_then(|_| out.flush());
    if !super::console::leave() {
        let _ = execute!(out, LeaveAlternateScreen);
    }
    let _ = disable_raw_mode();
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        leave(self.keyboard);
    }
}

/// Whether the terminal shows 24-bit color. Nearly all do and say so; Windows consoles
/// that run us at all do but keep quiet.
fn depth(config: &Config) -> Depth {
    match config.colors {
        Colors::True => return Depth::True,
        Colors::Palette => return Depth::Palette,
        Colors::Auto => {}
    }
    let var = |k| std::env::var(k).unwrap_or_default();
    let declared = matches!(var("COLORTERM").as_str(), "truecolor" | "24bit");
    if declared || cfg!(windows) || var("TERM").contains("direct") {
        Depth::True
    } else {
        Depth::Palette
    }
}

/// Replaces the terminal's own default colors by ours, the ones agents are told about.
fn darken(b: &mut Buffer) {
    for y in 0..b.h {
        for c in b.row_mut(y) {
            if c.fg == Color::Default {
                c.fg = Color::Rgb(220, 220, 228);
            }
            if c.bg == Color::Default {
                c.bg = Color::Rgb(12, 12, 16);
            }
        }
    }
}

/// Windows rounds a wait up to its clock tick of 15.6 ms: 30 frames a second become 21. So
/// ask for a finer clock, but only while something is due soon, because it costs power.
fn receive<T>(rx: &Receiver<T>, timeout: Duration) -> Result<T, RecvTimeoutError> {
    #[cfg(windows)]
    if !timeout.is_zero() && timeout < Duration::from_millis(40) {
        use windows_sys::Win32::Media::{timeBeginPeriod, timeEndPeriod};
        unsafe { timeBeginPeriod(1) };
        let m = rx.recv_timeout(timeout);
        unsafe { timeEndPeriod(1) };
        return m;
    }
    rx.recv_timeout(timeout)
}

impl App {
    fn run(&mut self, rx: Receiver<Msg>, frames: SyncSender<Vec<u8>>) -> Result<()> {
        let mut painter = Painter::new(depth(&self.config));
        let mut frame = Buffer::new(self.size.0, self.size.1);
        let mut writing = false;
        let mut slow = 0.0f32;
        let mut last = Instant::now();
        let mut due = last;
        let mut drawn = last;
        while self.quit.is_none() {
            let now = Instant::now();
            let timeout = if self.animated() || self.dirty { due.saturating_duration_since(now) } else { Duration::from_millis(250) };
            let timeout = if self.flow.on() || self.digits.is_some() { timeout.min(Duration::from_millis(40)) } else { timeout };
            // While a frame is being written there is nothing to hurry for but messages.
            let timeout = if writing { timeout.max(Duration::from_millis(5)) } else { timeout };
            match receive(&rx, timeout) {
                Ok(m) => {
                    let mut next = Some(m);
                    while let Some(m) = next {
                        if let Msg::Written(took) = m {
                            writing = false;
                            slow += (took.as_secs_f32() - slow) * 0.2;
                            if std::mem::take(&mut self.arriving) {
                                self.flow.painted(Instant::now());
                            }
                        } else {
                            self.handle(m)?;
                        }
                        next = rx.try_recv().ok();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let now = Instant::now();
            let dt = now.duration_since(last).as_secs_f32();
            last = now;
            self.world.tick(dt);
            self.attend(now)?;
            if self.toast.as_ref().is_some_and(|t| t.2.elapsed() > TOAST) {
                self.toast = None;
                self.dirty = true;
            }
            if self.prefixed.is_some_and(|t| t.elapsed() > HINT) {
                self.dirty = true;
            }
            if self.held.as_ref().is_some_and(|h| h.since.elapsed() > HOLD) {
                self.held = None;
            }
            if self.term.is_none() || self.transition.is_some() {
                let before = self.top.paused();
                self.top.cpu = f32::from_bits(self.load.load(Ordering::Relaxed));
                self.top.update(dt.min(0.25), &self.world, self.size);
                self.dirty |= self.top.paused() != before;
            }
            // Our own buffer does not always tell when the window has shrunk.
            let own = if writing { None } else { super::console::size() };
            if let Some((w, h)) = own.filter(|s| *s != self.size) {
                self.handle(Msg::Input(Input::Resize(w, h)))?;
            }
            if writing || now < due || !(self.dirty || self.animated()) {
                continue;
            }
            if (frame.w, frame.h) != self.size {
                frame = Buffer::new(self.size.0, self.size.1);
            }
            // In the middle of a transition the new screen cannot be read yet.
            let settled = self.transition.is_none();
            let cursor = self.draw(&mut frame);
            #[cfg(debug_assertions)] // for the test of what a crash leaves behind
            if std::env::var_os("SNG_TEST_PANIC").is_some() {
                panic!("injected");
            }
            // On a terminal that struggles, ignore ever larger color changes.
            let tolerance = if (self.term.is_some() || !self.top.alive()) && self.transition.is_none() { 0 } else { 2 + (slow * 400.0).min(14.0) as u8 };
            if self.flow.on() && self.term.is_some() && self.transition.is_none() {
                self.shown.clone_from(&frame);
            }
            if own.is_some() {
                painter.invalidate();
            }
            let mut bytes = painter.present(&frame, cursor, tolerance);
            bytes.append(&mut self.extra);
            self.dirty = false;
            if let Some(t) = &mut self.transition {
                t.advance(now.duration_since(drawn).as_secs_f32().min(0.05));
                if t.done() {
                    self.transition = None;
                }
                self.dirty = true;
            }
            drawn = now;
            due = now + if self.term.is_some() || self.transition.is_some() { Duration::from_millis(8) } else { Duration::from_secs_f32(1.0 / self.config.frame_rate(self.top.show())) };
            if !bytes.is_empty() {
                self.arriving = settled && self.flow.unseen();
                writing = frames.send(bytes).is_ok();
            } else if settled {
                self.flow.painted(now);
            }
        }
        Ok(())
    }

    /// Everything that happens because time has passed.
    fn attend(&mut self, now: Instant) -> Result<()> {
        if let Some((n, _)) = self.digits.filter(|d| now.duration_since(d.1) > SECOND_DIGIT) {
            self.digits = None;
            self.open_index(n)?;
            self.late = Some(Late { number: n, digits: now + LATE_DIGIT, enter: now + LATE_DIGIT });
        }
        if self.doubt.is_some_and(|d| now.duration_since(d.0) >= DOUBT) {
            self.settle_doubt()?;
        }
        let asked = self.doubt.is_some() || self.dialog.is_some() || self.prefixed.is_some() || self.held.is_some() || self.digits.is_some();
        let engaged = self.awaited.is_some() || self.transition.is_some() || self.term.as_ref().is_some_and(|t| t.engaged(&self.world));
        let step = self.flow.tick(now, &self.world, asked || engaged);
        if step != Step::Stay {
            self.flow.painting();
            self.dirty = true;
        }
        self.follow(step)?;
        self.dirty |= self.flow.switched().is_some_and(|t| now.duration_since(t) < FLASH) && self.term.is_some();
        let queue = self.flow.queue(&self.world);
        if queue.is_empty() {
            self.alerts.clear();
        } else if self.alerts.due(now) {
            let n = queue.len();
            let message = match (&queue[..], self.world.pane(queue[0]).map(|p| &p.name)) {
                ([_], Some(name)) => say!("{name} needs you", "{name} が返事を待っています"),
                _ => say!("{n} agents are waiting for you", "{n} 体が返事を待っています"),
            };
            self.extra.extend(notify::alert(self.config.notify, &message));
            self.dirty = true;
        }
        let world = &self.world;
        self.top.ops.marks.retain(|m| world.pane(*m).is_some_and(|p| p.kind != Kind::Other && p.exit_code.is_none()));
        (self.top.ops.queue, self.top.ops.flow, self.top.ops.digits) = (queue, self.flow.on(), self.digits.map(|d| d.0));
        Ok(())
    }

    fn animated(&self) -> bool {
        self.term.is_none() && self.top.alive()
    }

    /// What keeps FLOW from going on, if the human might wonder.
    fn flow_note(&self) -> Option<(&'static str, theme::Rgb)> {
        let current = self.flow.current()?;
        if self.flow.drafting(&self.world) {
            return Some((tr("✎ not sent yet", "✎ 未送信の文があります"), theme::AMBER));
        }
        if self.term.as_ref().is_some_and(|t| t.scrolled(&self.world)) {
            return Some((tr("scrolled back — FLOW stays", "さかのぼって表示中 — FLOW は待機"), theme::AMBER));
        }
        if self.top.ops.queue.iter().all(|q| *q == current) {
            return Some((tr("nobody else is waiting", "ほかに待ちはありません"), theme::SLATE));
        }
        let elsewhere = self.flow.upcoming(&self.world, false).is_none();
        elsewhere.then_some((tr("the others are on screen in another window", "ほかの待ちは別のウィンドウに表示中"), theme::SLATE))
    }

    fn draw(&mut self, b: &mut Buffer) -> Option<Cursor> {
        let note = self.flow_note();
        if let Some(t) = &mut self.term {
            t.flow = self.flow.on().then(|| FlowBand {
                queue: self.top.ops.queue.clone(),
                flash: self.flow.switched().map_or(0.0, |t| 1.0 - t.elapsed().as_secs_f32() / FLASH.as_secs_f32()).max(0.0),
                next_key: self.config.next.clone(),
                note,
            });
        }
        if let Some(mut t) = self.transition.take() {
            if t.is_slide() {
                let cursor = self.term.as_mut().and_then(|v| v.draw(&self.world, b));
                if self.config.force_dark {
                    darken(b);
                }
                t.draw_slide(&self.other, b);
                self.transition = Some(t);
                return cursor;
            }
            if let Some(term) = &mut self.term {
                if (self.other.w, self.other.h) != (b.w, b.h) {
                    self.other = Buffer::new(b.w, b.h);
                }
                term.draw(&self.world, &mut self.other);
                if self.config.force_dark {
                    darken(&mut self.other);
                }
            }
            self.top.draw(&self.world, b);
            t.draw(&self.other, b);
            self.transition = Some(t);
            return None;
        }
        let mut cursor = match &mut self.term {
            Some(t) => {
                let c = t.draw(&self.world, b);
                if self.config.force_dark {
                    darken(b);
                }
                if self.prefixed.is_some() {
                    let s = format!(" {}… ? ", self.config.prefix);
                    b.text(b.w as i32 - width(&s) as i32, 0, &s, Style { fg: Color::Rgb(0, 0, 0), bg: rgb(theme::AMBER), attrs: attr::BOLD });
                }
                c
            }
            None => {
                self.top.draw(&self.world, b);
                None
            }
        };
        if let Some((s, color, _)) = &self.toast {
            let s = crate::gfx::buffer::fit(&format!(" {s} "), b.w as usize);
            let (x, y) = ((b.w as i32 - width(&s) as i32) / 2, b.h as i32 - 2);
            b.text(x, y, &s, Style { fg: Color::Rgb(8, 10, 18), bg: rgb(*color), attrs: attr::BOLD });
        }
        if let Some(d) = &mut self.dialog {
            cursor = d.draw(b);
        } else if self.prefixed.is_some_and(|t| t.elapsed() > HINT) {
            self.help().draw(b);
        }
        cursor
    }

    fn toast(&mut self, text: impl Into<String>, color: theme::Rgb) {
        self.toast = Some((text.into(), color, Instant::now()));
        self.dirty = true;
    }

    fn copied(&mut self, text: &str) {
        let n = text.chars().count();
        let s = plural(n);
        self.toast(say!("copied {n} character{s}", "{n} 文字をコピーしました"), theme::GREEN);
    }

    // ------------------------------------------------------------ messages

    fn handle(&mut self, m: Msg) -> Result<()> {
        match m {
            #[cfg(unix)]
            Msg::Quit => self.quit = Some(String::new()),
            Msg::Gone => self.quit = Some(tr("lost the server", "サーバーとの接続が切れました").into()),
            Msg::Server(m) => self.server(m)?,
            Msg::Input(i) => self.input(i)?,
            Msg::Burst { goes_on } => self.burst = Some(goes_on),
            Msg::Commit(n) => {
                if self.dialog.is_none() && self.held.is_none() && (self.prefixed.is_none() || n > 1) && !self.flow.commit(Instant::now(), n, &self.world) {
                    self.ignored();
                }
            }
            Msg::Written(_) => {}
        }
        self.release_held()?;
        self.report_focus()
    }

    /// Hands kept input to the pane it was meant for, once that is on screen.
    fn release_held(&mut self) -> Result<()> {
        let ready = self.held.as_ref().and_then(|h| h.pane).is_some_and(|p| self.term.is_some() && self.current() == Some(p) && self.world.screens.contains_key(&p));
        if ready {
            for i in self.held.take().map(|h| h.inputs).unwrap_or_default() {
                self.input(i)?;
            }
        }
        Ok(())
    }

    /// Tells applications that care whether they are being looked at.
    fn report_focus(&mut self) -> Result<()> {
        let cares = |p: &PaneId| self.world.screens.get(p).is_some_and(|s| s.modes & mode::FOCUS != 0);
        let now = self.term.as_ref().filter(|_| self.window_focused).and_then(|t| t.focus(&self.world)).filter(cares);
        if now == self.told {
            return Ok(());
        }
        let before = std::mem::replace(&mut self.told, now).filter(|p| self.world.screens.get(p).is_some_and(|s| s.modes & mode::FOCUS != 0));
        for (pane, data) in [(before, b"\x1b[O"), (now, b"\x1b[I")] {
            if let Some(pane) = pane {
                self.conn.send(&ClientMsg::Report { pane, data: data.to_vec() })?;
            }
        }
        Ok(())
    }

    /// The pane that gets the keys, while its application runs.
    fn in_use(&self) -> Option<PaneId> {
        let pane = self.term.as_ref()?.focus(&self.world)?;
        self.world.pane(pane).filter(|p| p.exit_code.is_none()).map(|p| p.id)
    }

    /// Sends a request. A change of focus takes effect here at once: the next key must not
    /// go to the old pane while the news travels to the server and back.
    fn send(&mut self, m: ClientMsg) -> Result<()> {
        if let ClientMsg::Focus { pane } = m {
            self.focusing = Some((pane, Instant::now()));
            self.keep_focus();
            self.dirty = true;
        }
        self.conn.send(&m)
    }

    fn keep_focus(&mut self) {
        let Some((pane, since)) = self.focusing else { return };
        let tab = self.world.state.tabs.iter_mut().find(|t| t.root.contains(pane));
        match tab {
            Some(t) if t.focus != pane && since.elapsed() < Duration::from_secs(1) => t.focus = pane,
            // Confirmed, or the server decided otherwise.
            Some(_) => self.focusing = None,
            None => {}
        }
    }

    fn server(&mut self, m: ServerMsg) -> Result<()> {
        let used = self.in_use();
        self.world.apply(&m);
        if matches!(m, ServerMsg::State(_)) {
            self.keep_focus();
            let ended = used.filter(|u| self.world.pane(*u).is_none_or(|p| p.exit_code.is_some()));
            if ended.is_some() && ended != self.ending {
                self.hush = Some(Instant::now());
            }
        }
        match m {
            ServerMsg::Bye => self.quit = Some(String::new()),
            ServerMsg::Error(e) => {
                self.held = None;
                // shortcut: taken for the answer to the oldest start. If it is about something else,
                // the history may miss an entry, or get that of a later start which then fails;
                // number the requests if that matters.
                self.launched.pop_front();
                self.toast(e, theme::RED);
            }
            ServerMsg::Spawned { pane, tab } => {
                if let Some(h) = &mut self.held {
                    h.pane = Some(pane);
                }
                if let Some(Err(e)) = self.launched.pop_front().flatten().map(|e| History::load(&crate::paths::runtime()).add(e)) {
                    self.toast(say!("not added to the history: {e}", "起動履歴に保存できませんでした: {e}"), theme::AMBER);
                }
                if std::mem::take(&mut self.open_spawned) {
                    self.awaited = Some(tab);
                    self.flow.moved_to(pane, Instant::now());
                    self.open_tab(tab, pane)?;
                } else {
                    self.send(ClientMsg::Focus { pane })?;
                }
            }
            ServerMsg::State(_) => {
                self.dirty = true;
                if let Some(t) = &self.term {
                    if self.world.tab(t.tab).is_some() {
                        self.awaited = None;
                    } else if self.awaited != Some(t.tab) && !self.flow.on() {
                        self.close_term()?;
                    } // else FLOW knows where to go from here
                }
            }
            ServerMsg::Screen(u) => {
                let shown = match &self.term {
                    Some(t) => self.world.tab(t.tab).is_some_and(|t| t.root.contains(u.pane)),
                    None => true,
                };
                self.dirty |= shown;
            }
            ServerMsg::Event { pane, event } => {
                self.announce(pane, &event);
                self.top.event(pane, &event, &self.world);
                self.dirty |= self.term.is_none();
            }
            ServerMsg::Prompted { sent, held, left } => {
                // Who has not got it keeps the mark, for another try.
                self.top.ops.marks = left.iter().copied().filter(|p| self.world.pane(*p).is_some()).collect();
                let names = |v: &[PaneId]| v.iter().filter_map(|p| Some(self.world.pane(*p)?.name.clone())).collect::<Vec<_>>().join(", ");
                let (n, s, left_out, typed) = (sent.len(), plural(sent.len()), names(&left), names(&held));
                let mut text = say!("sent to {n} agent{s}", "{n} 体に送りました");
                if !left.is_empty() {
                    text += &say!(" — not to {left_out}, who is asking something", " — 質問中の {left_out} には送っていません");
                }
                if !held.is_empty() {
                    // Another try would paste it twice.
                    text += &say!(" — in {typed} it is typed but not sent: a question came up", " — {typed} は入力済み・未送信（直後に質問が出たため）");
                }
                self.toast(text, if left.is_empty() && held.is_empty() { theme::GREEN } else { theme::AMBER });
            }
            ServerMsg::Beat(_) => self.dirty |= self.term.is_none(),
            _ => {}
        }
        Ok(())
    }

    /// Calls the human, unless they are looking at the pane already.
    fn announce(&mut self, pane: PaneId, event: &Event) {
        if let Event::Clipboard(text) = event {
            // Only what the human is working in, at a human pace, and never in silence.
            // The terminal's own rules for this apply as well.
            if self.config.clipboard && self.window_focused && self.in_use() == Some(pane) && self.clipboard_at.elapsed() > CLIPBOARD_REST {
                self.clipboard_at = Instant::now();
                self.extra.extend(notify::osc52(text));
                self.copied(text);
            }
            return;
        }
        let looking = self.window_focused && self.term.as_ref().is_some_and(|t| self.world.tab(t.tab).is_some_and(|t| t.root.contains(pane)));
        let name = self.world.pane(pane).map_or(tr("an agent", "エージェント"), |p| &p.name).to_string();
        let name = &*name;
        let message = match event {
            Event::Exited { code } if *code != 0 && !looking && self.window_focused => {
                // Not in line, and not on every screen, but nothing to miss either.
                return self.toast(say!("{name} has failed", "{name} が異常終了しました"), theme::RED);
            }
            Event::Blocked => say!("{name} needs you", "{name} が返事を待っています"),
            Event::Done if !self.window_focused => say!("{name} is done", "{name} が完了しました"),
            Event::Exited { code } if *code != 0 && !self.window_focused => say!("{name} has failed", "{name} が異常終了しました"),
            _ => return,
        };
        if looking {
            return;
        }
        if self.flow.on() && self.window_focused {
            // Whoever calls is shown soon enough, unless the human leaves before that.
            self.alerts.miss();
        } else if self.alerts.call(Instant::now()) {
            self.extra.extend(notify::alert(self.config.notify, &message));
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------ navigation

    fn tell_view(&mut self) -> Result<()> {
        let area = TermView::area(self.size);
        let tab = self.term.as_ref().map(|t| t.tab);
        let away = !self.window_focused;
        self.conn.send(&ClientMsg::View { tab, cols: area.w, rows: area.h, peek: self.flow.on() || away, away })
    }

    fn open(&mut self, pane: PaneId) -> Result<()> {
        self.flow.moved_to(pane, Instant::now());
        self.show(pane)
    }

    fn show(&mut self, pane: PaneId) -> Result<()> {
        match self.world.pane(pane).map(|p| p.tab) {
            Some(tab) => self.open_tab(tab, pane),
            None => Ok(()),
        }
    }

    fn open_tab(&mut self, tab: TabId, pane: PaneId) -> Result<()> {
        self.top.select(pane);
        // Switching between terminals is not a dive.
        if self.term.is_none() {
            self.transition = self.top.card(pane).filter(|_| self.top.alive()).map(Transition::dive);
        } else if self.flow.on() && self.top.alive() {
            self.other = std::mem::replace(&mut self.shown, Buffer::new(0, 0));
            self.transition = Some(Transition::slide());
        }
        self.term = Some(TermView::new(tab));
        self.dirty = true;
        self.send(ClientMsg::Focus { pane })?;
        self.tell_view()
    }

    /// To the top screen, by the human's own wish; that also ends FLOW.
    fn close_term(&mut self) -> Result<()> {
        self.flow.stop();
        self.leave_term()
    }

    fn leave_term(&mut self) -> Result<()> {
        if let (Some(mut term), true) = (self.term.take(), self.top.alive()) {
            self.top.update(0.0, &self.world, self.size);
            self.other = Buffer::new(self.size.0, self.size.1);
            term.draw(&self.world, &mut self.other);
            let card = term.focus(&self.world).and_then(|p| self.top.card(p));
            self.transition = card.map(Transition::surface);
        }
        self.dirty = true;
        self.tell_view()
    }

    /// The pane that keys and commands mean.
    fn current(&self) -> Option<PaneId> {
        match &self.term {
            Some(t) => t.focus(&self.world),
            None => self.top.selected(&self.world),
        }
    }

    fn step(&mut self, by: i32) -> Result<()> {
        let order = self.world.order();
        let Some(at) = self.current().and_then(|c| order.iter().position(|&x| x == c)) else { return Ok(()) };
        self.open(order[(at as i32 + by).rem_euclid(order.len() as i32) as usize])
    }

    /// Another digit of an agent's number. Opens at once if no second digit could follow.
    fn digit(&mut self, c: char, before: usize) -> Result<()> {
        let n = before * 10 + c as usize - '0' as usize;
        let last = self.world.order().len();
        self.digits = None;
        self.dirty = true;
        if n == 0 || n > last {
            self.toast(say!("there is no number {n}", "{n} 番はいません"), theme::AMBER);
            return Ok(());
        }
        if n * 10 > last {
            let now = Instant::now();
            self.late = Some(Late { number: n, digits: now + EXTRA_DIGIT, enter: now + LATE_ENTER });
            return self.open_index(n);
        }
        self.digits = Some((n, Instant::now()));
        Ok(())
    }

    fn open_index(&mut self, n: usize) -> Result<()> {
        match self.world.order().get(n.wrapping_sub(1)).copied() {
            Some(p) => self.open(p),
            None => Ok(()),
        }
    }

    // ------------------------------------------------------------ FLOW

    /// Does what FLOW has decided.
    fn follow(&mut self, step: Step) -> Result<()> {
        match step {
            Step::Stay => Ok(()),
            Step::Open(p) => {
                self.alerts.settle();
                self.show(p)
            }
            Step::Rest if self.term.is_some() => self.leave_term(),
            Step::Rest => Ok(()),
        }
    }

    fn toggle_flow(&mut self) -> Result<()> {
        self.dirty = true;
        if self.flow.on() {
            self.flow.stop();
            return self.tell_view();
        }
        match self.term.as_ref().and(self.current()) {
            Some(p) => {
                self.flow.start_with(p);
                self.tell_view()
            }
            None => {
                let step = self.flow.start(Instant::now(), &self.world);
                self.follow(step)
            }
        }
    }

    /// Never swallow input without a word.
    fn ignored(&mut self) {
        self.toast(tr("that was meant for the last screen — ignored", "切り替え前の操作とみなして無視しました"), theme::AMBER);
    }

    /// Nothing followed: the letter was a choice.
    fn settle_doubt(&mut self) -> Result<()> {
        match self.doubt.take() {
            // Unless that pane is gone.
            Some((_, pane, k)) if self.current() == Some(pane) && self.flow.key(Instant::now(), Key::of(&k), &self.world) => self.key(k),
            _ => Ok(()),
        }
    }

    fn flow_next(&mut self) -> Result<()> {
        if self.flow.early(Instant::now()) {
            self.ignored();
            return Ok(());
        }
        let (step, settled) = self.flow.next(Instant::now(), &self.world);
        if let Some(pane) = settled {
            self.send(ClientMsg::Seen { pane })?;
        }
        self.follow(step)
    }

    fn find(&mut self) {
        let mut order = self.flow.queue(&self.world);
        order.extend(self.world.order());
        let mut seen = std::collections::HashSet::new();
        let rows = order.into_iter().filter(|p| seen.insert(*p)).filter_map(|id| {
            let p = self.world.pane(id)?;
            let place = crate::paths::short(Path::new(&p.cwd));
            let gist = cards::gist(p, self.world.screens.get(&id));
            let about: Vec<&str> = [p.topic.as_str(), &gist, &place].into_iter().filter(|s| !s.is_empty()).collect();
            Some(Candidate { pane: id, sign: theme::status_sign(p.status), color: theme::status_color(p.status), name: p.name.clone(), about: about.join("  ·  ") })
        });
        self.dialog = Some(Dialog::find(rows.collect()));
    }

    /// Agents that can take an instruction: not in the middle of a question, not gone.
    fn free(&self, p: &PaneInfo) -> bool {
        p.kind != Kind::Other && matches!(p.status, Status::Done | Status::Idle)
    }

    fn mark_all(&mut self) {
        let all: std::collections::HashSet<PaneId> = self.world.state.panes.iter().filter(|p| self.free(p)).map(|p| p.id).collect();
        self.top.ops.marks = if self.top.ops.marks == all { Default::default() } else { all };
    }

    fn mark(&mut self) {
        if let Some(p) = self.top.selected(&self.world) {
            if !self.top.ops.marks.remove(&p) {
                self.top.ops.marks.insert(p);
            }
        }
    }

    fn instruct(&mut self) {
        let mut panes: Vec<PaneId> = self.top.ops.marks.iter().copied().collect();
        if panes.is_empty() {
            panes.extend(self.top.selected(&self.world));
        }
        // Text sent to a dialog would answer it, and to a shell it would be a command.
        panes.retain(|p| self.world.pane(*p).is_some_and(|p| p.kind != Kind::Other && !matches!(p.status, Status::Blocked | Status::Exited)));
        let order = self.world.order();
        let number = |p: &PaneId| order.iter().position(|o| o == p).map_or(0, |i| i + 1);
        panes.sort_by_key(number);
        if panes.is_empty() {
            self.toast(tr("nobody here can take an instruction right now", "いま指示を受けられるエージェントがいません"), theme::AMBER);
        } else {
            let names: Vec<String> = panes.iter().filter_map(|p| Some(format!("{} {}", number(p), self.world.pane(*p)?.name))).collect();
            self.dialog = Some(Dialog::instruct(panes, names.join("  ")));
        }
    }

    fn next_blocked(&mut self) -> Result<()> {
        let current = self.term.as_ref().and(self.current());
        match self.flow.queue(&self.world).into_iter().find(|p| Some(*p) != current) {
            Some(p) => self.open(p),
            None => {
                self.toast(tr("nobody is waiting for you", "返事を待っているエージェントはいません"), theme::GREEN);
                Ok(())
            }
        }
    }

    fn launch(&mut self, split: Option<Dir>) {
        let split = split.and_then(|d| Some((self.current()?, d)));
        let cwd = split.and_then(|(p, _)| self.world.pane(p)).map(|p| PathBuf::from(&p.cwd)).filter(|d| d.is_dir());
        self.dialog = Some(Dialog::launch(&self.config, cwd.unwrap_or_else(|| self.cwd.clone()), split, History::load(&crate::paths::runtime())));
    }

    fn end(&mut self) {
        if let Some(p) = self.current().and_then(|c| self.world.pane(c)) {
            let name = &p.name;
            let text = say!("end {name}?", "{name} を終了しますか？");
            self.dialog = Some(Dialog::confirm(text, ClientMsg::Kill { pane: p.id }));
        }
    }

    fn help(&self) -> Dialog {
        Dialog::Help { prefix: self.config.prefix.clone(), next: self.config.next.clone() }
    }

    fn rename(&mut self) {
        if let Some(p) = self.current().and_then(|c| self.world.pane(c)) {
            self.dialog = Some(Dialog::rename(p.id, &p.name));
        }
    }

    fn cycle_fx(&mut self) {
        let next = match self.top.fx() {
            Fx::Max => Fx::Off,
            Fx::Off => Fx::Low,
            Fx::Low => Fx::High,
            Fx::High => Fx::Max,
        };
        self.top.set_fx(next);
        match self.top.paused() {
            Some(Why::Crowded) => self.toast(tr("effects are paused: the agents need the room", "演出は休止中です（体数が多く、操作画面を優先しています）"), theme::CYAN),
            Some(Why::Busy) => self.toast(tr("effects are paused: the machine is short of CPU", "演出は休止中です（CPU が足りないため）"), theme::CYAN),
            None => {}
        }
    }

    fn act(&mut self, a: Act) -> Result<()> {
        match a {
            Act::Top => self.close_term(),
            Act::Open(p) => self.open(p),
            // The second half of a double click would skip one unseen.
            Act::Next if self.flow.switched().is_some_and(|t| t.elapsed() < DOUBLE_CLICK) => Ok(()),
            Act::Next => self.flow_next(),
            Act::Send(m) => self.send(m),
            Act::Copy(text) => {
                self.copied(&text);
                self.extra.extend(notify::osc52(&text));
                notify::copy_natively(text);
                Ok(())
            }
        }
    }

    // ------------------------------------------------------------ input

    fn input(&mut self, i: Input) -> Result<()> {
        let now = Instant::now();
        // On the top screen a letter is a command, so a text pasted there must not get through.
        if letters(std::slice::from_ref(&i)) > 0 {
            let (top, burst) = (self.term.is_none() && self.dialog.is_none(), self.burst.take());
            let rest = burst == Some(true) && self.commanded;
            self.commanded = top || rest;
            if rest || (top && burst.is_some()) {
                return Ok(());
            }
        }
        let key = match &i {
            Input::Key(k) if k.kind != KeyEventKind::Release => Some(Key::of(k)),
            Input::Paste(text) => Some(Key::Text(text.chars().count())),
            _ => None,
        };
        if key.is_some() && self.dialog.is_some() {
            self.flow.touch(now); // hands are busy
        }
        if let (Some(key), None) = (key, &self.dialog) {
            let prefix = matches!(&i, Input::Key(k) if is_key(k, self.prefix));
            if let Some(h) = &mut self.held {
                h.inputs.push(i);
                return Ok(());
            }
            if self.hush.is_some_and(|t| t.elapsed() < QUIET) && !prefix {
                self.hush = Some(now);
                return Ok(());
            }
            self.hush = None;
            let command = prefix || self.prefixed.is_some() || self.digits.is_some();
            if let (Some(late), Input::Key(k), false) = (self.late.take(), &i, command) {
                match k.code {
                    KeyCode::Char(c @ '0'..='9') if k.modifiers.is_empty() && now < late.digits => {
                        // The second digit, if there is such a number; or a slip right after
                        // one that needed no second digit.
                        let last = self.world.order().len();
                        let longer = late.number * 10 + c as usize - '0' as usize;
                        if longer <= last || late.number * 10 > last {
                            self.late = Some(late);
                            self.toast(tr("a late digit — ignored", "遅れて届いた番号とみなして無視しました"), theme::AMBER);
                            return Ok(());
                        }
                    }
                    KeyCode::Enter if k.modifiers.is_empty() && now < late.enter => return Ok(()),
                    _ => {}
                }
            }
            if self.doubt.is_some() {
                if matches!(key, Key::Text(_)) && !command {
                    self.doubt = None;
                    self.flow.refuse(now);
                    self.ignored();
                    return Ok(());
                }
                self.settle_doubt()?;
            }
            if let (true, Some(_), Input::Key(k)) = (self.flow.on(), &self.term, &i) {
                if is_key(k, self.next) {
                    (self.prefixed, self.digits) = (None, None);
                    // Holding the key down must not run past everyone.
                    let held = self.nexted.replace(now).is_some_and(|t| now.duration_since(t) < REPEAT);
                    return if held || k.kind == KeyEventKind::Repeat { Ok(()) } else { self.flow_next() };
                }
            }
            if let (Input::Key(k), Some(pane), false) = (&i, self.current(), command) {
                if self.flow.is_doubtful(now, key, &self.world) {
                    self.doubt = Some((now, pane, *k));
                    return Ok(());
                }
            }
            // Keys for us are no answers; all others have to pass.
            if !command && !self.flow.key(now, key, &self.world) {
                self.ignored();
                return Ok(());
            }
        }
        match i {
            Input::Resize(w, h) => {
                self.size = (w, h);
                self.dirty = true;
                self.tell_view()?;
            }
            Input::FocusGained => {
                self.window_focused = true;
                self.tell_view()?;
            }
            Input::FocusLost => {
                self.window_focused = false;
                self.alerts.leave(now);
                self.tell_view()?;
            }
            Input::Paste(text) => {
                self.dirty = true;
                if let Some(d) = &mut self.dialog {
                    d.paste(&text);
                } else if let Some(pane) = self.term.as_ref().and_then(|t| t.focus(&self.world)) {
                    let modes = self.world.screens.get(&pane).map_or(0, |s| s.modes);
                    self.conn.send(&ClientMsg::Input { pane, data: super::keys::encode_paste(&text, modes) })?;
                }
            }
            Input::Key(k) if k.kind != KeyEventKind::Release => {
                self.dirty = true;
                self.top.skip_intro();
                self.key(k)?;
            }
            Input::Key(_) => {}
            Input::Mouse(m) => self.mouse(m)?,
        }
        Ok(())
    }

    fn key(&mut self, k: KeyEvent) -> Result<()> {
        if k.modifiers.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META) {
            return Ok(()); // meant for the window system, not a letter
        }
        if let Some(d) = &mut self.dialog {
            let o = d.key(&k);
            return self.outcome(o);
        }
        if let Some((n, _)) = self.digits.take() {
            match k.code {
                KeyCode::Char(c @ '0'..='9') if k.modifiers.is_empty() => return self.digit(c, n),
                KeyCode::Enter => return self.open_index(n),
                KeyCode::Esc => return Ok(()),
                // Typed without having seen whom it would reach.
                _ if !is_key(&k, self.prefix) => return self.open_index(n),
                _ => self.open_index(n)?,
            }
        }
        let is_prefix = is_key(&k, self.prefix);
        if self.prefixed.take().is_some() {
            return if is_prefix { self.pane_key(&k) } else { self.command(k) };
        }
        if is_prefix {
            self.prefixed = Some(Instant::now());
            return Ok(());
        }
        if self.term.is_some() {
            self.pane_key(&k)
        } else {
            self.top_key(k)
        }
    }

    fn pane_key(&mut self, k: &KeyEvent) -> Result<()> {
        let acts = self.term.as_mut().map(|t| t.key(k, &self.world)).unwrap_or_default();
        acts.into_iter().try_for_each(|a| self.act(a))
    }

    fn outcome(&mut self, o: Outcome) -> Result<()> {
        match o {
            Outcome::Stay => {}
            Outcome::Close => self.dialog = None,
            Outcome::Open(p) => {
                self.dialog = None;
                self.open(p)?;
            }
            Outcome::Do(m) => {
                let launched = self.dialog.take().and_then(|mut d| d.launched());
                self.open_spawned = matches!(&m, ClientMsg::Spawn(s) if s.split.is_none());
                match &m {
                    ClientMsg::Spawn(_) => {
                        self.launched.push_back(launched);
                        self.held = Some(Held { since: Instant::now(), pane: None, inputs: Vec::new() });
                    }
                    ClientMsg::Kill { pane } => self.ending = Some(*pane),
                    _ => {}
                }
                self.conn.send(&m)?;
            }
        }
        self.dirty = true;
        Ok(())
    }

    /// A key after the prefix; the same everywhere.
    fn command(&mut self, k: KeyEvent) -> Result<()> {
        let toward = |code| match code {
            KeyCode::Left => Some(Toward::Left),
            KeyCode::Right => Some(Toward::Right),
            KeyCode::Up => Some(Toward::Up),
            KeyCode::Down => Some(Toward::Down),
            _ => None,
        };
        if let Some(t) = toward(k.code) {
            let next = self.term.as_ref().and_then(|v| {
                let area = TermView::area(self.size);
                self.world.tab(v.tab)?.root.neighbor(v.focus(&self.world)?, area, t)
            });
            return match next {
                Some(pane) => self.send(ClientMsg::Focus { pane }),
                None => Ok(()),
            };
        }
        match k.code {
            KeyCode::Char(' ' | '\u{3000}' | 't') => self.close_term(), // full-width: an input method is on
            KeyCode::Char('d' | 'q') => {
                self.quit = Some(String::new());
                Ok(())
            }
            KeyCode::Char(c @ '1'..='9') => self.digit(c, 0),
            KeyCode::Char('f') => self.toggle_flow(),
            KeyCode::Char('u') => {
                let step = self.flow.back(Instant::now(), &self.world);
                self.follow(step)
            }
            KeyCode::Char('l') if self.flow.on() => {
                let step = self.flow.later(Instant::now(), &self.world);
                self.follow(step)
            }
            KeyCode::Char('/') => {
                self.find();
                Ok(())
            }
            KeyCode::Char('n') => self.step(1),
            KeyCode::Char('p') => self.step(-1),
            KeyCode::Char('b' | 'a') => self.next_blocked(),
            KeyCode::Char('c') => {
                self.launch(None);
                Ok(())
            }
            KeyCode::Char('%' | '|' | 'v') if self.term.is_some() => {
                self.launch(Some(Dir::Right));
                Ok(())
            }
            KeyCode::Char('"' | '-' | 's') if self.term.is_some() => {
                self.launch(Some(Dir::Down));
                Ok(())
            }
            KeyCode::Char('o') => {
                let next = self.term.as_ref().and_then(|t| {
                    let panes = self.world.tab(t.tab)?.root.panes();
                    let at = panes.iter().position(|&p| Some(p) == t.focus(&self.world))?;
                    Some(panes[(at + 1) % panes.len()])
                });
                next.map_or(Ok(()), |pane| self.send(ClientMsg::Focus { pane }))
            }
            KeyCode::Char('z') => self.term.as_ref().and(self.current()).map_or(Ok(()), |pane| self.conn.send(&ClientMsg::Zoom { pane })),
            KeyCode::Char('x' | '&') => {
                self.end();
                Ok(())
            }
            KeyCode::Char('r' | ',') => {
                self.rename();
                Ok(())
            }
            KeyCode::PageUp | KeyCode::Char('[') => {
                let half = self.size.1 as i32 / 2;
                self.term.as_ref().and(self.current()).map_or(Ok(()), |pane| self.conn.send(&ClientMsg::Scroll { pane, lines: half.max(1) }))
            }
            KeyCode::Char('?') => {
                self.dialog = Some(self.help());
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn top_key(&mut self, k: KeyEvent) -> Result<()> {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = Some(String::new());
            return Ok(());
        }
        match k.code {
            KeyCode::Left | KeyCode::Char('h') => self.top.go(Toward::Left, &self.world),
            KeyCode::Right | KeyCode::Char('l') => self.top.go(Toward::Right, &self.world),
            KeyCode::Up | KeyCode::Char('k') => self.top.go(Toward::Up, &self.world),
            KeyCode::Down | KeyCode::Char('j') => self.top.go(Toward::Down, &self.world),
            KeyCode::Tab | KeyCode::PageDown => self.top.turn_page(1),
            KeyCode::BackTab | KeyCode::PageUp => self.top.turn_page(-1),
            KeyCode::Enter => return self.top.selected(&self.world).map_or(Ok(()), |p| self.open(p)),
            KeyCode::Char(c @ '1'..='9') => return self.digit(c, 0),
            KeyCode::Char(' ' | '\u{3000}') => return self.toggle_flow(),
            KeyCode::Char('/') => self.find(),
            KeyCode::Char('m') => self.mark(),
            KeyCode::Char('a') => self.mark_all(),
            KeyCode::Char('i') => self.instruct(),
            KeyCode::Esc if !self.top.ops.marks.is_empty() => self.top.ops.marks.clear(),
            KeyCode::Esc => self.flow.stop(),
            KeyCode::Char('n' | 'c') => self.launch(None),
            KeyCode::Char('b') => return self.next_blocked(),
            KeyCode::Char('x') => self.end(),
            KeyCode::Char('r') => self.rename(),
            KeyCode::Char('f') => self.cycle_fx(),
            KeyCode::Char('?') => self.dialog = Some(self.help()),
            KeyCode::Char('q' | 'd') => self.quit = Some(String::new()),
            _ => {}
        }
        Ok(())
    }

    fn mouse(&mut self, m: MouseEvent) -> Result<()> {
        let click = m.kind == MouseEventKind::Down(MouseButton::Left);
        if let Some(d) = &mut self.dialog {
            if click {
                let o = d.click(m.column, m.row);
                return self.outcome(o);
            }
            if matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
                d.wheel(m.kind == MouseEventKind::ScrollDown);
                self.dirty = true;
            }
            return Ok(());
        }
        let now = Instant::now();
        let wheel = matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown);
        let ours = match m.kind {
            // To an application that follows the mouse, a click can be an answer.
            MouseEventKind::Down(_) => {
                self.settle_doubt()?;
                self.stray_click = !self.flow.key(now, Key::Other, &self.world);
                if self.stray_click {
                    self.ignored();
                }
                !self.stray_click
            }
            MouseEventKind::Drag(_) => !self.stray_click,
            MouseEventKind::Up(_) => !std::mem::take(&mut self.stray_click),
            _ => !(wheel && self.flow.early(now)),
        };
        if !ours {
            return Ok(());
        }
        self.flow.touch(now); // hands are busy
        if let Some(t) = &mut self.term {
            let acts = t.mouse(&m, &self.world);
            self.dirty |= !matches!(m.kind, MouseEventKind::Moved);
            return acts.into_iter().try_for_each(|a| self.act(a));
        }
        match m.kind {
            MouseEventKind::ScrollDown => self.top.turn_page(1),
            MouseEventKind::ScrollUp => self.top.turn_page(-1),
            MouseEventKind::Moved => {
                if let Some(Hit::Pane(p)) = self.top.hit(m.column, m.row) {
                    if self.top.selected(&self.world) != Some(p) {
                        self.top.select(p);
                        self.dirty = true;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.dirty = true;
                match self.top.hit(m.column, m.row) {
                    Some(Hit::Pane(p)) => return self.open(p),
                    Some(Hit::Flow) => return self.toggle_flow(),
                    Some(Hit::Find) => self.find(),
                    Some(Hit::Instruct) => self.instruct(),
                    Some(Hit::New) => self.launch(None),
                    Some(Hit::NextBlocked) => return self.next_blocked(),
                    Some(Hit::End) => self.end(),
                    Some(Hit::Effects) => self.cycle_fx(),
                    Some(Hit::Help) => self.dialog = Some(self.help()),
                    Some(Hit::Leave) => self.quit = Some(String::new()),
                    Some(Hit::NextPage) => self.top.turn_page(1),
                    None => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(s: &str) -> Vec<Input> {
        let code = |c| match c {
            '\n' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            c => KeyCode::Char(c),
        };
        s.chars().map(|c| Input::Key(KeyEvent::new(code(c), KeyModifiers::NONE))).collect()
    }

    #[cfg(windows)]
    #[test]
    fn a_short_wait_is_short() {
        let (_tx, rx) = channel::<()>();
        let median = || {
            let mut waits: Vec<Duration> = (0..21)
                .map(|_| {
                    let start = Instant::now();
                    assert!(receive(&rx, Duration::from_millis(8)).is_err());
                    start.elapsed()
                })
                .collect();
            waits.sort();
            waits[10]
        };
        // The other tests keep the machine busy, which makes waits longer. One calm round will do:
        // with the coarse clock there is none.
        assert!((0..20).any(|_| median() < Duration::from_millis(12)));
    }

    #[test]
    fn bursts_with_line_breaks_are_pastes() {
        assert_eq!(gather_paste(keys("first\nsecond")), [Input::Paste("first\nsecond".into())]);
    }

    #[test]
    fn typing_is_left_alone() {
        for s in ["a", "ls\n", "quick brown\n", "x\ny"] {
            assert_eq!(gather_paste(keys(s)), keys(s), "{s:?}");
        }
        let mut with_arrow = keys("ls\n");
        with_arrow.push(Input::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
        assert_eq!(gather_paste(with_arrow.clone()), with_arrow);
        assert_eq!((letters(&keys("a")), letters(&with_arrow)), (1, 3));
        assert!(letters(&[Input::Paste("x".into())]) > 1, "never a single letter");
    }

    #[test]
    fn a_paste_stays_one_whatever_is_in_it() {
        let key = |code, m| Input::Key(KeyEvent::new(code, m));
        let moved = Input::Mouse(MouseEvent { kind: MouseEventKind::Moved, column: 1, row: 1, modifiers: KeyModifiers::NONE });
        for odd in [key(KeyCode::Char('c'), KeyModifiers::CONTROL), key(KeyCode::Esc, KeyModifiers::NONE), key(KeyCode::Backspace, KeyModifiers::NONE), key(KeyCode::Up, KeyModifiers::NONE)] {
            let mut batch = keys("one\ntwo");
            batch.insert(3, odd);
            assert_eq!(gather_paste(batch), [Input::Paste("one\ntwo".into())]);
        }
        let mut batch = keys("one\ntwo");
        batch.insert(5, moved.clone());
        assert_eq!(gather_paste(batch), [Input::Paste("one\ntwo".into()), moved]);
        let mut batch = keys("onetwo");
        batch.insert(3, key(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(gather_paste(batch), [Input::Paste("one\ntwo".into())], "a line feed is a line break");
        let mut batch = keys("onetwo");
        batch.insert(3, key(KeyCode::Enter, KeyModifiers::ALT));
        assert_eq!(gather_paste(batch), [Input::Paste("one\ntwo".into())], "so is one after an escape");
    }
}
