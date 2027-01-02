//! What the server and its clients say to each other, and how it is framed.
use crate::hooks::HookEvent;
use crate::layout::{Dir, Node};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::PathBuf;

/// Bumped on every incompatible change; client and server must match exactly.
pub const VERSION: u32 = 3;
/// No legitimate message comes near this; anything larger is a broken peer.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

pub type PaneId = u32;
pub type TabId = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Color {
    #[default]
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

/// Text attributes, as bits.
pub mod attr {
    pub const BOLD: u16 = 1;
    pub const DIM: u16 = 1 << 1;
    pub const ITALIC: u16 = 1 << 2;
    pub const UNDERLINE: u16 = 1 << 3;
    pub const REVERSE: u16 = 1 << 4;
    pub const HIDDEN: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const UNDERCURL: u16 = 1 << 7;
    /// Not a look: on the last cell of a row, the text goes on in the next row.
    pub const WRAPPED: u16 = 1 << 8;
    /// Not a look either: an empty column left because a wide character did not fit.
    pub const PAD: u16 = 1 << 9;
}

/// One terminal cell. The right half of a wide character is a cell with `ch == '\0'`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cell {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
    /// Combining characters stacked on `ch`.
    pub extra: Option<Box<str>>,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', fg: Color::Default, bg: Color::Default, attrs: 0, extra: None }
    }
}

/// A row without its trailing blank cells.
pub type Row = Vec<Cell>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// An agent is busy.
    Working,
    /// An agent waits for the human. Always the loudest thing on screen.
    Blocked,
    /// An agent finished and nobody has looked yet.
    Done,
    /// An agent waits for its next prompt.
    Idle,
    /// Not a known agent: an ordinary terminal.
    Shell,
    Exited,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Claude,
    Codex,
    Other,
    // At the end: a server from before the last update means the others by their position.
    Agy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subagent {
    pub id: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub id: PaneId,
    pub tab: TabId,
    pub name: String,
    pub kind: Kind,
    pub title: String,
    /// What the session is about, if its title says so.
    pub topic: String,
    pub cwd: String,
    pub argv: Vec<String>,
    pub status: Status,
    /// How long the pane has been in `status`.
    pub since_ms: u64,
    pub age_ms: u64,
    pub exit_code: Option<i32>,
    /// The tool in use and what it is used on, when hooks tell us.
    pub tool: Option<(String, String)>,
    pub subagents: Vec<Subagent>,
    /// What the agent said or asked last, in one line; empty if nobody told us.
    pub gist: String,
    pub cpu: f32,
    pub mem: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabInfo {
    pub id: TabId,
    pub root: Node,
    pub focus: PaneId,
    pub zoom: Option<PaneId>,
    /// How many clients show it to someone right now.
    pub viewers: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub panes: Vec<PaneInfo>,
    pub tabs: Vec<TabInfo>,
}

/// Terminal modes a client needs in order to encode input for a pane.
pub mod mode {
    pub const APP_CURSOR: u32 = 1;
    pub const BRACKETED_PASTE: u32 = 1 << 1;
    pub const MOUSE_CLICK: u32 = 1 << 2;
    pub const MOUSE_DRAG: u32 = 1 << 3;
    pub const MOUSE_MOTION: u32 = 1 << 4;
    pub const MOUSE_SGR: u32 = 1 << 5;
    pub const ALT_SCREEN: u32 = 1 << 6;
    pub const ALT_SCROLL: u32 = 1 << 7;
    pub const FOCUS: u32 = 1 << 8;
    pub const KITTY_DISAMBIGUATE: u32 = 1 << 9;
    pub const KITTY_ALL_KEYS: u32 = 1 << 10;
    pub const MOUSE_ANY: u32 = MOUSE_CLICK | MOUSE_DRAG | MOUSE_MOTION;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    /// Hidden cursors still have a position: input methods anchor to it.
    pub visible: bool,
    pub shape: CursorShape,
}

/// The rows of a pane that changed since the last update sent to this client.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScreenUpdate {
    pub pane: PaneId,
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<(u16, Row)>,
    pub cursor: Cursor,
    pub modes: u32,
    /// Lines scrolled back from the live bottom, out of `history`.
    pub offset: u32,
    pub history: u32,
}

