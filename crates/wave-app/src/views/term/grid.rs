//! Draws a [`Screen`]: the text, what is behind and around it, images and the
//! cursor.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::*;
use wave_term::{
    Cursor, CursorShape, Layer, Picture, Placement, Rgb, Row, Screen, Size as GridSize, Style,
    UnderlineStyle as TermUnderline,
};

use super::boxes;

const MATCH: u32 = 0xffff00;
const CURRENT_MATCH: u32 = 0xff9632;
const MATCH_FILL: f32 = 0.25;

/// A row shaped for drawing, kept for as long as the row stays the same.
struct ShapedRow {
    row: Arc<Row>,
    runs: Vec<(usize, ShapedLine)>,
    boxes: Vec<(usize, char, Hsla)>,
}

#[derive(Clone, Copy, PartialEq)]
struct Metrics {
    cell: Size<Pixels>,
    scale: f32,
}

/// What lies over the screen and is not the program's.
#[derive(Default)]
pub struct Marks {
    /// What a search found, by visible row, and whether it is the current one.
    pub matches: Vec<(usize, Range<usize>, bool)>,
    /// The link under the pointer.
    pub link: Vec<(usize, Range<usize>)>,
}

/// How the cursor and what the user selected are drawn.
pub struct Look {
    pub selection: Hsla,
    /// Behind the text that an input method composes.
    pub background: Hsla,
    pub is_focused: bool,
    /// It blinks, and is in the dark half.
    pub hides_cursor: bool,
}

pub struct Grid {
    font: Font,
    /// Before the zoom of the window.
    base_size: Pixels,
    font_size: Pixels,
    metrics: Option<Metrics>,
    pub screen: Screen,
    shaped: Vec<ShapedRow>,
    pictures: Vec<(Arc<Picture>, Arc<RenderImage>)>,
    /// Where it was last drawn, in window coordinates.
    pub bounds: Bounds<Pixels>,
}

impl Grid {
    pub fn new(font: Font, font_size: f64) -> Self {
        Self {
            font,
            base_size: px(font_size as f32),
            font_size: px(font_size as f32),
            metrics: None,
            screen: Screen::default(),
            shaped: Vec::new(),
            pictures: Vec::new(),
            bounds: Bounds::default(),
        }
    }

    pub fn set_font(&mut self, font: Font, font_size: f64) {
        self.font = font;
        self.base_size = px(font_size as f32);
        self.metrics = None;
    }

    /// The grid that fits, or none while the pane has no real size: a program
    /// that hears of a tiny window draws everything anew, twice.
    pub fn fit(&mut self, bounds: Bounds<Pixels>, zoom: f32, window: &Window) -> Option<GridSize> {
        self.font_size = self.base_size * zoom;
        let metrics = measure(&self.font, self.font_size, window);
        if self.metrics != Some(metrics) {
            self.metrics = Some(metrics);
            self.shaped.clear();
        }
        self.bounds = bounds;
        let Metrics { cell, scale } = metrics;
        let columns = (bounds.size.width / cell.width).floor() as u16;
        let rows = (bounds.size.height / cell.height).floor() as u16;
        let device = |length: Pixels| (length * scale).as_f32().round() as u16;
        (columns >= 2 && rows >= 2).then(|| GridSize {
            columns,
            rows,
            cell_width: device(cell.width),
            cell_height: device(cell.height),
        })
    }

    /// Shapes what is new on this screen.
    pub fn take(&mut self, screen: Screen, window: &mut Window) {
        self.screen = screen;
        let Some(Metrics { cell, .. }) = self.metrics else { return };
        let mut old: Vec<_> = std::mem::take(&mut self.shaped).into_iter().map(Some).collect();
        let is_of = |shaped: &Option<ShapedRow>, row| shaped.as_ref().is_some_and(|old| Arc::ptr_eq(&old.row, row));
        self.shaped.reserve_exact(self.screen.rows.len());
        for (index, row) in self.screen.rows.iter().enumerate() {
            let is_same = old.get(index).is_some_and(|shaped| is_of(shaped, row));
            // Where it was before the screen scrolled.
            let at = if is_same { Some(index) } else { old.iter().position(|shaped| is_of(shaped, row)) };
            let shaped = at.and_then(|at| old[at].take());
            self.shaped.push(shaped.unwrap_or_else(|| shape(row, &self.font, self.font_size, cell.width, window)));
        }
        let shown = &self.screen.images;
        self.pictures.retain(|(picture, image)| {
            let is_shown = shown.iter().any(|placement| Arc::ptr_eq(&placement.picture, picture));
            if !is_shown {
                forget(image, window);
            }
            is_shown
        });
        for Placement { picture, .. } in shown {
            if !self.pictures.iter().any(|(known, _)| Arc::ptr_eq(known, picture))
                && let Some(image) = to_image(picture)
            {
                self.pictures.push((Arc::clone(picture), image));
            }
        }
    }

