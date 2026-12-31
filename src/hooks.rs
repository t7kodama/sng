//! Claude Code hooks: how we ask for them and what they tell us.
//!
//! Claude sessions started here get one extra settings file through `--settings`. It only
//! applies to that session; the user's own settings are never touched. Each hook runs
//! `sng hook`, which forwards the event to the server and never influences Claude.
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The part of a hook call the server acts on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HookEvent {
    Prompt,
    ToolStart { name: String, detail: String },
    ToolEnd { ok: bool },
    /// `again`: a reminder, which says less than the request itself did.
    NeedsHuman { what: String, again: bool },
    SubagentStart { id: String, kind: String },
    SubagentStop { id: String },
    /// The turn is over; `said` is the gist of the answer.
    Stop { said: String },
    SessionEnd,
}

const EVENTS: &[&str] = &[
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "Notification",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "SessionEnd",
];

/// Arguments that make `claude` something other than an interactive session.
const SUBCOMMANDS: &[&str] = &["mcp", "update", "upgrade", "install", "doctor", "plugin", "plugins", "auth", "setup-token", "agents", "config"];

/// The settings file that makes Claude Code report to `exe hook`.
pub fn settings_json(exe: &Path) -> String {
    let exe = exe.to_string_lossy();
    let hook = if cfg!(windows) {
        // Exec form: no shell, so no question of which shell and how it quotes.
        serde_json::json!({ "type": "command", "command": exe, "args": ["hook"], "async": true })
    } else {
        serde_json::json!({ "type": "command", "command": format!("'{}' hook", exe.replace('\'', "'\\''")), "async": true })
    };
    let hooks: serde_json::Map<String, serde_json::Value> = EVENTS.iter().map(|e| (e.to_string(), serde_json::json!([{ "hooks": [hook] }]))).collect();
    serde_json::json!({ "hooks": hooks }).to_string()
}

/// Adds `--settings` to a Claude command line, unless the user passes their own.
pub fn inject(argv: &[String], settings: &Path) -> Vec<String> {
    let rest = argv.get(1..).unwrap_or_default();
    let own = rest.iter().any(|a| a == "--settings" || a.starts_with("--settings="));
    let subcommand = rest.first().is_some_and(|a| SUBCOMMANDS.contains(&a.as_str()));
    // Started as `node …/cli.js`, the option would go to node.
    let direct = argv.first().is_some_and(|a| crate::server::procs::stem(a) == "claude");
    if !direct || own || subcommand {
        return argv.to_vec();
    }
    let mut out = vec![argv[0].clone(), "--settings".into(), settings.to_string_lossy().into_owned()];
    out.extend_from_slice(rest);
    out
}

/// Reads the JSON a hook receives on stdin. `None` for events we have no use for.
pub fn parse(payload: &str) -> Option<HookEvent> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    Some(match v["hook_event_name"].as_str()? {
        "UserPromptSubmit" => HookEvent::Prompt,
        // This tool is nothing but a question.
        "PreToolUse" if v["tool_name"] == "AskUserQuestion" => HookEvent::NeedsHuman { what: request(&v), again: false },
        "PreToolUse" => HookEvent::ToolStart { name: tool_name(&text("tool_name")), detail: tool_detail(&v["tool_input"]) },
        "PostToolUse" => HookEvent::ToolEnd { ok: true },
        "PostToolUseFailure" => HookEvent::ToolEnd { ok: false },
        "PermissionRequest" => HookEvent::NeedsHuman { what: request(&v), again: false },
        "Notification" => match v["notification_type"].as_str()? {
            "permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input" => HookEvent::NeedsHuman { what: gist(&text("message")), again: true },
            _ => return None,
        },
        "SubagentStart" => HookEvent::SubagentStart { id: text("agent_id"), kind: text("agent_type") },
        "SubagentStop" => HookEvent::SubagentStop { id: text("agent_id") },
        "Stop" => HookEvent::Stop { said: gist(&text("last_assistant_message")) },
        "SessionEnd" => HookEvent::SessionEnd,
        _ => return None,
    })
}

/// Which conversation a hook speaks of: `Some(None)` if it has just been thrown away.
/// Only events that come after something has been said count; before that there is nothing
/// to go back to.
pub fn conversation(payload: &str) -> Option<Option<String>> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    match v["hook_event_name"].as_str()? {
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PermissionRequest" | "Stop" => Some(Some(v["session_id"].as_str()?.to_string())),
        "SessionEnd" if v["reason"] == "clear" => Some(None),
        _ => None,
    }
}

