//! The whole program on Windows: sng.exe in a real pseudo console, used by keys and mouse.
#![cfg(windows)]
mod common;
use common::terminal::*;
use common::*;
use std::time::{Duration, Instant};

const PREFIX: &str = "\x02";

fn server(fx: &str) -> Server {
    Server::with(&[], &format!("intro = false\nfx = \"{fx}\"\nshell = [\"cmd.exe\", \"/k\", \"prompt $$$g\"]\n"))
}

#[test]
fn a_session_from_start_to_end() {
    for fx in ["off", "high"] {
        let s = server(fx);
        let t = Terminal::open(&s, 110, 32);
        t.wait_text("AGENTS 0");
        t.keys("n");
        t.wait_text("Claude Code");
        t.keys("3");
        t.wait_inside("$>");
        t.keys("echo one%RANDOM:~0,0%two\r");
        t.wait_inside("onetwo");
        t.keys(&format!("{PREFIX} "));
        t.wait_text("AGENTS 1");
        // Leaving keeps it alive, and coming back finds it again.
        t.keys("q");
        assert_eq!(t.exit.recv_timeout(Duration::from_secs(10)), Ok(0));
        let t = Terminal::open(&s, 110, 32);
        t.wait_text("AGENTS 1");
        t.keys("1");
        t.wait_inside("onetwo");
        t.keys("exit\r");
        t.wait_text("AGENTS 0");
    }
}

#[test]
fn splits_and_command_line() {
    let s = server("off");
    let out = s.cli(&["new", "--name", "left", "--", "cmd.exe", "/k", "echo inside left"]);
    assert!(out.status.success(), "{out:?}");
    let t = Terminal::open(&s, 111, 32);
    t.wait_text("left");
    t.keys("1");
    t.wait_inside("inside left");
    t.keys(&format!("{PREFIX}%"));
    t.wait_text("Shell");
    t.keys("3");
    t.wait("the right half", |l| l.iter().any(|x| x.split('│').nth(1).is_some_and(|r| r.starts_with("$>"))));
    t.keys("echo right%RANDOM:~0,0%side\r");
    t.wait_inside("rightside");
    let ls = String::from_utf8_lossy(&s.cli(&["ls"]).stdout).to_string();
    assert!(ls.contains("left") && ls.lines().count() == 3, "{ls}");
    assert!(s.cli(&["kill", "left"]).status.success());
    t.wait_gone("inside left");
}

#[test]
fn a_failed_command_shows_its_code() {
    let s = server("off");
    assert!(s.cli(&["new", "--name", "bad", "--", "cmd.exe", "/c", "echo oh no& exit 7"]).status.success());
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("exit 7");
}

#[test]
fn clicks_open_and_return() {
    let s = server("high");
    assert!(s.cli(&["new", "--name", "alpha", "--", "cmd.exe", "/k", "echo inside alpha"]).status.success());
    let t = Terminal::open(&s, 110, 32);
    t.click_text("alpha");
    t.wait_inside("inside alpha");
    t.click(3, 0);
    t.wait_text("AGENTS 1");
}

/// With a Japanese input method on, the space bar sends a full-width space.
#[test]
fn a_full_width_space_is_a_space_to_us() {
    let s = server("off");
    assert!(s.cli(&["new", "--name", "alpha", "--", "cmd.exe", "/k", "echo inside alpha"]).status.success());
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("AGENTS 1");
    t.keys("\u{3000}");
    t.wait_text("stop FLOW");
    t.keys("1");
    t.wait_inside("inside alpha");
    t.keys(&format!("{PREFIX}\u{3000}"));
    t.wait_text("AGENTS 1");
}

#[test]
fn stopping_ends_everything() {
    let mut s = server("off");
    assert!(s.cli(&["new", "--", "cmd.exe", "/k"]).status.success());
    assert!(s.cli(&["stop"]).status.success());
    s.child.take().unwrap().wait().unwrap();
    assert!(String::from_utf8_lossy(&s.cli(&["ls"]).stdout).contains("nothing is running"));
    // And a new one starts by itself, detached from this process.
    assert!(s.cli(&["new", "--", "cmd.exe", "/k"]).status.success());
    assert!(s.cli(&["stop"]).status.success());
}

