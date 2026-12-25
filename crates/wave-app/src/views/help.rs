//! The help: Wave's documentation in a browser, or the quick tips.

mod tips;

use gpui_kit::*;

use super::web::{Browser, Flavor};
use crate::pane::{Pane, PaneContext};

const DOCUMENTATION: &str = "https://docs.waveterm.dev/?ref=app";

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    if context.meta.read(cx).text("view") == "tips" {
        return Ok(Box::new(cx.new(|cx| tips::Tips::new(&context, cx))));
    }
    Ok(Box::new(Browser::open(context, Flavor::Help(DOCUMENTATION), window, cx)?))
}
