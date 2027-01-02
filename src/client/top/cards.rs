//! One agent, one card: who it is, how it is doing, what it is saying.
use crate::cli::duration;
use crate::client::theme::{self, rgb, status_color, status_sign, Rgb};
use crate::client::world::{Activity, Screen};
use crate::gfx::buffer::{fit, width, wrap, Buffer, Style};
use crate::gfx::color::{mix, scale, xterm};
use crate::layout::Rect;
use crate::proto::*;
use crate::server::detect::is_rule;

pub struct Card<'a> {
    pub number: usize,
    pub info: &'a PaneInfo,
    pub since_ms: u64,
    pub screen: Option<&'a Screen>,
    pub activity: Option<&'a Activity>,
    pub selected: bool,
    pub marked: bool,
    /// 0..1, breathing; stays at 1 when effects are off.
    pub pulse: f32,
    /// Position of the light running around the border, 0..1.
    pub comet: Option<f32>,
}

const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// Draws a card over whatever is there; `ground` says what is behind a cell.
pub fn draw(b: &mut Buffer, r: Rect, card: &Card, ground: &dyn Fn(u16, u16) -> Rgb) {
    if r.w < 4 || r.h == 0 {
        return;
    }
    let p = card.info;
    let color = status_color(p.status);
    let blocked = p.status == Status::Blocked;
    let bg = |x: u16, y: u16| if blocked { mix(ground(x, y), theme::RED, 0.16 * card.pulse) } else { ground(x, y) };
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            b.put(x as i32, y as i32, ' ', Style { bg: rgb(bg(x, y)), ..Style::default() });
        }
    }
    let (x, y, w, h) = (r.x as i32, r.y as i32, r.w as i32, r.h as i32);
    let line = match (blocked, card.selected) {
        (true, _) => mix(scale(theme::RED, 0.45), (255, 120, 140), card.pulse),
        (_, true) => theme::WHITE,
        _ => scale(color, 0.35 + 0.3 * card.pulse),
    };
    let strong = if card.selected || blocked { attr::BOLD } else { 0 };
    if h >= 3 {
        border(b, r, card, line, strong);
    }

    // Title: number, sign, name; on the right how long it has been like this.
    let call = if blocked { " NEEDS YOU " } else { "" };
    let time = match p.exit_code {
        Some(c) => format!(" exit {c} "),
        None => format!(" {} ", duration(card.since_ms)),
    };
    let inset = if h >= 3 { 2 } else { 0 };
    let room = (w - 2 * inset) as usize;
    let head = format!(" {}{} {} ", if card.marked { "✓ " } else { "" }, card.number, status_sign(p.status));
    let time = if room >= width(&head) + 10 + width(&time) + width(call) { time } else { String::new() };
    let call = if room >= width(&head) + 4 + width(call) { call } else { "" };
    let free = room.saturating_sub(width(&head) + width(&time) + width(call) + 1);
    // With a topic, the program's name is the first thing to go.
    let name = if p.topic.is_empty() { short_name(&p.name, free) } else { short_name(&p.name, free.min((free / 2).max(6))) };
    let untold = blocked && call.is_empty();
    let mut at = x + inset;
    at += b.text_over(at, y, &head, rgb(if blocked { theme::WHITE } else { color }), attr::BOLD);
    at += b.text_over(at, y, &format!("{name} "), rgb(theme::WHITE), attr::BOLD);
    let left = free.saturating_sub(width(&name) + 1);
    if !p.topic.is_empty() && left >= 5 {
        at += b.text_over(at, y, &format!("{} ", fit(&p.topic, left)), rgb(mix(color, theme::WHITE, 0.55)), 0);
    }
    if !call.is_empty() {
        b.text(at, y, call, Style { fg: rgb(theme::WHITE), bg: rgb(theme::RED), attrs: attr::BOLD });
    }
    b.text_over(x + w - inset - width(&time) as i32, y, &time, rgb(mix(color, theme::WHITE, 0.2)), 0);
    if h < 3 {
        return;
    }
    if untold {
        let s = fit("NEEDS YOU", room);
        b.text(x + (w - width(&s) as i32) / 2, y + h - 2, &s, Style { fg: rgb(theme::WHITE), bg: rgb(theme::RED), attrs: attr::BOLD });
    }

    let (ix, iw) = (x + 2, (w - 4).max(0) as usize);
    let mut bottom = y + h - 2;
    if untold {
        bottom -= 1;
    }
    // From the bottom up: pulse, tool line, then as much of the terminal as fits.
    if !blocked {
        let load = if p.cpu >= 1.0 { format!(" {:>3.0}%", p.cpu) } else { String::new() };
        let load = if iw > 18 { load } else { String::new() };
        let tall = if h >= 9 { 2 } else { 1 };
        wave(b, ix, bottom, iw - width(&load), tall, card, color);
        b.text_over(ix + (iw - width(&load)) as i32, bottom, &load, rgb(theme::SLATE), 0);
        bottom -= tall;
    }
    if bottom > y + 1 || (bottom == y + 1 && h >= 4) {
        let mut subs = String::new();
        if !p.subagents.is_empty() {
            subs = format!(" {}×{}", "◌".repeat(p.subagents.len().min(4)), p.subagents.len());
        }
        let tool = p.tool.as_ref().map(|(n, d)| if d.is_empty() { format!("▸ {n}") } else { format!("▸ {n} {d}") }).unwrap_or_default();
        if !blocked && (!tool.is_empty() || !subs.is_empty()) {
            b.text_over(ix, bottom, &fit(&tool, iw.saturating_sub(width(&subs))), rgb(mix(color, theme::WHITE, 0.45)), 0);
            b.text_over(ix + iw as i32 - width(&subs) as i32, bottom, &subs, rgb(theme::VIOLET), 0);
            bottom -= 1;
        }
    }
    let rows = (bottom - y).max(0) as usize;
    if matches!(p.status, Status::Blocked | Status::Done) && !p.gist.is_empty() && iw >= 8 {
        // The agent has told us what it wants: that reads better than a cut-off screen.
        let mut lines = wrap(&p.gist, iw);
        let options = if blocked { card.screen.map(|s| options(s, rows.saturating_sub(lines.len()), &p.kind)).unwrap_or_default() } else { Vec::new() };
        let cut = lines.len() > rows;
        lines.truncate(rows);
        if let (true, Some(l)) = (cut, lines.last_mut()) {
            *l = fit(&format!("{l}……"), iw);
        }
        let ink = mix(color, theme::WHITE, 0.72);
        let n = lines.len();
        for (i, l) in lines.iter().enumerate() {
            b.text_over(ix, y + 1 + i as i32, l, rgb(ink), if blocked { attr::BOLD } else { 0 });
        }
        for (i, row) in options.into_iter().enumerate() {
            screen_line(b, ix, y + 1 + (n + i) as i32, iw, row, 0.8);
        }
        return;
    }
    if let Some(s) = card.screen {
        let lines = if blocked { question(s, rows, &p.kind) } else { latest(s, rows, &p.kind) };
        let shade = if blocked { 0.95 } else { 0.68 };
        for (i, row) in lines.into_iter().enumerate() {
            screen_line(b, ix, y + 1 + i as i32, iw, row, shade);
        }
    }
}

