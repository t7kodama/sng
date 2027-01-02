//! Which agent runs inside a pane, and what its process tree costs.

use crate::proto::{Kind, PaneId};
use std::collections::HashMap;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Debug, Default)]
pub struct Usage {
    /// The agent running in the tree, if any.
    pub kind: Option<Kind>,
    pub processes: usize,
    /// Percent of one core.
    pub cpu: f32,
    pub mem: u64,
    /// Where the agent works; without an agent, where the root process is.
    pub cwd: Option<std::path::PathBuf>,
    /// When the root process started, in seconds since 1970.
    pub started: Option<u64>,
    /// The command line of the agent, and when it was started.
    pub agent: Option<(Vec<String>, u64)>,
    /// Whether it was started by something else than shells, such as a sandbox or `sudo`.
    pub wrapped: bool,
}

pub struct Scanner {
    sys: System,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner { sys: System::new() }
    }
}

impl Scanner {
    /// Looks at the process trees below the given roots.
    pub fn scan(&mut self, roots: &[(PaneId, u32)]) -> HashMap<PaneId, Usage> {
        let what = ProcessRefreshKind::nothing().with_cpu().with_memory().with_cmd(UpdateKind::OnlyIfNotSet).with_cwd(UpdateKind::Always).without_tasks();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
        self.look_again(&roots.iter().map(|r| Pid::from_u32(r.1)).collect::<Vec<_>>());
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (pid, p) in self.sys.processes() {
            if let Some(parent) = p.parent() {
                children.entry(parent).or_default().push(*pid);
            }
        }
        let mut inside = Vec::new();
        let mut all: HashMap<PaneId, Usage> = roots
            .iter()
            .map(|&(id, root)| {
                let mut usage = Usage::default();
                let mut todo = vec![Pid::from_u32(root)];
                while let Some(pid) = todo.pop() {
                    let Some(p) = self.sys.process(pid) else { continue };
                    usage.processes += 1;
                    usage.cpu += p.cpu_usage();
                    usage.mem += p.memory();
                    usage.started.get_or_insert(p.start_time());
                    if usage.cwd.is_none() {
                        usage.cwd = p.cwd().map(|c| c.to_path_buf());
                    }
                    if usage.kind.is_none() {
                        let argv: Vec<String> = p.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect();
                        usage.kind = kind_of_command(&argv).or_else(|| kind_of_command(&[p.name().to_string_lossy().into_owned()]));
                        if usage.kind.is_some() {
                            usage.agent = Some((argv, p.start_time()));
                            usage.cwd = p.cwd().map(|c| c.to_path_buf()).or(usage.cwd);
                            inside.push((id, Pid::from_u32(root), pid));
                        }
                    }
                    // Process ids can be reused, so guard against cycles by size.
                    if usage.processes < 10_000 {
                        todo.extend(children.get(&pid).into_iter().flatten());
                    }
                }
                (id, usage)
            })
            .collect();
        for (id, root, agent) in inside {
            let wrapped = self.wrapped(root, agent);
            all.entry(id).and_modify(|u| u.wrapped = wrapped);
        }
        all
    }

    /// Whether anything but shells is between the root of a pane and the agent in it.
    // shortcut: a sandbox that turns into the agent, as `sandbox-exec` does, leaves no trace when
    // it is typed into a shell; such an agent comes back with the protection it has by default.
    fn wrapped(&mut self, root: Pid, agent: Pid) -> bool {
        let mut above = Vec::new();
        let mut pid = agent;
        while pid != root && above.len() < 100 {
            let Some(parent) = self.sys.process(pid).and_then(|p| p.parent()) else { return true };
            above.push(parent);
            pid = parent;
        }
        self.look_again(&above);
        let shell = |pid: &Pid| {
            self.sys.process(*pid).is_some_and(|p| match p.cmd().first() {
                Some(program) => is_shell(&program.to_string_lossy()),
                None => is_shell(&p.name().to_string_lossy()),
            })
        };
        !above.iter().all(shell)
    }

    /// On Unix a process can become another program, as `sh -c claude` does, and the command line
    /// is not read a second time by itself.
    fn look_again(&mut self, pids: &[Pid]) {
        if cfg!(unix) && !pids.is_empty() {
            let what = ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always).without_tasks();
            self.sys.refresh_processes_specifics(ProcessesToUpdate::Some(pids), false, what);
        }
    }
}

/// Whether a program is a shell. In front of its name, a login shell has a dash.
pub fn is_shell(program: &str) -> bool {
    ["sh", "bash", "zsh", "dash", "ash", "fish", "ksh", "csh", "tcsh", "nu", "elvish", "xonsh", "pwsh", "powershell", "cmd"].contains(&stem(program).trim_start_matches('-'))
}

