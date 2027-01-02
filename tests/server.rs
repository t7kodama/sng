//! The server as its clients see it, over a real connection to a real process.
#![cfg(unix)]
mod common;
use common::*;
use sng::layout::Dir;
use sng::proto::*;
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn spawn_type_and_see_output() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    c.type_in(p, "marco\r");
    c.wait_text(p, "marco");
    c.until("activity", |c| c.chars.get(&p).is_some_and(|&n| n >= 5));
    assert!(c.events.iter().any(|e| e.0 == p && matches!(e.1, Event::Spawned { .. })));
}

/// Counts how often the whole state arrives until something has happened.
fn states_until(c: &mut Client, ok: impl Fn(&Client) -> bool) -> usize {
    let (mut n, start) = (0, Instant::now());
    while !ok(c) {
        assert!(start.elapsed() < Duration::from_secs(8), "{:#?}\n{:#?}", c.state, c.screens);
        n += matches!(c.recv(), ServerMsg::State(_)) as usize;
    }
    n
}

#[test]
fn typing_is_no_news() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    let mut states = 0;
    for n in 1..=20 {
        c.type_in(p, "x");
        states += states_until(&mut c, |c| c.screens.get(&p).is_some_and(|s| s[0].len() == n));
    }
    assert!(states < 10, "{states} states for 20 keys");
}

#[test]
fn a_turning_spinner_is_no_news_but_a_new_topic_is() {
    let s = Server::start();
    let agent = script(
        s.path(),
        "claude",
        r#"for a in 0 1 2; do for b in 0 1 2 3 4 5 6 7; do printf "\033]0;\342\240\2$a$b job\007"; sleep 0.1; done; done
echo turned; read x; printf '\033]0;\342\240\220 next\007'; sleep 60"#,
    );
    let mut c = s.client();
    let p = c.spawn(&[agent.to_str().unwrap()]);
    let states = states_until(&mut c, |c| c.screens.get(&p).is_some_and(|s| s[0] == "turned"));
    // The scanner has its own news twice a second.
    assert!(states < 15, "{states} states for 24 pictures");
    assert_eq!(c.pane(p).unwrap().topic, "job");
    c.type_in(p, "\r");
    c.until("the new topic", |c| c.pane(p).unwrap().topic == "next");
}

#[test]
fn works_over_tcp() {
    let s = Server::with(&[("SNG_TRANSPORT", "tcp")], "");
    assert!(s.path().join("server.addr").exists());
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    c.type_in(p, "polo\r");
    c.wait_text(p, "polo");
}

#[test]
fn survives_client_disconnect() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sh", "-c", "read x; echo got $x; sleep 60"]);
    drop(c);
    let mut c = s.client();
    c.until("the pane is still there", |c| c.pane(p).is_some());
    c.type_in(p, "again\r");
    c.wait_text(p, "got again");
}

#[test]
fn stale_endpoint_is_replaced() {
    let mut s = Server::start();
    let mut child = s.child.take().unwrap();
    child.kill().unwrap(); // SIGKILL: no chance to clean up
    child.wait().unwrap();
    assert!(s.path().join("server.sock").exists());
    let out = s.cli(&["new", "--name", "phoenix", "--", "cat"]);
    assert!(out.status.success(), "{out:?}");
    let ls = String::from_utf8(s.cli(&["ls"]).stdout).unwrap();
    assert!(ls.contains("phoenix"), "{ls}");
    assert!(s.cli(&["stop"]).status.success());
}

#[test]
fn second_server_bows_out() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    let out = s.cli(&["server"]); // returns instead of serving
    assert!(!out.status.success());
    let mut c = s.client();
    c.until("the first server is undisturbed", |c| c.pane(p).is_some());
}

