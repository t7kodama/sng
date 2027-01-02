//! The background half: owns every process and its screen, and streams both to clients.
//!
//! One lock guards the bookkeeping (`Core`). Reader threads feed the emulators without
//! it, so a flooding pane cannot hold up the others. A single pump thread looks at what
//! changed and sends each client the newest state; a client that reads slowly skips
//! intermediate screens instead of piling them up.
pub mod codex;
pub mod detect;
pub mod emulator;
pub mod keep;
pub mod pane;
pub mod procs;
pub mod saved;
pub mod status;

use crate::config::{Config, Lang};
use crate::hooks::{self, HookEvent};
use crate::layout::Rect;
use crate::lang::{self, say, tr};
use crate::proto::*;
use crate::resume::{self, Conversation};
use crate::transport::{self, Listener, Stream};
use anyhow::{anyhow, bail, Result};
use emulator::View;
use pane::{Launch, Pane, Signal};
use parking_lot::{Condvar, Mutex};
use status::Tracker;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Shortest time between two rounds of the pump. While others are busy, an echo waits for it.
const ROUND: Duration = Duration::from_millis(4);
/// Panes nobody is looking into are refreshed this often.
const PREVIEW: Duration = Duration::from_millis(66);
const BEAT: Duration = Duration::from_millis(100);
const SETTLE: Duration = Duration::from_millis(120);
const SCAN: Duration = Duration::from_millis(1500);
/// How much earlier than the screen a hook may report.
const HINT_LEAD: Duration = Duration::from_millis(1500);
/// Messages a client may fall behind before we start skipping screens for it.
const QUEUE: usize = 64;

struct Shared {
    /// Always locked before `core`.
    keeper: Mutex<keep::Keeper>,
    core: Mutex<Core>,
    wake: Condvar,
    woken: Mutex<bool>,
    dir: PathBuf,
    config_file: PathBuf,
    exe: PathBuf,
}

struct Core {
    slots: BTreeMap<PaneId, Slot>,
    tabs: Vec<TabInfo>,
    clients: Vec<Client>,
    next_id: u32,
    /// Bumped whenever `State` would come out different.
    version: u64,
    /// The area tabs are laid out in.
    area: (u16, u16),
    /// When to bring the tabs nobody looks at to that size. Not at once, or dragging a
    /// window edge would make every agent redraw all the time.
    settle_at: Option<Instant>,
    stopping: bool,
    /// Tabs from the time before, until someone opens the screen.
    waiting: Vec<saved::Tab>,
    restoring: bool,
    /// The tab that is being put together from the first of those.
    building: Option<TabId>,
    /// Could not be started; tried again next time.
    kept: Vec<saved::Tab>,
    /// When something first and last ended without the human's doing.
    ended: Option<(Instant, Instant)>,
}

struct Slot {
    info: PaneInfo,
    pane: Arc<Pane>,
    launch: Launch,
    /// Which run of the process this is, so a late exit cannot hit its successor.
    run: u32,
    started: Instant,
    tracker: Tracker,
    /// Named by us rather than by the user.
    auto_name: bool,
    default_shell: bool,
    /// The conversation an agent is having, as far as anybody has told us.
    talk: Conversation,
    /// When its process was started, and the agent inside it if that is another one.
    process_start: Option<u64>,
    agent_start: Option<u64>,
    agent_argv: Vec<String>,
    /// Whether that agent runs inside something else than shells.
    wrapped: bool,
    /// Whether its arguments are to stay out of the record.
    private: bool,
    /// When it was seen to begin working, lately.
    turns: Vec<u64>,
    /// What hooks last said, for screens that say nothing.
    hinted: Option<Status>,
    hinted_at: Instant,
    /// Subagents known to be finished, in case their start is reported late.
    gone: VecDeque<String>,
    view: Option<View>,
    /// For each row, the generation in which it last changed.
    row_changed: Vec<u64>,
    generation: u64,
    viewed_at: Instant,
    judged_at: Instant,
    /// What the screen shows, and the generation it was read in.
    verdict: Option<(u64, Option<Status>)>,
}

struct Client {
    id: u64,
    tx: SyncSender<ServerMsg>,
    attached: bool,
    /// The tab on screen, if any.
    tab: Option<TabId>,
    peek: bool,
    away: bool,
    area: (u16, u16),
    state_version: u64,
    /// Generation of each pane's screen this client has.
    screens: HashMap<PaneId, u64>,
}

