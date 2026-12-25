//! Ghostty's terminal (`libghostty-vt`) turned into a [`Screen`]. Nothing
//! outside this crate names `libghostty_vt`.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use libghostty_vt::Terminal;
use libghostty_vt::fmt::{Format, Formatter, FormatterOptions};
use libghostty_vt::kitty::graphics::{ImageFormat, RustPngDecoder, set_png_decoder};
use libghostty_vt::render::{
    CellIteration, CellIterator, CursorVisualStyle, Dirty, ImageIterator, ImageLayer, RenderState, RowId, RowIteration,
    RowIterator,
};
use libghostty_vt::screen::{Cell, CellContentTag, CellWide, GridRef, Screen as ScreenKind, TrackedGridRef};
use libghostty_vt::selection::{FormatOptions, Order, SelectLineOptions, SelectWordOptions, Selection};
use libghostty_vt::style::{self, Palette, RgbColor, StyleColor, Underline};
use libghostty_vt::terminal::{
    ColorScheme, ConformanceLevel, CursorStyle, DeviceAttributeFeature, DeviceAttributes, DeviceType, Mode, Point,
    PointCoordinate, PointSpace, PrimaryDeviceAttributes, ScrollViewport, SecondaryDeviceAttributes, SizeReportSize,
    TertiaryDeviceAttributes,
};
use libghostty_vt::{focus, key, mouse, paste};
use parking_lot::Mutex;

use crate::buffer::{Hyperlink, Line, Place, Span, TextRow, find_links};
use crate::image::{Image, describe_sixels};
use crate::input::{KeyInput, MouseInput};
use crate::screen::{Cursor, CursorShape, Layer, Picture, Placement, Rgb, Row, Run, Screen, Style, UnderlineStyle};
use crate::shell::ShellEvent;
use crate::{Event, Options, Size, Theme};

/// Of images, for each of the two screens; as much as Wave keeps.
const IMAGE_MEMORY: u64 = 128 << 20;
/// OSC 52 is refused beyond this, as other terminals do.
const CLIPBOARD_LIMIT: usize = 75 << 10;
/// What ends a word that is selected with a double click.
const WORD_ENDS: [char; 14] = ['\0', ' ', '\t', '(', ')', '[', ']', '{', '}', '\'', ',', '"', '`', '│'];
/// The modes that are safe to turn on again when a terminal is restored: the
/// mouse and bracketed paste. The alternate screen, the cursor's visibility
/// and synchronized output are not.
const RESTORED_MODES: [(u16, Mode); 6] = [
    (1000, Mode::NORMAL_MOUSE),
    (1002, Mode::BUTTON_MOUSE),
    (1003, Mode::ANY_MOUSE),
    (1005, Mode::UTF8_MOUSE),
    (1006, Mode::SGR_MOUSE),
    (2004, Mode::BRACKETED_PASTE),
];

/// Takes the alternate screen; between the two screens of a snapshot.
const ALTERNATE: &str = "\x1b[?1049h";

/// PNG images of kitty's protocol need a decoder, one for the process.
static PNG_DECODER: Once = Once::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Cell,
    /// A block of cells, not lines from one to the other.
    Rectangle,
    Word,
    Line,
}

/// Where a search found something: from the first cell up to the last, which
/// is not included. Rows count from the oldest one in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub start: (usize, usize),
    pub end: (usize, usize),
}

impl Match {
    /// Its columns on a row of a terminal that has `columns`.
    pub fn on_row(&self, row: usize, columns: usize) -> Option<Range<usize>> {
        let start = if row == self.start.0 { self.start.1 } else { 0 };
        let end = if row == self.end.0 { self.end.1 } else { columns };
        (self.start.0..=self.end.0).contains(&row).then_some(start..end)
    }
}

/// Everything in a terminal, as the output that draws it again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub text: String,
    pub size: Size,
    /// The modes that were on, of those that can be turned on again.
    pub modes: Vec<u16>,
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
    /// The same of `theme`, for programs that ask for the colour scheme.
    is_dark: Arc<AtomicBool>,
    theme: Theme,
    /// What Ghostty's callbacks reported since the last `advance`.
    pending: Arc<Mutex<Vec<Event>>>,
    replies: Arc<Mutex<Vec<u8>>>,
    options: Options,
    anchor: Option<Anchor>,
    images: ImageIterator<'static>,
    /// Images that are on the screen, by their number and generation.
    pictures: HashMap<(u32, u64), Arc<Picture>>,
    has_fixed_sixels: bool,
    /// Where the shell's last two prompts began.
    prompts: VecDeque<TrackedGridRef>,
    started: Instant,
    /// The primary screen while a program has the alternate one, which hides
    /// it from us too.
    primary: Option<Snapshot>,
    screen: Screen,
    /// Which of Ghostty's rows are those of `screen`.
    row_ids: Vec<RowId>,
}

fn color_scheme(is_dark: bool) -> ColorScheme {
    if is_dark { ColorScheme::Dark } else { ColorScheme::Light }
}

