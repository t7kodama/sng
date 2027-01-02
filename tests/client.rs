//! The whole program, used the way a person uses it.
#![cfg(unix)]
mod common;
use common::terminal::*;
use common::*;
use std::time::{Duration, Instant};

const QUIET: &str = "intro = false\nfx = \"off\"\nshell = [\"sh\"]\n";
const PREFIX: &str = "\x02";

fn quiet() -> Server {
    Server::with(&[], QUIET)
}

/// Every effects level has to be just as usable.
fn all_levels() -> impl Iterator<Item = Server> {
    ["off", "low", "high", "max"].into_iter().map(|fx| Server::with(&[], &format!("intro = false\nfx = \"{fx}\"\nshell = [\"sh\"]\n")))
}

#[test]
fn click_opens_the_terminal_and_logo_returns() {
    for s in all_levels() {
        new_agent(&s, "alpha", "echo inside alpha; exec cat");
        new_agent(&s, "beta", "echo inside beta; exec cat");
        let t = Terminal::open(&s, 100, 30);
        t.click_text("beta");
        t.wait("the terminal", |l| l[1].starts_with("inside beta"));
        t.keys("typed\r");
        t.wait("the echo", |l| l[2].starts_with("typed"));
        t.click(3, 0);
        t.wait_text("AGENTS");
        t.click_text("alpha");
        t.wait("the other terminal", |l| l[1].starts_with("inside alpha"));
    }
}

#[test]
fn input_during_dive_reaches_the_pane() {
    for s in all_levels() {
        new_agent(&s, "alpha", "echo inside alpha; exec cat");
        let t = Terminal::open(&s, 100, 30);
        t.wait_text("alpha");
        t.keys("1typed at once\r");
        t.wait("the echo", |l| l[2].starts_with("typed at once"));
    }
}

