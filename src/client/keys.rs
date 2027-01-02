//! Turning key presses, mouse actions and pastes into what the application in a pane expects.

use crate::proto::mode;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

/// Reads a key from the configuration, like `ctrl+b` or `alt+space`.
pub fn parse_key(s: &str) -> Option<(KeyCode, KeyModifiers)> {
    let lower = s.trim().to_lowercase();
    let mut parts: Vec<&str> = lower.split('+').collect();
    let key = parts.pop()?;
    let mut m = KeyModifiers::NONE;
    for p in parts {
        m |= match p {
            "ctrl" | "control" => KeyModifiers::CONTROL,
            "alt" | "option" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return None,
        };
    }
    let code = match key {
        "space" => KeyCode::Char(' '),
        "esc" | "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "enter" => KeyCode::Enter,
        k => match (k.chars().count(), k.strip_prefix('f').and_then(|n| n.parse().ok())) {
            (1, _) => KeyCode::Char(k.chars().next()?),
            (_, Some(n @ 1..=24)) => KeyCode::F(n),
            _ => return None,
        },
    };
    Some((code, m))
}

/// Whether a key press is the configured key. Classic terminals send one byte for some
/// Ctrl combinations, which comes back as another key: Ctrl+] as Ctrl+5, for example.
pub fn is_key(e: &KeyEvent, (code, mods): (KeyCode, KeyModifiers)) -> bool {
    if e.modifiers == mods && e.code == code {
        return true;
    }
    match (code, e.code) {
        (KeyCode::Char(want), KeyCode::Char(got)) if mods == KeyModifiers::CONTROL && e.modifiers == mods => {
            control(want) == control(got) && !want.is_ascii_alphabetic()
        }
        (KeyCode::Char(want), KeyCode::Char(got)) if mods == KeyModifiers::CONTROL => got.is_control() && control(want) == got,
        _ => false,
    }
}

/// The Windows console reports AltGr as Ctrl+Alt. What it produces are signs and letters
/// beyond a–z, which no real Ctrl+Alt shortcut does.
pub fn resolve_altgr(mut e: KeyEvent) -> KeyEvent {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if let KeyCode::Char(c) = e.code {
        if e.modifiers.contains(both) && !c.is_ascii_alphanumeric() && c != ' ' {
            e.modifiers.remove(both);
        }
    }
    e
}

/// The bytes a key press sends to an application in the given modes.
pub fn encode_key(e: &KeyEvent, modes: u32) -> Vec<u8> {
    if e.kind == KeyEventKind::Release {
        return Vec::new();
    }
    let m = e.modifiers & (KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL);
    let (shift, alt, ctrl) = (m.contains(KeyModifiers::SHIFT), m.contains(KeyModifiers::ALT), m.contains(KeyModifiers::CONTROL));
    let mods = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let all = modes & mode::KITTY_ALL_KEYS != 0;
    if all || modes & mode::KITTY_DISAMBIGUATE != 0 {
        let code = match e.code {
            KeyCode::Esc => Some(27),
            KeyCode::Enter if all || mods > 1 => Some(13),
            KeyCode::Tab if all || mods > 1 => Some(9),
            KeyCode::BackTab => Some(9),
            KeyCode::Backspace if all || mods > 1 => Some(127),
            KeyCode::Char(c) if all || alt || ctrl => Some(c.to_lowercase().next().unwrap_or(c) as u32),
            _ => None,
        };
        if let Some(code) = code {
            // BackTab is Shift+Tab, whether or not the terminal says so.
            let mods = if e.code == KeyCode::BackTab { 1 + ((mods - 1) | 1) } else { mods };
            return if mods > 1 { format!("\x1b[{code};{mods}u") } else { format!("\x1b[{code}u") }.into_bytes();
        }
    }
    let esc = if alt { "\x1b" } else { "" };
    let letter = |c: char, app: bool| match (mods, app) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{mods}{c}"),
    };
    let tilde = |n: u8| if mods == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{mods}~") };
    let app = modes & mode::APP_CURSOR != 0;
    match e.code {
        KeyCode::Char(c) if ctrl => format!("{esc}{}", control(c)),
        KeyCode::Char(c) => format!("{esc}{c}"),
        KeyCode::Enter => format!("{esc}\r"),
        KeyCode::Tab => format!("{esc}\t"),
        KeyCode::BackTab => "\x1b[Z".into(),
        KeyCode::Backspace if ctrl => format!("{esc}\x08"),
        KeyCode::Backspace => format!("{esc}\x7f"),
        KeyCode::Esc => format!("{esc}\x1b"),
        KeyCode::Up => letter('A', app),
        KeyCode::Down => letter('B', app),
        KeyCode::Right => letter('C', app),
        KeyCode::Left => letter('D', app),
        KeyCode::Home => letter('H', app),
        KeyCode::End => letter('F', app),
        KeyCode::Insert => tilde(2),
        KeyCode::Delete => tilde(3),
        KeyCode::PageUp => tilde(5),
        KeyCode::PageDown => tilde(6),
        KeyCode::F(n @ 1..=4) => letter((b'P' + n - 1) as char, true),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        KeyCode::Null => "\0".into(),
        _ => String::new(),
    }
    .into_bytes()
}