// SAFETY: the bindings mark every type `!Send` because the C API reserves the
// right to keep thread-local state. At the Ghostty commit pinned by the root
// Cargo.toml (re-check on every bump) lib-vt has none: `threadlocal` appears
// only in the OpenGL renderer and the crash reporter, which are not part of
// it. An `Emulator` is used by one thread at a time, behind the session's
// mutex, and its callbacks capture only `Arc`s of a mutex or an atomic.
unsafe impl Send for Emulator {}

impl Emulator {
    pub(crate) fn new(size: Size, theme: Theme, options: Options) -> Result<Self, libghostty_vt::Error> {
        PNG_DECODER.call_once(|| {
            // SAFETY: nothing else may be in Ghostty meanwhile. Every use of it
            // in this process goes through an `Emulator`, and the first one is
            // made only after this; `Once` keeps a second one waiting.
            if let Err(error) = unsafe { set_png_decoder(Some(Box::new(RustPngDecoder::new()))) } {
                tracing::warn!(?error, "PNG images will not be shown");
            }
        });
        let size = size.clamped();
        let mut term = Terminal::new(size.columns, size.rows)?;
        term.set_scrollback_max_bytes(None)?;
        term.set_kitty_image_storage_limit(IMAGE_MEMORY)?;
        term.set_clipboard_write_max_bytes(Some(CLIPBOARD_LIMIT))?;
        // ConPTY has a screen of its own that cannot take rows back from the
        // history, and would write to the wrong ones afterwards.
        term.set_resize_pull_scrollback(Some(cfg!(not(windows))))?;
        term.resize(size.columns, size.rows, size.cell_width.into(), size.cell_height.into())?;

        let pending: Arc<Mutex<Vec<Event>>> = Arc::default();
        let replies: Arc<Mutex<Vec<u8>>> = Arc::default();
        let reported = Arc::new(AtomicU64::new(size.pack()));
        let is_dark = Arc::new(AtomicBool::new(theme.is_dark()));
        Self::wire(&mut term, &pending, &replies, &reported, &is_dark)?;

        let mut emulator = Self {
            term,
            render: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            keys: key::Encoder::new()?,
            mouse: mouse::Encoder::new()?,
            size,
            reported,
            is_dark,
            theme,
            options,
            pending,
            replies,
            anchor: None,
            images: ImageIterator::new()?,
            pictures: HashMap::new(),
            has_fixed_sixels: false,
            prompts: VecDeque::new(),
            started: Instant::now(),
            primary: None,
            screen: Screen::default(),
            row_ids: Vec::new(),
        };
        emulator.apply_theme()?;
        emulator.apply_options()?;
        Ok(emulator)
    }

    /// Returns what a program is told that wants to know of dark and light: a
    /// report without a change is text it did not expect.
    pub(crate) fn set_theme(&mut self, theme: Theme) -> Vec<u8> {
        self.theme = theme;
        if let Err(error) = self.apply_theme() {
            tracing::warn!(?error, "colours refused");
        }
        // Rows that did not change have other colours too.
        self.screen.rows.clear();
        let is_dark = theme.is_dark();
        let was_dark = self.is_dark.swap(is_dark, Ordering::Relaxed);
        if was_dark == is_dark || !self.term.mode(Mode::COLOR_SCHEME_REPORT).unwrap_or(false) {
            return Vec::new();
        }
        let mut report = [0; 16];
        let length = color_scheme(is_dark).encode_report(&mut report).unwrap_or_default();
        report[..length].to_vec()
    }

    pub(crate) fn options(&self) -> Options {
        self.options
    }

    pub(crate) fn theme(&self) -> Theme {
        self.theme
    }

    fn apply_theme(&mut self) -> Result<(), libghostty_vt::Error> {
        let rgb = |c: Rgb| RgbColor { r: c.r, g: c.g, b: c.b };
        let mut palette = self.term.default_color_palette()?;
        for (slot, color) in palette.0.iter_mut().zip(self.theme.ansi) {
            *slot = rgb(color);
        }
        self.term.set_default_color_palette(Some(Palette(palette.0)))?;
        self.term.set_default_fg_color(Some(rgb(self.theme.foreground)))?;
        self.term.set_default_bg_color(Some(rgb(self.theme.background)))?;
        self.term.set_default_cursor_color(Some(rgb(self.theme.cursor)))?;
        Ok(())
    }

    pub(crate) fn set_options(&mut self, options: Options) {
        self.options = options;
        if let Err(error) = self.apply_options() {
            tracing::warn!(?error, "options refused");
        }
    }

    fn apply_options(&mut self) -> Result<(), libghostty_vt::Error> {
        self.term.set_scrollback_max_lines(Some(self.options.scrollback))?;
        self.term.set_default_cursor_style(Some(match self.options.cursor {
            CursorShape::Bar => CursorStyle::Bar,
            CursorShape::Underline => CursorStyle::Underline,
            CursorShape::Block | CursorShape::HollowBlock => CursorStyle::Block,
        }))?;
        self.term.set_default_cursor_blink(Some(self.options.cursor_blinks))?;
        Ok(())
    }

