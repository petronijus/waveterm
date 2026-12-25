//! The editor of Wave's interface themes and tab flags. What it changes shows
//! at once in the whole app, and is stored only when somebody saves it.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{FileData, FileInfo, FlagRequest, TabFlagType, UIThemeRequest, UIThemeType};
use wave_backend::{Client, Meta};

use super::config::{icon_button, keep_width, submit, unless_unsaved};
use crate::backend;
use crate::icons::icon;
use crate::pane::{FirstClick as _, Pane, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, call};
use crate::theme::{self, Colors};

/// The themes and flags that come with Wave: they can be put back, not
/// deleted.
static BUILT_IN_THEMES: LazyLock<HashSet<String>> =
    LazyLock::new(|| names(include_str!("../../../../pkg/wconfig/defaultconfig/uithemes.json")));
static BUILT_IN_FLAGS: LazyLock<HashSet<String>> =
    LazyLock::new(|| names(include_str!("../../../../pkg/wconfig/defaultconfig/flags.json")));

/// Of themes that people make, so that they stand after Wave's.
const OWN_ORDER: f64 = 100.0;
const NEW_FLAG_COLOR: &str = "#888888";
const GALLERY: Pixels = px(220.0);
/// Below this the gallery is a row above the colours.
const BESIDE: Pixels = px(560.0);

type Part = fn(&mut UIThemeType) -> &mut String;

/// What a theme's colours are for, in the words of the editor.
const GROUPS: [(&str, &[(&str, Part)]); 3] = [
    (
        "Text",
        &[
            ("Text", |theme| &mut theme.foreground),
            ("Secondary Text", |theme| &mut theme.secondary_text),
            ("Muted Text", |theme| &mut theme.grey_text),
            ("Link", |theme| &mut theme.link),
        ],
    ),
    (
        "Surfaces",
        &[
            ("Background", |theme| &mut theme.background),
            ("Border", |theme| &mut theme.border),
            ("Modal Background", |theme| &mut theme.modal_bg),
        ],
    ),
    (
        "Accent & Status",
        &[
            ("Accent", |theme| &mut theme.accent),
            ("Highlight / Selection", |theme| &mut theme.highlight_bg),
            ("Error", |theme| &mut theme.error),
            ("Warning", |theme| &mut theme.warning),
            ("Success", |theme| &mut theme.success),
        ],
    ),
];

struct Swatch {
    label: SharedString,
    picker: Entity<ColorPickerState>,
    text: Entity<InputState>,
    _events: [Subscription; 2],
}

struct FlagRow {
    id: String,
    flag: TabFlagType,
    picker: Entity<ColorPickerState>,
    label: Entity<InputState>,
    _events: [Subscription; 2],
}

pub struct ThemesView {
    client: Client,
    /// The key of the active theme, which is the one that is edited.
    name: String,
    saved: UIThemeType,
    draft: UIThemeType,
    swatches: Vec<Vec<Swatch>>,
    flags: Vec<FlagRow>,
    /// The name of a new theme while it is typed.
    naming: Option<(Entity<InputState>, Subscription)>,
    /// What the user's own files have; only that can be taken back.
    own_themes: HashSet<String>,
    own_flags: HashSet<String>,
    /// As it was last drawn.
    width: Pixels,
    focus: FocusHandle,
    _config: Subscription,
}

impl EventEmitter<PaneEvent> for ThemesView {}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| ThemesView::new(context.client, window, cx))))
}