    /// The window keeps images until it is told otherwise.
    pub fn release(&mut self, window: &mut Window) {
        for (_, image) in self.pictures.drain(..) {
            forget(&image, window);
        }
    }

    pub fn cell(&self) -> Size<Pixels> {
        self.metrics.map_or(size(px(8.0), px(16.0)), |metrics| metrics.cell)
    }

    pub fn scale(&self) -> f32 {
        self.metrics.map_or(1.0, |metrics| metrics.scale)
    }

    pub fn origin_of(&self, row: usize, column: usize) -> Point<Pixels> {
        let cell = self.cell();
        self.bounds.origin + point(cell.width * column as f32, cell.height * row as f32)
    }

    fn area_of(&self, row: usize, columns: &Range<usize>) -> Bounds<Pixels> {
        let cell = self.cell();
        Bounds::new(self.origin_of(row, columns.start), size(cell.width * columns.len() as f32, cell.height))
    }

    /// The cell under a point of the window, clamped to the grid.
    pub fn cell_under(&self, position: Point<Pixels>) -> (usize, usize) {
        let cell = self.cell();
        let offset = position - self.bounds.origin;
        let index = |offset: Pixels, cell: Pixels, count: usize| {
            ((offset / cell).floor().max(0.0) as usize).min(count.saturating_sub(1))
        };
        (index(offset.y, cell.height, self.screen.rows.len()), index(offset.x, cell.width, self.screen.columns))
    }

    pub fn paint(&self, look: &Look, marks: &Marks, marked: Option<&str>, window: &mut Window, cx: &mut App) {
        let cell = self.cell();
        self.paint_images(Layer::BelowBackground, window);
        for (index, row) in self.screen.rows.iter().enumerate() {
            for run in &row.runs {
                if let Some(background) = run.style.bg {
                    let area = self.area_of(index, &(run.column..run.column + run.columns));
                    window.paint_quad(fill(area, color(background)));
                }
            }
            if let Some((first, last)) = row.selected {
                window.paint_quad(fill(self.area_of(index, &(first..last + 1)), look.selection));
            }
        }
        for (row, columns, is_current) in &marks.matches {
            let color: Hsla = rgb(if *is_current { CURRENT_MATCH } else { MATCH }).into();
            window.paint_quad(fill(self.area_of(*row, columns), color.opacity(MATCH_FILL)));
        }
        self.paint_images(Layer::BelowText, window);
        for (index, shaped) in self.shaped.iter().enumerate() {
            for (column, line) in &shaped.runs {
                let origin = self.origin_of(index, *column);
                log_paint(line.paint(origin, cell.height, TextAlign::Left, None, window, cx));
            }
            for (column, sign, color) in &shaped.boxes {
                boxes::paint(*sign, Bounds::new(self.origin_of(index, *column), cell), *color, self.scale(), window);
            }
            for run in &shaped.row.runs {
                self.paint_lines(self.area_of(index, &(run.column..run.column + run.columns)), &run.style, window);
            }
        }
        for (row, columns, is_current) in &marks.matches {
            let color: Hsla = rgb(if *is_current { CURRENT_MATCH } else { MATCH }).into();
            window.paint_quad(outline(self.area_of(*row, columns), color, BorderStyle::Solid));
        }
        for (row, columns) in &marks.link {
            let area = self.area_of(*row, columns);
            let line = self.line_width();
            let color = self.foreground_at(*row, columns.start);
            window.paint_quad(fill(self.line_below(area, line), color));
        }
        self.paint_images(Layer::AboveText, window);
        self.paint_cursor(look, marked, window, cx);
    }

    /// A line has one pixel for every ten or so of the text's height.
    fn line_width(&self) -> Pixels {
        let scale = self.scale();
        (self.font_size * scale / 14.0).round().max(px(1.0)) / scale
    }

    fn line_below(&self, area: Bounds<Pixels>, width: Pixels) -> Bounds<Pixels> {
        Bounds::new(point(area.left(), area.bottom() - width), size(area.size.width, width))
    }

