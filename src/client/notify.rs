//! Calling the human when they are looking elsewhere, and the clipboard.

use crate::config::Notify;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Bytes that make the user's terminal ask for attention.
pub fn alert(how: Notify, message: &str) -> Vec<u8> {
    match how {
        Notify::Off => Vec::new(),
        Notify::Bell => b"\x07".to_vec(),
        Notify::Desktop => {
            let clean: String = message.chars().filter(|c| !c.is_control()).collect();
            format!("\x07\x1b]9;sng: {clean}\x1b\\").into_bytes()
        }
    }
}

/// With twenty agents something is always up. Calls that come close together become one.
#[derive(Default)]
pub struct Alerts {
    last: Option<Instant>,
    waiting: bool,
    /// Someone called while FLOW had the human's eyes; not worth a bell until they leave.
    missed: bool,
}

const REST: Duration = Duration::from_secs(8);

impl Alerts {
    /// Someone calls. True if the human should hear it right now.
    pub fn call(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|t| now.duration_since(t) < REST) {
            self.waiting = true;
            return false;
        }
        self.last = Some(now);
        true
    }

    /// True once when calls have been held back long enough.
    pub fn due(&mut self, now: Instant) -> bool {
        let due = self.waiting && self.last.is_none_or(|t| now.duration_since(t) >= REST);
        if due {
            (self.waiting, self.last) = (false, Some(now));
        }
        due
    }

    /// Someone called whom FLOW will show anyway.
    pub fn miss(&mut self) {
        self.missed = true;
    }

    /// The human looks elsewhere: remind them, though not in the very same moment.
    pub fn leave(&mut self, now: Instant) {
        if std::mem::take(&mut self.missed) {
            (self.waiting, self.last) = (true, Some(now));
        }
    }

    /// Nobody waits any more.
    pub fn clear(&mut self) {
        (self.waiting, self.missed) = (false, false);
    }

    /// The human has seen for themselves.
    pub fn settle(&mut self) {
        self.waiting = false;
    }
}

/// Bytes that hand a text to the clipboard of the user's terminal.
pub fn osc52(text: &str) -> Vec<u8> {
    format!("\x1b]52;c;{}\x1b\\", base64(text.as_bytes())).into_bytes()
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3)
        .flat_map(|c| {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            (0..4).map(move |i| if i <= c.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' })
        })
        .collect()
}

/// Not every terminal supports OSC 52, so also use the system's own clipboard tool when
/// this is a local session. Failures are fine: the terminal has probably done it.
pub fn copy_natively(text: String) {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return;
    }
    let has = |v: &str| std::env::var_os(v).is_some();
    let tool: &[&str] = if cfg!(target_os = "macos") {
        &["pbcopy"]
    } else if cfg!(windows) {
        &["clip.exe"]
    } else if has("WAYLAND_DISPLAY") {
        &["wl-copy"]
    } else if has("DISPLAY") {
        &["xclip", "-selection", "clipboard"]
    } else {
        return;
    };
    let mut cmd = Command::new(tool[0]);
    cmd.args(&tool[1..]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    std::thread::spawn(move || {
        let Ok(mut child) = cmd.spawn() else { return };
        // clip.exe reads UTF-16 when it starts with a byte order mark.
        let data: Vec<u8> = if cfg!(windows) { std::iter::once(0xfeff).chain(text.encode_utf16()).flat_map(u16::to_le_bytes).collect() } else { text.into_bytes() };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&data);
        }
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Notify;

    #[test]
    fn who_called_during_flow_is_announced_after_leaving() {
        let (mut a, t) = (Alerts::default(), Instant::now());
        a.leave(t);
        assert!(!a.due(t + REST), "nobody called");
        a.miss();
        assert!(!a.due(t + REST), "still looking");
        a.leave(t);
        assert!(!a.due(t) && a.due(t + REST) && !a.due(t + REST * 3), "once");
        a.miss();
        a.clear();
        a.leave(t);
        assert!(!a.due(t + REST));
    }

    #[test]
    fn messages_cannot_smuggle_control_sequences() {
        let s = String::from_utf8(alert(Notify::Desktop, "evil\x1b]52;c;AAAA\x07\nname needs you")).unwrap();
        assert_eq!(s, "\x07\x1b]9;sng: evil]52;c;AAAAname needs you\x1b\\");
        assert_eq!(alert(Notify::Bell, "x"), b"\x07");
        assert!(alert(Notify::Off, "x").is_empty());
    }

    #[test]
    fn a_swarm_calls_once() {
        let (mut a, t) = (Alerts::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        assert!(a.call(at(0)));
        assert!(!a.call(at(100)) && !a.call(at(200)) && !a.due(at(7000)));
        assert!(a.due(at(8000)));
        assert!(!a.due(at(8100)), "once");
        assert!(!a.call(at(9000)));
        a.settle();
        assert!(!a.due(at(60_000)));
        assert!(a.call(at(60_000)));
    }

    #[test]
    fn clipboard_text_is_encoded() {
        assert_eq!(osc52("hi 日"), b"\x1b]52;c;aGkg5pel\x1b\\");
        assert_eq!(osc52("a"), b"\x1b]52;c;YQ==\x1b\\");
    }
}
