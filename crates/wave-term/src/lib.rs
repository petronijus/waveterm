//! A terminal session without a user interface: Ghostty's emulator
//! (`libghostty-vt`), a PTY (ConPTY on Windows), and the [`Screen`] a view
//! draws.

mod buffer;
mod emulator;
mod image;
mod input;
mod scanner;
mod screen;
mod session;
mod shell;
mod sixel;

pub use buffer::{Hyperlink, Query, Span, tidy_selection};
pub use emulator::{Match, SelectionKind, Snapshot};
pub use input::{KeyInput, Modifiers, MouseAction, MouseButton, MouseInput};
pub use screen::{Cursor, CursorShape, Layer, Picture, Placement, Rgb, Row, Run, Screen, Style, UnderlineStyle};
pub use session::{Feed, Lines, Link, Notify, Session, SpawnError, SpawnOptions};
pub use shell::{ShellEvent, ShellInfo};

/// The grid, and one cell's size in the pixels programs are told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { columns: 80, rows: 24, cell_width: 8, cell_height: 17 }
    }
}

impl Size {
    /// With a single row, Ghostty loses the place of the cursor when the grid
    /// grows again, and what comes next is written over the old text.
    fn clamped(self) -> Self {
        Self {
            columns: self.columns.max(2),
            rows: self.rows.max(2),
            cell_width: self.cell_width.max(1),
            cell_height: self.cell_height.max(1),
        }
    }

    fn pack(self) -> u64 {
        u64::from(self.columns)
            | u64::from(self.rows) << 16
            | u64::from(self.cell_width) << 32
            | u64::from(self.cell_height) << 48
    }

    fn unpack(bits: u64) -> Self {
        Self {
            columns: bits as u16,
            rows: (bits >> 16) as u16,
            cell_width: (bits >> 32) as u16,
            cell_height: (bits >> 48) as u16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

impl Theme {
    /// Light text on something darker.
    pub(crate) fn is_dark(&self) -> bool {
        let brightness = |c: Rgb| 2126 * u32::from(c.r) + 7152 * u32::from(c.g) + 722 * u32::from(c.b);
        brightness(self.background) < brightness(self.foreground)
    }
}

impl Default for Theme {
    fn default() -> Self {
        const fn c(hex: u32) -> Rgb {
            Rgb::new((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
        }
        Self {
            foreground: c(0xd3d7cf),
            background: c(0x111318),
            cursor: c(0x58c142),
            ansi: [
                c(0x2a2e36),
                c(0xe5534b),
                c(0x58c142),
                c(0xd9a441),
                c(0x4f9cf0),
                c(0xb87fe0),
                c(0x39b8b0),
                c(0xc3c8cf),
                c(0x5c6470),
                c(0xff7b72),
                c(0x7ee06a),
                c(0xf2c55c),
                c(0x79b8ff),
                c(0xd2a8ff),
                c(0x62d9d1),
                c(0xffffff),
            ],
        }
    }
}

/// How the terminal behaves, besides its colours. The defaults are Wave's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Rows kept above the visible ones.
    pub scrollback: usize,
    /// Until a program asks for another.
    pub cursor: CursorShape,
    pub cursor_blinks: bool,
    /// Whether programs learn what is pasted and what is typed.
    pub bracketed_paste: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { scrollback: 2000, cursor: CursorShape::Block, cursor_blinks: false, bracketed_paste: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The screen changed; take it with [`Session::screen`].
    Changed,
    Title(String),
    Bell,
    /// The program asks for this text on the clipboard (OSC 52).
    Copy(String),
    /// The shell is in another directory.
    Directory(String),
    Shell(ShellEvent),
    /// The program ended, with its exit code.
    Exited(i32),
}