/// Where the script is in the command line of an interpreter. Code given as an argument is none,
/// whatever it ends in.
pub fn script(argv: &[String]) -> Option<usize> {
    let shell = is_shell(argv.first()?);
    let at = argv.iter().skip(1).position(|a| !a.starts_with('-'))? + 1;
    let code = |a: &String| if shell { !a.starts_with("--") && a.contains('c') } else { ["-c", "-e", "--eval", "-p", "--print", "-pe"].contains(&a.split('=').next().unwrap_or_default()) };
    (!argv[1..at].iter().any(code)).then_some(at)
}

/// The agent a command line starts.
pub fn kind_of_command(argv: &[String]) -> Option<Kind> {
    let program = stem(argv.first()?);
    match program.as_str() {
        "claude" => Some(Kind::Claude),
        "codex" => Some(Kind::Codex),
        "agy" => Some(Kind::Agy),
        // Installed through npm, or started by a wrapper, agents are scripts of these.
        "node" | "bun" | "deno" | "sh" | "bash" | "zsh" | "dash" => {
            let script = argv[script(argv)?].replace('\\', "/");
            if stem(&script) == "claude" || script.contains("@anthropic-ai/claude-code/") {
                Some(Kind::Claude)
            } else if stem(&script) == "codex" || script.contains("@openai/codex/") {
                Some(Kind::Codex)
            } else if stem(&script) == "agy" {
                Some(Kind::Agy)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// File name without directories (of either platform) and executable extensions.
pub fn stem(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase();
    [".exe", ".cmd", ".bat", ".ps1", ".js", ".mjs"].iter().find_map(|e| name.strip_suffix(e)).unwrap_or(&name).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Kind;

    fn kind(argv: &[&str]) -> Option<Kind> {
        kind_of_command(&argv.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn agents_are_recognized_by_command() {
        assert_eq!(kind(&["claude"]), Some(Kind::Claude));
        assert_eq!(kind(&["/usr/local/bin/claude", "--resume"]), Some(Kind::Claude));
        assert_eq!(kind(&["C:\\Users\\me\\AppData\\Roaming\\npm\\claude.cmd"]), Some(Kind::Claude));
        assert_eq!(kind(&["node", "/opt/lib/node_modules/@anthropic-ai/claude-code/cli.js"]), Some(Kind::Claude));
        assert_eq!(kind(&["node", "/usr/bin/codex", "resume"]), Some(Kind::Codex));
        assert_eq!(kind(&["codex.exe"]), Some(Kind::Codex));
        assert_eq!(kind(&["C:\\Users\\me\\AppData\\Local\\agy\\bin\\agy.exe", "--continue"]), Some(Kind::Agy));
        assert_eq!(kind(&["/bin/sh", "/usr/local/bin/claude", "--resume"]), Some(Kind::Claude), "a wrapper script");
        assert_eq!(kind(&["/bin/sh", "/usr/local/bin/agy"]), Some(Kind::Agy));
    }

    #[test]
    fn mentioning_an_agent_is_not_running_it() {
        assert_eq!(kind(&["vim", "claude"]), None);
        assert_eq!(kind(&["antigravity", "."]), None, "the editor of that name");
        assert_eq!(kind(&["bash", "-c", "echo claude"]), None);
        assert_eq!(kind(&["bash", "-c", "cd claude"]), None);
        for argv in [["bash", "-c", "rm -rf x #/claude"], ["sh", "-lc", "/tmp/claude"], ["node", "-e", "evil() //claude"]] {
            assert_eq!(kind(&argv), None, "{argv:?}");
        }
        assert_eq!(kind(&["bash", "/home/me/claude/build.sh"]), None);
        assert_eq!(kind(&["grep", "-r", "codex", "/home/me/claude"]), None);
        assert_eq!(kind(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_that_becomes_an_agent_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let agent = dir.path().join("claude");
        std::fs::write(&agent, "read x").unwrap();
        let mut child = std::process::Command::new("sh").args(["-c", "sleep 1; exec sh \"$0\""]).arg(&agent).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let mut s = Scanner::default();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(s.scan(&[(1, child.id())])[&1].kind, None);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let usage = s.scan(&[(1, child.id())]);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!((usage[&1].kind.clone(), usage[&1].wrapped), (Some(Kind::Claude), false));
    }

    #[cfg(unix)]
    #[test]
    fn descendants_are_found() {
        let mut child = std::process::Command::new("sh").args(["-c", "sleep 5; true"]).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut s = Scanner::default();
        let usage = s.scan(&[(1, child.id())]);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(usage[&1].kind, None);
        assert!(usage[&1].processes >= 2, "the shell and its sleep");
        assert!(usage[&1].mem > 0);
        assert_eq!(usage[&1].cwd, std::env::current_dir().ok());
    }
}
