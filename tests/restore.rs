//! After a stop, a crash or a reboot, everything comes back.
#![cfg(unix)]
mod common;
use common::*;
use sng::layout::{Dir, Node};
use sng::proto::*;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A claude that notes how it was started, and reports through the hook like the real one.
/// Told `quit` it leaves, told `work` it is busy, told `ask` it wants a permission.
struct Den {
    s: Server,
    log: PathBuf,
}

impl Den {
    fn new(config: &str) -> Den {
        let s = Server::with(&[], &format!("shell = [\"cat\"]\n{config}"));
        let log = s.path().join("starts");
        std::fs::write(&log, "").unwrap();
        script(
            s.path(),
            "claude",
            r#"printf '%s\n' "$(basename "$PWD")|$*" >> "$(dirname "$0")/starts"
fire() { printf '%s' "$1" | "$SNG_BIN" hook; }
id=$(basename "$PWD")-talk
printf '\033]0;\342\234\263 job\007'; echo ready
while read x; do
  case "$x" in
    quit) exit 0;;
    work) printf '\033]0;\342\240\202 job\007'; fire "{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"$id\"}"; echo working;;
    ask) fire "{\"hook_event_name\":\"PermissionRequest\",\"session_id\":\"$id\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"rm -rf build\"}}"; echo asking;;
    clear) fire "{\"hook_event_name\":\"SessionEnd\",\"session_id\":\"$id\",\"reason\":\"clear\"}"; echo cleared;;
    *) fire "{\"hook_event_name\":\"UserPromptSubmit\",\"session_id\":\"$id\"}"; fire "{\"hook_event_name\":\"Stop\",\"session_id\":\"$id\",\"last_assistant_message\":\"All done.\"}"; echo "heard $x";;
  esac
done"#,
        );
        Den { s, log }
    }

    fn agent(&self, c: &mut Client, folder: &str, args: &[&str], split: Option<(PaneId, Dir)>, say: &str) -> PaneId {
        let cwd = self.s.path().join(folder);
        std::fs::create_dir_all(&cwd).unwrap();
        let mut argv = vec![self.s.path().join("claude").to_str().unwrap().to_string()];
        argv.extend(args.iter().map(|s| s.to_string()));
        let mut env: Vec<_> = std::env::vars().collect();
        env.push(("SNG_BIN".into(), BIN.into()));
        let p = c.spawn_spec(SpawnSpec { argv, cwd: Some(cwd), split, env, ..Default::default() });
        c.wait_text(p, "ready");
        if !say.is_empty() {
            c.type_in(p, &format!("{say}\r"));
            c.wait_text(p, match say {
                "work" => "working",
                "ask" => "asking",
                _ => "heard",
            });
        }
        p
    }

    /// Commands the agents were started with since the last look, without their settings.
    fn starts(&self) -> Vec<String> {
        let all = std::fs::read_to_string(&self.log).unwrap();
        std::fs::write(&self.log, "").unwrap();
        let mut v: Vec<String> = all.lines().map(|l| {
            let words: Vec<&str> = l.split(' ').collect();
            let at = words.iter().position(|w| w.ends_with("--settings"));
            match at {
                Some(i) => [&words[..i], &[words[i].trim_end_matches("--settings")], &words[i + 2..]].concat().join(" ").replace("| ", "|").trim().to_string(),
                None => l.to_string(),
            }
        }).collect();
        v.sort();
        v
    }

    fn kill_server(&mut self) {
        let mut child = self.s.child.take().unwrap();
        child.kill().unwrap(); // no chance to save anything
        child.wait().unwrap();
    }

    fn saved(&self) -> String {
        std::fs::read_to_string(self.s.path().join("session.json")).unwrap_or_default()
    }

    fn wait_saved(&self, text: &str) {
        let start = Instant::now();
        while !self.saved().contains(text) {
            assert!(start.elapsed() < Duration::from_secs(6), "{text} is not saved: {}", self.saved());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn restart(&mut self) -> Client {
        std::thread::sleep(Duration::from_millis(100));
        self.s.envs = vec![("SNG_BIN".into(), BIN.into())];
        self.s.begin();
        self.s.client()
    }
}

#[test]
fn a_stop_is_not_the_end() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    let auth = d.agent(&mut c, "auth", &["--model", "opus", "fix the login"], None, "hello");
    let shell = c.spawn_spec(SpawnSpec { cwd: Some(d.s.path().join("auth")), split: Some((auth, Dir::Down)), env: std::env::vars().collect(), ..Default::default() });
    let silent = d.agent(&mut c, "silent", &["--verbose"], None, "");
    let busy = d.agent(&mut c, "busy", &[], Some((silent, Dir::Right)), "work");
    let asks = d.agent(&mut c, "asks", &[], None, "ask");
    c.wait_status(busy, Status::Working);
    c.wait_status(asks, Status::Blocked);
    c.send(ClientMsg::Rename { pane: auth, name: "ログイン".into() });
    let tab = c.pane(auth).unwrap().tab;
    c.send(ClientMsg::Ratio { tab, path: vec![], ratio: 0.7 });
    c.send(ClientMsg::Focus { pane: auth });
    c.until("the split", |c| c.state.tabs[0].focus == auth && matches!(c.state.tabs[0].root, Node::Split { ratio, .. } if ratio > 0.6));
    assert_eq!(d.starts(), ["asks|", "auth|--model opus fix the login", "busy|", "silent|--verbose"]);
    let _ = shell;

    let out = d.s.cli(&["stop"]);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains('5'), "says what it remembers: {out:?}");
    d.s.child.take().unwrap().wait().unwrap();
    assert!(String::from_utf8_lossy(&d.s.cli(&["ls"]).stdout).contains("`sng`"));

    let mut c = d.restart();
    c.until("all five", |c| c.state.panes.len() == 5 && c.state.tabs.len() == 3 && c.state.tabs[2].root.panes().len() == 1);
    c.until("the tree", |c| matches!(c.state.tabs[0].root, Node::Split { dir: Dir::Down, ratio, .. } if (ratio - 0.7).abs() < 0.001));
    let find = |c: &Client, folder: &str| c.state.panes.iter().find(|p| p.kind == Kind::Claude && p.cwd.trim_end_matches('/').ends_with(folder)).unwrap().clone();
    let login = find(&c, "auth");
    assert_eq!((login.name.as_str(), c.state.tabs[0].focus), ("ログイン", login.id));
    assert!(matches!(c.state.tabs[1].root, Node::Split { dir: Dir::Right, .. }));
    let (busy, asks, silent) = (find(&c, "busy"), find(&c, "asks"), find(&c, "silent"));
    for p in [login.id, busy.id, asks.id, silent.id] {
        c.wait_text(p, "ready");
    }
    assert_eq!(d.starts(), ["asks|--resume asks-talk", "auth|--model opus --resume auth-talk", "busy|--resume busy-talk", "silent|--verbose"], "conversations go on, prompts are not repeated");
    // Who was cut off is in line, with the reason.
    c.until("the one at work", |c| c.pane(busy.id).is_some_and(|p| p.status == Status::Done && p.gist.contains("in the middle")));
    c.until("the one that asked", |c| c.pane(asks.id).is_some_and(|p| p.status == Status::Done && p.gist.contains("rm -rf build")));
    std::thread::sleep(Duration::from_millis(1000));
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.pane(silent.id).unwrap().status, Status::Idle);
    assert_eq!(c.pane(busy.id).unwrap().status, Status::Done, "and stays there until someone looks");
}