#[test]
fn everything_comes_back_after_a_stop() {
    let mut s = server("off");
    let t = Terminal::open(&s, 111, 32);
    t.wait_text("AGENTS 0");
    assert!(s.cli(&["new", "--name", "left", "--", "cmd.exe", "/k"]).status.success());
    t.wait_text("AGENTS 1");
    t.keys("1");
    t.wait_text("left");
    t.keys(&format!("{PREFIX}%"));
    t.wait_text("Shell");
    t.keys("3");
    t.wait("the right half", |l| l.iter().any(|x| x.split('│').nth(1).is_some_and(|r| r.starts_with("$>"))));
    assert!(s.cli(&["stop"]).status.success());
    s.child.take().unwrap().wait().unwrap();
    s.begin();
    let t = Terminal::open(&s, 111, 32);
    t.wait_text("AGENTS 2");
    t.keys("1");
    t.wait("both halves", |l| l[0].contains("left") && l.iter().any(|x| x.contains('│')));
}

#[test]
fn what_was_started_can_be_started_again() {
    let mut s = server("off");
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("AGENTS 0");
    t.keys("n");
    t.wait_text("Claude Code");
    t.keys("\x1b[B\x1b[B\x1b[B\x1b[B");
    t.keys("cmd.exe /k echo in%RANDOM:~0,0%side");
    t.wait_text("0%side");
    t.keys("\r");
    t.wait_inside("inside");
    t.keys(&format!("{PREFIX} "));
    t.wait_text("AGENTS 1");
    // What does not start is not remembered.
    t.keys("n");
    t.wait_text("0%side");
    t.keys("\x15no-such-program");
    t.wait_text("no-such-program");
    t.keys("\r");
    t.wait_gone("ctrl+r");
    t.wait_text("no-such-program"); // says so
    t.keys("n");
    t.wait_text("0%side");
    t.keys("\x1b");
    t.wait_gone("ctrl+r");
    assert!(s.cli(&["stop", "--forget"]).status.success());
    s.child.take().unwrap().wait().unwrap();
    s.begin();
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("AGENTS 0");
    t.keys("n");
    t.wait_text("0%side");
    t.keys("\r");
    t.wait_inside("inside");
}

#[test]
fn two_starts_at_once_are_told_apart() {
    let s = server("off");
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("AGENTS 0");
    let (x, y) = t.find("n new").unwrap();
    t.keys("n");
    t.wait_text("Claude Code");
    t.keys("\x1b[B\x1b[B\x1b[B\x1b[B");
    t.keys("cmd.exe /k rem");
    t.wait_text("/k rem");
    // The second one is asked for, by mouse, before the first one is there.
    t.keys("\r");
    t.click(x, y);
    t.keys("\x1b[B\x1b[B\x1b[B\x1b[B");
    t.keys("no-such-program");
    t.keys("\r");
    t.wait("the second one to fail", |l| l.iter().any(|x| x.contains("no-such-program")) && !l.iter().any(|x| x.contains("esc cancel")));
    std::thread::sleep(Duration::from_millis(500));
    let kept = std::fs::read_to_string(s.path().join("launches.json")).unwrap();
    assert!(kept.contains("/k") && !kept.contains("no-such-program"), "{kept}");
}

/// The console delivers a paste as keys, and on the top screen keys are commands.
#[test]
fn a_paste_on_the_top_screen_is_no_command() {
    let s = server("off");
    assert!(s.cli(&["new", "--name", "alpha", "--", "cmd.exe", "/k", "echo inside alpha"]).status.success());
    let t = Terminal::open(&s, 110, 32);
    t.wait_text("AGENTS 1");
    for paste in ["xy", "n3echo planted\r", "1echo planted\r", "q quit"] {
        t.keys(paste);
        std::thread::sleep(Duration::from_millis(700));
        t.wait_text("AGENTS 1");
        assert!(!t.screen().join("\n").contains("planted"), "{paste:?}: {}", t.screen().join("\n"));
    }
    // The first key may come alone. A busy machine can make a pause of it, but seldom.
    for lines in [1, 2] {
        let clean = (0..5).filter(|n| {
            t.keys("1");
            std::thread::sleep(Duration::from_millis(3));
            t.paste(&format!("echo planted{lines}{n}\r").repeat(lines));
            std::thread::sleep(Duration::from_millis(700));
            let screen = t.screen().join("\n");
            t.keys(&format!("{PREFIX} "));
            t.wait_text("AGENTS 1");
            !screen.contains(&format!("planted{lines}{n}"))
        });
        assert!(clean.count() >= 3, "{lines} lines: {}", t.screen().join("\n"));
    }
    // Typed keys still are, and a paste after them goes where they lead.
    t.keys("1");
    t.wait_inside("inside alpha");
    t.keys("echo one\x03%RANDOM:~0,0%two\recho three\r");
    t.wait_inside("onetwo");
}

