//! Ghostty's terminal (`libghostty-vt`) turned into a [`Screen`]. Nothing
//! outside this crate names `libghostty_vt`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use libghostty_vt::Terminal;
use libghostty_vt::render::{CellIteration, CellIterator, CursorVisualStyle, Dirty, RenderState, RowIterator};
use libghostty_vt::screen::{CellWide, TrackedGridRef};
use libghostty_vt::selection::{FormatOptions, Order, SelectLineOptions, SelectWordOptions, Selection};
use libghostty_vt::style::{Palette, RgbColor, StyleColor, Underline};
use libghostty_vt::terminal::{ClipboardLocation, Mode, Point, PointCoordinate, ScrollViewport, SizeReportSize};
use libghostty_vt::{key, mouse, paste};
use parking_lot::Mutex;

use crate::input::{KeyInput, MouseInput};
use crate::screen::{Cursor, CursorShape, Rgb, Row, Run, Screen, Style, UnderlineStyle};
use crate::{Event, Size, Theme};

const SCROLLBACK_LINES: usize = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Cell,
    Word,
    Line,
}

struct Anchor {
    at: TrackedGridRef,
    kind: SelectionKind,
}

pub(crate) struct Emulator {
    term: Terminal<'static, 'static>,
    render: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    keys: key::Encoder<'static>,
    mouse: mouse::Encoder<'static>,
    size: Size,
    /// `size` for the size reports Ghostty asks for from inside `vt_write`.
    reported: Arc<AtomicU64>,
    theme: Theme,
    /// What Ghostty's callbacks reported since the last `advance`.
    pending: Arc<Mutex<Vec<Event>>>,
    replies: Arc<Mutex<Vec<u8>>>,
    anchor: Option<Anchor>,
    screen: Screen,
}

// SAFETY: the bindings mark every type `!Send` because the C API reserves the
// right to keep thread-local state. At the Ghostty commit pinned by the root
// Cargo.toml (re-check on every bump) lib-vt has none: `threadlocal` appears
// only in the OpenGL renderer and the crash reporter, which are not part of
// it. An `Emulator` is used by one thread at a time, behind the session's
// mutex, and its callbacks capture only `Arc`s of a mutex or an atomic.
unsafe impl Send for Emulator {}

impl Emulator {
    pub(crate) fn new(size: Size, theme: Theme) -> Result<Self, libghostty_vt::Error> {
        let size = size.clamped();
        let mut term = Terminal::new(size.columns, size.rows)?;
        term.set_scrollback_max_bytes(None)?;
        term.set_scrollback_max_lines(Some(SCROLLBACK_LINES))?;
        term.resize(size.columns, size.rows, size.cell_width.into(), size.cell_height.into())?;

        let pending: Arc<Mutex<Vec<Event>>> = Arc::default();
        let replies: Arc<Mutex<Vec<u8>>> = Arc::default();
        let reported = Arc::new(AtomicU64::new(size.pack()));
        Self::wire(&mut term, &pending, &replies, &reported)?;

        let rgb = |c: Rgb| RgbColor { r: c.r, g: c.g, b: c.b };
        let mut palette = term.default_color_palette()?;
        for (slot, color) in palette.0.iter_mut().zip(theme.ansi) {
            *slot = rgb(color);
        }
        term.set_default_color_palette(Some(Palette(palette.0)))?;
        term.set_default_fg_color(Some(rgb(theme.foreground)))?;
        term.set_default_bg_color(Some(rgb(theme.background)))?;
        term.set_default_cursor_color(Some(rgb(theme.cursor)))?;

        Ok(Self {
            term,
            render: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            keys: key::Encoder::new()?,
            mouse: mouse::Encoder::new()?,
            size,
            reported,
            theme,
            pending,
            replies,
            anchor: None,
            screen: Screen::default(),
        })
    }