fn border(b: &mut Buffer, r: Rect, card: &Card, line: Rgb, attrs: u16) {
    let blocked = card.info.status == Status::Blocked;
    let [tl, tr, bl, br, hz, vt] = if blocked { ['╔', '╗', '╚', '╝', '═', '║'] } else { ['╭', '╮', '╰', '╯', '─', '│'] };
    let (w, h) = (r.w as i32, r.h as i32);
    let around = 2 * (w + h) - 4;
    // Clockwise from the top left corner.
    for i in 0..around {
        let (dx, dy) = if i < w {
            (i, 0)
        } else if i < w + h - 1 {
            (w - 1, i - w + 1)
        } else if i < 2 * w + h - 2 {
            (2 * w + h - 3 - i, h - 1)
        } else {
            (0, around - i)
        };
        let ch = match (dx, dy) {
            (0, 0) => tl,
            (0, d) if d == h - 1 => bl,
            (d, 0) if d == w - 1 => tr,
            (d, e) if d == w - 1 && e == h - 1 => br,
            (_, 0) => hz,
            (_, d) if d == h - 1 => hz,
            _ => vt,
        };
        let mut c = line;
        if let Some(at) = card.comet {
            // Two lights with a tail, chasing each other.
            for head in [at, at + 0.5] {
                let behind = (head.fract() * around as f32 - i as f32).rem_euclid(around as f32);
                let glow = (1.0 - behind / (around as f32 * 0.22)).max(0.0);
                c = mix(c, mix(status_color(card.info.status), theme::WHITE, glow * 0.8), glow * glow);
            }
        }
        b.text_over(r.x as i32 + dx, r.y as i32 + dy, ch.encode_utf8(&mut [0; 4]), rgb(c), attrs);
    }
}

