//! The `sng` screen as a user has it: the real binary in a real pseudo terminal.
use super::Server;
use sng::proto::{attr, Cell, PaneId};
use sng::server::pane::{Launch, Pane, Signal};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub struct Terminal {
    pub pane: Pane,
    pub exit: mpsc::Receiver<i32>,
}

impl Terminal {
    pub fn open(s: &Server, cols: u16, rows: u16) -> Terminal {
        let mut env: Vec<(String, String)> = std::env::vars().filter(|(k, _)| k != "SNG_PANE").collect();
        env.push(("SNG_DIR".into(), s.path().to_string_lossy().into()));
        env.push(("SNG_CONFIG".into(), s.path().join("config.toml").to_string_lossy().into()));
        env.extend(s.envs.iter().cloned());
        let launch = Launch { argv: vec![super::BIN.into()], cwd: s.path().into(), env, cols, rows, scrollback: 0 };
        let (tx, exit) = mpsc::channel();
        let pane = Pane::spawn(&launch, move |s| {
            if let Signal::Exited(c) = s {
                let _ = tx.send(c);
            }
        });
        Terminal { pane: pane.unwrap(), exit }
    }

    pub fn screen(&self) -> Vec<String> {
        self.pane.emulator().bottom_text()
    }

    pub fn wait(&self, what: &str, ok: impl Fn(&[String]) -> bool) {
        let start = Instant::now();
        while !ok(&self.screen()) {
            assert!(start.elapsed() < Duration::from_secs(8), "waiting for {what}:\n{}", self.screen().join("\n"));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn wait_text(&self, text: &str) {
        self.wait(text, |s| s.iter().any(|l| l.contains(text)));
    }

    /// Waits for a text in an open terminal. Cards on the top screen show terminal text
    /// too, so finding it is not enough.
    pub fn wait_inside(&self, text: &str) {
        self.wait(&format!("{text:?} in an open terminal"), |s| !s[0].contains("AGENTS") && s[1..].iter().any(|l| l.contains(text)));
    }

    pub fn wait_gone(&self, text: &str) {
        self.wait(&format!("{text} to go away"), |s| !s.iter().any(|l| l.contains(text)));
    }

    pub fn keys(&self, s: &str) {
        if cfg!(windows) {
            std::thread::sleep(Duration::from_millis(40)); // what comes faster counts as a paste
        }
        self.paste(s);
    }

    /// The same without a pause, as the console does it with a paste.
    pub fn paste(&self, s: &str) {
        self.pane.write(s.as_bytes());
    }

    /// Where a text is on screen, in cells.
    pub fn find(&self, text: &str) -> Option<(u16, u16)> {
        let v = self.pane.emulator().view();
        v.lines.iter().enumerate().find_map(|(y, row)| {
            (0..row.len()).find_map(|x| {
                let s: String = row[x..].iter().filter(|c| c.ch != '\0').take(text.chars().count()).map(|c| c.ch).collect();
                (s == text).then_some((x as u16, y as u16))
            })
        })
    }

    pub fn click(&self, x: u16, y: u16) {
        self.keys(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1));
    }

    pub fn click_text(&self, text: &str) {
        self.wait_text(text);
        let (x, y) = self.find(text).unwrap();
        self.click(x, y);
    }

    pub fn cell(&self, x: u16, y: u16) -> Cell {
        self.pane.emulator().view().lines[y as usize].get(x as usize).cloned().unwrap_or_default()
    }

    pub fn is_reversed(&self, x: u16, y: u16) -> bool {
        self.cell(x, y).attrs & attr::REVERSE != 0
    }
}

/// Starts something in the background and returns its id.
pub fn new_agent(s: &Server, name: &str, sh: &str) -> PaneId {
    let out = s.cli(&["new", "--name", name, "--", "sh", "-c", sh]);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().parse().unwrap()
}