    fn wire(
        term: &mut Terminal<'static, 'static>,
        pending: &Arc<Mutex<Vec<Event>>>,
        replies: &Arc<Mutex<Vec<u8>>>,
        reported: &Arc<AtomicU64>,
    ) -> Result<(), libghostty_vt::Error> {
        let size = Arc::clone(reported);
        term.on_size(move |_| {
            let size = Size::unpack(size.load(Ordering::Relaxed));
            Some(SizeReportSize {
                rows: size.rows,
                columns: size.columns,
                cell_width: size.cell_width.into(),
                cell_height: size.cell_height.into(),
            })
        })?;
        term.on_xtversion(|_| Some(concat!("waveterm-next ", env!("CARGO_PKG_VERSION"))))?;
        let out = Arc::clone(replies);
        term.on_pty_write(move |_, bytes: &[u8]| out.lock().extend_from_slice(bytes))?;
        let events = Arc::clone(pending);
        term.on_title_changed(move |term| {
            let title = term.title().map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_default();
            events.lock().push(Event::Title(title));
        })?;
        let events = Arc::clone(pending);
        term.on_bell(move |_| events.lock().push(Event::Bell))?;
        let events = Arc::clone(pending);
        term.on_clipboard_write(move |_, write| {
            if matches!(write.location(), ClipboardLocation::Selection) {
                return;
            }
            for content in write.contents() {
                if content.mime.starts_with(b"text/plain") {
                    events.lock().push(Event::Copy(String::from_utf8_lossy(content.data).into_owned()));
                }
            }
        })?;
        Ok(())
    }

    /// Feed program output in; what the program is owed back goes to `replies`.
    pub(crate) fn advance(&mut self, bytes: &[u8], replies: &mut Vec<u8>, events: &mut Vec<Event>) {
        self.term.vt_write(bytes);
        replies.append(&mut self.replies.lock());
        events.append(&mut self.pending.lock());
    }

    pub(crate) fn resize(&mut self, size: Size) -> bool {
        let size = size.clamped();
        if size == self.size {
            return false;
        }
        self.size = size;
        self.reported.store(size.pack(), Ordering::Relaxed);
        if let Err(error) = self.term.resize(size.columns, size.rows, size.cell_width.into(), size.cell_height.into()) {
            tracing::warn!(?error, ?size, "resize refused");
        }
        true
    }

    /// The screen as it is now. Unchanged rows keep their `Arc`. While a
    /// program holds the screen (synchronized output, DEC mode 2026) this is
    /// the screen from before.
    pub(crate) fn screen(&mut self) -> Screen {
        if !self.term.mode(Mode::SYNC_OUTPUT).unwrap_or(false)
            && let Err(error) = self.refresh()
        {
            tracing::warn!(?error, "reading the screen failed");
        }
        self.screen.clone()
    }

    /// End a synchronized update its program never ended.
    pub(crate) fn release_hold(&mut self) {
        let _ = self.term.set_mode(Mode::SYNC_OUTPUT, false);
    }

    pub(crate) fn is_held(&self) -> bool {
        self.term.mode(Mode::SYNC_OUTPUT).unwrap_or(false)
    }

    fn refresh(&mut self) -> Result<(), libghostty_vt::Error> {
        let snapshot = self.render.update(&self.term)?;
        let colors = snapshot.colors()?;
        let (columns, lines) = (usize::from(self.size.columns), usize::from(self.size.rows));
        let background = rgb(colors.background);
        let reshaped =
            self.screen.columns != columns || self.screen.rows.len() != lines || self.screen.background != background;
        if reshaped {
            self.screen.columns = columns;
            self.screen.rows = vec![Arc::default(); lines];
            self.screen.background = background;
        }
        let dirty = snapshot.dirty()?;
        if reshaped || dirty != Dirty::Clean {
            let mut rows = self.rows.update(&snapshot)?;
            let mut line = 0;
            while line < lines
                && let Some(row) = rows.next()
            {
                if reshaped || dirty == Dirty::Full || row.dirty()? {
                    let selected = row.selection()?.map(|s| (usize::from(s.start_x), usize::from(s.end_x)));
                    let mut cells = self.cells.update(row)?;
                    let mut built = RowBuilder::default();
                    let mut column = 0;
                    while column < columns
                        && let Some(cell) = cells.next()
                    {
                        let selected = selected.is_some_and(|(from, to)| (from..=to).contains(&column));
                        built.push(column, cell, &colors.palette, rgb(colors.foreground), background, selected)?;
                        column += 1;
                    }
                    let built = built.finish();
                    if *self.screen.rows[line] != built {
                        self.screen.rows[line] = Arc::new(built);
                    }
                    row.set_dirty(false)?;
                }
                line += 1;
            }
            snapshot.set_dirty(Dirty::Clean)?;
        }
        self.screen.cursor = match snapshot.cursor_viewport()? {
            Some(at) if snapshot.cursor_visible()? => Some(Cursor {
                row: at.y.into(),
                column: at.x.into(),
                columns: 1,
                shape: match snapshot.cursor_visual_style()? {
                    CursorVisualStyle::BlockHollow => CursorShape::HollowBlock,
                    CursorVisualStyle::Underline => CursorShape::Underline,
                    CursorVisualStyle::Bar => CursorShape::Bar,
                    _ => CursorShape::Block,
                },
                color: colors.cursor.map_or(self.theme.cursor, rgb),
            }),
            _ => None,
        };
        let bar = self.term.scrollbar()?;
        self.screen.scrolled_back = bar.total.saturating_sub(bar.offset + bar.len) as usize;
        Ok(())
    }

