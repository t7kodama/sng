//! Moving in from herdr, with a herdr and agents that only pretend.
#![cfg(unix)]
mod common;
use common::*;
use sng::layout::{Dir, Node};
use sng::proto::*;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// A home with a herdr session in it. `$H/running` exists while that herdr runs.
struct Home {
    s: Server,
    bin: PathBuf,
}

impl Home {
    /// `herdr`: 0 stopped, 1 running, 2 running, but its file is written only at the end
    fn new(herdr: u8) -> Home {
        let running = herdr > 0;
        let s = Server::with(&[], "claude_hooks = false\nshell = [\"cat\"]\n");
        let h = s.path().to_path_buf();
        let bin = h.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(h.join("cfg/herdr")).unwrap();
        for d in ["w0", "w1", "w2", "w3", "w4"] {
            std::fs::create_dir_all(h.join(d)).unwrap();
        }
        let saved = include_str!("data/herdr-session.json").replace('@', &h.to_string_lossy());
        let file = if herdr == 2 { "final.json" } else { "cfg/herdr/session.json" };
        std::fs::write(h.join(file), saved.replacen("0.5", "0.3", 1)).unwrap();
        std::fs::write(h.join("snapshot"), include_str!("data/herdr-snapshot.json").replace('@', &h.to_string_lossy())).unwrap();
        if running {
            std::fs::write(h.join("running"), "").unwrap();
        }
        script(
            &bin,
            "herdr",
            r#"echo "$*" >> "$H/calls"
case "$*" in
  "session list --json") [ -e "$H/running" ] && r=true || r=false; echo '{"sessions":[{"default":true,"name":"default","running":'$r'}]}';;
  "agent list") echo '{"result":{"agents":[{"pane_id":"w2:p1","agent":"codex","agent_status":"working"},{"pane_id":"w1:p1","agent":"claude","agent_status":"idle"}]}}';;
  "pane process-info"*) echo '{"result":{"process_info":{"foreground_processes":[]}}}';;
  "api snapshot") [ -e "$H/final.json" ] && cat "$H/snapshot" || exit 2;;
  "server stop") rm "$H/running"; [ -e "$H/final.json" ] && mv "$H/final.json" "$H/cfg/herdr/session.json";;
esac"#,
        );
        for agent in ["claude", "codex"] {
            script(&bin, agent, r#"echo "$(basename "$0") $* in $(basename "$PWD")"; cat"#);
        }
        Home { s, bin }
    }

    fn import(&self, args: &[&str]) -> Output {
        let mut c: Command = self.s.command(&["import", "herdr"]);
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap());
        c.args(args).env("PATH", path).env("H", self.s.path()).env("XDG_CONFIG_HOME", self.s.path().join("cfg")).env_remove("HERDR_ENV").env_remove("HERDR_PANE_ID");
        c.env("LC_ALL", "C").stdin(Stdio::null()).output().unwrap()
    }

    fn herdr_was_stopped(&self) -> bool {
        std::fs::read_to_string(self.s.path().join("calls")).unwrap_or_default().contains("stop")
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn everything_moves_with_its_conversation() {
    let h = Home::new(1);
    let before = std::fs::read(h.s.path().join("cfg/herdr/session.json")).unwrap();
    let out = h.import(&["--yes"]);
    assert!(out.status.success() && text(&out).contains("moved 6"), "{}", text(&out));
    assert!(text(&out).contains("1 agents are working"), "{}", text(&out));
    assert!(h.herdr_was_stopped() && !h.s.path().join("running").exists());
    assert_eq!(std::fs::read(h.s.path().join("cfg/herdr/session.json")).unwrap(), before, "herdr's file is only read");

    let mut c = h.s.client();
    c.until("six panes", |c| c.state.panes.len() == 6);
    let names: Vec<&str> = c.state.panes.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names[0], "決済API");
    assert!(names.contains(&"auth fix") && names.contains(&"worker") && names.contains(&"決済API/ログ"), "{names:?}");
    assert_eq!(c.state.tabs.len(), 4);
    let Node::Split { dir: Dir::Right, ratio, a, .. } = &c.state.tabs[0].root else { panic!("{:?}", c.state.tabs[0]) };
    assert!((ratio - 0.3).abs() < 0.001 && a.panes() == [c.state.panes[0].id], "{:?}", c.state.tabs[0]);
    assert_eq!(c.state.tabs[0].focus, c.state.panes[0].id);
    assert!(matches!(c.state.tabs[3].root, Node::Split { dir: Dir::Down, .. }));
    let first = c.state.panes[0].id;
    c.wait_text(first, "in w0"); // the pane is narrow, the beginning may have scrolled away
    let p = c.pane(first).unwrap();
    assert_eq!(p.argv, ["claude", "--resume", "86caecbe-2500-4cbe-9be8-31abf5af538f"]);
    assert!(p.cwd.ends_with("w0"), "{}", p.cwd);
    let codex = c.state.panes.iter().find(|p| p.argv[0] == "codex").expect("found by asking, not in the file").id;
    c.wait_text(codex, "codex resume --last in w3");

    // Once more: nobody is started twice.
    let again = h.import(&["--yes", "--agents-only"]);
    assert!(text(&again).contains("in sng already"), "{}", text(&again));
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    let claudes = c.state.panes.iter().filter(|p| p.argv[0] == "claude").count();
    assert_eq!(claudes, 3);
}