impl ThemesView {
    pub fn new(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
            if matches!(event, AppEvent::Config) {
                this.follow(window, cx);
            }
        });
        let editor = cx.entity_id();
        cx.on_release(move |_, cx| theme::preview(editor, None, cx)).detach();
        let mut swatches = Vec::new();
        for (group, (_, fields)) in GROUPS.iter().enumerate() {
            let fields = fields.iter().enumerate();
            swatches.push(fields.map(|(index, (label, _))| Self::swatch(group, index, label, window, cx)).collect());
        }
        let mut this = Self {
            client,
            name: String::new(),
            saved: UIThemeType::default(),
            draft: UIThemeType::default(),
            swatches,
            flags: Vec::new(),
            naming: None,
            own_themes: HashSet::new(),
            own_flags: HashSet::new(),
            width: px(0.0),
            focus: cx.focus_handle(),
            _config: config,
        };
        this.follow(window, cx);
        this
    }

    fn swatch(group: usize, index: usize, label: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Swatch {
        let picker = cx.new(|cx| ColorPickerState::new(window, cx));
        let text = cx.new(|cx| InputState::new(window, cx));
        let events = [
            cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    let color = theme::to_hex(*color);
                    let swatch = &this.swatches[group][index];
                    swatch.text.update(cx, |text, cx| text.set_value(color.clone(), window, cx));
                    this.edit(group, index, color, cx);
                }
            }),
            cx.subscribe_in(&text, window, move |this, text, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let typed = text.read(cx).value().trim().to_string();
                    if let Some(color) = theme::parse(&typed) {
                        let swatch = &this.swatches[group][index];
                        swatch.picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
                    }
                    this.edit(group, index, typed, cx);
                }
            }),
        ];
        Swatch { label: label.into(), picker, text, _events: events }
    }

    pub fn is_edited(&self) -> bool {
        self.draft != self.saved
    }

    /// Every change is seen in the whole app at once.
    fn edit(&mut self, group: usize, index: usize, color: String, cx: &mut Context<Self>) {
        *(GROUPS[group].1[index].1)(&mut self.draft) = color;
        self.preview(cx);
    }

    fn preview(&mut self, cx: &mut Context<Self>) {
        let draft = self.is_edited().then(|| self.draft.clone());
        theme::preview(cx.entity_id(), draft, cx);
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    pub fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = self.saved.clone();
        self.show_draft(window, cx);
        self.preview(cx);
    }

    fn show_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (group, swatches) in GROUPS.iter().zip(&self.swatches) {
            for ((_, part), swatch) in group.1.iter().zip(swatches) {
                let color = part(&mut self.draft).clone();
                if let Some(color) = theme::parse(&color) {
                    swatch.picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
                }
                swatch.text.update(cx, |text, cx| {
                    if text.value() != color {
                        text.set_value(color, window, cx);
                    }
                });
            }
        }
    }

    /// Shows what the configuration has now. An edited theme stays as it is
    /// edited while it is the active one.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        let name = theme::active_name(&config).to_string();
        let active = theme::active(&config);
        let was_edited = self.is_edited();
        let is_other = self.name != name;
        self.saved = active;
        if is_other || !was_edited {
            self.name = name;
            self.draft = self.saved.clone();
            self.show_draft(window, cx);
        }
        self.preview(cx);
        self.follow_flags(&config.flags, window, cx);
        self.look_for_own(cx);
    }

    fn follow_flags(&mut self, flags: &BTreeMap<String, TabFlagType>, window: &mut Window, cx: &mut Context<Self>) {
        let mut flags: Vec<_> = flags.iter().collect();
        flags.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
        let mut rows = std::mem::take(&mut self.flags);
        self.flags = flags
            .into_iter()
            .map(|(id, flag)| match rows.iter().position(|row| row.id == *id) {
                Some(at) => {
                    let mut row = rows.swap_remove(at);
                    if row.flag != *flag {
                        row.show(flag, window, cx);
                    }
                    row
                }
                None => Self::flag_row(id, flag, window, cx),
            })
            .collect();
    }

    fn flag_row(id: &str, flag: &TabFlagType, window: &mut Window, cx: &mut Context<Self>) -> FlagRow {
        let picker = cx.new(|cx| ColorPickerState::new(window, cx));
        let label = cx.new(|cx| InputState::new(window, cx).placeholder("Label"));
        let (of_picker, of_label) = (id.to_string(), id.to_string());
        let events = [
            cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    let color = theme::to_hex(*color);
                    this.change_flag(&of_picker, |flag| flag.color = color, window, cx);
                }
            }),
            cx.subscribe_in(&label, window, move |this, label, event, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let label = label.read(cx).value().to_string();
                    this.change_flag(&of_label, |flag| flag.label = label, window, cx);
                }
            }),
        ];
        let mut row = FlagRow { id: id.into(), flag: flag.clone(), picker, label, _events: events };
        row.show(flag, window, cx);
        row
    }

    fn change_flag(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut TabFlagType),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.flags.iter_mut().find(|row| row.id == id) else { return };
        let before = row.flag.clone();
        change(&mut row.flag);
        if row.flag != before {
            store_flag(id, &row.flag, window, cx);
            cx.notify();
        }
    }

    fn add_flag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.flags.iter().map(|row| row.flag.display_order).fold(0.0, f64::max) + 1.0;
        let mut id = format!("flag-{order}");
        while self.flags.iter().any(|row| row.id == id) {
            id.push('x');
        }
        let flag = TabFlagType { label: "New Flag".into(), color: NEW_FLAG_COLOR.into(), display_order: order };
        store_flag(&id, &flag, window, cx);
    }

    /// The merged configuration does not say what is the user's own.
    fn look_for_own(&mut self, cx: &mut Context<Self>) {
        let Ok(directory) = backend::config_directory() else { return };
        let asked = call(&self.client, move |client| {
            let own = |file: &str| {
                let path = directory.join(file).to_string_lossy().into_owned();
                let info = FileInfo { path, ..Default::default() };
                let read = client.rpc().file_read(&FileData { info: Some(info), ..Default::default() })?;
                let text = BASE64_STANDARD.decode(read.unwrap_or_default().data64).unwrap_or_default();
                Ok(names(&String::from_utf8_lossy(&text)))
            };
            Ok((own("uithemes.json")?, own("flags.json")?))
        });
        cx.spawn(async move |this, cx| {
            let (themes, flags) = asked.await?;
            this.update(cx, |this, cx| {
                (this.own_themes, this.own_flags) = (themes, flags);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn activate(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if name == self.name {
            return;
        }
        let (this, name) = (cx.weak_entity(), name.to_string());
        unless_unsaved(self.is_edited(), window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| this.discard(window, cx));
            choose_theme(&name, window, cx);
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The draft stays on until the configuration comes back with it, so that
        // the old colours do not flash in between.
        store_theme(&self.name, &self.draft, window, cx);
    }

    fn start_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = title(&self.name, &self.draft);
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Theme name").default_value(format!("{title} Custom")));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create(window, cx);
            }
        });
        self.naming = Some((input, events));
        cx.notify();
    }

    fn stop_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// The draft as a theme of its own, which becomes the active one.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((input, _)) = &self.naming else { return };
        let name = input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let config = AppState::config(cx);
        let id = free_id(&name, |id| config.ui_themes.contains_key(id));
        let new = UIThemeType { display_name: name, display_order: OWN_ORDER, ..self.draft.clone() };
        store_theme(&id, &new, window, cx);
        choose_theme(&id, window, cx);
        self.stop_naming(window, cx);
    }

    /// Deletes an own theme, or puts one of Wave's back.
    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.clone();
        let is_built_in = BUILT_IN_THEMES.contains(&name);
        self.discard(window, cx);
        submit(window, cx, move |client| {
            if !is_built_in {
                // The default one takes its place first, or the app would
                // name a theme that is gone.
                client.rpc().set_config(&Meta::from_iter([("app:theme".into(), Value::Null)]))?;
            }
            client.remove_ui_theme(&name)
        });
    }

    fn render_gallery(&self, is_row: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let config = AppState::config(cx);
        let mut themes: Vec<_> = config.ui_themes.iter().collect();
        themes.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
        let colors = Colors::get(cx);
        let cards = themes.into_iter().map(|(name, theme)| {
            let is_active = *name == self.name;
            let color = |text: &str| theme::parse(text).unwrap_or(colors.background);
            let shown =
                [&theme.background, &theme.accent, &theme.foreground, &theme.link, &theme.error, &theme.success];
            let chosen = name.clone();
            div()
                .id(ElementId::Name(format!("theme {name}").into()))
                .role(Role::Button)
                .aria_label(format!("Theme {}", title(name, theme)))
                .aria_selected(is_active)
                .relative()
                .flex_shrink_0()
                .when(is_row, |this| this.w(GALLERY * 0.75))
                .p_2p5()
                .rounded(cx.theme().radius)
                .border_2()
                .border_color(if is_active { colors.accent } else { colors.border })
                .hover(|this| this.border_color(colors.accent))
                .cursor_pointer()
                .bg(color(&theme.background))
                .text_color(color(&theme.foreground))
                .ignore_first_click()
                .on_click(cx.listener(move |this, _, window, cx| this.activate(&chosen, window, cx)))
                .child(
                    div()
                        .mb_2()
                        .pr_5()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title(name, theme)),
                )
                .child(div().flex().gap_1().children(shown.map(|shown| {
                    div().size(px(18.0)).rounded_sm().border_1().border_color(opaque_grey(0.5, 0.3)).bg(color(shown))
                })))
                .when(is_active, |this| {
                    let check = icon("check").small().text_color(color(&theme.accent));
                    this.child(div().absolute().top_2p5().right_2p5().child(check))
                })
                .test_support()
        });
        let cards: Vec<_> = cards.collect();
        div()
            .id("theme-gallery")
            .flex_shrink_0()
            .border_color(colors.border)
            .p_2p5()
            .flex()
            .gap_2()
            .map(|this| match is_row {
                true => this.w_full().overflow_x_scroll().border_b_1(),
                false => this.w(GALLERY).h_full().flex_col().overflow_y_scroll().border_r_1(),
            })
            .children(cards)
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_edited = self.is_edited();
        let border = Colors::get(cx).border;
        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .py_2p5()
            .border_b_1()
            .border_color(border)
            .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title(&self.name, &self.draft)));
        let actions = div().flex().flex_wrap().items_center().gap_2();
        if let Some((input, _)) = &self.naming {
            return bar.child(
                actions
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.stop_naming(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(div().w(px(170.0)).child(Input::new(input).small().aria_label("Theme name")))
                    .child(
                        Button::new("create-theme")
                            .label("Create")
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    )
                    .child(
                        Button::new("cancel-theme")
                            .label("Cancel")
                            .small()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.stop_naming(window, cx))),
                    ),
            );
        }
        let is_own = self.own_themes.contains(&self.name);
        let (removal, explained) = match BUILT_IN_THEMES.contains(&self.name) {
            true => ("Restore", "Back to the theme that comes with Wave"),
            false => ("Delete", "Delete this theme"),
        };
        bar.child(
            actions
                .when(is_own, |this| {
                    this.child(
                        Button::new("remove-theme")
                            .label(removal)
                            .small()
                            .outline()
                            .tooltip(explained)
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                })
                .child(
                    Button::new("reset-theme")
                        .label("Reset")
                        .small()
                        .outline()
                        .disabled(!is_edited)
                        .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
                )
                .child(
                    Button::new("save-theme")
                        .label("Save")
                        .small()
                        .outline()
                        .disabled(!is_edited)
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                )
                .child(
                    Button::new("duplicate-theme")
                        .label("Save as New…")
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| this.start_naming(window, cx))),
                ),
        )
    }

    fn render_flags(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.flags.iter().enumerate().map(|(index, row)| {
            let id = row.id.clone();
            let is_built_in = BUILT_IN_FLAGS.contains(&row.id);
            let (name, explained) = match is_built_in {
                true => ("rotate-left", format!("Restore flag {}", row.flag.label)),
                false => ("trash", format!("Delete flag {}", row.flag.label)),
            };
            let removes = !is_built_in || self.own_flags.contains(&row.id);
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    ColorPicker::new(&row.picker)
                        .small()
                        .accessibility_label(format!("Color of flag {}", row.flag.label)),
                )
                .child(div().w(px(220.0)).child(Input::new(&row.label).small().aria_label("Flag label")))
                .when(removes, |this| {
                    this.child(icon_button(("remove-flag", index), name, explained).on_click(move |_, window, cx| {
                        let id = id.clone();
                        submit(window, cx, move |client| client.remove_flag(&id));
                    }))
                })
        });
        let rows: Vec<_> = rows.collect();
        group("Tab Flags", cx).children(rows).child(
            div().flex().child(
                Button::new("add-flag")
                    .icon(icon("plus"))
                    .label("Add Flag")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.add_flag(window, cx))),
            ),
        )
    }

    fn render_group(&self, index: usize, cx: &App) -> impl IntoElement {
        let color = Colors::get(cx).secondary_text;
        let mono = cx.theme().mono_font_family.clone();
        let fields = self.swatches[index].iter().map(|swatch| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .w(px(270.0))
                .max_w_full()
                .child(div().flex_1().min_w_0().truncate().text_sm().text_color(color).child(swatch.label.clone()))
                .child(ColorPicker::new(&swatch.picker).small().accessibility_label(format!("{} color", swatch.label)))
                .child(
                    div().w(px(96.0)).flex_shrink_0().child(
                        Input::new(&swatch.text)
                            .small()
                            .font_family(mono.clone())
                            .aria_label(format!("{} value", swatch.label)),
                    ),
                )
        });
        group(GROUPS[index].0, cx).child(div().flex().flex_wrap().gap_x_6().gap_y_2().children(fields))
    }
}

