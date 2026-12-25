//! Blocks inside the terminal's own: the interface that a program (`wsh`, a
//! Wave app) shows in place of the terminal, or as a toolbar above it.

use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::ORef;
use wave_backend::rpc::{Block, CommandDeleteBlockData, event};

use super::TerminalView;
use crate::backend::BlockName;
use crate::pane::{BlockMeta, Pane, PaneContext, PaneEvent};
use crate::state::{Listener, ObjectUpdate, call, listen};

/// The metadata that name them.
const APP: &str = "term:vdomblockid";
const TOOLBAR: &str = "term:vdomtoolbarblockid";

pub struct SubBlock {
    id: String,
    meta: Entity<BlockMeta>,
    pub pane: Box<dyn Pane>,
    /// What it was told last, see [`Pane::set_visible`] and [`Pane::show_native`].
    is_visible: bool,
    is_clear: bool,
    _events: Subscription,
    _closed: Listener,
}

impl TerminalView {
    fn sub_block(&mut self, key: &str) -> &mut Option<SubBlock> {
        if key == APP { &mut self.app } else { &mut self.toolbar }
    }

    /// Opens those that the metadata name, and drops the others.
    pub fn follow_sub_blocks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for key in [APP, TOOLBAR] {
            let wanted = self.text(cx, key);
            let known = self.sub_block(key);
            if known.as_ref().map_or("", |sub| &sub.id) == wanted {
                continue;
            }
            *known = None;
            if wanted.is_empty() {
                continue;
            }
            let block = call(&self.context.client, move |client| client.object::<Block>("block", &wanted));
            cx.spawn_in(window, async move |this, cx| match block.await {
                Ok(block) => {
                    let _ = this.update_in(cx, |this, window, cx| this.open_sub_block(key, &block, window, cx));
                }
                // Left over from a program that is gone.
                Err(error) => {
                    tracing::debug!(%error, "a block in a terminal is gone");
                    let _ = this.update(cx, |this, cx| this.forget_sub_block(key, cx));
                }
            })
            .detach();
        }
    }

    fn open_sub_block(&mut self, key: &'static str, block: &Block, window: &mut Window, cx: &mut Context<Self>) {
        if self.text(cx, key) != block.oid {
            return;
        }
        let name = BlockName::known(&block.oid);
        let meta = cx.new(|_| BlockMeta::new(name.clone(), block.meta.clone()));
        let context = PaneContext { block: name, meta: meta.clone(), ..self.context.clone() };
        let pane = crate::views::open(context, window, cx);
        let this = cx.weak_entity();
        let id = block.oid.clone();
        let handle = Box::new(move |event: &PaneEvent, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| match event {
                PaneEvent::Close => this.delete_sub_block(id.clone(), cx),
                PaneEvent::Open(meta, placement) => cx.emit(PaneEvent::Open(meta.clone(), *placement)),
                PaneEvent::Focused => cx.emit(PaneEvent::Focused),
                PaneEvent::AddContext(text) => cx.emit(PaneEvent::AddContext(text.clone())),
                PaneEvent::Changed => cx.emit(PaneEvent::Changed),
                PaneEvent::Replace(_) | PaneEvent::Typed(_) | PaneEvent::Uploading(_) | PaneEvent::Magnify => {}
            });
        });
        let events = pane.subscribe(window, cx, handle);
        let scope = ORef::new("block", &block.oid).to_string();
        let closed = listen(cx, &self.context.client, event::BLOCKCLOSE, Some(&scope), move |this, _, cx| {
            this.forget_sub_block(key, cx);
        });
        let had_keyboard = self.has_keyboard(window, cx);
        *self.sub_block(key) = Some(SubBlock {
            id: block.oid.clone(),
            meta,
            pane,
            is_visible: true,
            is_clear: true,
            _events: events,
            _closed: closed,
        });
        self.pass_keyboard(had_keyboard, window, cx);
        cx.notify();
    }

    /// Whether what is shown, the terminal or the other interface, has it.
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        match self.app.as_ref().filter(|_| self.shows_app) {
            Some(app) => app.pane.focus_handle(cx).contains_focused(window, cx),
            None => self.focus.is_focused(window),
        }
    }

    /// To what is shown now, if what was shown before had it.
    pub fn pass_keyboard(&mut self, had_it: bool, window: &mut Window, cx: &mut Context<Self>) {
        let shows_app = self.app_shown(cx).is_some();
        if shows_app != std::mem::replace(&mut self.shows_app, shows_app) && had_it {
            window.focus(&self.focus_handle(cx), cx);
        }
        self.show_sub_blocks(window, cx);
    }

    /// Tells the blocks whether they are seen: the app is not while the
    /// terminal is there instead.
    pub fn show_sub_blocks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (is_visible, is_clear, shows_app) = (self.is_visible, self.is_clear, self.app_shown(cx).is_some());
        for (sub, is_there) in [(&mut self.app, shows_app), (&mut self.toolbar, true)] {
            let Some(sub) = sub else { continue };
            if std::mem::replace(&mut sub.is_visible, is_visible && is_there) != sub.is_visible {
                sub.pane.set_visible(sub.is_visible, window, cx);
            }
            if std::mem::replace(&mut sub.is_clear, is_clear && is_there) != sub.is_clear {
                sub.pane.show_native(sub.is_clear, window, cx);
            }
        }
    }

    fn forget_sub_block(&mut self, key: &str, cx: &mut Context<Self>) {
        self.set_meta(json!({ "term:mode": null, key: null }), cx);
    }

    pub fn delete_sub_block(&self, block_id: String, cx: &App) {
        self.ask(cx, move |client| client.rpc().delete_sub_block(&CommandDeleteBlockData { block_id }));
    }

    pub fn close_toolbar(&self, cx: &App) {
        self.delete_sub_block(self.text(cx, TOOLBAR), cx);
    }

    pub fn has_toolbar(&self, cx: &App) -> bool {
        !self.text(cx, TOOLBAR).is_empty()
    }

    pub fn has_app(&self, cx: &App) -> bool {
        !self.text(cx, APP).is_empty()
    }

    /// Between the terminal and the program's own interface, if it has one.
    pub fn toggle_app(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.is_app(cx) && !self.has_app(cx) {
            return false;
        }
        let mode = if self.is_app(cx) { Value::Null } else { "vdom".into() };
        self.set_meta(json!({ "term:mode": mode }), cx);
        true
    }

    /// The store has other metadata for one of them.
    pub fn on_object(&mut self, update: &ObjectUpdate, cx: &mut Context<Self>) {
        for sub in [&self.app, &self.toolbar].into_iter().flatten().filter(|sub| sub.id == *update.oid) {
            if let Value::Object(meta) = &update.value["meta"] {
                sub.meta.update(cx, |block, cx| block.replace(meta.clone(), cx));
            }
        }
    }

    /// The metadata for a new one, and the one that it replaces.
    pub fn use_sub_block(&mut self, id: &str, is_toolbar: bool, cx: &mut Context<Self>) -> Option<String> {
        let key = if is_toolbar { TOOLBAR } else { APP };
        let old = self.text(cx, key);
        let changes = if is_toolbar { json!({ key: id }) } else { json!({ "term:mode": "vdom", key: id }) };
        self.set_meta(changes, cx);
        Some(old).filter(|old| !old.is_empty())
    }
}

/// A length as CSS has it, of those that make sense for a toolbar.
pub fn length(text: &str, em: Pixels) -> Pixels {
    let text = text.trim();
    let digits = text.trim_end_matches(|sign: char| sign.is_ascii_alphabetic());
    let Ok(number) = digits.trim().parse::<f32>() else { return em * 1.5 };
    match &text[digits.len()..] {
        "em" | "rem" => em * number,
        "pt" => px(number * 4.0 / 3.0),
        _ => px(number),
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::length;

    #[test]
    fn a_toolbar_has_the_height_it_asks_for() {
        for (text, height) in [("1.5em", 21.0), ("30px", 30.0), (" 2 rem", 28.0), ("40", 40.0), ("auto", 21.0)] {
            assert_eq!(length(text, px(14.0)), px(height), "{text}");
        }
    }
}
