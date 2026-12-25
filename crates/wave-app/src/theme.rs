//! Wave's interface themes and terminal colour schemes, from its configuration,
//! put onto GPUI Kit's theme and offered to what draws by itself.
//!
//! Whoever keeps colours of its own (a terminal's palette, a web page) follows
//! `cx.observe_global::<Colors>()`: it speaks for a new configuration as well
//! as for every change of a theme that is being edited.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;
use wave_backend::rpc::{FullConfigType, SettingsType, TermThemeType, UIThemeType};
use wave_term::Rgb;

use crate::{backend, zoom};

const DEFAULT_THEME: &str = "dracula";
const DEFAULT_TERMINAL_THEME: &str = "default-dark";
/// Of a window that is transparent and does not say how much, as in Wave.
const DEFAULT_WINDOW_OPACITY: f64 = 0.8;

/// The colours Wave has a name for and GPUI Kit's theme has not, plus the ones
/// used most. The rest is `cx.theme()`.
#[derive(Clone, Copy, PartialEq)]
pub struct Colors {
    pub background: Hsla,
    /// Panes are a touch lighter than a dark background, darker than a light one.
    pub panel: Hsla,
    /// A pane on a window that shows what is behind it.
    pub pane: Hsla,
    pub tab_bar: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub grey_text: Hsla,
    pub accent: Hsla,
    /// Behind something chosen, such as the active entry of a list.
    pub accent_background: Hsla,
    pub link: Hsla,
    pub error: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub border: Hsla,
    pub modal_border: Hsla,
    pub hover: Hsla,
    /// For what stands on something that has [`Colors::hover`] already.
    pub strong_hover: Hsla,
    pub highlight: Hsla,
    pub modal: Hsla,
    /// A key of the keyboard, drawn as a cap.
    pub key: Hsla,
    pub key_border: Hsla,
    pub button: Hsla,
    pub button_hover: Hsla,
    /// An icon that is a button, at rest.
    pub button_text: Hsla,
    pub graph_cpu: Hsla,
    pub graph_memory: Hsla,
}

impl Global for Colors {}

impl Colors {
    pub fn get(cx: &App) -> Self {
        *cx.global::<Self>()
    }

    fn of(theme: &UIThemeType) -> Self {
        let color = |text: &str, otherwise: u32| parse(text).unwrap_or_else(|| rgb(otherwise).into());
        let background = color(&theme.background, 0x282a36);
        let panel = elevate(background);
        let text = color(&theme.foreground, 0xf8f8f2);
        let accent = color(&theme.accent, 0xbd93f9);
        let link = color(&theme.link, 0x8be9fd);
        let border = color(&theme.border, 0xf8f8f2);
        Self {
            background,
            panel,
            pane: with_alpha(panel, 0.85),
            tab_bar: with_alpha(panel, 0.6),
            text,
            secondary_text: color(&theme.secondary_text, 0xc4c8d9),
            grey_text: color(&theme.grey_text, 0x6272a4),
            accent,
            accent_background: with_alpha(accent, 0.5),
            link,
            error: color(&theme.error, 0xff5555),
            warning: color(&theme.warning, 0xffb86c),
            success: color(&theme.success, 0x50fa7b),
            border: with_alpha(border, 0.16),
            modal_border: with_alpha(border, 0.12),
            hover: with_alpha(border, 0.1),
            strong_hover: with_alpha(border, 0.2),
            highlight: with_alpha(parse(&theme.highlight_bg).unwrap_or(accent), 0.3),
            modal: parse(&theme.modal_bg).unwrap_or(background),
            key: with_alpha(border, 0.1),
            key_border: with_alpha(border, 0.18),
            button: with_alpha(border, 0.06),
            button_hover: with_alpha(border, 0.12),
            button_text: with_alpha(text, 0.6),
            graph_cpu: accent,
            graph_memory: link,
        }
    }
}

/// The theme on the screen: the one in the settings, or the draft of an editor
/// that lies over it until that editor closes.
#[derive(Default)]
struct Shown {
    saved: UIThemeType,
    draft: Option<(EntityId, UIThemeType)>,
}

impl Global for Shown {}