#[test]
fn a_crash_loses_nothing() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    d.agent(&mut c, "one", &[], None, "hello");
    d.wait_saved("one-talk");
    d.starts();
    d.kill_server();
    let mut c = d.restart();
    c.until("it", |c| c.state.panes.len() == 1);
    let p = c.state.panes[0].id;
    c.wait_text(p, "ready");
    assert_eq!(d.starts(), ["one|--resume one-talk"]);
}

#[test]
fn a_shutdown_takes_the_agents_first() {
    // They leave politely, one after the other, and then the server is killed. That must
    // not look as if the human had closed them all.
    let mut d = Den::new("");
    let mut c = d.s.client();
    let a = d.agent(&mut c, "one", &[], None, "hello");
    let b = d.agent(&mut c, "two", &[], None, "hello");
    d.wait_saved("two-talk");
    for p in [a, b] {
        c.type_in(p, "quit\r");
    }
    c.until("both gone", |c| c.state.panes.is_empty());
    std::thread::sleep(Duration::from_millis(2500));
    d.kill_server();
    let mut c = d.restart();
    c.until("both back", |c| c.state.panes.len() == 2);
}

#[test]
fn what_the_human_ends_stays_ended() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    let a = d.agent(&mut c, "one", &[], None, "hello");
    d.agent(&mut c, "two", &[], None, "hello");
    d.wait_saved("two-talk");
    c.send(ClientMsg::Kill { pane: a });
    c.until("one left", |c| c.state.panes.len() == 1);
    let start = Instant::now();
    while d.saved().contains("one-talk") {
        assert!(start.elapsed() < Duration::from_secs(5), "{}", d.saved());
        std::thread::sleep(Duration::from_millis(20));
    }
    d.kill_server();
    let mut c = d.restart();
    c.until("the other one", |c| c.state.panes.len() == 1);
    assert!(c.state.panes[0].cwd.contains("two"));
}

