//! Claude Code hooks: how we ask for them and what they tell us.
use serde::{Deserialize, Serialize};

/// The part of a hook call the server acts on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HookEvent {
    Prompt,
    ToolStart { name: String, detail: String },
    ToolEnd { ok: bool },
    NeedsHuman,
    SubagentStart { id: String, kind: String },
    SubagentStop { id: String },
    Stop,
    SessionEnd,
}