#[test]
fn flood_does_not_block_input() {
    let s = Server::start();
    let mut c = s.client();
    let _noise = c.spawn(&["yes", "flooding the terminal with text"]);
    let p = c.spawn(&["cat"]);
    std::thread::sleep(Duration::from_millis(300));
    let start = Instant::now();
    c.type_in(p, "still alive\r");
    c.wait_text(p, "still alive");
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
}

#[test]
fn a_client_that_stops_reading_harms_nobody() {
    let s = Server::start();
    let mut stuck = s.client();
    let _noise = stuck.spawn(&["yes", "x"]);
    std::thread::sleep(Duration::from_millis(1500)); // its socket fills up
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    c.type_in(p, "fine\r");
    c.wait_text(p, "fine");
}

#[test]
fn two_clients_see_same_screen() {
    let s = Server::start();
    let (mut a, mut b) = (s.client(), s.client());
    let p = a.spawn(&["cat"]);
    a.type_in(p, "shared\r");
    a.wait_text(p, "shared");
    b.wait_text(p, "shared");
}

#[test]
fn kill_removes_pane_and_tab() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    c.until("listed", |c| c.pane(p).is_some());
    c.send(ClientMsg::Kill { pane: p });
    c.until("gone", |c| c.state.panes.is_empty() && c.state.tabs.is_empty());
    assert!(c.events.contains(&(p, Event::Closed)));
}

#[test]
fn stop_ends_server_and_children() {
    let mut s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sh", "-c", "trap '' HUP; echo pid $$; while :; do sleep 1; done"]);
    c.wait_text(p, "pid ");
    let pid: i32 = c.screens[&p][0].trim_start_matches("pid ").trim().parse().unwrap();
    assert!(s.cli(&["stop"]).status.success());
    let mut child = s.child.take().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "server lingers");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!is_running(pid), "agent outlived the server");
    assert!(!s.path().join("server.sock").exists());
}

#[test]
fn split_shares_the_area() {
    let s = Server::start();
    let mut c = s.client();
    let a = c.spawn(&["cat"]);
    c.until("listed", |c| c.pane(a).is_some());
    let tab = c.pane(a).unwrap().tab;
    c.send(ClientMsg::View { tab: Some(tab), cols: 81, rows: 20, peek: false, away: false });
    let b = c.spawn_spec(SpawnSpec { argv: vec!["cat".into()], split: Some((a, Dir::Right)), env: std::env::vars().collect(), ..Default::default() });
    c.until("both sized", |c| c.last.get(&a).is_some_and(|u| u.cols == 40) && c.last.get(&b).is_some_and(|u| (u.cols, u.rows) == (40, 20)));
    assert_eq!(c.state.tabs.len(), 1);
    assert_eq!(c.state.tabs[0].focus, b);
    c.send(ClientMsg::Zoom { pane: a });
    c.until("zoomed", |c| c.last[&a].cols == 81);
    c.send(ClientMsg::Kill { pane: b });
    c.until("one left", |c| c.state.panes.len() == 1 && c.state.tabs[0].zoom.is_none());
}

#[test]
fn unopened_panes_already_have_the_right_size() {
    // Opening one must show its screen at once, not a blank one that is being redrawn.
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    c.send(ClientMsg::View { tab: None, cols: 130, rows: 41, peek: false, away: false });
    c.until("resized without being opened", |c| c.last.get(&p).is_some_and(|u| (u.cols, u.rows) == (130, 41)));
    // Someone else's open tab is theirs.
    let tab = c.pane(p).unwrap().tab;
    let mut other = s.client();
    other.send(ClientMsg::View { tab: Some(tab), cols: 90, rows: 30, peek: false, away: false });
    other.until("resized by the one who looks", |c| c.last.get(&p).is_some_and(|u| u.cols == 90));
    c.send(ClientMsg::View { tab: None, cols: 131, rows: 41, peek: false, away: false });
    std::thread::sleep(Duration::from_millis(500));
    let q = c.spawn(&["cat"]);
    c.until("a later pane", |c| c.last.contains_key(&q));
    assert_eq!(c.last[&p].cols, 90);
}