/// What a tool call asks of the human.
fn request(v: &serde_json::Value) -> String {
    let input = &v["tool_input"];
    if let Some(q) = input["questions"][0]["question"].as_str() {
        return gist(q);
    }
    if let Some(plan) = input["plan"].as_str() {
        let title = plan.lines().map(gist).find(|l| !l.is_empty()).unwrap_or_default();
        return format!("Plan: {title}");
    }
    let (name, detail) = (tool_name(v["tool_name"].as_str().unwrap_or_default()), tool_detail(input));
    if detail.is_empty() {
        name
    } else {
        format!("{name}: {detail}")
    }
}

/// One line that tells a busy human what an answer is about: the question it ends with,
/// or else how it begins.
pub fn gist(message: &str) -> String {
    let mut code = false;
    let lines: Vec<String> = message
        .lines()
        .filter(|l| {
            let fence = l.trim_start().starts_with("```");
            code ^= fence;
            !fence && !code
        })
        .map(|l| {
            let l = l.trim().trim_start_matches(['#', '-', '*', '>', ' ']);
            l.replace("**", "").replace('`', "").chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    let all: Vec<&str> = lines.iter().flat_map(|l| sentences(l)).collect();
    let question = all.iter().rev().take(4).find(|s| s.ends_with(['?', '？']));
    let text = match (question, all.first()) {
        (Some(q), Some(first)) if q != first => format!("{q} — {first}"),
        (Some(q), _) => q.to_string(),
        _ => all.join(" "),
    };
    text.chars().take(160).collect()
}

/// Splits after `。！？`, and after `. ! ?` where a space follows.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let ends = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|n| n.1 == ' '),
            _ => false,
        };
        if ends {
            out.push(line[from..i + c.len_utf8()].trim());
            from = i + c.len_utf8();
        }
    }
    out.push(line[from..].trim());
    out.retain(|s| !s.is_empty());
    out
}

fn tool_name(raw: &str) -> String {
    match raw.strip_prefix("mcp__") {
        Some(rest) => rest.replacen("__", ":", 1),
        None => raw.to_string(),
    }
}

