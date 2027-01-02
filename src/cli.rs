//! The command line.
use crate::client::{self, conn::Conn};
use crate::config::{Config, Lang};
use crate::lang::{self, say, tr};
use crate::proto::*;
use crate::server::{keep, saved};
use crate::{hooks, paths, server, transport};
use anyhow::{anyhow, bail, Context, Result};
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const HELP: &str = "\
sng — many AI coding agents, one terminal

usage:
  sng                                   open the screen; starts the server too
  sng new [--name N] [--cwd DIR] [-- CMD...]
                                        start in the background; default: shell
  sng ls                                list what is running
  sng kill ID|NAME                      end one
  sng stop [--forget]                   end everything; the next `sng` brings it
                                        back, unless told to forget it
  sng import herdr [--dry-run] [--session NAME] [--agents-only] [--yes]
                                        move in from herdr with conversations
  sng help | version

inside, ctrl+b ? shows the keys.";

const HELP_JA: &str = "\
sng — たくさんの AI エージェントを、1 つの端末で

使い方:
  sng                                   画面を開く（必要ならサーバーも起動）
  sng new [--name N] [--cwd DIR] [-- CMD...]
                                        エージェントを裏で起動（既定はシェル）
  sng ls                                動いているものの一覧
  sng kill ID|NAME                      1 つ終了する
  sng stop [--forget]                   全部終了。次に `sng` を開くと再開
                                        （--forget なら再開しない）
  sng import herdr [--dry-run] [--session NAME] [--agents-only] [--yes]
                                        herdr からタブ、フォルダ、会話を移す
  sng help | version

画面の中では ctrl+b ? で操作一覧を表示します。";

pub fn main(args: Vec<String>) -> Result<()> {
    let rest = args.get(1..).unwrap_or_default();
    let command = args.first().map(|s| s.as_str());
    if command != Some("hook") {
        lang::set(Config::load(&paths::config_file()).map_or(Lang::Auto, |c| c.lang));
    }
    match command {
        None => open(),
        Some("new") => new(rest),
        Some("ls" | "list") => list(),
        Some("kill") => kill(rest),
        Some("stop") => stop(rest.iter().any(|a| a == "--forget")),
        Some("import") if rest.first().is_some_and(|w| w == "herdr") => crate::herdr::import(&rest[1..]),
        Some("import") => bail!(tr("from where? `sng import herdr`", "どこから移しますか？ `sng import herdr`")),
        Some("server") => server::run(paths::runtime(), paths::config_file()),
        Some("hook") => {
            // Runs inside an agent: whatever goes wrong here is not the agent's problem.
            let _ = hook();
            Ok(())
        }
        Some("help" | "--help" | "-h") => {
            println!("{}", tr(HELP, HELP_JA));
            Ok(())
        }
        Some("version" | "--version" | "-V") => {
            println!("sng {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => bail!("{}\n\n{}", say!("unknown command `{other}`", "`{other}` というコマンドはありません"), tr(HELP, HELP_JA)),
    }
}

fn open() -> Result<()> {
    if std::env::var_os("SNG_PANE").is_some() {
        bail!(tr("this already is a terminal inside sng; ctrl+b space shows the top screen", "ここはすでに sng の中の端末です。ctrl+b space でトップ画面に移れます"));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        bail!(tr("this needs a terminal; `sng help` lists commands that do not", "端末の中で実行してください。端末なしで使えるコマンドは `sng help` で見られます"));
    }
    let config = Config::load(&paths::config_file()).map_err(|e| anyhow!(e))?;
    client::app::run(config)
}

fn new(args: &[String]) -> Result<()> {
    let mut spec = SpawnSpec { cwd: std::env::current_dir().ok(), env: environment(), ..Default::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--name" => spec.name = Some(it.next().context(tr("--name needs a value", "--name には名前が必要です"))?.clone()),
            "--cwd" => {
                let dir = PathBuf::from(it.next().context(tr("--cwd needs a value", "--cwd にはフォルダが必要です"))?);
                let dir = std::env::current_dir().map(|c| c.join(&dir)).unwrap_or(dir);
                if !dir.is_dir() {
                    bail!("{}: {}", tr("no such directory", "フォルダがありません"), dir.display());
                }
                spec.cwd = Some(dir);
            }
            "--" => {
                spec.argv = it.cloned().collect();
                break;
            }
            s if s.starts_with('-') => bail!(say!("unknown option `{s}`", "`{s}` というオプションはありません")),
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
        println!("{}", tr("nothing is running", "何も動いていません"));
        remembered();
        return Ok(());
    };
    let state = state(&mut conn)?;
    if state.panes.is_empty() {
        println!("{}", tr("nothing is running", "何も動いていません"));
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
    let target = args.first().context(tr("which one? `sng ls` shows ids and names", "どれを終了しますか？ ID と名前は `sng ls` で見られます"))?;
    let mut conn = Conn::open(&paths::runtime())?;
    let panes = state(&mut conn)?.panes;
    let found = panes.iter().find(|p| p.name == *target).or_else(|| panes.iter().find(|p| p.id.to_string() == *target));
    let pane = found.with_context(|| say!("no agent `{target}`", "`{target}` は見つかりません"))?.id;
    conn.request(ClientMsg::Kill { pane })?;
    Ok(())
}

/// Says what the next `sng` will bring back.
fn remembered() {
    let n = saved::load(&paths::runtime()).panes();
    if Config::load(&paths::config_file()).unwrap_or_default().restore && n > 0 {
        let (what, them) = if n == 1 { ("terminal is", "it") } else { ("terminals are", "them") };
        println!("{}", say!("{n} {what} remembered; `sng` brings {them} back (`sng stop --forget` forgets {them})", "端末 {n} 個を記録しています。`sng` を開くと再開します（忘れるには `sng stop --forget`）"));
    }
}

fn stop(forget: bool) -> Result<()> {
    let dir = paths::runtime();
    if !transport::alive(&dir) {
        println!("{}", tr("nothing is running", "何も動いていません"));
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
    let mut stream = transport::connect(&dir).context(tr("the sng server does not answer", "sng のサーバーが応答しません"))?;
    // No handshake, so this also ends a server of another version.
    write_msg(&mut stream, &ClientMsg::Stop)?;
    // Wait until it is really gone, so `sng stop && sng` works.
    let start = Instant::now();
    while transport::alive(&dir) {
        if start.elapsed() > Duration::from_secs(8) {
            bail!(tr("the server does not stop", "サーバーが終了しません"));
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

#[cfg(test)]
mod tests {
    #[test]
    fn the_readme_installs_this_release() {
        // Without a tag, cargo would take whatever is on main.
        let command = concat!("cargo install --locked --git https://github.com/t7kodama/sng --tag v", env!("CARGO_PKG_VERSION"), " sng\n");
        for readme in [include_str!("../README.md"), include_str!("../README.ja.md")] {
            assert!(readme.replace('\r', "").contains(command), "README needs: {command}");
        }
    }
}
