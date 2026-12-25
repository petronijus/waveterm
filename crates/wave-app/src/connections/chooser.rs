//! The dialog under a pane's header that chooses its connection.

use std::time::Duration;

use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::{ActiveTheme as _, IndexPath};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;

use super::pane::PaneConnection;
use super::suggestions::{Choice, Entry, Offer, Section, move_to};
use super::{ConnectionEvent, ask, connect, entity};
use crate::icons::icon;
use crate::state::{AppState, call};
use crate::theme::Colors;

const LIST_LIMIT: Duration = Duration::from_secs(2);
const DISCONNECT_LIMIT: Duration = Duration::from_secs(60);
const WIDTH: Pixels = px(300.0);
const GAP: Pixels = px(6.0);
const TEXT: Pixels = px(12.0);

/// While it is open.
pub struct Chooser {
    list: Entity<ListState<Choices>>,
    /// Of the whole dialog: a press on a row takes the keyboard from the input
    /// to the list, and that must not close it before the button is up.
    focus: FocusHandle,
    /// Who had the keyboard.
    before: Option<FocusHandle>,
    _events: Vec<Subscription>,
}

pub struct Choices {
    pane: WeakEntity<PaneConnection>,
    current: String,
    needs_wsh: bool,
    typed: String,
    remote: Vec<String>,
    wsl: Vec<String>,
    sections: Vec<Section>,
    selected: Option<IndexPath>,
}