    /// The lines that GPUI's text has not: a wave and a plain one it has.
    fn paint_lines(&self, area: Bounds<Pixels>, style: &Style, window: &mut Window) {
        let line = self.line_width();
        let below = self.line_below(area, line);
        let mut dashes = |length: Pixels, gap: Pixels, color: Hsla| {
            let mut x = below.left();
            while x < below.right() {
                let width = length.min(below.right() - x);
                window.paint_quad(fill(Bounds::new(point(x, below.top()), size(width, line)), color));
                x += length + gap;
            }
        };
        match style.underline {
            TermUnderline::Double => {
                let color = color(style.underline_color);
                window.paint_quad(fill(below, color));
                window.paint_quad(fill(below - point(px(0.0), line * 2.0), color));
            }
            TermUnderline::Dotted => dashes(line, line, color(style.underline_color)),
            TermUnderline::Dashed => dashes(line * 4.0, line * 2.0, color(style.underline_color)),
            // As xterm marks a link of a program.
            TermUnderline::None if style.is_link => dashes(line * 4.0, line * 2.0, color(style.fg)),
            _ => {}
        }
        if style.overline {
            window.paint_quad(fill(Bounds::new(area.origin, size(area.size.width, line)), color(style.fg)));
        }
    }

    fn foreground_at(&self, row: usize, column: usize) -> Hsla {
        let row = self.screen.rows.get(row);
        let run = row.and_then(|row| row.runs.iter().rfind(|run| run.column <= column));
        run.map_or(gpui_kit::white(), |run| color(run.style.fg))
    }

    fn paint_images(&self, layer: Layer, window: &mut Window) {
        let scale = self.scale();
        let cell = self.cell();
        let grid = size(cell.width * self.screen.columns as f32, cell.height * self.screen.rows.len() as f32);
        let grid = Bounds::new(self.bounds.origin, grid);
        for placement in self.screen.images.iter().filter(|placement| placement.layer == layer) {
            let picture = &placement.picture;
            let Some((_, image)) = self.pictures.iter().find(|(known, _)| Arc::ptr_eq(known, picture)) else {
                continue;
            };
            let (left, top, width, height) = placement.source;
            if width == 0 || height == 0 {
                continue;
            }
            let length = |device: f32| px(device / scale);
            let origin = self.bounds.origin + point(length(placement.x as f32), length(placement.y as f32));
            let area = Bounds::new(origin, size(length(placement.width as f32), length(placement.height as f32)));
            // GPUI wants to know where the whole picture would be.
            let (across, down) = (area.size.width / width as f32, area.size.height / height as f32);
            let whole = Bounds::new(
                area.origin - point(across * left as f32, down * top as f32),
                size(across * picture.width as f32, down * picture.height as f32),
            );
            let visible = area.intersect(&grid);
            if let Err(error) = window.paint_image(visible, whole, Corners::default(), Arc::clone(image), 0, false) {
                tracing::warn!(%error, "image not painted");
            }
        }
    }

    fn paint_cursor(&self, look: &Look, marked: Option<&str>, window: &mut Window, cx: &mut App) {
        let Some(cursor) = self.screen.cursor else { return };
        let origin = self.origin_of(cursor.row, cursor.column);
        let height = self.cell().height;
        if let Some(marked) = marked {
            let run = TextRun {
                len: marked.len(),
                font: self.font.clone(),
                color: color(cursor.color),
                background_color: Some(look.background),
                underline: Some(UnderlineStyle { thickness: px(1.0), color: None, wavy: false }),
                strikethrough: None,
            };
            let line = window.text_system().shape_line(marked.to_string().into(), self.font_size, &[run], None);
            log_paint(line.paint_background(origin, height, TextAlign::Left, None, window, cx));
            log_paint(line.paint(origin, height, TextAlign::Left, None, window, cx));
            return;
        }
        if look.hides_cursor {
            return;
        }
        let area = self.area_of(cursor.row, &(cursor.column..cursor.column + cursor.columns));
        let line = self.line_width() * 2.0;
        let shape = if look.is_focused { cursor.shape } else { CursorShape::HollowBlock };
        match shape {
            CursorShape::HollowBlock => {
                window.paint_quad(outline(area, color(cursor.color), BorderStyle::Solid));
            }
            CursorShape::Bar => {
                window.paint_quad(fill(Bounds::new(origin, size(line, height)), color(cursor.color)));
            }
            CursorShape::Underline => {
                window.paint_quad(fill(self.line_below(area, line), color(cursor.color)));
            }
            CursorShape::Block => {
                window.paint_quad(fill(area, color(cursor.color)));
                self.paint_text_in_cursor(cursor, area, window, cx);
            }
        }
    }