impl Shown {
    fn theme(&self) -> &UIThemeType {
        self.draft.as_ref().map_or(&self.saved, |(_, draft)| draft)
    }
}

/// Before the first window: the theme of the last run, so that the window does
/// not flash in another one until `wavesrv` has read the configuration.
pub fn start(cx: &mut App) {
    let cached = cache().and_then(|path| std::fs::read(path).ok());
    let saved = cached.and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    cx.set_global(Shown { saved, draft: None });
    show(cx);
}

/// The configuration is a new one. A draft stays over it.
pub fn configure(config: &FullConfigType, cx: &mut App) {
    let motion = match config.settings.window_reducedmotion {
        true => ReduceMotionPreference::Reduce,
        false => ReduceMotionPreference::System,
    };
    set_reduce_motion_preference(motion, cx);
    let theme = active(config);
    if cx.global::<Shown>().saved == theme {
        return;
    }
    if let (Some(path), Ok(text)) = (cache(), serde_json::to_vec(&theme)) {
        cx.background_spawn(async move {
            if let Err(error) = std::fs::write(&path, text) {
                tracing::warn!(%error, "the theme is not kept for the next start");
            }
        })
        .detach();
    }
    cx.global_mut::<Shown>().saved = theme;
    show(cx);
}

/// Shows a theme everywhere while `editor` works on it; none goes back to the
/// one in the settings.
pub fn preview(editor: EntityId, draft: Option<UIThemeType>, cx: &mut App) {
    let shown = cx.global_mut::<Shown>();
    let owner = shown.draft.as_ref().map(|(owner, _)| *owner);
    if draft.is_none() && owner != Some(editor) {
        return;
    }
    let draft = draft.map(|draft| (editor, draft));
    if shown.draft != draft {
        shown.draft = draft;
        show(cx);
    }
}

fn cache() -> Option<PathBuf> {
    Some(backend::data_directory().ok()?.join("theme.json"))
}

/// The theme the settings name.
pub fn active(config: &FullConfigType) -> UIThemeType {
    config.ui_themes.get(active_name(config)).cloned().unwrap_or_default()
}

/// Its key in the configuration.
pub fn active_name(config: &FullConfigType) -> &str {
    let named = &config.settings.app_theme;
    if config.ui_themes.contains_key(named) { named } else { DEFAULT_THEME }
}

/// Black or white, whichever can be read on `fill`.
pub fn text_on(fill: Hsla) -> Hsla {
    if luminance(fill) > 0.55 { hsla(0.0, 0.0, 0.08, 1.0) } else { white() }
}

/// Puts the shown theme on every window.
fn show(cx: &mut App) {
    let colors = Colors::of(cx.global::<Shown>().theme());
    let is_dark = luminance(colors.background) < 0.5;
    let mode = if is_dark { ThemeMode::Dark } else { ThemeMode::Light };
    Theme::change(mode, None, cx);
    // Changing the mode takes the kit's own size of text.
    let font_size = zoom::font_size(cx);
    Theme::update(cx, |theme| {
        theme.font_size = font_size;
        paint_kit(theme, &colors);
    });
    cx.set_global(colors);
}