#[test]
fn it_can_be_told_to_forget() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    d.agent(&mut c, "one", &[], None, "hello");
    d.wait_saved("one-talk");
    assert!(d.s.cli(&["stop", "--forget"]).status.success());
    d.s.child.take().unwrap().wait().unwrap();
    assert!(d.saved().is_empty());
    let mut c = d.restart();
    std::thread::sleep(Duration::from_millis(600));
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert!(c.state.panes.is_empty());

    let mut d = Den::new("restore = false");
    let mut c = d.s.client();
    d.agent(&mut c, "one", &[], None, "hello");
    assert!(d.s.cli(&["stop"]).status.success());
    d.s.child.take().unwrap().wait().unwrap();
    assert!(d.saved().is_empty());
}

#[test]
fn a_cleared_conversation_is_not_dug_up() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    let p = d.agent(&mut c, "one", &[], None, "hello");
    d.wait_saved("one-talk");
    c.type_in(p, "clear\r");
    c.wait_text(p, "cleared");
    d.starts();
    d.s.cli(&["stop"]);
    d.s.child.take().unwrap().wait().unwrap();
    let mut c = d.restart();
    c.until("it", |c| c.state.panes.len() == 1);
    let p = c.state.panes[0].id;
    c.wait_text(p, "ready");
    assert_eq!(d.starts(), ["one|"]);
}

#[test]
fn what_cannot_come_back_yet_is_kept() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    d.agent(&mut c, "gone", &[], None, "hello");
    d.agent(&mut c, "here", &[], None, "hello");
    d.agent(&mut c, "open", &[], None, "hello");
    d.s.cli(&["stop"]);
    d.s.child.take().unwrap().wait().unwrap();
    // One folder is not mounted, and one conversation has been opened elsewhere.
    std::fs::rename(d.s.path().join("gone"), d.s.path().join("away")).unwrap();
    let mut other = Command::new(d.s.path().join("claude")).args(["--resume", "open-talk"]).current_dir(d.s.path().join("open")).env("SNG_BIN", BIN).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let mut c = d.restart();
    let mut said = String::new();
    let start = Instant::now();
    while said.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(8), "nothing was said");
        if let ServerMsg::Error(e) = c.recv() {
            said = e;
        }
    }
    assert!(said.contains("gone") && said.contains("open"), "{said}");
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.state.panes.len(), 1);
    other.kill().unwrap();
    other.wait().unwrap();
    std::fs::rename(d.s.path().join("away"), d.s.path().join("gone")).unwrap();
    d.s.cli(&["stop"]);
    d.s.child.take().unwrap().wait().unwrap();
    let mut c = d.restart();
    c.until("everyone", |c| c.state.panes.len() == 3);
}

#[test]
fn a_command_line_call_wakes_nobody() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    d.agent(&mut c, "one", &[], None, "hello");
    d.s.cli(&["stop"]);
    d.s.child.take().unwrap().wait().unwrap();
    d.s.begin();
    assert!(d.s.cli(&["new", "--", "cat"]).status.success());
    std::thread::sleep(Duration::from_millis(2000));
    assert_eq!(String::from_utf8_lossy(&d.s.cli(&["ls"]).stdout).lines().filter(|l| l.contains("cat") || l.contains("claude")).count(), 1);
    assert!(d.saved().contains("one-talk"), "but it is still remembered");
    let mut c = d.s.client(); // someone opens the screen
    c.until("both", |c| c.state.panes.len() == 2);
}

/// Opens a shell in a folder and types a command that starts a claude there.
fn typed(d: &Den, c: &mut Client, folder: &str, command: &str) -> PaneId {
    let cwd = d.s.path().join(folder);
    std::fs::create_dir_all(&cwd).unwrap();
    let path = format!("{}:{}", d.s.path().display(), std::env::var("PATH").unwrap());
    let env = std::env::vars().filter(|(k, _)| k != "PATH").chain([("SNG_BIN".into(), BIN.into()), ("PATH".into(), path)]).collect();
    let p = c.spawn_spec(SpawnSpec { argv: vec!["sh".into()], cwd: Some(cwd), env, ..Default::default() });
    c.type_in(p, &format!("{command}\r"));
    c.wait_text(p, "ready");
    c.until("a claude", |c| c.pane(p).is_some_and(|p| p.kind == Kind::Claude));
    p
}

/// What the server says it could not bring back.
fn complaint(c: &mut Client) -> String {
    loop {
        if let ServerMsg::Error(e) = c.recv() {
            return e;
        }
    }
}

