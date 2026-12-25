//! What Wave calls the background of a tab or a block: a CSS `background` with
//! an opacity and a blend mode (`bg`, `bg:opacity`, `bg:blendmode`). GPUI draws
//! neither gradients of more than two colours nor blend modes, so the layers
//! are drawn into a picture here, off the interface's thread and only when the
//! background or its size changes.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use image::RgbaImage;
use parking_lot::Mutex;
use wave_backend::Meta;
use wave_backend::rpc::{BackgroundConfigType, FullConfigType};

use crate::{http, theme};

/// The background of a tab: the preset it names, or its own.
pub fn describe(tab: &Meta, config: &FullConfigType) -> BackgroundConfigType {
    let preset = tab.get("tab:background").and_then(serde_json::Value::as_str).unwrap_or_default();
    if let Some(preset) = config.backgrounds.get(preset) {
        return preset.clone();
    }
    let own = tab.iter().filter(|(key, value)| (*key == "bg" || key.starts_with("bg:")) && !value.is_null());
    let own = own.map(|(key, value)| (key.clone(), value.clone())).collect();
    serde_json::from_value(serde_json::Value::Object(own)).unwrap_or_default()
}

/// Of what is active in the tab, or of the rest; the tab's own comes first.
pub fn border_color(tab: &Meta, config: &FullConfigType, is_active: bool) -> Option<Hsla> {
    let key = if is_active { "bg:activebordercolor" } else { "bg:bordercolor" };
    let own = tab.get(key).and_then(serde_json::Value::as_str).unwrap_or_default();
    theme::parse(own).or_else(|| {
        let preset = describe(tab, config);
        theme::parse(if is_active { &preset.bg_activebordercolor } else { &preset.bg_bordercolor })
    })
}

/// Draws it over the whole parent, which it should be the first child of. None
/// when there is no background.
pub fn of(tab: &Meta, config: &FullConfigType, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let background = describe(tab, config);
    if background.bg.is_empty() {
        return None;
    }
    let backdrop = window.use_keyed_state("tab-background", cx, |_, _| Backdrop::default());
    backdrop.update(cx, |backdrop, cx| backdrop.set(Some(&background), 0.5, cx));
    Some(backdrop.into_any_element())
}

/// Shows a background behind everything else in its parent.
#[derive(Default)]
pub struct Backdrop {
    css: String,
    blend: String,
    opacity: f32,
    layers: Arc<Vec<Layer>>,
    shown: Option<Arc<RenderImage>>,
    /// What `shown` was drawn for, or is being drawn for.
    size: Size<DevicePixels>,
    pictures: Pictures,
    drawing: Option<Task<()>>,
}

type Pictures = Arc<Mutex<HashMap<String, Option<Arc<RgbaImage>>>>>;

impl Backdrop {
    /// `opacity` is for a background that does not name one.
    pub fn set(&mut self, background: Option<&BackgroundConfigType>, opacity: f32, cx: &mut Context<Self>) {
        let (css, blend, opacity) = match background {
            Some(it) if !it.bg.trim().is_empty() => {
                let own = Some(it.bg_opacity as f32).filter(|own| *own > 0.0).map(|own| own.min(1.0));
                (it.bg.clone(), it.bg_blendmode.clone(), own.unwrap_or(opacity))
            }
            _ => Default::default(),
        };
        if (&css, &blend, opacity) == (&self.css, &self.blend, self.opacity) {
            return;
        }
        self.opacity = opacity;
        if (&css, &blend) != (&self.css, &self.blend) {
            let layers = parse(&css, &blend).unwrap_or_else(|| {
                if !css.is_empty() {
                    tracing::warn!(css, "a background that cannot be drawn");
                }
                Vec::new()
            });
            self.layers = Arc::new(layers);
            self.pictures = Pictures::default();
            self.size = Size::default();
            (self.css, self.blend) = (css, blend);
        }
        cx.notify();
    }

    fn draw(&mut self, area: Size<Pixels>, scale: f32, window: &mut Window, cx: &mut Context<Self>) {
        // A gradient is as good when it is enlarged.
        let scale = if self.layers.iter().any(|layer| matches!(layer.paint, Paint::Picture { .. })) {
            scale
        } else {
            (512.0 / area.width.max(area.height).as_f32().max(1.0)).min(1.0)
        };
        let size = area.to_device_pixels(scale);
        if size == self.size || size.width.0 <= 0 || size.height.0 <= 0 {
            return;
        }
        let is_resize = self.size.width.0 > 0;
        self.size = size;
        let (layers, pictures) = (Arc::clone(&self.layers), Arc::clone(&self.pictures));
        self.drawing = Some(cx.spawn_in(window, async move |this, cx| {
            if is_resize {
                // Once at the end instead of for every step of a drag.
                cx.background_executor().timer(Duration::from_millis(80)).await;
            }
            let (width, height) = (size.width.0 as u32, size.height.0 as u32);
            let drawn = blocking::unblock(move || {
                let mut drawn = paint(&layers, width, height, scale, &pictures);
                // GPUI's order.
                drawn.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
                Arc::new(RenderImage::new([image::Frame::new(drawn)]))
            })
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(old) = this.shown.replace(drawn) {
                    cx.drop_image(old, Some(window));
                }
                cx.notify();
            });
        }));
    }
}

