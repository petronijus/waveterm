//! What a view draws: the visible rows as runs of equally styled text, with
//! every colour resolved.

use std::sync::Arc;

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
    Wavy,
}

/// How a run is drawn. Inverse, faint, invisible and selected are already
/// applied to the colours.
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
}

/// The visible grid. Rows are shared: one that did not change is the same
/// `Arc` as before, which is how a view knows its layout still holds.
#[derive(Debug, Clone, Default)]
pub struct Screen {
    pub columns: usize,
    pub rows: Vec<Arc<Row>>,
    pub cursor: Option<Cursor>,
    pub background: Rgb,
    /// Rows the viewport is scrolled back into history.
    pub scrolled_back: usize,
}

impl Screen {
    pub fn text(&self) -> String {
        let lines: Vec<_> = self.rows.iter().map(|row| row.text()).collect();
        lines.join("\n").trim_end().to_owned()
    }
}
