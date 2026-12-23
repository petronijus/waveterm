//! The cloud button: settings and layouts saved to a file or a repository that
//! other computers have too, and loaded from there.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::CommandLayoutData;
use wave_backend::{Client, RpcError};

use crate::dialogs::{icon_button, row};
use crate::icons::icon;
use crate::pane::Placement;
use crate::state::{AppState, call};
use crate::theme::Colors;
use crate::window::AppWindow;

pub struct SyncMenu {
    window: WeakEntity<AppWindow>,
    /// The menu's own, for when its text field is gone.
    focus: FocusHandle,
    layouts: Vec<String>,
    is_open: bool,
    is_busy: bool,
    /// The last thing done, and whether it failed.
    status: Option<(SharedString, bool)>,
    /// Of a layout about to be saved.
    name: Option<(Entity<InputState>, Subscription)>,
}

impl SyncMenu {
    pub fn new(window: WeakEntity<AppWindow>, cx: &mut Context<Self>) -> Self {
        Self {
            window,
            focus: cx.focus_handle(),
            layouts: Vec::new(),
            is_open: false,
            is_busy: false,
            status: None,
            name: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    fn set_open(&mut self, is_open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = is_open;
        self.name = None;
        if is_open {
            self.status = None;
            self.run(|_| Ok(()), "", window, cx);
        } else {
            let view = self.window.clone();
            window.defer(cx, move |window, cx| {
                let _ = view.update(cx, |view, cx| view.refocus(window, cx));
            });
        }
        cx.notify();
    }

    /// One at a time; then reads the list of layouts again.
    fn run(
        &mut self,
        act: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static,
        done: impl Into<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = AppState::client(cx).filter(|_| !self.is_busy) else { return };
        (self.is_busy, self.status) = (true, None);
        let done = done.into();
        let answer = call(&client, move |client| {
            let result = act(client);
            Ok((result, client.rpc().list_layouts()))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, layouts) = answer.await?;
            this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match result.and(layouts) {
                    Ok(layouts) => {
                        this.layouts = layouts;
                        this.drop_name(window, cx);
                        this.status = (!done.is_empty()).then_some((done, false));
                    }
                    Err(error) => this.status = Some((error.to_string().into(), true)),
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn layout(&self, name: &str, cx: &App) -> CommandLayoutData {
        let tab = self.window.upgrade().map(|view| view.read(cx).active_tab().to_string());
        CommandLayoutData { tab_id: tab.unwrap_or_default(), name: name.to_string() }
    }

    fn drop_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name.take().is_some() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn save_layout(&mut self, name: &str, how: &str, window: &Window, cx: &mut Context<Self>) {
        let data = self.layout(name, cx);
        self.run(move |client| client.rpc().save_layout(&data), format!("Layout \"{name}\" {how}"), window, cx);
    }

    fn ask_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Layout name…"));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            let name = input.read(cx).value().trim().to_string();
            if matches!(event, InputEvent::PressEnter { .. }) && !name.is_empty() {
                this.save_layout(&name, "saved", window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.name = Some((input, events));
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_open(false, window, cx);
        let view = self.window.clone();
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| {
                let meta = [("view".to_string(), "waveconfig".into())].into_iter().collect();
                view.open_block(meta, Placement::Ephemeral, window, cx);
            });
        });
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let title = |text: &'static str| {
            div().px_2().pt_2().pb_1().font_weight(FontWeight::SEMIBOLD).text_color(colors.secondary_text).child(text)
        };
        let layouts = self.layouts.iter().map(|name| {
            let (loaded, saved, deleted) = (name.clone(), name.clone(), name.clone());
            row(SharedString::from(format!("layout-{name}")), "table-cells-large", name.clone(), cx)
                .test_support()
                .on_click(cx.listener(move |this, _, window, cx| {
                    let data = this.layout(&loaded, cx);
                    this.run(move |client| client.rpc().load_layout(&data), "", window, cx);
                }))
                .child(
                    icon_button(
                        SharedString::from(format!("save-{name}")),
                        "floppy-disk",
                        "Re-save this layout (overwrite with the current layout)",
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.save_layout(&saved, "re-saved", window, cx);
                    })),
                )
                .child(icon_button(SharedString::from(format!("delete-{name}")), "trash", "Delete layout").on_click(
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let name = deleted.clone();
                        this.run(move |client| client.rpc().delete_layout(&name), "", window, cx);
                    }),
                ))
        });
        let naming = match &self.name {
            Some((input, _)) => div()
                .p_1()
                .on_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.drop_name(window, cx);
                }))
                .child(Input::new(input).small().aria_label("Layout name"))
                .into_any_element(),
            None => row("save-layout", "plus", "Save layout…", cx)
                .test_support()
                .on_click(cx.listener(|this, _, window, cx| this.ask_name(window, cx)))
                .into_any_element(),
        };
        let has_none = self.layouts.is_empty() && self.name.is_none();
        div()
            .track_focus(&self.focus)
            .w(px(240.0))
            .p_1()
            .flex()
            .flex_col()
            .text_xs()
            .child(title("Settings"))
            .child(row("save-settings", "cloud-arrow-up", "Save settings", cx).test_support().on_click(cx.listener(
                |this, _, window, cx| {
                    this.run(|client| client.rpc().save_settings(), "Settings saved", window, cx);
                },
            )))
            .child(row("load-settings", "cloud-arrow-down", "Load settings", cx).test_support().on_click(cx.listener(
                |this, _, window, cx| {
                    this.run(|client| client.rpc().load_settings(), "Settings loaded", window, cx);
                },
            )))
            .child(
                row("sync-settings", "gear", "Sync settings…", cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .child(title("Layouts"))
            .child(div().id("layouts").max_h(px(300.0)).overflow_y_scroll().flex().flex_col().children(layouts))
            .when(has_none, |menu| {
                menu.child(div().px_2().py_1().text_color(colors.grey_text).child("No saved layouts"))
            })
            .child(naming)
            .children(self.status.clone().map(|(text, is_error)| {
                let color = if is_error { colors.error } else { colors.success };
                div().px_2().py_1().mt_1().border_t_1().border_color(colors.border).text_color(color).child(text)
            }))
            .into_any_element()
    }
}

impl Render for SyncMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, content) = (cx.weak_entity(), cx.weak_entity());
        let label = "Sync settings & layouts";
        let button = Button::new("sync-button").ghost().xsmall().tooltip(label).accessibility_label(label);
        Popover::new("sync-menu")
            .anchor(if crate::tabbar::is_left(cx) { Anchor::TopLeft } else { Anchor::TopRight })
            .open(self.is_open)
            .track_focus(&self.focus)
            .on_open_change(move |is_open, window, cx| {
                let _ = this.update(cx, |this, cx| this.set_open(*is_open, window, cx));
            })
            .p_0()
            .trigger(match self.is_busy {
                true => button.child(Spinner::new().xsmall()),
                false => button.icon(icon("cloud")),
            })
            .content(move |_, _, cx| {
                let menu = content.update(cx, |this, cx| this.render_menu(cx));
                menu.unwrap_or_else(|_| div().into_any_element())
            })
    }
}