/// `claude:api` loses its first half before its second: that is what tells agents apart.
pub fn short_name(name: &str, max: usize) -> String {
    match name.split_once(':') {
        Some((_, place)) if width(name) > max && !place.is_empty() => fit(place, max),
        _ => fit(name, max),
    }
}

/// The activity history as a bar graph, newest at the right.
fn wave(b: &mut Buffer, x: i32, y: i32, w: usize, rows: i32, card: &Card, color: Rgb) {
    let Some(a) = card.activity else { return };
    let n = a.bars.len();
    // Relative to what this agent usually does, so that every graph has a shape.
    let peak = a.bars.iter().copied().fold(30.0, f32::max);
    for i in 0..w.min(n) {
        let v = a.bars[n - w.min(n) + i];
        let level = (0.55 * v / peak + 0.45 * level(v)).min(1.0) * rows as f32;
        let fresh = i as f32 / w as f32;
        for row in 0..rows {
            let part = (level - row as f32).clamp(0.0, 1.0);
            let ch = if part <= 0.0 && row == 0 { '▁' } else if part <= 0.0 { continue } else { BARS[((part * 8.0) as usize).min(7)] };
            let c = scale(mix(color, theme::WHITE, 0.35 * part * fresh), 0.3 + 0.7 * fresh * (0.35 + 0.65 * part));
            b.text_over(x + i as i32, y - row, ch.encode_utf8(&mut [0; 4]), rgb(c), 0);
        }
    }
}

/// 0..1 for characters per beat; logarithmic, since agents whisper and builds scream.
pub fn level(chars: f32) -> f32 {
    ((1.0 + chars).ln() / (1.0f32 + 4000.0).ln()).min(1.0)
}

fn is_blank(row: &Row) -> bool {
    row.iter().all(|c| c.ch == ' ' || c.ch == '\0')
}

fn string(row: &Row) -> String {
    row.iter().filter(|c| c.ch != '\0').map(|c| c.ch).collect()
}

/// The last lines with something on them. Agents keep an input box at the bottom; the
/// news is above it.
fn latest<'a>(s: &'a Screen, n: usize, kind: &Kind) -> Vec<&'a Row> {
    // This runs for every card in every frame, so make a string only of what may be a rule.
    let lead = |r: &Row| r.iter().map(|c| c.ch).find(|c| *c != '\0' && !c.is_whitespace());
    let end = match kind {
        // Claude frames its input with two rules.
        Kind::Claude => {
            let rules: Vec<usize> = (0..s.lines.len()).filter(|&i| lead(&s.lines[i]) == Some('─') && is_rule(&string(&s.lines[i]))).collect();
            match rules[..] {
                [.., first, last] if last - first < 12 && s.lines[last..].iter().filter(|r| lead(r).is_some()).count() < 8 => Some(first),
                _ => None,
            }
        }
        Kind::Codex => s.lines.iter().rposition(|r| r.first().is_some_and(|c| c.ch == '›')),
        Kind::Agy => (1..s.lines.len()).rev().find(|&i| lead(&s.lines[i]) == Some('>') && lead(&s.lines[i - 1]) == Some('─')).map(|i| i - 1),
        Kind::Other => None,
    };
    let mut v: Vec<&Row> = s.lines[..end.unwrap_or(s.lines.len())].iter().rev().filter(|r| !is_blank(r)).take(n).collect();
    v.reverse();
    v
}

