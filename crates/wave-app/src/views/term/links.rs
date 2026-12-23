//! Addresses in the terminal: shown under the pointer, opened with a click and
//! Command, or Control.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;
use url::Url;
use wave_term::Hyperlink;

use super::{TerminalView, block};
use crate::pane::{PaneEvent, Placement};
use crate::theme::Colors;

/// A pointer that only passes by shows nothing.
const BEFORE_TOOLTIP: Duration = Duration::from_millis(600);
const TOOLTIP: Duration = Duration::from_millis(2200);
const KEY: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };

/// The link under the pointer.
pub struct Hover {
    link: Hyperlink,
    /// Where to say what a click does, while it is said.
    tooltip: Option<Point<Pixels>>,
    _timer: Task<()>,
}

impl Hover {
    pub fn spans(&self) -> Vec<(usize, Range<usize>)> {
        self.link.spans.iter().map(|span| (span.row, span.start..span.end)).collect()
    }

    pub fn address(&self) -> &str {
        &self.link.address
    }

    pub fn tooltip(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let position = self.tooltip? - point(px(20.0), px(12.0));
        let colors = Colors::get(cx);
        let text = div()
            .id("link-tooltip")
            .role(Role::Tooltip)
            .aria_label(format!("{KEY}-click to open link"))
            .test_support()
            .max_w(rems(28.0))
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .text_xs()
            .text_color(colors.secondary_text)
            .child(format!("{KEY}-click to open link"))
            // Only a program can call a link something else.
            .when(self.link.is_hidden, |text| text.child(div().child(self.link.address.clone())));
        Some(deferred(anchored().position(position).anchor(Anchor::BottomLeft).snap_to_window().child(text)))
    }
}

impl TerminalView {
    pub fn follow_link(&mut self, position: Point<Pixels>, is_over: bool, cx: &mut Context<Self>) {
        let link = is_over.then(|| self.grid.cell_under(position)).and_then(|(row, column)| {
            // Asked once per link, not for every step of the pointer.
            let known = self.hover.as_ref().map(|hover| &hover.link);
            let is_there = |link: &&Hyperlink| {
                link.spans.iter().any(|span| span.row == row && (span.start..span.end).contains(&column))
            };
            known.filter(is_there).cloned().or_else(|| self.terminal.link_at(row, column))
        });
        if link.as_ref() == self.hover.as_ref().map(|hover| &hover.link) {
            return;
        }
        self.hover = link.map(|link| {
            let timer = cx.spawn(async move |this, cx| {
                let tooltips = [(BEFORE_TOOLTIP, Some(position)), (TOOLTIP, None)];
                for (after, tooltip) in tooltips {
                    cx.background_executor().timer(after).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(hover) = &mut this.hover {
                            hover.tooltip = tooltip;
                            cx.notify();
                        }
                    });
                }
            });
            Hover { link, tooltip: None, _timer: timer }
        });
        cx.notify();
    }

    /// The text may have moved under the pointer.
    pub fn check_link(&mut self) {
        let Some(span) = self.hover.as_ref().and_then(|hover| hover.link.spans.first()) else { return };
        let link = self.terminal.link_at(span.row, span.start);
        self.hover.take_if(|hover| link.as_ref() != Some(&hover.link));
    }

    pub fn open_link(&mut self, address: &str, cx: &mut Context<Self>) {
        // A program wrote it, so it may be anything.
        let Ok(url) = Url::parse(address) else { return };
        if self.settings.opens_links_inside && matches!(url.scheme(), "http" | "https") {
            cx.emit(open_inside(&url));
        } else {
            cx.open_url(address);
        }
    }
}

/// In a web pane beside the terminal.
pub fn open_inside(url: &Url) -> PaneEvent {
    PaneEvent::Open(block("web", json!({ "url": url.as_str() })), Placement::Auto)
}
