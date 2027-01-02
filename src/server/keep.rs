//! Keeps a record of what is running, and brings it back after a stop or a crash.
use super::saved::{self, Left, Saved, Tab};
use super::*;
use crate::cli::environment;
use crate::lang::tr;
use crate::layout::{Dir, Node};
use crate::resume::{self, Conversation};
use std::path::Path;

/// When a machine shuts down, the agents often go first. So what has ended by itself is
/// not struck off right away: the server may be about to follow.
const DOUBT: Duration = Duration::from_secs(20);
/// But with programs coming and going all the time, not forever.
const PATIENCE: Duration = Duration::from_secs(90);
/// Agents begin and end their work all the time; that alone is written down this often.
const CALM: Duration = Duration::from_secs(10);
/// Twenty agents starting in the same instant only get into each other's way.
const SPACING: Duration = Duration::from_millis(150);
/// How long a process from the time before may take to leave.
const FAREWELL: Duration = Duration::from_secs(8);

#[derive(Default)]
pub struct Keeper {
    /// Off if the human does not want it, and once the last record is written.
    off: bool,
    last: String,
    /// The last record without what the agents were doing, and when it was written.
    shape: String,
    at: Option<Instant>,
}

impl Keeper {
    pub fn new(on: bool) -> Keeper {
        Keeper { off: !on, ..Keeper::default() }
    }
}

/// Writes down what is running, if it has changed.
pub(super) fn keep(shared: &Shared) {
    let mut keeper = shared.keeper.lock();
    if keeper.off {
        return;
    }
    let now = {
        let mut core = shared.core.lock();
        if core.stopping {
            return;
        }
        if let Some((first, last)) = core.ended {
            if last.elapsed() < DOUBT && first.elapsed() < PATIENCE {
                return;
            }
            core.ended = None;
        }
        core.record()
    };
    write(shared, &mut keeper, &now, false);
}

/// The last record, before everything is ended on purpose.
pub(super) fn finish(shared: &Shared) {
    let mut keeper = shared.keeper.lock();
    if !keeper.off {
        let now = shared.core.lock().record();
        write(shared, &mut keeper, &now, true);
        keeper.off = true;
    }
}

fn write(shared: &Shared, keeper: &mut Keeper, now: &Saved, last: bool) {
    let mut bare = now.clone();
    bare.tabs.iter_mut().flat_map(|t| &mut t.panes).for_each(|p| p.left = Left::Quiet);
    let (Ok(text), Ok(shape)) = (serde_json::to_string_pretty(now), serde_json::to_string(&bare)) else { return };
    let soon = last || shape != keeper.shape || keeper.at.is_none_or(|t| t.elapsed() >= CALM);
    if text != keeper.last && soon {
        match saved::store(&shared.dir, &text) {
            Ok(()) => (keeper.last, keeper.shape, keeper.at) = (text, shape, Some(Instant::now())),
            Err(e) => eprintln!("cannot save the session: {e}"),
        }
    }
}

impl Core {
    fn record(&self) -> Saved {
        let live = self.tabs.iter().filter(|t| self.building != Some(t.id)).filter_map(|t| {
            let panes: Vec<saved::Pane> = t.root.panes().iter().filter_map(|id| self.slots.get(id)?.record()).collect();
            let root = prune(&t.root, &|id| panes.iter().any(|p| p.id == id))?;
            Some(Tab { root, ..Tab::new(t, panes) })
        });
        Saved::new(live.chain(self.waiting.iter().cloned()).chain(self.kept.iter().cloned()).collect())
    }
}

