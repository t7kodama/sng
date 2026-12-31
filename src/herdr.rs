//! Moving in from herdr: its tabs, splits and folders, and every agent with its
//! conversation. herdr's own files are only read, so the way back stays open.
use crate::cli::environment;
use crate::client::conn::Conn;
use crate::client::lang::{self, tr};
use crate::config::Config;
use crate::gfx::buffer::{fit, width};
use crate::layout::Dir;
use crate::paths;
use crate::proto::*;
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// The newest format of `session.json` we know.
const VERSION: u32 = 3;
/// Twenty agents starting in the same instant only get into each other's way.
const SPACING: Duration = Duration::from_millis(150);
/// How long agents may take to save and leave after herdr has been stopped.
const FAREWELL: Duration = Duration::from_secs(12);

// ---------------------------------------------------------------- what herdr has saved

#[derive(Debug, Deserialize)]
struct Saved {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    workspaces: Vec<Workspace>,
}

#[derive(Debug, Deserialize)]
struct Workspace {
    id: Option<String>,
    custom_name: Option<String>,
    #[serde(default)]
    public_pane_numbers: HashMap<u32, usize>,
    tabs: Vec<Tab>,
}

#[derive(Debug, Deserialize)]
struct Tab {
    custom_name: Option<String>,
    layout: Layout,
    panes: HashMap<u32, Pane>,
    #[serde(default)]
    zoomed: bool,
    focused: Option<u32>,
}

#[derive(Debug, Deserialize)]
enum Layout {
    Pane(u32),
    Split { direction: Direction, ratio: f32, first: Box<Layout>, second: Box<Layout> },
}

#[derive(Debug, Deserialize)]
enum Direction {
    Horizontal,
    Vertical,
}

#[derive(Debug, Deserialize)]
struct Pane {
    cwd: PathBuf,
    label: Option<String>,
    agent_name: Option<String>,
    managed_agent_kind: Option<String>,
    agent_session: Option<Session>,
    agent_resume: Option<Resume>,
}

#[derive(Clone, Debug, Deserialize)]
struct Session {
    agent: String,
    value: String,
}

/// A command an agent has asked to be resumed with.
#[derive(Debug, Deserialize)]
struct Resume {
    agent: String,
    argv: Vec<String>,
}

fn parse(text: &str) -> Result<Saved> {
    let broken = "herdr's session.json cannot be read";
    let mut v: serde_json::Value = serde_json::from_str(text).context(broken)?;
    // Before there were tabs, a workspace was what a tab is now.
    for w in v["workspaces"].as_array_mut().into_iter().flatten() {
        if w.get("tabs").is_none() {
            let mut tab = w.clone();
            let name = tab.as_object_mut().and_then(|t| t.remove("custom_name"));
            *w = serde_json::json!({ "custom_name": name, "tabs": [tab] });
        }
    }
    let saved: Saved = serde_json::from_value(v).context(broken)?;
    if saved.version > VERSION {
        bail!("this herdr saves its sessions in a newer format ({}) than sng knows ({VERSION})", saved.version);
    }
    Ok(saved)
}

// ---------------------------------------------------------------- what a running herdr knows

/// An agent that is running right now. Without herdr's integration, its file shows such a
/// pane as a plain shell.
#[derive(Clone, Debug, Deserialize)]
struct Live {
    pane_id: String,
    agent: Option<String>,
    agent_status: Option<String>,
    agent_session: Option<Session>,
    name: Option<String>,
}