/// Every colour of the kit's theme that a component of this app may use, so
/// that none is left from the kit's own palette.
fn paint_kit(theme: &mut Theme, colors: &Colors) {
    let on = text_on;
    let hovered = |fill: Hsla| fill.opacity(0.85);
    let c = &mut theme.colors;
    (c.background, c.foreground) = (colors.background, colors.text);
    (c.muted, c.muted_foreground) = (colors.hover, colors.secondary_text);
    (c.border, c.input, c.ring) = (colors.border, colors.border, colors.accent);
    (c.accent, c.accent_foreground) = (colors.hover, colors.text);
    (c.primary, c.primary_hover, c.primary_active) = (colors.accent, hovered(colors.accent), colors.accent);
    c.primary_foreground = on(colors.accent);
    (c.button, c.button_hover, c.button_active) = (colors.button, colors.button_hover, colors.strong_hover);
    c.button_foreground = colors.text;
    (c.button_primary, c.button_primary_hover) = (colors.accent, hovered(colors.accent));
    (c.button_primary_active, c.button_primary_foreground) = (colors.accent, on(colors.accent));
    (c.secondary, c.secondary_hover, c.secondary_active) = (colors.hover, colors.border, colors.border);
    c.secondary_foreground = colors.text;
    (c.button_secondary, c.button_secondary_hover) = (colors.button, colors.button_hover);
    (c.button_secondary_active, c.button_secondary_foreground) = (colors.strong_hover, colors.text);
    (c.danger, c.danger_hover, c.danger_active) = (colors.error, hovered(colors.error), colors.error);
    c.danger_foreground = on(colors.error);
    (c.button_danger, c.button_danger_hover) = (colors.error, hovered(colors.error));
    (c.button_danger_active, c.button_danger_foreground) = (colors.error, on(colors.error));
    (c.warning, c.warning_hover, c.warning_active) = (colors.warning, hovered(colors.warning), colors.warning);
    c.warning_foreground = on(colors.warning);
    (c.button_warning, c.button_warning_hover) = (colors.warning, hovered(colors.warning));
    (c.button_warning_active, c.button_warning_foreground) = (colors.warning, on(colors.warning));
    (c.success, c.success_hover, c.success_active) = (colors.success, hovered(colors.success), colors.success);
    c.success_foreground = on(colors.success);
    (c.button_success, c.button_success_hover) = (colors.success, hovered(colors.success));
    (c.button_success_active, c.button_success_foreground) = (colors.success, on(colors.success));
    (c.info, c.info_hover, c.info_active) = (colors.link, hovered(colors.link), colors.link);
    c.info_foreground = on(colors.link);
    (c.button_info, c.button_info_hover) = (colors.link, hovered(colors.link));
    (c.button_info_active, c.button_info_foreground) = (colors.link, on(colors.link));
    (c.link, c.link_hover, c.link_active) = (colors.link, colors.link, colors.link);
    (c.popover, c.popover_foreground) = (colors.modal, colors.text);
    (c.title_bar, c.title_bar_border) = (colors.background, colors.border);
    (c.status_bar, c.status_bar_border) = (colors.background, colors.border);
    (c.sidebar, c.sidebar_foreground, c.sidebar_border) = (colors.panel, colors.text, colors.border);
    (c.sidebar_accent, c.sidebar_accent_foreground) = (colors.highlight, colors.text);
    (c.sidebar_primary, c.sidebar_primary_foreground) = (colors.accent, on(colors.accent));
    (c.list, c.list_active, c.list_hover) = (colors.panel, colors.highlight, colors.hover);
    (c.list_even, c.list_head, c.list_active_border) = (colors.panel, colors.panel, colors.accent);
    c.list_highlight_foreground = colors.accent;
    (c.table, c.table_active, c.table_hover) = (colors.panel, colors.highlight, colors.hover);
    (c.table_even, c.table_head, c.table_active_border) = (colors.panel, colors.panel, colors.accent);
    (c.table_head_foreground, c.table_row_border) = (colors.secondary_text, colors.border);
    (c.table_foot, c.table_foot_foreground) = (colors.panel, colors.secondary_text);
    (c.tab, c.tab_bar, c.tab_active) = (colors.background, colors.background, colors.panel);
    (c.tab_foreground, c.tab_active_foreground) = (colors.secondary_text, colors.text);
    c.tab_bar_segmented = colors.hover;
    (c.accordion, c.group_box, c.group_box_foreground) = (colors.panel, colors.button, colors.text);
    (c.description_list_label, c.description_list_label_foreground) = (colors.button, colors.secondary_text);
    (c.selection, c.caret, c.drag_border) = (colors.highlight, colors.accent, colors.accent);
    c.drop_target = colors.highlight;
    (c.switch, c.switch_thumb) = (colors.strong_hover, white());
    (c.slider_bar, c.slider_thumb, c.progress_bar) = (colors.accent, colors.text, colors.accent);
    c.skeleton = colors.hover;
    (c.chart_1, c.chart_2, c.chart_3) = (colors.graph_cpu, colors.graph_memory, colors.success);
    (c.chart_4, c.chart_5, c.chart_grid) = (colors.warning, colors.error, colors.border);
    (c.chart_bullish, c.chart_bearish) = (colors.success, colors.error);
    c.overlay = black().opacity(0.5);
    c.scrollbar = transparent_black();
    c.scrollbar_thumb = colors.text.opacity(0.15);
    c.scrollbar_thumb_hover = colors.text.opacity(0.3);
    c.window_border = colors.border;
    // The editor keeps the kit's colours for code, which go with a dark or a
    // light surface, and stands on the pane itself.
    let editor = &mut Arc::make_mut(&mut theme.highlight_theme).style;
    editor.editor_background = Some(transparent_black());
    editor.editor_gutter_background = Some(transparent_black());
    editor.editor_foreground = Some(colors.text);
    editor.editor_active_line = Some(with_alpha(colors.text, 0.03));
    editor.editor_line_number = Some(colors.grey_text);
    editor.editor_active_line_number = Some(colors.secondary_text);
}

