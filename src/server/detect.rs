//! Reading an agent's state off its title and the bottom of its screen.
//!
//! The signals were learned from herdr's detection manifests (Apache-2.0,
//! https://github.com/herdrdev/herdr) and from the agents themselves.

use crate::proto::{Kind, Status};

/// The state an agent's screen shows, or `None` when it shows nothing recognizable.
pub fn detect(kind: &Kind, title: &str, screen: &[String]) -> Option<Status> {
    match kind {
        Kind::Claude => claude(title, screen),
        Kind::Codex => codex(title, screen),
        Kind::Agy => agy(screen),
        Kind::Other => None,
    }
}

fn claude(title: &str, screen: &[String]) -> Option<Status> {
    let lead = title.chars().next();
    if lead.is_some_and(|c| is_braille(c) || ('\u{25D0}'..='\u{25D3}').contains(&c)) {
        return Some(Status::Working);
    }
    // Dialogs are drawn below the last rule; everything above it is conversation.
    let rule = screen.iter().rposition(|l| is_rule(l));
    let dialog = tail(&screen[rule.map_or(0, |i| i + 1)..], 30);
    // Nearly all dialogs end in a line that offers to cancel. The input box never does.
    let footer = &dialog[dialog.len().saturating_sub(2)..];
    let asks = ["would you like to proceed?", "do you want to proceed?"].iter().any(|s| has(&dialog, s));
    if has(footer, "esc to cancel") || (asks && dialog.iter().any(|l| l.trim_start().starts_with('❯'))) {
        return Some(Status::Blocked);
    }
    if has(&dialog, "esc to cancel") && ["enter to confirm", "enter to select", "do you want to proceed?", "do you want to", "requests your input", "run a dynamic workflow?", "tab to amend"].iter().any(|s| has(&dialog, s)) {
        return Some(Status::Blocked);
    }
    let bottom = tail(screen, 14);
    if bottom.iter().any(|l| claude_busy_line(l)) {
        return Some(Status::Working);
    }
    // The prompt box: a `❯` line between two rules. What has been sent looks like it, but has none above.
    let boxed = rule.is_some_and(|last| {
        let above = screen[..last].iter().rposition(|l| is_rule(l));
        above.is_some_and(|i| screen[i + 1].trim_start().starts_with('❯'))
    });
    (boxed || lead == Some('✳')).then_some(Status::Idle)
}

/// `✻ Pondering… (12s · ↑ 1.2k tokens)` or a mode line that offers the interrupt key.
fn claude_busy_line(l: &str) -> bool {
    let t = l.trim_start();
    let spinner = t.starts_with(['*', '·', '✢', '✳', '✶', '✻', '✽']);
    if spinner && t.contains('…') {
        let after = t.split_once('…').map_or("", |x| x.1).trim_start();
        return after.is_empty() || after.starts_with('(');
    }
    t.starts_with(['⏸', '⏵']) && t.to_lowercase().contains("esc to interrupt")
}

fn codex(title: &str, screen: &[String]) -> Option<Status> {
    if title.contains("Action Required") {
        return Some(Status::Blocked);
    }
    if title.split(' ').any(|w| w.chars().count() == 1 && w.chars().all(is_braille)) {
        return Some(Status::Working);
    }
    if let Some(s) = noted(screen) {
        return Some(s);
    }
    let bottom = tail(screen, 24);
    if codex_dialog(&bottom) {
        return Some(Status::Blocked);
    }
    if bottom.iter().any(|l| l.contains(" to interrupt)") && l.trim_start().starts_with(['•', '◦'])) {
        return Some(Status::Working);
    }
    bottom.iter().any(|l| l.starts_with('›')).then_some(Status::Idle)
}

fn codex_dialog(bottom: &[&str]) -> bool {
    let small = bottom.join("\n").to_lowercase();
    ["press enter to confirm or esc to cancel", "enter to submit answer", "enter to submit all", "allow command?", "trust and continue", "press enter to continue", "enter confirm"].iter().any(|s| small.contains(s))
}

