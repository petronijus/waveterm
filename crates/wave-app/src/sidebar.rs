//! The bar at the right side of a window with Wave's widgets: each opens a pane.

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;
use wave_backend::Meta;
use wave_backend::rpc::{AppInfo, FullConfigType, WidgetConfigType};

use crate::icons::{icon, spinner};
use crate::pane::{FirstClick as _, Placement};
use crate::state::{AppEvent, AppState, call};
use crate::tab::{CoverPanes, OpenBlock};
use crate::theme::{self, Colors};
use crate::{builder, changelog};
use crate::{keys, menu};

const WIDTH: Pixels = px(48.0);
/// The heights of a widget with its label, without it, and in two columns.
const NORMAL: f32 = 52.0;
const COMPACT: f32 = 40.0;
const DENSE: f32 = 32.0;
/// Above and below all of them.
const MARGIN: f32 = 4.0;
/// Labels go a little before they no longer fit.
const GRACE: f32 = 10.0;

/// What has room in the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Labels,
    Icons,
    TwoColumns,
}

impl Mode {
    /// For `widgets` and the `fixed` buttons below them.
    fn fitting(widgets: usize, fixed: usize, height: f32) -> Self {
        let count = (widgets + fixed) as f32;
        if count * NORMAL + 2.0 * MARGIN <= height - GRACE {
            Self::Labels
        } else if (widgets + 1) as f32 * DENSE <= height {
            Self::Icons
        } else {
            Self::TwoColumns
        }
    }
}

/// What the bar has open beside it.
enum Popup {
    Settings,
    /// None until they are read.
    Apps(Option<Vec<AppInfo>>),
}

pub struct Sidebar {
    /// Only the widgets for it and those for every workspace are shown.
    workspace: SharedString,
    height: Pixels,
    popup: Option<Popup>,
    /// Where the mouse went down beside the popup, which closed it. The click
    /// on its button that this may become does not open it again.
    dismissed: Option<Point<Pixels>>,
    _events: Subscription,
}

