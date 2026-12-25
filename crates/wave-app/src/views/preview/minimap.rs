//! The whole text of the editor, small, at its right edge.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::*;

pub const WIDTH: Pixels = px(84.0);
/// Of a line, with the space below it.
const LINE: f32 = 2.0;
/// Of a character.
const CHARACTER: f32 = 1.0;
const MAX_COLUMNS: usize = 80;
const TAB: usize = 4;
/// Colours for more than this take too long.
const MAX_COLORED: usize = 2 * 1024 * 1024;

/// A piece of a line without spaces, in one colour.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    columns: Range<u16>,
    color: Option<Hsla>,
}

/// The text as runs of colour, line by line.
pub struct Minimap {
    lines: Vec<Vec<Run>>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
    blocks: Vec<Range<usize>>,
}

impl Minimap {
    /// For large files not on the interface's thread.
    pub fn new(text: &Rope, language: &str, theme: &Arc<HighlightTheme>) -> Self {
        let mut styles = Vec::new();
        if text.len() <= MAX_COLORED {
            let mut highlighter = SyntaxHighlighter::new(language);
            highlighter.update(None, text, None);
            styles = highlighter.styles(&(0..text.len()), &**theme);
        }
        let mut start = 0;
        let mut at = 0;
        let lines = text.iter_lines().map(|line| {
            let line = line.to_string();
            while styles.get(at).is_some_and(|(range, _)| range.end <= start) {
                at += 1;
            }
            let runs = runs(&line, start, &styles[at.min(styles.len())..]);
            start += line.len() + 1;
            runs
        });
        let lines = lines.collect();
        let blocks = blocks(text.iter_lines().map(|line| indentation(&line.to_string())));
        Self { lines, styles, blocks }
    }

    /// The lines that others are indented under, each with the last of those.
    pub fn blocks(&self) -> &[Range<usize>] {
        &self.blocks
    }

    /// The colours of a part of the text, from its start.
    pub fn styles(&self, range: Range<usize>) -> Vec<(Range<usize>, HighlightStyle)> {
        let first = self.styles.partition_point(|(styled, _)| styled.end <= range.start);
        let within = self.styles[first..].iter().take_while(|(styled, _)| styled.start < range.end);
        let cut = |styled: &Range<usize>| {
            styled.start.max(range.start) - range.start..styled.end.min(range.end) - range.start
        };
        within.map(|(styled, style)| (cut(styled), *style)).collect()
    }

    pub fn paint(&self, area: Bounds<Pixels>, strip: &Strip, colors: (Hsla, Hsla), window: &mut Window) {
        let (text, slider) = colors;
        let first = (strip.offset / LINE) as usize;
        let count = (f32::from(area.size.height) / LINE) as usize + 2;
        for (at, line) in self.lines.iter().enumerate().skip(first).take(count) {
            let y = at as f32 * LINE - strip.offset;
            for run in line {
                let x = f32::from(run.columns.start) * CHARACTER;
                let width = f32::from(run.columns.end - run.columns.start) * CHARACTER;
                let bounds = Bounds::new(area.origin + point(px(x + 2.0), px(y)), size(px(width), px(LINE - 0.75)));
                window.paint_quad(fill(bounds, run.color.unwrap_or(text).opacity(0.6)));
            }
        }
        let top = area.origin + point(px(0.0), px(strip.slider.start));
        let height = strip.slider.end - strip.slider.start;
        window.paint_quad(fill(Bounds::new(top, size(area.size.width, px(height))), slider));
    }
}

/// `None` for a line without text.
fn indentation(line: &str) -> Option<usize> {
    let text = line.trim_start();
    let width = |c| if c == '\t' { TAB } else { 1 };
    (!text.is_empty()).then(|| line[..line.len() - text.len()].chars().map(width).sum())
}

fn blocks(lines: impl Iterator<Item = Option<usize>>) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    // The lines above, each indented more than the one before it.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut last = 0;
    let mut close = |open: &mut Vec<(usize, usize)>, indentation: usize, last: usize| {
        while let Some((line, _)) = open.pop_if(|(_, above)| *above >= indentation) {
            if last > line {
                blocks.push(line..last);
            }
        }
    };
    for (line, indentation) in lines.enumerate() {
        let Some(indentation) = indentation else { continue };
        close(&mut open, indentation, last);
        open.push((line, indentation));
        last = line;
    }
    close(&mut open, 0, last);
    blocks
}

