//! The button that shows and changes workspaces: a list with every named one,
//! and an editor for its name, colour and icon.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::Client;
use wave_backend::rpc::{Workspace, event};

use crate::dialogs::{icon_button, row};
use crate::icons::icon;
use crate::pane::FirstClick as _;
use crate::state::{AppState, Listener, call, listen};
use crate::theme::{self, Colors};
use crate::window::AppWindow;
use crate::windows::{WorkspaceEntry, change};

struct Entry {
    workspace: Workspace,
    has_window: bool,
}

struct Editor {
    workspace: String,
    name: Entity<InputState>,
    _events: Subscription,
}

pub struct Switcher {
    window: WeakEntity<AppWindow>,
    /// The list's own, for when the editor is gone.
    focus: FocusHandle,
    entries: Vec<Entry>,
    /// What `wavesrv` offers to choose from.
    colors: Vec<String>,
    icons: Vec<String>,
    is_open: bool,
    editor: Option<Editor>,
    _changes: Option<Listener>,
}

/// Every workspace with a name, and whether a window shows it. Asks the store,
/// so not for the interface's thread.
pub fn read(client: &Client) -> Result<Vec<(Workspace, bool)>, wave_backend::RpcError> {
    let entries: Option<Vec<WorkspaceEntry>> = client.service("workspace", "ListWorkspaces", "", json!([]))?;
    let entries = entries.unwrap_or_default().into_iter();
    // One that was deleted meanwhile is not there.
    Ok(entries
        .filter_map(|entry| Some((client.object("workspace", &entry.workspace).ok()?, !entry.window.is_empty())))
        .collect())
}

impl Switcher {
    pub fn new(window: WeakEntity<AppWindow>, cx: &mut Context<Self>) -> Self {
        let client = AppState::client(cx);
        let changes = client.as_ref().map(|client| {
            listen(cx, client, event::WORKSPACE_UPDATE, None, |this: &mut Self, _, cx| {
                // A closed list is read when it opens.
                if this.is_open {
                    this.read(cx);
                }
            })
        });
        Self {
            window,
            focus: cx.focus_handle(),
            entries: Vec::new(),
            colors: Vec::new(),
            icons: Vec::new(),
            is_open: false,
            editor: None,
            _changes: changes,
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    fn read(&self, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        let is_first = self.icons.is_empty();
        let found = call(&client, move |client| {
            let choice = |method: &str| client.service::<Vec<String>>("workspace", method, "", json!([]));
            let choices = if is_first { Some((choice("GetColors")?, choice("GetIcons")?)) } else { None };
            Ok((read(client)?, choices))
        });
        cx.spawn(async move |this, cx| {
            let (entries, choices) = found.await?;
            this.update(cx, |this, cx| {
                this.entries =
                    entries.into_iter().map(|(workspace, has_window)| Entry { workspace, has_window }).collect();
                if let Some((colors, icons)) = choices {
                    (this.colors, this.icons) = (colors, icons);
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn set_open(&mut self, is_open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_open = is_open;
        self.editor = None;
        if is_open {
            self.read(cx);
        } else {
            self.in_window(window, cx, |view, window, cx| view.refocus(window, cx));
        }
        cx.notify();
    }

    /// Later, as the window may be what calls this.
    fn in_window(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut AppWindow, &mut Window, &mut Context<AppWindow>) + 'static,
    ) {
        let view = self.window.clone();
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| act(view, window, cx));
        });
    }

    fn edit(&mut self, workspace: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.take().is_some_and(|editor| editor.workspace == workspace) {
            window.focus(&self.focus, cx);
            return cx.notify();
        }
        let Some(entry) = self.entries.iter().find(|entry| entry.workspace.oid == workspace) else { return };
        let name = entry.workspace.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name).placeholder("Name"));
        let events = cx.subscribe_in(&name, window, |this, input, event, window, cx| match event {
            InputEvent::Change => {
                let name = input.read(cx).value().to_string();
                this.describe(cx, |workspace| workspace.name = name);
            }
            InputEvent::PressEnter { .. } => this.set_open(false, window, cx),
            _ => {}
        });
        name.update(cx, |name, cx| {
            name.focus(window, cx);
            name.select_all(window, cx);
        });
        self.editor = Some(Editor { workspace: workspace.to_string(), name, _events: events });
        cx.notify();
    }

    /// Changes the workspace in the editor; one without a name would be an
    /// unsaved one, so that is not stored.
    fn describe(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Workspace)) {
        let Some(editor) = &self.editor else { return };
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.workspace.oid == editor.workspace) else { return };
        act(&mut entry.workspace);
        let Workspace { oid, name, icon, color, .. } = &entry.workspace;
        if !name.is_empty() {
            let arguments = json!([oid, name, icon, color, false]);
            AppState::backend(cx, |backend| {
                backend.run("describe a workspace", move |client| {
                    client.service::<Value>("workspace", "UpdateWorkspace", "", arguments).map(drop)
                });
            });
        }
        cx.notify();
    }

