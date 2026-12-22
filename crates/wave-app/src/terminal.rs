//! A terminal pane: draws a [`wave_term::Screen`] and sends input back.

use std::ops::Range;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_term::{
    CursorShape, Event, KeyInput, MouseAction, MouseButton as TermButton, MouseInput, Notify, Rgb, Row, Screen,
    SelectionKind, Session, Size as GridSize, SpawnError, UnderlineStyle as TermUnderline,
};

use crate::{Copy, Paste};

const FONT_SIZE: Pixels = px(13.0);
const LINE_HEIGHT: f32 = 1.3;
const PADDING: Pixels = px(6.0);

#[cfg(target_os = "macos")]
const FONT_FAMILY: &str = "Menlo";
#[cfg(target_os = "windows")]
const FONT_FAMILY: &str = "Cascadia Mono";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const FONT_FAMILY: &str = "DejaVu Sans Mono";

/// What shells exit with after SIGHUP and SIGTERM.
const KILLED: [i32; 2] = [128 + 1, 128 + 15];

pub enum TerminalEvent {
    TitleChanged,
    Exited,
}

/// A row shaped for drawing, kept for as long as the row stays the same.
struct ShapedRow {
    row: Arc<Row>,
    runs: Vec<(usize, ShapedLine)>,
}

#[derive(Clone, Copy, PartialEq)]
struct Metrics {
    cell: Size<Pixels>,
    scale: f32,
}

pub struct TerminalView {
    session: Session,
    focus: FocusHandle,
    title: SharedString,
    font: Font,
    metrics: Option<Metrics>,
    screen: Screen,
    shaped: Vec<Option<ShapedRow>>,
    /// Where the grid was last drawn, in window coordinates.
    grid: Bounds<Pixels>,
    selecting: bool,
    /// Wheel movement not yet worth a whole row.
    wheel: Pixels,
    /// Text an input method is still composing.
    marked: Option<String>,
    _events: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    /// Open a session and the view it draws in.
    pub fn open(
        session: impl FnOnce(Notify) -> Result<Session, SpawnError>,
        cx: &mut App,
    ) -> Result<Entity<Self>, SpawnError> {
        let (sender, events) = unbounded();
        let notify = Arc::new(move |event| {
            // The view is gone when nobody receives.
            let _ = sender.unbounded_send(event);
        });
        let session = session(notify)?;
        Ok(cx.new(|cx| Self::new(session, events, cx)))
    }