    fn wire(
        term: &mut Terminal<'static, 'static>,
        pending: &Arc<Mutex<Vec<Event>>>,
        replies: &Arc<Mutex<Vec<u8>>>,
        reported: &Arc<AtomicU64>,
        is_dark: &Arc<AtomicBool>,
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
        let is_dark = Arc::clone(is_dark);
        term.on_color_scheme(move |_| Some(color_scheme(is_dark.load(Ordering::Relaxed))))?;
        term.on_device_attributes(|_| Some(DEVICE_ATTRIBUTES))?;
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
            for content in write.contents() {
                if content.mime.starts_with(b"text/plain") && content.data.len() <= CLIPBOARD_LIMIT {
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
        // Everything is on the clock of this terminal.
        let now = self.started.elapsed();
        let next_frame = self.term.kitty_graphics_animation_tick(now.as_millis() as u64)?;
        self.screen.next_frame = next_frame.map(|due| Duration::from_millis(due).saturating_sub(now));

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
            self.row_ids.clear();
        }
        let dirty = snapshot.dirty()?;
        if reshaped || dirty != Dirty::Clean {
            let mut rows = self.rows.update(&snapshot)?;
            let (old, old_ids) = (self.screen.rows.clone(), std::mem::take(&mut self.row_ids));
            let mut line = 0;
            while line < lines
                && let Some(row) = rows.next()
            {
                let id = row.id()?;
                self.row_ids.push(id);
                if reshaped || dirty == Dirty::Full || row.dirty()? {
                    let selected = row.selection()?.map(|s| (s.start_x.into(), s.end_x.into()));
                    let palette = Colors { foreground: rgb(colors.foreground), background, palette: &colors.palette };
                    let built = Row { selected, ..read_row(row, &mut self.cells, &palette)? };
                    // Ghostty marks more than what changed: all rows when the
                    // screen scrolls, and empty ones when they are erased again.
                    let same = |at: usize| old.get(at).filter(|row| ***row == built);
                    let moved = || old_ids.iter().position(|old| *old == id).and_then(same);
                    self.screen.rows[line] = same(line).or_else(moved).map_or_else(|| Arc::new(built), Arc::clone);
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
                blinks: snapshot.cursor_blinking()?,
            }),
            _ => None,
        };
        let bar = self.term.scrollbar()?;
        (self.screen.total, self.screen.top) = (bar.total as usize, bar.offset as usize);

        self.screen.images.clear();
        let graphics = self.term.kitty_graphics()?;
        let mut order = Vec::new();
        let mut images = self.images.update(&snapshot)?;
        while let Some(image) = images.next() {
            let id = (image.image_id()?, image.image_generation()?);
            let picture = match self.pictures.get(&id) {
                Some(picture) => Arc::clone(picture),
                None => {
                    let Some(stored) = graphics.image(id.0) else { continue };
                    let Some(pixels) = stored.data()?.and_then(|data| to_bgra(data, stored.format().ok()?)) else {
                        continue;
                    };
                    let picture = Arc::new(Picture { width: stored.width()?, height: stored.height()?, pixels });
                    self.pictures.insert(id, Arc::clone(&picture));
                    picture
                }
            };
            let layer = match image.layer()? {
                ImageLayer::BelowBackground => Layer::BelowBackground,
                ImageLayer::BelowText => Layer::BelowText,
                ImageLayer::AboveText => Layer::AboveText,
            };
            let place = |cell: i32, size: u16, offset: u32| cell * i32::from(size) + offset as i32;
            let placement = Placement {
                picture,
                layer,
                x: place(image.viewport_col()?, self.size.cell_width, image.cell_offset_x()?),
                y: place(image.viewport_row()?, self.size.cell_height, image.cell_offset_y()?),
                width: image.pixel_width()?,
                height: image.pixel_height()?,
                source: (image.source_x()?, image.source_y()?, image.source_width()?, image.source_height()?),
            };
            order.push((layer, image.z()?, id, placement));
        }
        order.sort_by_key(|(layer, z, id, _)| (*layer, *z, *id));
        self.pictures.retain(|id, _| order.iter().any(|(_, _, used, _)| used == id));
        self.screen.images.extend(order.into_iter().map(|(.., placement)| placement));
        Ok(())
    }

    /// Puts an image where the cursor is, and the cursor under its first
    /// column on its last row, as Wave's terminal does.
    pub(crate) fn show_image(&mut self, image: &Image) {
        let column = self.term.cursor_x().unwrap_or_default() + 1;
        self.term.vt_write(&image.to_kitty(true));
        self.term.vt_write(format!("\x1b[{column}G").as_bytes());
    }

    pub(crate) fn fix_sixels(&mut self, are_fixed: bool) {
        self.has_fixed_sixels = are_fixed;
    }

    /// Like any image, or in the first cell without a move of the cursor.
    pub(crate) fn show_sixels(&mut self, image: &Image) {
        if !self.has_fixed_sixels {
            return self.show_image(image);
        }
        let (row, column) = (self.term.cursor_y().unwrap_or_default(), self.term.cursor_x().unwrap_or_default());
        self.term.vt_write(b"\x1b[H");
        self.term.vt_write(&image.to_kitty(false));
        self.term.vt_write(format!("\x1b[{};{}H", row + 1, column + 1).as_bytes());
    }

    pub(crate) fn answer_about_sixels(&self, parameters: &[u8], replies: &mut Vec<u8>) {
        replies.extend(describe_sixels(parameters, self.size).unwrap_or_default().into_bytes());
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    /// Something the shell said that also concerns the grid.
    pub(crate) fn on_shell(&mut self, event: &ShellEvent) {
        match event {
            ShellEvent::Prompt => {
                let row = u32::from(self.term.cursor_y().unwrap_or_default());
                if let Ok(prompt) = self.term.track_grid_ref(Point::Active(PointCoordinate { x: 0, y: row })) {
                    self.prompts.push_back(prompt);
                    if self.prompts.len() > 2 {
                        self.prompts.pop_front();
                    }
                }
            }
            // The program that wanted these is gone.
            ShellEvent::Reset => {
                self.has_fixed_sixels = false;
                if self.is_alternate() {
                    self.term.vt_write(b"\x1b[?1049l");
                }
            }
            _ => {}
        }
    }

    /// The rows of the shell's last command, its prompt included.
    pub(crate) fn last_command(&self) -> Range<usize> {
        let mut prompts = self.prompts.iter().filter_map(|prompt| prompt.point(PointSpace::Screen).ok()?);
        let first = prompts.next().map_or(0, |point| point.y as usize);
        first..prompts.next().map_or(self.total_rows(), |point| point.y as usize)
    }

    pub(crate) fn is_alternate(&self) -> bool {
        self.term.active_screen().is_ok_and(|screen| screen == ScreenKind::Alternate)
    }

    /// What the program is told when the terminal gets or loses the keyboard,
    /// if it wants to know.
    pub(crate) fn encode_focus(&self, is_focused: bool) -> Vec<u8> {
        if !self.term.mode(Mode::FOCUS_EVENT).unwrap_or(false) {
            return Vec::new();
        }
        let event = if is_focused { focus::Event::Gained } else { focus::Event::Lost };
        let mut buffer = [0; 8];
        event.encode(&mut buffer).map(|length| buffer[..length].to_vec()).unwrap_or_default()
    }

    pub(crate) fn total_rows(&self) -> usize {
        self.term.total_rows().unwrap_or_default()
    }

    /// Whether a line editor reads the input, one that wants to know what is
    /// pasted.
    pub(crate) fn has_line_editor(&self) -> bool {
        self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    /// Throws away everything but the cursor's line, which becomes the first.
    pub(crate) fn clear(&mut self) {
        if self.is_alternate() {
            return;
        }
        let row = self.term.cursor_y().unwrap_or_default();
        let column = self.term.cursor_x().unwrap_or_default() + 1;
        let mut sequence = String::from("\x1b7\x1b[0m\x1b[3J");
        if row + 1 < self.size.rows {
            sequence.push_str(&format!("\x1b[{};1H\x1b[J", row + 2));
        }
        if row > 0 {
            sequence.push_str(&format!("\x1b[H\x1b[{row}M"));
        }
        sequence.push_str(&format!("\x1b8\x1b[1;{column}H"));
        self.term.vt_write(sequence.as_bytes());
        // A line that was cleared can hold no selection.
        let _ = self.term.set_selection(None);
    }

    fn at(&self, row: usize, column: usize) -> Option<GridRef<'_>> {
        let x = u16::try_from(column).ok().filter(|x| *x < self.size.columns)?;
        self.term.grid_ref(Point::Screen(PointCoordinate { x, y: row.try_into().ok()? })).ok()
    }

    /// The text of some rows, blanks at their ends included, as they are on
    /// the grid.
    pub(crate) fn text_rows(&self, rows: Range<usize>) -> Vec<TextRow> {
        let rows = rows.start..rows.end.min(self.total_rows());
        let last_column = usize::from(self.size.columns) - 1;
        let text = || {
            let (first, last) = (self.at(rows.start, 0)?, self.at(rows.end.checked_sub(1)?, last_column)?);
            let selection = Selection::new(first, last, false);
            let options = FormatterOptions::new().with_format(Format::Plain).with_selection(&selection);
            let bytes = Formatter::new(&self.term, options).and_then(|mut f| f.format_alloc(None)).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        let text = text().unwrap_or_default();
        // Empty rows at the end are left out of the text.
        let texts = text.lines().chain(std::iter::repeat("")).take(rows.len());
        let continues = |row| self.at(row, 0).and_then(|at| at.row().ok()?.is_wrap_continuation().ok());
        rows.clone().zip(texts).map(|(row, text)| (text.to_owned(), continues(row).unwrap_or(false))).collect()
    }

    fn read_line(&self, row: usize) -> Option<Line> {
        let mut line = Line { continues: self.at(row, 0)?.row().ok()?.is_wrap_continuation().ok()?, ..Line::default() };
        let mut graphemes = ['\0'; 16];
        for column in 0..usize::from(self.size.columns) {
            let at = self.at(row, column)?;
            let wide = at.cell().ok()?.wide().ok()?;
            line.is_full = wide == CellWide::SpacerTail;
            if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
                continue;
            }
            let count = at.graphemes(&mut graphemes).unwrap_or(0);
            let text = if count == 0 { &[' '][..] } else { &graphemes[..count] };
            line.is_full = !matches!(text, [' ' | '\0', ..]);
            line.text.extend(text);
            line.columns.extend(std::iter::repeat_n(column as u16, text.len()));
        }
        line.text.truncate(line.text.trim_end().len());
        Some(line)
    }

    /// The columns a found place has. Characters are not columns when some of
    /// them are wide.
    pub(crate) fn locate(&self, rows: &[TextRow], (start, end): (Place, Place)) -> Match {
        let column = |(row, byte): Place, is_end: bool| {
            let before = &rows[row].0[..byte];
            if rows[row].0.is_ascii() {
                return byte;
            }
            let line = self.read_line(row).unwrap_or_default();
            let count = before.chars().count();
            if !is_end {
                return line.columns.get(count).copied().unwrap_or_default().into();
            }
            // Up to the character after it, so that a wide one is all in.
            let after = line.columns[count.min(line.columns.len())..].iter().copied().next();
            after.map_or_else(|| line.columns.last().map_or(0, |last| usize::from(*last) + 1), usize::from)
        };
        Match { start: (start.0, column(start, false)), end: (end.0, column(end, true)) }
    }

    /// The address under a visible cell, whether it is written there or put
    /// behind the text.
    pub(crate) fn link_at(&self, row: usize, column: usize) -> Option<Hyperlink> {
        let row = self.term.scrollbar().ok()?.offset as usize + row;
        if let Some(address) = self.hidden_address(row, column) {
            let is_same = |column: &usize| self.hidden_address(row, *column).as_ref() == Some(&address);
            let start = (0..column).rev().take_while(is_same).last().unwrap_or(column);
            let end = (column + 1..usize::from(self.size.columns)).take_while(is_same).last().unwrap_or(column) + 1;
            return Some(Hyperlink { address, is_hidden: true, spans: vec![Span { row, start, end }] });
        }
        find_links(row, |row| self.read_line(row))
            .into_iter()
            .find(|link| link.spans.iter().any(|span| span.row == row && (span.start..span.end).contains(&column)))
    }

    fn hidden_address(&self, row: usize, column: usize) -> Option<String> {
        let at = self.at(row, column)?;
        if !at.cell().ok()?.has_hyperlink().ok()? {
            return None;
        }
        let mut buffer = vec![0; 4096];
        let length = at.hyperlink_uri(&mut buffer).ok().filter(|length| *length > 0)?;
        buffer.truncate(length);
        let address = String::from_utf8(buffer).ok()?;
        // Nothing else is opened: a program can put any address there.
        (address.starts_with("http://") || address.starts_with("https://")).then_some(address)
    }

    /// The line up to the cursor, over the rows it was broken into.
    pub(crate) fn text_before_cursor(&self) -> String {
        const ROWS: usize = 32;
        let active = self.total_rows().saturating_sub(self.size.rows.into());
        let cursor = active + usize::from(self.term.cursor_y().unwrap_or_default());
        let column = usize::from(self.term.cursor_x().unwrap_or_default());
        let Some(mut line) = self.read_line(cursor) else { return String::new() };
        let before = line.columns.iter().take_while(|at| usize::from(**at) < column).count();
        let end = line.text.char_indices().nth(before).map_or(line.text.len(), |(at, _)| at);
        // Blanks that were typed are not part of what `read_line` gives.
        let blanks = before.saturating_sub(line.text.chars().count());
        let mut text = line.text[..end].to_owned();
        text.extend(std::iter::repeat_n(' ', blanks));
        for row in (cursor.saturating_sub(ROWS)..cursor).rev() {
            if !line.continues {
                break;
            }
            let Some(above) = self.read_line(row) else { break };
            text.insert_str(0, &above.text);
            line = above;
        }
        text
    }

    /// Before a program takes the alternate screen.
    pub(crate) fn keep_primary(&mut self) {
        if !self.is_alternate() {
            self.primary = self.write_down();
        }
    }

    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        let shown = self.write_down()?;
        if !self.is_alternate() {
            return Some(shown);
        }
        let mut whole = self.primary.clone()?;
        if whole.size != self.size {
            // What it says of the cursor is true for its own size only.
            let mut other = Self::new(whole.size, self.theme, self.options).ok()?;
            other.restore(&whole);
            other.resize(self.size);
            whole = other.write_down()?;
        }
        whole.text.push_str(ALTERNATE);
        whole.text.push_str("\x1b[H");
        whole.text.push_str(&shown.text);
        Some(Snapshot { text: whole.text, ..shown })
    }

    /// The screen that is shown, with its history.
    fn write_down(&self) -> Option<Snapshot> {
        let options =
            FormatterOptions::new().with_format(Format::Vt).with_unwrap(true).with_cursor(true).with_style(true);
        let bytes = Formatter::new(&self.term, options).and_then(|mut f| f.format_alloc(None));
        let text = match bytes {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                tracing::warn!(?error, "the terminal could not be written down");
                return None;
            }
        };
        let is_on = |mode| self.term.mode(mode).unwrap_or(false);
        let modes = RESTORED_MODES.iter().filter(|(_, mode)| is_on(*mode)).map(|(number, _)| *number).collect();
        Some(Snapshot { text, size: self.size, modes })
    }