#[test]
fn failed_command_stays_visible_with_its_code() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sh", "-c", "echo oh no; exit 7"]);
    c.wait_status(p, Status::Exited);
    assert_eq!(c.pane(p).unwrap().exit_code, Some(7));
    c.wait_text(p, "oh no");
    c.send(ClientMsg::Restart { pane: p });
    c.until("runs again", |c| c.events.iter().filter(|e| matches!(e.1, Event::Exited { code: 7 })).count() == 2);
}

#[test]
fn missing_command_and_directory_are_explained() {
    let s = Server::start();
    let out = s.cli(&["new", "--", "no-such-agent"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no-such-agent"));
    let out = s.cli(&["new", "--cwd", "/no/such/dir", "--", "cat"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("/no/such/dir"));
    let ls = s.cli(&["ls"]);
    assert!(ls.status.success());
}

#[test]
fn leaving_a_shell_closes_it() {
    let s = Server::with(&[], "shell = [\"sh\"]");
    let mut c = s.client();
    let p = c.spawn(&[]);
    c.until("listed", |c| c.pane(p).is_some());
    c.type_in(p, "exit\r");
    c.until("gone", |c| c.state.panes.is_empty());
}

#[test]
fn an_agent_goes_through_its_states() {
    let s = Server::start();
    let agent = script(
        s.path(),
        "claude",
        r#"printf '\033]0;\342\240\202 job\007'; read x
printf '\033]0;\342\234\263 job\007\033[2J\033[H'
printf '────────\n Do you want to proceed?\n ❯ 1. Yes\n Esc to cancel · Tab to amend\n'; read x
printf '\033[2J\033[H\033]0;\342\240\202 job\007'; read x
printf '\033]0;\342\234\263 job\007'; read x; exit 0"#,
    );
    let mut c = s.client();
    let p = c.spawn(&[agent.to_str().unwrap()]);
    c.wait_status(p, Status::Working);
    c.type_in(p, "\r");
    c.wait_status(p, Status::Blocked);
    assert!(c.events.contains(&(p, Event::Blocked)));
    c.type_in(p, "\r");
    c.wait_status(p, Status::Working);
    c.type_in(p, "\r");
    c.wait_status(p, Status::Done);
    assert_eq!(c.events.iter().filter(|e| e.1 == Event::Blocked).count(), 1, "one alarm per question");
    c.send(ClientMsg::Seen { pane: p });
    c.wait_status(p, Status::Idle);
    c.type_in(p, "\r");
    c.until("an agent that leaves politely disappears", |c| c.state.panes.is_empty());
}

#[test]
fn an_agent_started_inside_a_shell_is_recognized() {
    let s = Server::start();
    script(s.path(), "claude", "printf '\\033]0;\\342\\240\\202 job\\007'; sleep 60");
    let mut c = s.client();
    let p = c.spawn(&["sh"]);
    c.type_in(p, &format!("{}/claude\r", s.path().display()));
    c.until("recognized", |c| c.pane(p).is_some_and(|p| p.kind == Kind::Claude && p.status == Status::Working));
    assert!(c.pane(p).unwrap().name.starts_with("claude:"));
}

#[test]
fn an_antigravity_that_asks_is_noticed() {
    let s = Server::start();
    let screen = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/screens/agy-permission.txt");
    script(s.path(), "agy", &format!("cat '{screen}'; sleep 60"));
    let mut c = s.client();
    let p = c.spawn(&["sh"]);
    c.type_in(p, &format!("{}/agy\r", s.path().display()));
    c.until("its question", |c| c.pane(p).is_some_and(|p| p.kind == Kind::Agy && p.status == Status::Blocked));
    assert!(c.pane(p).unwrap().name.starts_with("agy:"));
}

#[test]
fn the_next_agent_in_a_shell_is_read_in_its_own_way() {
    let s = Server::start();
    script(s.path(), "claude", "echo hello; read x");
    // Only Codex asks like this, and nothing on the screen changes after that.
    script(s.path(), "codex", "echo 'Allow command?'; sleep 60");
    let mut c = s.client();
    let p = c.spawn(&["sh"]);
    c.type_in(p, &format!("{0}/claude; {0}/codex\r", s.path().display()));
    c.until("claude", |c| c.pane(p).is_some_and(|p| p.kind == Kind::Claude));
    c.type_in(p, "\r");
    c.until("codex and its question", |c| c.pane(p).is_some_and(|p| p.kind == Kind::Codex && p.status == Status::Blocked));
}

#[test]
fn hook_events_update_status() {
    let s = Server::start();
    // A fake claude that calls the hook command from the settings file it was given.
    let agent = script(
        s.path(),
        "claude",
        r#"[ "$1" = --settings ] || { echo "no settings: $*"; sleep 60; }
fire() { printf '%s' "$1" | "$SNG_BIN" hook; }
fire '{"hook_event_name":"PreToolUse","tool_name":"Edit","tool_input":{"file_path":"/x/auth.rs"}}'
fire '{"hook_event_name":"SubagentStart","agent_id":"a1","agent_type":"Explore"}'
read x
fire '{"hook_event_name":"SubagentStop","agent_id":"a1","agent_type":"Explore"}'
sleep 60"#,
    );
    let mut c = s.client();
    let mut env: Vec<_> = std::env::vars().collect();
    env.push(("SNG_BIN".into(), BIN.into()));
    let p = c.spawn_spec(SpawnSpec { argv: vec![agent.to_str().unwrap().into()], env, ..Default::default() });
    c.until("tool and subagent", |c| {
        c.pane(p).is_some_and(|p| p.tool == Some(("Edit".into(), "auth.rs".into())) && p.subagents.len() == 1)
    });
    c.wait_status(p, Status::Working);
    c.type_in(p, "\r");
    c.until("subagent gone", |c| c.pane(p).is_some_and(|p| p.subagents.is_empty()));
    let settings = std::fs::read_to_string(s.path().join("claude-hooks.json")).unwrap();
    assert!(settings.contains("PreToolUse"));
}

#[test]
fn a_hook_that_calls_for_a_human_is_believed() {
    // The screen shows nothing we know; Claude itself says that it is waiting.
    let s = Server::start();
    let agent = script(
        s.path(),
        "claude",
        r#"printf '\033]0;\342\240\202 job\007'; sleep 0.5; printf '\033]0;\342\234\263 job\007Some dialog nobody has seen before'
printf '%s' '{"hook_event_name":"PermissionRequest","tool_name":"X"}' | "$SNG_BIN" hook
read x; sleep 60"#,
    );
    let mut c = s.client();
    let mut env: Vec<_> = std::env::vars().collect();
    env.push(("SNG_BIN".into(), BIN.into()));
    let p = c.spawn_spec(SpawnSpec { argv: vec![agent.to_str().unwrap().into()], env, ..Default::default() });
    c.wait_status(p, Status::Blocked);
    std::thread::sleep(Duration::from_millis(1200));
    c.send(ClientMsg::List);
    c.until("still blocked", |c| c.pane(p).is_some_and(|p| p.status == Status::Blocked));
    assert!(c.events.contains(&(p, Event::Blocked)) && !c.events.contains(&(p, Event::Done)));
    c.type_in(p, "\r");
    c.until("answered", |c| c.pane(p).is_some_and(|p| p.status != Status::Blocked));
}

#[test]
fn late_news_of_a_finished_subagent_is_ignored() {
    // Hooks are separate processes; they can overtake each other.
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["cat"]);
    use sng::hooks::HookEvent::*;
    for event in [SubagentStop { id: "a".into() }, SubagentStart { id: "a".into(), kind: "Explore".into() }, SubagentStart { id: "b".into(), kind: "Plan".into() }] {
        c.send(ClientMsg::Hook { pane: p, event });
    }
    c.until("b", |c| c.pane(p).is_some_and(|p| p.subagents.iter().any(|s| s.id == "b")));
    assert_eq!(c.pane(p).unwrap().subagents.len(), 1);
}

#[test]
fn stop_takes_stubborn_jobs_along() {
    let mut s = Server::with(&[], "shell = [\"bash\", \"--norc\", \"-i\"]");
    let mut c = s.client();
    let p = c.spawn(&[]);
    c.type_in(p, "sh -c 'trap \"\" HUP; echo pid $$; while :; do sleep 1; done'\r");
    c.until("the job", |c| c.screens.get(&p).is_some_and(|s| s.iter().any(|l| l.starts_with("pid "))));
    let pid: i32 = c.screens[&p].iter().find(|l| l.starts_with("pid ")).unwrap()[4..].trim().parse().unwrap();
    assert!(s.cli(&["stop"]).status.success());
    s.child.take().unwrap().wait().unwrap();
    assert!(!is_running(pid), "the job outlived the server");
}

#[test]
fn a_reused_port_does_not_look_like_a_server() {
    // After a crash the address file stays behind, and its port may belong to anyone.
    let foreign = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut s = Server::with(&[("SNG_TRANSPORT", "tcp")], "");
    let mut child = s.child.take().unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::write(s.path().join("server.addr"), format!("{} {}", foreign.local_addr().unwrap(), "0".repeat(64))).unwrap();
    assert!(String::from_utf8(s.cli(&["ls"]).stdout).unwrap().contains("nothing is running"));
    let out = s.cli(&["new", "--", "cat"]);
    assert!(out.status.success(), "{out:?}");
    assert!(s.cli(&["stop"]).status.success());
}

#[test]
fn a_monstrous_title_locks_nobody_out() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sh", "-c", "printf '\\033]0;'; head -c 17000000 /dev/zero | tr '\\0' x; printf '\\007done'; cat"]);
    c.wait_text(p, "done");
    let out = s.cli(&["ls"]);
    assert!(out.status.success() && out.stdout.len() < 1000, "{:?}", out.stderr);
}

/// A claude that finishes its work with a message, and asks for something when told "ask".
fn finisher(s: &Server) -> std::path::PathBuf {
    script(
        s.path(),
        "claude",
        r#"busy() { printf '\033]0;\342\240\202 job\007'; }
rest() { printf '\033]0;\342\234\263 job\007'; }
fire() { printf '%s' "$1" | "$SNG_BIN" hook; }
printf '\033[?2004h'; rest
while read x; do
  busy; sleep 0.3
  case "$x" in
    *ask*) fire '{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"rm -rf build"}}'; rest
      sleep 0.4; fire '{"hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission"}'; echo reminded;;
    *mute*) fire '{"hook_event_name":"Stop"}'; rest;;
    *) echo "heard [$x]" | cat -v; fire '{"hook_event_name":"Stop","last_assistant_message":"All green.\n\nShip it?"}'; rest;;
  esac
