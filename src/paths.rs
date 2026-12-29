//! Where things live on each platform. `SNG_DIR` moves the runtime directory (tests use it).
use std::path::PathBuf;

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn base(var: &str, fallback: &[&str]) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| fallback.iter().fold(home(), |p, s| p.join(s)))
}

/// Endpoint, log and generated hook settings of the running server.
pub fn runtime() -> PathBuf {
    if let Some(d) = std::env::var_os("SNG_DIR") {
        return PathBuf::from(d);
    }
    if cfg!(windows) {
        base("LOCALAPPDATA", &["AppData", "Local"]).join("sng")
    } else if cfg!(target_os = "macos") {
        home().join("Library/Application Support/sng")
    } else {
        base("XDG_STATE_HOME", &[".local", "state"]).join("sng")
    }
}

pub fn config_file() -> PathBuf {
    if let Some(f) = std::env::var_os("SNG_CONFIG") {
        return PathBuf::from(f);
    }
    let dir = if cfg!(windows) { base("APPDATA", &["AppData", "Roaming"]) } else { base("XDG_CONFIG_HOME", &[".config"]) };
    dir.join("sng").join("config.toml")
}