    /// The bytes a key press sends to the program, by the modes it has set.
    pub(crate) fn encode_key(&mut self, input: &KeyInput) -> Vec<u8> {
        let mut out = Vec::new();
        self.keys.set_options_from_terminal(&self.term);
        // A view that lets Option type characters sends those as text.
        self.keys.set_macos_option_as_alt(key::OptionAsAlt::True);
        if let Err(error) = input.to_event().and_then(|event| self.keys.encode_to_vec(&event, &mut out)) {
            tracing::warn!(?error, "key not encoded");
        }
        out
    }

    /// The bytes a mouse event sends, empty when the program does not listen.
    pub(crate) fn encode_mouse(&mut self, input: &MouseInput) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.wants_mouse() {
            return out;
        }
        self.mouse.set_options_from_terminal(&self.term);
        let (width, height) = (u32::from(self.size.cell_width), u32::from(self.size.cell_height));
        self.mouse.set_size(mouse::EncoderSize {
            screen_width: width * u32::from(self.size.columns),
            screen_height: height * u32::from(self.size.rows),
            cell_width: width,
            cell_height: height,
            padding_top: 0,
            padding_bottom: 0,
            padding_right: 0,
            padding_left: 0,
        });
        self.mouse.set_any_button_pressed(input.button.is_some());
        if let Err(error) = input.to_event().and_then(|event| self.mouse.encode_to_vec(&event, &mut out)) {
            tracing::warn!(?error, "mouse event not encoded");
        }
        out
    }

    pub(crate) fn wants_mouse(&self) -> bool {
        self.term.is_mouse_tracking().unwrap_or(false)
    }

    /// Whether the wheel moves the program (a pager on the alternate screen)
    /// and not the history.
    pub(crate) fn wheel_sends_arrows(&self) -> bool {
        let on = |mode| self.term.mode(mode).unwrap_or(false);
        (on(Mode::ALT_SCREEN_SAVE) || on(Mode::ALT_SCREEN) || on(Mode::ALT_SCREEN_LEGACY)) && on(Mode::ALT_SCROLL)
    }

    pub(crate) fn encode_paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        let mut data = text.as_bytes().to_vec();
        let mut out = vec![0; data.len() + 16];
        match paste::encode(&mut data, bracketed, &mut out) {
            Ok(written) => out.truncate(written),
            Err(error) => {
                tracing::warn!(?error, "paste not encoded");
                out.clear();
            }
        }
        out
    }

    /// Positive scrolls back into history.
    pub(crate) fn scroll(&mut self, rows: i32) {
        self.term.scroll_viewport(ScrollViewport::Delta(-(rows as isize)));
    }

    pub(crate) fn scroll_to_bottom(&mut self) {
        self.term.scroll_viewport(ScrollViewport::Bottom);
    }

    pub(crate) fn start_selection(&mut self, kind: SelectionKind, row: usize, column: usize) {
        let point = self.viewport(row, column);
        self.anchor = self.term.track_grid_ref(point).ok().map(|at| Anchor { at, kind });
        let _ = self.term.set_selection(None);
        if kind != SelectionKind::Cell {
            self.extend_selection(row, column);
        }
    }

    pub(crate) fn extend_selection(&mut self, row: usize, column: usize) {
        let selection = self.selection_to(row, column);
        let _ = self.term.set_selection(selection.as_ref());
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let options = FormatOptions::new().with_unwrap(true).with_trim(true);
        let bytes = self.term.format_selection_alloc(None, options).ok().flatten()?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (!text.is_empty()).then_some(text)
    }

    fn viewport(&self, row: usize, column: usize) -> Point {
        let x = column.min(usize::from(self.size.columns) - 1) as u16;
        let y = row.min(usize::from(self.size.rows) - 1) as u32;
        Point::Viewport(PointCoordinate { x, y })
    }

    fn selection_to(&self, row: usize, column: usize) -> Option<Selection<'_>> {
        let anchor = self.anchor.as_ref()?;
        let start = anchor.at.snapshot(&self.term).ok().flatten()?;
        let end = self.term.grid_ref(self.viewport(row, column)).ok()?;
        let reversed = Selection::new(start.clone(), end.clone(), false).order(&self.term).ok() == Some(Order::Reverse);
        let grow = |at| match anchor.kind {
            SelectionKind::Cell => Some(Selection::new(Clone::clone(&at), at, false)),
            SelectionKind::Word => self.term.select_word(SelectWordOptions::new(at)).ok().flatten(),
            SelectionKind::Line => self.term.select_line(SelectLineOptions::new(at)).ok().flatten(),
        };
        let (from, to) = (grow(start)?, grow(end)?);
        let (first, last) = if reversed { (to, from) } else { (from, to) };
        Some(Selection::new(first.start(), last.end(), false))
    }
}