/// FLOW with agents that only pretend. Needs `cargo build --workspace` and the path of the
/// resulting actor.exe in SNG_ACTOR; without that there is nothing to do here.
#[test]
fn flow_leads_from_one_to_the_next() {
    let Some(actor) = std::env::var_os("SNG_ACTOR") else {
        println!("skipped: SNG_ACTOR is not set");
        return;
    };
    let s = server("off");
    let agent = s.path().join("claude.exe");
    std::fs::copy(actor, &agent).unwrap();
    let log = s.path().join("keys.log");
    let add = |seed: &str, mood: &str| {
        let mut c = s.command(&["new", "--name", &format!("agent{seed}"), "--", agent.to_str().unwrap()]);
        let out = c.env("SEED", seed).env("MOOD", mood).env("KEYS", &log).env("SNG_BIN", BIN).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    for seed in ["1", "2", "3"] {
        add(seed, "blocked");
    }
    add("4", "done");
    let t = Terminal::open(&s, 130, 40);
    let until = |what: &str, secs: u64, ok: &dyn Fn(&[String]) -> bool| {
        let start = Instant::now();
        while !ok(&t.screen()) {
            assert!(start.elapsed() < Duration::from_secs(secs), "waiting for {what}:\n{}", t.screen().join("\n"));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until("everyone", 40, &|l| l[0].contains("BLOCKED 3") && l[0].contains("DONE 1"));
    // What an agent wants came through its hooks, whole sentences and all.
    assert!(t.screen().iter().any(|l| l.contains("Bash: ")), "{}", t.screen().join("\n"));
    t.keys(" ");
    let current = || {
        let band = t.screen()[0].clone();
        let at = band.find("FLOW").and_then(|i| band[i..].find("agent").map(|j| i + j))?;
        Some(band[at..].chars().take(6).collect::<String>())
    };
    let mut seen: Vec<String> = Vec::new();
    for i in 0..4 {
        until("the next one", 8, &|_| current().is_some_and(|c| !seen.contains(&c)));
        seen.push(current().unwrap());
        if i < 3 {
            until("the question", 5, &|l| l.iter().any(|x| x.contains("Do you want to proceed?")));
            std::thread::sleep(Duration::from_millis(800));
            if i == 1 {
                // It came up by itself, but what follows the prefix is meant for us.
                t.keys(PREFIX);
                std::thread::sleep(Duration::from_millis(100));
                t.keys("\u{3000}");
                t.wait_text("AGENTS 4");
                assert!(!t.screen().iter().any(|l| l.contains("ignored")), "{}", t.screen().join("\n"));
                t.keys("\u{3000}");
                t.wait_inside("Do you want to proceed?");
                std::thread::sleep(Duration::from_millis(800));
            }
            t.keys("1");
        }
    }
    assert_eq!(seen[3], "agent4", "finished work comes after questions: {seen:?}");
    std::thread::sleep(Duration::from_millis(3000));
    t.keys("日本語で返事");
    std::thread::sleep(Duration::from_millis(300));
    t.keys("\r");
    std::thread::sleep(Duration::from_millis(1000));
    let told = std::fs::read_to_string(&log).unwrap();
    let of = |seed: &str| told.lines().filter_map(|l| l.strip_prefix(&format!("{seed}|"))).collect::<String>();
    assert_eq!([of("1"), of("2"), of("3"), of("4")], ["1", "1", "1", "日本語で返事\\r"], "{told}");
}
