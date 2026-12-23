//! The size of everything in every window. What is measured in `rem`, as text
//! and GPUI Kit's components are, follows by itself; a view with sizes in
//! pixels, such as a terminal's font, multiplies them by [`factor`]. The next
//! start has the same size, as Chromium keeps it for Wave.

use gpui_kit::component::Theme;
use gpui_kit::*;
use serde_json::Value;
use wave_backend::ORef;
use wave_backend::rpc::{Client, CommandSetMetaData};

use crate::state::AppState;

const LEAST: f32 = 0.4;
const MOST: f32 = 2.6;
const STEP: f32 = 0.2;
const FONT_SIZE: f32 = 16.0;

/// In the metadata of the store's client object.
const KEY: &str = "next:zoom";

struct Zoom {
    factor: f32,
    /// The object that keeps it.
    client: String,
}

impl Global for Zoom {}

pub fn factor(cx: &App) -> f32 {
    cx.try_global::<Zoom>().map_or(1.0, |zoom| zoom.factor)
}

/// Of the theme, which gives every window its `rem`.
pub fn font_size(cx: &App) -> Pixels {
    px(FONT_SIZE * factor(cx))
}

/// As it was the last time; once, before the first window.
pub fn restore(client: &Client, cx: &mut App) {
    if cx.has_global::<Zoom>() {
        return;
    }
    cx.set_global(Zoom { factor: 1.0, client: client.oid.clone() });
    if let Some(stored) = client.meta.get(KEY).and_then(Value::as_f64) {
        show(stepped(stored as f32, 0.0), cx);
    }
}

pub fn reset(cx: &mut App) {
    set(1.0, cx);
}

/// By so many steps, larger or smaller.
pub fn step(by: f32, cx: &mut App) {
    set(stepped(factor(cx), by), cx);
}

fn stepped(factor: f32, by: f32) -> f32 {
    // Tenths, or many steps up and down would not end where they began.
    ((factor + by * STEP) * 10.0).round().clamp(LEAST * 10.0, MOST * 10.0) / 10.0
}

fn set(factor: f32, cx: &mut App) {
    // No window is there yet, otherwise.
    let Some(zoom) = cx.try_global::<Zoom>().filter(|zoom| zoom.factor != factor) else { return };
    let stored = if factor == 1.0 { Value::Null } else { (f64::from((factor * 10.0).round()) / 10.0).into() };
    let meta = [(KEY.to_string(), stored)].into_iter().collect();
    let change = CommandSetMetaData { oref: ORef::new("client", &zoom.client), meta };
    AppState::backend(cx, |backend| backend.run("keep the zoom", move |client| client.rpc().set_meta(&change)));
    show(factor, cx);
}

fn show(factor: f32, cx: &mut App) {
    cx.global_mut::<Zoom>().factor = factor;
    let size = font_size(cx);
    Theme::update(cx, |theme| theme.font_size = size);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::stepped;

    #[test]
    fn zoom_stays_within_its_limits() {
        assert_eq!(stepped(1.0, 1.0), 1.2);
        assert_eq!(stepped(stepped(1.2, 1.0), -2.0), 1.0);
        assert_eq!((stepped(0.4, -1.0), stepped(2.6, 1.0)), (0.4, 2.6));
    }
}