done"#,
    )
}

fn spawn_finisher(s: &Server, c: &mut Client) -> PaneId {
    let mut env: Vec<_> = std::env::vars().collect();
    env.push(("SNG_BIN".into(), BIN.into()));
    c.spawn_spec(SpawnSpec { argv: vec![finisher(s).to_str().unwrap().into()], env, ..Default::default() })
}

#[test]
fn the_gist_tells_what_an_agent_wants() {
    let s = Server::start();
    let mut c = s.client();
    let p = spawn_finisher(&s, &mut c);
    c.type_in(p, "go\r");
    c.wait_status(p, Status::Done);
    assert_eq!(c.pane(p).unwrap().gist, "Ship it? — All green.");
    c.type_in(p, "ask\r");
    c.wait_status(p, Status::Blocked);
    assert_eq!(c.pane(p).unwrap().gist, "Bash: rm -rf build");
    c.wait_text(p, "reminded");
    std::thread::sleep(Duration::from_millis(100));
    c.send(ClientMsg::List);
    while !matches!(c.recv(), ServerMsg::State(_)) {}
    assert_eq!(c.pane(p).unwrap().gist, "Bash: rm -rf build", "a reminder says less than the request");
    c.type_in(p, "mute\r");
    c.wait_status(p, Status::Done);
    assert_eq!(c.pane(p).unwrap().gist, "", "an old request says nothing about a new answer");
}