/// How a window stands on what is behind it: `window:transparent`,
/// `window:blur`, `window:opacity` and `window:bgcolor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowSurface {
    /// For [`Window::set_background_appearance`].
    pub appearance: WindowBackgroundAppearance,
    /// To paint the window with.
    pub background: Hsla,
}

pub fn window_surface(settings: &SettingsType, cx: &App) -> WindowSurface {
    let background = parse(&settings.window_bgcolor).unwrap_or(Colors::get(cx).background);
    let appearance = match (settings.window_blur, settings.window_transparent) {
        (_, true) => WindowBackgroundAppearance::Transparent,
        (true, false) => WindowBackgroundAppearance::Blurred,
        (false, false) => return WindowSurface { appearance: WindowBackgroundAppearance::Opaque, background },
    };
    let opacity = settings.window_opacity.unwrap_or(DEFAULT_WINDOW_OPACITY).clamp(0.0, 1.0);
    WindowSurface { appearance, background: Hsla { a: opacity as f32, ..background } }
}

/// The terminal's colours: the scheme's palette on the interface theme's
/// surface, as Wave does it. `scheme` is a block's own, or empty for the one in
/// the settings.
pub fn terminal(config: &FullConfigType, scheme: &str, cx: &App) -> wave_term::Theme {
    let scheme = terminal_scheme(config, scheme);
    let shown = cx.global::<Shown>().theme();
    let otherwise = wave_term::Theme::default();
    let palette = [
        &scheme.black,
        &scheme.red,
        &scheme.green,
        &scheme.yellow,
        &scheme.blue,
        &scheme.magenta,
        &scheme.cyan,
        &scheme.white,
        &scheme.bright_black,
        &scheme.bright_red,
        &scheme.bright_green,
        &scheme.bright_yellow,
        &scheme.bright_blue,
        &scheme.bright_magenta,
        &scheme.bright_cyan,
        &scheme.bright_white,
    ];
    let first = |own: &str, scheme: &str, otherwise| parse(own).or_else(|| parse(scheme)).map_or(otherwise, to_rgb);
    let surface = parse(&shown.background).map(elevate).or_else(|| parse(&scheme.background));
    wave_term::Theme {
        foreground: first(&shown.foreground, &scheme.foreground, otherwise.foreground),
        background: surface.map_or(otherwise.background, to_rgb),
        cursor: first(&shown.accent, &scheme.cursor, otherwise.cursor),
        ansi: std::array::from_fn(|index| parse(palette[index]).map_or(otherwise.ansi[index], to_rgb)),
    }
}

/// What a terminal paints by itself. `transparency` is `term:transparency`, of
/// the block or of the settings: 0 hides what is behind the pane, 1 shows all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerminalSurface {
    /// Behind the cells that have the terminal's own background.
    pub background: Hsla,
    /// Behind selected text.
    pub selection: Hsla,
}

pub fn terminal_surface(config: &FullConfigType, scheme: &str, transparency: f64, cx: &App) -> TerminalSurface {
    let scheme = terminal_scheme(config, scheme);
    let shown = cx.global::<Shown>().theme();
    let colors = Colors::get(cx);
    let opacity = (1.0 - transparency.clamp(0.0, 1.0)) as f32;
    let selection = parse(&shown.highlight_bg).or_else(|| parse(&scheme.selection_background));
    TerminalSurface {
        background: with_alpha(colors.panel, opacity),
        selection: match selection {
            Some(selection) if transparency > 0.0 => with_alpha(selection, opacity),
            Some(selection) => selection,
            None => colors.highlight,
        },
    }
}