impl Slot {
    fn record(&self) -> Option<saved::Pane> {
        let named = procs::kind_of_command(&self.info.argv).is_some();
        let found = self.info.kind != Kind::Other && !named;
        let wrapped = found && (self.wrapped || !self.info.argv.first().is_some_and(|p| procs::is_shell(p)));
        let agent = match self.info.kind {
            _ if wrapped => resume::other_agent(&self.info.argv),
            Kind::Claude => Some("claude".to_string()),
            Kind::Codex => Some("codex".to_string()),
            Kind::Agy => Some("agy".to_string()),
            Kind::Other => resume::other_agent(&self.info.argv),
        };
        // A finished command has nothing to come back for; an agent that broke has.
        if self.info.exit_code.is_some() && agent.is_none() {
            return None;
        }
        let own = !found || wrapped;
        let argv = agent.as_ref().map(|a| match own {
            true if self.private => resume::without_secrets(a, &self.info.argv),
            true => resume::essence(a, &self.info.argv),
            false => resume::found(a, &self.agent_argv),
        });
        let gist = self.info.gist.clone();
        let left = match self.tracker.status() {
            _ if agent.is_none() => Left::Quiet,
            Status::Working => Left::Working,
            Status::Blocked => Left::Asking(gist),
            Status::Done => Left::Unread(gist),
            _ => Left::Quiet,
        };
        Some(saved::Pane {
            id: self.info.id,
            name: (!self.auto_name).then(|| self.info.name.clone()),
            cwd: if own && agent.is_some() { self.launch.cwd.clone() } else { PathBuf::from(&self.info.cwd) },
            inside: !own || (wrapped && agent.is_none()),
            agent,
            argv: argv.unwrap_or_default(),
            talk: if wrapped { Conversation::None } else { self.talk.clone() },
            left,
            process: self.pane.pid().zip(self.process_start),
            tries: 0,
        })
    }
}

fn prune(n: &Node, ok: &impl Fn(PaneId) -> bool) -> Option<Node> {
    n.panes().into_iter().filter(|id| !ok(*id)).try_fold(n.clone(), |n, id| n.remove(id))
}

fn renumber(n: &Node, new: &HashMap<PaneId, PaneId>) -> Node {
    match n {
        Node::Leaf(id) => Node::Leaf(new.get(id).copied().unwrap_or(*id)),
        Node::Split { dir, ratio, a, b } => Node::Split { dir: *dir, ratio: *ratio, a: Box::new(renumber(a, new)), b: Box::new(renumber(b, new)) },
    }
}

/// Reads what was running before. It is started when someone opens the screen, not for
/// the sake of a command such as `sng ls`.
pub fn recall(dir: &Path) -> Vec<Tab> {
    saved::put_aside(dir);
    saved::load(dir).tabs
}

pub(super) fn restore(shared: Arc<Shared>) {
    // Agents draw for the size they find, so wait until somebody has told us theirs.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) && !shared.core.lock().clients.iter().any(|c| c.area.0 > 0) {
        thread::sleep(Duration::from_millis(10));
    }
    let all = shared.core.lock().waiting.clone();
    let mut trouble = Vec::new();
    for tab in &all {
        if shared.core.lock().stopping {
            return;
        }
        let rest = revive(&shared, tab, &all, &mut trouble);
        let mut core = shared.core.lock();
        core.building = None;
        if !core.waiting.is_empty() {
            core.waiting.remove(0);
        }
        core.kept.extend(rest);
        core.version += 1;
    }
    if !trouble.is_empty() {
        let text = format!("{}: {}", tr("could not bring back", "再開できませんでした"), trouble.join(", "));
        let core = shared.core.lock();
        for c in core.clients.iter().filter(|c| c.attached) {
            let _ = c.tx.try_send(ServerMsg::Error(text.clone()));
        }
    }
}

