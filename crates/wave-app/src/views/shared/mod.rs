//! What several views need: who sees them, the connection they ask, a picker
//! with a filter, a path picker, and the line that says how an action went.

pub mod connection;
pub mod notice;
pub mod path_picker;
pub mod picker;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

/// Whether anybody can see a pane. What asks again and again asks only then.
pub struct Seen {
    pane: bool,
    window: bool,
}

impl Seen {
    pub fn new(window: &Window) -> Self {
        Self { pane: true, window: is_presented(window) }
    }

    pub fn set_pane(&mut self, shown: bool) {
        self.pane = shown;
    }

    pub fn update_window(&mut self, window: &Window) {
        self.window = is_presented(window);
    }

    pub fn get(&self) -> bool {
        self.pane && self.window
    }
}

/// The UI check keeps its window behind the others, where the system calls it
/// hidden although the check looks at it.
fn is_presented(window: &Window) -> bool {
    window.is_visible() || (cfg!(feature = "driver") && std::env::var_os("GPUI_KIT_DRIVER").is_some())
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

/// The last part of a path, whichever way its slashes lean.
pub fn last_part(path: &str) -> &str {
    let path = path.trim_end_matches(['/', '\\']);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::last_part;

    #[test]
    fn a_path_is_called_by_its_last_part() {
        for (path, name) in [("~/Dev/wave/", "wave"), (r"C:\code\wave", "wave"), ("wave", "wave"), ("/", "")] {
            assert_eq!(last_part(path), name, "{path}");
        }
    }
}