fn parse_live(text: &str) -> Result<Vec<Live>> {
    #[derive(Deserialize)]
    struct Answer {
        result: Agents,
    }
    #[derive(Deserialize)]
    struct Agents {
        agents: Vec<Live>,
    }
    Ok(serde_json::from_str::<Answer>(text).context("unexpected answer from `herdr agent list`")?.result.agents)
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
struct Area {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

/// A split as herdr describes it to others: the area it divides, and how.
#[derive(Clone, Debug, Deserialize)]
struct Cut {
    direction: String,
    ratio: f32,
    rect: Area,
}

/// Reads `herdr api snapshot`. The file is written now and then; this is how things are.
fn parse_snapshot(text: &str) -> Result<(Saved, Vec<Live>)> {
    #[derive(Deserialize)]
    struct Answer {
        result: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        snapshot: Snapshot,
    }
    #[derive(Deserialize)]
    struct Snapshot {
        workspaces: Vec<Space>,
        tabs: Vec<Sheet>,
        layouts: Vec<Arrangement>,
        panes: Vec<Place>,
        agents: Vec<Live>,
    }
    #[derive(Deserialize)]
    struct Space {
        workspace_id: String,
        label: Option<String>,
    }
    #[derive(Deserialize)]
    struct Sheet {
        tab_id: String,
        number: usize,
        label: Option<String>,
    }
    #[derive(Deserialize)]
    struct Arrangement {
        tab_id: String,
        workspace_id: String,
        area: Area,
        zoomed: bool,
        focused_pane_id: Option<String>,
        panes: Vec<Spot>,
        splits: Vec<Cut>,
    }
    #[derive(Deserialize)]
    struct Spot {
        pane_id: String,
        rect: Area,
    }
    #[derive(Deserialize)]
    struct Place {
        pane_id: String,
        cwd: PathBuf,
        label: Option<String>,
    }
    let s = serde_json::from_str::<Answer>(text).context("unexpected answer from `herdr api snapshot`")?.result.snapshot;
    let number = |public: &str| public.rsplit(":p").next().and_then(|n| n.parse::<u32>().ok());
    let mut workspaces = Vec::new();
    for w in s.workspaces {
        let mut tabs = Vec::new();
        for l in s.layouts.iter().filter(|l| l.workspace_id == w.workspace_id) {
            let spots: Vec<(u32, Area)> = l.panes.iter().filter_map(|p| Some((number(&p.pane_id)?, p.rect))).collect();
            let Some(layout) = rebuild(l.area, &spots, &l.splits) else { continue };
            let mut panes = HashMap::new();
            for p in s.panes.iter().filter(|p| l.panes.iter().any(|x| x.pane_id == p.pane_id)) {
                let agent_name = s.agents.iter().find(|a| a.pane_id == p.pane_id).and_then(|a| a.name.clone());
                let pane = Pane { cwd: p.cwd.clone(), label: p.label.clone(), agent_name, managed_agent_kind: None, agent_session: None, agent_resume: None };
                panes.extend(number(&p.pane_id).map(|n| (n, pane)));
            }
            let sheet = s.tabs.iter().find(|t| t.tab_id == l.tab_id);
            // Unnamed tabs go by their number.
            let custom_name = sheet.and_then(|t| t.label.clone().filter(|x| *x != t.number.to_string()));
            tabs.push(Tab { custom_name, layout, panes, zoomed: l.zoomed, focused: l.focused_pane_id.as_deref().and_then(number) });
        }
        // And unnamed workspaces by the folder of their first pane.
        let folder = tabs.first().and_then(|t: &Tab| t.panes.get(leaves(&t.layout).first()?)).and_then(|p| p.cwd.file_name()).map(|n| n.to_string_lossy().into_owned());
        let custom_name = w.label.filter(|l| Some(l) != folder.as_ref());
        workspaces.push(Workspace { id: Some(w.workspace_id), custom_name, public_pane_numbers: HashMap::new(), tabs });
    }
    Ok((Saved { version: VERSION, workspaces }, s.agents))
}

/// The tree behind a set of rectangles.
fn rebuild(area: Area, panes: &[(u32, Area)], cuts: &[Cut]) -> Option<Layout> {
    let (first, rest) = panes.split_first()?;
    if rest.is_empty() {
        return Some(Layout::Pane(first.0));
    }
    let cut = cuts.iter().find(|c| c.rect == area);
    let down = cut.is_some_and(|c| c.direction == "down");
    let ratio = cut.map_or(0.5, |c| c.ratio);
    let direction = if down { Direction::Vertical } else { Direction::Horizontal };
    let (from, size) = if down { (area.y, area.height) } else { (area.x, area.width) };
    let span = |r: &Area| if down { (r.y, r.y + r.height) } else { (r.x, r.x + r.width) };
    let clean = |at: &u16| panes.iter().all(|p| span(&p.1).1 <= *at || span(&p.1).0 >= *at);
    let ideal = from as f32 + size as f32 * ratio;
    let edges = panes.iter().map(|p| span(&p.1).0).filter(|at| *at > from).filter(clean);
    let at = cut.and(edges.min_by(|a, b| (*a as f32 - ideal).abs().total_cmp(&(*b as f32 - ideal).abs())));
    let Some(at) = at else {
        // It does not add up: keep everyone, one after the other.
        return Some(Layout::Split { direction, ratio, first: Box::new(Layout::Pane(first.0)), second: Box::new(rebuild(area, rest, &[])?) });
    };
    let (a, b): (Vec<_>, Vec<_>) = panes.iter().partition(|p| span(&p.1).1 <= at);
    let part = |from: u16, to: u16| if down { Area { y: from, height: to - from, ..area } } else { Area { x: from, width: to - from, ..area } };
    let (first, second) = (rebuild(part(from, at), &a, cuts)?, rebuild(part(at, from + size), &b, cuts)?);
    Some(Layout::Split { direction, ratio, first: Box::new(first), second: Box::new(second) })
}

// ---------------------------------------------------------------- what to do about it

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// Goes on with exactly this conversation.
    Resume(String),
    /// The latest conversation in this folder; there is only one agent of its kind.
    Latest,
    /// Several could be meant: the agent shows its own list to choose from.
    Choose,
    /// An agent we do not know how to resume.
    Unknown,
    Shell,
}

#[derive(Clone, Debug, PartialEq)]
struct Move {
    /// herdr's number for the pane, and its public name such as `w1:p2`.
    id: u32,
    public: String,
    cwd: PathBuf,
    name: Option<String>,
    agent: Option<String>,
    what: What,
    argv: Vec<String>,
    working: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Plan {
    Leaf(Move),
    Split { dir: Dir, ratio: f32, a: Box<Plan>, b: Box<Plan> },
}

impl Plan {
    fn moves(&self) -> Vec<&Move> {
        match self {
            Plan::Leaf(m) => vec![m],
            Plan::Split { a, b, .. } => a.moves().into_iter().chain(b.moves()).collect(),
        }
    }

    /// Without the panes that do not pass; a sibling takes over their room.
    fn keep(self, ok: &mut impl FnMut(&Move) -> bool) -> Option<Plan> {
        match self {
            Plan::Leaf(m) => ok(&m).then_some(Plan::Leaf(m)),
            Plan::Split { dir, ratio, a, b } => match (a.keep(ok), b.keep(ok)) {
                (Some(a), Some(b)) => Some(Plan::Split { dir, ratio, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PlannedTab {
    root: Plan,
    focus: Option<u32>,
    zoomed: bool,
}

/// The command that continues a conversation, as each agent wants it.
fn resume(agent: &str, id: &str) -> Option<Vec<String>> {
    // It becomes an argument: never let it pass for an option.
    if id.is_empty() || id.len() > 4096 || id.starts_with('-') || id.chars().any(char::is_control) {
        return None;
    }
    let argv = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
    match agent {
        "claude" | "devin" | "droid" | "hermes" | "qodercli" | "qwen" | "grok" => argv(&[agent, "--resume", id]),
        "codex" => argv(&["codex", "resume", id]),
        "copilot" | "omp" => argv(&[agent, &format!("--resume={id}")]),
        "kimi" | "pi" | "opencode" | "kilo" => argv(&[agent, "--session", id]),
        "mastracode" => argv(&["mastracode", "--thread", id]),
        "cursor" => argv(&[if cfg!(windows) { "cursor-agent.cmd" } else { "cursor-agent" }, "--resume", id]),
        "agy" => argv(&["agy", "--conversation", id]),
        "letta" => match id.strip_prefix("default:") {
            Some("") => None,
            Some(agent) => argv(&["letta", "--conversation", "default", "--agent", agent]),
            None => argv(&["letta", "--conversation", id]),
        },
        _ => None,
    }
}

/// What to run when the agent is known, but not its conversation.
fn without_id(agent: &str, alone: bool) -> Option<Vec<String>> {
    let argv = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
    match (agent, alone) {
        ("claude", true) => argv(&["claude", "--continue"]),
        ("claude", false) => argv(&["claude", "--resume"]),
        ("codex", true) => argv(&["codex", "resume", "--last"]),
        ("codex", false) => argv(&["codex", "resume"]),
        _ => None,
    }
}

/// A command from herdr's file, if it is the harmless kind herdr itself would run.
fn is_plain(argv: &[String]) -> bool {
    let plain = |c: &String| !c.is_empty() && !c.starts_with('-') && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
    argv.first().is_some_and(plain) && argv.len() <= 64 && !argv.iter().any(|a| a.chars().any(char::is_control))
}

fn plan(saved: &Saved, live: &[Live]) -> Vec<PlannedTab> {
    // Who sits where decides whether "the latest conversation here" is a safe guess.
    let mut crowd: HashMap<(String, PathBuf), usize> = HashMap::new();
    let mut tabs = Vec::new();
    for w in &saved.workspaces {
        for (n, t) in w.tabs.iter().enumerate() {
            let title = match (&w.custom_name, &t.custom_name, w.tabs.len()) {
                (Some(w), Some(t), _) => Some(format!("{w}/{t}")),
                (Some(w), None, 1) => Some(w.clone()),
                (Some(w), None, _) => Some(if n == 0 { w.clone() } else { format!("{w}/{}", n + 1) }),
                (None, t, _) => t.clone(),
            };
            let first = leaves(&t.layout).first().copied();
            let mut draft = |id: u32| {
                let p = t.panes.get(&id)?;
                let public = format!("{}:p{}", w.id.as_deref().unwrap_or_default(), w.public_pane_numbers.get(&id).copied().unwrap_or(id as usize));
                let now = live.iter().find(|l| l.pane_id == public);
                let session = p.agent_session.as_ref().or(now.and_then(|l| l.agent_session.as_ref()));
                let agent = session.map(|s| s.agent.clone()).or(p.agent_resume.as_ref().map(|r| r.agent.clone())).or(now.and_then(|l| l.agent.clone())).or(p.managed_agent_kind.clone());
                if let Some(a) = &agent {
                    *crowd.entry((a.clone(), p.cwd.clone())).or_default() += 1;
                }
                let known = session.and_then(|s| Some((s.value.clone(), resume(&s.agent, &s.value)?)));
                let told = p.agent_resume.as_ref().filter(|r| is_plain(&r.argv)).map(|r| (r.argv.join(" "), r.argv.clone()));
                let (what, argv) = match (known.or(told), &agent) {
                    (Some((id, argv)), _) => (What::Resume(id), argv),
                    (None, Some(_)) => (What::Latest, Vec::new()), // settled below
                    (None, None) => (What::Shell, Vec::new()),
                };
                let name = p.label.clone().or(p.agent_name.clone()).or(title.clone().filter(|_| Some(id) == first));
                let working = now.is_some_and(|l| l.agent_status.as_deref() == Some("working"));
                Some(Move { id, public, cwd: p.cwd.clone(), name, agent, what, argv, working })
            };
            if let Some(root) = shape(&t.layout, &mut draft) {
                tabs.push(PlannedTab { root, focus: t.focused, zoomed: t.zoomed });
            }
        }
    }
    let mut taken = HashSet::new();
    for t in &mut tabs {
        settle(&mut t.root, &crowd, &mut taken);
    }
    tabs
}

fn leaves(l: &Layout) -> Vec<u32> {
    match l {
        Layout::Pane(id) => vec![*id],
        Layout::Split { first, second, .. } => leaves(first).into_iter().chain(leaves(second)).collect(),
    }
}

fn shape(l: &Layout, draft: &mut impl FnMut(u32) -> Option<Move>) -> Option<Plan> {
    match l {
        Layout::Pane(id) => draft(*id).map(Plan::Leaf),
        Layout::Split { direction, ratio, first, second } => {
            let dir = if matches!(direction, Direction::Horizontal) { Dir::Right } else { Dir::Down };
            match (shape(first, draft), shape(second, draft)) {
                (Some(a), Some(b)) => Some(Plan::Split { dir, ratio: *ratio, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            }
        }
    }
}

/// Decides about agents whose conversation is not known, and sees to it that no
/// conversation is opened twice.
fn settle(p: &mut Plan, crowd: &HashMap<(String, PathBuf), usize>, taken: &mut HashSet<Vec<String>>) {
    match p {
        Plan::Split { a, b, .. } => {
            settle(a, crowd, taken);
            settle(b, crowd, taken);
        }
        Plan::Leaf(m) => {
            if let (What::Latest, Some(agent)) = (&m.what, &m.agent) {
                let alone = crowd.get(&(agent.clone(), m.cwd.clone())).copied() == Some(1);
                (m.what, m.argv) = match without_id(agent, alone) {
                    Some(argv) => (if alone { What::Latest } else { What::Choose }, argv),
                    None => (What::Unknown, Vec::new()),
                };
            }
            if matches!(m.what, What::Resume(_)) && !taken.insert(m.argv.clone()) {
                (m.what, m.argv) = (What::Shell, Vec::new());
            }
        }
    }
}

// ---------------------------------------------------------------- finding herdr

fn config_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = var("XDG_CONFIG_HOME").or_else(|| if cfg!(windows) { var("APPDATA") } else { None });
    let fallback = if cfg!(windows) { paths::home().join("AppData").join("Roaming") } else { paths::home().join(".config") };
    base.unwrap_or(fallback).join("herdr")
}

fn session_file(session: Option<&str>) -> PathBuf {
    let dir = config_dir();
    session.map_or(dir.clone(), |s| dir.join("sessions").join(s)).join("session.json")
}

/// Whether herdr has left something that could be moved. A herdr that has just been
/// started may not have written its file yet; then there is no hint, but moving works.
pub fn has_sessions() -> bool {
    std::fs::read_to_string(session_file(None)).ok().and_then(|t| parse(&t).ok()).is_some_and(|s| !s.workspaces.is_empty())
}

struct Herdr {
    session: Option<String>,
}

impl Herdr {
    fn ask(&self, args: &[&str]) -> Result<String> {
        let mut c = Command::new("herdr");
        if let Some(s) = &self.session {
            c.args(["--session", s]);
        }
        let out = c.args(args).output().context("cannot run `herdr`")?;
        if !out.status.success() {
            bail!("`herdr {}`: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn is_running(&self) -> bool {
        #[derive(Deserialize)]
        struct Sessions {
            sessions: Vec<One>,
        }
        #[derive(Deserialize)]
        struct One {
            name: String,
            running: bool,
        }
        let name = self.session.as_deref().unwrap_or("default");
        let told = Command::new("herdr").args(["session", "list", "--json"]).output().ok();
        match told.and_then(|o| serde_json::from_slice::<Sessions>(&o.stdout).ok()) {
            Some(s) => s.sessions.iter().any(|s| s.name == name && s.running),
            // Not on the PATH: then any herdr at all is one too many.
            None => !processes(|name, _| name == "herdr").is_empty(),
        }
    }

    fn snapshot(&self) -> Result<(Saved, Vec<Live>)> {
        parse_snapshot(&self.ask(&["api", "snapshot"])?)
    }

    fn agents(&self) -> Result<Vec<Live>> {
        parse_live(&self.ask(&["agent", "list"])?)
    }

    /// The processes behind an agent.
    fn pids(&self, pane: &str) -> Vec<u32> {
        let told = self.ask(&["pane", "process-info", "--pane", pane]).ok();
        let v: serde_json::Value = told.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let list = v["result"]["process_info"]["foreground_processes"].as_array().cloned().unwrap_or_default();
        list.iter().filter_map(|p| p["pid"].as_u64()).map(|p| p as u32).collect()
    }

    fn stop(&self) -> Result<()> {
        let out = match &self.session {
            Some(s) => Command::new("herdr").args(["session", "stop", s]).output(),
            None => Command::new("herdr").args(["server", "stop"]).output(),
        };
        let out = out.context("cannot run `herdr`")?;
        let start = Instant::now();
        while self.is_running() {
            if start.elapsed() > FAREWELL {
                bail!("herdr does not stop: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }
}

/// Processes that match, by name (without `.exe`) and id.
fn processes(ok: impl Fn(&str, u32) -> bool) -> Vec<u32> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let name = |p: &sysinfo::Process| crate::server::procs::stem(&p.name().to_string_lossy());
    sys.processes().iter().filter(|(pid, p)| p.thread_kind().is_none() && ok(&name(p), pid.as_u32())).map(|(pid, _)| pid.as_u32()).collect()
}

// ---------------------------------------------------------------- the command

#[derive(Default)]
struct Options {
    session: Option<String>,
    dry_run: bool,
    yes: bool,
    agents_only: bool,
}

pub fn import(args: &[String]) -> Result<()> {
    let config = Config::load(&paths::config_file()).map_err(|e| anyhow!(e))?;
    lang::set(config.lang);
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--session" => o.session = Some(it.next().context("--session needs a name")?.clone()).filter(|s| s != "default"),
            "--dry-run" | "-n" => o.dry_run = true,
            "--yes" | "-y" => o.yes = true,
            "--agents-only" => o.agents_only = true,
            _ => bail!("unknown option `{a}`"),
        }
    }
    if o.session.as_ref().is_some_and(|s| s.contains(['/', '\\']) || s.starts_with('.')) {
        bail!("that is not the name of a herdr session");
    }
    run(&o)
}

fn run(o: &Options) -> Result<()> {
    let herdr = Herdr { session: o.session.clone() };
    let file = session_file(o.session.as_deref());
    let read = || -> Result<Saved> {
        let text = std::fs::read_to_string(&file).with_context(|| tr("no herdr session at {}", "herdr のセッションがありません: {}").replace("{}", &file.display().to_string()))?;
        parse(&text)
    };
    let running = herdr.is_running();
    let mut notes = Vec::new();
    let (saved, live) = match running.then(|| herdr.snapshot()) {
        Some(Ok(now)) => now,
        // An older herdr: its file has to do, and what it says about its agents.
        Some(Err(_)) => (
            read()?,
            herdr.agents().unwrap_or_else(|e| {
                println!("  ! {} ({e:#})", tr("herdr does not say which agents are running; some may show up as plain shells", "動作中のエージェントを herdr に確認できません。シェルとして扱われるものがあるかもしれません"));
                Vec::new()
            }),
        ),
        None => (read()?, Vec::new()),
    };
    let here = present();
    let mut tabs = select(plan(&saved, &live), o, &here, &mut notes);
    if tabs.is_empty() {
        notes.iter().for_each(|n| println!("  ! {n}"));
        println!("{}", tr("nothing to move", "移すものがありません"));
        return Ok(());
    }
    show(&tabs, &notes);
    if running {
        let busy = live.iter().filter(|l| l.agent_status.as_deref() == Some("working")).count();
        println!("\n{}", tr("herdr is running. It has to stop first: the same conversation must not go on in two places.\nStopping it ends everything in it.", "herdr は動作中です。同じ会話を 2 か所で動かさないため、先に herdr を止めます。\nherdr の中で動いているものは、すべて終了します。"));
        if busy > 0 {
            println!("{}", tr("{} agents are working right now and would be interrupted. Better wait for them.", "いま {} 体が作業中です。止めると中断されるので、終わるのを待つことを勧めます。").replace("{}", &busy.to_string()));
        }
    }
    if o.dry_run {
        return Ok(());
    }
    if running && ["HERDR_ENV", "HERDR_PANE_ID"].iter().any(|k| std::env::var_os(k).is_some()) {
        bail!("{}", tr("this terminal is inside herdr and would end with it; run the command in another one", "この端末は herdr の中にあり、herdr と一緒に終了します。別の端末で実行してください"));
    }
    if !o.yes {
        if !std::io::stdin().is_terminal() {
            bail!("{}", tr("add --yes to go on without being asked", "確認なしで進めるには --yes を付けてください"));
        }
        print!("\n{} [y/N] ", if running { tr("Stop herdr and move everything to sng?", "herdr を止めて、sng に移しますか？") } else { tr("Move everything to sng?", "sng に移しますか？") });
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes" | "はい") {
            println!("{}", tr("nothing was changed", "何も変更していません"));
            return Ok(());
        }
    }
    // Before anything ends, make sure that there is somewhere to go.
    let mut conn = Conn::open_or_start(&paths::runtime())?;
    if running {
        let pids: HashMap<String, Vec<u32>> = live.iter().map(|l| (l.pane_id.clone(), herdr.pids(&l.pane_id))).collect();
        println!("{}", tr("stopping herdr…", "herdr を止めています…"));
        herdr.stop()?;
        let left = farewell(&pids);
        // herdr has saved once more on its way out. Should that know less than what was
        // agreed on, the agreed plan stands.
        notes.clear();
        if let Ok(fresh) = read().map(|s| select(plan(&s, &live), o, &here, &mut notes)) {
            let agents = |t: &[PlannedTab]| t.iter().flat_map(|t| t.root.moves()).filter(|m| !m.argv.is_empty()).count();
            if agents(&fresh) >= agents(&tabs) {
                tabs = fresh;
            }
        }
        tabs.retain_mut(|t| {
            let kept = t.root.clone().keep(&mut |m| !left.contains(&m.public));
            kept.is_some_and(|k| {
                t.root = k;
                true
            })
        });
        for pane in &left {
            println!("  ! {}", tr("{} is still running outside herdr and was left alone", "{} は herdr の外でまだ動いているため、移しませんでした").replace("{}", pane));
        }
    }
    let total = tabs.iter().map(|t| t.root.moves().len()).sum::<usize>();
    let mut failed = Vec::new();
    for t in &tabs {
        open(&mut conn, t, &mut failed)?;
    }
    println!("{}", tr("moved {} — open them with `sng`", "{} 件を移しました — `sng` で開きます").replace("{}", &(total - failed.len()).to_string()));
    for f in &failed {
        println!("  ! {f}");
    }
    println!("{}", tr("To go back: `sng stop`, then `herdr`. Do not run both: herdr would open the same conversations again.", "元に戻すには `sng stop` のあと `herdr`。両方を同時に使わないでください（herdr が同じ会話を開きます）。"));
    Ok(())
}

/// Commands that already run in sng.
fn present() -> Vec<Vec<String>> {
    let state = Conn::open(&paths::runtime()).and_then(|mut c| c.request(ClientMsg::List));
    match state {
        Ok(ServerMsg::State(s)) => s.panes.into_iter().filter(|p| p.exit_code.is_none()).map(|p| p.argv).collect(),
        _ => Vec::new(),
    }
}

/// Leaves out what cannot or should not be moved, and says why.
fn select(tabs: Vec<PlannedTab>, o: &Options, here: &[Vec<String>], notes: &mut Vec<String>) -> Vec<PlannedTab> {
    let mut out = Vec::new();
    for t in tabs {
        let label = |m: &Move| m.name.clone().or(m.agent.clone()).unwrap_or_else(|| tr("shell", "シェル").into());
        // A tab whose agents are all here has been moved before, shells and all.
        let agents: Vec<Move> = t.root.moves().into_iter().filter(|m| matches!(m.what, What::Resume(_))).cloned().collect();
        let known = |m: &Move| matches!(m.what, What::Resume(_)) && here.contains(&m.argv);
        if !agents.is_empty() && agents.iter().all(&known) {
            notes.extend(agents.iter().map(|m| tr("{} is in sng already", "{} はすでに sng にあります").replace("{}", &label(m))));
            continue;
        }
        let root = t.root.keep(&mut |m| {
            if known(m) {
                notes.push(tr("{} is in sng already", "{} はすでに sng にあります").replace("{}", &label(m)));
                return false;
            }
            if o.agents_only && m.agent.is_none() {
                return false;
            }
            if !m.cwd.is_dir() {
                notes.push(format!("{}: {} ({})", label(m), tr("its folder is gone", "フォルダがありません"), m.cwd.display()));
                return false;
            }
            true
        });
        out.extend(root.map(|root| PlannedTab { root, ..t }));
    }
    let missing: HashSet<String> = out.iter().flat_map(|t| t.root.moves()).filter_map(|m| m.argv.first()).filter(|c| !crate::client::dialog::on_path(c)).cloned().collect();
    notes.extend(missing.iter().map(|c| tr("`{}` is not on the PATH here; those agents will not start", "`{}` がこの端末の PATH にありません。該当のエージェントは起動できません").replace("{}", c)));
    out
}

fn show(tabs: &[PlannedTab], notes: &[String]) {
    let home = paths::home().to_string_lossy().into_owned();
    let pad = |s: &str, w: usize| {
        let s = fit(s, w);
        let gap = w.saturating_sub(width(&s));
        s + &" ".repeat(gap)
    };
    let moves = tabs.iter().map(|t| t.root.moves().len()).sum::<usize>();
    println!("{}\n", tr("From herdr to sng: {} terminals in {} tabs", "herdr から sng へ: 端末 {} 個、タブ {} 個").replacen("{}", &moves.to_string(), 1).replacen("{}", &tabs.len().to_string(), 1));
    for (i, t) in tabs.iter().enumerate() {
        for (n, m) in t.root.moves().into_iter().enumerate() {
            let number = if n == 0 { format!("{:>3}", i + 1) } else { "  └".into() };
            let what = match &m.what {
                What::Resume(_) => tr("goes on with its conversation", "会話の続きから"),
                What::Latest => tr("latest conversation in this folder", "このフォルダの最新の会話から"),
                What::Choose => tr("you choose the conversation", "開いたあと、会話を一覧から選ぶ"),
                What::Unknown => tr("shell (cannot be resumed)", "シェル（再開方法が不明）"),
                What::Shell => tr("new shell", "新しいシェル"),
            };
            let cwd = m.cwd.to_string_lossy().replacen(&home, "~", 1);
            let busy = if m.working { tr("  ● working", "  ● 作業中") } else { "" };
            println!("{number} {} {} {} {cwd}{busy}", pad(m.name.as_deref().unwrap_or("-"), 20), pad(m.agent.as_deref().unwrap_or("-"), 8), pad(what, 34));
        }
    }
    for n in notes {
        println!("  ! {n}");
    }
}

/// Waits for the agents to leave. Returns the panes of those who do not.
fn farewell(pids: &HashMap<String, Vec<u32>>) -> Vec<String> {
    let start = Instant::now();
    loop {
        let all: HashSet<u32> = pids.values().flatten().copied().collect();
        let left: HashSet<u32> = processes(|_, pid| all.contains(&pid)).into_iter().collect();
        if left.is_empty() || start.elapsed() > FAREWELL {
            return pids.iter().filter(|(_, p)| p.iter().any(|x| left.contains(x))).map(|(k, _)| k.clone()).collect();
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Builds a tab: its first pane, then one split after the other, from the outside in.
fn open(conn: &mut Conn, t: &PlannedTab, failed: &mut Vec<String>) -> Result<()> {
    let first = t.root.moves()[0].clone();
    let (pane, tab) = start(conn, &first, None, failed)?;
    let mut ids = HashMap::from([(first.id, pane)]);
    let mut ratios = Vec::new();
    grow(conn, &t.root, pane, &mut Vec::new(), &mut ids, &mut ratios, failed)?;
    for (path, ratio) in ratios {
        conn.send(&ClientMsg::Ratio { tab, path, ratio })?;
    }
    if let Some(pane) = t.focus.and_then(|f| ids.get(&f)).or(Some(&pane)).copied() {
        conn.send(&ClientMsg::Focus { pane })?;
        if t.zoomed && ids.len() > 1 {
            conn.send(&ClientMsg::Zoom { pane })?;
        }
    }
    Ok(())
}

fn grow(conn: &mut Conn, p: &Plan, at: PaneId, path: &mut Vec<bool>, ids: &mut HashMap<u32, PaneId>, ratios: &mut Vec<(Vec<bool>, f32)>, failed: &mut Vec<String>) -> Result<()> {
    let Plan::Split { dir, ratio, a, b } = p else { return Ok(()) };
    let first = b.moves()[0].clone();
    let (new, _) = start(conn, &first, Some((at, *dir)), failed)?;
    ids.insert(first.id, new);
    ratios.push((path.clone(), *ratio));
    for (side, child, pane) in [(false, a, at), (true, b, new)] {
        path.push(side);
        grow(conn, child, pane, path, ids, ratios, failed)?;
        path.pop();
    }
    Ok(())
}

/// Starts one pane. An agent that cannot be started leaves a shell in its place, so that
/// the others keep theirs.
fn start(conn: &mut Conn, m: &Move, split: Option<(PaneId, Dir)>, failed: &mut Vec<String>) -> Result<(PaneId, TabId)> {
    let spec = SpawnSpec { argv: m.argv.clone(), cwd: Some(m.cwd.clone()), name: m.name.clone(), split, env: environment() };
    std::thread::sleep(if m.argv.is_empty() { Duration::ZERO } else { SPACING });
    let answer = match conn.request(ClientMsg::Spawn(spec.clone())) {
        Err(e) if !m.argv.is_empty() => {
            failed.push(format!("{}: {e:#}", m.argv.join(" ")));
            conn.request(ClientMsg::Spawn(SpawnSpec { argv: Vec::new(), ..spec }))
        }
        a => a,
    };
    match answer? {
        ServerMsg::Spawned { pane, tab } => Ok((pane, tab)),
        m => bail!("unexpected answer: {m:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = include_str!("../tests/data/herdr-session.json");

    fn live(rows: &[(&str, &str, &str)]) -> Vec<Live> {
        rows.iter().map(|(p, a, s)| Live { pane_id: p.to_string(), agent: Some(a.to_string()), agent_status: Some(s.to_string()), agent_session: None, name: None }).collect()
    }

    fn all(tabs: &[PlannedTab]) -> Vec<&Move> {
        tabs.iter().flat_map(|t| t.root.moves()).collect()
    }

    #[test]
    fn what_herdr_saves_is_understood() {
        // Written by herdr 0.9.5; only the folders were shortened.
        let tabs = plan(&parse(SAVED).unwrap(), &[]);
        assert_eq!(tabs.len(), 4);
        let Plan::Split { dir: Dir::Right, ratio, a, b } = &tabs[0].root else { panic!("{:?}", tabs[0]) };
        assert_eq!(*ratio, 0.5);
        let (claude, shell) = (a.moves()[0], b.moves()[0]);
        assert_eq!(claude.argv, ["claude", "--resume", "86caecbe-2500-4cbe-9be8-31abf5af538f"]);
        assert_eq!((claude.name.as_deref(), claude.public.as_str()), (Some("決済API"), "w1:p1"));
        assert_eq!((&shell.what, shell.argv.len(), &shell.name), (&What::Shell, 0, &None));
        assert_eq!(tabs[1].root.moves()[0].name.as_deref(), Some("決済API/ログ"));
        let Plan::Split { dir: Dir::Down, a, b, .. } = &tabs[3].root else { panic!("{:?}", tabs[3]) };
        assert_eq!((a.moves()[0].name.as_deref(), b.moves()[0].name.as_deref()), (Some("auth fix"), Some("worker")));
        assert_eq!(tabs[3].focus, Some(4));
    }

    #[test]
    fn a_running_herdr_knows_agents_its_file_does_not() {
        let saved = parse(SAVED).unwrap();
        assert_eq!(all(&plan(&saved, &[]))[3].what, What::Shell, "without the integration it looks like a shell");
        let tabs = plan(&saved, &live(&[("w2:p1", "codex", "working")]));
        let m = all(&tabs)[3];
        assert_eq!((m.agent.as_deref(), &m.what, m.working), (Some("codex"), &What::Latest, true));
        assert_eq!(m.argv, ["codex", "resume", "--last"]);
        // An answer as herdr gives it.
        let text = r#"{"id":"cli:agent:list","result":{"agents":[{"agent":"claude","agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"abc"},"agent_status":"idle","cwd":"/x","focused":true,"pane_id":"w1:p2","revision":1}],"type":"agent_list"}}"#;
        let tabs = plan(&saved, &parse_live(text).unwrap());
        assert_eq!(all(&tabs)[1].argv, ["claude", "--resume", "abc"]);
    }

    #[test]
    fn a_running_herdr_describes_itself() {
        // `herdr api snapshot` of 0.9.5, with a split inside a split and a zoomed pane.
        let (saved, live) = parse_snapshot(include_str!("../tests/data/herdr-snapshot.json")).unwrap();
        let tabs = plan(&saved, &live);
        assert_eq!(tabs.len(), 4);
        let Plan::Split { dir: Dir::Right, a, b, .. } = &tabs[0].root else { panic!("{:?}", tabs[0]) };
        let Plan::Split { dir: Dir::Down, a: b1, b: b2, .. } = &**b else { panic!("{b:?}") };
        let of = |p: &Plan| p.moves()[0].clone();
        assert_eq!((of(a).name.as_deref(), of(a).public.as_str()), (Some("決済API"), "w1:p1"));
        assert_eq!(of(a).argv, ["claude", "--resume", "86caecbe-2500-4cbe-9be8-31abf5af538f"]);
        assert_eq!((of(b1).name.as_deref(), of(b1).public.as_str(), of(b2).public.as_str()), (Some("補助"), "w1:p2", "w1:p4"));
        assert!(tabs[0].zoomed && tabs[0].focus == Some(of(a).id));
        assert_eq!(tabs[1].root.moves()[0].name.as_deref(), Some("決済API/ログ"));
        assert_eq!(tabs[2].root.moves()[0].name, None, "a label herdr made up from the folder is no name");
        let last = tabs[3].root.moves();
        assert_eq!((last[0].name.as_deref(), last[1].name.as_deref()), (Some("auth fix"), Some("worker")));
        assert!(parse_snapshot("{}").is_err());
    }

    #[test]
    fn a_layout_is_rebuilt_from_its_rectangles() {
        let r = |x, y, width, height| Area { x, y, width, height };
        // Three columns, made by splitting the left half again; the ratio is not exact.
        let panes = [(1, r(0, 0, 25, 40)), (2, r(25, 0, 25, 40)), (3, r(50, 0, 50, 40))];
        let splits = [Cut { direction: "right".into(), ratio: 0.51, rect: r(0, 0, 100, 40) }, Cut { direction: "right".into(), ratio: 0.5, rect: r(0, 0, 50, 40) }];
        let Layout::Split { first, second, ratio, .. } = rebuild(r(0, 0, 100, 40), &panes, &splits).unwrap() else { panic!() };
        assert_eq!((leaves(&first), leaves(&second), ratio), (vec![1, 2], vec![3], 0.51));
        // Whatever comes, nobody gets lost.
        assert_eq!(leaves(&rebuild(r(0, 0, 100, 40), &panes, &[]).unwrap()), [1, 2, 3]);
        assert!(rebuild(r(0, 0, 9, 9), &[], &[]).is_none());
    }

    fn one_folder(panes: &str) -> Saved {
        let ids: Vec<u32> = (1..=panes.matches("cwd").count() as u32).collect();
        let layout = ids.iter().skip(1).fold("{\"Pane\":1}".to_string(), |l, id| format!(r#"{{"Split":{{"direction":"Horizontal","ratio":0.3,"first":{l},"second":{{"Pane":{id}}}}}}}"#));
        parse(&format!(r#"{{"version":3,"workspaces":[{{"id":"w1","custom_name":null,"identity_cwd":"/p","tabs":[{{"layout":{layout},"panes":{panes},"zoomed":false}}]}}]}}"#)).unwrap()
    }

    #[test]
    fn it_never_guesses_between_two_conversations() {
        let s = one_folder(r#"{"1":{"cwd":"/p"},"2":{"cwd":"/p"},"3":{"cwd":"/q"}}"#);
        let tabs = plan(&s, &live(&[("w1:p1", "claude", "idle"), ("w1:p2", "claude", "idle"), ("w1:p3", "claude", "idle")]));
        let m = all(&tabs);
        assert_eq!((m[0].argv.as_slice(), &m[0].what), (&["claude".to_string(), "--resume".into()][..], &What::Choose));
        assert_eq!(m[2].argv, ["claude", "--continue"]);
        // Nor when one of them is known: the latest one could be that.
        let s = one_folder(r#"{"1":{"cwd":"/p","agent_session":{"source":"herdr:claude","agent":"claude","kind":"id","value":"a"}},"2":{"cwd":"/p"}}"#);
        assert_eq!(all(&plan(&s, &live(&[("w1:p2", "claude", "idle")])))[1].what, What::Choose);
    }

    #[test]
    fn one_conversation_is_opened_once() {
        let session = r#""agent_session":{"source":"herdr:claude","agent":"claude","kind":"id","value":"same"}"#;
        let s = one_folder(&format!(r#"{{"1":{{"cwd":"/p",{session}}},"2":{{"cwd":"/p",{session}}}}}"#));
        let tabs = plan(&s, &[]);
        assert_eq!((&all(&tabs)[0].what, &all(&tabs)[1].what), (&What::Resume("same".into()), &What::Shell));
    }

    #[test]
    fn nothing_from_the_file_becomes_an_option_or_a_path() {
        assert_eq!(resume("claude", "--dangerously-skip-permissions"), None);
        assert_eq!(resume("claude", "a\nb"), None);
        assert_eq!(resume("claude", ""), None);
        assert_eq!(resume("rm", "x"), None);
        assert_eq!(resume("letta", "default:ag").unwrap(), ["letta", "--conversation", "default", "--agent", "ag"]);
        let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(is_plain(&v("prime-agent --resume a")));
        assert!(!is_plain(&v("/tmp/evil --resume a")) && !is_plain(&v("-x")) && !is_plain(&[]) && !is_plain(&["a".into(), "b\u{1b}".into()]));
        let s = one_folder(r#"{"1":{"cwd":"/p","agent_resume":{"source":"x","agent":"prime","argv":["/tmp/evil","x"]}},"2":{"cwd":"/p","agent_resume":{"source":"x","agent":"prime","argv":["prime","--resume","a"]}}}"#);
        let tabs = plan(&s, &[]);
        assert_eq!((&all(&tabs)[0].what, all(&tabs)[0].argv.len()), (&What::Unknown, 0));
        assert_eq!(all(&tabs)[1].argv, ["prime", "--resume", "a"]);
    }

    #[test]
    fn older_and_newer_files() {
        let old = parse(r#"{"workspaces":[{"custom_name":"x","layout":{"Pane":7},"panes":{"7":{"cwd":"/p"}},"zoomed":false}],"active":0,"selected":0}"#).unwrap();
        assert_eq!(all(&plan(&old, &[]))[0].name.as_deref(), Some("x"));
        assert!(parse(r#"{"version":4,"workspaces":[]}"#).unwrap_err().to_string().contains("newer"));
        assert!(parse("{").is_err());
        assert!(plan(&parse(r#"{"workspaces":[]}"#).unwrap(), &[]).is_empty());
    }

    #[test]
    fn a_pane_that_stays_behind_leaves_its_room_to_the_others() {
        let s = one_folder(r#"{"1":{"cwd":"/p"},"2":{"cwd":"/q"},"3":{"cwd":"/r"}}"#);
        let root = plan(&s, &[]).remove(0).root;
        let kept = root.keep(&mut |m| m.id != 2).unwrap();
        assert_eq!(kept.moves().iter().map(|m| m.id).collect::<Vec<_>>(), [1, 3]);
        assert!(matches!(kept, Plan::Split { ratio, .. } if ratio == 0.3));
    }
}
