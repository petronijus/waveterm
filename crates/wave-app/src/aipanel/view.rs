//! What the panel looks like around its messages: the header, the input, and
//! the files for the next message.

use gpui_kit::base::TextSelection;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Textarea;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::HideAi;
use super::chat::{BUILDER_MAX_TOKENS, Chat, Status};
use super::files::{self, RemoteFile};
use super::messages::thumbnail;
use crate::files::DraggedFile;
use crate::icons::icon;
use crate::menu::Menu;
use crate::state::AppState;
use crate::theme::Colors;

const RADIUS: Pixels = px(10.0);
/// Below this the header has no room for the whole of its words.
const NARROW: f32 = 320.0;
const TOKENS: &[(i64, &str)] = if cfg!(debug_assertions) {
    &[(1024, "1k (Dev Testing)"), (4096, "4k"), (16384, "16k (Pro)"), (65536, "64k (Pro)")]
} else {
    &[(4096, "4k"), (16384, "16k (Pro)"), (65536, "64k (Pro)")]
};
const BUILDER_TOKENS: [(i64, &str); 2] = [(BUILDER_MAX_TOKENS, "24k"), (65536, "64k (Pro)")];

impl Chat {
    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle(cx), cx);
    }

    fn menu(&self, cx: &Context<Self>) -> Menu {
        let chat = cx.entity();
        let run = |run: fn(&mut Self, &mut Context<Self>)| {
            let chat = chat.clone();
            move |_: &mut Window, cx: &mut App| chat.update(cx, run)
        };
        let choices: &[_] = if self.is_builder() { &BUILDER_TOKENS } else { TOKENS };
        let tokens = choices.iter().fold(Menu::new(), |menu, &(tokens, label)| {
            let chat = chat.clone();
            menu.checked(label, self.max_tokens == tokens, move |_, cx| {
                chat.update(cx, |chat, cx| chat.set_max_tokens(tokens, cx));
            })
        });
        let menu = Menu::new()
            .item("New Chat", run(Self::new_chat))
            .separator()
            .submenu("Max Output Tokens", tokens)
            .separator()
            .item("Configure Modes", run(|_, cx| Self::open_configuration(cx)));
        if self.is_builder() {
            return menu;
        }
        menu.separator().item("Hide Wave AI", |window, cx| window.dispatch_action(Box::new(HideAi), cx))
    }

    fn render_header(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let access = self.has_widget_access;
        let label = if access { "Widget Access ON" } else { "Widget Access OFF" };
        let knob = div().absolute().top(px(4.0)).size_4().rounded_full().bg(white());
        let word = div().absolute().text_size(px(10.0)).font_semibold().line_height(px(24.0)).text_color(white());
        let switch = gpui_kit::base::Button::new("ai-access")
            .accessibility_label(label)
            .selected(access)
            .relative()
            .flex_none()
            .w(px(56.0))
            .h(px(24.0))
            .rounded_full()
            .cursor_pointer()
            .bg(if access { colors.accent } else { colors.text.opacity(0.2) })
            .child(if access { knob.right(px(4.0)) } else { knob.left(px(4.0)) })
            .child(if access { word.left(px(10.0)).child("ON") } else { word.right(px(8.0)).child("OFF") })
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_widget_access(!this.has_widget_access, cx);
                this.focus_input(window, cx);
            }));
        let more = Button::new("ai-menu")
            .ghost()
            .small()
            .icon(icon("ellipsis-vertical"))
            .tooltip("More options")
            .accessibility_label("More options")
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.menu(cx).show(event.position(), window, cx);
            }));
        div()
            .id("ai-header")
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .pl_3()
            .pr_1()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_semibold()
                    .whitespace_nowrap()
                    .child(icon("sparkles").size_4().text_color(colors.accent))
                    .child("Wave AI"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .whitespace_nowrap()
                    .when(!self.is_builder(), |controls| {
                        controls.child(if width < px(NARROW) { "Context" } else { "Widget Context" }).child(switch)
                    })
                    .child(more),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.menu(cx).show(event.position, window, cx);
                }),
            )
    }

    fn render_error(&self, error: SharedString, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        div()
            .flex_none()
            .mx_2()
            .mb_2()
            .pl_3()
            .pr_1()
            .py_2()
            .flex()
            .items_start()
            .gap_1()
            .border_l_4()
            .border_color(colors.error)
            .rounded_r(px(4.0))
            .bg(colors.error.opacity(0.12))
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1()
                    .child(
                        div()
                            .id("ai-error")
                            .w_full()
                            .max_h(px(100.0))
                            .overflow_y_scroll()
                            .child(gpui_kit::base::SelectableText::new("ai-error-text", error)),
                    )
                    .child(
                        Button::new("ai-error-new-chat")
                            .link()
                            .xsmall()
                            .label("New Chat")
                            .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))),
                    ),
            )
            .child(
                Button::new("ai-error-close")
                    .ghost()
                    .xsmall()
                    .icon(icon("xmark"))
                    .accessibility_label("Close error")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error = None;
                        cx.notify();
                    })),
            )
    }

    fn render_files(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let cards = self.files.iter().enumerate().map(|(at, file)| {
            let group = SharedString::from(format!("ai-file-{at}"));
            let small = || div().w_full().truncate().text_center().text_size(px(10.0));
            let remove = gpui_kit::base::Button::new(("ai-file-remove", at))
                .accessibility_label(format!("Remove {}", file.name))
                .absolute()
                .top(px(3.0))
                .right(px(3.0))
                .size_4()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(colors.error)
                .text_color(white())
                .cursor_pointer()
                .opacity(0.0)
                .group_hover(group.clone(), |remove| remove.opacity(1.0))
                .child(icon("xmark").size_2p5())
                .on_click(cx.listener(move |this, _, _, cx| this.detach(at, cx)));
            let name = file.name.clone();
            div()
                .id(("ai-file", at))
                .group(group)
                .relative()
                .flex_none()
                .w(px(84.0))
                .p_2()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .rounded(px(8.0))
                .bg(colors.hover)
                .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                .child(thumbnail(&file.name, &file.mime, file.preview(), cx))
                .child(small().child(files::short_name(&file.name).to_string()))
                .child(small().text_color(colors.grey_text).child(files::format_size(file.size())))
                .child(remove)
        });
        div()
            .id("ai-files")
            .flex_none()
            .p_2()
            .flex()
            .gap_2()
            .overflow_x_scroll()
            .border_t_1()
            .border_color(colors.border)
            .children(cards)
    }

    fn render_input(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let is_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let can_send = self.is_loaded && (self.has_input(cx) || !self.files.is_empty());
        let chat = cx.entity();
        let button = |id: &'static str, name: &str, label: &'static str, color: Hsla| {
            let icon = icon(name).size_4().text_color(color);
            Button::new(id).ghost().small().icon(icon).tooltip(label).accessibility_label(label)
        };
        let attach = button("ai-attach", "paperclip", "Attach files", colors.secondary_text)
            .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx)));
        let send = if self.is_busy() {
            button("ai-stop", "square", "Stop Response", colors.success).on_click(cx.listener(|this, _, window, cx| {
                this.stop(cx);
                this.focus_input(window, cx);
            }))
        } else {
            let color = if can_send { colors.accent } else { colors.grey_text };
            button("ai-send", "paper-plane", "Send message (Enter)", color)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        };
        div()
            .flex_none()
            .flex()
            .items_end()
            .border_t_1()
            .border_color(if is_focused { colors.accent.opacity(0.5) } else { colors.border })
            .child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&self.input)
                        .appearance(false)
                        .bordered(false)
                        .text_size(px(13.0))
                        .accessibility_id("ai-input")
                        .aria_label("Message for Wave AI")
                        .on_paste(move |item, _, cx| chat.update(cx, |chat, cx| chat.paste(item, cx))),
                ),
            )
            .child(div().flex_none().flex().flex_col().p_1().child(attach).child(send))
    }

    fn pick_files(&self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: None };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.attach(paths, cx);
                    this.focus_input(window, cx);
                });
            }
        })
        .detach();
    }

    /// Takes files and pictures from the clipboard, and leaves text to the
    /// input. A copied picture often comes with text, such as its address.
    fn paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let mut taken = false;
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(picture) => self.attach_picture(picture.clone(), cx),
                ClipboardEntry::ExternalPaths(paths) => self.attach(paths.paths().to_vec(), cx),
                ClipboardEntry::String(_) => continue,
            }
            taken = true;
        }
        taken
    }

    fn render_drop(cx: &App) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        div()
            .absolute()
            .inset_0()
            .p_2()
            .invisible()
            .group_drag_over::<ExternalPaths>("ai-chat", |overlay| overlay.visible())
            .group_drag_over::<DraggedFile>("ai-chat", |overlay| overlay.visible())
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(px(8.0))
                    .border_2()
                    .border_dashed()
                    .border_color(colors.accent)
                    .bg(colors.panel.opacity(0.85).blend(colors.accent.opacity(0.2)))
                    .text_color(colors.accent)
                    .child(icon("upload").size_8())
                    .child(div().text_lg().font_semibold().child("Drop files here"))
                    .child(div().text_sm().text_center().child("Images, PDFs, and text/code files supported")),
            )
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let has_modes = self.has_modes(cx);
        let knows_modes = self.modes.read(cx).configs().is_some();
        let width = px(super::fit(self.width, f32::from(window.viewport_size().width)));
        let is_focused = self.focus.contains_focused(window, cx);
        let border = self.borders[usize::from(is_focused)];
        let border = border.unwrap_or(if is_focused { colors.accent } else { transparent_black() });
        let is_empty = self.messages.is_empty() && self.status != Status::Submitted;
        let hint = match (self.messages.is_empty(), self.is_builder()) {
            (false, _) => "Continue...",
            (true, false) => "Ask Wave AI anything...",
            (true, true) => "What would you like to build...",
        };
        if self.hint != hint {
            self.hint = hint;
            self.input.update(cx, |input, cx| input.set_placeholder(hint, window, cx));
        }
        let body = match (knows_modes, has_modes) {
            (false, _) => Empty.into_any_element(),
            (true, false) => Self::render_no_modes(cx).into_any_element(),
            _ if is_empty && self.is_loaded && self.is_builder() => Self::render_builder_welcome(cx).into_any_element(),
            _ if is_empty && self.is_loaded => self.render_welcome(cx).into_any_element(),
            _ if is_empty => Empty.into_any_element(),
            _ => self.render_messages(cx).into_any_element(),
        };
        let messages = div()
            .id("ai-body")
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let selected = TextSelection::selected_text(window, cx);
                    let copy = if selected.is_empty() {
                        Menu::new()
                    } else {
                        Menu::new().item("Copy", move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(selected.clone()));
                        })
                    };
                    copy.section(this.menu(cx)).show(event.position, window, cx);
                }),
            )
            .child(body);
        div()
            .id("ai-chat")
            .key_context("WaveAi")
            .track_focus(&self.focus)
            .group("ai-chat")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(RADIUS)
            .bg(colors.panel)
            .border_2()
            .border_color(border)
            // A click beside the controls is for the input, unless it ended a
            // selection.
            .on_click(cx.listener(|this, _, window, cx| {
                if TextSelection::selected_text(window, cx).is_empty() {
                    this.focus_input(window, cx);
                }
            }))
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                let follows = AppState::config(cx).settings.app_focusfollowscursor == "on";
                if *hovered && follows && !this.focus.contains_focused(window, cx) {
                    this.focus_input(window, cx);
                }
            }))
            .when(has_modes, |chat| {
                chat.on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                    this.attach(paths.paths().to_vec(), cx);
                    this.focus_input(window, cx);
                }))
                .on_drop(cx.listener(|this, file: &DraggedFile, window, cx| {
                    let DraggedFile { uri, name, is_dir, .. } = file.clone();
                    this.attach_remote(RemoteFile { uri, name, is_directory: is_dir }, cx);
                    this.focus_input(window, cx);
                }))
            })
            .child(self.render_header(width, cx))
            .child(messages)
            .children(self.error.clone().map(|error| self.render_error(error, cx)))
            .when(has_modes && !self.files.is_empty(), |chat| chat.child(self.render_files(cx)))
            .when(has_modes, |chat| chat.child(self.render_input(window, cx)).child(Self::render_drop(cx)))
    }
}