    /// Draws what a snapshot has, in its own size, as the places in it are
    /// meant for that.
    pub(crate) fn restore(&mut self, snapshot: &Snapshot) {
        let size = self.size;
        self.resize(Size { columns: snapshot.size.columns, rows: snapshot.size.rows, ..size });
        let (primary, alternate) = snapshot.text.split_once(ALTERNATE).unwrap_or((&snapshot.text, ""));
        self.term.vt_write(primary.as_bytes());
        if !alternate.is_empty() {
            self.keep_primary();
            self.term.vt_write(ALTERNATE.as_bytes());
            self.term.vt_write(alternate.as_bytes());
        }
        for (number, _) in RESTORED_MODES.iter().filter(|(number, _)| snapshot.modes.contains(number)) {
            self.term.vt_write(format!("\x1b[?{number}h").as_bytes());
        }
        self.resize(size);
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
        let bracketed = self.takes_bracketed_paste();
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

    pub(crate) fn takes_bracketed_paste(&self) -> bool {
        self.options.bracketed_paste && self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false)
    }

    /// Positive scrolls back into history.
    pub(crate) fn scroll(&mut self, rows: i32) {
        self.term.scroll_viewport(ScrollViewport::Delta(-(rows as isize)));
    }

    /// To a row, counted from the oldest.
    pub(crate) fn scroll_to(&mut self, row: usize) {
        self.term.scroll_viewport(ScrollViewport::Row(row));
    }