/// What a blocked agent wants to know: the dialog at the bottom, without its ornaments.
fn question<'a>(s: &'a Screen, n: usize, kind: &Kind) -> Vec<&'a Row> {
    let text: Vec<String> = s.lines.iter().map(|r| string(r).trim().to_lowercase()).collect();
    let asks = |l: &String| ["would you like to", "do you want to", "do you trust", "allow command"].iter().any(|q| l.starts_with(q));
    // Claude puts the matter between a rule and the question, Codex below the question.
    let start = match kind {
        Kind::Codex => text.iter().rposition(asks),
        // Not every dialog has a rule above it. Then the last one belongs to what was sent.
        Kind::Agy => {
            let rule = text.iter().rposition(|l| is_rule(l)).map(|i| i + 1).filter(|&i| text.get(i).is_some_and(|l| !l.starts_with('>')));
            text.iter().rposition(|l| l.contains("needs approval for")).or(rule).or_else(|| text.iter().rposition(|l| l.ends_with('?')))
        }
        _ => text.iter().rposition(|l| is_rule(l)).map(|i| i + 1),
    };
    let start = start.unwrap_or(0);
    let ornament = |l: &str| l.is_empty() || l.contains("esc to cancel") || l.chars().all(|c| matches!(c, '╌' | '─' | '━' | '-' | '┃' | ' '));
    let v: Vec<&Row> = s.lines[start..].iter().zip(&text[start..]).filter(|(_, l)| !ornament(l)).map(|x| x.0).take(n).collect();
    if v.is_empty() {
        latest(s, n, &Kind::Other)
    } else {
        v
    }
}

/// What a waiting agent wants, in one line: in its own words if it told us, else as far as
/// its screen shows.
pub fn gist(info: &PaneInfo, screen: Option<&Screen>) -> String {
    if !info.gist.is_empty() {
        return info.gist.clone();
    }
    let Some(s) = screen else { return String::new() };
    let lines = if info.status == Status::Blocked { question(s, 3, &info.kind) } else { latest(s, 1, &info.kind) };
    let words = |r: &Row| string(r).split_whitespace().collect::<Vec<_>>().join(" ");
    let picked = |l: &String| l.starts_with(['❯', '›']) || (info.kind == Kind::Agy && l.starts_with('>'));
    let lines: Vec<String> = lines.into_iter().map(words).filter(|l| !picked(l) && !l.is_empty()).collect();
    lines.join(" · ").trim_start_matches(['●', '•', ' ']).chars().take(200).collect()
}

/// The answers a dialog offers: `❯ 1. Yes`, `  2. No`.
fn options<'a>(s: &'a Screen, n: usize, kind: &Kind) -> Vec<&'a Row> {
    let offers = |r: &&Row| {
        let t = string(r);
        let t = t.trim();
        let t = if *kind == Kind::Agy { t.trim_start_matches(['>', ' ']) } else { t.trim_start_matches(['❯', '›', ' ']) };
        t.starts_with(|c: char| c.is_ascii_digit()) && t.chars().nth(1) == Some('.')
    };
    let v: Vec<&Row> = s.lines.iter().rev().filter(offers).take(9).collect();
    v.into_iter().rev().take(n).collect()
}