impl Render for Backdrop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let backdrop = div().absolute().inset_0().opacity(self.opacity);
        match self.layers.as_slice() {
            [] => backdrop,
            [Layer { paint: Paint::Color(color), .. }] => backdrop.bg(*color),
            _ => {
                let (this, shown) = (cx.entity(), self.shown.clone());
                backdrop.child(
                    canvas(
                        move |bounds, window, cx| {
                            let scale = window.scale_factor();
                            this.update(cx, |this, cx| this.draw(bounds.size, scale, window, cx));
                        },
                        move |bounds, (), window, _| {
                            let Some(shown) = shown else { return };
                            let drawn = window.paint_image(bounds, bounds, Corners::default(), shown, 0, false);
                            if let Err(error) = drawn {
                                tracing::warn!(%error, "could not draw a background");
                            }
                        },
                    )
                    .size_full(),
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Layer {
    paint: Paint,
    blend: Blend,
}

#[derive(Debug, Clone, PartialEq)]
enum Paint {
    Color(Hsla),
    Gradient { shape: Shape, stops: Vec<Stop>, repeating: bool },
    Picture { url: String, at: [Length; 2], fit: Fit, repeat: [bool; 2] },
}

#[derive(Debug, Clone, PartialEq)]
enum Shape {
    /// Its direction in degrees, clockwise from the top.
    Linear(f32),
    /// Towards a corner, whose angle depends on the area: -1, 0 or 1 to the
    /// right and down.
    Corner(f32, f32),
    Radial {
        circle: bool,
        extent: Extent,
        at: [Length; 2],
    },
    Conic {
        from: f32,
        at: [Length; 2],
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
}

#[derive(Debug, Clone, PartialEq)]
struct Stop {
    /// Premultiplied, as CSS mixes them.
    color: [f32; 4],
    at: Option<Length>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Length {
    /// Of what there is, from 0 to 1.
    Share(f32),
    Pixels(f32),
}

impl Length {
    fn of(self, whole: f32, scale: f32) -> f32 {
        match self {
            Self::Share(share) => share * whole,
            Self::Pixels(pixels) => pixels * scale,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        if let Some(share) = text.strip_suffix('%') {
            return Some(Self::Share(share.parse::<f32>().ok()? / 100.0));
        }
        let pixels = text.strip_suffix("px").or_else(|| (text == "0").then_some(text))?;
        pixels.parse().ok().map(Self::Pixels)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Fit {
    Cover,
    Contain,
    /// None keeps the picture's own proportions.
    Size([Option<Length>; 2]),
}

/// The layers of a CSS `background`, the lowest first. None when there is
/// something in it that is not understood, or an address that is not allowed.
fn parse(css: &str, blend: &str) -> Option<Vec<Layer>> {
    let css = css.trim().trim_end_matches(';');
    let css = ["background-image", "background"]
        .iter()
        .find_map(|name| css.strip_prefix(name)?.trim_start().strip_prefix(':'))
        .unwrap_or(css);
    let blends: Vec<_> = blend.split(',').map(|name| Blend::parse(name.trim())).collect();
    let mut layers = Vec::new();
    for (index, text) in split(css, ',').into_iter().enumerate() {
        let blend = blends[index % blends.len()];
        // A layer may be a picture on a colour; the colour lies below all.
        let (picture, color) = parse_layer(text)?;
        layers.extend(picture.map(|paint| Layer { paint, blend }));
        layers.extend(color.map(|color| Layer { paint: Paint::Color(color), blend: Blend::Normal }));
    }
    layers.reverse();
    Some(layers)
}

fn parse_layer(text: &str) -> Option<(Option<Paint>, Option<Hsla>)> {
    let (mut picture, mut color) = (None, None);
    let (mut place, mut size): (Vec<&str>, Option<Vec<&str>>) = (Vec::new(), None);
    let mut repeat = [true, true];
    // The slash between position and size needs no spaces around it.
    for word in split(text, ' ').into_iter().flat_map(|word| split_slash(word)) {
        match word {
            "" => {}
            "/" => size = Some(Vec::new()),
            "no-repeat" => repeat = [false, false],
            "repeat" => repeat = [true, true],
            "repeat-x" => repeat = [true, false],
            "repeat-y" => repeat = [false, true],
            "scroll" | "fixed" | "local" | "border-box" | "padding-box" | "content-box" | "none" => {}
            _ if word.starts_with("url(") => picture = Some(word),
            _ if word.contains("-gradient(") => picture = Some(word),
            _ if size.as_ref().is_some_and(|size| size.len() < 2) && parse_size(word).is_some() => {
                size.as_mut()?.push(word);
            }
            _ if is_place(word) => place.push(word),
            _ => color = Some(theme::parse(word)?),
        }
    }
    let picture = match picture {
        None => None,
        Some(url) if url.starts_with("url(") => {
            let url = inside(url)?.trim_matches(['"', '\'', ' ']).to_string();
            if !is_allowed(&url) {
                return None;
            }
            let fit = match size.as_deref() {
                None | Some([]) => Fit::Size([None, None]),
                Some(["cover", ..]) => Fit::Cover,
                Some(["contain", ..]) => Fit::Contain,
                Some([width]) => Fit::Size([parse_size(width)?, None]),
                Some([width, height, ..]) => Fit::Size([parse_size(width)?, parse_size(height)?]),
            };
            Some(Paint::Picture { url, at: parse_place(&place, 0.0)?, fit, repeat })
        }
        Some(gradient) => Some(parse_gradient(gradient)?),
    };
    Some((picture, color))
}

/// As Wave has it: nothing relative, and no other protocols.
fn is_allowed(url: &str) -> bool {
    let is_drive = url.get(1..3).is_some_and(|rest| rest == ":/" || rest == ":\\");
    ["http:", "https:", "data:", "file:///", "/", "~/"].iter().any(|start| url.starts_with(start)) || is_drive
}

fn is_place(word: &str) -> bool {
    matches!(word, "left" | "right" | "top" | "bottom" | "center") || Length::parse(word).is_some()
}

/// The outer None is for a word that is no size, the inner one for `auto`.
fn parse_size(word: &str) -> Option<Option<Length>> {
    match word {
        "auto" | "cover" | "contain" => Some(None),
        word => Length::parse(word).map(Some),
    }
}

/// `otherwise` is where a place that is not named is, in each direction.
fn parse_place(words: &[&str], otherwise: f32) -> Option<[Length; 2]> {
    if words.is_empty() {
        return Some([Length::Share(otherwise); 2]);
    }
    let mut place = [None; 2];
    let mut unnamed = Vec::new();
    for word in words {
        match *word {
            "left" => place[0] = Some(Length::Share(0.0)),
            "right" => place[0] = Some(Length::Share(1.0)),
            "top" => place[1] = Some(Length::Share(0.0)),
            "bottom" => place[1] = Some(Length::Share(1.0)),
            "center" => unnamed.push(Length::Share(0.5)),
            word => unnamed.push(Length::parse(word)?),
        }
    }
    for (index, length) in unnamed.into_iter().enumerate() {
        let free = if place[index.min(1)].is_none() { index.min(1) } else { 1 - index.min(1) };
        place[free].get_or_insert(length);
    }
    Some(place.map(|length| length.unwrap_or(Length::Share(0.5))))
}

fn parse_gradient(text: &str) -> Option<Paint> {
    let (name, _) = text.split_once('(')?;
    let (repeating, name) = name.strip_prefix("repeating-").map_or((false, name), |name| (true, name));
    let mut parts = split(inside(text)?, ',');
    let first: Vec<_> = split(parts.first()?, ' ');
    let words = |after: &str| {
        let at = first.iter().position(|word| *word == after)?;
        Some(&first[at + 1..])
    };
    let place = || words("at").map_or(Some([Length::Share(0.5); 2]), |words| parse_place(words, 0.5));
    let starts_with_stop = first.first().is_some_and(|word| theme::parse(word).is_some());
    let shape = match name {
        "linear-gradient" => {
            if starts_with_stop {
                Shape::Linear(180.0)
            } else if let Some(sides) = words("to") {
                let towards = |plus: &str, minus: &str| {
                    f32::from(i8::from(sides.contains(&plus)) - i8::from(sides.contains(&minus)))
                };
                match (towards("right", "left"), towards("bottom", "top")) {
                    (0.0, down) => Shape::Linear(if down > 0.0 { 180.0 } else { 0.0 }),
                    (right, 0.0) => Shape::Linear(if right > 0.0 { 90.0 } else { 270.0 }),
                    (right, down) => Shape::Corner(right, down),
                }
            } else {
                Shape::Linear(parse_angle(first.first()?)?)
            }
        }
        "radial-gradient" => {
            let has = |word| !starts_with_stop && first.contains(&word);
            let extent = if has("closest-side") {
                Extent::ClosestSide
            } else if has("farthest-side") {
                Extent::FarthestSide
            } else if has("closest-corner") {
                Extent::ClosestCorner
            } else {
                Extent::FarthestCorner
            };
            Shape::Radial { circle: has("circle"), extent, at: place()? }
        }
        "conic-gradient" => {
            let from = words("from").map_or(Some(0.0), |words| parse_angle(words.first()?))?;
            Shape::Conic { from, at: place()? }
        }
        _ => return None,
    };
    if !starts_with_stop {
        parts.remove(0);
    }
    let mut stops = Vec::new();
    for part in parts {
        let words = split(part, ' ');
        let (color, places) = words.split_first()?;
        let Hsla { a, .. } = theme::parse(color)?;
        let Rgba { r, g, b, .. } = theme::parse(color)?.to_rgb();
        let color = [r * a, g * a, b * a, a];
        let at = |place: &str| match shape {
            Shape::Conic { .. } => parse_angle(place).map(|angle| Length::Share(angle / 360.0)),
            _ => None,
        };
        let places = places.iter().map(|place| Length::parse(place).or_else(|| at(place)));
        let places: Vec<_> = places.collect::<Option<_>>()?;
        if places.is_empty() {
            stops.push(Stop { color, at: None });
        }
        stops.extend(places.into_iter().map(|at| Stop { color, at: Some(at) }));
    }
    (stops.len() >= 2).then_some(Paint::Gradient { shape, stops, repeating })
}

/// In degrees.
fn parse_angle(text: &str) -> Option<f32> {
    for (unit, degrees) in [("deg", 1.0), ("grad", 0.9), ("rad", 180.0 / std::f32::consts::PI), ("turn", 360.0)] {
        if let Some(number) = text.strip_suffix(unit) {
            return number.parse::<f32>().ok().map(|number| number * degrees);
        }
    }
    (text == "0").then_some(0.0)
}

/// What is between the outer brackets.
fn inside(text: &str) -> Option<&str> {
    text.split_once('(')?.1.strip_suffix(')')
}

/// Splits outside of brackets and quotes; without empty parts.
fn split(text: &str, separator: char) -> Vec<&str> {
    let (mut depth, mut quote, mut start) = (0, None, 0);
    let mut parts = Vec::new();
    for (at, sign) in text.char_indices() {
        match (quote, sign) {
            (Some(open), sign) if sign == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(sign),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, sign) if depth == 0 && (sign == separator || (separator == ' ' && sign.is_whitespace())) => {
                parts.push(&text[start..at]);
                start = at + sign.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts.into_iter().map(str::trim).filter(|part| !part.is_empty()).collect()
}

fn split_slash(word: &str) -> Vec<&str> {
    match word.split_once('/').filter(|_| !word.contains('(')) {
        Some((place, size)) => vec![place, "/", size],
        None => vec![word],
    }
}

/// How a layer mixes with the ones below it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blend {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    fn parse(name: &str) -> Self {
        match name {
            "multiply" => Self::Multiply,
            "screen" => Self::Screen,
            "overlay" => Self::Overlay,
            "darken" => Self::Darken,
            "lighten" => Self::Lighten,
            "color-dodge" => Self::ColorDodge,
            "color-burn" => Self::ColorBurn,
            "hard-light" => Self::HardLight,
            "soft-light" => Self::SoftLight,
            "difference" => Self::Difference,
            "exclusion" => Self::Exclusion,
            "hue" => Self::Hue,
            "saturation" => Self::Saturation,
            "color" => Self::Color,
            "luminosity" => Self::Luminosity,
            _ => Self::Normal,
        }
    }

    /// The W3C's "Compositing and Blending", of `below` and `above`.
    fn mix(self, below: [f32; 3], above: [f32; 3]) -> [f32; 3] {
        match self {
            Self::Hue => with_luminosity(with_saturation(above, saturation(below)), luminosity(below)),
            Self::Saturation => with_luminosity(with_saturation(below, saturation(above)), luminosity(below)),
            Self::Color => with_luminosity(above, luminosity(below)),
            Self::Luminosity => with_luminosity(below, luminosity(above)),
            _ => std::array::from_fn(|part| self.mix_part(below[part], above[part])),
        }
    }

    fn mix_part(self, below: f32, above: f32) -> f32 {
        let hard = |below: f32, above: f32| {
            if above <= 0.5 { below * 2.0 * above } else { Self::Screen.mix_part(below, 2.0 * above - 1.0) }
        };
        match self {
            Self::Multiply => below * above,
            Self::Screen => below + above - below * above,
            Self::Overlay => hard(above, below),
            Self::HardLight => hard(below, above),
            Self::Darken => below.min(above),
            Self::Lighten => below.max(above),
            Self::ColorDodge if below <= 0.0 => 0.0,
            Self::ColorDodge if above >= 1.0 => 1.0,
            Self::ColorDodge => (below / (1.0 - above)).min(1.0),
            Self::ColorBurn if below >= 1.0 => 1.0,
            Self::ColorBurn if above <= 0.0 => 0.0,
            Self::ColorBurn => 1.0 - ((1.0 - below) / above).min(1.0),
            Self::SoftLight if above <= 0.5 => below - (1.0 - 2.0 * above) * below * (1.0 - below),
            Self::SoftLight => {
                let curve = if below <= 0.25 { ((16.0 * below - 12.0) * below + 4.0) * below } else { below.sqrt() };
                below + (2.0 * above - 1.0) * (curve - below)
            }
            Self::Difference => (below - above).abs(),
            Self::Exclusion => below + above - 2.0 * below * above,
            _ => above,
        }
    }
}

fn luminosity([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn saturation([r, g, b]: [f32; 3]) -> f32 {
    r.max(g).max(b) - r.min(g).min(b)
}

fn with_luminosity(color: [f32; 3], wanted: f32) -> [f32; 3] {
    let by = wanted - luminosity(color);
    let color = color.map(|part| part + by);
    let (least, most) = (color.into_iter().fold(f32::MAX, f32::min), color.into_iter().fold(f32::MIN, f32::max));
    color.map(|part| {
        if least < 0.0 {
            wanted + (part - wanted) * wanted / (wanted - least)
        } else if most > 1.0 {
            wanted + (part - wanted) * (1.0 - wanted) / (most - wanted)
        } else {
            part
        }
    })
}

fn with_saturation(color: [f32; 3], wanted: f32) -> [f32; 3] {
    let least = color.into_iter().fold(f32::MAX, f32::min);
    let own = saturation(color);
    color.map(|part| if own > 0.0 { (part - least) * wanted / own } else { 0.0 })
}

/// A layer that knows its area, so that it can be asked for every pixel.
enum Ready {
    Color([f32; 4]),
    Gradient { line: Line, stops: Vec<(f32, [f32; 4])>, repeating: bool },
    Picture { picture: RgbaImage, at: [i64; 2], repeat: [bool; 2] },
}

/// Where along a gradient a pixel is.
enum Line {
    Linear { direction: [f32; 2], middle: [f32; 2], length: f32 },
    Radial { center: [f32; 2], radius: [f32; 2] },
    Conic { center: [f32; 2], from: f32 },
}

impl Ready {
    fn new(paint: &Paint, width: u32, height: u32, scale: f32, pictures: &Pictures) -> Option<Self> {
        let area = [width as f32, height as f32];
        let place = |at: &[Length; 2]| [at[0].of(area[0], scale), at[1].of(area[1], scale)];
        Some(match paint {
            Paint::Color(color) => {
                let Rgba { r, g, b, a } = color.to_rgb();
                Self::Color([r * a, g * a, b * a, a])
            }
            Paint::Gradient { shape, stops, repeating } => {
                let line = match shape {
                    Shape::Linear(angle) => Line::linear(angle.to_radians().sin_cos(), area),
                    // At right angles to the other diagonal.
                    Shape::Corner(right, down) => {
                        let [x, y] = [right * area[1], -down * area[0]];
                        let length = x.hypot(y).max(f32::EPSILON);
                        Line::linear((x / length, y / length), area)
                    }
                    Shape::Radial { circle, extent, at } => {
                        let center = place(at);
                        Line::Radial { center, radius: radius(center, area, *circle, *extent) }
                    }
                    Shape::Conic { from, at } => Line::Conic { center: place(at), from: from.to_radians() },
                };
                let stops = resolve(stops, line.length(), scale);
                Self::Gradient { line, stops, repeating: *repeating }
            }
            Paint::Picture { url, at, fit, repeat } => {
                let picture = load(url, pictures)?;
                let own = [picture.width() as f32, picture.height() as f32];
                let size = match fit {
                    Fit::Cover | Fit::Contain => {
                        let (x, y) = (area[0] / own[0], area[1] / own[1]);
                        let by = if *fit == Fit::Cover { x.max(y) } else { x.min(y) };
                        [own[0] * by, own[1] * by]
                    }
                    Fit::Size(size) => {
                        let wanted =
                            [size[0].map(|size| size.of(area[0], scale)), size[1].map(|size| size.of(area[1], scale))];
                        match wanted {
                            [Some(width), Some(height)] => [width, height],
                            [Some(width), None] => [width, own[1] * width / own[0]],
                            [None, Some(height)] => [own[0] * height / own[1], height],
                            [None, None] => [own[0] * scale, own[1] * scale],
                        }
                    }
                };
                // Rounding must not leave an edge uncovered.
                let size = size.map(|length| (length - 0.01).ceil().clamp(1.0, 16384.0) as u32);
                // A share of the place is one of what is left beside the picture.
                let at: [f32; 2] = std::array::from_fn(|i| at[i].of(area[i] - size[i] as f32, scale));
                let filter = image::imageops::FilterType::Triangle;
                let picture = image::imageops::resize(&*picture, size[0], size[1], filter);
                Self::Picture { picture, at: at.map(|at| at.round() as i64), repeat: *repeat }
            }
        })
    }

    /// Premultiplied.
    fn at(&self, x: u32, y: u32) -> [f32; 4] {
        match self {
            Self::Color(color) => *color,
            Self::Gradient { line, stops, repeating } => {
                color_at(stops, line.at(x as f32 + 0.5, y as f32 + 0.5), *repeating)
            }
            Self::Picture { picture, at, repeat } => {
                let place = |index: usize, position: u32, length: u32| {
                    let position = i64::from(position) - at[index];
                    let within = position.rem_euclid(i64::from(length));
                    (repeat[index] || position == within).then_some(within as u32)
                };
                let (Some(x), Some(y)) = (place(0, x, picture.width()), place(1, y, picture.height())) else {
                    return [0.0; 4];
                };
                let [r, g, b, a] = picture.get_pixel(x, y).0.map(|part| f32::from(part) / 255.0);
                [r * a, g * a, b * a, a]
            }
        }
    }
}

impl Line {
    fn linear((x, y): (f32, f32), [width, height]: [f32; 2]) -> Self {
        let length = (width * x).abs() + (height * y).abs();
        Self::Linear { direction: [x, -y], middle: [width / 2.0, height / 2.0], length }
    }

    fn length(&self) -> f32 {
        match self {
            Self::Linear { length, .. } => *length,
            Self::Radial { radius, .. } => radius[0],
            Self::Conic { .. } => 1.0,
        }
    }

    fn at(&self, x: f32, y: f32) -> f32 {
        match self {
            Self::Linear { direction, middle, length } => {
                0.5 + ((x - middle[0]) * direction[0] + (y - middle[1]) * direction[1]) / length.max(f32::EPSILON)
            }
            Self::Radial { center, radius } => {
                let part = |by: usize, at: f32| (at - center[by]) / radius[by].max(f32::EPSILON);
                part(0, x).hypot(part(1, y))
            }
            Self::Conic { center, from } => {
                let angle = (x - center[0]).atan2(center[1] - y) - from;
                (angle / std::f32::consts::TAU).rem_euclid(1.0)
            }
        }
    }
}

fn radius(center: [f32; 2], area: [f32; 2], circle: bool, extent: Extent) -> [f32; 2] {
    let near: [f32; 2] = std::array::from_fn(|i| center[i].abs().min((area[i] - center[i]).abs()));
    let far: [f32; 2] = std::array::from_fn(|i| center[i].abs().max((area[i] - center[i]).abs()));
    let is_corner = matches!(extent, Extent::ClosestCorner | Extent::FarthestCorner);
    let is_near = matches!(extent, Extent::ClosestCorner | Extent::ClosestSide);
    let sides = if is_near { near } else { far };
    match (circle, is_corner) {
        (true, true) => [sides[0].hypot(sides[1]); 2],
        (true, false) if is_near => [sides[0].min(sides[1]); 2],
        (true, false) => [sides[0].max(sides[1]); 2],
        // An ellipse through the corner with the proportions of the sides.
        (false, true) => sides.map(|side| side * std::f32::consts::SQRT_2),
        (false, false) => sides,
    }
}

/// Every stop with its place: the ones without are spread evenly.
fn resolve(stops: &[Stop], length: f32, scale: f32) -> Vec<(f32, [f32; 4])> {
    let last = stops.len() - 1;
    let mut places: Vec<Option<f32>> = stops
        .iter()
        .map(|stop| {
            stop.at.map(|at| match at {
                Length::Share(share) => share,
                Length::Pixels(pixels) => pixels * scale / length.max(f32::EPSILON),
            })
        })
        .collect();
    places[0].get_or_insert(0.0);
    places[last].get_or_insert(1.0);
    let mut before = 0;
    for index in 1..=last {
        let Some(place) = places[index] else { continue };
        let from = places[before].unwrap_or_default();
        // None goes back behind the one before it.
        let place = place.max(from);
        places[index] = Some(place);
        for (step, between) in (1..).zip(&mut places[before + 1..index]) {
            *between = Some(from + (place - from) * step as f32 / (index - before) as f32);
        }
        before = index;
    }
    places.into_iter().zip(stops).map(|(place, stop)| (place.unwrap_or_default(), stop.color)).collect()
}

fn color_at(stops: &[(f32, [f32; 4])], at: f32, repeating: bool) -> [f32; 4] {
    let (first, last) = (stops[0], stops[stops.len() - 1]);
    let length = last.0 - first.0;
    let at = if repeating && length > 0.0 { first.0 + (at - first.0).rem_euclid(length) } else { at };
    let next = stops.partition_point(|(place, _)| *place <= at);
    if next == 0 {
        return first.1;
    }
    let Some((to, after)) = stops.get(next) else { return last.1 };
    let (from, before) = stops[next - 1];
    let share = (at - from) / (to - from);
    std::array::from_fn(|part| before[part] + (after[part] - before[part]) * share)
}

fn paint(layers: &[Layer], width: u32, height: u32, scale: f32, pictures: &Pictures) -> RgbaImage {
    let layers: Vec<_> = layers
        .iter()
        .filter_map(|layer| Some((Ready::new(&layer.paint, width, height, scale, pictures)?, layer.blend)))
        .collect();
    RgbaImage::from_fn(width, height, |x, y| {
        let mut below = [0.0; 4];
        for (layer, blend) in &layers {
            below = compose(below, layer.at(x, y), *blend);
        }
        let [r, g, b, a] = below;
        let byte = |part: f32| (part * 255.0).round().clamp(0.0, 255.0) as u8;
        let plain = |part: f32| if a > 0.0 { byte(part / a) } else { 0 };
        image::Rgba([plain(r), plain(g), plain(b), byte(a)])
    })
}

/// Both and the result premultiplied.
fn compose(below: [f32; 4], above: [f32; 4], blend: Blend) -> [f32; 4] {
    let (under, over) = (below[3], above[3]);
    if over <= 0.0 {
        return below;
    }
    let plain = |[r, g, b, a]: [f32; 4]| if a > 0.0 { [r / a, g / a, b / a] } else { [0.0; 3] };
    let mixed = blend.mix(plain(below), plain(above));
    let part = |i: usize| above[i] * (1.0 - under) + under * over * mixed[i] + (1.0 - over) * below[i];
    [part(0), part(1), part(2), over + under * (1.0 - over)]
}

fn load(url: &str, pictures: &Pictures) -> Option<Arc<RgbaImage>> {
    if let Some(known) = pictures.lock().get(url) {
        return known.clone();
    }
    let loaded = read(url).and_then(|bytes| Ok(image::load_from_memory(&bytes)?.into_rgba8()));
    let loaded = match loaded {
        Ok(picture) => Some(Arc::new(picture)),
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "a background's picture");
            None
        }
    };
    pictures.lock().insert(url.into(), loaded.clone());
    loaded
}

fn read(url: &str) -> Result<Vec<u8>> {
    if let Some(data) = url.strip_prefix("data:") {
        let (kind, data) = data.split_once(',').context("no data in the address")?;
        if !kind.ends_with(";base64") {
            bail!("only base64 data can be a picture");
        }
        return Ok(base64::engine::general_purpose::STANDARD.decode(data.trim())?);
    }
    if url.starts_with("http:") || url.starts_with("https:") {
        return download(url);
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = match path.strip_prefix("~/") {
        Some(rest) => std::env::home_dir().context("this user has no home directory")?.join(rest),
        None => PathBuf::from(path),
    };
    std::fs::read(&path).with_context(|| path.display().to_string())
}

/// From the web, or from the last time: a tab is opened more often than its
/// picture changes, and also without a network.
fn download(url: &str) -> Result<Vec<u8>> {
    const FRESH: Duration = Duration::from_secs(24 * 60 * 60);
    const LIMIT: u64 = 64 * 1024 * 1024;
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    let kept = cache_directory()?.join(format!("{:016x}", hasher.finish()));
    let age = kept.metadata().and_then(|file| file.modified()).ok().and_then(|at| at.elapsed().ok());
    if age.is_some_and(|age| age < FRESH) {
        return Ok(std::fs::read(&kept)?);
    }
    let fetch = || -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let request = http::agent().get(url).config().timeout_global(Some(Duration::from_secs(60)));
        let response = request.http_status_as_error(true).build().call()?;
        response.into_body().into_reader().take(LIMIT).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match fetch() {
        Ok(bytes) => {
            // Only pictures are worth keeping.
            if image::guess_format(&bytes).is_ok()
                && let Err(error) = keep(&kept, &bytes)
            {
                tracing::warn!(%error, "could not keep a background's picture");
            }
            Ok(bytes)
        }
        Err(error) if age.is_some() => {
            tracing::warn!(error = format!("{error:#}"), "using an older background's picture");
            Ok(std::fs::read(&kept)?)
        }
        Err(error) => Err(error.context("could not download it")),
    }
}

fn keep(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(path))?;
    // Another window may read it meanwhile.
    let unfinished = path.with_extension(format!("{}", std::process::id()));
    std::fs::write(&unfinished, bytes)?;
    std::fs::rename(unfinished, path)
}

fn cache_directory() -> Result<PathBuf> {
    let home = || std::env::home_dir().ok_or_else(|| anyhow!("this user has no home directory"));
    let named = |variable| std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = if cfg!(target_os = "macos") {
        home()?.join("Library/Caches")
    } else if cfg!(target_os = "windows") {
        named("LOCALAPPDATA").map_or_else(|| home().map(|home| home.join("AppData/Local")), Ok)?
    } else {
        named("XDG_CACHE_HOME").map_or_else(|| home().map(|home| home.join(".cache")), Ok)?
    };
    Ok(base.join(crate::package::directory()).join("backgrounds"))
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use image::RgbaImage;

    use super::{Blend, Pictures, paint, parse, saturation};

    fn drawn(css: &str, blend: &str, width: u32, height: u32) -> RgbaImage {
        paint(&parse(css, blend).unwrap(), width, height, 1.0, &Pictures::default())
    }

    fn near(image: &RgbaImage, x: u32, y: u32, expected: [u8; 4]) {
        let own = image.get_pixel(x, y).0;
        let is_near = own.iter().zip(expected).all(|(own, expected)| own.abs_diff(expected) <= 4);
        assert!(is_near, "{x},{y} is {own:?}, not {expected:?}");
    }

    #[test]
    fn gradients_run_the_way_they_say() {
        let across = drawn("linear-gradient(90deg, red, lime 50%, blue)", "", 201, 3);
        near(&across, 0, 1, [255, 0, 0, 255]);
        near(&across, 50, 1, [128, 128, 0, 255]);
        near(&across, 100, 1, [0, 255, 0, 255]);
        near(&across, 200, 1, [0, 0, 255, 255]);
        near(&drawn("linear-gradient(black, white)", "", 3, 201), 1, 200, [255; 4]);
        near(&drawn("linear-gradient(to top left, black, white)", "", 200, 200), 0, 0, [255; 4]);
        near(&drawn("linear-gradient(0deg, black 0px 10px, white 10px)", "", 3, 40), 1, 32, [0, 0, 0, 255]);
        near(
            &drawn("repeating-linear-gradient(90deg, red 0 10px, blue 10px 20px)", "", 40, 1),
            25,
            0,
            [255, 0, 0, 255],
        );
        near(&drawn("conic-gradient(red 0deg 90deg, blue 90deg)", "", 40, 40), 30, 5, [255, 0, 0, 255]);
    }

    #[test]
    fn radial_gradients_reach_the_farthest_corner() {
        let circle = drawn("radial-gradient(circle at 50% 50%, white, transparent 50%)", "", 201, 201);
        near(&circle, 100, 100, [255; 4]);
        assert_eq!(circle.get_pixel(0, 0).0[3], 0);
        let corner = drawn("radial-gradient(at top right, red, blue)", "", 101, 51);
        near(&corner, 100, 0, [255, 0, 0, 255]);
        near(&corner, 0, 50, [0, 0, 255, 255]);
    }

    #[test]
    fn layers_lie_on_each_other() {
        near(&drawn("linear-gradient(red, red), blue", "", 2, 2), 0, 0, [255, 0, 0, 255]);
        near(&drawn("linear-gradient(rgba(255,0,0,.5), rgba(255,0,0,.5)), blue", "", 2, 2), 0, 0, [128, 0, 128, 255]);
        let mixed = drawn("linear-gradient(#888, #888), linear-gradient(#888, #888)", "multiply", 2, 2);
        near(&mixed, 0, 0, [73, 73, 73, 255]);
    }

    #[test]
    fn blend_modes_are_the_ones_of_css() {
        for (name, expected) in [
            ("screen", 0.8),
            ("overlay", 0.6),
            ("darken", 0.5),
            ("lighten", 0.6),
            ("hard-light", 0.6),
            ("color-dodge", 1.0),
            ("color-burn", 1.0 - 0.5 / 0.6),
            ("difference", 0.1),
            ("exclusion", 0.5),
            ("nonsense", 0.6),
        ] {
            let [mixed, ..] = Blend::parse(name).mix([0.5; 3], [0.6; 3]);
            assert!((mixed - expected).abs() < 0.001, "{name} makes {mixed}");
        }
        let grey = Blend::Saturation.mix([0.8, 0.2, 0.2], [0.5; 3]);
        assert!(saturation(grey) < 0.001);
    }

    #[test]
    fn pictures_are_placed() {
        let mut bytes = Vec::new();
        let red = RgbaImage::from_pixel(10, 5, image::Rgba([255, 0, 0, 255]));
        red.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        let url = format!("url(\"data:image/png;base64,{}\")", base64::engine::general_purpose::STANDARD.encode(bytes));
        let covers = |rest: &str| {
            let drawn = drawn(&format!("{url} {rest}"), "", 40, 40);
            [(0, 0), (20, 20), (39, 39)].map(|(x, y)| drawn.get_pixel(x, y).0[3] > 0)
        };
        assert_eq!(covers("center/cover no-repeat"), [true, true, true]);
        assert_eq!(covers("center / contain no-repeat"), [false, true, false]);
        assert_eq!(covers("no-repeat center/auto"), [false, true, false]);
        assert_eq!(covers("no-repeat"), [true, false, false]);
        assert_eq!(covers("right bottom no-repeat"), [false, false, true]);
        assert_eq!(covers(""), [true, true, true]);
        assert_eq!(covers("no-repeat 0 0 / 100% 100%"), [true, true, true]);
    }

    #[test]
    fn unsafe_or_broken_backgrounds_are_none() {
        for css in
            ["url(picture.png)", "url(ftp://a/b)", "linear-gradient(red)", "nonsense", "wavy-gradient(red, blue)"]
        {
            assert_eq!(parse(css, ""), None, "{css}");
        }
        assert_eq!(parse("background: green;", "").map(|layers| layers.len()), Some(1));
        assert_eq!(parse("", ""), Some(Vec::new()));
    }

    #[test]
    fn waves_own_backgrounds_are_understood() {
        for css in [
            "linear-gradient( 226.4deg,  rgba(255,26,1,1) 28.9%, rgba(254,155,1,1) 33%, rgba(113,63,254,1) 100.1% )",
            "linear-gradient(120deg,hsla(350, 65%, 57%, 1),hsla(30,60%,60%, .75), hsl(230,60%,40%)),\
             radial-gradient(at top right,hsla(300,60%,70%,0.3),transparent)",
            "linear-gradient(135deg, purple, blue, teal)",
            "url('/path/to/ocean.jpg') center/cover no-repeat",
        ] {
            assert!(parse(css, "overlay").is_some(), "{css}");
        }
    }
}
