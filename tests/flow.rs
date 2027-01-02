//! Handling many agents at once, the way a person does it.
#![cfg(unix)]
mod common;
use common::terminal::*;
use common::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const NEXT: &str = "\x1d"; // ctrl+]
const PREFIX: &str = "\x02";

/// Agents that ask, work for a while when answered, and then ask again or finish.
/// What each of them was told ends up in `log`, one line per answer.
struct Crew {
    s: Server,
    log: PathBuf,
}

impl Crew {
    fn new(fx: &str, more: &str) -> Crew {
        let s = Server::with(&[], &format!("intro = false\nfx = \"{fx}\"\nshell = [\"sh\"]\n{more}"));
        script(
            s.path(),
            "claude",
            r#"for name; do :; done # the last argument
title() { printf '\033]0;%s job\007' "$1"; }
clear() { printf '\033[2J\033[H'; }
rule() { printf -- '────────────\n'; }
ask() { clear; rule; printf ' %s wants to do step %s\n ❯ 1. Yes\n Esc to cancel' "$name" "$n"; title '✳'; }
finish() { clear; printf '● %s has finished step %s\n' "$name" "$n"; rule; printf '❯ \n'; rule; printf '? for shortcuts'; title '✳'; }
printf '\033[?2004h'
n=1
title '⠂'; sleep "${DELAY:-0}"
if [ "$MODE" = finish ]; then sleep 0.4; finish; elif [ "$MODE" != busy ]; then ask; fi
while read x; do
  printf '%s|%s|%s\n' "$name" "$n" "$x" >> "$LOG"
  n=$((n + 1)); title '⠂'; clear; echo "$name is working"; sleep "${WORK:-60}"
  if [ "$MODE" = finish ]; then finish; else ask; fi
done"#,
        );
        let log = s.path().join("log");
        std::fs::write(&log, "").unwrap();
        Crew { s, log }
    }

    fn add(&self, name: &str, env: &[(&str, &str)]) {
        let agent = self.s.path().join("claude");
        let mut c = self.s.command(&["new", "--name", name, "--", agent.to_str().unwrap(), name]);
        c.env("LOG", &self.log).envs(env.iter().copied());
        let out = c.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        // Waiting times decide the order, so give each its own.
        std::thread::sleep(Duration::from_millis(60));
    }

    fn told(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap().lines().map(|l| l.to_string()).collect()
    }
}

fn wait_flow(t: &Terminal, who: &str) {
    t.wait(&format!("{who} in FLOW"), |l| l[0].contains("FLOW") && l[1..].iter().any(|x| x.contains(&format!("{who} wants")) || x.contains(&format!("{who} has"))));
}

#[test]
fn answering_brings_up_the_next_one() {
    for fx in ["off", "high"] {
        let c = Crew::new(fx, "");
        for name in ["ann", "bob", "cid"] {
            c.add(name, &[]);
        }
        c.add("dan", &[("MODE", "busy")]);
        let t = Terminal::open(&c.s, 120, 32);
        t.wait_text("BLOCKED 3");
        t.keys(" ");
        for (who, key) in [("ann", "a"), ("bob", "b"), ("cid", "c")] {
            read(&t, who);
            t.keys(&format!("{key}\r"));
        }
        t.wait("the top screen, once nobody waits", |l| l[0].contains("AGENTS 4") && l[0].contains("FLOW"));
        assert_eq!(c.told(), ["ann|1|a", "bob|1|b", "cid|1|c"]);
        // Someone new turns up, and is shown without being asked for.
        std::thread::sleep(Duration::from_millis(900));
        c.add("eve", &[]);
        wait_flow(&t, "eve");
    }
}