/// Starts one tab again. Returns what could not be started, for another time.
fn revive(shared: &Arc<Shared>, tab: &Tab, all: &[Tab], trouble: &mut Vec<String>) -> Option<Tab> {
    let mut new: HashMap<PaneId, PaneId> = HashMap::new();
    let mut place: Option<(PaneId, TabId)> = None;
    let mut left_out = Vec::new();
    for id in tab.root.panes() {
        let Some(p) = tab.panes.iter().find(|p| p.id == id) else { continue };
        let who = || {
            p.name.clone().unwrap_or_else(|| {
                let folder = p.cwd.file_name().unwrap_or(p.cwd.as_os_str()).to_string_lossy();
                format!("{}:{folder}", p.agent.as_deref().unwrap_or("shell"))
            })
        };
        match start_again(shared, p, all, place.map(|x| x.0)) {
            Ok((pane, t, note)) => {
                new.insert(id, pane);
                place.get_or_insert((pane, t));
                shared.core.lock().building = Some(t);
                if let Some(note) = note {
                    trouble.push(format!("{} ({note})", who()));
                }
            }
            Err(e) => {
                trouble.push(format!("{} ({e:#})", who()));
                left_out.push(saved::Pane { tries: p.tries + 1, ..p.clone() });
            }
        }
    }
    if let Some((_, t)) = place {
        let mut core = shared.core.lock();
        let live = |id: PaneId| new.get(&id).is_some_and(|n| core.slots.contains_key(n));
        let root = prune(&tab.root, &live).map(|r| renumber(&r, &new));
        let of = |id: PaneId| new.get(&id).copied().filter(|n| core.slots.contains_key(n));
        let (focus, zoom) = (of(tab.focus), tab.zoom.and_then(of));
        if let (Some(root), Some(t)) = (root, core.tab(t)) {
            (t.focus, t.zoom) = (focus.unwrap_or(root.panes()[0]), zoom.filter(|_| root.panes().len() > 1));
            t.root = root;
        }
        core.arrange(t);
    }
    left_out.retain(|p| p.tries < saved::TRIES);
    let root = prune(&tab.root, &|id| left_out.iter().any(|p| p.id == id)).filter(|_| !left_out.is_empty())?;
    Some(Tab { root, focus: tab.focus, zoom: None, panes: left_out })
}

/// Returns the new pane, and what to say when it has a shell in place of the agent.
fn start_again(shared: &Arc<Shared>, p: &saved::Pane, all: &[Tab], beside: Option<PaneId>) -> Result<(PaneId, TabId, Option<String>)> {
    if !p.cwd.is_dir() {
        bail!("{}: {}", tr("its folder is gone", "フォルダがありません"), p.cwd.display());
    }
    let argv = match &p.agent {
        Some(agent) => {
            let Some(argv) = resume::checked(agent, &p.argv) else { bail!("{}", tr("not an agent", "エージェントではありません")) };
            await_leave(p, agent)?;
            thread::sleep(SPACING);
            resume::revive(agent, &argv, &p.talk, !Tab::crowded(all, p))
        }
        None => Vec::new(),
    };
    let mut note = (p.inside && p.agent.is_none()).then(|| tr("its agent ran inside another command; start it yourself", "エージェントが別のコマンドの中で動いていたので、自分で起動してください").to_string());
    let spec = SpawnSpec { argv, cwd: Some(p.cwd.clone()), name: p.name.clone(), split: beside.map(|b| (b, Dir::Right)), env: environment(), private: false };
    let mut core = shared.core.lock();
    if core.stopping {
        bail!("stopping");
    }
    let (pane, tab) = match spawn(shared, &mut core, spec.clone()) {
        // A shell may know commands that are not in our PATH, such as an alias.
        Err(e) if p.inside && p.agent.is_some() => {
            note = Some(format!("{e:#}"));
            spawn(shared, &mut core, SpawnSpec { argv: Vec::new(), ..spec })?
        }
        started => started?,
    };
    if let Some(slot) = core.slots.get_mut(&pane).filter(|_| p.agent.is_some() && note.is_none()) {
        slot.talk = p.talk.clone();
        // Put those in line who were cut off, or have an answer nobody has read.
        let gist = match &p.left {
            Left::Quiet => None,
            Left::Unread(gist) => Some(gist.clone()),
            Left::Working => Some(tr("stopped in the middle of its work", "作業の途中で止まりました").to_string()),
            Left::Asking(what) => Some(format!("{}: {what}", tr("stopped while asking", "確認の途中で止まりました"))),
        };
        if let Some(gist) = gist {
            slot.info.gist = gist;
            slot.tracker.set(Status::Done, Instant::now());
        }
    }
    Ok((pane, tab, note))
}