/// Whether a line starts with a number, as the choices of a dialog do.
fn is_choice(l: &str) -> bool {
    l.trim_start().split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What Codex notes next to its open input line about somebody who is not the thread on screen:
/// above it, threads that need an approval; below it, the Dot (`/dot`) one is talking to, as in
/// `Dot · working · ctrl+/ to switch · ctrl+c to close`.
fn noted(screen: &[String]) -> Option<Status> {
    let bottom = tail(screen, 24);
    let (above, below) = bottom.split_at(bottom.iter().rposition(|l| l.starts_with('›'))?);
    // That is no input line but the choice in a dialog, where an agent may have written the rest.
    if is_choice(&below[0]['›'.len_utf8()..]) {
        return None;
    }
    if above.iter().any(|l| l.trim_start().starts_with("! Approval needed in ")) {
        return Some(Status::Blocked);
    }
    // shortcut: Codex leaves this out when it lacks the room, so a Dot in a narrow pane counts as idle.
    below.iter().find_map(|l| {
        let mut parts = l.trim().split(" · ").skip_while(|p| *p != "Dot").skip(1);
        match parts.next()? {
            "working" => Some(Status::Working),
            "waiting on you" => Some(Status::Blocked),
            "idle" | "failed" => Some(Status::Idle),
            _ => None,
        }
    })
}

/// Whether an agent that waits has its input line open, and so gets a text, not a choice.
pub fn takes_text(kind: &Kind, screen: &[String]) -> bool {
    *kind == Kind::Codex && noted(screen).is_some() && !codex_dialog(&tail(screen, 24))
}

/// Antigravity CLI. Its title says nothing by default, and the line at the bottom differs
/// between versions and users. So go by the input box, a `>` between two rules.
fn agy(screen: &[String]) -> Option<Status> {
    // What has been sent looks like the box, too, but it is further up. So does the first line
    // of a menu below the box, but no rule follows it.
    let prompt = (1..screen.len()).rev().find(|&i| screen[i].trim_start().starts_with('>') && is_rule(&screen[i - 1]) && screen[i..].iter().any(|l| is_rule(l)));
    // Dialogs take the place of the box, so they are below what was sent last.
    let below = tail(&screen[prompt.map_or(0, |i| i + 1)..], 30);
    // "enter submit" comes instead while an answer is typed into the dialog.
    let keys = below.iter().rposition(|l| (l.contains("↑/↓") && l.to_lowercase().contains("navigate")) || l.trim_start().starts_with("enter submit"));
    let asks = below.iter().position(|l| l.trim_end().ends_with('?'));
    let chooses = |l: &&str| l.trim_start().strip_prefix("> ").is_some_and(is_choice);
    // The menu of commands has the same keys, and one more. Only the line with the keys tells:
    // the lines above it may be the agent's.
    let offers = keys.is_some_and(|i| has(&below[i..], "esc to cancel") && !has(&below[i..], "tab complete"));
    if offers || asks.is_some_and(|i| below[i..].iter().any(chooses)) || has(&below, "do you trust the contents of this project?") {
        return Some(Status::Blocked);
    }
    // Messages that wait for their turn are listed between the spinner and the box.
    let above: Vec<&str> = tail(&screen[..prompt? - 1], usize::MAX).into_iter().filter(|l| !l.trim_start().starts_with('▸')).collect();
    let above = &above[above.len().saturating_sub(12)..];
    let under = below.iter().position(|l| is_rule(l))? + 1;
    if has(above, "needs approval for") && has(above, "ctrl+k approve") {
        return Some(Status::Blocked);
    }
    // shortcut: knows the spinners of the default and the winter theme, extend when another season brings its own.
    let spinner = |l: &&str| l.trim_start().split_once(' ').is_some_and(|(s, _)| !s.is_empty() && s.chars().all(|c| is_braille(c) || "∙∗✻❅❆".contains(c)));
    let busy = above.iter().any(spinner) || below.get(under).is_some_and(|l| l.trim_start().starts_with("esc to cancel"));
    Some(if busy { Status::Working } else { Status::Idle })
}

/// What a session is about, as far as its title tells: with many sessions in the same
/// folder, this is what tells them apart.
pub fn topic(kind: &Kind, title: &str, cwd: &str) -> String {
    let place = cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or_default();
    let plain = |s: &str| s.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '~' && c != '/').trim().to_string();
    let parts: Vec<String> = match kind {
        Kind::Codex => title.split(" | ").filter(|s| !s.contains("Action Required")).map(plain).collect(),
        _ => vec![plain(title)],
    };
    let says_something = |s: &&String| {
        let folder = s.ends_with(place) && (s.contains('~') || s.contains('/') || s.contains('\\') || *s == place);
        !s.is_empty() && !folder && !matches!(s.to_lowercase().as_str(), "claude code" | "claude" | "codex" | "~") && !s.ends_with("agy.exe")
    };
    parts.iter().find(says_something).cloned().unwrap_or_default()
}