fn terminal_scheme<'a>(config: &'a FullConfigType, scheme: &'a str) -> std::borrow::Cow<'a, TermThemeType> {
    use std::borrow::Cow;
    let name = if scheme.is_empty() { &config.settings.term_theme } else { scheme };
    let schemes = &config.term_themes;
    let known = schemes.get(name).or_else(|| schemes.get(DEFAULT_TERMINAL_THEME));
    known.map_or_else(|| Cow::Owned(TermThemeType::default()), Cow::Borrowed)
}

fn to_rgb(color: Hsla) -> Rgb {
    let color = color.to_rgb();
    let byte = |part: f32| (part * 255.0).round() as u8;
    Rgb::new(byte(color.r), byte(color.g), byte(color.b))
}

/// A CSS colour, by name or in any other of its notations.
pub fn parse(text: &str) -> Option<Hsla> {
    let text = text.trim();
    // The parser also takes the digits of `#abc` without their sign.
    if text.bytes().all(|sign| sign.is_ascii_hexdigit()) {
        return None;
    }
    let [r, g, b, a] = csscolorparser::parse(text).ok()?.to_array().map(|part| part.clamp(0.0, 1.0));
    Some(Rgba { r, g, b, a }.into())
}

/// A colour as `#rrggbb`, or `#rrggbbaa` when something shows through it.
pub fn to_hex(color: Hsla) -> String {
    let Rgb { r, g, b, .. } = to_rgb(color);
    match (color.a * 255.0).round() as u8 {
        255 => format!("#{r:02x}{g:02x}{b:02x}"),
        a => format!("#{r:02x}{g:02x}{b:02x}{a:02x}"),
    }
}

/// A colour that is see-through already stays as its author wrote it.
fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    if color.a < 1.0 { color } else { Hsla { a: alpha, ..color } }
}

/// How bright it looks, from 0 to 1.
fn luminance(color: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = color.to_rgb();
    0.299 * r + 0.587 * g + 0.114 * b
}

/// The surface of a pane on this background.
pub fn elevate(color: Hsla) -> Hsla {
    let Rgba { r, g, b, a } = color.to_rgb();
    let target = if luminance(color) < 0.5 { 1.0 } else { 0.0 };
    let mix = |part: f32| part + (target - part) * 0.06;
    Rgba { r: mix(r), g: mix(g), b: mix(b), a }.into()
}

#[cfg(test)]
mod tests {
    use wave_term::Rgb;

    use super::{elevate, parse, to_hex, to_rgb, with_alpha};

    #[test]
    fn colours_are_read_as_css_writes_them() {
        for text in ["#f80", "#ff8800", "#ff8800ff", "rgb(255, 136, 0)", "rgba(255 136 0 / 1)", "hsl(32, 100%, 50%)"] {
            assert_eq!(parse(text).map(to_rgb), Some(Rgb::new(255, 136, 0)), "{text}");
        }
        assert!((parse("rgba(0, 0, 0, 0.5)").unwrap().a - 0.5).abs() < 0.01);
        assert_eq!(parse("teal").map(to_rgb), Some(Rgb::new(0, 128, 128)));
        assert_eq!(parse("tomato!"), None);
        assert_eq!(parse("abc"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn colours_are_written_as_they_are_read() {
        for text in ["#ff8800", "#ff880080", "#000000", "#7aa2f7"] {
            assert_eq!(to_hex(parse(text).unwrap()), text);
        }
        assert_eq!(to_hex(with_alpha(parse("#ff8800").unwrap(), 0.5)), "#ff880080");
    }

    #[test]
    fn panels_stand_out_from_the_background() {
        assert_eq!(to_rgb(elevate(parse("#282a36").unwrap())), Rgb::new(53, 55, 66));
        assert_eq!(to_rgb(elevate(parse("#ffffff").unwrap())), Rgb::new(240, 240, 240));
    }
}