/// The one argument that tells a human what the call is about.
fn tool_detail(input: &serde_json::Value) -> String {
    for key in ["file_path", "notebook_path"] {
        if let Some(p) = input[key].as_str() {
            return p.rsplit(['/', '\\']).next().unwrap_or(p).to_string();
        }
    }
    let text = ["command", "pattern", "query", "url", "description", "skill", "prompt"].iter().find_map(|k| input[*k].as_str()).unwrap_or_default();
    text.lines().next().unwrap_or_default().chars().take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        s.split(' ').map(|x| x.to_string()).collect()
    }

    #[test]
    fn claude_args_get_settings_once() {
        let f = Path::new("/run/hooks.json");
        assert_eq!(inject(&argv("claude"), f), argv("claude --settings /run/hooks.json"));
        assert_eq!(inject(&argv("claude --resume x"), f), argv("claude --settings /run/hooks.json --resume x"));
        for untouched in ["claude --settings mine.json", "claude --settings=mine.json", "claude mcp list", "claude update", "node /x/@anthropic-ai/claude-code/cli.js"] {
            assert_eq!(inject(&argv(untouched), f), argv(untouched));
        }
    }

    #[test]
    fn settings_call_back_to_us_without_blocking() {
        let v: serde_json::Value = serde_json::from_str(&settings_json(Path::new("/opt/my tools/sng"))).unwrap();
        for event in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "PermissionRequest", "Notification", "SubagentStart", "SubagentStop", "Stop", "SessionEnd"] {
            let h = &v["hooks"][event][0]["hooks"][0];
            assert_eq!(h["type"], "command", "{event}");
            assert_eq!(h["async"], true);
            assert!(h["command"].as_str().unwrap().contains("/opt/my tools/sng"));
        }
    }

    #[test]
    fn payloads_are_understood() {
        let p = |s: &str| parse(s);
        assert_eq!(p(r#"{"hook_event_name":"UserPromptSubmit","prompt":"hi"}"#), Some(HookEvent::Prompt));
        assert_eq!(
            p(r#"{"hook_event_name":"PreToolUse","tool_name":"Edit","tool_input":{"file_path":"/a/b/auth.rs","old_string":"x"}}"#),
            Some(HookEvent::ToolStart { name: "Edit".into(), detail: "auth.rs".into() })
        );
        assert_eq!(
            p(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"npm test\n--watch","description":"d"}}"#),
            Some(HookEvent::ToolStart { name: "Bash".into(), detail: "npm test".into() })
        );
        assert_eq!(p(r#"{"hook_event_name":"PostToolUseFailure","tool_name":"Bash"}"#), Some(HookEvent::ToolEnd { ok: false }));
        assert_eq!(
            p(r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"terraform apply"}}"#),
            Some(HookEvent::NeedsHuman { what: "Bash: terraform apply".into(), again: false })
        );
        assert_eq!(
            p(r#"{"hook_event_name":"PermissionRequest","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database?","header":"DB"},{"question":"And the port?"}]}}"#),
            Some(HookEvent::NeedsHuman { what: "Which database?".into(), again: false })
        );
        assert_eq!(
            p(r###"{"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Which database?"}]}}"###),
            Some(HookEvent::NeedsHuman { what: "Which database?".into(), again: false })
        );
        assert_eq!(
            p(r###"{"hook_event_name":"PermissionRequest","tool_name":"ExitPlanMode","tool_input":{"plan":"# Move the cache\n\nFirst we…"}}"###),
            Some(HookEvent::NeedsHuman { what: "Plan: Move the cache".into(), again: false })
        );
        assert_eq!(
            p(r#"{"hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission"}"#),
            Some(HookEvent::NeedsHuman { what: "Claude needs your permission".into(), again: true })
        );
        assert_eq!(
            p(r###"{"hook_event_name":"Stop","last_assistant_message":"## Done\n\nAll **42** tests pass."}"###),
            Some(HookEvent::Stop { said: "Done All 42 tests pass.".into() })
        );
        assert_eq!(p(r#"{"hook_event_name":"Stop"}"#), Some(HookEvent::Stop { said: String::new() }));
        assert_eq!(p(r#"{"hook_event_name":"Notification","notification_type":"idle_prompt"}"#), None);
        assert_eq!(
            p(r#"{"hook_event_name":"SubagentStart","agent_id":"a1","agent_type":"Explore"}"#),
            Some(HookEvent::SubagentStart { id: "a1".into(), kind: "Explore".into() })
        );
        assert_eq!(p(r#"{"hook_event_name":"SomethingNew"}"#), None);
        assert_eq!(p("not json"), None);
    }

    #[test]
    fn the_gist_is_the_question_or_else_the_first_line() {
        assert_eq!(gist("調査が終わりました。\n\n原因は `cache.rs` です。\n\n修正してよいですか？\n"), "修正してよいですか？ — 調査が終わりました。");
        assert_eq!(gist("README を更新しました。英語版も作りますか？"), "英語版も作りますか？ — README を更新しました。");
        assert_eq!(gist("\n\n- **修正**を入れ、`npm test` が通りました。\n- 次は README です。"), "修正を入れ、npm test が通りました。 次は README です。");
        assert_eq!(gist("Is it A?\nI checked cache.rs. It is B.\nShall I go on?"), "Shall I go on? — Is it A?");
        assert_eq!(gist("Really?"), "Really?");
        assert_eq!(gist("```rust\nlet x = y?;\n```\nFixed the parser."), "Fixed the parser.", "code is not a question");
        assert_eq!(gist(""), "");
        assert!(gist(&"長い".repeat(500)).chars().count() <= 160);
        assert!(!gist("a\u{1b}[31mb").contains('\u{1b}'));
    }

    #[test]
    fn hooks_name_the_conversation() {
        let c = |s: &str| conversation(s);
        assert_eq!(c(r#"{"hook_event_name":"UserPromptSubmit","session_id":"a"}"#), Some(Some("a".into())));
        assert_eq!(c(r#"{"hook_event_name":"SessionStart","session_id":"a"}"#), None, "nothing has been said yet");
        assert_eq!(c(r#"{"hook_event_name":"SessionEnd","session_id":"a","reason":"clear"}"#), Some(None));
        assert_eq!(c(r#"{"hook_event_name":"SessionEnd","session_id":"a","reason":"other"}"#), None);
        assert_eq!(c("x"), None);
    }

    #[test]
    fn mcp_tool_names_are_readable() {
        let e = parse(r#"{"hook_event_name":"PreToolUse","tool_name":"mcp__github__create_issue","tool_input":{}}"#);
        assert_eq!(e, Some(HookEvent::ToolStart { name: "github:create_issue".into(), detail: String::new() }));
    }
}