    /// Gives the window's workspace a name, which keeps it.
    fn save(&mut self, workspace: String, window: &Window, cx: &mut Context<Self>) {
        let saved = change(cx, "save a workspace", {
            let workspace = workspace.clone();
            move |client| {
                client.service::<Value>("workspace", "UpdateWorkspace", "", json!([workspace, "", "", "", true]))?;
                read(client)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(entries) = saved.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.entries =
                    entries.into_iter().map(|(workspace, has_window)| Entry { workspace, has_window }).collect();
                this.edit(&workspace, window, cx);
            });
        })
        .detach();
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let Some(view) = self.window.upgrade() else { return div().into_any_element() };
        let (current, is_unsaved) = (view.read(cx).workspace().oid.clone(), view.read(cx).is_unsaved_workspace());
        let rows: Vec<AnyElement> = self.entries.iter().map(|entry| self.render_entry(entry, &current, cx)).collect();
        let action = match is_unsaved {
            true => row("save-workspace", "floppy-disk", "Save workspace", cx)
                .test_support()
                .on_click(cx.listener(move |this, _, window, cx| this.save(current.clone(), window, cx))),
            false => row("create-workspace", "plus", "Create new workspace", cx)
                .test_support()
                .ignore_first_click()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_open(false, window, cx);
                    this.in_window(window, cx, |view, window, cx| view.create_workspace(window, cx));
                })),
        };
        let title = if is_unsaved { "Open workspace" } else { "Switch workspace" };
        div()
            .track_focus(&self.focus)
            .w(px(256.0))
            .flex()
            .flex_col()
            .text_xs()
            .child(div().px_2().pt_2().pb_1().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .id("workspaces")
                    .max_h(px(400.0))
                    .overflow_y_scroll()
                    .px_2()
                    .pb_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(rows),
            )
            .child(div().p_1().border_t_1().border_color(colors.border).child(action))
            .into_any_element()
    }

    fn render_entry(&self, entry: &Entry, current: &str, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let Workspace { oid, name, icon: symbol, .. } = &entry.workspace;
        let is_current = oid == current;
        let editor = self.editor.as_ref().filter(|editor| editor.workspace == *oid);
        let group = SharedString::from(format!("workspace-{oid}"));
        let (opened, edited) = (oid.clone(), oid.clone());
        let row = div()
            .id(SharedString::from(oid.clone()))
            .group(group.clone())
            .test_support()
            .role(Role::Button)
            .aria_label(name.clone())
            .h(px(29.0))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(4.0))
            .cursor_pointer()
            .when(is_current, |row| row.bg(colors.accent.opacity(0.1)))
            .when(!is_current, |row| row.hover(|style| style.bg(colors.hover)))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.first_focus() {
                    return;
                }
                let workspace = opened.clone();
                this.set_open(false, window, cx);
                this.in_window(window, cx, move |view, window, cx| view.switch_workspace(&workspace, window, cx));
            }))
            .child(icon(symbol).size_3p5().text_color(colors.accent))
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .child(
                div()
                    .when(editor.is_none(), |edit| edit.invisible().group_hover(group, |style| style.visible()))
                    .child(
                        icon_button(SharedString::from(format!("edit-{oid}")), "pencil", "Edit workspace").on_click(
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.edit(&edited, window, cx);
                            }),
                        ),
                    ),
            )
            .when(entry.has_window, |row| {
                row.child(icon(if is_current { "check" } else { "window" }).size_3().text_color(colors.secondary_text))
            });
        div()
            .rounded(px(4.0))
            .border_1()
            .border_color(if editor.is_some() { colors.border } else { transparent_black() })
            .child(row)
            .children(editor.map(|editor| self.render_editor(editor, &entry.workspace, cx)))
            .into_any_element()
    }

    fn render_editor(
        &self,
        editor: &Editor,
        workspace: &Workspace,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let swatches = self.colors.iter().enumerate().map(|(index, color)| {
            let chosen = color.clone();
            div()
                .id(("color", index))
                .test_support()
                .role(Role::Button)
                .aria_label(color.clone())
                .size(px(21.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(if *color == workspace.color { colors.text } else { transparent_black() })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let color = chosen.clone();
                    this.describe(cx, |workspace| workspace.color = color);
                }))
                .child(div().size(px(15.0)).rounded_full().bg(theme::parse(color).unwrap_or(colors.grey_text)))
        });
        let symbols = self.icons.iter().enumerate().map(|(index, name)| {
            let chosen = name.clone();
            let color = if *name == workspace.icon { colors.text } else { colors.grey_text };
            div()
                .id(("icon", index))
                .test_support()
                .role(Role::Button)
                .aria_label(name.clone())
                .size(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_color(color)
                .when(*name == workspace.icon, |symbol| symbol.bg(colors.hover))
                .hover(|style| style.text_color(colors.text))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let name = chosen.clone();
                    this.describe(cx, |workspace| workspace.icon = name);
                }))
                .child(icon(name).size(px(15.0)))
        });
        let deleted = workspace.oid.clone();
        let choices = || div().flex().flex_wrap().justify_center().gap_2();
        div()
            .p_2()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                Input::new(&editor.name)
                    .small()
                    .aria_label("Workspace name")
                    .when(workspace.name.is_empty(), |input| input.border_color(cx.theme().danger)),
            )
            .child(choices().children(swatches))
            .child(div().h(px(1.0)).bg(colors.border))
            .child(choices().children(symbols))
            .child(
                div().flex().justify_center().child(
                    Button::new("delete-workspace")
                        .ghost()
                        .xsmall()
                        .label("Delete workspace")
                        .text_color(colors.error)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let workspace = deleted.clone();
                            this.set_open(false, window, cx);
                            this.in_window(window, cx, move |view, window, cx| {
                                view.delete_workspace(&workspace, window, cx);
                            });
                        })),
                ),
            )
    }
}

impl Render for Switcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        // The window draws this, so it can be read only later; the store's
        // copy is as good for the icon.
        let symbol = self.window.upgrade().map(|view| {
            let view = view.read(cx);
            if view.is_unsaved_workspace() { "wave-workspace".to_string() } else { view.workspace().icon.clone() }
        });
        let (this, content) = (cx.weak_entity(), cx.weak_entity());
        Popover::new("workspace-switcher")
            .open(self.is_open)
            .track_focus(&self.focus)
            .on_open_change(move |is_open, window, cx| {
                let _ = this.update(cx, |this, cx| this.set_open(*is_open, window, cx));
            })
            .p_0()
            .trigger(
                Button::new("workspaces-button")
                    .ghost()
                    .xsmall()
                    .icon(icon(symbol.as_deref().unwrap_or("wave-workspace")).text_color(colors.accent))
                    .bg(colors.hover)
                    .tooltip("Workspace Switcher")
                    .accessibility_label("Workspace Switcher"),
            )
            .content(move |_, _, cx| {
                let list = content.update(cx, |this, cx| this.render_list(cx));
                list.unwrap_or_else(|_| div().into_any_element())
            })
    }
}
