//! Wave's configuration: a list of its files, and for each one its text,
//! controls, or both side by side.

mod errors;
mod files;
mod general;
pub(super) mod json;
mod parts;
mod projects;
mod secrets;
mod text;

use futures::channel::oneshot;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::ResizableState;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{FileData, FileInfo};
use wave_backend::{Client, Meta, RpcError};

pub use self::errors::config_error_button;
pub use self::files::schema;
use self::files::{ConfigFile, FILES, PRESETS, PROJECTS, ShownAs, named};
use self::general::GeneralView;
pub use self::parts::{icon_button, keep_width};
use self::parts::{problem_bar, split};
use self::projects::{OpenProject, ProjectsView};
use self::secrets::SecretsView;
use self::text::TextFile;
use super::themes::ThemesView;
use crate::backend;
use crate::icons::icon;
use crate::pane::{BlockMeta, FirstClick as _, Pane, PaneContext, PaneEvent, PaneView, Placement};
use crate::state::{AppEvent, AppState, call};
use crate::theme::{Colors, text_on};

gpui_kit::actions!([SaveConfig]);

const SIDEBAR: Pixels = px(192.0);
/// Below this the list of files is behind a button.
const WIDE: Pixels = px(600.0);
/// Below this the header has only what it needs.
const NARROW: Pixels = px(450.0);

/// Changes the configuration, after what was asked before.
fn change(
    cx: &App,
    act: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static,
) -> impl Future<Output = Result<(), String>> + 'static {
    let (sender, done) = oneshot::channel();
    let sent = AppState::backend(cx, |backend| {
        backend.run("change the configuration", move |client| {
            let result = act(client);
            let _ = sender.send(result.clone());
            result
        });
    });
    async move {
        match (sent, done.await) {
            (Some(()), Ok(result)) => result.map_err(|error| error.to_string()),
            _ => Err("wavesrv does not run".into()),
        }
    }
}

/// [`change`] for a control that shows the settings and not the outcome.
pub fn submit(window: &mut Window, cx: &mut App, act: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static) {
    let done = change(cx, act);
    window
        .spawn(cx, async move |cx| {
            if let Err(error) = done.await {
                let note = Notification::error(error).title("The settings were not changed");
                let _ = cx.update(|window, cx| window.push_notification(note, cx));
            }
        })
        .detach();
}

/// Asks for a folder with the dialog of the system.
fn pick_folder(cx: &App) -> impl Future<Output = Option<String>> + 'static {
    let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: None };
    let asked = cx.prompt_for_paths(options);
    async move {
        let picked = asked.await.ok()?.inspect_err(|error| tracing::warn!(%error, "no dialog for a folder")).ok()??;
        Some(picked.first()?.to_string_lossy().into_owned())
    }
}

/// Runs `act` after the current update, or once somebody agreed to lose what
/// they typed.
pub fn unless_unsaved(
    is_unsaved: bool,
    window: &mut Window,
    cx: &mut App,
    act: impl Fn(&mut Window, &mut App) + 'static,
) {
    if !is_unsaved {
        return window.defer(cx, act);
    }
    let act = std::rc::Rc::new(act);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let act = act.clone();
        alert
            .confirm()
            .title("Discard changes?")
            .description("You have unsaved changes. Discard and continue?")
            .ok_text("Discard")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                act(window, cx);
                true
            })
    });
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| ConfigView::new(context, window, cx))))
}

enum Content {
    Text(Entity<TextFile>),
    General { controls: Entity<GeneralView>, text: Entity<TextFile> },
    Connections { controls: Entity<ProjectsView>, projects: Entity<TextFile>, connections: Entity<TextFile> },
    Themes { controls: Entity<ThemesView>, text: Entity<TextFile>, is_text: bool },
    Secrets(Entity<SecretsView>),
}

struct ConfigView {
    client: Client,
    meta: Entity<BlockMeta>,
    file: &'static ConfigFile,
    content: Content,
    split: Entity<ResizableState>,
    has_presets: bool,
    /// As it was last drawn.
    width: Pixels,
    is_list_open: bool,
    focus: FocusHandle,
    _content: Vec<Subscription>,
    _events: [Subscription; 2],
}

impl EventEmitter<PaneEvent> for ConfigView {}

