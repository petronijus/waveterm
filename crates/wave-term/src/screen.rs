//! What a view draws: the visible rows as runs of equally styled text, with
//! every colour resolved.

use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// As `0xRRGGBB`.
    pub const fn to_u32(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }

    #[must_use]
    pub const fn dimmed(self) -> Self {
        Self { r: self.r / 3 * 2, g: self.g / 3 * 2, b: self.b / 3 * 2 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UnderlineStyle {
    #[default]
    None,
    Straight,
    Double,
    Wavy,
    Dotted,
    Dashed,
}

/// How a run is drawn. Inverse, faint and invisible are already applied to the
/// colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub fg: Rgb,
    /// `None` is the terminal's background: nothing to paint.
    pub bg: Option<Rgb>,
    pub underline: UnderlineStyle,
    pub underline_color: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub overline: bool,
    /// A program put an address behind the text (OSC 8).
    pub is_link: bool,
}

/// Neighbouring cells with the same style. A wide or combined character gets
/// a run of its own, so that a view placing runs by column never drifts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Run {
    pub column: usize,
    pub columns: usize,
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Row {
    pub runs: Vec<Run>,
    /// The first and the last selected column.
    pub selected: Option<(usize, usize)>,
}

impl Row {
    pub fn text(&self) -> String {
        let mut text = String::new();
        let mut column = 0;
        for run in &self.runs {
            text.extend(std::iter::repeat_n(' ', run.column.saturating_sub(column)));
            text.push_str(&run.text);
            column = run.column + run.columns;
        }
        text.truncate(text.trim_end().len());
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    HollowBlock,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    pub columns: usize,
    pub shape: CursorShape,
    pub color: Rgb,
    pub blinks: bool,
}

/// The pixels of an image, as blue, green, red and alpha. A changed image is
/// another `Arc`.
#[derive(PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// Below the colours behind the text.
    BelowBackground,
    BelowText,
    AboveText,
}

/// A part of an image on the grid, in the units of [`crate::Size`]'s cells,
/// from the grid's top left. It may begin above it or end below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub picture: Arc<Picture>,
    pub layer: Layer,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// What of the picture is shown: left, top, width and height.
    pub source: (u32, u32, u32, u32),
}

/// The visible grid. Rows are shared: one that did not change is the same
/// `Arc` as before, which is how a view knows its layout still holds.
#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub columns: usize,
    pub rows: Vec<Arc<Row>>,
    pub cursor: Option<Cursor>,
    pub background: Rgb,
    /// Rows above and below the visible ones too.
    pub total: usize,
    /// The first visible row, counted from the oldest.
    pub top: usize,
    /// In the order to draw them in.
    pub images: Vec<Placement>,
    /// When an animated image shows its next frame.
    pub next_frame: Option<Duration>,
}

impl Screen {
    /// Rows the viewport is scrolled back into history.
    pub fn scrolled_back(&self) -> usize {
        self.total.saturating_sub(self.top + self.rows.len())
    }

    pub fn text(&self) -> String {
        let lines: Vec<_> = self.rows.iter().map(|row| row.text()).collect();
        lines.join("\n").trim_end().to_owned()
    }
}