#[test]
fn next_goes_on_without_an_answer() {
    let c = Crew::new("off", "");
    c.add("ann", &[]);
    c.add("bob", &[]);
    c.add("cid", &[("MODE", "finish")]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait("everyone", |l| l[0].contains("BLOCKED 2") && l[0].contains("DONE 1"));
    t.keys(" ");
    wait_flow(&t, "ann");
    std::thread::sleep(Duration::from_millis(150)); // nobody is faster, but a held key is
    t.keys(NEXT);
    wait_flow(&t, "bob");
    std::thread::sleep(Duration::from_millis(150)); // nobody is faster, but a held key is
    t.keys(NEXT);
    wait_flow(&t, "cid"); // finished work after questions, but before those put off
    std::thread::sleep(Duration::from_millis(1100)); // long enough to have read it
    std::thread::sleep(Duration::from_millis(150)); // nobody is faster, but a held key is
    t.keys(NEXT);
    wait_flow(&t, "ann");
    t.keys(&format!("{PREFIX}u"));
    wait_flow(&t, "cid");
    t.keys(&format!("{PREFIX} "));
    t.wait("the top screen, without FLOW", |l| l[0].contains("AGENTS") && !l[0].contains("FLOW"));
    t.wait("cid is dealt with", |l| !l[0].contains("DONE"));
    assert!(c.told().is_empty());
}

#[test]
fn it_does_not_interrupt_a_dialog() {
    let c = Crew::new("off", "");
    c.add("ann", &[("DELAY", "2.5")]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("ann");
    t.keys(" ");
    t.wait("armed", |l| l[0].contains("FLOW"));
    t.keys("n");
    t.wait_text("Claude Code");
    t.wait_text("BLOCKED 1");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(t.screen().iter().any(|l| l.contains("Claude Code")), "still choosing");
    t.keys("\x1b");
    wait_flow(&t, "ann");
}

#[test]
fn the_queue_shows_who_wants_what() {
    let c = Crew::new("high", "");
    c.add("ann", &[]);
    c.add("bob", &[("MODE", "finish")]);
    for i in 0..10 {
        c.add(&format!("busy{i}"), &[("MODE", "busy")]);
    }
    let t = Terminal::open(&c.s, 170, 48);
    t.wait_text("WAITING 2");
    t.wait("the gist of a question", |l| l.iter().any(|x| x.contains("ann") && x.contains("ann wants to do step 1")));
    t.wait("the gist of an answer", |l| l.iter().any(|x| x.contains("bob") && x.contains("bob has finished step 1")));
    let y = t.screen().iter().position(|x| x.contains("bob has finished") && !x.contains('│')).unwrap();
    let x = t.screen()[y].chars().take_while(|c| *c != 'b').count() as u16;
    t.click(x + 2, y as u16);
    t.wait_inside("bob has finished");
}

#[test]
fn numbers_reach_beyond_nine() {
    let c = Crew::new("off", "");
    for i in 1..=12 {
        c.add(&format!("no{i}"), &[]);
    }
    let t = Terminal::open(&c.s, 170, 48);
    t.wait_text("no12");
    t.keys("12");
    t.wait_inside("no12 wants");
    t.keys(&format!("{PREFIX}3"));
    t.wait_inside("no3 wants"); // no agent has a number starting with 3 besides 3
    let start = Instant::now();
    t.keys(&format!("{PREFIX}1"));
    t.wait_inside("no1 wants");
    assert!(start.elapsed() > Duration::from_millis(300), "waited for a second digit");
    assert!(c.told().is_empty(), "digits never leak into a terminal: {:?}", c.told());
}

#[test]
fn search_finds_by_what_is_wanted() {
    let c = Crew::new("off", "");
    for name in ["ann", "bob", "cid"] {
        c.add(name, &[]);
    }
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 3");
    t.keys("/");
    t.wait_text("FIND");
    t.keys("step cid\r");
    t.wait_inside("cid wants");
    t.keys(&format!("{PREFIX}/"));
    t.wait_text("FIND");
    t.keys("bo\r");
    t.wait_inside("bob wants");
}

#[test]
fn one_instruction_for_all_who_are_free() {
    let c = Crew::new("off", "");
    c.add("ann", &[("MODE", "finish")]);
    c.add("bob", &[("MODE", "finish")]);
    c.add("cid", &[]); // asks something: must not be answered by accident
    let t = Terminal::open(&c.s, 120, 32);
    t.wait("everyone", |l| l[0].contains("BLOCKED 1") && l[0].contains("DONE 2"));
    t.keys("a");
    t.wait("two marks", |l| l.iter().map(|x| x.matches('✓').count()).sum::<usize>() == 2);
    t.keys("i");
    t.wait_text("INSTRUCT 2");
    t.keys("commit it\r");
    let start = Instant::now();
    while c.told().len() < 2 && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut told = c.told();
    told.sort();
    assert_eq!(told, ["ann|1|\x1b[200~commit it\x1b[201~", "bob|1|\x1b[200~commit it\x1b[201~"]);
    t.wait_gone("✓");
}

#[test]
fn an_instruction_names_its_receivers() {
    let c = Crew::new("off", "");
    c.add("ann", &[("MODE", "finish")]);
    assert!(c.s.cli(&["new", "--name", "shelly", "--", "cat"]).status.success());
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("DONE 1");
    t.wait_text("shelly");
    t.keys("\x1b[C"); // the shell
    t.keys("i");
    t.wait_text("nobody here can take an instruction");
    t.keys("a");
    t.keys("i");
    t.wait_text("INSTRUCT 1");
    t.wait_text("1 ann");
}

/// Waits until FLOW shows an agent and a person would have read it.
fn read(t: &Terminal, who: &str) {
    wait_flow(t, who);
    // Keys are ignored for 0.5 s after the new screen has come to rest, and it is found here
    // while it still slides in, which takes long on a slow machine.
    std::thread::sleep(Duration::from_millis(1000));
}

#[test]
fn whoever_was_answered_last_can_be_told_more() {
    let c = Crew::new("off", "");
    c.add("ann", &[("WORK", "2")]);
    c.add("bob", &[("MODE", "busy")]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 1");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    // On the top screen, `d` would leave, and `a` and `i` would instruct everyone.
    std::thread::sleep(Duration::from_millis(1200));
    t.wait("no hurry", |l| l[0].contains("nobody else is waiting"));
    for ch in "do".chars() {
        t.keys(&ch.to_string());
    }
    t.wait("the reason for staying", |l| l[0].contains("not sent yet"));
    std::thread::sleep(Duration::from_millis(5000));
    t.keys(" it\r");
    let start = Instant::now();
    while c.told().len() < 2 && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(c.told(), ["ann|1|1", "ann|2|do it"]);
}

#[test]
fn an_unfinished_message_keeps_the_screen() {
    let c = Crew::new("off", "");
    c.add("ann", &[("WORK", "5")]);
    c.add("bob", &[]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 2");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    // By hand: what comes while ann still seems to ask is no message yet, and after 0.5 s
    // without a key it would be bob's turn.
    for ch in "also ".chars() {
        t.keys(&ch.to_string());
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_millis(1500)); // thinking, or composing
    t.keys("this\r");
    read(&t, "bob");
    t.keys("2\r");
    let start = Instant::now();
    while c.told().len() < 3 && start.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut told = c.told();
    told.sort();
    assert_eq!(told, ["ann|1|1", "ann|2|also this", "bob|1|2"]);
}

#[test]
fn nobody_is_dismissed_unseen() {
    let c = Crew::new("off", "");
    for name in ["ann", "bob", "cid", "dan"] {
        c.add(name, &[("MODE", "finish")]);
    }
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("DONE 4");
    t.keys(" ");
    wait_flow(&t, "ann");
    for _ in 0..3 {
        t.keys(NEXT);
        std::thread::sleep(Duration::from_millis(100));
    }
    t.keys(&format!("{PREFIX} "));
    t.wait_text("AGENTS 4");
    std::thread::sleep(Duration::from_millis(300));
    assert!(t.screen()[0].contains("DONE 4"), "{}", t.screen()[0]);
}

#[test]
fn a_late_second_digit_is_no_answer() {
    let c = Crew::new("off", "");
    for i in 1..=12 {
        c.add(&format!("no{i}"), &[]);
    }
    let t = Terminal::open(&c.s, 170, 48);
    t.wait_text("no12");
    t.keys("1");
    std::thread::sleep(Duration::from_millis(560));
    t.keys("2");
    t.wait_text("late digit");
    t.wait_inside("no1 wants");
    std::thread::sleep(Duration::from_millis(1300));
    t.keys("ok\r");
    let start = Instant::now();
    while c.told().is_empty() && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(c.told(), ["no1|1|ok"]);
}

#[test]
fn a_sentence_typed_blindly_approves_nothing() {
    let c = Crew::new("off", "");
    c.add("ann", &[]);
    c.add("bob", &[]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 2");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    wait_flow(&t, "bob");
    std::thread::sleep(Duration::from_millis(2000)); // looking at the keyboard
    for ch in "and run the tests\r".chars() {
        t.keys(&ch.to_string());
        std::thread::sleep(Duration::from_millis(30));
    }
    t.wait_text("ignored");
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(c.told(), ["ann|1|1"]);
    // Not even the first letter has got through: to some, `p` is a permission.
    t.keys("y");
    std::thread::sleep(Duration::from_millis(400));
    t.keys("\r");
    let start = Instant::now();
    while c.told().len() < 2 && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(c.told(), ["ann|1|1", "bob|1|y"]);
}

#[test]
fn a_letter_stays_with_the_agent_it_was_typed_for() {
    let c = Crew::new("off", "");
    for name in ["ann", "bob", "cid"] {
        c.add(name, &[]);
    }
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 3");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    read(&t, "bob");
    t.keys("y");
    t.keys(NEXT);
    read(&t, "cid");
    t.keys("2\r");
    t.keys(&format!("{PREFIX}u"));
    wait_flow(&t, "bob");
    t.keys("\r");
    let start = Instant::now();
    while c.told().len() < 3 && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(c.told(), ["ann|1|1", "cid|1|2", "bob|1|y"]);
}

#[test]
fn a_choice_by_letter_arrives_at_once() {
    let c = Crew::new("off", "");
    c.add("ann", &[]);
    c.add("bob", &[]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 2");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    read(&t, "bob");
    t.keys("y\r");
    let start = Instant::now();
    while c.told().len() < 2 && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(c.told(), ["ann|1|1", "bob|1|y"]);
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
}

#[test]
fn a_number_confirmed_with_enter_answers_nobody() {
    let c = Crew::new("off", "");
    for i in 1..=12 {
        c.add(&format!("no{i}"), &[]);
    }
    let t = Terminal::open(&c.s, 170, 48);
    t.wait_text("no12");
    t.keys("12");
    std::thread::sleep(Duration::from_millis(200));
    t.keys("\r");
    t.wait_inside("no12 wants");
    t.keys(&format!("{PREFIX}3"));
    std::thread::sleep(Duration::from_millis(200));
    t.keys("\r");
    t.wait_inside("no3 wants");
    t.keys(&format!("{PREFIX}1"));
    std::thread::sleep(Duration::from_millis(560));
    t.keys("1");
    std::thread::sleep(Duration::from_millis(150));
    t.keys("\r");
    t.wait_inside("no1 wants");
    std::thread::sleep(Duration::from_millis(400));
    assert!(c.told().is_empty(), "{:?}", c.told());
    // An answer after reading still counts.
    std::thread::sleep(Duration::from_millis(900));
    t.keys("\r");
    let start = Instant::now();
    while c.told().is_empty() && start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(c.told(), ["no1|1|"]);
}

#[test]
fn a_new_agent_started_from_flow_stays_on_screen() {
    let c = Crew::new("off", "");
    c.add("ann", &[("DELAY", "3"), ("MODE", "ask")]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("AGENTS 1");
    t.keys(" ");
    t.wait("armed", |l| l[0].contains("FLOW"));
    t.keys("n");
    t.wait_text("Claude Code");
    t.keys("3"); // a shell
    t.wait("the shell", |l| l[0].contains("FLOW") && l[1..].iter().any(|x| x.starts_with(['$', '#']) || x.starts_with("sh")));
    t.keys("echo half");
    std::thread::sleep(Duration::from_millis(4500)); // ann asks by now
    assert!(t.screen()[1..].iter().any(|l| l.contains("echo half")), "taken away: {:#?}", t.screen());
    t.keys(" done\rexit\r");
    wait_flow(&t, "ann"); // not a dead screen
}

#[test]
fn what_another_window_shows_is_not_taken() {
    // Both would share the focus in that tab, and so their keys.
    let c = Crew::new("off", "");
    c.add("ann", &[]);
    let first = Terminal::open(&c.s, 120, 32);
    first.wait_text("BLOCKED 1");
    first.keys("1");
    first.wait_inside("ann wants");
    let second = Terminal::open(&c.s, 120, 32);
    second.wait_text("WAITING 1");
    second.keys(" ");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(second.screen()[0].contains("AGENTS"), "{}", second.screen()[0]);
    first.keys("\x1b[O"); // that window loses the focus
    wait_flow(&second, "ann");
}

#[test]
fn a_selection_is_not_torn_away() {
    let c = Crew::new("off", "");
    c.add("ann", &[]);
    c.add("bob", &[]);
    let t = Terminal::open(&c.s, 120, 32);
    t.wait_text("BLOCKED 2");
    t.keys(" ");
    read(&t, "ann");
    t.keys("1\r");
    t.keys("\x1b[<0;3;3M"); // the button goes down...
    t.keys("\x1b[<32;9;3M");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!t.screen().iter().any(|l| l.contains("bob wants")), "in the middle of a drag");
    t.keys("\x1b[<0;9;3m"); // ...and up
    wait_flow(&t, "bob");
}

/// The question on screen: who asks, and for which step.
fn asked(screen: &[String]) -> Option<(String, String)> {
    let line = screen[1..].iter().find(|l| l.contains(" wants to do step "))?;
    let (who, step) = line.trim().split_once(" wants to do step ")?;
    // Not while it is still sliding in.
    let settled = who.starts_with("agent") && step.trim().parse::<u32>().is_ok() && line.starts_with(' ') && !line.starts_with("  ");
    (settled && screen[0].contains("FLOW")).then(|| (who.to_string(), step.trim().to_string()))
}

/// A capital letter of its own for every agent: a single stray one gives itself away.
fn mark(who: &str) -> char {
    (b'A' + who.trim_start_matches("agent").parse::<u8>().unwrap()) as char
}

/// Hands on the keyboard, eyes on the screen. The hands go on for a moment after the
/// screen has changed; then the eyes have noticed, and they stop.
struct Operator<'a> {
    t: &'a Terminal,
    who: String,
    changed: Option<Instant>,
}

impl Operator<'_> {
    /// Slow, for someone who looks at the keyboard.
    const NOTICES: Duration = Duration::from_millis(900);

    /// Lets time pass; false once the change has been noticed.
    fn pause(&mut self, ms: u64) -> bool {
        let until = Instant::now() + Duration::from_millis(ms);
        loop {
            // The band names the current one first.
            let current: String = self.t.screen()[0].chars().take(24).collect();
            if self.changed.is_none() && !current.contains(&format!(" {} ", self.who)) {
                self.changed = Some(Instant::now());
            }
            if self.changed.is_some_and(|c| c.elapsed() > Self::NOTICES) {
                return false;
            }
            if Instant::now() >= until {
                return true;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn type_out(&mut self, text: &str) -> bool {
        text.chars().all(|c| {
            self.t.keys(&c.to_string());
            self.pause(12)
        })
    }
}

/// Twenty agents keep asking. The operator answers whoever is on screen with the name and
/// step they read there. Whatever reaches the wrong agent shows up in the log.
fn operate(fx: &str, answers: usize, impatient: bool) -> Vec<Duration> {
    // For longer soaks: ANSWERS=300 SEED=7 cargo test --release --test flow impatient
    let number = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<usize>().ok());
    let (answers, seed) = (number("ANSWERS").unwrap_or(answers), number("SEED").unwrap_or(1));
    let mut rng = sng::gfx::rng::Rng::new(seed as u64);
    let c = Crew::new(fx, "");
    for i in 0..20 {
        let work = format!("{}.{}", 1 + i % 4, i % 10);
        c.add(&format!("agent{i:02}"), &[("WORK", &work)]);
    }
    let t = Terminal::open(&c.s, 180, 50);
    t.wait_text("BLOCKED 20");
    t.keys(" ");
    let mut waits = Vec::new();
    let mut last: Option<(String, String)> = None;
    let mut sent = Instant::now();
    let mut given = Vec::new();
    for i in 0..answers {
        let start = Instant::now();
        let now = loop {
            if let Some(now) = asked(&t.screen()).filter(|n| Some(n) != last.as_ref()) {
                break now;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "stuck after {i} answers:\n{}", t.screen().join("\n"));
            std::thread::sleep(Duration::from_millis(5));
        };
        if i > 0 {
            waits.push(sent.elapsed());
        }
        // Reading takes a person longer than the guard after a switch.
        std::thread::sleep(Duration::from_millis(560));
        if asked(&t.screen()).as_ref() != Some(&now) {
            continue; // answered by what was typed ahead
        }
        let mut hands = Operator { t: &t, who: now.0.clone(), changed: None };
        // A choice first: a bare sentence is not taken for an answer.
        hands.type_out(&format!("1{}-{}\r", now.0, now.1));
        sent = Instant::now();
        if impatient && rng.below(6) > 0 {
            // Has more to say to the same agent, with pauses to think, and sends it.
            let more = (0..1 + rng.below(4)).all(|_| hands.pause(40 + rng.below(700) as u64) && hands.type_out(&mark(&now.0).to_string().repeat(8)));
            if more {
                hands.type_out("\r");
            } else {
                // Sees that it was ignored, and starts over.
                std::thread::sleep(Duration::from_millis(500));
            }
            sent = Instant::now();
        }
        given.push(format!("{}-{}", now.0, now.1));
        last = Some(now);
    }
    std::thread::sleep(Duration::from_millis(300));
    let told = c.told();
    for line in &told {
        let [who, step, what] = line.split('|').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let more = !what.is_empty() && what.chars().all(|c| c == mark(who));
        assert!(more || what.ends_with(&format!("{who}-{step}")), "wrong or damaged answer: {line}");
        // Extra typing may only have reached the one it was meant for.
        assert!(what.chars().all(|c| !c.is_ascii_uppercase() || c == mark(who)), "misdelivered: {line}");
    }
    let lost: Vec<&String> = given.iter().filter(|g| !told.iter().any(|t| t.ends_with(g.as_str()))).collect();
    assert!(lost.is_empty(), "never arrived: {lost:?}\n{told:#?}");
    waits.sort();
    waits
}

#[test]
fn twenty_agents_without_a_misdelivery() {
    let waits = operate("high", 30, false);
    let (median, worst) = (waits[waits.len() / 2], waits[waits.len() - 1]);
    println!("next one on screen after {median:?} (median), {worst:?} (worst)");
    assert!(median < Duration::from_millis(1200), "{median:?}");
}

#[test]
fn impatient_typing_never_reaches_the_next_agent() {
    operate("off", 20, true);
}