#[test]
fn number_keys_open_and_switch() {
    let s = quiet();
    new_agent(&s, "alpha", "echo inside alpha; exec cat");
    new_agent(&s, "beta", "echo inside beta; exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("beta");
    t.keys("2");
    t.wait("beta", |l| l[1].starts_with("inside beta"));
    t.keys(&format!("{PREFIX}1"));
    t.wait("alpha", |l| l[1].starts_with("inside alpha"));
    t.keys(&format!("{PREFIX}n"));
    t.wait("beta again", |l| l[1].starts_with("inside beta"));
    t.keys(&format!("{PREFIX} "));
    t.wait_text("AGENTS");
}

#[test]
fn detach_leaves_agents_running_and_the_terminal_clean() {
    let s = quiet();
    let id = new_agent(&s, "alpha", "echo inside alpha; exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait("the terminal", |l| l[1].starts_with("inside alpha"));
    t.keys(&format!("{PREFIX}d"));
    assert_eq!(t.exit.recv_timeout(Duration::from_secs(3)), Ok(0));
    let v = t.pane.emulator().view();
    use sng::proto::mode;
    assert_eq!(v.modes & (mode::ALT_SCREEN | mode::MOUSE_ANY | mode::BRACKETED_PASTE | mode::KITTY_DISAMBIGUATE), 0, "modes are restored");
    assert!(v.cursor.visible);
    let mut c = s.client();
    c.until("still running", |c| c.pane(id).is_some_and(|p| p.exit_code.is_none()));
}

#[test]
fn split_and_navigate() {
    let s = quiet();
    new_agent(&s, "alpha", "echo inside alpha; exec cat");
    let t = Terminal::open(&s, 101, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait("the terminal", |l| l[1].starts_with("inside alpha"));
    t.keys(&format!("{PREFIX}%"));
    t.wait_text("Shell"); // what to run in the new half
    t.keys("3");
    t.wait("a border", |l| l[5].chars().nth(50) == Some('│'));
    t.keys("echo right$((1+1))\r");
    t.wait("output on the right", |l| l.iter().any(|x| x.chars().skip(51).collect::<String>().starts_with("right2")));
    t.keys(&format!("{PREFIX}\x1b[D")); // left arrow
    t.keys("to alpha\r");
    t.wait("the left pane hears it", |l| l[2].starts_with("to alpha"));
    t.keys(&format!("{PREFIX}z"));
    t.wait("zoomed", |l| l[5].chars().nth(50) != Some('│'));
}

#[test]
fn window_size_changes_are_followed() {
    for s in all_levels() {
        new_agent(&s, "alpha", "while :; do printf '\\033[H\\033[2J'; stty size; sleep 0.1; done");
        let t = Terminal::open(&s, 100, 30);
        t.wait_text("alpha");
        t.keys("1");
        t.wait("first size", |l| l[1].starts_with("29 100"));
        t.pane.resize(70, 20);
        t.wait("second size", |l| l.len() == 20 && l[1].starts_with("19 70"));
        t.keys(&format!("{PREFIX} "));
        t.wait_text("alpha");
        t.pane.resize(10, 3);
        std::thread::sleep(Duration::from_millis(150));
        t.pane.resize(100, 30);
        t.wait_text("alpha");
    }
}

#[test]
fn paste_arrives_in_one_piece() {
    let s = quiet();
    new_agent(&s, "alpha", "stty -echo -icanon; printf '\\033[?2004hready'; cat -v");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("ready");
    t.keys("\x1b[200~one\ntwo\x1b[201~");
    t.wait_inside("^[[200~one");
    t.wait_inside("two^[[201~");
}

#[test]
fn mouse_reaches_applications() {
    let s = quiet();
    new_agent(&s, "alpha", "stty -echo -icanon; printf '\\033[?1000h\\033[?1006hready'; cat -v");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("ready");
    t.click(20, 10);
    t.wait_inside("^[[<0;21;10M");
}

#[test]
fn japanese_goes_both_ways() {
    let s = quiet();
    new_agent(&s, "alpha", "echo 準備完了; exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("準備完了");
    t.keys("漢字かな");
    t.wait_inside("漢字かな");
    let c = t.pane.emulator().view().cursor;
    assert_eq!((c.x, c.y, c.visible), (8, 2, true), "the input method anchors to the real cursor");
}

#[test]
fn prefix_twice_reaches_the_application() {
    let s = quiet();
    new_agent(&s, "alpha", "stty raw -echo; echo ready; cat -v");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("ready");
    t.keys(&format!("{PREFIX}{PREFIX}"));
    t.wait_inside("^B");
}

#[test]
fn shift_enter_survives_when_both_sides_speak_kitty() {
    let s = quiet();
    new_agent(&s, "alpha", "stty raw -echo; printf '\\033[>1uready'; cat -v");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("ready");
    t.keys("\x1b[13;2u");
    t.wait_inside("^[[13;2u");
}

#[test]
fn starting_without_agents_offers_to_start_one() {
    for s in all_levels() {
        let t = Terminal::open(&s, 100, 30);
        t.wait_text("AGENTS");
        t.keys("n");
        t.wait_text("Claude Code");
        t.keys("3"); // the shell
        t.wait("a prompt", |l| l[0].contains("sh:") && l[1].contains(['$', '#']));
        t.keys("echo $((20+3))\r");
        t.wait_inside("23");
    }
}

#[test]
fn ending_an_agent_asks_first() {
    let s = quiet();
    new_agent(&s, "alpha", "exec cat");
    new_agent(&s, "beta", "exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("x");
    t.wait_text("end alpha?");
    t.keys("\x1b");
    t.wait_gone("end alpha?");
    t.wait_text("alpha");
    t.keys("x");
    t.wait_text("end alpha?");
    t.keys("y");
    t.wait_gone("alpha");
    t.wait_text("beta");
}

#[test]
fn instructions_follow_the_language() {
    for (config, locale, want) in [("auto", "ja_JP.UTF-8", "新規"), ("auto", "de_DE.UTF-8", "n new"), ("ja", "C", "新規"), ("en", "ja_JP.UTF-8", "n new")] {
        let s = Server::with(&[("LC_ALL", locale)], &format!("{QUIET}lang = \"{config}\"\n"));
        let t = Terminal::open(&s, 100, 30);
        t.wait_text(want);
        t.keys("?");
        t.wait_text(if want == "新規" { "トップ画面" } else { "TOP SCREEN" });
    }
}

#[test]
fn colors_can_be_forced() {
    use sng::proto::Color;
    for (config, truecolor) in [("256", false), ("true", true)] {
        let s = Server::with(&[], &format!("intro = false\nfx = \"off\"\ncolors = \"{config}\"\n"));
        let t = Terminal::open(&s, 100, 30);
        t.wait_text("SINGULARITY");
        let (x, y) = t.find("SINGULARITY").unwrap();
        assert_eq!(matches!(t.cell(x, y).fg, Color::Rgb(..)), truecolor);
    }
}

#[test]
fn dark_ground_can_be_forced_for_light_terminals() {
    use sng::proto::Color;
    let s = Server::with(&[], &format!("{QUIET}force_dark = true\n"));
    new_agent(&s, "alpha", "echo inside alpha; exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("inside alpha");
    assert!(matches!((t.cell(0, 1).fg, t.cell(0, 1).bg, t.cell(50, 20).bg), (Color::Rgb(..), Color::Rgb(12, 12, 16), Color::Rgb(12, 12, 16))));
}

/// Types letters at a human pace until something says stop.
fn type_slowly(t: &Terminal, text: &str) {
    for c in text.chars() {
        t.keys(&c.to_string());
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn typing_on_after_a_failure_neither_restarts_nor_closes() {
    let s = quiet();
    let marks = s.path().join("runs");
    new_agent(&s, "alpha", &format!("echo run >> {}; echo inside; read x; exit 3", marks.display()));
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("inside");
    type_slowly(&t, "\rrun the tests\r");
    t.wait_inside("exit 3");
    assert_eq!(std::fs::read_to_string(&marks).unwrap().lines().count(), 1, "r did not restart it");
    std::thread::sleep(Duration::from_millis(900));
    t.keys("r");
    t.wait("a restart, asked for calmly", |_| std::fs::read_to_string(&marks).unwrap().lines().count() == 2);
}

#[test]
fn typing_on_after_an_exit_does_not_command_the_top_screen() {
    let s = quiet();
    let other = new_agent(&s, "other", "exec cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("other");
    t.keys("n");
    t.wait_text("Shell");
    t.keys("3");
    t.wait("a prompt", |l| !l[0].contains("AGENTS") && l[1].contains(['$', '#']));
    type_slowly(&t, "exit\rexplain why\r");
    t.wait_text("AGENTS 1");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!t.screen().iter().any(|l| l.contains("end other?")), "x is not a command here: {:#?}", t.screen());
    let mut c = s.client();
    c.until("the other one lives", |c| c.pane(other).is_some());
}

#[test]
fn typing_on_after_an_exit_does_not_reach_the_neighbor() {
    let s = quiet();
    new_agent(&s, "alpha", "echo inside alpha; exec cat");
    let t = Terminal::open(&s, 101, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("inside alpha");
    t.keys(&format!("{PREFIX}%"));
    t.wait_text("Shell");
    t.keys("3");
    t.wait("the shell", |l| l.iter().any(|x| x.chars().skip(51).collect::<String>().contains(['$', '#'])));
    type_slowly(&t, "exit\rrm precious\r");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!t.screen().iter().any(|l| l.contains("precious")), "{:#?}", t.screen());
    std::thread::sleep(Duration::from_millis(700));
    t.keys("for alpha");
    t.wait_inside("for alpha");
}

#[test]
fn keys_typed_while_an_agent_starts_are_its() {
    let s = quiet();
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("AGENTS");
    t.keys("n");
    t.wait_text("Shell");
    t.keys("3echo first$((1+1))\r");
    t.wait_inside("first2");
    t.keys(&format!("{PREFIX}%"));
    t.wait_text("Shell");
    t.keys("3echo second$((1+1))\r");
    t.wait("the new half", |l| l.iter().any(|x| x.contains('│') && x.split('│').nth(1).unwrap().contains("second2")));
}

fn assert_restored(t: &Terminal) {
    use sng::proto::mode;
    let v = t.pane.emulator().view();
    assert_eq!(v.modes & (mode::ALT_SCREEN | mode::MOUSE_ANY | mode::BRACKETED_PASTE | mode::KITTY_DISAMBIGUATE), 0);
    assert!(v.cursor.visible);
}

#[cfg(debug_assertions)] // only then can a crash be injected
#[test]
fn a_crash_gives_the_terminal_back() {
    let s = Server::with(&[("SNG_TEST_PANIC", "1")], QUIET);
    let t = Terminal::open(&s, 100, 30);
    assert_eq!(t.exit.recv_timeout(Duration::from_secs(4)), Ok(101));
    assert_restored(&t);
    assert!(t.screen().iter().any(|l| l.contains("injected")), "and says what happened: {:#?}", t.screen());
}

#[test]
fn a_kill_gives_the_terminal_back() {
    let s = quiet();
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("AGENTS");
    unsafe { libc::kill(t.pane.pid().unwrap() as i32, libc::SIGTERM) };
    t.exit.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_restored(&t);
}

#[test]
fn only_the_pane_in_use_may_set_the_clipboard() {
    let s = quiet();
    let osc = |word: &str| format!("while read x; do printf '\\033]52;c;{word}\\007'; echo sent; done");
    new_agent(&s, "alpha", &osc("YWxwaGE=")); // "alpha"
    new_agent(&s, "beta", "(sleep 1.5; printf '\\033]52;c;YmV0YQ==\\007') & cat");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("beta");
    t.keys("1");
    t.wait("alpha", |l| l[0].contains("alpha") && !l[0].contains("AGENTS"));
    t.keys("x\r");
    t.wait_inside("sent");
    std::thread::sleep(Duration::from_millis(1900));
    assert_eq!(t.pane.emulator().take_signals().clipboard.as_deref(), Some("alpha"), "beta wrote later, unseen");
}

#[test]
fn applications_learn_about_focus() {
    let s = quiet();
    new_agent(&s, "alpha", "stty raw -echo; printf '\\033[?1004hready'; cat -v");
    let t = Terminal::open(&s, 100, 30);
    t.wait_text("alpha");
    t.keys("1");
    t.wait_inside("ready^[[I");
    t.keys("\x1b[O");
    t.wait_inside("^[[O");
}

#[test]
fn nested_start_is_refused() {
    let s = quiet();
    let out = s.command(&[]).env("SNG_PANE", "1").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("inside"), "{out:?}");
}

#[test]
fn without_a_terminal_it_explains_itself() {
    let s = quiet();
    let out = s.cli(&[]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("terminal"), "{out:?}");
}

#[test]
fn typing_stays_quick_while_the_singularity_burns() {
    // Ten noisy agents; the echo in the open terminal must not wait for any of them.
    let s = Server::with(&[], "intro = false\nfx = \"max\"\nshell = [\"sh\"]\n");
    new_agent(&s, "alpha", "echo inside alpha; exec cat");
    for i in 0..10 {
        new_agent(&s, &format!("noise{i}"), "while :; do seq 1 200; sleep 0.05; done");
    }
    let t = Terminal::open(&s, 160, 45);
    t.wait_text("alpha");
    t.keys("1");
    t.wait("the terminal", |l| l[1].starts_with("inside alpha"));
    let mut worst = Duration::ZERO;
    for i in 0..10 {
        let word = format!("w{i}w");
        let start = Instant::now();
        t.keys(&word);
        t.wait_inside(&word);
        worst = worst.max(start.elapsed());
    }
    assert!(worst < Duration::from_millis(400), "{worst:?}");
}