/// Stops the server and starts it with our claude in its PATH.
fn reopen(d: &mut Den) -> Client {
    d.s.cli(&["stop"]);
    d.s.child.take().unwrap().wait().unwrap();
    d.starts();
    d.s.envs = vec![("SNG_BIN".into(), BIN.into()), ("PATH".into(), format!("{}:{}", d.s.path().display(), std::env::var("PATH").unwrap()))];
    d.s.begin();
    d.s.client()
}

#[test]
fn what_was_typed_into_a_shell_comes_back_without_its_powers() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    typed(&d, &mut c, "typed", "claude --dangerously-skip-permissions --model opus --mcp-config x --tools Read");
    d.wait_saved("--tools");
    assert!(!d.saved().contains("--dangerously") && !d.saved().contains("--mcp-config"), "{}", d.saved());
    let mut c = reopen(&mut d);
    c.until("it", |c| c.state.panes.len() == 1 && c.state.panes[0].kind == Kind::Claude);
    let p = c.state.panes[0].id;
    c.wait_text(p, "ready");
    assert_eq!(d.starts(), ["typed|--model opus --tools Read --continue"]);
}

#[test]
fn an_agent_only_the_shell_knows_leaves_a_shell() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    typed(&d, &mut c, "alias", "claude");
    d.wait_saved("\"inside\": true");
    std::fs::rename(d.s.path().join("claude"), d.s.path().join("elsewhere")).unwrap();
    let mut c = reopen(&mut d);
    let said = complaint(&mut c);
    assert!(said.contains("claude:alias"), "{said}");
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.state.panes.iter().map(|p| &p.kind).collect::<Vec<_>>(), [&Kind::Other]);
}

#[test]
fn a_conversation_that_is_open_elsewhere_is_not_forgotten() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    let p = typed(&d, &mut c, "open", "claude");
    c.type_in(p, "hello\r");
    d.wait_saved("open-talk");
    let mut other = Command::new(d.s.path().join("claude")).args(["--resume", "open-talk"]).current_dir(d.s.path().join("open")).env("SNG_BIN", BIN).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut c = reopen(&mut d);
    let said = complaint(&mut c);
    let _ = other.kill();
    let _ = other.wait();
    assert!(said.contains("claude:open"), "{said}");
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.state.panes.len(), 0, "no shell in its place");
    assert!(d.saved().contains("open-talk"), "{}", d.saved());
}

#[test]
fn nobody_comes_back_without_their_sandbox() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    // Any program that starts another and waits for it.
    typed(&d, &mut c, "inner", "perl -e 'system @ARGV' claude --dangerously-skip-permissions");
    let cwd = d.s.path().join("outer");
    std::fs::create_dir_all(&cwd).unwrap();
    let argv = ["perl", "-e", "system @ARGV", d.s.path().join("claude").to_str().unwrap()].map(String::from).to_vec();
    let env = std::env::vars().chain([("SNG_BIN".into(), BIN.into())]).collect();
    let outer = c.spawn_spec(SpawnSpec { argv, cwd: Some(cwd), env, ..Default::default() });
    c.until("a claude", |c| c.pane(outer).is_some_and(|p| p.kind == Kind::Claude));
    let start = Instant::now();
    while d.saved().matches("\"inside\": true").count() != 2 {
        assert!(start.elapsed() < Duration::from_secs(6), "{}", d.saved());
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut c = reopen(&mut d);
    let said = complaint(&mut c);
    assert!(said.contains("inner") && said.contains("outer"), "{said}");
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.state.panes.iter().map(|p| &p.kind).collect::<Vec<_>>(), [&Kind::Other, &Kind::Other], "shells in their place");
    assert!(d.starts().is_empty());
}

#[test]
fn a_private_command_is_not_written_down() {
    let mut d = Den::new("");
    let mut c = d.s.client();
    let cwd = d.s.path().join("quiet");
    std::fs::create_dir_all(&cwd).unwrap();
    let argv = [d.s.path().join("claude").to_str().unwrap(), "--model", "opus", "--append-system-prompt", "KEY-1"].map(String::from).to_vec();
    let env = std::env::vars().chain([("SNG_BIN".into(), BIN.into())]).collect();
    let p = c.spawn_spec(SpawnSpec { argv, cwd: Some(cwd), env, private: true, ..Default::default() });
    c.wait_text(p, "ready");
    d.wait_saved("opus");
    assert!(!d.saved().contains("KEY-1"), "{}", d.saved());
    let mut c = reopen(&mut d);
    c.until("it", |c| c.state.panes.len() == 1);
    let p = c.state.panes[0].id;
    c.wait_text(p, "ready");
    assert_eq!(d.starts(), ["quiet|--model opus"]);
}
