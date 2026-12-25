//! The kinds of panes. A block says which one it is in `view` of its metadata.

mod debug;
mod git;
mod message;
pub mod preview;
mod processes;
mod shared;
mod sysinfo;
mod term;
mod web;

use gpui_kit::*;

pub use self::config::{SaveConfig, config_error_button};
use crate::flight;
use crate::pane::{Pane, PaneContext};

macro_rules! planned {
    ($($module:ident),*) => { $(mod $module;)* };
}
planned!(ai, aidiff, config, excalidraw, help, launcher, themes, tsunami, vdom);

/// Their own shortcuts.
pub fn init(cx: &mut App) {
    web::init(cx);
}

const KINDS: [&str; 19] = [
    "term",
    "web",
    "preview",
    "git",
    "sysinfo",
    "cpuplot",
    "processviewer",
    "launcher",
    "waveai",
    "aifilediff",
    "help",
    "tips",
    "waveconfig",
    "themeeditor",
    "excalidraw",
    "tsunami",
    "vdom",
    "debug",
    "",
];

/// The kind as this app knows it: a block can say anything, and a report must
/// not repeat it.
pub fn known(kind: &str) -> &'static str {
    KINDS.into_iter().find(|known| *known == kind).unwrap_or("unknown")
}

/// The view for a block.
pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> Box<dyn Pane> {
    let kind = context.meta.read(cx).text("view").to_string();
    flight::note(&format!("a pane opens: {}", known(&kind)));
    let opened = match kind.as_str() {
        "term" => term::open(context, window, cx),
        "web" => web::open(context, window, cx),
        "preview" => preview::open(context, window, cx),
        "git" => git::open(context, window, cx),
        "sysinfo" | "cpuplot" => sysinfo::open(context, window, cx),
        "processviewer" => processes::open(context, window, cx),
        "launcher" => launcher::open(context, window, cx),
        "waveai" => ai::open(context, window, cx),
        "aifilediff" => aidiff::open(context, window, cx),
        "help" | "tips" => help::open(context, window, cx),
        "waveconfig" => config::open(context, window, cx),
        "themeeditor" => themes::open(context, window, cx),
        "excalidraw" => excalidraw::open(context, window, cx),
        "tsunami" => tsunami::open(context, window, cx),
        "vdom" => vdom::open(context, window, cx),
        "debug" => debug::open(context, window, cx),
        _ => Ok(message::open(format!("There is no view called “{kind}”."), cx)),
    };
    opened.unwrap_or_else(|error| message::open(format!("{error:#}"), cx))
}
