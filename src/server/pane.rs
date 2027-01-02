//! A process in a pseudo terminal, with its screen.

use super::emulator::Emulator;
use anyhow::{anyhow, Result};
use parking_lot::{Mutex, MutexGuard};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Launch {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    pub scrollback: usize,
}

#[derive(Debug, PartialEq)]
pub enum Signal {
    /// The screen, title or a query changed.
    Output,
    Exited(i32),
}

pub struct Pane {
    emulator: Arc<Mutex<Emulator>>,
    input: mpsc::Sender<Write>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    pid: Option<u32>,
    exited: Arc<AtomicBool>,
}

struct Write {
    data: Vec<u8>,
    /// An answer to a query rather than input.
    reply: bool,
}

/// Time between the hangup and the kill: agents save their session when they go.
pub const GRACE: Duration = Duration::from_millis(2500);
/// Answers to queries that an application does not read are dropped beyond this.
const MAX_UNREAD: usize = 1 << 20;

/// What an outer terminal, multiplexer or agent left in the environment. Children live in
/// our terminal, so letting these through would lie to them.
const FOREIGN_ENV: &[&str] = &[
    "TERM", "COLORTERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION", "TERM_SESSION_ID", "TERMINFO", "TMUX", "TMUX_PANE", "STY", "ZELLIJ", "ZELLIJ_SESSION_NAME",
    "ZELLIJ_PANE_ID", "WT_SESSION", "WT_PROFILE_ID", "VTE_VERSION", "WINDOWID", "LINES", "COLUMNS", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT",
];
const FOREIGN_PREFIXES: &[&str] = &["KITTY_", "WEZTERM_", "GHOSTTY_", "ITERM_", "ALACRITTY_", "KONSOLE_", "HERDR_"];

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { cols: cols.max(2), rows: rows.max(1), pixel_width: 0, pixel_height: 0 }
}

/// The file to start for a program. npm puts a shell script without an extension next to
/// `codex.cmd`, and Windows cannot start that one.
#[cfg(windows)]
fn runnable(path: &std::ffi::OsStr, program: &str) -> Option<PathBuf> {
    if program.contains(['/', '\\']) {
        return None;
    }
    std::env::split_paths(path).flat_map(|dir| ["exe", "com", "cmd", "bat"].map(|e| dir.join(format!("{program}.{e}")))).find(|f| f.is_file())
}