/// Output of one pane since the previous beat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Beat {
    pub pane: PaneId,
    /// Printable characters written.
    pub chars: u32,
    /// Some of those characters.
    pub sample: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Spawned { name: String },
    ToolStart { name: String, detail: String },
    ToolFailed,
    SubagentStart { kind: String },
    SubagentStop,
    Prompted,
    Blocked,
    Done,
    Exited { code: i32 },
    Closed,
    Bell,
    Clipboard(String),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SpawnSpec {
    /// Empty means the default shell.
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub name: Option<String>,
    /// Split this pane instead of opening a new tab.
    pub split: Option<(PaneId, Dir)>,
    /// The environment of whoever asked, so agents see the PATH and keys of that shell.
    pub env: Vec<(String, String)>,
    /// Keep the arguments out of the record on the disk.
    pub private: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    // These two keep their place and shape in every version.
    Hello { version: u32 },
    Stop,
    /// Start receiving state, screens and events.
    Attach,
    /// What the client shows: a tab, or nothing but the top screen. The size is the area
    /// tabs get either way, so new panes start out right.
    /// A `peek` shows a tab without marking it as seen: going through the waiting ones, a
    /// finished agent stays in line until it has been dealt with. `away`: the window does
    /// not have the focus, so nobody is typing there.
    View { tab: Option<TabId>, cols: u16, rows: u16, peek: bool, away: bool },
    Input { pane: PaneId, data: Vec<u8> },
    /// Pastes a text into each pane and submits it. Agents that show a dialog are left out,
    /// because there it would be an answer, and so is everything that is no agent. The
    /// reply is `Prompted`.
    Prompt { panes: Vec<PaneId>, text: String },
    /// Like `Input`, but not something the human did on purpose: pointer motion, focus.
    Report { pane: PaneId, data: Vec<u8> },
    /// Positive scrolls back into history.
    Scroll { pane: PaneId, lines: i32 },
    ScrollToBottom { pane: PaneId },
    Spawn(SpawnSpec),
    Restart { pane: PaneId },
    Kill { pane: PaneId },
    Rename { pane: PaneId, name: String },
    Focus { pane: PaneId },
    Zoom { pane: PaneId },
    Ratio { tab: TabId, path: Vec<bool>, ratio: f32 },
    /// The human has seen this pane; `Done` becomes `Idle`.
    Seen { pane: PaneId },
    List,
    Hook { pane: PaneId, event: HookEvent },
    // New messages go to the end: a server that does not know them only hangs up on them.
    /// The conversation a Claude is having, or none after it has been cleared.
    Conversation { pane: PaneId, id: Option<String> },
    /// What the server says from now on is for a reader of this language.
    Language { japanese: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome { version: u32, pid: u32 },
    State(State),
    Screen(ScreenUpdate),
    Beat(Vec<Beat>),
    Event { pane: PaneId, event: Event },
    Spawned { pane: PaneId, tab: TabId },
    /// Who got an instruction, who has it in the input line but not submitted, because a
    /// question came up right then, and who was left out.
    Prompted { sent: Vec<PaneId>, held: Vec<PaneId>, left: Vec<PaneId> },
    Ok,
    Error(String),
    Bye,
}

/// Writes one length-prefixed message.
pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = postcard::to_stdvec(msg).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        // The other side would hang up over it.
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("message of {} bytes", body.len())));
    }
    let mut frame = Vec::with_capacity(body.len() + 4);
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    w.write_all(&frame)?;
    w.flush()
}

/// Reads one message; `Ok(None)` is a clean end of stream between messages.
pub fn read_msg<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {len} bytes")));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    postcard::from_bytes(&body).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msg_roundtrip() {
        let cell = Cell { ch: '語', fg: Color::Rgb(1, 2, 3), attrs: attr::BOLD, extra: Some("\u{3099}".into()), ..Cell::default() };
        let out = vec![
            ServerMsg::Welcome { version: VERSION, pid: 7 },
            ServerMsg::Screen(ScreenUpdate { pane: 1, cols: 2, rows: 1, lines: vec![(0, vec![cell])], ..Default::default() }),
            ServerMsg::Event { pane: 1, event: Event::ToolStart { name: "Edit".into(), detail: "a.rs".into() } },
            ServerMsg::Beat(vec![Beat { pane: 1, chars: 3, sample: "abc".into() }]),
        ];
        let mut buf = Vec::new();
        for m in &out {
            write_msg(&mut buf, m).unwrap();
        }
        let mut r = &buf[..];
        for m in out {
            assert_eq!(read_msg::<ServerMsg>(&mut r).unwrap(), Some(m));
        }
        assert_eq!(read_msg::<ServerMsg>(&mut r).unwrap(), None);
    }

    #[test]
    fn a_server_from_before_an_update_is_understood() {
        let kinds = [Kind::Claude, Kind::Codex, Kind::Other, Kind::Agy];
        assert_eq!(kinds.map(|k| postcard::to_stdvec(&k).unwrap()), [[0], [1], [2], [3]]);
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let mut r: &[u8] = &[0xff, 0xff, 0xff, 0xff, 0, 0];
        assert_eq!(read_msg::<ClientMsg>(&mut r).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn nobody_sends_what_nobody_accepts() {
        let mut buf = Vec::new();
        let huge = ServerMsg::Error("x".repeat(MAX_FRAME + 1));
        assert_eq!(write_msg(&mut buf, &huge).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(buf.is_empty(), "the stream stays usable");
    }

    #[test]
    fn truncated_and_garbage_frames_are_errors() {
        let mut buf = Vec::new();
        write_msg(&mut buf, &ClientMsg::List).unwrap();
        write_msg(&mut buf, &ClientMsg::Rename { pane: 1, name: "x".into() }).unwrap();
        let mut r = &buf[..buf.len() - 1];
        assert_eq!(read_msg::<ClientMsg>(&mut r).unwrap(), Some(ClientMsg::List));
        assert!(read_msg::<ClientMsg>(&mut r).is_err());
        let mut garbage: &[u8] = &[2, 0, 0, 0, 0xee, 0xee];
        assert!(read_msg::<ClientMsg>(&mut garbage).is_err());
    }
}