    fn paint_text_in_cursor(&self, cursor: Cursor, area: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let row = self.screen.rows.get(cursor.row);
        let Some((text, style)) = row.and_then(|row| text_at(row, cursor.column)) else { return };
        let background = color(self.screen.background);
        if let Some(sign) = text.chars().next().filter(|sign| boxes::is_drawn(*sign)) {
            return boxes::paint(sign, area, background, self.scale(), window);
        }
        let run = TextRun {
            len: text.len(),
            font: styled(&self.font, &style),
            color: background,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text.into(), self.font_size, &[run], None);
        log_paint(line.paint(area.origin, area.size.height, TextAlign::Left, None, window, cx));
    }
}

/// A cell in whole device pixels, so that neighbouring backgrounds meet
/// without a seam. As high as the font wants its lines.
fn measure(font: &Font, font_size: Pixels, window: &Window) -> Metrics {
    let text = window.text_system();
    let id = text.resolve_font(font);
    let advance = text.ch_advance(id, font_size).unwrap_or(font_size * 0.6);
    let height = text.ascent(id, font_size) + text.descent(id, font_size).abs();
    let scale = window.scale_factor();
    let least = px(1.0);
    let cell = size((advance * scale).round().max(least), (height * scale).ceil().max(least));
    Metrics { cell: cell.map(|length| length / scale), scale }
}

fn shape(row: &Arc<Row>, font: &Font, font_size: Pixels, cell_width: Pixels, window: &Window) -> ShapedRow {
    let mut boxes = Vec::new();
    let mut runs = Vec::new();
    for run in &row.runs {
        let style = &run.style;
        // One column each; a wide character stands alone and keeps its width.
        let is_plain = run.text.chars().count() == run.columns;
        let mut text = SharedString::from(run.text.clone());
        if is_plain && run.text.chars().any(boxes::is_drawn) {
            let signs = run.text.chars().enumerate().filter(|(_, sign)| boxes::is_drawn(*sign));
            boxes.extend(signs.map(|(index, sign)| (run.column + index, sign, color(style.fg))));
            text = run.text.replace(boxes::is_drawn, " ").into();
        }
        let is_lined = matches!(style.underline, TermUnderline::Straight | TermUnderline::Wavy);
        if text.trim().is_empty() && !is_lined && !style.strikethrough {
            continue;
        }
        let text_run = TextRun {
            len: text.len(),
            font: styled(font, style),
            color: color(style.fg),
            background_color: None,
            underline: is_lined.then(|| UnderlineStyle {
                thickness: px(1.0),
                color: Some(color(style.underline_color)),
                wavy: style.underline == TermUnderline::Wavy,
            }),
            strikethrough: style
                .strikethrough
                .then(|| StrikethroughStyle { thickness: px(1.0), color: Some(color(style.fg)) }),
        };
        let line = window.text_system().shape_line(text, font_size, &[text_run], is_plain.then_some(cell_width));
        runs.push((run.column, line));
    }
    ShapedRow { row: Arc::clone(row), runs, boxes }
}

fn styled(font: &Font, style: &Style) -> Font {
    Font {
        weight: if style.bold { FontWeight::BOLD } else { font.weight },
        style: if style.italic { FontStyle::Italic } else { font.style },
        ..font.clone()
    }
}

/// The text of the cell at `column`, and its style.
fn text_at(row: &Row, column: usize) -> Option<(String, Style)> {
    let run = row.runs.iter().find(|run| (run.column..run.column + run.columns).contains(&column))?;
    if run.text.chars().count() == run.columns {
        return Some((run.text.chars().nth(column - run.column)?.to_string(), run.style));
    }
    Some((run.text.clone(), run.style))
}

fn to_image(picture: &Picture) -> Option<Arc<RenderImage>> {
    let pixels = image::RgbaImage::from_raw(picture.width, picture.height, picture.pixels.clone())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

fn forget(image: &Arc<RenderImage>, window: &mut Window) {
    if let Err(error) = window.drop_image(Arc::clone(image)) {
        tracing::debug!(%error, "image kept");
    }
}

fn log_paint(result: anyhow::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "text not painted");
    }
}

pub fn color(c: Rgb) -> Hsla {
    rgb(c.to_u32()).into()
}
