//! User settings. Every field has a default; a missing file is not an error.
use serde::Deserialize;
use std::path::Path;

/// How much show the top screen puts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fx {
    Off,
    Low,
    High,
    Max,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notify {
    /// Bell plus a desktop notification where the terminal supports OSC 9.
    Desktop,
    Bell,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Auto,
    En,
    Ja,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum Colors {
    /// What the terminal says about itself.
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "true")]
    True,
    #[serde(rename = "256")]
    Palette,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub name: String,
    /// Empty means the default shell.
    #[serde(default)]
    pub command: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The key that starts a command inside a terminal. Press it twice to send it.
    pub prefix: String,
    /// In FLOW: go on to the next one without an answer.
    pub next: String,
    pub fx: Fx,
    /// Put the effects on hold while the cards need the room or the machine is short of CPU.
    pub auto_calm: bool,
    /// Frames per second of the top screen. 0: 15, 30 or 60, depending on `fx`.
    pub fps: u32,
    pub colors: Colors,
    /// Paint terminals on a dark ground of our own. For light terminals: agents are told
    /// that the background is dark and choose their colors for that.
    pub force_dark: bool,
    /// Language of instructions.
    pub lang: Lang,
    /// Play the opening when `sng` starts.
    pub intro: bool,
    pub notify: Notify,
    /// Let the pane in use set the clipboard (OSC 52).
    pub clipboard: bool,
    /// Pass hooks to Claude Code sessions started here, for exact tool and subagent data.
    pub claude_hooks: bool,
    /// After a stop or a crash, start the agents again with their conversations.
    pub restore: bool,
    /// Command line of the default shell; empty means the system's.
    pub shell: Vec<String>,
    pub scrollback: usize,
    pub agents: Vec<Preset>,
}

impl Default for Config {
    fn default() -> Self {
        let preset = |name: &str, cmd: &[&str]| Preset { name: name.into(), command: cmd.iter().map(|s| s.to_string()).collect() };
        Config {
            prefix: "ctrl+b".into(),
            next: "ctrl+]".into(),
            fx: Fx::High,
            auto_calm: true,
            fps: 0,
            colors: Colors::Auto,
            force_dark: false,
            lang: Lang::Auto,
            intro: true,
            notify: Notify::Desktop,
            clipboard: true,
            claude_hooks: true,
            restore: true,
            shell: Vec::new(),
            scrollback: 10_000,
            agents: vec![preset("Claude Code", &["claude"]), preset("Codex", &["codex"]), preset("Shell", &[]), preset("Antigravity", &["agy"])],
        }
    }
}

impl Config {
    pub fn frame_rate(&self, fx: Fx) -> f32 {
        match (self.fps, fx) {
            (0, Fx::Off | Fx::Low) => 15.0,
            (0, Fx::High) => 30.0,
            (0, Fx::Max) => 60.0,
            (n, _) => n.clamp(5, 120) as f32,
        }
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn load(file: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => Config::parse(&text).map_err(|e| format!("{}:\n{e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_when_missing() {
        let c = Config::load(Path::new("/nonexistent/sng.toml")).unwrap();
        assert_eq!(c.prefix, "ctrl+b");
        assert_eq!(c.fx, Fx::High);
        assert!(c.claude_hooks);
        assert_eq!(c.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Claude Code", "Codex", "Shell", "Antigravity"]);
    }

    #[test]
    fn config_overrides_one_field() {
        let c = Config::parse("fx = \"max\"\n[[agents]]\nname = \"Gemini\"\ncommand = [\"gemini\"]\n").unwrap();
        assert_eq!(c.fx, Fx::Max);
        assert_eq!(c.fps, Config::default().fps);
        assert_eq!(c.agents.len(), 1);
        assert_eq!(c.agents[0].command, ["gemini"]);
    }

    #[test]
    fn the_example_shows_the_defaults() {
        for example in [include_str!("../config.example.toml"), include_str!("../config.example.ja.toml")] {
            assert_eq!(Config::parse(example), Ok(Config::default()));
            for (key, _) in toml::from_str::<toml::Table>(include_str!("../config.example.toml")).unwrap() {
                assert!(example.contains(&format!("\n{key} = ")) || key == "agents", "{key} is missing");
            }
        }
    }

    #[test]
    fn config_reports_bad_toml() {
        let e = Config::parse("fps = \"fast\"").unwrap_err();
        assert!(e.contains("fps"), "names the line at fault: {e}");
        assert!(Config::parse("prefx = \"ctrl+a\"").unwrap_err().contains("prefx"), "typos are not swallowed");
    }
}
