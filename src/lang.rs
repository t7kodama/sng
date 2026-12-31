//! What sng tells its user, in Japanese or English. The instruments of the top screen
//! and the table of `sng ls` are English for everyone: the first are scenery, and the
//! second is read by scripts.
use crate::config::Lang;
use std::sync::atomic::{AtomicBool, Ordering};

static JAPANESE: AtomicBool = AtomicBool::new(false);

pub fn set(config: Lang) {
    let ja = match config {
        Lang::Ja => true,
        Lang::En => false,
        Lang::Auto => {
            let var = |k| std::env::var(k).unwrap_or_default();
            prefers_japanese(&["LC_ALL", "LC_MESSAGES", "LANG"].map(var), system)
        }
    };
    JAPANESE.store(ja, Ordering::Relaxed);
}

pub fn is_japanese() -> bool {
    JAPANESE.load(Ordering::Relaxed)
}

/// The first variable that names a language decides, then the system. Where nobody says
/// anything, as in many containers, it is English, and so it is for any other language.
fn prefers_japanese(vars: &[String], system: impl Fn() -> Option<String>) -> bool {
    let language = |locale: &str| {
        let l = locale.split(['_', '-', '.', '@']).next().unwrap_or_default().to_lowercase();
        (!matches!(l.as_str(), "" | "c" | "posix")).then_some(l)
    };
    vars.iter().find_map(|v| language(v)).or_else(|| language(&system()?)).is_some_and(|l| l == "ja")
}

/// Picks one of two texts.
pub fn tr<'a>(en: &'a str, ja: &'a str) -> &'a str {
    if is_japanese() {
        ja
    } else {
        en
    }
}

/// Like `format!`, with the text in both languages.
macro_rules! say {
    ($en:literal, $ja:literal) => {
        if $crate::lang::is_japanese() { format!($ja) } else { format!($en) }
    };
}
pub(crate) use say;

/// `1 agent`, `2 agents`.
pub fn s(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// The language of the display. Programs started from the Dock have no `LANG`, and
/// Terminal sets none for unusual pairs of language and region.
#[cfg(target_os = "macos")]
fn system() -> Option<String> {
    let o = std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"]).output().ok()?;
    first_language(&String::from_utf8_lossy(&o.stdout))
}

/// The first entry of a property list such as `( "ja-JP", en )`.
#[cfg(any(target_os = "macos", test))]
fn first_language(list: &str) -> Option<String> {
    list.split(['(', ')', ',']).map(|s| s.trim().trim_matches('"')).find(|s| !s.is_empty()).map(String::from)
}

#[cfg(windows)]
fn system() -> Option<String> {
    const PRIMARY: u16 = 0x3ff;
    const JAPANESE: u16 = 0x11;
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    Some(if id & PRIMARY == JAPANESE { "ja" } else { "en" }.into())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn system() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_decides_then_the_system() {
        let ja = |vars: [&str; 3], system: Option<&str>| prefers_japanese(&vars.map(String::from), || system.map(String::from));
        for (vars, system, want) in [
            (["", "", "ja_JP.UTF-8"], None, true),
            (["", "", "ja"], Some("en-US"), true),
            (["", "", "en_US.UTF-8"], Some("ja-JP"), false),
            (["en_US.UTF-8", "", "ja_JP.UTF-8"], None, false),
            (["", "ja_JP.eucJP", "en_US.UTF-8"], None, true),
            (["", "", "fr_FR@euro"], None, false),
            (["", "", "jav_ID"], None, false),
            // These name no language.
            (["C.UTF-8", "", "ja_JP.UTF-8"], None, true),
            (["", "", "C.UTF-8"], Some("en-US"), false),
            (["", "", "POSIX"], Some("ja-JP"), true),
            (["", "", ""], None, false),
            (["C", "", ""], None, false),
        ] {
            assert_eq!(ja(vars, system), want, "{vars:?} {system:?}");
        }
    }

    #[test]
    fn the_first_language_of_macos_counts() {
        assert_eq!(first_language("(\n    \"ja-JP\",\n    \"en-US\"\n)\n").as_deref(), Some("ja-JP"));
        assert_eq!(first_language("(\n    en,\n    ja\n)\n").as_deref(), Some("en"));
        assert_eq!(first_language(""), None);
    }
}