impl PaneConnection {
    /// Opens the dialog, or closes it.
    pub fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chooser.is_some() {
            return self.close_chooser(window, cx);
        }
        let mut choices = Choices {
            pane: cx.weak_entity(),
            current: self.name().into(),
            // A terminal is the one view that can do without.
            needs_wsh: !self.is_terminal(cx),
            typed: String::new(),
            remote: Vec::new(),
            wsl: Vec::new(),
            sections: Vec::new(),
            selected: Some(IndexPath::default()),
        };
        choices.refresh(cx);
        let list = cx.new(|cx| {
            let mut list = ListState::new(choices, window, cx).searchable(true);
            list.set_selected_index(Some(IndexPath::default()), window, cx);
            list
        });
        self.load_names(&list, cx);
        let before = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&list.focus_handle(cx), cx);
        let events = vec![
            cx.on_focus_out(&focus, window, |this, _, _, cx| {
                // Somebody else has the keyboard now, and keeps it.
                this.chooser = None;
                cx.notify();
            }),
            cx.observe(&entity(cx), {
                let list = list.clone();
                move |_, _, cx| {
                    list.update(cx, |list, cx| {
                        list.delegate_mut().refresh(cx);
                        cx.notify();
                    });
                }
            }),
        ];
        self.chooser = Some(Chooser { list, focus, before, _events: events });
        cx.notify();
    }

    fn load_names(&self, list: &Entity<ListState<Choices>>, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        let names = call(&client, |client| {
            let rpc = client.rpc().timeout(LIST_LIMIT);
            let remote = rpc.conn_list().inspect_err(|error| tracing::warn!(%error, "no list of connections"));
            // Fails where there is no WSL.
            Ok((remote.unwrap_or_default(), rpc.wsl_list().unwrap_or_default()))
        });
        let list = list.downgrade();
        cx.spawn(async move |_, cx| {
            let Ok((remote, wsl)) = names.await else { return };
            let _ = list.update(cx, |list, cx| {
                let choices = list.delegate_mut();
                (choices.remote, choices.wsl) = (remote, wsl);
                choices.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn close_chooser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chooser) = self.chooser.take() else { return };
        if let Some(before) = chooser.before {
            window.focus(&before, cx);
        }
        cx.notify();
    }

    fn pick(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        self.close_chooser(window, cx);
        let name = self.name().to_string();
        match choice {
            Choice::Connection(to) if to == name => {}
            Choice::Connection(to) => self.meta.update(cx, |meta, cx| {
                let changes = move_to(&to, meta.text("file"));
                meta.set(changes, cx);
            }),
            Choice::Project(changes, _) => self.meta.update(cx, |meta, cx| meta.set(changes, cx)),
            Choice::Reconnect => connect(name, self.meta.read(cx).block().clone(), false, cx),
            Choice::Disconnect => {
                ask("disconnect", cx, move |client| client.rpc().timeout(DISCONNECT_LIMIT).conn_disconnect(&name));
            }
            Choice::Edit => {
                let block = json!({ "view": "waveconfig", "file": "connections.json" });
                let block = block.as_object().expect("one above").clone();
                let from = self.meta.clone();
                entity(cx).update(cx, |_, cx| cx.emit(ConnectionEvent::Open(from, block)));
            }
        }
    }

    pub(super) fn render_chooser(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Chooser { list, focus, .. } = self.chooser.as_ref()?;
        let colors = Colors::get(cx);
        let close = cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_chooser(window, cx));
        let backdrop = div().absolute().inset_0().occlude().on_mouse_down(MouseButton::Left, close);
        let room = self.size.width - 2.0 * GAP;
        let popup = div()
            .id("choose-connection")
            .track_focus(focus)
            .test_support()
            .role(Role::Dialog)
            .aria_label("Choose a connection")
            .absolute()
            .top_0()
            .left(GAP)
            .w(WIDTH.min(room))
            .occlude()
            .p(px(6.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .text_size(TEXT)
            .child(List::new(list).max_h(self.size.height * 0.8).search_placeholder("Connect to (username@host)..."));
        Some(div().absolute().inset_0().child(backdrop).child(popup).into_any_element())
    }
}

impl Choices {
    fn refresh(&mut self, cx: &App) {
        let connections = entity(cx).read(cx);
        self.sections = Offer {
            current: &self.current,
            local_name: &connections.local_name(cx),
            has_git_bash: connections.has_git_bash,
            wsl: &self.wsl,
            remote: &self.remote,
            statuses: &connections.statuses,
            config: &AppState::config(cx),
            needs_wsh: self.needs_wsh,
        }
        .sections(&self.typed);
    }

    fn entry(&self, at: IndexPath) -> Option<&Entry> {
        self.sections.get(at.section)?.entries.get(at.row)
    }
}

impl ListDelegate for Choices {
    type Item = ListItem;

    fn perform_search(&mut self, typed: &str, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        self.typed = typed.into();
        self.refresh(cx);
        Task::ready(())
    }

    fn sections_count(&self, _: &App) -> usize {
        self.sections.len()
    }

    fn items_count(&self, section: usize, _: &App) -> usize {
        self.sections.get(section).map_or(0, |section| section.entries.len())
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let title = self.sections.get(section)?.title.unwrap_or_default();
        Some(div().h_5().pl_1().pt_1().text_size(px(10.0)).text_color(Colors::get(cx).secondary_text).child(title))
    }

    fn render_item(&mut self, at: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<Self::Item> {
        let entry = self.entry(at)?;
        let is_selected = self.selected == Some(at);
        let colors = Colors::get(cx);
        let color = entry.color.map(|color| Hsla::from(rgb(color)));
        let color = color.unwrap_or(if is_selected { colors.text } else { colors.grey_text });
        Some(
            ListItem::new(("connection", at.section * 1000 + at.row))
                .selected(is_selected)
                .px_2()
                .py_1()
                .rounded(cx.theme().radius)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .text_size(TEXT)
                        .when(entry.is_current, |row| row.font_weight(FontWeight::BOLD))
                        .child(icon(&entry.icon).size_3p5().flex_none().text_color(color))
                        .child(div().flex_1().min_w_0().truncate().child(entry.label.clone()))
                        .when(entry.is_current, |row| {
                            let color = if is_selected { colors.text } else { colors.accent };
                            row.child(icon("check").size_3p5().flex_none().text_color(color))
                        }),
                ),
        )
    }

    fn item_accessibility_label(&self, at: IndexPath, _: &App) -> Option<SharedString> {
        Some(self.entry(at)?.label.clone().into())
    }

    fn set_selected_index(&mut self, at: Option<IndexPath>, _: &mut Window, cx: &mut Context<ListState<Self>>) {
        self.selected = at;
        cx.notify();
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let Some(choice) = self.selected.and_then(|at| self.entry(at)).map(|entry| entry.choice.clone()) else {
            return;
        };
        let pane = self.pane.clone();
        // It closes the list, which is still busy.
        window.defer(cx, move |window, cx| {
            let _ = pane.update(cx, |pane, cx| pane.pick(choice, window, cx));
        });
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        let pane = self.pane.clone();
        window.defer(cx, move |window, cx| {
            let _ = pane.update(cx, |pane, cx| pane.close_chooser(window, cx));
        });
    }
}