fn screen_line(b: &mut Buffer, x: i32, y: i32, w: usize, row: &Row, shade: f32) {
    let indent = row.iter().take_while(|c| c.ch == ' ').count();
    for (i, c) in row.iter().skip(indent).take(w).enumerate() {
        if c.ch == '\0' || c.ch == ' ' {
            continue;
        }
        let fg = match c.fg {
            Color::Default => (205, 215, 230),
            Color::Idx(i) => xterm(i),
            Color::Rgb(r, g, b) => (r, g, b),
        };
        // Black text on a colored ground would vanish without its ground.
        let fg = if (fg.0 as u16 + fg.1 as u16 + fg.2 as u16) < 180 { mix(fg, (205, 215, 230), 0.6) } else { fg };
        if width(c.ch.encode_utf8(&mut [0; 4])) + i <= w {
            b.text_over(x + i as i32, y, c.ch.encode_utf8(&mut [0; 4]), rgb(scale(fg, shade)), c.attrs & attr::BOLD);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::world::{fake_screen, World};

    fn screen(lines: &str) -> Screen {
        let mut w = World::default();
        w.apply(&fake_screen(1, 80, 30, &lines.lines().collect::<Vec<_>>()));
        w.screens.remove(&1).unwrap()
    }

    fn text(rows: Vec<&Row>) -> Vec<String> {
        rows.into_iter().map(|r| string(r).trim().to_string()).collect()
    }

    // As drawn by Claude Code 2.1.358 and Codex 0.180.0.
    const CLAUDE: &str = include_str!("../../../tests/screens/claude-permission.txt");
    const CODEX: &str = include_str!("../../../tests/screens/codex-permission.txt");

    #[test]
    fn the_matter_comes_first() {
        assert_eq!(text(question(&screen(CLAUDE), 4, &Kind::Claude)), ["Bash command", "Create a file and list", "touch made-by-mock && ls -la", "Do you want to proceed?"]);
        assert_eq!(
            text(question(&screen(CODEX), 4, &Kind::Codex)),
            ["Would you like to run the following command?", "Environment: local", "Reason: create a file", "$ touch made-by-mock"]
        );
    }

    #[test]
    fn the_matter_of_antigravity_comes_first() {
        let q = |s: &str| text(question(&screen(s), 3, &Kind::Agy));
        let talk = format!("{}\n> hi\n\n  Hello.\n\n", "─".repeat(40));
        assert_eq!(q(&format!("{talk}{}", include_str!("../../../tests/screens/agy-permission.txt"))), ["Requesting permission for:", "date -u", "Run this command?"]);
        assert_eq!(q(&format!("{talk}{}", include_str!("../../../tests/screens/agy-edit.txt")))[..2], ["Accept this file edit?", "> 1. Yes, accept this change"]);
        assert_eq!(q(include_str!("../../../tests/screens/agy-trust.txt"))[0], "Do you trust the contents of this project?");
        assert_eq!(q(include_str!("../../../tests/screens/agy-subagent-permission.txt"))[..2], ["┃ self needs approval for Bash", "┃ ● Bash(sleep 1)"]);
        let info = crate::client::world::fake_pane(1, 1, "agy:api", Status::Blocked);
        assert_eq!(gist(&info, Some(&screen(include_str!("../../../tests/screens/agy-edit.txt")))), "Accept this file edit? · 2. Yes, and always allow non-workspace access");
    }

    #[test]
    fn the_selected_answer_of_antigravity_is_offered_too() {
        let s = screen(include_str!("../../../tests/screens/agy-edit.txt"));
        assert_eq!(text(options(&s, 9, &Kind::Agy)), ["> 1. Yes, accept this change", "2. Yes, and always allow non-workspace access", "3. No, reject this change"]);
        let quote = screen("> 1. a quotation\n❯ 1. Yes\n  2. No");
        assert_eq!(text(options(&quote, 9, &Kind::Claude)), ["❯ 1. Yes", "2. No"]);
    }

    #[test]
    fn input_boxes_are_not_news() {
        let busy = screen(include_str!("../../../tests/screens/agy-working-queued.txt"));
        assert_eq!(text(latest(&busy, 1, &Kind::Agy)), ["▸ Also say ACK. (alt+m to send immediately)"]);
        let idle = screen(include_str!("../../../tests/screens/claude-idle.txt"));
        assert_eq!(text(latest(&idle, 2, &Kind::Claude)), ["● 完了しました。ファイルを作成し、一覧を確認しました。", "✻ Sautéed for 5s · done 3:11 PM"]);
        let idle = screen(include_str!("../../../tests/screens/codex-idle.txt"));
        assert_eq!(text(latest(&idle, 2, &Kind::Codex)), ["• 完了しました。", "Worked for 3s • 15:13"]);
    }

    #[test]
    fn the_topic_tells_neighbors_apart() {
        let mut info = crate::client::world::fake_pane(1, 1, "claude:api#2", Status::Working);
        info.topic = "Fix session refresh".into();
        let show = |w: u16, info: &PaneInfo| {
            let mut b = Buffer::new(w, 5);
            let card = Card { number: 2, info, since_ms: 0, screen: None, activity: None, selected: false, marked: false, pulse: 1.0, comet: None };
            draw(&mut b, Rect { x: 0, y: 0, w, h: 5 }, &card, &|_, _| (0, 0, 0));
            (0..w).map(|x| b.get(x, 0).ch).collect::<String>()
        };
        assert!(show(60, &info).contains("claude:api#2 Fix session refresh"), "{}", show(60, &info));
        let narrow = show(30, &info);
        assert!(narrow.contains("api#2 Fix"), "{narrow}");
        for w in 0..30 {
            show(w, &info);
        }
    }

    #[test]
    fn an_empty_screen_is_fine() {
        assert!(question(&screen(""), 5, &Kind::Claude).is_empty());
        assert!(latest(&screen(""), 5, &Kind::Codex).is_empty());
    }
}
