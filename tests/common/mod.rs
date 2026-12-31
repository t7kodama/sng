//! A real server process in a throwaway directory, and a client that speaks to it.
#![allow(dead_code)]
pub mod terminal;
use sng::proto::*;
use sng::transport::{self, Stream};
use std::collections::HashMap;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_sng");

pub struct Server {
    pub dir: tempfile::TempDir,
    pub child: Option<Child>,
    pub envs: Vec<(String, String)>,
}

impl Server {
    pub fn start() -> Server {
        Server::with(&[], "")
    }

    pub fn with(envs: &[(&str, &str)], config: &str) -> Server {
        let mut s = Server { dir: tempfile::tempdir().unwrap(), child: None, envs: envs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        // The tests read English, wherever they run.
        let lang = if config.contains("lang =") { "" } else { "lang = \"en\"\n" };
        std::fs::write(s.dir.path().join("config.toml"), format!("{lang}{config}")).unwrap();
        s.begin();
        s
    }

    /// Starts the server, again if need be.
    pub fn begin(&mut self) {
        let s = self;
        s.child = Some(s.command(&["server"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let start = Instant::now();
        while !transport::alive(s.path()) || transport::connect(s.path()).is_err() {
            assert!(start.elapsed() < Duration::from_secs(5), "server did not come up");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args).env("SNG_DIR", self.path()).env("SNG_CONFIG", self.path().join("config.toml")).env_remove("SNG_PANE");
        c.envs(self.envs.iter().map(|(k, v)| (k, v)));
        c
    }

    pub fn cli(&self, args: &[&str]) -> Output {
        self.command(args).stdin(Stdio::null()).output().unwrap()
    }

    pub fn client(&self) -> Client {
        let mut c = Client::connect(self.path());
        c.send(ClientMsg::Attach);
        c.send(ClientMsg::View { tab: None, cols: 80, rows: 24, peek: false, away: false });
        c
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = self.cli(&["stop"]);
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub struct Client {
    pub stream: Stream,
    pub state: State,
    pub screens: HashMap<PaneId, Vec<String>>,
    pub last: HashMap<PaneId, ScreenUpdate>,
    pub events: Vec<(PaneId, Event)>,
    pub chars: HashMap<PaneId, u64>,
}

impl Client {
    pub fn connect(dir: &Path) -> Client {
        let stream = transport::connect(dir).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut c = Client { stream, state: State::default(), screens: HashMap::new(), last: HashMap::new(), events: Vec::new(), chars: HashMap::new() };
        c.send(ClientMsg::Hello { version: VERSION });
        assert!(matches!(c.recv(), ServerMsg::Welcome { .. }));
        c
    }

    pub fn send(&mut self, m: ClientMsg) {
        write_msg(&mut self.stream, &m).unwrap();
    }

    pub fn recv(&mut self) -> ServerMsg {
        let m = read_msg::<ServerMsg>(&mut self.stream).expect("server answered in time").expect("server hung up");
        match &m {
            ServerMsg::State(s) => self.state = s.clone(),
            ServerMsg::Screen(u) => {
                let s = self.screens.entry(u.pane).or_default();
                s.resize(u.rows as usize, String::new());
                for (y, row) in &u.lines {
                    s[*y as usize] = row.iter().filter(|c| c.ch != '\0').map(|c| c.ch).collect();
                }
                self.last.insert(u.pane, u.clone());
            }
            ServerMsg::Event { pane, event } => self.events.push((*pane, event.clone())),
            ServerMsg::Beat(b) => b.iter().for_each(|b| *self.chars.entry(b.pane).or_default() += b.chars as u64),
            _ => {}
        }
        m
    }

    pub fn until(&mut self, what: &str, mut ok: impl FnMut(&Client) -> bool) {
        let start = Instant::now();
        while !ok(self) {
            assert!(start.elapsed() < Duration::from_secs(8), "waiting for {what}\nstate {:#?}\nscreens {:#?}", self.state, self.screens);
            self.recv();
        }
    }

    pub fn spawn(&mut self, argv: &[&str]) -> PaneId {
        self.spawn_spec(SpawnSpec { argv: argv.iter().map(|s| s.to_string()).collect(), env: std::env::vars().collect(), ..Default::default() })
    }

    pub fn spawn_spec(&mut self, spec: SpawnSpec) -> PaneId {
        self.send(ClientMsg::Spawn(spec));
        loop {
            match self.recv() {
                ServerMsg::Spawned { pane, .. } => return pane,
                ServerMsg::Error(e) => panic!("spawn failed: {e}"),
                _ => {}
            }
        }
    }

    pub fn wait_text(&mut self, pane: PaneId, text: &str) {
        self.until(text, |c| c.screens.get(&pane).is_some_and(|s| s.iter().any(|l| l.contains(text))));
    }

    pub fn pane(&self, id: PaneId) -> Option<&PaneInfo> {
        self.state.panes.iter().find(|p| p.id == id)
    }

    pub fn wait_status(&mut self, id: PaneId, s: Status) {
        self.until(&format!("{s:?}"), |c| c.pane(id).is_some_and(|p| p.status == s));
    }

    pub fn type_in(&mut self, pane: PaneId, s: &str) {
        self.send(ClientMsg::Input { pane, data: s.as_bytes().to_vec() });
    }
}

/// Whether a process still runs. One that is dead but not yet collected by its parent (or,
/// in a container, by a lazy init) does not.
#[cfg(unix)]
pub fn is_running(pid: i32) -> bool {
    let zombie = Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().is_ok_and(|o| o.stdout.starts_with(b"Z"));
    unsafe { libc::kill(pid, 0) == 0 && !zombie }
}

/// Writes an executable script and returns its path.
#[cfg(unix)]
pub fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}
