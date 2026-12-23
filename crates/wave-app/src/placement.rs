//! Where windows go: Wave's store keeps the position and size of each.
//!
//! On macOS the coordinates belong to the display, elsewhere to the whole
//! desktop; both are what the display itself reports, so nothing here cares.

use gpui_kit::*;

pub const MIN_SIZE: Size<Pixels> = size(px(800.0), px(500.0));
const MAX_DEFAULT_SIZE: Size<Pixels> = size(px(2000.0), px(1200.0));
/// Of a new window to the edges of its display.
const MARGIN: Pixels = px(100.0);

/// Moves a window into the part of its display that is free of bars and docks,
/// and makes it smaller only when it does not fit.
pub fn fit(window: Bounds<Pixels>, area: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = window.size.max(&MIN_SIZE).min(&area.size);
    let within = |at: Pixels, start: Pixels, room: Pixels| at.clamp(start, start + room);
    let origin = point(
        within(window.origin.x, area.origin.x, area.size.width - size.width),
        within(window.origin.y, area.origin.y, area.size.height - size.height),
    );
    Bounds::new(origin, size)
}

/// A window that goes to another display, in the same place of what is free
/// there. It is made smaller only when it does not fit.
pub fn moved(window: Bounds<Pixels>, from: Bounds<Pixels>, to: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = window.size.min(&to.size);
    let within =
        |at: Pixels, start: Pixels, new: Pixels, room: Pixels| new + (at - start).clamp(px(0.0), room.max(px(0.0)));
    let origin = point(
        within(window.origin.x, from.origin.x, to.origin.x, to.size.width - size.width),
        within(window.origin.y, from.origin.y, to.origin.y, to.size.height - size.height),
    );
    Bounds::new(origin, size)
}

/// A window that never had a place. `wanted` is the setting
/// `window:dimensions`.
pub fn default(area: Bounds<Pixels>, wanted: &str) -> Bounds<Pixels> {
    let room = area.size - size(MARGIN, MARGIN);
    let size = dimensions(wanted).unwrap_or_else(|| room.min(&MAX_DEFAULT_SIZE));
    let origin = area.origin + point(MARGIN / 2.0, MARGIN / 2.0);
    fit(Bounds::new(origin, size), area)
}

/// `1200x800`
fn dimensions(text: &str) -> Option<Size<Pixels>> {
    let (width, height) = text.trim().split_once(['x', 'X'])?;
    let side = |text: &str| text.trim().parse::<u16>().ok().filter(|side| *side > 0).map(|side| px(f32::from(side)));
    Some(size(side(width)?, side(height)?))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, Pixels, bounds, point, px, size};

    use super::{default, fit, moved};

    fn at(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        bounds(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn a_window_stays_where_it_was_when_that_can_be_seen() {
        let area = at(0.0, 25.0, 1600.0, 975.0);
        assert_eq!(fit(at(200.0, 100.0, 1000.0, 700.0), area), at(200.0, 100.0, 1000.0, 700.0));
    }

    #[test]
    fn a_window_from_a_larger_display_is_moved_and_shrunk() {
        let area = at(0.0, 25.0, 1600.0, 975.0);
        assert_eq!(fit(at(2500.0, 1200.0, 1000.0, 700.0), area), at(600.0, 300.0, 1000.0, 700.0));
        assert_eq!(fit(at(-50.0, 0.0, 3000.0, 2000.0), area), area);
        assert_eq!(fit(at(0.0, 30.0, 10.0, 10.0), area).size, size(px(800.0), px(500.0)));
    }

    #[test]
    fn a_window_keeps_its_place_on_another_display() {
        let (from, to) = (at(0.0, 25.0, 1600.0, 975.0), at(1600.0, -200.0, 1280.0, 700.0));
        assert_eq!(moved(at(100.0, 75.0, 900.0, 600.0), from, to), at(1700.0, -150.0, 900.0, 600.0));
        assert_eq!(moved(at(600.0, 400.0, 900.0, 600.0), from, to), at(1980.0, -100.0, 900.0, 600.0));
        assert_eq!(moved(at(-40.0, 0.0, 1600.0, 900.0), from, to), to);
    }

    #[test]
    fn a_new_window_has_the_size_of_the_settings_or_most_of_the_display() {
        let area = at(0.0, 25.0, 1600.0, 975.0);
        assert_eq!(default(area, ""), at(50.0, 75.0, 1500.0, 875.0));
        assert_eq!(default(area, "1000x600"), at(50.0, 75.0, 1000.0, 600.0));
        assert_eq!(default(area, "0xbad"), default(area, ""));
        assert_eq!(default(at(0.0, 0.0, 5000.0, 3000.0), "").size, size(px(2000.0), px(1200.0)));
    }
}
