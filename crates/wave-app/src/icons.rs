//! Wave names icons after Font Awesome, in block metadata, widgets, workspaces
//! and tab flags. The app draws Lucide's, which come with GPUI Kit.

use gpui_kit::component::Icon;
use gpui_kit::*;

use crate::assets::Assets;

/// The icon for one of Wave's names, such as `chart-line`, `solid@cloud`,
/// `fa-folder` or `regular@square-terminal`; a square for an unknown one.
pub fn icon(name: &str) -> Icon {
    Icon::empty().path(path(name))
}

fn path(name: &str) -> SharedString {
    let name = name.rsplit_once('@').map_or(name, |(_, name)| name);
    // `js fa-brands`: the rest names a style.
    let name = name.split(['+', ' ']).next().unwrap_or(name);
    let name = name.strip_prefix("fa-").unwrap_or(name);
    let lucide = LUCIDE.iter().find(|(wave, _)| *wave == name).map_or(name, |(_, lucide)| lucide);
    let file = |name: &str| format!("icons/{name}.svg");
    match Assets.load(&file(lucide)) {
        Ok(Some(_)) => file(lucide).into(),
        _ => file("square").into(),
    }
}

/// Names that differ; the others are the same in both sets.
const LUCIDE: &[(&str, &str)] = &[
    ("angle-down", "chevron-down"),
    ("arrow-right-arrow-left", "arrow-left-right"),
    ("arrow-rotate-right", "rotate-cw"),
    ("arrow-up-right-from-square", "external-link"),
    ("arrows-rotate", "refresh-cw"),
    ("bars", "menu"),
    ("bolt", "zap"),
    ("book-font", "book-type"),
    ("book-open", "book-open"),
    ("box-archive", "archive"),
    ("brain", "brain"),
    ("bullseye", "target"),
    ("caret-down", "chevron-down"),
    ("caret-right", "chevron-right"),
    ("chart-line", "chart-line"),
    ("circle-exclamation", "circle-alert"),
    ("circle-question", "circle-question-mark"),
    ("circle-xmark", "circle-x"),
    ("clock-rotate-left", "rotate-ccw-clock"),
    ("cloud-arrow-down", "cloud-download"),
    ("cloud-arrow-up", "cloud-upload"),
    ("cloud-slash", "cloud-off"),
    ("code-branch", "git-branch"),
    ("cog", "settings"),
    ("columns", "columns-2"),
    ("compass", "compass"),
    ("computer-mouse", "mouse"),
    ("css3-alt", "palette"),
    ("cube", "box"),
    ("dart-lang", "file-code"),
    ("diagram-project", "workflow"),
    ("ellipsis-vertical", "ellipsis-vertical"),
    ("envelope", "mail"),
    ("eye-slash", "eye-off"),
    ("face-smile", "face-slightly-smiling"),
    ("file-audio", "file-headphone"),
    ("file-csv", "file-spreadsheet"),
    ("file-import", "file-input"),
    ("file-lines", "file-text"),
    ("file-pdf", "file-text"),
    ("file-video", "file-play"),
    ("file-zipper", "file-archive"),
    ("flask", "flask-conical"),
    ("floppy-disk", "save"),
    ("gear", "settings"),
    ("golang", "file-code"),
    ("grip-lines", "grip-horizontal"),
    ("hand", "hand"),
    ("hourglass-half", "hourglass"),
    ("html5", "file-code"),
    ("js", "file-code"),
    ("kit", "toolbox"),
    ("laptop-code", "laptop"),
    ("layer-group", "layers"),
    ("less", "palette"),
    ("link-slash", "unlink"),
    ("list-tree", "list-tree"),
    ("location-dot", "map-pin"),
    ("magnifying-glass", "search"),
    ("markdown", "file-text"),
    ("microchip", "cpu"),
    ("mobile-screen", "smartphone"),
    ("mobile-screen-button", "smartphone"),
    ("mug-hot", "coffee"),
    ("network-wired", "network"),
    ("paper-plane", "send"),
    ("paw", "paw-print"),
    ("pen-ruler", "pencil-ruler"),
    ("pen-to-square", "square-pen"),
    ("plug-circle-exclamation", "unplug"),
    ("plug-circle-xmark", "unplug"),
    ("robot", "bot"),
    ("rotate", "refresh-cw"),
    ("rotate-left", "rotate-ccw"),
    ("rotate-right", "rotate-cw"),
    ("rust", "file-code"),
    ("sass", "palette"),
    ("shield-halved", "shield-half"),
    ("sliders", "sliders-horizontal"),
    ("sort-down", "chevron-down"),
    ("sort-up", "chevron-up"),
    ("spinner", "loader-circle"),
    ("spinner-third", "loader-circle"),
    ("table-cells-large", "layout-grid"),
    ("table-columns", "columns-2"),
    ("thumbtack", "pin"),
    ("times", "x"),
    ("trash", "trash"),
    ("triangle-exclamation", "triangle-alert"),
    ("upload", "upload"),
    ("user-group", "users"),
    ("volume", "volume-2"),
    ("volume-slash", "volume-x"),
    ("wave-logo-solid", "wave-logo"),
    ("wave-square", "activity"),
    ("wifi-slash", "wifi-off"),
    ("window-maximize", "app-window"),
    ("windows", "app-window"),
    ("xmark", "x"),
    ("xmark-large", "x"),
];

#[cfg(test)]
mod tests {
    use super::{LUCIDE, path};

    #[test]
    fn waves_names_have_an_icon() {
        for (wave, lucide) in LUCIDE {
            assert_eq!(path(wave), format!("icons/{lucide}.svg"), "{wave}");
        }
        for name in ["globe", "folder", "solid@cloud", "regular@square-terminal", "fa-heart", "rocket", "js fa-brands"]
        {
            assert_ne!(path(name), "icons/square.svg", "{name}");
        }
        assert_eq!(path("no-such-icon"), "icons/square.svg");
    }
}
