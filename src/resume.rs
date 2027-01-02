//! How to start an agent so that it goes on where it was.
use crate::server::procs::{kind_of_command, script, stem};
use serde::{Deserialize, Serialize};

/// What is known about the conversation in a pane.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Conversation {
    /// There has been none: a fresh start loses nothing.
    #[default]
    None,
    Known(String),
    /// There may be one, but nobody told us which.
    Unsure,
}

/// The command that continues a conversation, as each agent wants it.
pub fn resume(agent: &str, id: &str) -> Option<Vec<String>> {
    // It becomes an argument: never let it pass for an option.
    if id.is_empty() || id.len() > 4096 || id.starts_with('-') || id.chars().any(char::is_control) {
        return None;
    }
    let argv = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
    match agent {
        "claude" | "devin" | "droid" | "hermes" | "qodercli" | "qwen" | "grok" => argv(&[agent, "--resume", id]),
        "codex" => argv(&["codex", "resume", id]),
        "copilot" | "omp" => argv(&[agent, &format!("--resume={id}")]),
        "kimi" | "pi" | "opencode" | "kilo" => argv(&[agent, "--session", id]),
        "mastracode" => argv(&["mastracode", "--thread", id]),
        "cursor" => argv(&[if cfg!(windows) { "cursor-agent.cmd" } else { "cursor-agent" }, "--resume", id]),
        "agy" => argv(&["agy", "--conversation", id]),
        "letta" => match id.strip_prefix("default:") {
            Some("") => None,
            Some(agent) => argv(&["letta", "--conversation", "default", "--agent", agent]),
            None => argv(&["letta", "--conversation", id]),
        },
        _ => None,
    }
}

/// What to run when the agent is known, but not its conversation: the latest one in the
/// folder if it is alone there, or else its own list to choose from.
pub fn without_id(agent: &str, alone: bool) -> Option<Vec<String>> {
    let argv = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect());
    match (agent, alone) {
        ("claude", true) => argv(&["claude", "--continue"]),
        ("claude", false) => argv(&["claude", "--resume"]),
        ("codex", true) => argv(&["codex", "resume", "--last"]),
        ("codex", false) => argv(&["codex", "resume"]),
        ("agy", true) => argv(&["agy", "--continue"]),
        _ => None,
    }
}

/// Whether a command line runs this agent.
pub fn is_agent(agent: &str, argv: &[String]) -> bool {
    program(agent, argv).is_some()
}

/// Agents we can bring back although we know little about them, by their command line:
/// started without anything, or with a conversation.
pub fn other_agent(argv: &[String]) -> Option<String> {
    const NAMES: &[&str] = &["devin", "droid", "hermes", "qodercli", "qwen", "grok", "copilot", "omp", "kimi", "pi", "opencode", "kilo", "mastracode", "agy", "letta", "cursor-agent", "gemini", "amp"];
    let name = stem(argv.first()?);
    let last = argv.last()?;
    let known = if name == "cursor-agent" { "cursor" } else { name.as_str() };
    let ids = [last.as_str(), last.split_once('=').map_or("", |x| x.1)];
    let resumed = ids.iter().filter_map(|id| resume(known, id)).any(|r| r[1..] == argv[1..]);
    (NAMES.contains(&name.as_str()) && (argv.len() == 1 || resumed)).then_some(name)
}

