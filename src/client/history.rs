//! What was started from the dialog, newest first, to start it again. It stays on this machine,
//! in a file only its owner can read.
use crate::transport::write_private;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

const KEPT: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Empty means the default shell.
    pub argv: Vec<String>,
    pub dir: PathBuf,
}

#[derive(Default)]
pub struct History {
    file: PathBuf,
    entries: Vec<Entry>,
}

impl History {
    pub fn load(dir: &Path) -> History {
        let file = dir.join("launches.json");
        History { entries: read(&file).unwrap_or_default(), file }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn add(&mut self, e: Entry) -> io::Result<()> {
        self.change(|all| {
            all.retain(|x| *x != e);
            all.insert(0, e);
            all.truncate(KEPT);
        })
    }

    pub fn remove(&mut self, e: &Entry) -> io::Result<()> {
        self.change(|all| all.retain(|x| x != e))
    }

    pub fn clear(&mut self) -> io::Result<()> {
        self.change(Vec::clear)
    }

    /// Starts from the file, because another window may have changed it.
    fn change(&mut self, f: impl FnOnce(&mut Vec<Entry>)) -> io::Result<()> {
        let turn = std::fs::File::create(self.file.with_extension("lock"))?;
        turn.lock()?; // until it is dropped
        let mut entries = read(&self.file)?;
        f(&mut entries);
        let next = self.file.with_extension("new");
        write_private(&next, &serde_json::to_vec(&entries)?)?;
        std::fs::rename(&next, &self.file)?;
        self.entries = entries;
        Ok(())
    }
}

/// Nothing if there is no file or it is spoiled. But one that cannot be read right now is an
/// error, so that it is not replaced by an empty one.
fn read(file: &Path) -> io::Result<Vec<Entry>> {
    match std::fs::read(file) {
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(command: &str, dir: &str) -> Entry {
        Entry { argv: vec![command.into()], dir: dir.into() }
    }

    #[test]
    fn the_newest_comes_first_and_nothing_twice() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::load(dir.path());
        assert!(h.entries().is_empty());
        for e in [entry("claude", "/a"), entry("claude", "/b"), entry("codex", "/a"), entry("claude", "/a")] {
            h.add(e).unwrap();
        }
        let all = [entry("claude", "/a"), entry("codex", "/a"), entry("claude", "/b")];
        assert_eq!(h.entries(), all);
        assert_eq!(History::load(dir.path()).entries(), all, "it lasts");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&h.file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        for i in 0..KEPT + 5 {
            h.add(entry("x", &i.to_string())).unwrap();
        }
        assert_eq!(h.entries().len(), KEPT);
        assert_eq!(h.entries()[0], entry("x", &(KEPT + 4).to_string()));
    }

    #[test]
    fn nothing_is_lost_when_windows_write_at_once() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|s| {
            for who in ["a", "b", "c", "d"] {
                let dir = dir.path();
                s.spawn(move || (0..10).for_each(|i| History::load(dir).add(entry(who, &i.to_string())).unwrap()));
            }
        });
        assert_eq!(History::load(dir.path()).entries().len(), 40);
    }

    #[test]
    fn windows_do_not_undo_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let (mut one, mut two) = (History::load(dir.path()), History::load(dir.path()));
        one.add(entry("claude", "/a")).unwrap();
        two.add(entry("codex", "/a")).unwrap();
        one.remove(&entry("claude", "/a")).unwrap();
        assert_eq!(one.entries(), [entry("codex", "/a")]);
        one.clear().unwrap();
        assert!(History::load(dir.path()).entries().is_empty());
    }

    #[test]
    fn a_spoiled_file_is_no_obstacle() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::load(dir.path());
        std::fs::write(&h.file, "\0\0").unwrap();
        h.add(entry("claude", "/a")).unwrap();
        assert_eq!(History::load(dir.path()).entries(), [entry("claude", "/a")]);
    }
}