    pub(crate) fn scroll_to_bottom(&mut self) {
        self.term.scroll_viewport(ScrollViewport::Bottom);
    }

    pub(crate) fn start_selection(&mut self, kind: SelectionKind, row: usize, column: usize) {
        let point = self.viewport(row, column);
        self.anchor = self.term.track_grid_ref(point).ok().map(|at| Anchor { at, kind });
        let _ = self.term.set_selection(None);
        if matches!(kind, SelectionKind::Word | SelectionKind::Line) {
            self.extend_selection(row, column);
        }
    }

    pub(crate) fn extend_selection(&mut self, row: usize, column: usize) {
        let selection = self.selection_to(row, column);
        let _ = self.term.set_selection(selection.as_ref());
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let options = FormatOptions::new().with_unwrap(true).with_trim(false);
        let bytes = self.term.format_selection_alloc(None, options).ok().flatten()?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        (!text.is_empty()).then_some(text)
    }

    pub(crate) fn clear_selection(&mut self) {
        self.anchor = None;
        let _ = self.term.set_selection(None);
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
            SelectionKind::Cell | SelectionKind::Rectangle => Some(Selection::new(Clone::clone(&at), at, false)),
            SelectionKind::Word => {
                let options = SelectWordOptions::new(at).with_boundary_codepoints(&WORD_ENDS);
                self.term.select_word(options).ok().flatten()
            }
            SelectionKind::Line => self.term.select_line(SelectLineOptions::new(at)).ok().flatten(),
        };
        let (from, to) = (grow(start)?, grow(end)?);
        let (first, last) = if reversed { (to, from) } else { (from, to) };
        Some(Selection::new(first.start(), last.end(), anchor.kind == SelectionKind::Rectangle))
    }
}

