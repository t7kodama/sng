//! The few colors and signs that mean something, the same everywhere.
use crate::proto::{Color, Status};

pub type Rgb = (u8, u8, u8);

pub const CYAN: Rgb = (0, 229, 255);
pub const RED: Rgb = (255, 45, 85);
pub const GREEN: Rgb = (70, 255, 160);
pub const VIOLET: Rgb = (165, 130, 255);
pub const AMBER: Rgb = (255, 176, 32);
pub const SLATE: Rgb = (110, 130, 165);
pub const WHITE: Rgb = (235, 245, 255);

pub fn status_color(s: Status) -> Rgb {
    match s {
        Status::Working => CYAN,
        Status::Blocked => RED,
        Status::Done => GREEN,
        Status::Idle => SLATE,
        Status::Shell => VIOLET,
        Status::Exited => AMBER,
    }
}

/// Shape as well as color, for those who cannot tell the colors apart.
pub fn status_sign(s: Status) -> char {
    match s {
        Status::Working => '●',
        Status::Blocked => '▲',
        Status::Done => '◆',
        Status::Idle => '○',
        Status::Shell => '■',
        Status::Exited => '×',
    }
}

pub fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}