fn rgb(c: RgbColor) -> Rgb {
    Rgb { r: c.r, g: c.g, b: c.b }
}

/// Collects cells into runs of one style.
#[derive(Default)]
struct RowBuilder {
    runs: Vec<Run>,
    /// The last run may still take the cell after it.
    open: bool,
    graphemes: Vec<char>,
}

impl RowBuilder {
    fn push(
        &mut self,
        column: usize,
        cell: &CellIteration<'_, '_>,
        palette: &[RgbColor; 256],
        foreground: Rgb,
        background: Rgb,
        selected: bool,
    ) -> Result<(), libghostty_vt::Error> {
        let wide = cell.raw_cell()?.wide()?;
        if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
            return Ok(());
        }
        let style = cell_style(cell, palette, foreground, background, selected)?;
        let count = cell.graphemes_len()? as usize;
        self.graphemes.resize(count, '\0');
        if count > 0 {
            cell.graphemes_buf(&mut self.graphemes)?;
        }
        let alone = wide == CellWide::Wide || count > 1;
        let columns = if wide == CellWide::Wide { 2 } else { 1 };
        match self.runs.last_mut() {
            Some(run) if self.open && !alone && run.style == style => run.columns += 1,
            _ => {
                self.runs.push(Run { column, columns, text: String::new(), style });
                self.open = !alone;
            }
        }
        let text = &mut self.runs.last_mut().expect("a run was just pushed").text;
        if count == 0 {
            text.push(' ');
        }
        text.extend(self.graphemes.iter());
        Ok(())
    }

    /// Spaces nobody can see are left out: whole runs, and a run's end.
    fn finish(mut self) -> Row {
        self.runs.retain_mut(|run| {
            let style = &run.style;
            if style.bg.is_some() || style.underline != UnderlineStyle::None || style.strikethrough {
                return true;
            }
            let kept = run.text.trim_end_matches(' ').len();
            run.columns -= run.text.len() - kept;
            run.text.truncate(kept);
            !run.text.is_empty()
        });
        Row { runs: self.runs }
    }
}

fn cell_style(
    cell: &CellIteration<'_, '_>,
    palette: &[RgbColor; 256],
    foreground: Rgb,
    background: Rgb,
    selected: bool,
) -> Result<Style, libghostty_vt::Error> {
    let style = if cell.has_styling()? { cell.style()? } else { Default::default() };
    let mut fg = cell.fg_color()?.map_or(foreground, rgb);
    let mut bg = cell.bg_color()?.map_or(background, rgb);
    if style.faint {
        fg = fg.dimmed();
    }
    if style.inverse != selected {
        std::mem::swap(&mut fg, &mut bg);
    }
    if style.invisible {
        fg = bg;
    }
    Ok(Style {
        fg,
        bg: (bg != background).then_some(bg),
        underline: match style.underline {
            Underline::None => UnderlineStyle::None,
            Underline::Curly => UnderlineStyle::Wavy,
            _ => UnderlineStyle::Straight,
        },
        underline_color: match style.underline_color {
            StyleColor::None => fg,
            StyleColor::Palette(i) => rgb(palette[usize::from(i.0)]),
            StyleColor::Rgb(c) => rgb(c),
        },
        bold: style.bold,
        italic: style.italic,
        strikethrough: style.strikethrough,
    })
}
