//! Plays a coding agent, for filming and for tests by eye: looks like one on screen and
//! reports through `sng hook` like one. It does no work whatsoever.
//!
//! actor [any arguments]   with ACT=claude|codex, SEED=n, MOOD=busy|blocked|done|calm|crew
//!
//! Speaks English where `sng` would, and otherwise a mixture, as agents of Japanese users do.
//! With KEYS=FILE it appends every key it receives to FILE, one line `SEED|key` each: what
//! has reached whom can then be checked instead of guessed.
use sng::config::Lang;
use sng::gfx::rng::Rng;
use sng::lang::{self, tr};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const FILES: &[&str] = &["src/auth/session.rs", "src/api/routes.ts", "lib/cache.py", "web/components/Login.tsx", "db/migrations/0042_tokens.sql", "src/queue/worker.go", "tests/test_payments.py", "infra/main.tf"];
const VERBS: &[&str] = &["Pondering", "Synthesizing", "Orchestrating", "Untangling", "Computing", "Distilling", "Weaving", "Reticulating"];
const THOUGHTS: &[(&str, &str)] = &[
    ("Let me see what depends on the auth module.", "認証まわりの依存関係を洗い出しています。"),
    ("The token refresh races with logout; I'll take the lock first.", "The token refresh races with logout; I'll take the lock first."),
    ("Three tests fail. They assume a time zone.", "テストが 3 件失敗しています。原因はタイムゾーンの扱いです。"),
    ("Now I understand the flow. Splitting the handler in two.", "Now I understand the flow. Splitting the handler in two."),
    ("I'll fix the types first and then implement it.", "型定義を先に直してから実装に入ります。"),
    ("This query scans the whole table; an index on (user_id, created_at) fixes it.", "This query scans the whole table; an index on (user_id, created_at) fixes it."),
    ("Like the code around it, this returns errors to the caller.", "既存の実装に合わせて、エラーは呼び出し側へ返します。"),
];
const TOPICS: &[(&str, &str)] = &[
    ("Fix session refresh", "Fix session refresh"),
    ("Retry failed payments", "決済の再試行"),
    ("Search ranking", "Search ranking"),
    ("Clear type errors", "型エラーの解消"),
    ("Flaky teardown", "Flaky teardown"),
    ("Reword the emails", "通知メールの文面"),
    ("Speed up CI", "Speed up CI"),
    ("Tidy up permissions", "権限まわりの整理"),
    ("Dark mode", "Dark mode"),
    ("Thin out the logs", "ログの間引き"),
];
const REPORTS: &[(&str, &str)] = &[
    ("Fixed the login, and all 42 tests pass. Shall I commit?", "ログイン処理を直し、テスト 42 件が通りました。コミットしてよいですか？"),
    ("The cache expired too early. There are two ways to fix it. Which one?", "原因はキャッシュの期限切れでした。修正方針は 2 つあります。どちらにしますか？"),
    ("The migration is written. Shall I try it on a copy of production?", "マイグレーションを書きました。本番に近いデータで試しますか？"),
    ("The refactoring is done: 8 files, and nothing behaves differently.", "リファクタリングが終わりました。差分は 8 ファイル、挙動は変えていません。"),
    ("The flaky test was a race in teardown. Fixed, and it passed 50 runs. Merge?", "The flaky test was a race in teardown. Fixed, and it passed 50 runs. Merge?"),
    ("Updated the README. Do you want a changelog entry, too?", "README を更新しました。英語版も作りますか？"),
    ("No type errors are left. Next are the 12 lint warnings.", "型エラーをすべて解消しました。次は lint の警告 12 件に進みます。"),
];
const CODE: &[&str] = &[
    "    let token = session.refresh(&key).await?;",
    "    if expires_at < now + GRACE { return Err(Expired); }",
    "    const user = await db.users.findFirst({ where: { id } })",
    "    for chunk in stream.iter_chunks(size=8192):",
    "    CREATE INDEX idx_tokens_user ON tokens (user_id, created_at);",
    "    retry.WithBackoff(ctx, 5, time.Second)",
    "    assert response.status_code == 201",
    "    self.pending.lock().push_back(job);",
];