impl ConfigView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let PaneContext { client, meta, .. } = context;
        let file = named(meta.read(cx).text("file"));
        let events = [
            cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    cx.notify();
                }
            }),
            // `wsh setmeta` may name another file.
            cx.observe_in(&meta, window, |this, meta, window, cx| {
                let file = named(meta.read(cx).text("file"));
                if file.path != this.file.path && !this.is_unsaved(cx) {
                    this.show(file, window, cx);
                }
            }),
        ];
        let (content, content_events) = Self::content(file, &client, window, cx);
        let mut this = Self {
            client,
            meta,
            file,
            content,
            split: cx.new(|_| ResizableState::default()),
            has_presets: file.path == PRESETS,
            width: px(0.0),
            is_list_open: false,
            focus: cx.focus_handle(),
            _content: content_events,
            _events: events,
        };
        this.look_for_presets(cx);
        this
    }

    fn look_for_presets(&mut self, cx: &mut Context<Self>) {
        let Ok(directory) = backend::config_directory() else { return };
        let path = directory.join(PRESETS).to_string_lossy().into_owned();
        let data = FileData { info: Some(FileInfo { path, ..Default::default() }), ..Default::default() };
        let asked = call(&self.client, move |client| client.rpc().file_info(&data));
        cx.spawn(async move |this, cx| {
            let is_there = matches!(asked.await, Ok(Some(info)) if !info.not_found);
            this.update(cx, |this, cx| {
                this.has_presets |= is_there;
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn content(
        file: &'static ConfigFile,
        client: &Client,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Content, Vec<Subscription>) {
        let mut events = Vec::new();
        let mut text = |file, window: &mut Window, cx: &mut Context<Self>| {
            let text = cx.new(|cx| TextFile::new(file, client.clone(), window, cx));
            events.push(cx.observe(&text, |_, _, cx| {
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }));
            text
        };
        let content = match file.shown_as {
            ShownAs::Text => Content::Text(text(file, window, cx)),
            ShownAs::General => Content::General {
                text: text(file, window, cx),
                controls: cx.new(|cx| GeneralView::new(client.clone(), window, cx)),
            },
            ShownAs::Connections => {
                let (projects, connections) = (text(&PROJECTS, window, cx), text(file, window, cx));
                let controls = cx.new(ProjectsView::new);
                events.push(cx.subscribe(&controls, |_, _, OpenProject(meta), cx| {
                    cx.emit(PaneEvent::Open(meta.clone(), Placement::Auto));
                }));
                Content::Connections { controls, projects, connections }
            }
            ShownAs::Themes => {
                let text = text(file, window, cx);
                let controls = cx.new(|cx| ThemesView::new(client.clone(), window, cx));
                events.push(cx.observe(&controls, |_, _, cx| cx.notify()));
                Content::Themes { controls, text, is_text: false }
            }
            ShownAs::Secrets => Content::Secrets(cx.new(|cx| SecretsView::new(client.clone(), window, cx))),
        };
        (content, events)
    }

    fn texts(&self) -> Vec<&Entity<TextFile>> {
        match &self.content {
            Content::Text(text) | Content::General { text, .. } | Content::Themes { text, .. } => vec![text],
            Content::Connections { projects, connections, .. } => vec![projects, connections],
            Content::Secrets(_) => Vec::new(),
        }
    }

    fn is_unsaved(&self, cx: &App) -> bool {
        let has_draft = matches!(&self.content, Content::Themes { controls, .. } if controls.read(cx).is_edited());
        has_draft || self.texts().iter().any(|text| text.read(cx).is_edited(cx))
    }

    fn choose(&mut self, file: &'static ConfigFile, window: &mut Window, cx: &mut Context<Self>) {
        if file.path == self.file.path {
            self.is_list_open = false;
            return cx.notify();
        }
        let this = cx.weak_entity();
        unless_unsaved(self.is_unsaved(cx), window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.show(file, window, cx));
        });
    }

    fn show(&mut self, file: &'static ConfigFile, window: &mut Window, cx: &mut Context<Self>) {
        self.file = file;
        self.is_list_open = false;
        (self.content, self._content) = Self::content(file, &self.client, window, cx);
        self.split = cx.new(|_| ResizableState::default());
        self.meta.update(cx, |meta, cx| meta.set(Meta::from_iter([("file".into(), file.path.into())]), cx));
        self.focus_handle(cx).focus(window, cx);
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for text in self.texts() {
            text.update(cx, |text, cx| text.save(window, cx));
        }
    }

    /// The controls or the text of the themes.
    fn choose_side(&mut self, wants_text: bool, window: &mut Window, cx: &mut Context<Self>) {
        let is_unsaved = self.is_unsaved(cx);
        let Content::Themes { is_text, .. } = &self.content else { return };
        if *is_text == wants_text {
            return;
        }
        let this = cx.weak_entity();
        unless_unsaved(is_unsaved, window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                let Content::Themes { controls, text, is_text } = &mut this.content else { return };
                *is_text = wants_text;
                controls.update(cx, |controls, cx| controls.discard(window, cx));
                text.update(cx, |text, cx| text.discard(window, cx));
                this.focus_handle(cx).focus(window, cx);
                cx.notify();
            });
        });
    }

    fn render_list(&self, is_overlay: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let config = AppState::config(cx);
        let files = FILES.iter().filter(|file| file.path != PRESETS || self.has_presets);
        let rows = files.map(|file| {
            let is_chosen = file.path == self.file.path;
            let has_error = config.config_errors.iter().any(|error| error.file == file.path);
            let on = if is_chosen { colors.text } else { colors.secondary_text };
            let mut label = file.name.to_string();
            label += if file.is_deprecated { ", deprecated" } else { "" };
            label += if has_error { ", has an error" } else { "" };
            div()
                .id(file.path)
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(is_chosen)
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(colors.border)
                .cursor_pointer()
                .map(|this| match is_chosen {
                    true => this.bg(colors.accent_background),
                    false => this.hover(|this| this.bg(colors.hover)),
                })
                .ignore_first_click()
                .on_click(cx.listener(move |this, _, window, cx| this.choose(file, window, cx)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(file.is_deprecated, |this| this.text_color(on))
                                .child(file.name),
                        )
                        .when(file.is_deprecated, |this| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(colors.hover)
                                    .text_xs()
                                    .text_color(on)
                                    .child("deprecated"),
                            )
                        })
                        .child(div().flex_1())
                        .when(has_error, |this| {
                            this.child(icon("circle-exclamation").small().flex_shrink_0().text_color(colors.error))
                        }),
                )
                .when(!file.description.is_empty(), |this| {
                    this.child(div().text_xs().text_color(on).truncate().child(file.description))
                })
                .test_support()
        });
        let rows: Vec<_> = rows.collect();
        div()
            .id("config-files")
            .w(SIDEBAR)
            .h_full()
            .flex_shrink_0()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(colors.border)
            .when(is_overlay, |this| {
                this.absolute().top_0().left_0().occlude().bg(colors.background).shadow_lg().child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(colors.border)
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Config Files"))
                        .child(icon_button("close-files", "xmark", "Close").on_click(cx.listener(|this, _, _, cx| {
                            this.is_list_open = false;
                            cx.notify();
                        }))),
                )
            })
            .children(rows)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let file = self.file;
        let (is_wide, is_narrow) = (self.width >= WIDE, self.width < NARROW);
        let has_one_file = self.texts().len() == 1;
        let saves = match &self.content {
            Content::Text(text) | Content::General { text, .. } | Content::Themes { text, is_text: true, .. } => {
                Some(text.read(cx))
            }
            _ => None,
        };
        let saves = saves.map(|text| (text.is_edited(cx), text.is_saving(), text.is_outdated(cx)));
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(44.0))
            .flex_shrink_0()
            .px_4()
            .border_b_1()
            .border_color(colors.border)
            .when(!is_wide, |this| {
                this.child(icon_button("open-files", "bars", "Config Files").on_click(cx.listener(|this, _, _, cx| {
                    this.is_list_open = true;
                    cx.notify();
                })))
            })
            .child(div().flex_shrink_0().text_base().font_weight(FontWeight::SEMIBOLD).child(file.name))
            .when(!file.docs.is_empty(), |this| {
                let address = format!("{}?ref=waveconfig", file.docs);
                this.child(
                    icon_button("documentation", "book", "View documentation")
                        .xsmall()
                        .on_click(move |_, _, cx| cx.open_url(&address)),
                )
            })
            .when(!is_narrow && has_one_file, |this| {
                this.child(div().min_w_0().truncate().text_xs().text_color(colors.secondary_text).child(file.path))
            })
            .child(div().flex_1())
            .when_some(saves, |this, (is_edited, is_saving, is_outdated)| {
                this.when(is_edited && !is_narrow, |this| {
                    let text = if is_outdated { "Unsaved, and changed on disk" } else { "Unsaved changes" };
                    this.child(div().flex_shrink_0().text_xs().text_color(colors.warning).child(text))
                })
                .when(is_edited && is_outdated, |this| {
                    this.child(
                        Button::new("reload-config")
                            .label("Reload")
                            .small()
                            .outline()
                            .tooltip("Take what the file has now")
                            .on_click(cx.listener(|this, _, window, cx| {
                                for text in this.texts() {
                                    text.update(cx, |text, cx| text.discard(window, cx));
                                }
                            })),
                    )
                })
                .child(
                    save_button("save-config", is_edited, is_saving)
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                )
            })
    }

    /// A file with a header of its own, for two of them above each other.
    fn render_text(&self, text: &Entity<TextFile>, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let state = text.read(cx);
        let (path, is_edited, is_saving) = (state.file().path, state.is_edited(cx), state.is_saving());
        let saved = text.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().text_xs().text_color(colors.secondary_text).child(path))
                    .child(div().flex_1())
                    .when(is_edited, |this| this.child(div().text_xs().text_color(colors.warning).child("Unsaved")))
                    .child(
                        save_button(path, is_edited, is_saving)
                            .xsmall()
                            .on_click(move |_, window, cx| saved.update(cx, |text, cx| text.save(window, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(text.clone()))
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let beside = if self.width >= WIDE { self.width - SIDEBAR } else { self.width };
        let border = Colors::get(cx).border;
        match &self.content {
            Content::Text(text) | Content::Themes { text, is_text: true, .. } => text.clone().into_any_element(),
            Content::Themes { controls, .. } => controls.clone().into_any_element(),
            Content::Secrets(secrets) => secrets.clone().into_any_element(),
            Content::General { controls, text } => {
                split("general-split", &self.split, beside, controls.clone(), text.clone(), cx)
            }
            Content::Connections { controls, projects, connections } => {
                let texts = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(self.render_text(projects, cx))
                    .child(div().h(px(1.0)).flex_shrink_0().bg(border))
                    .child(self.render_text(connections, cx));
                split("connections-split", &self.split, beside, controls.clone(), texts, cx)
            }
        }
    }

    fn render_sides(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let Content::Themes { is_text, .. } = &self.content else { return None };
        Some(
            TabBar::new("theme-sides")
                .underline()
                .small()
                .px_4()
                .selected_index(usize::from(*is_text))
                .on_click(cx.listener(|this, index: &usize, window, cx| this.choose_side(*index == 1, window, cx)))
                .child(Tab::new().label("Visual"))
                .child(Tab::new().label("Raw JSON")),
        )
    }

    fn render_errors(cx: &App) -> Option<impl IntoElement> {
        let config = AppState::config(cx);
        let colors = Colors::get(cx);
        let rows = config.config_errors.iter().map(|error| format!("Config Error: {}: {}", error.file, error.err));
        (!config.config_errors.is_empty()).then(|| {
            div()
                .id("config-error-bar")
                .role(Role::Status)
                .max_h(px(48.0))
                .flex_shrink_0()
                .overflow_y_scroll()
                .px_4()
                .py_1()
                .text_sm()
                .bg(colors.error)
                .text_color(text_on(colors.error))
                .children(rows.map(|row| div().child(row)).collect::<Vec<_>>())
        })
    }
}

fn save_button(id: &'static str, is_edited: bool, is_saving: bool) -> Button {
    let key = if cfg!(target_os = "macos") { "Cmd+S" } else { "Alt+S" };
    let button = Button::new(ElementId::Name(format!("save {id}").into()))
        .label(if is_saving { "Saving…" } else { "Save" })
        .small()
        .tooltip(format!("Save ({key})"))
        .disabled(!is_edited || is_saving);
    if is_edited { button.primary() } else { button.outline() }
}

impl Focusable for ConfigView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.content {
            Content::Text(text) | Content::General { text, .. } | Content::Themes { text, is_text: true, .. } => {
                text.focus_handle(cx)
            }
            Content::Secrets(secrets) => secrets.focus_handle(cx),
            Content::Connections { .. } | Content::Themes { .. } => self.focus.clone(),
        }
    }
}