/// A terminal with colours and sixel images.
const DEVICE_ATTRIBUTES: DeviceAttributes = DeviceAttributes {
    primary: PrimaryDeviceAttributes::new(
        ConformanceLevel::VT220,
        &[DeviceAttributeFeature::SIXEL, DeviceAttributeFeature::ANSI_COLOR],
    ),
    secondary: SecondaryDeviceAttributes { device_type: DeviceType::VT220, firmware_version: 10, rom_cartridge: 0 },
    tertiary: TertiaryDeviceAttributes { unit_id: 0 },
};

fn rgb(c: RgbColor) -> Rgb {
    Rgb { r: c.r, g: c.g, b: c.b }
}

/// What the colours of cells mean on this screen.
struct Colors<'a> {
    foreground: Rgb,
    background: Rgb,
    palette: &'a [RgbColor; 256],
}

/// The cell before, as most cells are like it.
struct Before {
    raw: Cell,
    /// None if its colour is its content, which its style does not tell.
    style_id: Option<style::Id>,
    style: Style,
    /// None if the cell alone does not tell its text, or stands alone.
    sign: Option<char>,
}

/// Every question to Ghostty is a call, and a screen has thousands of cells:
/// what is known from the cell before is not asked again.
fn read_row(
    row: &RowIteration<'static, '_>,
    cells: &mut CellIterator<'static>,
    colors: &Colors,
) -> Result<Row, libghostty_vt::Error> {
    let mut built = RowBuilder::default();
    let mut before: Option<Before> = None;
    let mut details = cells.update(row)?;
    for (column, raw) in row.cells_raw()?.enumerate() {
        if let Some(Before { raw: same, sign: Some(sign), .. }) = &before
            && *same == raw
        {
            built.repeat(*sign);
            continue;
        }
        let wide = raw.wide()?;
        if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
            continue;
        }
        let tag = raw.content_tag()?;
        let is_text = matches!(tag, CellContentTag::Codepoint | CellContentTag::CodepointGrapheme);
        let style_id = is_text.then(|| raw.style_id()).transpose()?;
        let is_link = raw.has_hyperlink()?;
        let style = match &before {
            Some(before) if is_text && before.style_id == style_id => Style { is_link, ..before.style },
            _ if is_text && !raw.has_styling()? => {
                Style { fg: colors.foreground, underline_color: colors.foreground, is_link, ..Style::default() }
            }
            _ => {
                details.select(column as u16)?;
                cell_style(&details, colors, is_link)?
            }
        };
        let is_wide = wide == CellWide::Wide;
        let sign = if tag == CellContentTag::CodepointGrapheme {
            details.select(column as u16)?;
            let text = details.graphemes()?;
            built.push(column, is_wide, text.len() > 1, style, &text);
            None
        } else {
            // A cell without a text has the code point 0.
            let sign = char::from_u32(raw.codepoint()?).filter(|sign| *sign != '\0').unwrap_or(' ');
            built.push(column, is_wide, false, style, &[sign]);
            (!is_wide).then_some(sign)
        };
        before = Some(Before { raw, style_id, style, sign });
    }
    Ok(built.finish())
}