    fn new(session: Session, mut events: UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Self {
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                    return;
                }
            }
        });
        Self {
            session,
            focus: cx.focus_handle(),
            title: "Terminal".into(),
            font: Font { features: FontFeatures::disable_ligatures(), ..font(FONT_FAMILY) },
            metrics: None,
            screen: Screen::default(),
            shaped: Vec::new(),
            grid: Bounds::default(),
            selecting: false,
            wheel: px(0.0),
            marked: None,
            _events: events,
        }
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Changed => cx.notify(),
            Event::Title(title) => {
                self.title = if title.is_empty() { "Terminal".into() } else { title.into() };
                cx.emit(TerminalEvent::TitleChanged);
            }
            Event::Bell => {}
            Event::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            // Ended by something else than its user, such as the computer
            // that shuts down: what it wrote stays.
            Event::Exited(code) if code < 0 || KILLED.contains(&code) => {
                self.title = format!("{} (ended)", self.title).into();
                cx.emit(TerminalEvent::TitleChanged);
            }
            Event::Exited(_) => cx.emit(TerminalEvent::Exited),
        }
    }

    /// Fit the grid to `bounds`, take the current screen and shape what
    /// changed in it.
    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        let metrics = measure(&self.font, window);
        if self.metrics != Some(metrics) {
            self.metrics = Some(metrics);
            self.shaped.clear();
        }
        self.grid = bounds;
        let cell = metrics.cell;
        self.session.resize(GridSize {
            columns: (bounds.size.width / cell.width).floor() as u16,
            rows: (bounds.size.height / cell.height).floor() as u16,
            cell_width: (cell.width * metrics.scale).as_f32() as u16,
            cell_height: (cell.height * metrics.scale).as_f32() as u16,
        });
        self.screen = self.session.screen();

        self.shaped.resize_with(self.screen.rows.len(), || None);
        for (slot, row) in self.shaped.iter_mut().zip(&self.screen.rows) {
            if slot.as_ref().is_none_or(|shaped| !Arc::ptr_eq(&shaped.row, row)) {
                *slot = Some(ShapedRow { row: Arc::clone(row), runs: shape(row, &self.font, cell.width, window) });
            }
        }
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let Some(Metrics { cell, .. }) = self.metrics else { return };
        let origin = self.grid.origin;
        let at = |row: usize, column: usize| origin + point(cell.width * column as f32, cell.height * row as f32);

        for (index, row) in self.screen.rows.iter().enumerate() {
            for run in &row.runs {
                if let Some(background) = run.style.bg {
                    let area = size(cell.width * run.columns as f32, cell.height);
                    window.paint_quad(fill(Bounds::new(at(index, run.column), area), color(background)));
                }
            }
        }
        for (index, shaped) in self.shaped.iter().enumerate() {
            for (column, line) in shaped.iter().flat_map(|shaped| &shaped.runs) {
                log_paint(line.paint(at(index, *column), cell.height, TextAlign::Left, None, window, cx));
            }
        }
        self.paint_cursor(at, cell, window, cx);
    }

    fn paint_cursor(
        &self,
        at: impl Fn(usize, usize) -> Point<Pixels>,
        cell: Size<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(cursor) = self.screen.cursor else { return };
        let origin = at(cursor.row, cursor.column);
        if let Some(marked) = &self.marked {
            let run = TextRun {
                len: marked.len(),
                font: self.font.clone(),
                color: color(cursor.color),
                background_color: Some(color(self.screen.background)),
                underline: Some(UnderlineStyle { thickness: px(1.0), color: None, wavy: false }),
                strikethrough: None,
            };
            let line = window.text_system().shape_line(marked.clone().into(), FONT_SIZE, &[run], None);
            log_paint(line.paint_background(origin, cell.height, TextAlign::Left, None, window, cx));
            log_paint(line.paint(origin, cell.height, TextAlign::Left, None, window, cx));
            return;
        }
        let under = self.screen.rows.get(cursor.row).and_then(|row| cell_at(row, cursor.column));
        let area = size(cell.width * under.as_ref().map_or(1, |(_, columns, _)| *columns) as f32, cell.height);
        let bounds = Bounds::new(origin, area);
        let shape = if self.focus.is_focused(window) { cursor.shape } else { CursorShape::HollowBlock };
        match shape {
            CursorShape::HollowBlock => {
                window.paint_quad(outline(bounds, color(cursor.color), BorderStyle::Solid));
            }
            CursorShape::Bar => {
                window.paint_quad(fill(Bounds::new(origin, size(px(2.0), cell.height)), color(cursor.color)));
            }
            CursorShape::Underline => {
                let origin = origin + point(px(0.0), cell.height - px(2.0));
                window.paint_quad(fill(Bounds::new(origin, size(area.width, px(2.0))), color(cursor.color)));
            }
            CursorShape::Block => {
                window.paint_quad(fill(bounds, color(cursor.color)));
                if let Some((text, _, style)) = under {
                    let run = TextRun {
                        len: text.len(),
                        font: styled(&self.font, &style),
                        color: color(self.screen.background),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(text.into(), FONT_SIZE, &[run], None);
                    log_paint(line.paint(origin, cell.height, TextAlign::Left, None, window, cx));
                }
            }
        }
    }

    /// The cell under a point of the window, clamped to the grid.
    fn cell_under(&self, position: Point<Pixels>) -> (usize, usize) {
        let Some(Metrics { cell, .. }) = self.metrics else { return (0, 0) };
        let offset = position - self.grid.origin;
        let index = |offset: Pixels, cell: Pixels, count: usize| {
            ((offset / cell).floor().max(0.0) as usize).min(count.saturating_sub(1))
        };
        (index(offset.y, cell.height, self.screen.rows.len()), index(offset.x, cell.width, self.screen.columns))
    }

    fn send_mouse(
        &self,
        action: MouseAction,
        button: Option<TermButton>,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) -> bool {
        let Some(metrics) = self.metrics else { return false };
        // Shift is how to select text in a program that takes the mouse.
        if modifiers.shift {
            return false;
        }
        let offset = (position - self.grid.origin) * metrics.scale;
        self.session.mouse(&MouseInput {
            action,
            button,
            modifiers: term_modifiers(modifiers),
            x: offset.x.as_f32(),
            y: offset.y.as_f32(),
        })
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.send_mouse(MouseAction::Press, term_button(event.button), event.position, event.modifiers) {
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let (row, column) = self.cell_under(event.position);
        let kind = match event.click_count {
            2 => SelectionKind::Word,
            3 => SelectionKind::Line,
            _ => SelectionKind::Cell,
        };
        self.session.start_selection(kind, row, column);
        self.selecting = true;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent) {
        if self.selecting {
            let (row, column) = self.cell_under(event.position);
            self.session.extend_selection(row, column);
        } else if self.grid.contains(&event.position) {
            let button = event.pressed_button.and_then(term_button);
            self.send_mouse(MouseAction::Move, button, event.position, event.modifiers);
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent) {
        if !std::mem::take(&mut self.selecting) && self.grid.contains(&event.position) {
            self.send_mouse(MouseAction::Release, term_button(event.button), event.position, event.modifiers);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, _: &mut Context<Self>) {
        let Some(Metrics { cell, .. }) = self.metrics else { return };
        self.wheel += event.delta.pixel_delta(cell.height).y;
        let rows = (self.wheel / cell.height).trunc() as i32;
        if rows == 0 {
            return;
        }
        self.wheel -= cell.height * rows as f32;
        let button = if rows > 0 { TermButton::WheelUp } else { TermButton::WheelDown };
        for _ in 0..rows.unsigned_abs() {
            if !self.send_mouse(MouseAction::Press, Some(button), event.position, event.modifiers) {
                return self.session.scroll(rows);
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Keystroke { modifiers, key, key_char } = &event.keystroke;
        if self.marked.is_some() || modifiers.platform {
            return;
        }
        // Text goes through the input method: dead keys, composition, AltGr
        // and Option characters all end up in `replace_text_in_range`.
        let option_text = cfg!(target_os = "macos") && modifiers.alt;
        let is_text = key_char.as_deref().is_some_and(|text| !text.chars().any(char::is_control));
        if is_text && (event.prefer_character_input || !modifiers.control && (!modifiers.alt || option_text)) {
            return;
        }
        let input = KeyInput {
            key: key.clone(),
            text: key_char.clone(),
            modifiers: term_modifiers(*modifiers),
            repeat: event.is_held,
        };
        if self.session.key(&input) {
            cx.stop_propagation();
        }
    }

    fn on_copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn on_paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.session.paste(&text);
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (prepared, painted) = (cx.entity(), cx.entity());
        div()
            .size_full()
            .p(PADDING)
            .bg(color(wave_term::Theme::default().background))
            .key_context("Terminal")
            .track_focus(&self.focus)
            .cursor_text()
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_paste))
            .on_key_down(cx.listener(Self::on_key))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(
                canvas(
                    move |bounds, window, cx| prepared.update(cx, |this, _| this.prepare(bounds, window)),
                    move |bounds, (), window, cx| {
                        let focus = painted.read(cx).focus.clone();
                        window.handle_input(&focus, ElementInputHandler::new(bounds, painted.clone()), cx);
                        // A selection goes on when the pointer leaves the pane.
                        let view = painted.downgrade();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase.bubble() {
                                let _ = view.update(cx, |this, _| this.on_mouse_move(event));
                            }
                        });
                        let view = painted.downgrade();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase.bubble() {
                                let _ = view.update(cx, |this, _| this.on_mouse_up(event));
                            }
                        });
                        painted.update(cx, |this, cx| this.paint(window, cx));
                    },
                )
                .size_full(),
            )
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        // An empty selection tells the system there is a place to type.
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.session.text(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the input method puts its candidates.
        let (cursor, metrics) = (self.screen.cursor?, self.metrics?);
        let offset = point(metrics.cell.width * cursor.column as f32, metrics.cell.height * cursor.row as f32);
        Some(Bounds::new(element.origin + offset, metrics.cell))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

/// A cell in whole device pixels, so that neighbouring backgrounds meet
/// without a seam.
fn measure(font: &Font, window: &Window) -> Metrics {
    let text = window.text_system();
    let advance = text.ch_advance(text.resolve_font(font), FONT_SIZE).unwrap_or(FONT_SIZE * 0.6);
    let scale = window.scale_factor();
    let whole = |length: Pixels| (length * scale).round().max(px(1.0)) / scale;
    Metrics { cell: size(whole(advance), whole(FONT_SIZE * LINE_HEIGHT)), scale }
}

fn shape(row: &Row, font: &Font, cell_width: Pixels, window: &Window) -> Vec<(usize, ShapedLine)> {
    row.runs
        .iter()
        .map(|run| {
            let style = &run.style;
            let text_run = TextRun {
                len: run.text.len(),
                font: styled(font, style),
                color: color(style.fg),
                background_color: None,
                underline: (style.underline != TermUnderline::None).then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(color(style.underline_color)),
                    wavy: style.underline == TermUnderline::Wavy,
                }),
                strikethrough: style
                    .strikethrough
                    .then(|| StrikethroughStyle { thickness: px(1.0), color: Some(color(style.fg)) }),
            };
            // A wide character stands alone and keeps its own width.
            let force = (run.text.chars().count() == run.columns).then_some(cell_width);
            let line = window.text_system().shape_line(run.text.clone().into(), FONT_SIZE, &[text_run], force);
            (run.column, line)
        })
        .collect()
}