struct Actor {
    rng: Rng,
    lines: Vec<String>,
    shown: Vec<String>,
    size: (usize, usize),
    keys: Receiver<Vec<u8>>,
    codex: bool,
    seed: usize,
    start: Instant,
    tokens: u64,
}

fn main() {
    let _ = crossterm::terminal::enable_raw_mode();
    #[cfg(windows)]
    let _ = crossterm::ansi_support::supports_ansi(); // turns escape sequences on
    lang::set(Lang::Auto);
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let mut log = std::env::var_os("KEYS").and_then(|p| std::fs::OpenOptions::new().append(true).create(true).open(p).ok());
    let (tx, keys) = channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n) = std::io::stdin().read(&mut buf) {
            if let Some(f) = &mut log {
                // In one piece, because all of them write to the same file.
                let lines: String = String::from_utf8_lossy(&buf[..n]).chars().map(|c| format!("{seed}|{}\n", c.escape_debug())).collect();
                let _ = f.write_all(lines.as_bytes());
            }
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mood = std::env::var("MOOD").unwrap_or_default();
    let mut a = Actor { rng: Rng::new(seed), lines: Vec::new(), shown: Vec::new(), size: (80, 24), keys, codex: std::env::var("ACT").as_deref() == Ok("codex"), seed: seed as usize, start: Instant::now(), tokens: 800 };
    a.measure();
    a.say(&["", "\x1b[38;5;174m✻\x1b[0m \x1b[1mactor\x1b[0m — a simulated agent", ""]);
    hook(r#"{"hook_event_name":"UserPromptSubmit"}"#);
    match mood.as_str() {
        "calm" => a.idle(),
        "done" => {
            for _ in 0..3 {
                a.work();
            }
            a.idle()
        }
        "crew" => {
            // One of many who keep an operator busy: works, then asks or reports.
            std::thread::sleep(Duration::from_millis(a.rng.below(2500) as u64));
            loop {
                for _ in 0..2 + a.rng.below(9) {
                    a.work();
                }
                if a.rng.below(2) == 0 {
                    a.ask();
                } else {
                    a.report();
                }
            }
        }
        "blocked" => {
            for _ in 0..2 {
                a.work();
            }
            loop {
                a.ask();
                for _ in 0..6 {
                    a.work();
                }
            }
        }
        _ => loop {
            a.work();
        },
    }
}

fn hook(json: &str) {
    let Ok(bin) = std::env::var("SNG_BIN") else { return };
    if let Ok(mut c) = Command::new(bin).arg("hook").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        let _ = c.stdin.take().map(|mut s| s.write_all(json.as_bytes()));
        std::thread::spawn(move || c.wait());
    }
}

impl Actor {
    fn measure(&mut self) {
        if let Ok((w, h)) = crossterm::terminal::size() {
            let size = (w as usize, h as usize);
            if self.size != size {
                self.shown.clear();
                print!("\x1b[2J");
            }
            self.size = size;
        }
    }

    fn title(&self, busy: bool, i: usize) {
        let sign = if busy { ['⠂', '⠐', '⠈', '⠁'][i % 4] } else { '✳' };
        let (en, ja) = TOPICS[self.seed % TOPICS.len()];
        let topic = tr(en, ja);
        print!("\x1b]0;{sign} {topic}{}\x07", if self.codex { " | web" } else { "" });
    }

    fn say(&mut self, l: &[&str]) {
        self.lines.extend(l.iter().map(|s| s.to_string()));
        let extra = self.lines.len().saturating_sub(400);
        self.lines.drain(..extra);
    }

    fn draw(&mut self, status: Option<&str>) {
        let (w, h) = self.size;
        let rule = format!("\x1b[90m{}\x1b[0m", "─".repeat(w));
        let mut tail: Vec<String> = Vec::new();
        if let Some(s) = status {
            tail.extend([String::new(), s.to_string()]);
        }
        if self.codex {
            tail.extend([String::new(), "› Ask Codex to do anything".into(), String::new(), "\x1b[90m  gpt-5 high · 82% left · ~/web\x1b[0m".into()]);
        } else {
            tail.extend([String::new(), rule.clone(), "❯ ".into(), rule, "\x1b[90m  ⏵⏵ accept edits on (shift+tab to cycle)\x1b[0m".into()]);
        }
        let room = h.saturating_sub(tail.len());
        let from = self.lines.len().saturating_sub(room);
        let next: Vec<String> = self.lines[from..].iter().chain(tail.iter()).cloned().collect();
        let mut out = String::from("\x1b[?2026h");
        for (y, l) in next.iter().enumerate() {
            if self.shown.get(y) != Some(l) {
                out.push_str(&format!("\x1b[{};1H{l}\x1b[K", y + 1));
            }
        }
        out.push_str(&format!("\x1b[{};1H\x1b[J\x1b[{};3H\x1b[?2026l", next.len() + 1, next.len().saturating_sub(2).max(1)));
        self.shown = next;
        print!("{out}");
        let _ = std::io::stdout().flush();
    }