/// Every agent takes three open files. macOS allows a program 256 of them unless it asks
/// for more, which would be the end after 79 agents.
#[cfg(unix)]
fn allow_many_files() {
    // As much as macOS grants anyone, whatever it says about its limits.
    const ENOUGH: libc::rlim_t = 10_240;
    unsafe {
        let mut l: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < ENOUGH {
            l.rlim_cur = ENOUGH.min(l.rlim_max);
            // If that is refused, we go on with what we have.
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}

/// Runs the server in this process until it is told to stop.
pub fn run(dir: PathBuf, config_file: PathBuf) -> Result<()> {
    #[cfg(unix)]
    allow_many_files();
    transport::create_private_dir(&dir)?;
    let start = Instant::now();
    let lock = loop {
        if let Some(lock) = transport::claim(&dir)? {
            break lock;
        }
        // Someone who holds the lock but no longer answers is on the way out.
        if transport::connect(&dir).is_ok() || start.elapsed() > Duration::from_secs(5) {
            bail!("a server is already running in {}", dir.display());
        }
        thread::sleep(Duration::from_millis(15));
    };
    // Now, because after an update of the program the running one has no path any more.
    let exe = std::env::current_exe()?;
    let listener = transport::bind(&dir, transport::default_kind(&dir))?;
    let _ = std::env::set_current_dir(crate::paths::home());

    let config = Config::load(&config_file).unwrap_or_default();
    lang::set(config.lang);
    let waiting = if config.restore { keep::recall(&dir) } else { Vec::new() };
    let shared = Arc::new(Shared {
        keeper: Mutex::new(keep::Keeper::new(config.restore)),
        core: Mutex::new(Core { slots: BTreeMap::new(), tabs: Vec::new(), clients: Vec::new(), next_id: 1, version: 1, area: (80, 24), settle_at: None, stopping: false, waiting, restoring: false, building: None, kept: Vec::new(), ended: None }),
        wake: Condvar::new(),
        woken: Mutex::new(false),
        dir,
        config_file,
        exe,
    });
    {
        let shared = shared.clone();
        thread::Builder::new().name("accept".into()).spawn(move || accept(shared, listener))?;
    }
    {
        let shared = shared.clone();
        thread::Builder::new().name("scan".into()).spawn(move || scan(shared))?;
    }
    pump(&shared);
    keep::finish(&shared);
    shutdown(&shared);
    drop(lock);
    Ok(())
}

fn shutdown(shared: &Shared) {
    let panes: Vec<Arc<Pane>> = {
        let core = shared.core.lock();
        for c in &core.clients {
            let _ = c.tx.try_send(ServerMsg::Bye);
        }
        core.slots.values().map(|s| s.pane.clone()).collect()
    };
    // Nobody will be there to finish them off later, so see it through now.
    let jobs: Vec<_> = panes.iter().map(|p| p.hang_up()).collect();
    thread::scope(|s| {
        for j in jobs {
            s.spawn(move || j.finish());
        }
    });
    transport::remove_endpoints(&shared.dir);
    thread::sleep(Duration::from_millis(50)); // let the goodbyes go out
}

impl Shared {
    fn poke(&self) {
        *self.woken.lock() = true;
        self.wake.notify_one();
    }

    fn config(&self) -> Config {
        Config::load(&self.config_file).unwrap_or_default()
    }
}

// ---------------------------------------------------------------- connections

fn accept(shared: Arc<Shared>, listener: Listener) {
    let mut next = 1;
    loop {
        match listener.accept() {
            Ok(stream) => {
                let shared = shared.clone();
                let id = next;
                next += 1;
                let _ = thread::Builder::new().name("client".into()).spawn(move || {
                    let _ = stream.verify().and_then(|s| serve(&shared, s, id));
                    let mut core = shared.core.lock();
                    core.clients.retain(|c| c.id != id);
                    core.version += 1;
                });
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn serve(shared: &Arc<Shared>, mut stream: Stream, id: u64) -> std::io::Result<()> {
    match read_msg(&mut stream)? {
        Some(ClientMsg::Hello { version: VERSION }) => {}
        Some(ClientMsg::Hello { version }) => {
            let e = say!("the running server speaks protocol {VERSION}, this sng speaks {version}; `sng stop` ends the old server and its agents", "動作中のサーバーと、この sng の版が違います（通信の版 {VERSION} と {version}）。`sng stop` で古いサーバーとエージェントを終了できます");
            return write_msg(&mut stream, &ServerMsg::Error(e));
        }
        Some(ClientMsg::Stop) => {
            write_msg(&mut stream, &ServerMsg::Ok)?;
            shared.core.lock().stopping = true;
            shared.poke();
            return Ok(());
        }
        _ => return Ok(()),
    }
    write_msg(&mut stream, &ServerMsg::Welcome { version: VERSION, pid: std::process::id() })?;

    let (tx, rx) = sync_channel::<ServerMsg>(QUEUE);
    let mut out = stream.try_clone()?;
    thread::Builder::new().name("client-write".into()).spawn(move || {
        for m in rx {
            match write_msg(&mut out, &m) {
                Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {} // too large; skipped
                Err(_) => break,
                Ok(()) => {}
            }
        }
        out.close();
    })?;
    {
        let mut core = shared.core.lock();
        core.clients.push(Client { id, tx: tx.clone(), attached: false, tab: None, peek: false, away: false, area: (0, 0), state_version: 0, screens: HashMap::new() });
    }
    while let Some(msg) = read_msg::<ClientMsg>(&mut stream)? {
        let reply = handle(shared, id, msg).unwrap_or_else(|e| Some(ServerMsg::Error(format!("{e:#}"))));
        if let Some(reply) = reply {
            if tx.send(reply).is_err() {
                break;
            }
        }
        shared.poke();
    }
    Ok(())
}

fn handle(shared: &Arc<Shared>, client: u64, msg: ClientMsg) -> Result<Option<ServerMsg>> {
    let mut core = shared.core.lock();
    let core = &mut *core;
    match msg {
        ClientMsg::Hello { .. } => {}
        ClientMsg::Attach => {
            if let Some(c) = core.client(client) {
                c.attached = true;
            }
            if !core.waiting.is_empty() && !std::mem::replace(&mut core.restoring, true) {
                let shared = shared.clone();
                thread::Builder::new().name("restore".into()).spawn(move || keep::restore(shared))?;
            }
        }
        ClientMsg::View { tab, cols, rows, peek, away } => {
            let used = core.clients.iter().any(|c| c.id != client && c.attached && !c.away && c.area.0 > 0);
            let Some(c) = core.client(client) else { return Ok(None) };
            let same = (c.tab, c.area) == (tab, (cols, rows));
            let resized = c.area != (cols, rows);
            (c.tab, c.area, c.peek, c.away) = (tab, (cols, rows), peek, away);
            core.version += 1; // others see who looks at what
            if same && away {
                return Ok(None); // whoever has the focus now decides the size
            }
            core.area = (cols, rows);
            // Hidden tabs follow the window only when it changes, not whenever another one
            // is used: every new size makes every agent redraw.
            if resized && !(away && used) {
                core.settle_at = Some(Instant::now() + SETTLE);
            }
            if let Some(tab) = tab {
                core.arrange(tab);
                if !peek {
                    core.see_tab(tab);
                }
            }
        }
        ClientMsg::Input { pane, data } => {
            // Whoever types decides the size.
            let area = core.client(client).map(|c| c.area).filter(|a| a.0 > 0);
            if let Some(area) = area.filter(|a| *a != core.area) {
                core.area = area;
                if let Some(tab) = core.slots.get(&pane).map(|s| s.info.tab) {
                    core.arrange(tab);
                }
            }
            // The pane may have ended while this was on its way.
            let Some(slot) = core.slots.get_mut(&pane) else { return Ok(None) };
            if slot.hinted == Some(Status::Blocked) {
                slot.hinted = None; // probably the answer
            }
            slot.pane.emulator().scroll_to_bottom();
            slot.pane.write(&data);
            return Ok(None); // changes nothing in `State`
        }
        ClientMsg::Prompt { panes, text } => {
            let tx = core.client(client).map(|c| c.tx.clone());
            let shared = shared.clone();
            thread::Builder::new().name("prompt".into()).spawn(move || {
                let reply = instruct(&shared, panes, &text);
                if let Some(tx) = tx {
                    let _ = tx.send(reply);
                }
            })?;
        }
        ClientMsg::Report { pane, data } => {
            if let Some(slot) = core.slots.get(&pane) {
                slot.pane.write(&data);
            }
            return Ok(None);
        }
        ClientMsg::Scroll { pane, lines } => {
            if let Some(slot) = core.slots.get(&pane) {
                slot.pane.emulator().scroll(lines);
            }
            return Ok(None);
        }
        ClientMsg::ScrollToBottom { pane } => core.slot(pane)?.pane.emulator().scroll_to_bottom(),
        ClientMsg::Spawn(spec) => {
            let (pane, tab) = spawn(shared, core, spec)?;
            return Ok(Some(ServerMsg::Spawned { pane, tab }));
        }
        ClientMsg::Restart { pane } => restart(shared, core, pane)?,
        ClientMsg::Kill { pane } => {
            core.slot(pane)?;
            core.close(pane);
            return Ok(Some(ServerMsg::Ok));
        }
        ClientMsg::Rename { pane, name } => {
            let slot = core.slot(pane)?;
            slot.info.name = clean_name(&name);
            slot.auto_name = false;
        }
        ClientMsg::Focus { pane } => {
            let Some(tab) = core.slots.get(&pane).map(|s| s.info.tab) else { return Ok(None) };
            if let Some(t) = core.tab(tab) {
                t.focus = pane;
                if t.zoom.is_some_and(|z| z != pane) {
                    t.zoom = None;
                    core.arrange(tab);
                }
            }
        }
        ClientMsg::Zoom { pane } => {
            let tab = core.slot(pane)?.info.tab;
            if let Some(t) = core.tab(tab) {
                t.focus = pane;
                t.zoom = if t.zoom == Some(pane) || t.root.panes().len() < 2 { None } else { Some(pane) };
                core.arrange(tab);
            }
        }
        ClientMsg::Ratio { tab, path, ratio } => {
            if let Some(t) = core.tab(tab) {
                t.root.set_ratio(&path, ratio);
                core.arrange(tab);
            }
        }
        ClientMsg::Seen { pane } => {
            core.slot(pane)?.tracker.seen(Instant::now());
        }
        ClientMsg::List => {
            core.publish();
            return Ok(Some(ServerMsg::State(core.state())));
        }
        ClientMsg::Hook { pane, event } => core.hook(pane, event)?,
        ClientMsg::Conversation { pane, id } => {
            core.slot(pane)?.talk = id.map_or(Conversation::None, Conversation::Known);
        }
        ClientMsg::Language { japanese } => lang::set(if japanese { Lang::Ja } else { Lang::En }),
        ClientMsg::Stop => {
            core.stopping = true;
            return Ok(Some(ServerMsg::Ok));
        }
    }
    core.version += 1;
    Ok(None)
}

// ---------------------------------------------------------------- panes

fn spawn(shared: &Arc<Shared>, core: &mut Core, spec: SpawnSpec) -> Result<(PaneId, TabId)> {
    let config = shared.config();
    let default_shell = spec.argv.is_empty();
    let argv = if default_shell { shell(&config, &spec.env) } else { spec.argv };
    let cwd = spec.cwd.unwrap_or_else(crate::paths::home);
    if !cwd.is_dir() {
        bail!("{}: {}", tr("no such directory", "フォルダがありません"), cwd.display());
    }
    let split = spec.split.filter(|(p, _)| core.slots.contains_key(p));
    let kind = procs::kind_of_command(&argv).unwrap_or(Kind::Other);
    let command = if kind == Kind::Claude && config.claude_hooks {
        let file = shared.dir.join("claude-hooks.json");
        let settings = hooks::settings_json(&shared.exe);
        // Another Claude may be reading it: replace it in one step, and only if needed.
        if std::fs::read_to_string(&file).ok().as_ref() != Some(&settings) {
            let next = shared.dir.join("claude-hooks.new");
            transport::write_private(&next, settings.as_bytes())?;
            std::fs::rename(&next, &file)?;
        }
        hooks::inject(&argv, &file)
    } else {
        argv.clone()
    };

    let id = core.id();
    let mut env = spec.env;
    env.retain(|(k, _)| k != "SNG_PANE" && k != "SNG_DIR");
    env.push(("SNG_PANE".into(), id.to_string()));
    env.push(("SNG_DIR".into(), shared.dir.to_string_lossy().into_owned()));
    let launch = Launch { argv: command, cwd: cwd.clone(), env, cols: core.area.0, rows: core.area.1, scrollback: config.scrollback };
    let pane = start(shared, &launch, id, 1)?;

    let tab = match split {
        Some((target, dir)) => {
            let tab = core.slots[&target].info.tab;
            if let Some(t) = core.tab(tab) {
                t.root.split(target, id, dir);
                t.focus = id;
                t.zoom = None;
            }
            tab
        }
        None => {
            let tab = core.id();
            core.tabs.push(TabInfo { id: tab, root: crate::layout::Node::Leaf(id), focus: id, zoom: None, viewers: 0 });
            tab
        }
    };
    let now = Instant::now();
    let auto_name = spec.name.is_none();
    let name = spec.name.map(|n| clean_name(&n)).unwrap_or_else(|| core.default_name(id, &kind, &argv, &cwd));
    let status = if kind == Kind::Other { Status::Shell } else { Status::Idle };
    let info = PaneInfo {
        id,
        tab,
        name,
        kind,
        title: String::new(),
        topic: String::new(),
        cwd: cwd.to_string_lossy().into_owned(),
        argv,
        status,
        since_ms: 0,
        age_ms: 0,
        exit_code: None,
        tool: None,
        subagents: Vec::new(),
        gist: String::new(),
        cpu: 0.0,
        mem: 0,
    };
    let talk = match (&info.kind, resume::conversation("claude", &info.argv)) {
        // Without our hooks nobody would tell us that something has been said.
        (Kind::Claude, Conversation::None) if launch.argv == info.argv => Conversation::Unsure,
        (Kind::Claude, talk) => talk,
        (Kind::Codex, _) => resume::conversation("codex", &info.argv),
        (Kind::Agy, _) => resume::conversation("agy", &info.argv),
        _ => Conversation::None,
    };
    let slot = Slot {
        talk,
        process_start: None,
        agent_start: None,
        agent_argv: Vec::new(),
        wrapped: false,
        private: spec.private,
        turns: Vec::new(),
        info,
        pane,
        launch,
        run: 1,
        started: now,
        tracker: Tracker::new(status, now),
        auto_name,
        default_shell,
        hinted: None,
        hinted_at: now,
        gone: VecDeque::new(),
        view: None,
        row_changed: Vec::new(),
        generation: 0,
        viewed_at: now - PREVIEW,
        judged_at: now,
        verdict: None,
    };
    core.slots.insert(id, slot);
    core.arrange(tab);
    core.version += 1;
    let name = core.slots[&id].info.name.clone();
    core.broadcast(id, Event::Spawned { name });
    Ok((id, tab))
}

/// Names end up in tables, titles and notifications.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

fn start(shared: &Arc<Shared>, launch: &Launch, id: PaneId, run: u32) -> Result<Arc<Pane>> {
    let shared = shared.clone();
    let pane = Pane::spawn(launch, move |signal| {
        if let Signal::Exited(code) = signal {
            shared.core.lock().exited(id, run, code);
        }
        shared.poke();
    })?;
    Ok(Arc::new(pane))
}

fn restart(shared: &Arc<Shared>, core: &mut Core, id: PaneId) -> Result<()> {
    let slot = core.slot(id)?;
    if slot.info.exit_code.is_none() {
        bail!("{}: {}", tr("still running", "まだ動いています"), slot.info.name);
    }
    let run = slot.run + 1;
    let pane = start(shared, &slot.launch, id, run)?;
    let now = Instant::now();
    let status = if slot.info.kind == Kind::Other { Status::Shell } else { Status::Idle };
    (slot.pane, slot.run, slot.started, slot.tracker, slot.info.exit_code, slot.hinted) = (pane, run, now, Tracker::new(status, now), None, None);
    (slot.generation, slot.view, slot.verdict) = (0, None, None);
    for c in &mut core.clients {
        c.screens.remove(&id);
    }
    core.version += 1;
    Ok(())
}

fn shell(config: &Config, env: &[(String, String)]) -> Vec<String> {
    if !config.shell.is_empty() {
        return config.shell.clone();
    }
    let var = |k: &str| env.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone()).or_else(|| std::env::var(k).ok());
    if cfg!(windows) {
        let on_path = |exe: &str| var("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()));
        let exe = ["pwsh.exe", "powershell.exe"].into_iter().find(|e| on_path(e)).unwrap_or("cmd.exe");
        vec![exe.to_string()]
    } else {
        vec![var("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into())]
    }
}

impl Core {
    fn id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id - 1
    }

    fn client(&mut self, id: u64) -> Option<&mut Client> {
        self.clients.iter_mut().find(|c| c.id == id)
    }

    fn slot(&mut self, id: PaneId) -> Result<&mut Slot> {
        self.slots.get_mut(&id).ok_or_else(|| anyhow!(say!("terminal {id} is gone", "端末 {id} はもうありません")))
    }

    fn tab(&mut self, id: TabId) -> Option<&mut TabInfo> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// `claude:api`, with a number when that is taken.
    fn default_name(&self, id: PaneId, kind: &Kind, argv: &[String], cwd: &std::path::Path) -> String {
        let program = match kind {
            Kind::Claude => "claude".to_string(),
            Kind::Codex => "codex".to_string(),
            Kind::Agy => "agy".to_string(),
            Kind::Other => procs::stem(argv.first().map_or("", |s| s)),
        };
        let place = if cwd == crate::paths::home() { "~".into() } else { cwd.file_name().map_or_else(|| "/".into(), |n| n.to_string_lossy()) };
        let base = format!("{program}:{place}");
        let taken = |n: &str| self.slots.values().any(|s| s.info.id != id && s.info.name == n);
        (1..).map(|i| if i == 1 { base.clone() } else { format!("{base}#{i}") }).find(|n| !taken(n)).unwrap_or(base)
    }

    fn area_rect(&self) -> Rect {
        Rect { x: 0, y: 0, w: self.area.0.max(1), h: self.area.1.max(1) }
    }

    /// Gives every pane of a tab its share of the area.
    fn arrange(&mut self, tab: TabId) {
        let area = self.area_rect();
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let rects = match t.zoom {
            Some(z) => vec![(z, area)],
            None => t.root.rects(area),
        };
        for (id, r) in rects {
            if let Some(slot) = self.slots.get_mut(&id) {
                if (slot.launch.cols, slot.launch.rows) != (r.w, r.h) {
                    (slot.launch.cols, slot.launch.rows) = (r.w, r.h);
                    slot.pane.resize(r.w, r.h);
                }
            }
        }
    }

    /// Whether a pane is on a screen, and whether that counts as having been seen.
    fn watched(&self, slot: &Slot) -> (bool, bool) {
        let zoomed_out = self.tabs.iter().any(|t| t.id == slot.info.tab && t.zoom.is_some_and(|z| z != slot.info.id));
        let mut shows = self.clients.iter().filter(|c| !zoomed_out && c.tab == Some(slot.info.tab)).peekable();
        (shows.peek().is_some(), shows.any(|c| !c.peek))
    }

    /// An agent that would take a text as an instruction: not as the answer to a question,
    /// and not as a command. Its screen knows first.
    fn listens(&self, id: PaneId) -> Option<&Slot> {
        let slot = self.slots.get(&id)?;
        let noted = slot.tracker.status() == Status::Blocked || slot.hinted == Some(Status::Blocked);
        let emu = slot.pane.emulator();
        let text = emu.bottom_text();
        let asks = noted || detect::detect(&slot.info.kind, emu.title(), &text) == Some(Status::Blocked);
        // A screen that shows neither work nor an input line may be a dialog we do not know. The
        // title does not tell.
        let free = !asks && matches!(detect::detect(&slot.info.kind, "", &text), Some(Status::Idle | Status::Working));
        drop(emu);
        (free && slot.info.exit_code.is_none()).then_some(slot)
    }

    fn see_tab(&mut self, tab: TabId) {
        let now = Instant::now();
        for s in self.slots.values_mut().filter(|s| s.info.tab == tab) {
            s.tracker.seen(now);
        }
    }

    fn exited(&mut self, id: PaneId, run: u32, code: i32) {
        let Some(slot) = self.slots.get_mut(&id).filter(|s| s.run == run) else { return };
        slot.info.exit_code = Some(code);
        slot.info.tool = None;
        slot.info.subagents.clear();
        slot.tracker.set(Status::Exited, Instant::now());
        self.version += 1;
        let now = Instant::now();
        self.ended = Some((self.ended.map_or(now, |e| e.0), now));
        let slot = &self.slots[&id];
        let ordinary = slot.default_shell || slot.info.kind != Kind::Other;
        self.broadcast(id, Event::Exited { code });
        // Leaving a shell or an agent is a goodbye; a finished command has a result to read.
        if code == 0 && ordinary {
            self.close(id);
        }
    }

    /// Ends the process, if it still runs, and forgets the pane.
    fn close(&mut self, id: PaneId) {
        let Some(slot) = self.slots.remove(&id) else { return };
        slot.pane.kill();
        // Closing a pseudo console can wait for its reader; do that elsewhere.
        thread::spawn(move || drop(slot.pane));
        let tab = slot.info.tab;
        if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
            match self.tabs[i].root.clone().remove(id) {
                None => {
                    self.tabs.remove(i);
                }
                Some(root) => {
                    let t = &mut self.tabs[i];
                    if t.focus == id {
                        t.focus = root.panes()[0];
                    }
                    t.zoom = t.zoom.filter(|&z| z != id && root.panes().len() > 1);
                    t.root = root;
                    self.arrange(tab);
                }
            }
        }
        for c in &mut self.clients {
            c.screens.remove(&id);
        }
        self.version += 1;
        self.broadcast(id, Event::Closed);
    }

    fn hook(&mut self, id: PaneId, event: HookEvent) -> Result<()> {
        let slot = self.slot(id)?;
        if slot.info.exit_code.is_some() {
            return Ok(());
        }
        let asking = slot.hinted == Some(Status::Blocked) || slot.tracker.status() == Status::Blocked;
        slot.hinted = match &event {
            HookEvent::Prompt | HookEvent::ToolStart { .. } | HookEvent::ToolEnd { .. } => Some(Status::Working),
            HookEvent::NeedsHuman { .. } => Some(Status::Blocked),
            HookEvent::Stop { .. } | HookEvent::SessionEnd => Some(Status::Idle),
            HookEvent::SubagentStart { .. } | HookEvent::SubagentStop { .. } => slot.hinted,
        };
        slot.hinted_at = Instant::now();
        let shown = match event {
            HookEvent::Prompt => {
                slot.info.gist.clear();
                Some(Event::Prompted)
            }
            HookEvent::ToolStart { name, detail } => {
                slot.info.tool = Some((name.clone(), detail.clone()));
                Some(Event::ToolStart { name, detail })
            }
            HookEvent::ToolEnd { ok } => {
                // Of several at once, another one may still wait for its permission.
                if slot.tracker.status() != Status::Blocked {
                    slot.info.gist.clear();
                }
                (!ok).then_some(Event::ToolFailed)
            }
            HookEvent::SubagentStart { id, .. } if slot.gone.contains(&id) => None,
            HookEvent::SubagentStart { id, kind } => {
                slot.info.subagents.retain(|s| s.id != id);
                slot.info.subagents.push(Subagent { id, kind: kind.clone() });
                Some(Event::SubagentStart { kind })
            }
            HookEvent::SubagentStop { id } => {
                slot.info.subagents.retain(|s| s.id != id);
                slot.gone.push_back(id);
                if slot.gone.len() > 64 {
                    slot.gone.pop_front();
                }
                Some(Event::SubagentStop)
            }
            HookEvent::SessionEnd => {
                slot.info.subagents.clear();
                slot.info.tool = None;
                None
            }
            HookEvent::NeedsHuman { again: true, .. } => {
                // Its words are the same for everyone; the screen says more.
                if !asking {
                    slot.info.gist.clear();
                }
                None
            }
            HookEvent::NeedsHuman { what: gist, .. } | HookEvent::Stop { said: gist } => {
                slot.info.gist = gist;
                None
            }
        };
        if let Some(e) = shown {
            self.broadcast(id, e);
        }
        Ok(())
    }

    /// Copies the live values into the records clients get.
    fn publish(&mut self) {
        let now = Instant::now();
        for s in self.slots.values_mut() {
            s.info.status = s.tracker.status();
            s.info.since_ms = now.duration_since(s.tracker.since()).as_millis() as u64;
            s.info.age_ms = now.duration_since(s.started).as_millis() as u64;
        }
    }

    fn state(&self) -> State {
        let mut tabs = self.tabs.clone();
        for t in &mut tabs {
            t.viewers = self.clients.iter().filter(|c| c.tab == Some(t.id) && !c.away).count() as u16;
        }
        State { panes: self.slots.values().map(|s| s.info.clone()).collect(), tabs }
    }

    fn broadcast(&self, pane: PaneId, event: Event) {
        for c in self.clients.iter().filter(|c| c.attached) {
            let _ = c.tx.try_send(ServerMsg::Event { pane, event: event.clone() });
        }
    }
}

// ---------------------------------------------------------------- the pump

fn pump(shared: &Shared) {
    let mut beat_at = Instant::now();
    loop {
        {
            let mut woken = shared.woken.lock();
            if !*woken {
                shared.wake.wait_for(&mut woken, Duration::from_millis(50));
            }
            *woken = false;
        }
        let round = Instant::now();
        {
            let mut core = shared.core.lock();
            if core.stopping {
                return;
            }
            let beat = round.duration_since(beat_at) >= BEAT;
            if beat {
                beat_at = round;
            }
            if core.settle_at.is_some_and(|t| t <= round) {
                core.settle_at = None;
                let hidden: Vec<TabId> = core.tabs.iter().map(|t| t.id).filter(|t| !core.clients.iter().any(|c| c.tab == Some(*t))).collect();
                for tab in hidden {
                    core.arrange(tab);
                }
            }
            core.observe(round, beat);
            core.send_all();
        }
        if let Some(rest) = ROUND.checked_sub(round.elapsed()) {
            thread::sleep(rest);
        }
    }
}

impl Core {
    /// Takes in what the panes did since the last round.
    fn observe(&mut self, now: Instant, beat: bool) {
        let mut beats = Vec::new();
        let mut events = Vec::new();
        let ids: Vec<PaneId> = self.slots.keys().copied().collect();
        for id in ids {
            let (shown, seen) = self.watched(&self.slots[&id]);
            let Some(slot) = self.slots.get_mut(&id) else { continue };
            let mut emu = slot.pane.emulator();
            emu.flush_stale_sync();
            let signals = emu.take_signals();
            if signals.bell {
                events.push((id, Event::Bell));
            }
            if let Some(text) = signals.clipboard {
                events.push((id, Event::Clipboard(text)));
            }
            if beat {
                let (chars, sample) = emu.take_beat();
                if chars > 0 {
                    beats.push(Beat { pane: id, chars, sample });
                }
            }
            let fresh = emu.generation() != slot.generation;
            if fresh && (shown || slot.view.is_none() || now.duration_since(slot.viewed_at) >= PREVIEW) {
                slot.generation = emu.generation();
                slot.viewed_at = now;
                let view = emu.view();
                let same_size = slot.view.as_ref().is_some_and(|o| (o.cols, o.rows) == (view.cols, view.rows));
                slot.row_changed.resize(view.lines.len(), 0);
                for (y, line) in view.lines.iter().enumerate() {
                    if !same_size || slot.view.as_ref().is_none_or(|o| o.lines[y] != *line) {
                        slot.row_changed[y] = slot.generation;
                    }
                }
                slot.view = Some(view);
                if emu.title() != slot.info.title {
                    // Agents turn a spinner in their title. Clients only read a status and the
                    // topic from it, so the next picture of the spinner is no news to them.
                    let status = |title: &str| detect::detect(&slot.info.kind, title, &[]);
                    let topic = detect::topic(&slot.info.kind, emu.title(), &slot.info.cwd);
                    if status(emu.title()) != status(&slot.info.title) || topic != slot.info.topic {
                        self.version += 1;
                    }
                    (slot.info.title, slot.info.topic) = (emu.title().to_string(), topic);
                }
            }
            if beat && slot.info.exit_code.is_none() && slot.info.kind != Kind::Other {
                slot.judged_at = now;
                // Most agents are at rest most of the time: read a screen only if it has changed.
                let screen = match slot.verdict {
                    Some((generation, screen)) if generation == emu.generation() => screen,
                    _ => detect::detect(&slot.info.kind, emu.title(), &emu.bottom_text()),
                };
                slot.verdict = Some((emu.generation(), screen));
                let status = match (screen, slot.hinted) {
                    // Busy again, so the question is settled. The hook may have been faster
                    // than the screen, though.
                    (Some(Status::Working), Some(Status::Blocked)) if now.duration_since(slot.hinted_at) > HINT_LEAD => {
                        slot.hinted = None;
                        screen
                    }
                    (Some(Status::Working), _) => screen,
                    // Claude itself says that it waits; it knows better than we can read.
                    (_, Some(Status::Blocked)) => slot.hinted,
                    _ => screen.or(slot.hinted),
                };
                drop(emu);
                if slot.tracker.observe(status, seen, now) {
                    self.version += 1;
                    // The work of a Dot begins no conversation in Codex's records.
                    if slot.tracker.status() == Status::Working && !detect::takes_text(&slot.info.kind, &slot.pane.emulator().bottom_text()) {
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                        slot.turns.push(now);
                        let old = slot.turns.len().saturating_sub(40);
                        slot.turns.drain(..old);
                    }
                    match slot.tracker.status() {
                        Status::Blocked => events.push((id, Event::Blocked)),
                        Status::Done => events.push((id, Event::Done)),
                        _ => {}
                    }
                    if matches!(slot.tracker.status(), Status::Done | Status::Idle) {
                        slot.info.tool = None;
                    }
                }
            }
        }
        for (id, e) in events {
            self.broadcast(id, e);
        }
        if !beats.is_empty() {
            for c in self.clients.iter().filter(|c| c.attached) {
                let _ = c.tx.try_send(ServerMsg::Beat(beats.clone()));
            }
        }
    }

    /// Brings every client up to date, as far as it keeps up.
    fn send_all(&mut self) {
        if self.clients.iter().any(|c| c.attached && c.state_version != self.version) {
            self.publish();
            let state = self.state();
            for c in self.clients.iter_mut().filter(|c| c.attached && c.state_version != self.version) {
                if c.tx.try_send(ServerMsg::State(state.clone())).is_ok() {
                    c.state_version = self.version;
                }
            }
        }
        for c in self.clients.iter_mut().filter(|c| c.attached) {
            for (id, slot) in &self.slots {
                let Some(view) = &slot.view else { continue };
                let have = c.screens.get(id).copied().unwrap_or(0);
                if have == slot.generation {
                    continue;
                }
                let lines = view.lines.iter().enumerate().filter(|(y, _)| slot.row_changed[*y] > have).map(|(y, l)| (y as u16, l.clone())).collect();
                let update = ScreenUpdate { pane: *id, cols: view.cols, rows: view.rows, lines, cursor: view.cursor, modes: view.modes, offset: view.offset, history: view.history };
                match c.tx.try_send(ServerMsg::Screen(update)) {
                    Ok(()) => {
                        c.screens.insert(*id, slot.generation);
                    }
                    Err(TrySendError::Full(_)) => break,
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
        }
    }
}

/// Hands a text to several agents and submits it.
fn instruct(shared: &Shared, panes: Vec<PaneId>, text: &str) -> ServerMsg {
    let (mut sent, mut held, mut left) = (Vec::new(), Vec::new(), Vec::new());
    {
        let core = shared.core.lock();
        for id in panes {
            match core.listens(id) {
                Some(slot) => {
                    let modes = slot.pane.emulator().view().modes;
                    slot.pane.write(&crate::client::keys::encode_paste(text, modes));
                    sent.push(id);
                }
                None => left.push(id),
            }
        }
    }
    // Too close to a paste, Enter counts as part of it. In the meantime an agent may have
    // come up with a question, and Enter would be a yes.
    thread::sleep(Duration::from_millis(150));
    let core = shared.core.lock();
    sent.retain(|id| {
        let slot = core.listens(*id);
        if let Some(slot) = slot {
            slot.pane.write(b"\r");
        } else {
            held.push(*id);
        }
        slot.is_some()
    });
    ServerMsg::Prompted { sent, held, left }
}

/// Watches the process trees: which agent runs where, and what it costs.
fn scan(shared: Arc<Shared>) {
    let mut scanner = procs::Scanner::default();
    loop {
        let roots: Vec<(PaneId, u32)> = {
            let core = shared.core.lock();
            if core.stopping {
                return;
            }
            core.slots.iter().filter(|(_, s)| s.info.exit_code.is_none()).filter_map(|(id, s)| Some((*id, s.pane.pid()?))).collect()
        };
        if !roots.is_empty() {
            let usage = scanner.scan(&roots);
            {
                let mut core = shared.core.lock();
                for (id, u) in usage {
                    core.apply_usage(id, u);
                }
                core.version += 1;
            }
            keep::follow_codex(&shared);
        }
        keep::keep(&shared);
        // Look again soon after something started; agents take a moment to appear.
        let young = shared.core.lock().slots.values().any(|s| s.started.elapsed() < Duration::from_secs(5));
        thread::sleep(if young { SCAN / 3 } else { SCAN });
    }
}

impl Core {
    fn apply_usage(&mut self, id: PaneId, u: procs::Usage) {
        let Some(slot) = self.slots.get_mut(&id).filter(|s| s.info.exit_code.is_none()) else { return };
        (slot.info.cpu, slot.info.mem) = (u.cpu, u.mem);
        slot.process_start = u.started;
        slot.agent_start = u.agent.as_ref().map(|a| a.1);
        slot.wrapped = u.wrapped;
        let agent_argv = u.agent.map(|a| a.0).unwrap_or_default();
        slot.agent_argv = agent_argv.clone();
        if let Some(cwd) = u.cwd.filter(|c| !c.as_os_str().is_empty()) {
            slot.info.cwd = cwd.to_string_lossy().into_owned();
        }
        // A pane started as an agent stays one; a shell is whatever runs inside it.
        let base = procs::kind_of_command(&slot.info.argv).unwrap_or(Kind::Other);
        let kind = if base == Kind::Other { u.kind.unwrap_or(Kind::Other) } else { base };
        if kind == slot.info.kind {
            return;
        }
        slot.info.kind = kind.clone();
        slot.verdict = None; // another agent, another way to read the same screen
        slot.talk = match kind {
            Kind::Claude => Some(resume::conversation("claude", &agent_argv)).filter(|t| *t != Conversation::None).unwrap_or(Conversation::Unsure),
            Kind::Codex => resume::conversation("codex", &agent_argv),
            Kind::Agy => resume::conversation("agy", &agent_argv),
            Kind::Other => Conversation::None,
        };
        // It may be anything that calls itself an agent, and this will be an argument of a real one.
        if matches!(&slot.talk, Conversation::Known(id) if !resume::uuid(id)) {
            slot.talk = Conversation::Unsure;
        }
        slot.hinted = None;
        slot.info.tool = None;
        slot.info.subagents.clear();
        slot.tracker = Tracker::new(if kind == Kind::Other { Status::Shell } else { Status::Idle }, Instant::now());
        if slot.auto_name {
            let (argv, cwd) = (slot.info.argv.clone(), PathBuf::from(&slot.info.cwd));
            let name = self.default_name(id, &kind, &argv, &cwd);
            if let Some(slot) = self.slots.get_mut(&id) {
                slot.info.name = name;
            }
        }
    }
}
