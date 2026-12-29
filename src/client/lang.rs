//! Instructions in the user's language. The instruments of the top screen stay English;
//! they are scenery, this is for reading.
use std::sync::atomic::{AtomicBool, Ordering};

static JAPANESE: AtomicBool = AtomicBool::new(false);

pub fn set(config: crate::config::Lang) {
    let ja = match config {
        crate::config::Lang::Ja => true,
        crate::config::Lang::En => false,
        crate::config::Lang::Auto => system_locale().to_lowercase().starts_with("ja"),
    };
    JAPANESE.store(ja, Ordering::Relaxed);
}

/// Picks one of two texts.
pub fn tr<'a>(en: &'a str, ja: &'a str) -> &'a str {
    if JAPANESE.load(Ordering::Relaxed) {
        ja
    } else {
        en
    }
}

#[cfg(not(windows))]
fn system_locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default()
}

#[cfg(windows)]
fn system_locale() -> String {
    let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
    let n = unsafe { windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1).min(buf.len())])
}
