//! Where things live on each platform. `SNG_DIR` moves the runtime directory (tests use it).
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// A path with `~` for the home directory.
pub fn short(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => Path::new("~").join(rest).to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_home_directory_itself_becomes_a_tilde() {
        let home = home();
        let neighbor = format!("{}b", home.display());
        assert_eq!(short(&home), "~");
        assert_eq!(short(&home.join("shop")), Path::new("~").join("shop").to_string_lossy());
        assert_eq!(short(Path::new(&neighbor)), neighbor);
    }
}