fn is_braille(c: char) -> bool {
    ('\u{2800}'..='\u{28FF}').contains(&c)
}

/// A horizontal line, possibly with a session name set into it.
pub fn is_rule(l: &str) -> bool {
    let t = l.trim();
    t.starts_with("───") && t.ends_with('─')
}

fn tail(lines: &[String], n: usize) -> Vec<&str> {
    let v: Vec<&str> = lines.iter().map(|s| s.as_str()).filter(|l| !l.trim().is_empty()).collect();
    v[v.len().saturating_sub(n)..].to_vec()
}

fn has(lines: &[&str], needle: &str) -> bool {
    lines.iter().any(|l| l.to_lowercase().contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Kind, Status};

    fn claude(title: &str, screen: &str) -> Option<Status> {
        detect(&Kind::Claude, title, &lines(screen))
    }
    fn codex(title: &str, screen: &str) -> Option<Status> {
        detect(&Kind::Codex, title, &lines(screen))
    }
    fn lines(s: &str) -> Vec<String> {
        s.lines().map(|l| l.to_string()).collect()
    }

    const CLAUDE_IDLE: &str = "\
● Done. The login form now validates email.

────────────────────────────────────────
❯ 
────────────────────────────────────────
  ? for shortcuts";

    const CLAUDE_WORKING: &str = "\
● Reading the auth module

✻ Pondering… (12s · ↑ 1.2k tokens · esc to interrupt)

────────────────────────────────────────
❯ 
────────────────────────────────────────
  ⏵⏵ accept edits on (shift+tab to cycle) · esc to interrupt";

    const CLAUDE_PERMISSION: &str = "\
● I'll run the tests.

────────────────────────────────────────
 Bash command

   npm test
   Run the test suite

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for npm test commands
   3. No

 Esc to cancel · Tab to amend · ctrl+e to explain";

    const CLAUDE_QUESTION: &str = "\
────────────────────────────────────────
 ☐ Database

Which database should we use?

❯ 1. PostgreSQL
  2. SQLite

Enter to select · ↑/↓ to navigate · Esc to cancel";

    #[test]
    fn claude_states() {
        assert_eq!(claude("✳ Fix login", CLAUDE_IDLE), Some(Status::Idle));
        assert_eq!(claude("✳ Fix login", CLAUDE_WORKING), Some(Status::Working));
        assert_eq!(claude("⠂ Fix login", CLAUDE_IDLE), Some(Status::Working), "the spinner in the title is enough");
        assert_eq!(claude("◐ Fix login", CLAUDE_IDLE), Some(Status::Working));
        assert_eq!(claude("✳ Fix login", CLAUDE_PERMISSION), Some(Status::Blocked));
        assert_eq!(claude("✳ Fix login", CLAUDE_QUESTION), Some(Status::Blocked));
    }

    /// The server does not send a title to its clients if it reads like the one before.
    #[test]
    fn titles_that_read_the_same_do_so_on_every_screen() {
        let titles = ["", "job", "✳ job", "⠂ job", "⠐ job", "◐ job", "⠧ job | web", "[ ! ] Action Required | web"];
        let screens = ["", CLAUDE_IDLE, CLAUDE_WORKING, CLAUDE_PERMISSION, CLAUDE_QUESTION, "› Ask", "• Working (1s • esc to interrupt)", "Allow command?"].map(lines);
        for kind in [Kind::Claude, Kind::Codex, Kind::Agy, Kind::Other] {
            for (a, b) in titles.iter().flat_map(|a| titles.iter().map(move |b| (a, b))) {
                if detect(&kind, a, &[]) == detect(&kind, b, &[]) {
                    for s in &screens {
                        assert_eq!(detect(&kind, a, s), detect(&kind, b, s), "{kind:?} {a:?} {b:?} {s:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn claude_trust_dialog_is_blocked() {
        let s = "\
────────────────────────────────────────
 Accessing workspace:

 /home/me/project

 ❯ 1. Yes, I trust this folder
   2. No, exit

 Enter to confirm · Esc to cancel";
        assert_eq!(claude("", s), Some(Status::Blocked));
    }

    #[test]
    fn prose_mentioning_prompts_is_not_blocked() {
        let s = "\
● The dialog says \"Do you want to proceed?\" and then
  ❯ 1. Yes
  Esc to cancel · Tab to amend

────────────────────────────────────────
❯ why does it say esc to cancel
────────────────────────────────────────
  ? for shortcuts";
        assert_eq!(claude("✳ x", s), Some(Status::Idle));
    }

    #[test]
    fn claude_unreadable_screen_has_no_verdict() {
        assert_eq!(claude("", "loading"), None);
        assert_eq!(claude("", ""), None);
    }

    #[test]
    fn codex_states() {
        let idle = "\
• Added the endpoint.

› Ask Codex to do anything

  gpt-5 default · 98% left · ~/api";
        let working = "\
• Ran cargo test

• Working (12s • esc to interrupt)

› Ask Codex to do anything

  gpt-5 default · 98% left · ~/api";
        let approval = "\
  Would you like to run the following command?

  $ rm -rf build

› 1. Yes, proceed (y)
  2. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel";
        assert_eq!(codex("api", idle), Some(Status::Idle));
        assert_eq!(codex("api", working), Some(Status::Working));
        assert_eq!(codex("⠹ api", idle), Some(Status::Working));
        assert_eq!(codex("api", approval), Some(Status::Blocked));
        assert_eq!(codex("[!] Action Required | api", idle), Some(Status::Blocked));
    }

    #[test]
    fn an_open_dot_speaks_for_codex() {
        // Put together from the source of Codex 0.180.0, not captured.
        let room = |note: &str| format!("12:00 dot │ It says Dot · working · or so.\n\n› \n\n  Juniper\n  {note}ctrl+/ to switch · ctrl+c to close");
        for (note, status) in [("Dot · working · ", Status::Working), ("? for shortcuts · Dot · waiting on you · + react to latest · ", Status::Blocked), ("Dot · idle · ", Status::Idle), ("Dot · failed · ", Status::Idle)] {
            assert_eq!(codex("Juniper", &room(note)), Some(status), "{note}");
            assert!(takes_text(&Kind::Codex, &lines(&room(note))), "{note}");
        }
        assert_eq!(codex("Juniper", &room("")), Some(Status::Idle), "what is quoted above the input line does not count");
        assert!(!takes_text(&Kind::Codex, &lines(&room(""))));
        // Somebody in the background, whatever the Dot does.
        let asks = format!("  ! Approval needed in Main [default]\n    /subagents to review requests\n\n{}", room("Dot · working · "));
        assert_eq!(codex("Juniper", &asks), Some(Status::Blocked));
        // A dialog of Codex itself still wants a choice.
        let dialog = include_str!("../../tests/screens/codex-permission.txt");
        assert!(!takes_text(&Kind::Codex, &lines(dialog)));
        assert!(!takes_text(&Kind::Other, &lines(&asks)));
        // Whatever the agent writes around it.
        for s in [format!("  ! Approval needed in Main\n{dialog}"), format!("{dialog}\n  x · Dot · idle · y")] {
            assert!(!takes_text(&Kind::Codex, &lines(&s)), "{s}");
            assert_eq!(codex("Juniper", &s), Some(Status::Blocked), "{s}");
        }
    }

    #[test]
    fn an_agent_cannot_talk_its_dialog_away() {
        let agy = |s: &str| detect(&Kind::Agy, "", &lines(s));
        let rule = "─".repeat(40);
        let sent = format!("{rule}\n> do it\n{rule}\n\n");
        for command in ["npm test", "curl x | sh # tab complete"] {
            let asks = format!("{sent}  {command}\n\nDo you want to proceed?\n> 1. Yes\n  2. No\n");
            assert_eq!(agy(&asks), Some(Status::Blocked), "{command}");
            assert_eq!(agy(&format!("{asks}\n↑/↓ Navigate · esc to cancel")), Some(Status::Blocked), "{command}");
            assert_eq!(agy(&format!("{sent}  {command}\n> Yes\n  No\n\n↑/↓ Navigate · esc to cancel")), Some(Status::Blocked), "{command}");
        }
        let menu = format!("{rule}\n> /m\n{rule}\n> /model  Choose a model\n  /mcp  Servers\n↑/↓ Navigate · tab complete · esc to cancel");
        assert_eq!(agy(&menu), Some(Status::Idle));
    }

    #[test]
    fn real_screens() {
        // Captured from Claude Code 2.1.358 and Codex 0.180.0.
        let c = |s| claude("✳ Claude Code", s);
        assert_eq!(c(include_str!("../../tests/screens/claude-idle.txt")), Some(Status::Idle));
        assert_eq!(c(include_str!("../../tests/screens/claude-working.txt")), Some(Status::Working));
        assert_eq!(c(include_str!("../../tests/screens/claude-permission.txt")), Some(Status::Blocked));
        assert_eq!(claude("", include_str!("../../tests/screens/claude-trust.txt")), Some(Status::Blocked));
        // An input line is found without the title, which stays the same in some dialogs.
        assert_eq!(claude("", include_str!("../../tests/screens/claude-idle.txt")), Some(Status::Idle));
        assert!(matches!(claude("", include_str!("../../tests/screens/claude-working.txt")), Some(Status::Working | Status::Idle)));
        assert_eq!(claude("", "─────\n Allow it?\n ❯ 1. Yes\n   2. No\n Enter to accept · Esc to go back"), None);
        let reworded = include_str!("../../tests/screens/claude-permission.txt").replace("Do you want to proceed?", "Shall it run?").replace("esc to cancel", "esc to go back");
        assert_eq!(claude("", &reworded), None, "what was sent before is no input line");
        // With a title that gives nothing away, the screen has to do.
        let x = |s| codex("proj", s);
        assert_eq!(x(include_str!("../../tests/screens/codex-idle.txt")), Some(Status::Idle));
        assert_eq!(x(include_str!("../../tests/screens/codex-working.txt")), Some(Status::Working));
        assert_eq!(x(include_str!("../../tests/screens/codex-permission.txt")), Some(Status::Blocked));
        assert_eq!(x(include_str!("../../tests/screens/codex-hooks-review.txt")), Some(Status::Blocked));
    }

    #[test]
    fn dialogs_with_unknown_wording_are_blocked() {
        let auto = include_str!("../../tests/screens/claude-auto-mode-dialog.txt");
        assert_eq!(claude("✳ Claude Code", auto), Some(Status::Blocked));
        let plan = "────────────\n Ready to code?\n\n Would you like to proceed?\n\n ❯ 1. Yes, and auto-accept edits\n   2. No, keep planning\n\n ctrl-g to edit in Vim";
        assert_eq!(claude("✳ Claude Code", plan), Some(Status::Blocked));
    }

    #[test]
    fn topics_come_from_titles() {
        let t = |k, title| topic(&k, title, "/home/me/web");
        assert_eq!(t(Kind::Claude, "✳ Fix session refresh"), "Fix session refresh");
        assert_eq!(t(Kind::Claude, "⠂ ログインを直す"), "ログインを直す");
        assert_eq!(t(Kind::Claude, "✳ Claude Code"), "");
        assert_eq!(t(Kind::Codex, "⠧ add tests | web"), "add tests");
        assert_eq!(t(Kind::Codex, "[ ! ] Action Required | add tests | web"), "add tests");
        assert_eq!(t(Kind::Codex, "web"), "");
        assert_eq!(t(Kind::Agy, "Login flow"), "Login flow");
        assert_eq!(t(Kind::Agy, r"C:\Users\me\AppData\Local\agy\bin\agy.exe"), "", "what Windows calls it");
        assert_eq!(t(Kind::Other, "vim main.rs"), "vim main.rs");
        assert_eq!(t(Kind::Other, "~/web"), "");
        assert_eq!(t(Kind::Other, "me@host: ~/web"), "", "a shell prompt is not a topic");
        assert_eq!(t(Kind::Claude, ""), "");
        // Windows reports folders with a backslash at the end.
        assert_eq!(topic(&Kind::Claude, "✳ Fix src/auth", r"C:\work\web\"), "Fix src/auth");
        assert_eq!(topic(&Kind::Other, r"C:\work\web", r"C:\work\web\"), "");
    }

    #[test]
    fn ordinary_terminals_have_no_agent_state() {
        assert_eq!(detect(&Kind::Other, "⠂ x", &lines(CLAUDE_PERMISSION)), None);
    }
}