    /// Shows the busy line for a while; output keeps trickling in.
    fn busy(&mut self, ms: u64, mut lines: Vec<String>) {
        lines.reverse();
        let verb = self.rng.pick(VERBS);
        let end = Instant::now() + Duration::from_millis(ms);
        let n = lines.len().max(1) as u64;
        let mut next = Instant::now();
        let mut i = 0;
        while Instant::now() < end || !lines.is_empty() {
            if Instant::now() >= next {
                if let Some(l) = lines.pop() {
                    self.lines.push(l);
                }
                next = Instant::now() + Duration::from_millis(ms / (n + 1));
            }
            self.tokens += self.rng.below(60) as u64;
            let sign = ['·', '✢', '✳', '✶', '✻', '✽'][i % 6];
            let secs = self.start.elapsed().as_secs();
            let s = if self.codex {
                format!("• {verb} ({secs}s • esc to interrupt)")
            } else {
                format!("\x1b[38;5;174m{sign} {verb}…\x1b[0m \x1b[90m({secs}s · ↓ {:.1}k tokens · esc to interrupt)\x1b[0m", self.tokens as f32 / 1000.0)
            };
            self.title(true, i);
            self.measure_sometimes(i);
            self.draw(Some(&s));
            i += 1;
            std::thread::sleep(Duration::from_millis(90));
        }
    }

    fn measure_sometimes(&mut self, i: usize) {
        if i.is_multiple_of(5) {
            self.measure();
        }
    }