/// `styles` are those from the start of the line on; `start` is where it is in
/// the text.
fn runs(line: &str, start: usize, styles: &[(Range<usize>, HighlightStyle)]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut column = 0;
    let mut styles = styles.iter().peekable();
    for (at, c) in line.char_indices() {
        let width = if c == '\t' { TAB } else { 1 };
        if column + width > MAX_COLUMNS {
            break;
        }
        while styles.next_if(|(range, _)| range.end <= start + at).is_some() {}
        if !c.is_whitespace() {
            let color = styles.peek().filter(|(range, _)| range.start <= start + at).and_then(|(_, style)| style.color);
            let here = column as u16;
            match runs.last_mut() {
                Some(last) if last.columns.end == here && last.color == color => last.columns.end += 1,
                _ => runs.push(Run { columns: here..here + 1, color }),
            }
        }
        column += width;
    }
    runs
}

/// Where the text and the slider over it are. A text longer than the pane is
/// moved so far that both ends are reached together with the editor's.
#[derive(Debug, PartialEq)]
pub struct Strip {
    offset: f32,
    slider: Range<f32>,
    /// How much of the text the editor scrolls for one pixel of the slider.
    per_pixel: f32,
    height: f32,
    view: f32,
}

impl Strip {
    /// `top` is where the editor's view starts and `view` how much it shows, as
    /// parts of the whole text.
    pub fn new(lines: usize, pane: f32, top: f32, view: f32) -> Self {
        let height = lines as f32 * LINE;
        let view = view.clamp(0.0, 1.0);
        let last = 1.0 - view;
        let offset = if last > 0.0 { (height - pane).max(0.0) * (top / last).clamp(0.0, 1.0) } else { 0.0 };
        let start = top.clamp(0.0, last) * height - offset;
        let travel = height.min(pane) - view * height;
        let per_pixel = if travel > 0.0 { last / travel } else { 0.0 };
        Self { offset, slider: start..start + view * height, per_pixel, height, view }
    }

    /// Where these lines are, from the top of the pane.
    pub fn lines(&self, lines: &Range<usize>) -> Range<f32> {
        lines.start as f32 * LINE - self.offset..lines.end as f32 * LINE - self.offset
    }

    pub fn is_on_slider(&self, y: f32) -> bool {
        self.slider.contains(&y)
    }

    /// Where the view starts when the slider is dragged by `y`.
    pub fn dragged(&self, top: f32, y: f32) -> f32 {
        (top + y * self.per_pixel).clamp(0.0, 1.0 - self.view)
    }

    /// Where it starts to have the line at `y` in the middle.
    pub fn centered(&self, y: f32) -> f32 {
        ((y + self.offset) / self.height.max(1.0) - self.view / 2.0).clamp(0.0, 1.0 - self.view)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{HighlightStyle, red};

    use super::{Run, Strip, blocks, indentation, runs};

    #[test]
    fn lines_become_runs_of_colour() {
        let style = HighlightStyle { color: Some(red()), ..Default::default() };
        let found = runs("\tab cd", 10, &[(11..12, style)]);
        let run = |columns, color| Run { columns, color };
        assert_eq!(found, [run(4..5, Some(red())), run(5..6, None), run(7..9, None)]);
        assert_eq!(runs(&"x".repeat(500), 0, &[]), [run(0..80, None)]);
    }

    #[test]
    fn blocks_follow_the_indentation() {
        let text = "mod a {\n    fn b() {\n\n        c\n    }\n    d\n}\ne";
        let mut found = blocks(text.lines().map(indentation));
        found.sort_by_key(|block| block.start);
        assert_eq!(found, [0..5, 1..3]);
    }

    #[test]
    fn a_short_text_does_not_move() {
        let strip = Strip::new(100, 400.0, 0.5, 0.25);
        assert_eq!((strip.offset, strip.slider.clone()), (0.0, 100.0..150.0));
        assert!((strip.dragged(0.0, 150.0) - 0.75).abs() < 1e-5);
        assert_eq!(strip.centered(0.0), 0.0);
    }

    #[test]
    fn a_long_text_ends_with_the_pane() {
        let strip = Strip::new(1000, 400.0, 0.9, 0.1);
        assert!((strip.offset - 1600.0).abs() < 0.01);
        assert!((strip.slider.end - 400.0).abs() < 0.01, "{strip:?}");
        assert!((strip.centered(200.0) - 0.85).abs() < 1e-5);
    }
}