fn styled(font: &Font, style: &wave_term::Style) -> Font {
    Font {
        weight: if style.bold { FontWeight::BOLD } else { font.weight },
        style: if style.italic { FontStyle::Italic } else { font.style },
        ..font.clone()
    }
}

/// The text of the cell at `column`, how many columns it takes, and its style.
fn cell_at(row: &Row, column: usize) -> Option<(String, usize, wave_term::Style)> {
    let run = row.runs.iter().find(|run| (run.column..run.column + run.columns).contains(&column))?;
    if run.text.chars().count() == run.columns {
        let c = run.text.chars().nth(column - run.column)?;
        return Some((c.to_string(), 1, run.style));
    }
    Some((run.text.clone(), run.columns, run.style))
}

fn log_paint(result: anyhow::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "text not painted");
    }
}

pub fn color(c: Rgb) -> Hsla {
    rgb(c.to_u32()).into()
}

fn term_modifiers(m: Modifiers) -> wave_term::Modifiers {
    wave_term::Modifiers { shift: m.shift, alt: m.alt, ctrl: m.control, platform: m.platform }
}

fn term_button(button: MouseButton) -> Option<TermButton> {
    match button {
        MouseButton::Left => Some(TermButton::Left),
        MouseButton::Middle => Some(TermButton::Middle),
        MouseButton::Right => Some(TermButton::Right),
        _ => None,
    }
}