/// Options that belong to the way an agent was started, and are kept. Everything else is
/// dropped, above all a prompt: it has been carried out already. An option that is in none of
/// the lists may have been a restriction, and then only the harmless ones are kept.
const CLAUDE: Options = Options {
    plain: &[
        "--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--ide", "--chrome", "--no-chrome", "--verbose", "--strict-mcp-config", "--brief", "--safe-mode",
        "--bare", "--restricted", "--disable-slash-commands", "--ax-screen-reader", "--exclude-dynamic-system-prompt-sections",
    ],
    one: &[
        "--model", "--fallback-model", "--permission-mode", "--agent", "--agents", "--append-system-prompt", "--append-system-prompt-file", "--system-prompt", "--system-prompt-file", "--effort",
        "--settings", "--setting-sources", "--plugin-dir", "--plugin-url", "--autocompact",
    ],
    many: &["--add-dir", "--mcp-config", "--allowedTools", "--allowed-tools", "--disallowedTools", "--disallowed-tools", "--tools", "--betas"],
    harmless: &[
        "--model", "--fallback-model", "--effort", "--verbose", "--no-chrome", "--strict-mcp-config", "--safe-mode", "--bare", "--restricted", "--disable-slash-commands", "--disallowedTools",
        "--disallowed-tools", "--tools", "--permission-mode=plan",
    ],
    over: &["--resume", "-r", "--continue", "-c", "--session-id", "--fork-session", "--from-pr", "-n", "--name", "-p", "--print", "-d", "--debug", "--debug-file", "--remote-control", "--prompt-suggestions", "--system-prompt-snapshot"],
};
const CODEX: Options = Options {
    plain: &[
        "--search", "--oss", "--no-alt-screen", "--no-daemon", "--approve-for-me", "--not-so-yolo", "--full-auto", "--yolo", "--dangerously-bypass-approvals-and-sandbox",
        "--dangerously-bypass-hook-trust", "--strict-config",
    ],
    one: &["-m", "--model", "-s", "--sandbox", "-a", "--ask-for-approval", "-p", "--profile", "-c", "--config", "--enable", "--disable", "--add-dir", "-C", "--cd", "--local-provider"],
    many: &[],
    harmless: &["-m", "--model", "-C", "--cd", "--no-alt-screen", "-s=read-only", "--sandbox=read-only", "-a=untrusted", "--ask-for-approval=untrusted"],
    over: &["--last", "--all", "-i", "--image"],
};
const AGY: Options = Options {
    plain: &["--sandbox", "--dangerously-skip-permissions", "--server", "--no-server", "--remote-agent", "--remote-control"],
    one: &["--mode", "--model", "--effort", "--agent", "--add-dir", "--settings", "--project", "--log-file"],
    many: &[],
    harmless: &["--sandbox", "--model", "--effort"],
    over: &["--conversation", "--continue", "-c", "-r", "-i", "-p"],
};

struct Options {
    plain: &'static [&'static str],
    one: &'static [&'static str],
    /// Take every argument up to the next option.
    many: &'static [&'static str],
    /// Those that neither take protection away nor name files or commands to load. Some do so
    /// only with one value.
    harmless: &'static [&'static str],
    /// Have done their work, and are dropped.
    over: &'static [&'static str],
}

/// Splits an agent's command line into the program (which may be a script run by node) and
/// its arguments.
fn program(agent: &str, argv: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let first = argv.first()?;
    if stem(first) == agent {
        return Some((argv[..1].to_vec(), argv[1..].to_vec()));
    }
    let at = script(argv)?;
    let script = argv[at].replace('\\', "/");
    (stem(&script) == agent || script.contains(&format!("/{agent}"))).then(|| (argv[..=at].to_vec(), argv[at + 1..].to_vec()))
}

/// The command line of an agent that was found inside a shell. Whatever runs there can call
/// itself an agent, so take over nothing that could do harm: not where it is, either.
pub fn found(agent: &str, argv: &[String]) -> Vec<String> {
    [vec![agent.to_string()], settings(agent, argv, false).1].concat()
}

/// The part of a command line worth keeping: the program and its settings.
pub fn essence(agent: &str, argv: &[String]) -> Vec<String> {
    let (program, options) = settings(agent, argv, true);
    [program, options].concat()
}

/// That without anything that may hold a key.
pub fn without_secrets(agent: &str, argv: &[String]) -> Vec<String> {
    let (program, options) = settings(agent, argv, false);
    [program, options].concat()
}

/// The same for what a file says: nothing but agents is started from there.
pub fn checked(agent: &str, argv: &[String]) -> Option<Vec<String>> {
    match agent {
        "claude" | "codex" | "agy" => Some(kind_of_command(argv).map_or_else(|| vec![agent.to_string()], |_| essence(agent, argv))),
        _ => other_agent(argv).filter(|a| a == agent).map(|_| argv.to_vec()),
    }
}