/// Collects cells into runs of one style.
#[derive(Default)]
struct RowBuilder {
    runs: Vec<Run>,
    /// The last run may still take the cell after it.
    open: bool,
}

impl RowBuilder {
    fn push(&mut self, column: usize, is_wide: bool, is_combined: bool, style: Style, text: &[char]) {
        let alone = is_wide || is_combined;
        match self.runs.last_mut() {
            Some(run) if self.open && !alone && run.style == style => run.columns += 1,
            _ => {
                let columns = if is_wide { 2 } else { 1 };
                self.runs.push(Run { column, columns, text: String::new(), style });
                self.open = !alone;
            }
        }
        self.runs.last_mut().expect("a run was just pushed").text.extend(text);
    }

    /// The last cell once more.
    fn repeat(&mut self, sign: char) {
        let run = self.runs.last_mut().expect("there is a cell before");
        run.columns += 1;
        run.text.push(sign);
    }

    /// Spaces nobody can see are left out: whole runs, and a run's end.
    fn finish(mut self) -> Row {
        self.runs.retain_mut(|run| {
            let style = &run.style;
            let has_line = style.underline != UnderlineStyle::None || style.strikethrough || style.overline;
            if style.bg.is_some() || has_line {
                return true;
            }
            let kept = run.text.trim_end_matches(' ').len();
            run.columns -= run.text.len() - kept;
            run.text.truncate(kept);
            !run.text.is_empty()
        });
        Row { runs: self.runs, selected: None }
    }
}

fn cell_style(cell: &CellIteration<'_, '_>, colors: &Colors, is_link: bool) -> Result<Style, libghostty_vt::Error> {
    let style = if cell.has_styling()? { cell.style()? } else { Default::default() };
    let background = colors.background;
    let mut fg = cell.fg_color()?.map_or(colors.foreground, rgb);
    let mut bg = cell.bg_color()?.map_or(background, rgb);
    if style.faint {
        fg = fg.dimmed();
    }
    if style.inverse {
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
            Underline::Double => UnderlineStyle::Double,
            Underline::Dotted => UnderlineStyle::Dotted,
            Underline::Dashed => UnderlineStyle::Dashed,
            _ => UnderlineStyle::Straight,
        },
        underline_color: match style.underline_color {
            StyleColor::None => fg,
            StyleColor::Palette(i) => rgb(colors.palette[usize::from(i.0)]),
            StyleColor::Rgb(c) => rgb(c),
        },
        bold: style.bold,
        italic: style.italic,
        strikethrough: style.strikethrough,
        overline: style.overline,
        is_link,
    })
}