#[test]
fn a_herdr_that_has_not_saved_yet_can_move_too() {
    let h = Home::new(2);
    let out = h.import(&["--dry-run"]);
    assert!(out.status.success() && text(&out).contains("7 terminals in 4 tabs"), "{}", text(&out));
    let out = h.import(&["--yes"]);
    assert!(out.status.success() && text(&out).contains("moved 6"), "what it saved in the end counts: {}", text(&out));
    let mut c = h.s.client();
    c.until("six panes", |c| c.state.panes.len() == 6);
    let Node::Split { ratio, .. } = &c.state.tabs[0].root else { panic!("{:?}", c.state.tabs[0]) };
    assert!((ratio - 0.3).abs() < 0.001);
}

#[test]
fn looking_changes_nothing() {
    let h = Home::new(1);
    for args in [&["--dry-run"][..], &[][..]] {
        let out = h.import(args);
        assert_eq!(out.status.success(), args.len() == 1, "without a terminal it needs --yes: {}", text(&out));
        assert!(text(&out).contains("goes on with its conversation") && text(&out).contains("auth fix"), "{}", text(&out));
    }
    assert!(!h.herdr_was_stopped() && h.s.path().join("running").exists());
    assert!(String::from_utf8_lossy(&h.s.cli(&["ls"]).stdout).contains("nothing is running"));
}

#[test]
fn it_does_not_saw_off_the_branch_it_sits_on() {
    let h = Home::new(1);
    let path = format!("{}:{}", h.bin.display(), std::env::var("PATH").unwrap());
    let mut c = h.s.command(&["import", "herdr", "--yes"]);
    let out = c.env("PATH", path).env("H", h.s.path()).env("XDG_CONFIG_HOME", h.s.path().join("cfg")).env("HERDR_ENV", "1").output().unwrap();
    assert!(!out.status.success() && text(&out).contains("inside herdr"), "{}", text(&out));
    assert!(!h.herdr_was_stopped());
}

#[test]
fn what_is_gone_is_left_out_and_named() {
    let h = Home::new(0);
    std::fs::remove_dir(h.s.path().join("w1")).unwrap();
    std::fs::remove_file(h.bin.join("codex")).unwrap();
    let out = h.import(&["--yes", "--agents-only"]);
    assert!(out.status.success() && text(&out).contains("auth fix: its folder is gone"), "{}", text(&out));
    let mut c = h.s.client();
    c.until("the two that are left", |c| c.state.panes.len() == 2);
    assert!(c.state.panes.iter().all(|p| p.argv[..2] == ["claude", "--resume"]), "{:?}", c.state.panes);
    assert!(!h.herdr_was_stopped(), "it was not running");
}

#[test]
fn without_herdr_it_says_so() {
    let h = Home::new(0);
    std::fs::remove_file(h.s.path().join("cfg/herdr/session.json")).unwrap();
    let out = h.import(&["--yes"]);
    assert!(!out.status.success() && text(&out).contains("no herdr session"), "{}", text(&out));
    let out = h.s.cli(&["import"]);
    assert!(!out.status.success() && text(&out).contains("sng import herdr"));
}