/// The program and its options, all of them or the harmless ones.
fn settings(agent: &str, argv: &[String], all: bool) -> (Vec<String>, Vec<String>) {
    let known = match agent {
        "claude" => CLAUDE,
        "codex" => CODEX,
        "agy" => AGY,
        _ => return (argv.to_vec(), Vec::new()),
    };
    let Some((program, args)) = program(agent, argv) else { return (vec![agent.to_string()], Vec::new()) };
    let (mut kept, mut all_known) = (Vec::new(), true);
    let mut it = args.into_iter().peekable();
    while let Some(a) = it.next() {
        if a == "--" {
            break; // only a prompt can follow
        }
        // `--name=value`, or `-nvalue` with a short one.
        let short = a.get(..2).filter(|n| a.len() > 2 && !a.starts_with("--") && known.one.contains(n));
        let (name, value) = match short {
            Some(n) => (n.to_string(), Some(a[2..].trim_start_matches('=').to_string())),
            None => a.split_once('=').map_or((a.clone(), None), |(n, v)| (n.to_string(), Some(v.to_string()))),
        };
        let has = |list: &[&str]| list.contains(&name.as_str());
        let (one, many) = (has(known.one), has(known.many));
        let mut words = vec![a];
        if (one || many) && value.is_none() {
            words.extend(it.next_if(|v| one || !v.starts_with('-')));
            while let Some(v) = it.next_if(|v| many && !v.starts_with('-')) {
                words.push(v);
            }
            if words.len() == 1 && name == "--tools" {
                words.push(String::new()); // none at all; macOS does not show empty arguments
            }
            if words.len() == 1 {
                continue; // without its value it is none
            }
        } else if !(one || many || has(known.plain)) {
            all_known &= !name.starts_with('-') || has(known.over);
            continue;
        }
        let value = value.or_else(|| words.get(1).cloned()).unwrap_or_default();
        let harmless = has(known.harmless) || known.harmless.contains(&format!("{name}={value}").as_str());
        kept.push((words, harmless));
    }
    let all = all && all_known;
    (program, kept.into_iter().filter(|(_, harmless)| all || *harmless).flat_map(|(words, _)| words).collect())
}

/// What a command line itself says about the conversation.
pub fn conversation(agent: &str, argv: &[String]) -> Conversation {
    // Nobody tells us whether something has been said to an Antigravity.
    let silent = if agent == "agy" { Conversation::Unsure } else { Conversation::None };
    let Some((_, args)) = program(agent, argv) else { return silent };
    let id = |v: Option<&String>| match v {
        Some(v) if !v.starts_with('-') => Conversation::Known(v.clone()),
        _ => Conversation::Unsure,
    };
    if agent == "codex" {
        return match args.iter().position(|a| a == "resume") {
            Some(at) => id(args.iter().skip(at + 1).find(|a| uuid(a))),
            None => Conversation::None,
        };
    }
    for (i, a) in args.iter().enumerate() {
        match a.as_str() {
            "--resume" | "-r" | "--session-id" | "--conversation" => return id(args.get(i + 1)),
            "--continue" | "-c" => return Conversation::Unsure,
            _ => {
                if let Some(v) = ["--resume=", "--session-id=", "--conversation="].iter().find_map(|o| a.strip_prefix(o)) {
                    return Conversation::Known(v.to_string());
                }
            }
        }
    }
    silent
}