/// The batch file that a program is, or that stands for it.
#[cfg(windows)]
fn batch(program: &std::ffi::OsStr) -> Option<PathBuf> {
    let file = PathBuf::from(program);
    match file.extension() {
        Some(e) => (e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")).then_some(file),
        None => ["cmd", "bat"].map(|e| file.with_extension(e)).into_iter().find(|f| f.is_file()),
    }
}

/// Starts a batch file, and nothing that somebody has put into its arguments or the folder.
#[cfg(windows)]
fn run_batch(cmd: &mut CommandBuilder, file: &std::path::Path, launch: &Launch) -> Result<()> {
    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if let Some(arg) = launch.argv[1..].iter().find(|a| is_command(a)).or(Some(&name).filter(|n| is_command(n) || n.contains(' '))) {
        return Err(anyhow!(crate::lang::say!(
            "{name} is a batch file, and Windows would run a part of this as a command: {arg}",
            "{name} はバッチファイルなので、次の一部が Windows でコマンドとして実行されてしまいます: {arg}"
        )));
    }
    // cmd.exe takes the quotes off a path with a blank, and off the arguments with it. So give it
    // the name only, and let it look where the file is.
    if let Some(dir) = file.parent().filter(|_| launch.argv[0].contains(['/', '\\'])) {
        let path = cmd.get_env("PATH").unwrap_or_default().to_os_string();
        cmd.env("PATH", std::env::join_paths(std::iter::once(launch.cwd.join(dir)).chain(std::env::split_paths(&path)))?);
    }
    let shell = cmd.get_env("ComSpec").unwrap_or("cmd.exe".as_ref()).to_os_string();
    cmd.get_argv_mut().splice(..1, [shell, "/c".into(), name.into()]);
    // By default the folder comes before the PATH, and it may be somebody else's repository.
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(())
}

/// Whether cmd.exe, which reads the arguments of a batch file once more, would take a part of
/// this one for a command. portable-pty puts it in quotes if it has a blank, but these do not
/// help against `"`, `%` and line breaks, and there is no way to escape them.
#[cfg(windows)]
fn is_command(arg: &str) -> bool {
    arg.contains(['"', '%', '\r', '\n']) || (!arg.contains([' ', '\t', '\x0b']) && arg.contains(['&', '|', '<', '>', '^']))
}

impl Pane {
    /// Starts a process. `on_signal` is called from background threads.
    pub fn spawn(launch: &Launch, on_signal: impl Fn(Signal) + Send + Sync + 'static) -> Result<Pane> {
        let program = launch.argv.first().ok_or_else(|| anyhow!(crate::lang::tr("empty command", "コマンドが空です")))?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(&launch.argv[1..]);
        cmd.cwd(&launch.cwd);
        if !launch.env.is_empty() {
            cmd.env_clear();
            for (k, v) in &launch.env {
                cmd.env(k, v);
            }
        }
        for k in FOREIGN_ENV {
            cmd.env_remove(k);
        }
        let foreign: Vec<String> = cmd.iter_full_env_as_str().map(|(k, _)| k.to_string()).filter(|k| FOREIGN_PREFIXES.iter().any(|p| k.starts_with(p))).collect();
        for k in foreign {
            cmd.env_remove(k);
        }
        #[cfg(windows)]
        if let Some(file) = cmd.get_env("PATH").and_then(|p| runnable(p, program)) {
            cmd.get_argv_mut()[0] = file.into();
        }
        #[cfg(windows)]
        if let Some(file) = batch(&cmd.get_argv()[0]) {
            run_batch(&mut cmd, &file, launch)?;
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "sng");

        let pair = native_pty_system().openpty(size(launch.cols, launch.rows))?;
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| anyhow!("{program}: {e:#}"))?;
        drop(pair.slave);

        let emulator = Arc::new(Mutex::new(Emulator::new(launch.cols, launch.rows, launch.scrollback)));
        let exited = Arc::new(AtomicBool::new(false));
        let on_signal = Arc::new(on_signal);
        let (input, queue) = mpsc::channel::<Write>();
        let unread = Arc::new(AtomicUsize::new(0));

        let mut writer = pair.master.take_writer()?;
        let written = unread.clone();
        thread::Builder::new().name("pty-write".into()).spawn(move || {
            for Write { data, reply } in queue {
                if reply {
                    written.fetch_sub(data.len(), Ordering::SeqCst);
                }
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        })?;

        let mut reader = pair.master.try_clone_reader()?;
        let drained = {
            let (emulator, input, on_signal) = (emulator.clone(), input.clone(), on_signal.clone());
            let (done, drained) = mpsc::channel::<()>();
            thread::Builder::new().name("pty-read".into()).spawn(move || {
                let _done = done; // hangs up when the output ends
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                        Ok(n) => {
                            let replies = {
                                let mut e = emulator.lock();
                                e.feed(&buf[..n]);
                                e.take_replies()
                            };
                            if !replies.is_empty() && unread.load(Ordering::SeqCst) < MAX_UNREAD {
                                unread.fetch_add(replies.len(), Ordering::SeqCst);
                                let _ = input.send(Write { data: replies, reply: true });
                            }
                            on_signal(Signal::Output);
                        }
                    }
                }
            })?;
            drained
        };

        let (pid, killer) = (child.process_id(), child.clone_killer());
        {
            let exited = exited.clone();
            thread::Builder::new().name("pty-wait".into()).spawn(move || {
                let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
                exited.store(true, Ordering::SeqCst);
                // Let the last words arrive. A background grandchild (or ConPTY) may keep
                // the output open forever, so do not insist.
                let _ = drained.recv_timeout(Duration::from_millis(300));
                on_signal(Signal::Exited(code));
            })?;
        }
        Ok(Pane { emulator, input, master: Mutex::new(pair.master), killer: Mutex::new(killer), pid, exited })
    }

    pub fn emulator(&self) -> MutexGuard<'_, Emulator> {
        self.emulator.lock()
    }

    pub fn write(&self, data: &[u8]) {
        let _ = self.input.send(Write { data: data.to_vec(), reply: false });
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.emulator().resize(cols, rows);
        let _ = self.master.lock().resize(size(cols, rows));
    }

    pub fn exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Hangs up, and kills whatever ignores that a little later.
    pub fn kill(&self) {
        let jobs = self.hang_up();
        if !jobs.done() {
            thread::spawn(move || jobs.finish());
        }
    }

    /// Asks everything in the pane to end. The answer keeps track of who does.
    pub fn hang_up(&self) -> Jobs {
        let mut jobs = Jobs::default();
        if self.exited() {
            return jobs;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // The child leads its own session and process group; a shell runs its
            // foreground job in another one.
            jobs.groups.push(pid as i32);
            jobs.groups.extend(self.master.lock().process_group_leader().filter(|&g| g > 1 && g != pid as i32));
            for g in &jobs.groups {
                unsafe { libc::kill(-g, libc::SIGHUP) };
            }
            return jobs;
        }
        let _ = self.killer.lock().kill();
        jobs.exited = Some(self.exited.clone());
        jobs
    }
}

