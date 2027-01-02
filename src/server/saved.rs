//! What is needed to bring everything back after the server, or the machine, has stopped.
//! No environment and no commands of ordinary terminals: those may hold secrets, and
//! nothing but agents is ever started again.
use crate::layout::Node;
use crate::proto::{PaneId, TabInfo};
use crate::resume::Conversation;
use crate::transport::write_private;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
/// How often something that cannot be started is kept for another time.
pub const TRIES: u8 = 3;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub version: u32,
    pub tabs: Vec<Tab>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub root: Node,
    pub focus: PaneId,
    pub zoom: Option<PaneId>,
    pub panes: Vec<Pane>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pane {
    pub id: PaneId,
    /// Only if the human chose it.
    pub name: Option<String>,
    pub cwd: PathBuf,
    /// The agent in it; without one, a shell is opened.
    pub agent: Option<String>,
    /// How the agent was started, without its conversation.
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub talk: Conversation,
    #[serde(default)]
    pub left: Left,
    /// The process and when it started, to notice if it is still there.
    pub process: Option<(u32, u64)>,
    #[serde(default)]
    pub tries: u8,
    /// An agent was started inside the command of this pane, mostly a shell. Without `agent`, it
    /// ran in something like a sandbox, and is not started without.
    #[serde(default)]
    pub inside: bool,
}

/// How things stood when it ended.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Left {
    #[default]
    Quiet,
    /// Finished, and nobody had looked at the answer yet.
    Unread(String),
    Working,
    /// Waited for a decision, about this.
    Asking(String),
}

impl Saved {
    pub fn new(tabs: Vec<Tab>) -> Saved {
        Saved { version: VERSION, tabs }
    }

    pub fn panes(&self) -> usize {
        self.tabs.iter().map(|t| t.panes.len()).sum()
    }
}

impl Tab {
    pub fn new(t: &TabInfo, panes: Vec<Pane>) -> Tab {
        Tab { root: t.root.clone(), focus: t.focus, zoom: t.zoom, panes }
    }

    /// Whether another pane has the same agent in the same folder.
    pub fn crowded(all: &[Tab], p: &Pane) -> bool {
        all.iter().flat_map(|t| &t.panes).filter(|x| x.agent == p.agent && x.cwd == p.cwd).count() > 1
    }
}

pub fn file(dir: &Path) -> PathBuf {
    dir.join("session.json")
}

/// The state before the last start, in case something goes wrong with the current one.
pub fn backup(dir: &Path) -> PathBuf {
    dir.join("session.old.json")
}

fn read(f: &Path) -> Option<Saved> {
    let s = serde_json::from_slice::<Saved>(&std::fs::read(f).ok()?).ok()?;
    (s.version == VERSION).then_some(s)
}

/// The record, or the one before if a power failure has spoiled it.
pub fn load(dir: &Path) -> Saved {
    let there = file(dir).exists();
    read(&file(dir)).or_else(|| read(&backup(dir)).filter(|_| there)).unwrap_or_default()
}

/// Puts the record aside before a new one is begun, unless it is worth nothing.
pub fn put_aside(dir: &Path) {
    if let Some(text) = read(&file(dir)).filter(|s| s.panes() > 0).and_then(|_| std::fs::read(file(dir)).ok()) {
        let _ = write_private(&backup(dir), &text);
    }
}

pub fn store(dir: &Path, text: &str) -> std::io::Result<()> {
    let next = dir.join("session.new");
    write_private(&next, text.as_bytes())?;
    // The name must not get to the disk before the contents: this file is there for the
    // day the power fails.
    std::fs::OpenOptions::new().write(true).open(&next)?.sync_all()?;
    std::fs::rename(&next, file(dir))
}

pub fn forget(dir: &Path) {
    for f in [file(dir), backup(dir)] {
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).panes(), 0);
        let pane = |id, agent: Option<&str>| Pane {
            id,
            name: Some("決済".into()),
            cwd: "/p".into(),
            agent: agent.map(String::from),
            argv: vec!["claude".into()],
            talk: Conversation::Known("x".into()),
            left: Left::Asking("Bash: ls".into()),
            process: Some((1, 2)),
            tries: 0,
            inside: false,
        };
        let mut root = Node::Leaf(1);
        root.split(1, 2, crate::layout::Dir::Down);
        let tab = Tab { root, focus: 2, zoom: None, panes: vec![pane(1, Some("claude")), pane(2, None)] };
        let s = Saved::new(vec![tab]);
        store(dir.path(), &serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(load(dir.path()), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file(dir.path())).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Spoiled on the way to the disk: the one before has to do, and is not spoiled too.
        put_aside(dir.path());
        std::fs::write(file(dir.path()), "\0\0\0").unwrap();
        put_aside(dir.path());
        assert_eq!(load(dir.path()), s);
        store(dir.path(), &serde_json::to_string(&Saved::new(vec![])).unwrap()).unwrap();
        assert_eq!(load(dir.path()).panes(), 0, "ended on purpose");
        std::fs::remove_file(backup(dir.path())).unwrap();
        std::fs::write(file(dir.path()), r#"{"version":99,"tabs":[]}"#).unwrap();
        assert_eq!(load(dir.path()), Saved::default());
        forget(dir.path());
        assert!(!file(dir.path()).exists());
    }

    #[test]
    fn company_is_noticed_across_tabs() {
        let tab = |id, agent: &str, cwd: &str| Tab {
            root: Node::Leaf(id),
            focus: id,
            zoom: None,
            panes: vec![Pane { id, name: None, cwd: cwd.into(), agent: Some(agent.into()), argv: vec![], talk: Conversation::Unsure, left: Left::Quiet, process: None, tries: 0, inside: false }],
        };
        let all = [tab(1, "claude", "/p"), tab(2, "claude", "/p"), tab(3, "claude", "/q"), tab(4, "codex", "/p")];
        assert_eq!(all.iter().map(|t| Tab::crowded(&all, &t.panes[0])).collect::<Vec<_>>(), [true, true, false, false]);
    }
}
