//! Everything sng says, in the language of whoever is asking.
mod common;
use common::terminal::*;
use common::*;
use std::process::Stdio;

const EN: &str = "en_US.UTF-8";
const JA: &str = "ja_JP.UTF-8";
const AUTO: &str = "lang = \"auto\"\nintro = false\nfx = \"off\"\nnotify = \"off\"\n";

fn japanese(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{3041}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}'))
}

fn say(s: &Server, locale: &str, args: &[&str], inside: bool) -> String {
    let mut c = s.command(args);
    if inside {
        c.env("SNG_PANE", "1");
    }
    let o = c.env("LC_ALL", locale).stdin(Stdio::null()).output().unwrap();
    String::from_utf8([o.stdout, o.stderr].concat()).unwrap()
}

#[track_caller]
fn both(s: &Server, args: &[&str], inside: bool) -> (String, String) {
    let (en, ja) = (say(s, EN, args, inside), say(s, JA, args, inside));
    assert!(!en.is_empty() && !japanese(&en), "{args:?} in English: {en}");
    assert!(japanese(&ja), "{args:?} in Japanese: {ja}");
    (en, ja)
}

#[test]
fn every_command_answers_in_the_language_of_the_environment() {
    let mut s = Server::with(&[], AUTO);
    for args in [
        &["help"][..],
        &["frobnicate"],
        &[],
        &["ls"],
        &["kill"],
        &["kill", "nobody"],
        &["new", "--name"],
        &["new", "--cwd"],
        &["new", "--cwd", "missing"],
        &["new", "--nope"],
        &["import"],
        &["import", "herdr", "--nope"],
        &["import", "herdr", "--session"],
        &["import", "herdr", "--session", "a/b"],
        &["import", "herdr", "--session", "nobody"],
    ] {
        both(&s, args, false);
    }
    both(&s, &[], true);
    // What is remembered, one and several.
    let shell = if cfg!(windows) { &["cmd.exe", "/k"][..] } else { &["sh"] };
    let mut stop_with = |n: usize| {
        for _ in 0..n {
            assert!(s.cli(&[&["new", "--"], shell].concat()).status.success());
        }
        s.cli(&["stop"]);
        s.child.take().unwrap().wait().unwrap();
        let said = both(&s, &["ls"], false);
        s.begin();
        said
    };
    let (en, ja) = stop_with(1);
    assert!(en.contains("1 terminal is remembered") && ja.contains("1 個"), "{en}{ja}");
    assert!(stop_with(2).0.contains("terminals are remembered"));
    s.cli(&["stop", "--forget"]);
    s.child.take().unwrap().wait().unwrap();
    for args in [&["ls"][..], &["stop"], &["kill", "nobody"]] {
        both(&s, args, false);
    }
}

#[test]
fn the_help_names_the_same_commands_in_both_languages() {
    let s = Server::with(&[], AUTO);
    let (en, ja) = both(&s, &["help"], false);
    let commands = |t: &str| -> Vec<String> {
        t.lines().filter_map(|l| l.strip_prefix("  sng")).map(|l| l.split("  ").next().unwrap().to_string()).collect()
    };
    assert_eq!(commands(&en), commands(&ja));
    assert!(commands(&en).len() >= 7, "{en}");
    for l in en.lines().chain(ja.lines()) {
        assert!(sng::gfx::buffer::width(l) <= 80, "too wide: {l}");
    }
}

/// Where the environment says nothing, macOS and Windows are asked; Linux has nobody else.
#[test]
#[cfg(target_os = "linux")]
fn without_a_word_from_the_environment_it_is_japanese() {
    let s = Server::with(&[], AUTO);
    for silent in ["", "C", "POSIX", "C.UTF-8"] {
        let o = s.command(&["help"]).env("LC_ALL", silent).env_remove("LC_MESSAGES").env_remove("LANG").output().unwrap();
        assert!(japanese(&String::from_utf8(o.stdout).unwrap()), "{silent:?}");
    }
    let o = s.command(&["help"]).env("LC_ALL", "C.UTF-8").env_remove("LC_MESSAGES").env("LANG", EN).output().unwrap();
    assert!(!japanese(&String::from_utf8(o.stdout).unwrap()), "a later variable may know better");
}

#[test]
fn the_configuration_has_the_last_word() {
    for (config, locale, ja) in [("ja", EN, true), ("en", JA, false)] {
        let s = Server::with(&[], &format!("lang = \"{config}\"\n"));
        assert_eq!(japanese(&say(&s, locale, &["help"], false)), ja, "{config}");
    }
}

/// The agents live on in the server for days. It must not go on in the language of the
/// day it was started.
#[test]
fn the_server_speaks_like_the_screen_that_was_opened_last() {
    let mut s = Server::with(&[("LC_ALL", JA)], AUTO);
    let folder = s.path().join("work");
    for (locale, want) in [(EN, "its folder is gone"), (JA, "フォルダがありません")] {
        std::fs::create_dir_all(&folder).unwrap();
        let shell = if cfg!(windows) { "cmd.exe" } else { "cat" };
        let out = s.cli(&["new", "--name", "lost", "--cwd", folder.to_str().unwrap(), "--", shell]);
        assert!(out.status.success(), "{out:?}");
        s.cli(&["stop"]);
        s.child.take().unwrap().wait().unwrap();
        std::fs::remove_dir(&folder).unwrap();
        s.envs = vec![("LC_ALL".into(), if locale == EN { JA } else { EN }.into())];
        s.begin();
        s.envs = vec![("LC_ALL".into(), locale.into())];
        let t = Terminal::open(&s, 140, 30);
        t.wait_text(want);
        drop(t);
        s.cli(&["stop", "--forget"]);
        s.child.take().unwrap().wait().unwrap();
        s.begin();
    }
}