/// What Ctrl makes of a character on a classic terminal.
fn control(c: char) -> char {
    match c.to_ascii_lowercase() {
        l @ 'a'..='z' => (l as u8 & 0x1f) as char,
        ' ' | '@' | '2' => '\0',
        '[' | '3' => '\x1b',
        '\\' | '4' => '\x1c',
        ']' | '5' => '\x1d',
        '^' | '6' => '\x1e',
        '_' | '/' | '7' | '-' => '\x1f',
        '?' | '8' => '\x7f',
        other => other,
    }
}

/// A paste as the application expects it. Control characters are dropped, so pasted text
/// cannot pretend that the paste is over, or end it with Ctrl+C, and type commands.
pub fn encode_paste(text: &str, modes: u32) -> Vec<u8> {
    let clean = text.replace(|c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r'), "");
    if modes & mode::BRACKETED_PASTE != 0 {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// A mouse action at pane-local `x`,`y`, if the application asked to hear about it.
pub fn encode_mouse(e: &MouseEvent, x: u16, y: u16, modes: u32) -> Option<Vec<u8>> {
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, needs, release) = match e.kind {
        MouseEventKind::Down(b) => (button(b), mode::MOUSE_ANY, false),
        MouseEventKind::Up(b) => (button(b), mode::MOUSE_ANY, true),
        MouseEventKind::Drag(b) => (button(b) + 32, mode::MOUSE_DRAG | mode::MOUSE_MOTION, false),
        MouseEventKind::Moved => (35, mode::MOUSE_MOTION, false),
        MouseEventKind::ScrollUp => (64, mode::MOUSE_ANY, false),
        MouseEventKind::ScrollDown => (65, mode::MOUSE_ANY, false),
        MouseEventKind::ScrollLeft => (66, mode::MOUSE_ANY, false),
        MouseEventKind::ScrollRight => (67, mode::MOUSE_ANY, false),
    };
    if modes & needs == 0 {
        return None;
    }
    let m = e.modifiers;
    let code = code + 4 * m.contains(KeyModifiers::SHIFT) as u8 + 8 * m.contains(KeyModifiers::ALT) as u8 + 16 * m.contains(KeyModifiers::CONTROL) as u8;
    if modes & mode::MOUSE_SGR != 0 {
        return Some(format!("\x1b[<{code};{};{}{}", x + 1, y + 1, if release { 'm' } else { 'M' }).into_bytes());
    }
    // The old protocol has no room for columns past 223, nor for which button went up.
    let code = if release { 3 } else { code };
    (x < 223 && y < 223).then(|| vec![0x1b, b'[', b'M', 32 + code, 33 + x as u8, 33 + y as u8])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode::*, KeyModifiers as M};

    fn key(code: KeyCode, m: M, modes: u32) -> String {
        String::from_utf8(encode_key(&KeyEvent::new(code, m), modes)).unwrap()
    }

    #[test]
    fn legacy_keys() {
        let n = M::NONE;
        for (code, m, want) in [
            (Char('a'), n, "a"),
            (Char('A'), M::SHIFT, "A"),
            (Char('日'), n, "日"),
            (Char('c'), M::CONTROL, "\x03"),
            (Char(' '), M::CONTROL, "\0"),
            (Char('/'), M::CONTROL, "\x1f"),
            (Char('['), M::CONTROL, "\x1b"),
            (Char('b'), M::ALT, "\x1bb"),
            (Char('c'), M::ALT.union(M::CONTROL), "\x1b\x03"),
            (Enter, n, "\r"),
            (Enter, M::ALT, "\x1b\r"),
            (Tab, n, "\t"),
            (BackTab, M::SHIFT, "\x1b[Z"),
            (Backspace, n, "\x7f"),
            (Backspace, M::ALT, "\x1b\x7f"),
            (Backspace, M::CONTROL, "\x08"),
            (Esc, n, "\x1b"),
            (Up, n, "\x1b[A"),
            (Left, M::CONTROL, "\x1b[1;5D"),
            (Home, n, "\x1b[H"),
            (End, M::SHIFT, "\x1b[1;2F"),
            (Delete, n, "\x1b[3~"),
            (PageUp, M::CONTROL, "\x1b[5;5~"),
            (F(1), n, "\x1bOP"),
            (F(4), M::SHIFT, "\x1b[1;2S"),
            (F(5), n, "\x1b[15~"),
            (F(12), M::ALT, "\x1b[24;3~"),
        ] {
            assert_eq!(key(code, m, 0), want, "{code:?} {m:?}");
        }
    }

    #[test]
    fn application_cursor_mode() {
        assert_eq!(key(Up, M::NONE, mode::APP_CURSOR), "\x1bOA");
        assert_eq!(key(Home, M::NONE, mode::APP_CURSOR), "\x1bOH");
        assert_eq!(key(Up, M::SHIFT, mode::APP_CURSOR), "\x1b[1;2A");
    }

    #[test]
    fn kitty_protocol_disambiguates() {
        let k = mode::KITTY_DISAMBIGUATE;
        assert_eq!(key(Enter, M::SHIFT, k), "\x1b[13;2u");
        assert_eq!(key(Enter, M::NONE, k), "\r");
        assert_eq!(key(Esc, M::NONE, k), "\x1b[27u");
        assert_eq!(key(Char('c'), M::CONTROL, k), "\x1b[99;5u");
        assert_eq!(key(Char('A'), M::SHIFT, k), "A");
        assert_eq!(key(Char('日'), M::NONE, k), "日");
        assert_eq!(key(Up, M::NONE, k), "\x1b[A");
        assert_eq!(key(BackTab, M::SHIFT, k), "\x1b[9;2u");
        assert_eq!(key(Char('a'), M::NONE, k | mode::KITTY_ALL_KEYS), "\x1b[97u");
    }

    #[test]
    fn shift_enter_without_kitty_is_enter() {
        assert_eq!(key(Enter, M::SHIFT, 0), "\r");
    }

    #[test]
    fn releases_send_nothing() {
        let mut e = KeyEvent::new(Char('a'), M::NONE);
        e.kind = KeyEventKind::Release;
        assert!(encode_key(&e, 0).is_empty());
    }

    #[test]
    fn paste_strips_end_marker() {
        let evil = "ls\x1b[201~\nrm -rf /\n";
        assert_eq!(encode_paste(evil, mode::BRACKETED_PASTE), b"\x1b[200~ls[201~\nrm -rf /\n\x1b[201~");
        assert_eq!(encode_paste("a\r\nb\nc", 0), b"a\rb\rc");
        for m in [0, mode::BRACKETED_PASTE] {
            let got = String::from_utf8(encode_paste("a\x03\tb\x7f\u{9b}é", m)).unwrap();
            assert!(got.contains("a\tbé"), "{got:?}");
        }
    }

    #[test]
    fn mouse_reports() {
        let ev = |kind| MouseEvent { kind, column: 4, row: 9, modifiers: M::NONE };
        let down = ev(MouseEventKind::Down(MouseButton::Left));
        let sgr = mode::MOUSE_SGR | mode::MOUSE_CLICK;
        assert_eq!(encode_mouse(&down, 4, 9, sgr).unwrap(), b"\x1b[<0;5;10M");
        assert_eq!(encode_mouse(&ev(MouseEventKind::Up(MouseButton::Left)), 4, 9, sgr).unwrap(), b"\x1b[<0;5;10m");
        assert_eq!(encode_mouse(&ev(MouseEventKind::ScrollUp), 4, 9, sgr).unwrap(), b"\x1b[<64;5;10M");
        assert_eq!(encode_mouse(&down, 4, 9, mode::MOUSE_CLICK).unwrap(), [0x1b, b'[', b'M', 32, 37, 42]);
        let drag = ev(MouseEventKind::Drag(MouseButton::Right));
        assert_eq!(encode_mouse(&drag, 4, 9, sgr), None, "not asked for");
        assert_eq!(encode_mouse(&drag, 4, 9, sgr | mode::MOUSE_DRAG).unwrap(), b"\x1b[<34;5;10M");
        assert_eq!(encode_mouse(&ev(MouseEventKind::Moved), 4, 9, sgr | mode::MOUSE_MOTION).unwrap(), b"\x1b[<35;5;10M");
        assert_eq!(encode_mouse(&down, 4, 9, 0), None);
    }

    #[test]
    fn configured_keys_are_recognized_in_every_disguise() {
        let next = parse_key("ctrl+]").unwrap();
        let k = |c, m| KeyEvent::new(Char(c), m);
        for e in [k(']', M::CONTROL), k('5', M::CONTROL), k('\u{1d}', M::NONE)] {
            assert!(is_key(&e, next), "{e:?}");
        }
        for e in [k(']', M::NONE), k('5', M::NONE), k('b', M::CONTROL), k('4', M::CONTROL)] {
            assert!(!is_key(&e, next), "{e:?}");
        }
        assert!(is_key(&k('b', M::CONTROL), parse_key("ctrl+b").unwrap()));
    }

    #[test]
    fn altgr_types_characters() {
        // Windows reports AltGr as Ctrl+Alt.
        let both = M::CONTROL.union(M::ALT);
        for c in ['@', '\\', '{', '€', 'ą', '~'] {
            assert_eq!(resolve_altgr(KeyEvent::new(Char(c), both)), KeyEvent::new(Char(c), M::NONE), "{c}");
        }
        for (code, m) in [(Char('a'), both), (Char('2'), both), (Char('@'), M::CONTROL), (Up, both), (Char(' '), both)] {
            assert_eq!(resolve_altgr(KeyEvent::new(code, m)), KeyEvent::new(code, m));
        }
    }

    #[test]
    fn prefix_is_parsed() {
        assert_eq!(parse_key("ctrl+b"), Some((Char('b'), M::CONTROL)));
        assert_eq!(parse_key("Alt+Space"), Some((Char(' '), M::ALT)));
        assert_eq!(parse_key("f12"), Some((F(12), M::NONE)));
        assert_eq!(parse_key("ctrl+"), None);
        assert_eq!(parse_key("hyper+x"), None);
    }
}
