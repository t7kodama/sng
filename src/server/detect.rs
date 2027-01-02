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
    // The prompt box: a `❯` line between two rules.
    let boxed = rule.is_some_and(|last| {
        let above = screen[..last].iter().rposition(|l| is_rule(l)).map_or(0, |i| i + 1);
        screen[above..last].iter().any(|l| l.trim_start().starts_with('❯'))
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
    let bottom = tail(screen, 24);
    let small = bottom.join("\n").to_lowercase();
    if ["press enter to confirm or esc to cancel", "enter to submit answer", "enter to submit all", "allow command?", "trust and continue", "press enter to continue", "enter confirm"].iter().any(|s| small.contains(s)) {
        return Some(Status::Blocked);
    }
    if bottom.iter().any(|l| l.contains(" to interrupt)") && l.trim_start().starts_with(['•', '◦'])) {
        return Some(Status::Working);
    }
    bottom.iter().any(|l| l.starts_with('›')).then_some(Status::Idle)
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
    let chooses = |l: &&str| l.trim_start().strip_prefix("> ").is_some_and(|l| l.starts_with(|c: char| c.is_ascii_digit()) && l[1..].starts_with(". "));
    let dialog = keys.is_some_and(|i| has(&below[i..], "esc to cancel")) || asks.is_some_and(|i| below[i..].iter().any(chooses)) || has(&below, "do you trust the contents of this project?");
    if dialog && !has(&below, "tab complete") {
        return Some(Status::Blocked);
    }
    let above = tail(&screen[..prompt? - 1], 12);
    let under = below.iter().position(|l| is_rule(l))? + 1;
    if has(&above, "needs approval for") && has(&above, "ctrl+k approve") {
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
    fn agy(screen: &str) -> Option<Status> {
        detect(&Kind::Agy, "", &lines(screen))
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

    const AGY_TALK: &str = "\
────────────────────────────────────────
> why is there one subagent shown as done?

● Read(transcript.jsonl) (ctrl+o to expand)

  • One of them had just finished its work.

";

    const AGY_BOX: &str = "\
────────────────────────────────────────
>
────────────────────────────────────────
";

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
    fn real_screens() {
        // Captured from Claude Code 2.1.358 and Codex 0.180.0.
        let c = |s| claude("✳ Claude Code", s);
        assert_eq!(c(include_str!("../../tests/screens/claude-idle.txt")), Some(Status::Idle));
        assert_eq!(c(include_str!("../../tests/screens/claude-working.txt")), Some(Status::Working));
        assert_eq!(c(include_str!("../../tests/screens/claude-permission.txt")), Some(Status::Blocked));
        assert_eq!(claude("", include_str!("../../tests/screens/claude-trust.txt")), Some(Status::Blocked));
        // With a title that gives nothing away, the screen has to do.
        let x = |s| codex("proj", s);
        assert_eq!(x(include_str!("../../tests/screens/codex-idle.txt")), Some(Status::Idle));
        assert_eq!(x(include_str!("../../tests/screens/codex-working.txt")), Some(Status::Working));
        assert_eq!(x(include_str!("../../tests/screens/codex-permission.txt")), Some(Status::Blocked));
        assert_eq!(x(include_str!("../../tests/screens/codex-hooks-review.txt")), Some(Status::Blocked));
    }

    #[test]
    fn real_screens_of_antigravity() {
        // Captured by users of herdr: dialogs of 1.1.22 to 1.5.25, work of 1.6.0 and 1.6.4.
        for s in [
            include_str!("../../tests/screens/agy-permission.txt"),
            include_str!("../../tests/screens/agy-permission-statusline.txt"),
            include_str!("../../tests/screens/agy-file-access.txt"),
            include_str!("../../tests/screens/agy-edit.txt"),
            include_str!("../../tests/screens/agy-trust.txt"),
            include_str!("../../tests/screens/agy-subagent-permission.txt"),
        ] {
            assert_eq!(agy(s), Some(Status::Blocked), "{s}");
            // What has been said before stays above the dialog, and looks like the input box.
            assert_eq!(agy(&format!("{AGY_TALK}{s}")), Some(Status::Blocked), "{s}");
        }
        for s in [include_str!("../../tests/screens/agy-working-winter.txt"), include_str!("../../tests/screens/agy-working-queued.txt")] {
            assert_eq!(agy(s), Some(Status::Working), "{s}");
        }
    }

    #[test]
    fn screens_of_antigravity_1_6_7() {
        // Captured from the real program, connected to a local server that plays the model.
        for s in [
            include_str!("../../tests/screens/agy-1.6.7-permission.txt"),
            include_str!("../../tests/screens/agy-1.6.7-permission-amend.txt"),
            include_str!("../../tests/screens/agy-1.6.7-create-file.txt"),
            include_str!("../../tests/screens/agy-1.6.7-edit.txt"),
            include_str!("../../tests/screens/agy-1.6.7-file-access.txt"),
            include_str!("../../tests/screens/agy-1.6.7-question.txt"),
            include_str!("../../tests/screens/agy-1.6.7-question-multi.txt"),
            include_str!("../../tests/screens/agy-1.6.7-question-write-in.txt"),
            include_str!("../../tests/screens/agy-1.6.7-subagent-permission.txt"),
            include_str!("../../tests/screens/agy-1.6.7-trust.txt"),
        ] {
            assert_eq!(agy(s), Some(Status::Blocked), "{s}");
        }
        for s in [include_str!("../../tests/screens/agy-1.6.7-working.txt"), include_str!("../../tests/screens/agy-1.6.7-working-queued.txt")] {
            assert_eq!(agy(s), Some(Status::Working), "{s}");
        }
        for s in [include_str!("../../tests/screens/agy-1.6.7-idle.txt"), include_str!("../../tests/screens/agy-1.6.7-done.txt")] {
            assert_eq!(agy(s), Some(Status::Idle), "{s}");
        }
    }

    #[test]
    fn antigravity_goes_by_the_input_box() {
        let idle = format!("{AGY_TALK}{AGY_BOX}? for shortcuts          Gemini 4 Neon · high");
        assert_eq!(agy(&idle), Some(Status::Idle));
        assert_eq!(agy(&format!("{AGY_TALK}{AGY_BOX}")), Some(Status::Idle), "whatever the footer says");
        assert_eq!(agy(&format!("{AGY_TALK}{AGY_BOX}esc to cancel            Gemini 4 Neon · high")), Some(Status::Working));
        assert_eq!(agy(&format!("{AGY_TALK}⣾ Thinking...\n{AGY_BOX}? for shortcuts")), Some(Status::Working));
        let menu = "> 1. /compact  Summarize\n  2. /config  Settings\n\n  ↑/↓ Navigate · enter Select · tab Complete\n";
        assert_eq!(agy(&format!("{AGY_TALK}{AGY_BOX}{menu}? for shortcuts")), Some(Status::Idle), "a menu of commands");
        let question = "Which database?\n\n> 1. PostgreSQL\n  2. SQLite\n\n  ↑/↓ navigate · enter select · esc skip\nesc to cancel";
        assert_eq!(agy(&format!("{AGY_TALK}{question}")), Some(Status::Blocked));
        let bare = "Run this command?\n  1. Yes, run command\n> 2. No, cancel\n";
        assert_eq!(agy(&format!("{AGY_TALK}{bare}")), Some(Status::Blocked), "whatever the line of keys says");
        // An answer that quotes a dialog, and a draft that looks like one.
        let quoted = include_str!("../../tests/screens/agy-permission.txt");
        assert_eq!(agy(&format!("{AGY_TALK}{quoted}{AGY_BOX}? for shortcuts")), Some(Status::Idle));
        let draft = AGY_BOX.replace(">\n", "> Tell me\n  which one?\n  1. this\n  2. that\n");
        assert_eq!(agy(&format!("{AGY_TALK}{draft}? for shortcuts")), Some(Status::Idle));
        // Neither an input box nor a dialog we know: no verdict.
        assert_eq!(agy("Loading"), None);
        assert_eq!(agy(AGY_TALK), None);
        assert_eq!(agy(""), None);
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