impl Sidebar {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
            if matches!(event, AppEvent::Config) {
                cx.notify();
            }
        });
        Self { workspace: SharedString::default(), height: px(0.0), popup: None, dismissed: None, _events: events }
    }

    pub fn set_workspace(&mut self, workspace: impl Into<SharedString>, cx: &mut Context<Self>) {
        let workspace = workspace.into();
        if self.workspace != workspace {
            self.workspace = workspace;
            cx.notify();
        }
    }

    fn set_popup(&mut self, popup: Option<Popup>, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = popup;
        // Native views would lie over it.
        keys::tell_panes(&CoverPanes(self.popup.is_some()), window, cx);
        cx.notify();
    }

    /// Whether a click on a popup's button has closed that already.
    fn was_dismissed(&mut self, event: &ClickEvent) -> bool {
        let down = match event {
            ClickEvent::Mouse(event) => Some(event.down.position),
            _ => None,
        };
        self.dismissed.take().is_some_and(|at| Some(at) == down)
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_open = matches!(self.popup, Some(Popup::Settings));
        self.set_popup((!is_open).then_some(Popup::Settings), window, cx);
    }

    fn toggle_apps(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.popup, Some(Popup::Apps(_))) {
            return self.set_popup(None, window, cx);
        }
        let Some(client) = AppState::client(cx) else { return };
        self.set_popup(Some(Popup::Apps(None)), window, cx);
        let all = call(&client, |client| client.rpc().list_all_apps());
        cx.spawn(async move |this, cx| {
            let all = all.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "the apps could not be read");
                Vec::new()
            });
            this.update(cx, |this, cx| {
                if let Some(Popup::Apps(apps)) = &mut this.popup {
                    *apps = Some(finished_apps(all));
                    cx.notify();
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn open(&mut self, meta: Meta, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        self.set_popup(None, window, cx);
        keys::tell_panes(&OpenBlock { meta, placement }, window, cx);
    }

    fn show_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        menu::Menu::new()
            .item("Edit widgets.json", move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    let meta = view("waveconfig", &[("file", "widgets.json")]);
                    this.open(meta, Placement::Ephemeral, window, cx);
                });
            })
            .show(event.position, window, cx);
    }

    fn render_button(
        name: impl Into<ElementId>,
        mode: Mode,
        picture: AnyElement,
        label: &str,
        tooltip: Option<AnyTooltip>,
        cx: &App,
    ) -> Stateful<Div> {
        let colors = Colors::get(cx);
        let height = match mode {
            Mode::Labels => NORMAL,
            Mode::Icons => COMPACT,
            Mode::TwoColumns => DENSE,
        };
        div()
            .id(name)
            .role(Role::Button)
            .aria_label(label.to_string())
            .h(px(height))
            .when(mode == Mode::TwoColumns, |button| button.w(px(23.0)))
            .when(mode != Mode::TwoColumns, |button| button.w_full())
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .rounded_sm()
            .cursor_pointer()
            .text_color(colors.secondary_text)
            .hover(|button| button.bg(colors.hover).text_color(colors.text))
            .when_some(tooltip, |button, tooltip| button.tooltip(tooltip))
            .ignore_first_click()
            .child(picture)
            .when(mode == Mode::Labels && !label.is_empty(), |button| {
                button.child(
                    div().w_full().px_0p5().text_size(px(10.0)).text_center().truncate().child(label.to_string()),
                )
            })
    }

    fn render_widget(
        &self,
        index: usize,
        widget: &WidgetConfigType,
        mode: Mode,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = if widget.description.is_empty() { &widget.label } else { &widget.description };
        // It says more than the label only when that is cut off.
        let is_cut = mode != Mode::Labels || width_of(&widget.label, window) > WIDTH - px(4.0);
        let tooltip = (is_cut && !text.is_empty()).then(|| tooltip(text.clone()));
        let picture = picture(&widget.icon, "browser", &widget.color, mode, cx);
        let (meta, is_magnified) = (widget.block_def.meta.clone(), widget.magnified);
        Self::render_button(("widget", index), mode, picture, &widget.label, tooltip, cx)
            .on_click(cx.listener(move |this, _, window, cx| {
                let placement = if is_magnified { Placement::Magnified } else { Placement::Auto };
                this.open(meta.clone(), placement, window, cx);
            }))
            .test_support()
            .into_any_element()
    }

    /// The apps and the settings, at the lower end.
    fn render_fixed(&self, mode: Mode, has_apps: bool, has_errors: bool, cx: &Context<Self>) -> Vec<AnyElement> {
        let colors = Colors::get(cx);
        let is_open = matches!(self.popup, Some(Popup::Apps(_)));
        let apps = has_apps.then(|| {
            let tooltip = (!is_open).then(|| tooltip("Local WaveApps".into()));
            let picture = picture("cube", "", "", mode, cx);
            let button = Self::render_button("apps", mode, picture, "apps", tooltip, cx).on_click(cx.listener(
                |this, event, window, cx| {
                    if !this.was_dismissed(event) {
                        this.toggle_apps(window, cx);
                    }
                },
            ));
            self.with_popup(button, is_open, cx)
        });
        let gear = div().relative().child(picture("gear", "", "", mode, cx)).when(has_errors, |gear| {
            let mark = icon("circle-exclamation").size(px(13.0)).text_color(colors.error);
            gear.child(div().absolute().top(px(-3.0)).right(px(-6.0)).rounded_full().bg(colors.background).child(mark))
        });
        let is_open = matches!(self.popup, Some(Popup::Settings));
        let text = if has_errors { "Settings & Help: Config Errors" } else { "Settings & Help" };
        let tooltip = (!is_open).then(|| tooltip(text.into()));
        let button = Self::render_button("settings", mode, gear.into_any_element(), "settings", tooltip, cx).on_click(
            cx.listener(|this, event, window, cx| {
                if !this.was_dismissed(event) {
                    this.toggle_settings(window, cx);
                }
            }),
        );
        apps.into_iter().chain([self.with_popup(button, is_open, cx)]).collect()
    }

    /// The button with what it opened to the left of it.
    fn with_popup(&self, button: Stateful<Div>, is_open: bool, cx: &Context<Self>) -> AnyElement {
        let popup = is_open.then(|| {
            let popup = match &self.popup {
                Some(Popup::Apps(apps)) => self.render_apps(apps.as_deref(), cx),
                _ => self.render_settings(cx),
            };
            let colors = Colors::get(cx);
            let popup = popup
                .occlude()
                .bg(colors.modal)
                .border_1()
                .border_color(colors.border)
                .rounded_lg()
                .shadow_lg()
                .text_color(colors.secondary_text)
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.dismissed = Some(event.position);
                    this.set_popup(None, window, cx);
                }));
            let popup = anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(12.0)).child(popup);
            div().absolute().top_0().left_0().child(deferred(popup).with_priority(1))
        });
        div().relative().flex_none().child(button.test_support()).children(popup).into_any_element()
    }

    fn render_settings(&self, cx: &Context<Self>) -> Stateful<Div> {
        let has_errors = !AppState::config(cx).config_errors.is_empty();
        let colors = Colors::get(cx);
        let row = |name: &'static str, label: &'static str| {
            div()
                .id(label)
                .role(Role::MenuItem)
                .aria_label(label)
                .test_support()
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .text_sm()
                .hover(|row| row.bg(colors.hover).text_color(colors.text))
                .child(div().w_5().flex().justify_center().child(icon(name).size(px(18.0))))
                .child(div().whitespace_nowrap().child(label))
        };
        let opens = |name, label, meta: Meta| {
            row(name, label).ignore_first_click().on_click(cx.listener(move |this, _, window, cx| {
                this.open(meta.clone(), Placement::Ephemeral, window, cx);
            }))
        };
        div()
            .id("settings-popup")
            .role(Role::Menu)
            .aria_label("Settings & Help")
            .p_2()
            .child(opens("gear", "Settings", view("waveconfig", &[])).when(has_errors, |row| {
                let mark = icon("circle-exclamation").size(px(14.0)).text_color(colors.error);
                row.child(div().flex_1().flex().justify_end().child(mark))
            }))
            .child(opens("lightbulb", "Tips", view("tips", &[])))
            .child(opens("lock", "Secrets", view("waveconfig", &[("file", "secrets")])))
            .child(opens("bug", "Debug", view("debug", &[])))
            .child(row("book-open", "Release Notes").ignore_first_click().on_click(cx.listener(
                |this, _, window, cx| {
                    this.set_popup(None, window, cx);
                    changelog::open(window, cx);
                },
            )))
            .child(row("circle-question", "Help").ignore_first_click().on_click(cx.listener(|this, _, window, cx| {
                this.open(view("help", &[]), Placement::Auto, window, cx);
            })))
    }

    fn render_apps(&self, apps: Option<&[AppInfo]>, cx: &Context<Self>) -> Stateful<Div> {
        let colors = Colors::get(cx);
        let content = match apps {
            None => div().p_8().flex().justify_center().child(spinner("loader")),
            Some([]) => div().p_4().text_sm().text_color(colors.grey_text).child("No local apps found"),
            Some(apps) => {
                let columns = app_columns(apps.len());
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap_3()
                    .w(px(f32::from(columns) * 80.0))
                    .children(apps.iter().map(|app| self.render_app(app, cx)))
            }
        };
        div()
            .id("apps-popup")
            .role(Role::Menu)
            .aria_label("Local WaveApps")
            .overflow_hidden()
            .child(div().p_4().child(content))
            .child(
                div()
                    .id("open-builder")
                    .role(Role::MenuItem)
                    .aria_label("Build/Edit Apps")
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .text_xs()
                    .cursor_pointer()
                    .hover(|row| row.bg(colors.hover).text_color(colors.text))
                    .child(icon("hammer").size(px(12.0)))
                    .child("Build/Edit Apps")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_popup(None, window, cx);
                        builder::open("", cx);
                    })),
            )
    }

    fn render_app(&self, app: &AppInfo, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let about = app.manifest.as_ref().map(|manifest| &manifest.app_meta);
        let name = about.map(|about| about.icon.as_str()).filter(|name| !name.is_empty()).unwrap_or("cube");
        let color = about.and_then(|about| theme::parse(&about.icon_color)).unwrap_or(colors.secondary_text);
        let label = app_name(app).to_string();
        let meta = view("tsunami", &[("controller", "tsunami"), ("tsunami:appid", &app.app_id)]);
        div()
            .id(ElementId::Name(app.app_id.clone().into()))
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .test_support()
            .flex()
            .flex_col()
            .items_center()
            .p_2()
            .gap_1()
            .min_w_0()
            .rounded_md()
            .cursor_pointer()
            .hover(|app| app.bg(colors.hover))
            .child(icon(name).size(px(28.0)).text_color(color))
            .child(div().w_full().text_size(px(10.0)).text_center().child(label))
            .ignore_first_click()
            .on_click(cx.listener(move |this, _, window, cx| this.open(meta.clone(), Placement::Auto, window, cx)))
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let config = AppState::config(cx);
        let widgets = widgets(&config, Some(&self.workspace));
        let has_apps = builder::is_wanted(cx);
        let mode = Mode::fitting(widgets.len(), 1 + usize::from(has_apps), self.height.as_f32());
        let buttons = widgets.iter().enumerate();
        let buttons: Vec<_> =
            buttons.map(|(index, widget)| self.render_widget(index, widget, mode, window, cx)).collect();
        let fixed = self.render_fixed(mode, has_apps, !config.config_errors.is_empty(), cx);
        let group = || {
            let group = div().flex().flex_none();
            if mode == Mode::TwoColumns { group.flex_wrap() } else { group.flex_col() }
        };
        let measured = cx.entity();
        div()
            .id("widgets")
            .role(Role::Toolbar)
            .aria_label("Widgets")
            .relative()
            .flex_none()
            .w(WIDTH)
            .h_full()
            .py(px(MARGIN))
            .pr(px(2.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Right, cx.listener(Self::show_menu))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        measured.update(cx, |this, cx| {
                            if this.height != bounds.size.height {
                                this.height = bounds.size.height;
                                cx.notify();
                            }
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(group().children(buttons))
            .child(div().flex_1())
            .child(group().children(fixed))
    }
}

/// The widgets of the configuration in their order: the ones for `workspace`,
/// or all when that is none.
pub fn widgets(config: &FullConfigType, workspace: Option<&str>) -> Vec<WidgetConfigType> {
    let is_for = |widget: &&WidgetConfigType| {
        let only = &widget.workspaces;
        !widget.display_hidden && (only.is_empty() || workspace.is_none_or(|own| only.iter().any(|it| it == own)))
    };
    let mut widgets: Vec<_> = config.widgets.values().filter(is_for).cloned().collect();
    widgets.sort_by(|a, b| a.display_order.total_cmp(&b.display_order));
    widgets
}

/// Without the ones that are still written, by name.
fn finished_apps(mut apps: Vec<AppInfo>) -> Vec<AppInfo> {
    apps.retain(|app| !app.app_id.starts_with("draft/"));
    apps.sort_by_key(|app| app_name(app).to_lowercase());
    apps
}

fn app_name(app: &AppInfo) -> &str {
    app.app_id.strip_prefix("local/").unwrap_or(&app.app_id)
}

fn app_columns(count: usize) -> u16 {
    match count {
        0..=4 => 2,
        5..=9 => 3,
        10..=16 => 4,
        17..=25 => 5,
        _ => 6,
    }
}

fn view(name: &str, more: &[(&str, &str)]) -> Meta {
    [("view", name)].iter().chain(more).map(|(key, value)| ((*key).to_string(), Value::from(*value))).collect()
}

fn picture(name: &str, otherwise: &str, color: &str, mode: Mode, cx: &App) -> AnyElement {
    let name = if name.is_empty() { otherwise } else { name };
    let size = if mode == Mode::TwoColumns { 14.0 } else { 18.0 };
    let color = theme::parse(color).unwrap_or(Colors::get(cx).secondary_text);
    icon(name).size(px(size)).text_color(color).into_any_element()
}

type AnyTooltip = Box<dyn Fn(&mut Window, &mut App) -> AnyView>;

fn tooltip(text: String) -> AnyTooltip {
    Box::new(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}

fn width_of(label: &str, window: &Window) -> Pixels {
    let run = TextRun {
        len: label.len(),
        font: window.text_style().font(),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(label.to_string().into(), px(10.0), &[run], None).width
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::{AppInfo, FullConfigType, WidgetConfigType};

    use super::{Mode, app_columns, finished_apps, widgets};

    #[test]
    fn labels_go_before_a_second_column_comes() {
        assert_eq!(Mode::fitting(6, 1, 700.0), Mode::Labels);
        assert_eq!(Mode::fitting(6, 1, 375.0), Mode::Icons);
        assert_eq!(Mode::fitting(6, 1, 224.0), Mode::Icons);
        assert_eq!(Mode::fitting(6, 1, 200.0), Mode::TwoColumns);
    }

    #[test]
    fn widgets_are_ordered_and_only_the_ones_of_the_workspace() {
        let widget = |label: &str, order: f64, workspaces: &[&str]| WidgetConfigType {
            label: label.into(),
            display_order: order,
            workspaces: workspaces.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        let hidden = WidgetConfigType { display_hidden: true, ..widget("hidden", 0.0, &[]) };
        let all = [widget("last", 5.0, &[]), widget("first", -5.0, &[]), widget("mine", 0.0, &["w"]), hidden];
        let config = FullConfigType {
            widgets: all.into_iter().map(|widget| (widget.label.clone(), widget)).collect(),
            ..Default::default()
        };
        let labels = |workspace| widgets(&config, workspace).into_iter().map(|it| it.label).collect::<Vec<_>>();
        assert_eq!(labels(Some("w")), ["first", "mine", "last"]);
        assert_eq!(labels(Some("other")), ["first", "last"]);
        assert_eq!(labels(None), ["first", "mine", "last"]);
    }

    #[test]
    fn apps_are_the_finished_ones_by_name() {
        let app = |id: &str| AppInfo { app_id: id.into(), ..Default::default() };
        let apps = finished_apps(vec![app("local/Zoo"), app("draft/new"), app("local/alarm"), app("other/beta")]);
        let names: Vec<_> = apps.iter().map(|app| app.app_id.as_str()).collect();
        assert_eq!(names, ["local/alarm", "other/beta", "local/Zoo"]);
        assert_eq!([4, 5, 16, 17, 90].map(app_columns), [2, 3, 4, 5, 6]);
    }
}