impl FlagRow {
    fn show(&mut self, flag: &TabFlagType, window: &mut Window, cx: &mut App) {
        self.flag = flag.clone();
        if let Some(color) = theme::parse(&flag.color) {
            self.picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
        }
        self.label.update(cx, |label, cx| label.set_value(flag.label.clone(), window, cx));
    }
}

impl Focusable for ThemesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for ThemesView {
    fn title(&self, _: &App) -> SharedString {
        "Themes".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "palette".into()
    }

    fn has_unsaved(&self, _: &App) -> bool {
        self.is_edited()
    }
}

impl Render for ThemesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let groups: Vec<_> = (0..GROUPS.len()).map(|index| self.render_group(index, cx).into_any_element()).collect();
        let is_row = self.width > px(0.0) && self.width < BESIDE;
        div()
            .track_focus(&self.focus)
            .on_prepaint(keep_width(|view: &mut Self| &mut view.width, cx))
            .size_full()
            .flex()
            .when(is_row, |this| this.flex_col())
            .child(self.render_gallery(is_row, cx))
            .child(
                div().flex_1().min_w_0().min_h_0().flex().flex_col().child(self.render_header(cx)).child(
                    div()
                        .id("theme-groups")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .children(groups)
                        .child(self.render_flags(cx)),
                ),
            )
    }
}

