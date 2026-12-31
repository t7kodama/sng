//! The command line.
use crate::client::lang::{self, tr};
use crate::client::{self, conn::Conn};
use crate::config::Config;
use crate::proto::*;
use crate::server::{keep, saved};
use crate::{hooks, paths, server, transport};
use anyhow::{anyhow, bail, Context, Result};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HELP: &str = "\
SINGULARITY — many AI coding agents, one terminal

usage:
  sng                                   open the singularity (starts the server if needed)
  sng new [--name N] [--cwd DIR] [-- CMD...]
                                        start an agent in the background; no CMD: a shell
  sng ls                                list what is running
  sng kill ID|NAME                      end one
  sng stop [--forget]                   end everything, server included; the next `sng`
                                        brings it back, unless told to forget it
  sng import herdr [--dry-run] [--session NAME] [--agents-only] [--yes]
                                        move in from herdr: tabs, folders, conversations
  sng help | version

inside, ctrl+b ? shows the keys.";

pub fn main(args: Vec<String>) -> Result<()> {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(|s| s.as_str()) {
        None => open(),
        Some("new") => new(rest),
        Some("ls" | "list") => list(),
        Some("kill") => kill(rest),
        Some("stop") => stop(rest.iter().any(|a| a == "--forget")),
        Some("import") if rest.first().is_some_and(|w| w == "herdr") => crate::herdr::import(&rest[1..]),
        Some("import") => bail!("from where? `sng import herdr`"),
        Some("server") => server::run(paths::runtime(), paths::config_file()),
        Some("hook") => {
            // Runs inside an agent: whatever goes wrong here is not the agent's problem.
            let _ = hook();
            Ok(())
        }
        Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("version" | "--version" | "-V") => {
            println!("sng {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => bail!("unknown command `{other}`\n\n{HELP}"),
    }
}

fn open() -> Result<()> {
    if std::env::var_os("SNG_PANE").is_some() {
        bail!("this already is a terminal inside the singularity; ctrl+b space shows the top screen");
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!("this needs a terminal; `sng help` lists commands that do not");
    }
    let config = Config::load(&paths::config_file()).map_err(|e| anyhow!(e))?;
    client::app::run(config)
}

fn new(args: &[String]) -> Result<()> {
    let mut spec = SpawnSpec { cwd: std::env::current_dir().ok(), env: environment(), ..Default::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--name" => spec.name = Some(it.next().context("--name needs a value")?.clone()),
            "--cwd" => {
                let dir = PathBuf::from(it.next().context("--cwd needs a value")?);
                spec.cwd = Some(std::env::current_dir().map(|c| c.join(&dir)).unwrap_or(dir));
            }
            "--" => {
                spec.argv = it.cloned().collect();
                break;
            }
            s if s.starts_with('-') => bail!("unknown option `{s}`"),
            _ => {
                spec.argv = std::iter::once(a).chain(it).cloned().collect();
                break;
            }
        }
    }
    match Conn::open_or_start(&paths::runtime())?.request(ClientMsg::Spawn(spec))? {
        ServerMsg::Spawned { pane, .. } => println!("{pane}"),
        m => bail!("unexpected answer: {m:?}"),
    }
    Ok(())
}

/// The environment to start agents with: the one of the shell `sng` was called from.
pub fn environment() -> Vec<(String, String)> {
    std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect()
}

fn state(conn: &mut Conn) -> Result<State> {
    match conn.request(ClientMsg::List)? {
        ServerMsg::State(s) => Ok(s),
        m => bail!("unexpected answer: {m:?}"),
    }
}

fn list() -> Result<()> {
    let Ok(mut conn) = Conn::open(&paths::runtime()) else {
        println!("nothing is running");
        remembered();
        return Ok(());
    };
    let state = state(&mut conn)?;
    if state.panes.is_empty() {
        println!("nothing is running");
        return Ok(());
    }
    println!("{:<4} {:<24} {:<9} {:>6}  DIR", "ID", "NAME", "STATE", "AGE");
    for p in state.panes {
        let status = match p.exit_code {
            Some(c) => format!("exit {c}"),
            None => format!("{:?}", p.status).to_lowercase(),
        };
        println!("{:<4} {:<24} {:<9} {:>6}  {}", p.id, p.name, status, duration(p.age_ms), p.cwd);
    }
    Ok(())
}

/// `42s`, `7m`, `3h`, `2d`.
pub fn duration(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..=59 => format!("{s}s"),
        s @ 60..=3599 => format!("{}m", s / 60),
        s @ 3600..=86_399 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn kill(args: &[String]) -> Result<()> {
    let target = args.first().context("which one? `sng ls` shows ids and names")?;
    let mut conn = Conn::open(&paths::runtime())?;
    let panes = state(&mut conn)?.panes;
    let found = panes.iter().find(|p| p.name == *target).or_else(|| panes.iter().find(|p| p.id.to_string() == *target));
    let pane = found.with_context(|| format!("no agent `{target}`"))?.id;
    conn.request(ClientMsg::Kill { pane })?;
    Ok(())
}

/// Says what the next `sng` will bring back.
fn remembered() {
    let config = Config::load(&paths::config_file()).unwrap_or_default();
    lang::set(config.lang);
    let n = saved::load(&paths::runtime()).panes();
    if config.restore && n > 0 {
        println!("{}", tr("{} terminals are remembered; `sng` brings them back (`sng stop --forget` does not)", "端末 {} 個を記録しています。`sng` を開くと再開します（忘れるには `sng stop --forget`）").replace("{}", &n.to_string()));
    }
}

fn stop(forget: bool) -> Result<()> {
    let dir = paths::runtime();
    if !transport::alive(&dir) {
        println!("nothing is running");
        if forget {
            saved::forget(&dir);
        }
        remembered();
        return Ok(());
    }
    if !forget && !saved::file(&dir).exists() && Config::load(&paths::config_file()).unwrap_or_default().restore {
        // An older server keeps no record. It is replaced by a newer one if that does.
        if let Ok(state) = Conn::open(&dir).and_then(|mut c| state(&mut c)) {
            let _ = saved::store(&dir, &serde_json::to_string_pretty(&keep::from_state(&state))?);
        }
    }
    let mut stream = transport::connect(&dir).context("the server does not answer")?;
    // No handshake, so this also ends a server of another version.
    write_msg(&mut stream, &ClientMsg::Stop)?;
    // Wait until it is really gone, so `sng stop && sng` works.
    let start = Instant::now();
    while transport::alive(&dir) {
        if start.elapsed() > Duration::from_secs(8) {
            bail!("the server does not stop");
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if forget {
        saved::forget(&dir);
    }
    remembered();
    Ok(())
}

fn hook() -> Option<()> {
    let pane = std::env::var("SNG_PANE").ok()?.parse().ok()?;
    let mut payload = String::new();
    std::io::stdin().take(8 << 20).read_to_string(&mut payload).ok()?;
    let (event, talk) = (hooks::parse(&payload), hooks::conversation(&payload));
    if event.is_none() && talk.is_none() {
        return None;
    }
    let mut conn = Conn::open(&paths::runtime()).ok()?;
    if let Some(event) = event {
        conn.send(&ClientMsg::Hook { pane, event }).ok()?;
    }
    conn.send(&ClientMsg::Conversation { pane, id: talk? }).ok()
}
