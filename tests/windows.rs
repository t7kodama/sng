//! The whole program on Windows: sng.exe in a real pseudo console, used by keys and mouse.
#![cfg(windows)]
mod common;
use common::terminal::*;
use common::*;
use std::time::Duration;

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