fn group(title: &'static str, cx: &App) -> Div {
    let colors = Colors::get(cx);
    let title = div()
        .pb_1()
        .border_b_1()
        .border_color(colors.border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(colors.secondary_text)
        .child(title);
    div().flex().flex_col().gap_2().child(title)
}

fn title(name: &str, theme: &UIThemeType) -> String {
    if theme.display_name.is_empty() { name.into() } else { theme.display_name.clone() }
}

fn choose_theme(name: &str, window: &mut Window, cx: &mut App) {
    let settings = Meta::from_iter([("app:theme".to_string(), name.into())]);
    submit(window, cx, move |client| client.rpc().set_config(&settings));
}

fn store_theme(name: &str, theme: &UIThemeType, window: &mut Window, cx: &mut App) {
    let request = UIThemeRequest { theme_name: name.into(), meta_map_type: without_empty(json!(theme)) };
    submit(window, cx, move |client| client.rpc().set_ui_theme(&request));
}

fn store_flag(id: &str, flag: &TabFlagType, window: &mut Window, cx: &mut App) {
    let request = FlagRequest { flag_id: id.into(), meta_map_type: without_empty(json!(flag)) };
    submit(window, cx, move |client| client.rpc().set_flag(&request));
}

/// A colour that is not set must stay unset: Wave has a default for it.
fn without_empty(object: Value) -> Meta {
    let Value::Object(mut object) = object else { return Meta::new() };
    object.retain(|_, value| value.as_str() != Some(""));
    object
}

/// The key for a new theme, from its name.
fn free_id(name: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let words = name.to_lowercase();
    let words: Vec<&str> =
        words.split(|char: char| !char.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let base = if words.is_empty() { "custom".to_string() } else { words.join("-") };
    let mut ids = std::iter::once(base.clone()).chain((2..).map(|number| format!("{base}-{number}")));
    ids.find(|id| !is_taken(id)).unwrap_or(base)
}

/// The keys of an object; none for a text that is none.
fn names(text: &str) -> HashSet<String> {
    serde_json::from_str::<Meta>(text)
        .map(|object| object.into_iter().map(|(name, _)| name).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wave_backend::rpc::UIThemeType;

    use super::{BUILT_IN_FLAGS, BUILT_IN_THEMES, free_id, without_empty};

    #[test]
    fn a_new_theme_never_replaces_another() {
        assert_eq!(free_id("Dracula Custom", |_| false), "dracula-custom");
        assert_eq!(free_id("  Můj — téma!", |_| false), "m-j-t-ma");
        assert_eq!(free_id("???", |_| false), "custom");
        assert_eq!(free_id("Nord", |id| matches!(id, "nord" | "nord-2")), "nord-3");
    }

    #[test]
    fn colours_that_are_not_set_are_not_stored() {
        let theme = UIThemeType { accent: "#fff".into(), display_order: 3.0, ..Default::default() };
        assert_eq!(
            serde_json::Value::Object(without_empty(json!(theme))),
            json!({ "accent": "#fff", "display:order": 3.0 })
        );
    }

    #[test]
    fn the_built_in_names_are_known() {
        assert!(BUILT_IN_THEMES.contains("dracula") && BUILT_IN_THEMES.contains("light-plus"));
        assert!(BUILT_IN_FLAGS.contains("red"));
    }
}