#[test]
fn peeking_does_not_mark_as_seen() {
    let s = Server::start();
    let mut c = s.client();
    let p = spawn_finisher(&s, &mut c);
    c.until("listed", |c| c.pane(p).is_some());
    let tab = c.pane(p).unwrap().tab;
    c.send(ClientMsg::View { tab: Some(tab), cols: 80, rows: 24, peek: true, away: false });
    c.type_in(p, "go\r");
    c.wait_status(p, Status::Done); // although it was on screen the whole time
    c.send(ClientMsg::View { tab: Some(tab), cols: 80, rows: 24, peek: true, away: false });
    c.send(ClientMsg::List);
    c.until("still waiting", |c| c.pane(p).is_some_and(|p| p.status == Status::Done));
    c.send(ClientMsg::Seen { pane: p });
    c.wait_status(p, Status::Idle);
}

/// Sends an instruction; returns who got it, who has it unsent, and who was left out.
fn prompt(c: &mut Client, panes: Vec<PaneId>, text: &str) -> [Vec<PaneId>; 3] {
    c.send(ClientMsg::Prompt { panes, text: text.into() });
    loop {
        if let ServerMsg::Prompted { sent, held, left } = c.recv() {
            return [sent, held, left];
        }
    }
}

#[test]
fn prompt_is_pasted_and_submitted() {
    let s = Server::start();
    let mut c = s.client();
    let p = spawn_finisher(&s, &mut c);
    let cat = c.spawn(&["cat"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(prompt(&mut c, vec![p, cat], "go on"), [vec![p], vec![], vec![cat]], "to a shell, a text is a command");
    c.wait_text(p, "heard [");
    let heard = c.screens[&p].iter().find(|l| l.contains("heard [")).unwrap().clone();
    assert!(heard.contains("200~go on") && heard.contains("201~"), "as a paste where that is understood: {heard}");
}

#[test]
fn prompt_spares_agents_that_ask() {
    let s = Server::start();
    let mut c = s.client();
    let p = spawn_finisher(&s, &mut c);
    c.type_in(p, "ask\r");
    c.wait_status(p, Status::Blocked);
    assert_eq!(prompt(&mut c, vec![p, 999], "yes"), [vec![], vec![], vec![p, 999]]);
    std::thread::sleep(Duration::from_millis(400));
    c.send(ClientMsg::List);
    c.until("an answer to List", |c| c.pane(p).is_some_and(|p| p.status == Status::Blocked));
    assert!(!c.screens[&p].iter().any(|l| l.contains("yes")), "text must never answer a dialog: {:?}", c.screens[&p]);
}

#[test]
fn prompt_never_approves_a_question_that_has_just_come_up() {
    // What is on the screen counts, not what we have noted; and it counts again for the
    // Enter, which would accept the first choice.
    let s = Server::with(&[], "claude_hooks = false");
    let agent = script(
        s.path(),
        "claude",
        r#"rule() { printf -- '────────────\r\n'; }
dialog() { printf '\033[2J\033[H'; rule; printf ' Run rm -rf?\r\n ❯ 1. Yes\r\n Esc to cancel\r\n'; }
stty raw -echo
printf '✻ Working… (esc to interrupt)\r\n'
if [ "$1" = early ]; then sleep 1; dialog; fi
dd bs=1 count=1 2>/dev/null >/dev/null
dialog
while :; do x=$(dd bs=64 count=1 2>/dev/null | tr '\r' 'E'); printf 'got [%s]\r\n' "$x"; done"#,
    );
    let mut c = s.client();
    let during = c.spawn(&[agent.to_str().unwrap(), "late"]);
    c.wait_text(during, "Working");
    assert_eq!(prompt(&mut c, vec![during], "go on"), [vec![], vec![during], vec![]]);
    std::thread::sleep(Duration::from_millis(300));
    c.send(ClientMsg::List);
    c.until("the dialog", |c| c.pane(during).is_some_and(|p| p.status == Status::Blocked));
    assert!(!c.screens[&during].iter().any(|l| l.contains('E') && l.contains("got")), "{:?}", c.screens[&during]);

    let before = c.spawn(&[agent.to_str().unwrap(), "early"]);
    c.wait_text(before, "Run rm -rf?"); // on screen, but not yet noted as a question
    assert_eq!(prompt(&mut c, vec![before], "go on"), [vec![], vec![], vec![before]]);
    std::thread::sleep(Duration::from_millis(300));
    c.send(ClientMsg::List);
    c.wait_status(before, Status::Blocked);
    assert!(!c.screens[&before].iter().any(|l| l.contains("got")), "{:?}", c.screens[&before]);
}

#[test]
fn clients_know_what_others_look_at() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sleep", "60"]);
    c.until("the tab", |c| c.pane(p).is_some());
    let tab = c.pane(p).unwrap().tab;
    let viewers = |c: &Client| c.state.tabs.iter().find(|t| t.id == tab).map(|t| t.viewers);
    let mut other = s.client();
    let view = |away| ClientMsg::View { tab: Some(tab), cols: 80, rows: 24, peek: false, away };
    other.send(view(false));
    c.until("one viewer", |c| viewers(c) == Some(1));
    other.send(view(true));
    c.until("nobody at that window", |c| viewers(c) == Some(0));
    other.send(view(false));
    c.until("back again", |c| viewers(c) == Some(1));
    drop(other);
    c.until("gone", |c| viewers(c) == Some(0));
}

#[test]
fn going_back_and_forth_between_windows_leaves_hidden_agents_alone() {
    let s = Server::start();
    let mut a = s.client();
    let p = a.spawn(&["sh", "-c", "n=0; trap 'n=$((n+1)); echo resized $n' WINCH; echo ready; while :; do sleep 0.05; done"]);
    a.wait_text(p, "ready");
    let mut b = s.client();
    let view = |cols, away| ClientMsg::View { tab: None, cols, rows: 24, peek: false, away };
    b.send(view(100, false));
    std::thread::sleep(Duration::from_millis(700));
    let count = |c: &mut Client| {
        for _ in 0..8 {
            c.send(ClientMsg::List);
            while !matches!(c.recv(), ServerMsg::State(_)) {}
            std::thread::sleep(Duration::from_millis(40));
        }
        c.screens[&p].iter().filter(|l| l.contains("resized")).count()
    };
    let before = count(&mut a);
    for _ in 0..4 {
        b.send(view(100, true));
        a.send(view(80, false));
        std::thread::sleep(Duration::from_millis(500));
        a.send(view(80, true));
        b.send(view(100, false));
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(count(&mut a), before, "{:?}", a.screens[&p]);
}

#[test]
fn a_peek_is_as_smooth_as_a_look() {
    let s = Server::start();
    let mut c = s.client();
    let p = c.spawn(&["sh", "-c", "i=0; while :; do i=$((i+1)); echo $i; done"]);
    c.until("the tab", |c| c.pane(p).is_some());
    let tab = c.pane(p).unwrap().tab;
    c.send(ClientMsg::View { tab: Some(tab), cols: 80, rows: 24, peek: true, away: false });
    c.wait_text(p, "20");
    let start = Instant::now();
    let mut n = 0;
    while start.elapsed() < Duration::from_secs(1) {
        n += matches!(c.recv(), ServerMsg::Screen(_)) as u32;
    }
    assert!(n > 20, "{n} updates in a second; what nobody looks at gets 15");
}

#[test]
fn a_low_limit_of_open_files_does_not_limit_the_agents() {
    // macOS allows a program 256 of them unless it asks for more; each agent takes three.
    let mut s = Server::with(&[], "");
    let _ = s.cli(&["stop"]);
    s.child.take().unwrap().wait().unwrap();
    let mut c = Command::new("sh");
    c.args(["-c", &format!("ulimit -Sn 64; exec {BIN} server")]).env("SNG_DIR", s.path()).env("SNG_CONFIG", s.path().join("config.toml")).env_remove("SNG_PANE");
    s.child = Some(c.spawn().unwrap());
    let start = Instant::now();
    while sng::transport::connect(s.path()).is_err() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut c = s.client();
    for _ in 0..40 {
        c.spawn(&["sleep", "60"]); // panics if one cannot be started
    }
    c.until("all of them", |c| c.state.panes.len() == 40);
}

#[test]
fn hooks_can_be_turned_off() {
    let s = Server::with(&[], "claude_hooks = false");
    let agent = script(s.path(), "claude", "echo args [$*]; sleep 60");
    let mut c = s.client();
    let p = c.spawn(&[agent.to_str().unwrap()]);
    c.wait_text(p, "args []");
}

#[test]
fn wrong_protocol_version_is_refused_with_advice() {
    let s = Server::start();
    let mut stream = sng::transport::connect(s.path()).unwrap();
    write_msg(&mut stream, &ClientMsg::Hello { version: VERSION + 1 }).unwrap();
    match read_msg::<ServerMsg>(&mut stream).unwrap() {
        Some(ServerMsg::Error(e)) => assert!(e.contains("sng stop"), "{e}"),
        m => panic!("{m:?}"),
    }
}

#[test]
fn stop_and_start_again_at_once() {
    let s = Server::start();
    for i in 0..3 {
        let out = s.cli(&["new", "--", "sleep", "60"]);
        assert!(out.status.success(), "round {i}: {out:?}");
        assert!(s.cli(&["stop"]).status.success());
    }
}

#[test]
fn stop_needs_no_handshake() {
    // So that a new `sng` can end a server left over from an older version.
    let mut s = Server::start();
    let mut stream = sng::transport::connect(s.path()).unwrap();
    write_msg(&mut stream, &ClientMsg::Stop).unwrap();
    assert_eq!(read_msg::<ServerMsg>(&mut stream).unwrap(), Some(ServerMsg::Ok));
    let start = Instant::now();
    while s.child.as_mut().unwrap().try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn cli_kill_accepts_names_and_ids() {
    let s = Server::start();
    for n in ["one", "two"] {
        assert!(s.cli(&["new", "--name", n, "--", "cat"]).status.success());
    }
    assert!(s.cli(&["kill", "one"]).status.success());
    let ls = String::from_utf8(s.cli(&["ls"]).stdout).unwrap();
    assert!(!ls.contains("one") && ls.contains("two"), "{ls}");
    let id = ls.lines().find(|l| l.contains("two")).unwrap().split_whitespace().next().unwrap().to_string();
    assert!(s.cli(&["kill", &id]).status.success());
    assert!(!s.cli(&["kill", "nobody"]).status.success());
}

#[test]
fn hook_command_is_silent_without_a_server() {
    let out = Command::new(BIN).arg("hook").env("SNG_DIR", "/nonexistent/x").env("SNG_PANE", "1").stdin(std::process::Stdio::null()).output().unwrap();
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "never disturbs the agent: {out:?}");
}