/// The same conversation must not go on in two places. Waits a little for an agent from
/// the time before, and refuses if somebody has it open.
fn await_leave(p: &saved::Pane, agent: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        let mut sys = sysinfo::System::new();
        let what = sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always).without_tasks();
        sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, what);
        let old = p.process.is_some_and(|(pid, begun)| sys.process(sysinfo::Pid::from_u32(pid)).is_some_and(|x| x.start_time() == begun));
        let open = sys.processes().values().any(|x| {
            let argv: Vec<String> = x.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect();
            matches!(&p.talk, Conversation::Known(id) if argv.iter().any(|a| a.split('=').next_back() == Some(id))) && resume::is_agent(agent, &argv)
        });
        if !old && !open {
            return Ok(());
        }
        if start.elapsed() > FAREWELL || (open && !old) {
            bail!("{}", tr("it is open somewhere else", "別の場所で開いています"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Asks Codex's records which conversations its panes are having.
pub(super) fn follow_codex(shared: &Shared) {
    let (ids, seats): (Vec<PaneId>, Vec<codex::Seat>) = {
        let core = shared.core.lock();
        let here = core.slots.values().filter(|s| s.info.kind == Kind::Codex && s.info.exit_code.is_none());
        here.filter_map(|s| {
            let var = |k: &str| s.launch.env.iter().find(|(n, _)| n == k).map(|(_, v)| PathBuf::from(v));
            let home = var("CODEX_HOME").unwrap_or_else(|| var("HOME").or(var("USERPROFILE")).unwrap_or_else(crate::paths::home).join(".codex"));
            let known = if let Conversation::Known(id) = &s.talk { Some(id.clone()) } else { None };
            // Codex can be told to work elsewhere than where it was started.
            let elsewhere = s.agent_argv.windows(2).find(|w| w[0] == "-C" || w[0] == "--cd").map(|w| w[1].clone());
            let cwd = PathBuf::from(&s.info.cwd).join(elsewhere.unwrap_or_default());
            Some((s.info.id, codex::Seat { home, cwd, started: s.agent_start?, turns: s.turns.clone(), known }))
        })
        .unzip()
    };
    if seats.is_empty() {
        return;
    }
    let found = codex::find(&seats);
    let mut core = shared.core.lock();
    for (id, f) in ids.into_iter().zip(found) {
        if let (Some(f), Some(s)) = (f, core.slots.get_mut(&id)) {
            s.talk = match f {
                codex::Found::One(id) => Conversation::Known(id),
                codex::Found::Unclear => Conversation::Unsure,
            };
        }
    }
}

/// A record made from the outside, of a server that keeps none.
pub fn from_state(state: &State) -> Saved {
    let tabs = state.tabs.iter().filter_map(|t| {
        let of = |id: PaneId| state.panes.iter().find(|p| p.id == id && p.exit_code.is_none());
        let panes: Vec<saved::Pane> = t.root.panes().into_iter().filter_map(of).map(|p| {
            let found = p.kind != Kind::Other && procs::kind_of_command(&p.argv).is_none();
            let wrapped = found && !p.argv.first().is_some_and(|p| procs::is_shell(p));
            let agent = match p.kind {
                _ if wrapped => None,
                Kind::Claude => Some("claude".to_string()),
                Kind::Codex => Some("codex".to_string()),
                Kind::Agy => Some("agy".to_string()),
                Kind::Other => resume::other_agent(&p.argv),
            };
            let talk = agent.as_ref().map_or(Conversation::None, |a| match resume::conversation(a, &p.argv) {
                Conversation::None => Conversation::Unsure,
                t => t,
            });
            let argv = agent.as_ref().map(|a| resume::essence(a, &p.argv)).unwrap_or_default();
            saved::Pane { id: p.id, name: Some(p.name.clone()), cwd: PathBuf::from(&p.cwd), agent, argv, talk, left: Left::Quiet, process: None, tries: 0, inside: found }
        }).collect();
        let root = prune(&t.root, &|id| panes.iter().any(|p| p.id == id))?;
        Some(Tab { root, ..Tab::new(t, panes) })
    });
    Saved::new(tabs.collect())
}