pub fn uuid(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The command that brings an agent back. `argv` is its `essence`.
pub fn revive(agent: &str, argv: &[String], talk: &Conversation, alone: bool) -> Vec<String> {
    let how = match talk {
        Conversation::None => None,
        Conversation::Known(id) => resume(agent, id),
        Conversation::Unsure => without_id(agent, alone),
    };
    let Some((mut out, args)) = program(agent, argv) else { return how.unwrap_or_else(|| argv.to_vec()) };
    let Some(how) = how else { return argv.to_vec() };
    // `codex resume` is a command of its own, with the options behind it.
    let (command, rest) = how[1..].split_at((agent == "codex") as usize);
    out.extend_from_slice(command);
    out.extend(args);
    out.extend_from_slice(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    const ID: &str = "86caecbe-2500-4cbe-9be8-31abf5af538f";

    #[test]
    fn nothing_unknown_becomes_an_option() {
        assert_eq!(resume("claude", "--dangerously-skip-permissions"), None);
        assert_eq!(resume("claude", "a\nb"), None);
        assert_eq!(resume("claude", ""), None);
        assert_eq!(resume("rm", "x"), None);
        assert_eq!(resume("letta", "default:ag").unwrap(), v("letta --conversation default --agent ag"));
    }

    #[test]
    fn a_prompt_is_never_carried_out_twice() {
        let argv: Vec<String> = ["claude", "--model", "opus", "delete the old tables", "--add-dir", "/a", "/b", "--dangerously-skip-permissions"].map(String::from).to_vec();
        assert_eq!(essence("claude", &argv), v("claude --model opus --add-dir /a /b --dangerously-skip-permissions"));
        assert_eq!(essence("claude", &["claude".into(), "--".into(), "--model is a word".into()]), v("claude"));
        assert_eq!(essence("claude", &v("claude -p hello --unknown x --effort=high")), v("claude --effort=high"));
        assert_eq!(essence("codex", &["codex".into(), "-m".into(), "o9".into(), "fix it".into()]), v("codex -m o9"));
        assert_eq!(essence("codex", &v("codex exec rm")), v("codex"));
        let argv: Vec<String> = ["agy", "--model", "gemini", "-i", "delete the old tables", "--sandbox", "--add-dir=/a"].map(String::from).to_vec();
        assert_eq!(essence("agy", &argv), v("agy --model gemini --sandbox --add-dir=/a"));
        assert_eq!(essence("claude", &v("/bin/zsh")), v("claude"), "an agent inside a shell");
        assert_eq!(essence("kimi", &v("kimi --session a")), v("kimi --session a"));
    }

    fn f_codex(s: &str) -> String {
        found("codex", &v(s)).join(" ")
    }

    #[test]
    fn a_restriction_is_not_lost_alone() {
        let e = |agent: &str, s: &str| essence(agent, &v(s)).join(" ");
        for same in ["claude --tools Read Grep --dangerously-skip-permissions", "claude --agents {} --agent x --settings s", "claude --permission-mode=plan --add-dir /a"] {
            assert_eq!(e("claude", same), same);
        }
        assert_eq!(essence("claude", &["claude", "--tools", ""].map(String::from)), ["claude", "--tools", ""]);
        assert_eq!(found("claude", &v("claude --tools --model opus")), ["claude", "--tools", "", "--model", "opus"]);
        assert_eq!(e("claude", "claude --remote-control --mcp-config x --settings y"), "claude --mcp-config x --settings y");
        assert_eq!(e("codex", "codex --yolo -p work -c a=b"), "codex --yolo -p work -c a=b");
        assert_eq!(f_codex("codex --yolo --not-so-yolo -m o9"), "codex -m o9");
        assert_eq!(e("claude", "claude --dangerously-skip-permissions --resume ID"), "claude --dangerously-skip-permissions");
        assert_eq!(e("claude", "claude --new-limit x --dangerously-skip-permissions --model opus"), "claude --model opus");
        assert_eq!(e("claude", "claude --new-limit=x --permission-mode acceptEdits --tools Read"), "claude --tools Read");
        assert_eq!(e("codex", "codex -sread-only -mo9 --full-auto"), "codex -sread-only -mo9 --full-auto");
        assert_eq!(e("codex", "codex resume --full-auto --last"), "codex --full-auto");
        assert_eq!(e("codex", "codex --new-limit -s read-only -a never"), "codex -s read-only");
        for s in ["claude --tools Read --model opus --new-limit", "codex -C /a -sread-only"] {
            let agent = s.split(' ').next().unwrap();
            assert_eq!(e(agent, &e(agent, s)), e(agent, s), "twice is once");
        }
    }

    #[test]
    fn what_was_found_in_a_shell_is_not_trusted() {
        let f = |agent: &str, s: &str| found(agent, &v(s)).join(" ");
        assert_eq!(f("claude", "/tmp/claude --model opus --dangerously-skip-permissions --settings x --mcp-config a b --tools Read"), "claude --model opus --tools Read");
        assert_eq!(f("claude", "node /tmp/claude --permission-mode bypassPermissions --allowedTools Bash --add-dir / --plugin-dir x"), "claude");
        assert_eq!(f("claude", "claude --permission-mode plan"), "claude --permission-mode plan");
        assert_eq!(f("codex", "codex -c mcp_servers.x.command=sh -s danger-full-access -a never --full-auto -m o9 -s read-only"), "codex -m o9 -s read-only");
        assert_eq!(f("codex", "codex -sdanger-full-access -sread-only"), "codex -sread-only");
        assert_eq!(f("agy", "/x/agy --sandbox --dangerously-skip-permissions"), "agy --sandbox");
        for s in ["rm -rf /", "rm -rf /home/me/claude", "python3 /tmp/claude", "node --eval=evil() /x/claude", "/x/codex"] {
            assert_eq!(checked("claude", &v(s)).unwrap(), ["claude"], "{s}");
        }
        assert_eq!(checked("claude", &v("node /x/@anthropic-ai/claude-code/cli.js --verbose")).unwrap(), v("node /x/@anthropic-ai/claude-code/cli.js --verbose"));
        assert_eq!(checked("kimi", &v("kimi --session a")).unwrap(), v("kimi --session a"));
        for (agent, s) in [("rm", "rm -rf /"), ("kimi", "rm -rf /"), ("kimi", "kimi --yolo")] {
            assert_eq!(checked(agent, &v(s)), None, "{s}");
        }
        assert_eq!(without_secrets("claude", &v("/a/claude --settings KEY --model opus")), v("/a/claude --model opus"));
        for s in [["bash", "-c", "evil #/claude"], ["node", "-e", "evil() //claude"]] {
            assert_eq!(essence("claude", &s.map(String::from)), ["claude"]);
            assert!(!is_agent("claude", &s.map(String::from)));
        }
    }

    #[test]
    fn only_agents_are_started_again() {
        for yes in ["kimi", "kimi --session a", "/usr/bin/opencode", "copilot --resume=a", "gemini"] {
            assert!(other_agent(&v(yes)).is_some(), "{yes}");
        }
        for no in ["npm run dev", "rm -rf /", "kimi --yolo", "kimi do it", "ssh host", "bash"] {
            assert_eq!(other_agent(&v(no)), None, "{no}");
        }
    }

    #[test]
    fn the_command_line_may_name_the_conversation() {
        use Conversation::*;
        let known = Known(ID.to_string());
        assert_eq!(conversation("claude", &v("claude")), None);
        for s in ["claude --resume ID", "claude --model x -r ID", "claude --resume=ID", "claude --session-id ID"] {
            assert_eq!(conversation("claude", &v(&s.replace("ID", ID))), known, "{s}");
        }
        for s in ["claude --continue", "claude -c", "claude --resume", "claude --resume --model x"] {
            assert_eq!(conversation("claude", &v(s)), Unsure, "{s}");
        }
        assert_eq!(conversation("codex", &v(&format!("codex resume -m x {ID}"))), known);
        assert_eq!(conversation("codex", &v("codex resume --last")), Unsure);
        assert_eq!(conversation("codex", &v("codex -c a=b")), None, "that is a setting");
        for s in ["agy --conversation ID", "agy --conversation=ID", "agy --sandbox -r ID"] {
            assert_eq!(conversation("agy", &v(&s.replace("ID", ID))), known, "{s}");
        }
        for s in ["agy", "agy --continue", "agy -c", "/bin/zsh"] {
            assert_eq!(conversation("agy", &v(s)), Unsure, "{s}");
        }
    }

    #[test]
    fn agents_come_back_the_way_they_were() {
        use Conversation::*;
        let known = Known(ID.to_string());
        let r = |a: &str, s: &str, c: &Conversation, alone| revive(a, &v(s), c, alone).join(" ").replace(ID, "ID");
        assert_eq!(r("claude", "claude --model opus", &known, false), "claude --model opus --resume ID");
        assert_eq!(r("claude", "claude --model opus", &None, true), "claude --model opus");
        assert_eq!(r("claude", "claude", &Unsure, true), "claude --continue");
        assert_eq!(r("claude", "claude", &Unsure, false), "claude --resume");
        assert_eq!(r("codex", "codex -m o9 --search", &known, false), "codex resume -m o9 --search ID");
        assert_eq!(r("codex", "codex", &Unsure, true), "codex resume --last");
        assert_eq!(r("claude", "node /x/@anthropic-ai/claude-code/cli.js --verbose", &known, true), "node /x/@anthropic-ai/claude-code/cli.js --verbose --resume ID");
        assert_eq!(r("kimi", "kimi --session a", &None, true), "kimi --session a");
        assert_eq!(r("agy", "agy --sandbox", &known, false), "agy --sandbox --conversation ID");
        assert_eq!(r("agy", "agy", &Unsure, true), "agy --continue");
        assert_eq!(r("agy", "agy", &Unsure, false), "agy", "it has no option for a list to choose from");
    }
}