impl PaneView for ConfigView {
    fn title(&self, _: &App) -> SharedString {
        "Wave Config".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "gear".into()
    }

    fn has_unsaved(&self, cx: &App) -> bool {
        self.is_unsaved(cx)
    }
}

impl Render for ConfigView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_wide = self.width >= WIDE;
        let problem = self.texts().into_iter().find_map(|text| Some((text.clone(), text.read(cx).problem()?)));
        let problem = problem.map(|(text, problem)| {
            let dismiss = move |_: &mut Window, cx: &mut App| text.update(cx, |text, cx| text.dismiss_problem(cx));
            problem_bar("config-problem", problem, dismiss, cx).into_any_element()
        });
        div()
            .key_context("Config")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &SaveConfig, window, cx| this.save(window, cx)))
            .on_prepaint(keep_width(|view: &mut Self| &mut view.width, cx))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().flex().when(is_wide, |this| this.child(self.render_list(false, cx))).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(self.render_header(cx))
                        .children(self.render_sides(cx))
                        .children(problem)
                        .child(div().flex_1().min_h_0().child(self.render_content(cx))),
                ),
            )
            .children(Self::render_errors(cx))
            .when(self.is_list_open && !is_wide, |this| {
                this.child(
                    div()
                        .id("files-backdrop")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(black().opacity(0.5))
                        .ignore_first_click()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.is_list_open = false;
                            cx.notify();
                        })),
                )
                .child(self.render_list(true, cx))
            })
    }
}