/// What was running in a pane when it was hung up on.
#[derive(Default)]
pub struct Jobs {
    #[cfg(unix)]
    groups: Vec<i32>,
    exited: Option<Arc<AtomicBool>>,
}

impl Jobs {
    pub fn done(&self) -> bool {
        #[cfg(unix)]
        if self.groups.iter().any(|g| unsafe { libc::kill(-g, 0) } == 0) {
            return false;
        }
        self.exited.as_ref().is_none_or(|e| e.load(Ordering::SeqCst))
    }

    /// Waits for the end, and brings it about after `GRACE`.
    pub fn finish(self) {
        let start = Instant::now();
        while !self.done() && start.elapsed() < GRACE {
            thread::sleep(Duration::from_millis(15));
        }
        #[cfg(unix)]
        for g in &self.groups {
            unsafe { libc::kill(-g, libc::SIGKILL) };
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn spawn(argv: &[&str]) -> (Pane, mpsc::Receiver<i32>) {
        let (tx, rx) = mpsc::channel();
        let launch = Launch {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: std::env::temp_dir(),
            env: std::env::vars().collect(),
            cols: 40,
            rows: 5,
            scrollback: 100,
        };
        let pane = Pane::spawn(&launch, move |s| {
            if let Signal::Exited(code) = s {
                let _ = tx.send(code);
            }
        });
        (pane.unwrap(), rx)
    }

    fn wait_for(p: &Pane, what: &str) {
        let start = Instant::now();
        while !p.emulator().bottom_text().iter().any(|l| l.contains(what)) {
            assert!(start.elapsed() < Duration::from_secs(5), "no {what:?} in {:?}", p.emulator().bottom_text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn echo_appears_in_snapshot() {
        let (p, _rx) = spawn(&["cat"]);
        p.write(b"ping\r");
        wait_for(&p, "ping");
        p.kill();
    }

    #[test]
    fn exit_code_is_recorded_after_the_last_output() {
        let (p, rx) = spawn(&["sh", "-c", "echo bye; exit 3"]);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(3));
        assert!(p.emulator().bottom_text()[0].contains("bye"));
    }

    #[test]
    fn spawn_missing_command_reports_error() {
        let launch = Launch { argv: vec!["no-such-command-xyz".into()], cwd: "/".into(), env: vec![("PATH".into(), "/bin".into())], cols: 10, rows: 2, scrollback: 0 };
        let e = Pane::spawn(&launch, |_| {}).err().expect("must fail").to_string();
        assert!(e.contains("no-such-command-xyz"), "{e}");
    }

    #[test]
    fn kill_takes_the_whole_tree_down() {
        let (p, rx) = spawn(&["sh", "-c", "trap '' HUP; sleep 100 & echo $! ; wait"]);
        std::thread::sleep(Duration::from_millis(200));
        let sleeper: i32 = p.emulator().bottom_text()[0].trim().parse().unwrap();
        p.kill();
        rx.recv_timeout(Duration::from_secs(5)).expect("a process that ignores the hangup is killed anyway");
        let start = Instant::now();
        while unsafe { libc::kill(sleeper, 0) } == 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "child survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn size_reaches_the_process() {
        let (p, _rx) = spawn(&["sh", "-c", "stty size; read x; stty size; read x"]);
        wait_for(&p, "5 40");
        p.resize(50, 6);
        p.write(b"\r");
        wait_for(&p, "6 50");
        p.kill();
    }

    #[test]
    fn inherited_terminal_identity_is_replaced() {
        let launch = Launch {
            argv: vec!["sh".into(), "-c".into(), "echo [$TERM][$TMUX][$CLAUDECODE][$FOO]; read x".into()],
            cwd: "/".into(),
            env: [("PATH", "/bin:/usr/bin"), ("TERM", "dumb"), ("TMUX", "x"), ("CLAUDECODE", "1"), ("FOO", "bar")].map(|(k, v)| (k.to_string(), v.to_string())).to_vec(),
            cols: 60,
            rows: 3,
            scrollback: 0,
        };
        let p = Pane::spawn(&launch, |_| {}).unwrap();
        wait_for(&p, "[xterm-256color][][][bar]");
        p.kill();
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    fn spawn(argv: &[&str]) -> (Pane, mpsc::Receiver<i32>) {
        let (tx, rx) = mpsc::channel();
        let launch = Launch { argv: argv.iter().map(|s| s.to_string()).collect(), cwd: std::env::temp_dir(), env: std::env::vars().collect(), cols: 60, rows: 8, scrollback: 100 };
        let pane = Pane::spawn(&launch, move |s| {
            if let Signal::Exited(code) = s {
                let _ = tx.send(code);
            }
        });
        (pane.unwrap(), rx)
    }

    fn wait_for(p: &Pane, what: &str) {
        let start = Instant::now();
        while !p.emulator().bottom_text().iter().any(|l| l.contains(what)) {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what:?} in {:?}", p.emulator().bottom_text());
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn output_and_exit_code_arrive() {
        let (p, rx) = spawn(&["cmd.exe", "/c", "echo hello from cmd& exit 3"]);
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(3));
        wait_for(&p, "hello from cmd");
    }

    #[test]
    fn a_batch_file_is_started_rather_than_the_script_next_to_it() {
        // What npm installs.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool"), "#!/bin/sh\n").unwrap();
        std::fs::write(dir.path().join("tool.cmd"), "@echo started with %1\r\n").unwrap();
        let path = format!("{};{}", dir.path().display(), std::env::var("PATH").unwrap());
        let env = std::env::vars().filter(|(k, _)| !k.eq_ignore_ascii_case("PATH")).chain([("PATH".into(), path)]).collect();
        let p = Pane::spawn(&Launch { argv: vec!["tool".into(), "this".into()], cwd: std::env::temp_dir(), env, cols: 60, rows: 8, scrollback: 100 }, |_| {}).unwrap();
        wait_for(&p, "started with this");
    }

    #[test]
    fn a_batch_file_runs_nothing_but_itself() {
        let dir = tempfile::tempdir().unwrap();
        let (bin, repo) = (dir.path().join("with blank"), dir.path().join("repo"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        // Like a shim of npm, which starts a bare `node`.
        std::fs::write(bin.join("tool.cmd"), "@echo got %*\r\n@helper\r\n@echo end\r\n").unwrap();
        std::fs::write(repo.join("helper.cmd"), "@echo planted\r\n").unwrap();
        let path = format!("{};{}", bin.display(), std::env::var("PATH").unwrap());
        let env: Vec<_> = std::env::vars().filter(|(k, _)| !["PATH", "NODEFAULTCURRENTDIRECTORYINEXEPATH"].contains(&k.to_uppercase().as_str())).chain([("PATH".into(), path)]).collect();
        let start = |program: &str, arg: &str| {
            let argv = vec![program.to_string(), "--flag".into(), arg.to_string()];
            Pane::spawn(&Launch { argv, cwd: repo.clone(), env: env.clone(), cols: 80, rows: 12, scrollback: 100 }, |_| {})
        };
        let full = bin.join("tool").display().to_string();
        for program in ["tool", "tool.cmd", &full, &format!("{full}.CMD")] {
            for bad in ["a&echo", "a|more", "a>b", "a^b", "x\" & echo", "50%", "one\ntwo"] {
                assert!(start(program, bad).is_err(), "{program} {bad:?}");
            }
        }
        for program in ["tool", "tool.cmd", &full, &format!("{full}.CMD")] {
            for good in ["fix A & B | C > D!", r"C:\Users\me\x.json", "a;b,c=(d)", "it's"] {
                let p = start(program, good).unwrap_or_else(|e| panic!("{program} {good:?}: {e}"));
                wait_for(&p, "end");
                let text = p.emulator().bottom_text().join("\n");
                assert!(text.contains(good) && !text.contains("planted"), "{program} {good:?}: {text}");
            }
        }
        // Programs read their arguments themselves.
        assert!(spawn(&["cmd.exe", "/c", "echo a&exit 0"]).1.recv_timeout(Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn typing_reaches_the_process() {
        let (p, rx) = spawn(&["cmd.exe"]);
        wait_for(&p, ">");
        p.write(b"echo two%RANDOM:~0,0%words\r");
        wait_for(&p, "twowords");
        p.write(b"exit 5\r");
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(5));
    }

    #[test]
    fn kill_ends_the_process() {
        let (p, rx) = spawn(&["cmd.exe"]);
        wait_for(&p, ">");
        p.kill();
        rx.recv_timeout(Duration::from_secs(10)).expect("killed");
    }

    #[test]
    fn missing_command_reports_error() {
        let launch = Launch { argv: vec!["no-such-command-xyz".into()], cwd: std::env::temp_dir(), env: std::env::vars().collect(), cols: 10, rows: 2, scrollback: 0 };
        assert!(Pane::spawn(&launch, |_| {}).err().expect("must fail").to_string().contains("no-such-command-xyz"));
    }
}