fn to_bgra(data: &[u8], format: ImageFormat) -> Option<Vec<u8>> {
    let opaque = |r, g, b| [b, g, r, 0xff];
    let pixels: Vec<[u8; 4]> = match format {
        ImageFormat::Rgba => data.as_chunks().0.iter().map(|[r, g, b, a]| [*b, *g, *r, *a]).collect(),
        ImageFormat::Rgb => data.as_chunks().0.iter().map(|[r, g, b]| opaque(*r, *g, *b)).collect(),
        ImageFormat::Gray => data.iter().map(|v| opaque(*v, *v, *v)).collect(),
        ImageFormat::GrayAlpha => data.as_chunks().0.iter().map(|[v, a]| [*v, *v, *v, *a]).collect(),
        _ => return None,
    };
    Some(pixels.into_flattened())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text and style of each cell with a text or a visible style, by column.
    type Cells = Vec<(usize, String, Style)>;

    fn is_visible(text: &str, style: &Style) -> bool {
        let is_lined = style.underline != UnderlineStyle::None || style.strikethrough || style.overline;
        text != " " || style.bg.is_some() || is_lined
    }

    fn expand(row: &Row) -> Cells {
        let mut cells = Vec::new();
        for run in &row.runs {
            if run.text.chars().count() == run.columns {
                let signs = run.text.chars().enumerate();
                cells.extend(signs.map(|(index, sign)| (run.column + index, sign.to_string(), run.style)));
            } else {
                cells.push((run.column, run.text.clone(), run.style));
            }
        }
        cells.retain(|(_, text, style)| is_visible(text, style));
        cells
    }

    /// The same by asking Ghostty for everything of every cell, which has to be
    /// what [`read_row`] finds.
    fn ask_all(emulator: &mut Emulator) -> Vec<Cells> {
        let mut render = RenderState::new().unwrap();
        let snapshot = render.update(&emulator.term).unwrap();
        let of_state = snapshot.colors().unwrap();
        let (foreground, background) = (rgb(of_state.foreground), rgb(of_state.background));
        let colors = Colors { foreground, background, palette: &of_state.palette };
        let mut rows = emulator.rows.update(&snapshot).unwrap();
        let mut all = Vec::new();
        while let Some(row) = rows.next() {
            let fresh = expand(&read_row(row, &mut emulator.cells, &colors).unwrap());
            let mut cells = emulator.cells.update(row).unwrap();
            let (mut found, mut column) = (Vec::new(), 0);
            while let Some(cell) = cells.next() {
                let raw = cell.raw_cell().unwrap();
                if !matches!(raw.wide().unwrap(), CellWide::SpacerTail | CellWide::SpacerHead) {
                    let text: String = cell.graphemes().unwrap().into_iter().collect();
                    let text = if text.is_empty() { " ".to_string() } else { text };
                    let style = cell_style(cell, &colors, raw.has_hyperlink().unwrap()).unwrap();
                    if is_visible(&text, &style) {
                        found.push((column, text, style));
                    }
                }
                column += 1;
            }
            assert_eq!(fresh, found);
            all.push(found);
        }
        all
    }

    /// Reading a row takes short cuts. Whatever a program draws, every cell
    /// has to be what Ghostty says it is.
    #[test]
    fn rows_are_read_as_ghostty_has_them() {
        const PIECES: [&str; 26] = [
            "a",
            "aaaa",
            "  ",
            "Ž",
            "漢",
            "👍🏽",
            "e\u{301}",
            "│",
            "\x1b[1m",
            "\x1b[3;4:3;58;5;9m",
            "\x1b[0m",
            "\x1b[31m",
            "\x1b[48;2;9;8;7m",
            "\x1b[44m",
            "\x1b[7m",
            "\x1b[2;9;53m",
            "\x1b[K",
            "\x1b[J",
            "\r\n",
            "\n\n\n",
            "\x1b[H",
            "\x1b]8;;https://a.b\x1b\\",
            "\x1b]8;;\x1b\\",
            "\x1b[2;5r\x1b[5;1H\n\x1b[r",
            "\x1b[3D",
            "\x1b[2L",
        ];
        let size = Size { columns: 11, rows: 6, cell_width: 10, cell_height: 20 };
        let mut emulator = Emulator::new(size, Theme::default(), Options::default()).unwrap();
        // Any sequence of numbers does, if it is the same each time.
        let mut number = 7_u64;
        for step in 0..4000 {
            for _ in 0..3 {
                number = number.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let piece = PIECES[(number >> 33) as usize % PIECES.len()];
                emulator.advance(piece.as_bytes(), &mut Vec::new(), &mut Vec::new());
            }
            let shown: Vec<Cells> = emulator.screen().rows.iter().map(|row| expand(row)).collect();
            for (line, (mut shown, mut asked)) in shown.into_iter().zip(ask_all(&mut emulator)).enumerate() {
                // Ghostty does not tell when the last cell of a row becomes an
                // empty one because the wide character after it is gone.
                for cells in [&mut shown, &mut asked] {
                    cells.retain(|(column, text, _)| *column < 10 || text != " ");
                }
                assert_eq!(shown, asked, "row {line} after step {step}");
            }
        }
    }
}