    fn work(&mut self) {
        let file = self.rng.pick(FILES);
        let short = file.rsplit('/').next().unwrap();
        let dot = "\x1b[38;5;114m●\x1b[0m";
        let ms = 700 + self.rng.below(1600) as u64;
        match self.rng.below(6) {
            0 => {
                let (en, ja) = self.rng.pick(THOUGHTS);
                self.say(&["", &format!("● {}", tr(en, ja))]);
                self.busy(ms, vec![]);
            }
            1 => {
                hook(&format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{{"file_path":"{file}"}}}}"#));
                self.say(&["", &format!("{dot} \x1b[1mRead\x1b[0m({file})")]);
                let n = 40 + self.rng.below(400);
                self.busy(ms, vec![format!("  \x1b[90m⎿  Read {n} lines\x1b[0m")]);
            }
            2 | 3 => {
                hook(&format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"Edit","tool_input":{{"file_path":"{file}"}}}}"#));
                self.say(&["", &format!("{dot} \x1b[1mUpdate\x1b[0m({file})")]);
                let at = 20 + self.rng.below(300);
                let mut v = vec![format!("  ⎿  Updated \x1b[1m{short}\x1b[0m")];
                for i in 0..2 + self.rng.below(5) {
                    let c = self.rng.pick(CODE);
                    v.push(match self.rng.below(3) {
                        0 => format!("     \x1b[48;5;52m{:>4} -{c}\x1b[0m", at + i),
                        _ => format!("     \x1b[48;5;22m{:>4} +{c}\x1b[0m", at + i),
                    });
                }
                self.busy(ms, v);
            }
            4 => {
                let cmd = self.rng.pick(&["cargo test --workspace", "npm run test:unit", "pytest -x -q", "go test ./...", "rg 'refresh_token' -n"]);
                hook(&format!(r#"{{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{{"command":"{cmd}"}}}}"#));
                self.say(&["", &format!("{dot} \x1b[1mBash\x1b[0m({cmd})")]);
                let v = (0..6 + self.rng.below(14)).map(|_| format!("     test {}::case_{:<3} ... \x1b[32mok\x1b[0m", short.split('.').next().unwrap(), self.rng.below(999))).collect();
                self.busy(ms + 900, v);
            }
            _ => {
                let id = self.rng.below(100_000);
                hook(&format!(r#"{{"hook_event_name":"SubagentStart","agent_id":"{id}","agent_type":"Explore"}}"#));
                self.say(&["", &format!("{dot} \x1b[1mTask\x1b[0m(Explore: how sessions are stored)")]);
                self.busy(ms + 2600, vec!["  \x1b[90m⎿  Searching 214 files…\x1b[0m".into(), "  \x1b[90m⎿  Done (12 tool uses · 31.4k tokens)\x1b[0m".into()]);
                hook(&format!(r#"{{"hook_event_name":"SubagentStop","agent_id":"{id}","agent_type":"Explore"}}"#));
            }
        }
    }

    fn ask(&mut self) {
        self.title(false, 0);
        let cmd = self.rng.pick(&["terraform apply -auto-approve", "git push origin main", "npm publish --access public", "rm -rf dist && npm run build", "psql -f migrate.sql", "docker compose up -d"]);
        hook(&format!(r#"{{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{{"command":"{cmd}"}}}}"#));
        self.question(cmd);
        loop {
            match self.keys.recv_timeout(Duration::from_millis(200)) {
                Ok(k) if !k.iter().any(|b| b"\r1y".contains(b)) => {}
                Err(RecvTimeoutError::Timeout) => {
                    let before = self.size;
                    self.measure();
                    if self.size != before {
                        self.question(cmd);
                    }
                }
                _ => break,
            }
        }
    }

    fn question(&mut self, cmd: &str) {
        let rule = format!("\x1b[90m{}\x1b[0m", "─".repeat(self.size.0));
        let keep = self.lines.clone();
        let q = [
            "", &rule, " \x1b[1;38;5;111mBash command\x1b[0m", "", &format!("   {cmd}"), "   \x1b[90mNeeded for the next step\x1b[0m", "", " Do you want to proceed?",
            " \x1b[38;5;111m❯ 1. Yes\x1b[0m", "   2. Yes, and don't ask again for terraform apply commands", "   3. No", "", " \x1b[90mEsc to cancel · Tab to amend\x1b[0m",
        ];
        let (_, h) = self.size;
        let from = keep.len().saturating_sub(h.saturating_sub(q.len()));
        let mut out = String::from("\x1b[H");
        for l in keep[from..].iter().map(|s| s.as_str()).chain(q) {
            out.push_str(l);
            out.push_str("\x1b[K\r\n");
        }
        out.truncate(out.len() - 2);
        out.push_str("\x1b[J");
        print!("{out}");
        self.shown.clear();
        let _ = std::io::stdout().flush();
    }

    /// Ends the turn with a message and waits for the next instruction.
    fn report(&mut self) {
        let (en, ja) = self.rng.pick(REPORTS);
        let said = tr(en, ja);
        self.say(&["", &format!("● {said}")]);
        hook(&format!(r#"{{"hook_event_name":"Stop","last_assistant_message":"{said}"}}"#));
        self.title(false, 0);
        self.draw(None);
        while let Ok(k) = self.keys.recv() {
            if k.contains(&b'\r') {
                break;
            }
        }
        self.say(&["", &format!("\x1b[48;5;237m❯ {} \x1b[0m", tr("Yes, please", "それでお願いします"))]);
        hook(r#"{"hook_event_name":"UserPromptSubmit"}"#);
    }

    fn idle(&mut self) {
        hook(r#"{"hook_event_name":"Stop"}"#);
        self.say(&["", tr("● Done. All tests pass.", "● 完了しました。テストはすべて通っています。")]);
        loop {
            self.title(false, 0);
            self.measure();
            self.draw(None);
            if let Ok(k) = self.keys.recv_timeout(Duration::from_millis(500)) {
                if k.contains(&3) {
                    return;
                }
                if k.contains(&b'\r') {
                    hook(r#"{"hook_event_name":"UserPromptSubmit"}"#);
                    for _ in 0..4 {
                        self.work();
                    }
                    hook(r#"{"hook_event_name":"Stop"}"#);
                }
            }
        }
    }
}
