//! The messages of a chat as rows of a list, and the menu of modes above them.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::SelectableText;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::{Part, SentFile};

use super::chat::{Chat, Shown, Status};
use super::{files, modes};
use crate::icons::icon;
use crate::theme::Colors;

const SIZE: Pixels = px(14.0);
const NO_TOOLS: &str = "Warning: This custom mode was configured without the \"tools\" capability in the \
    \"ai:capabilities\" array. Without tool support, Wave AI will not be able to interact with widgets or files.";

/// What stands below an answer that is still coming.
#[derive(Debug, PartialEq)]
enum Thinking<'a> {
    Approvals,
    /// With the last paragraph of what the model thinks aloud.
    Aloud(&'a str),
    Silent,
}

fn thinking(parts: &[Part]) -> Option<Thinking<'_>> {
    if Chat::waits_for_approval(parts) {
        return Some(Thinking::Approvals);
    }
    match parts.last() {
        Some(Part::Reasoning(text)) => Some(Thinking::Aloud(text.rsplit("\n\n").next().unwrap_or_default())),
        Some(Part::Text(text)) if !text.is_empty() => None,
        _ => Some(Thinking::Silent),
    }
}

#[derive(Debug, PartialEq)]
enum Group {
    Text(usize),
    Tools(Range<usize>),
}

/// What of a message is shown: its texts, and between them neighbouring tools
/// together. Tools of two rounds are neighbours when nothing was said between.
fn groups(parts: &[Part]) -> Vec<Group> {
    let mut groups = Vec::new();
    for (at, part) in parts.iter().enumerate() {
        match (part, groups.last_mut()) {
            (Part::Text(_), _) => groups.push(Group::Text(at)),
            (Part::ToolUse(_) | Part::ToolProgress(_), Some(Group::Tools(tools))) => tools.end = at + 1,
            (Part::ToolUse(_) | Part::ToolProgress(_), _) => groups.push(Group::Tools(at..at + 1)),
            _ => {}
        }
    }
    groups
}

impl Chat {
    pub fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chat = cx.entity();
        let list = StyleRefinement::default().pl_2().pr_3().pt_2().pb_2();
        MessageScroller::new("ai-messages", self.scroller.clone(), move |index, window, cx| {
            chat.update(cx, |chat, cx| chat.render_row(index, window, cx))
        })
        .with_list_style(list)
        .with_row_style(StyleRefinement::default().pb_4())
    }

    fn render_row(&self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = index.checked_sub(1) else { return self.render_modes(true, cx).into_any_element() };
        let Some(shown) = self.messages.get(index) else {
            return div().px_2().child(render_thinking(&Thinking::Silent, cx)).into_any_element();
        };
        let is_last = index + 1 == self.messages.len();
        if shown.reply.message.from_user {
            self.render_question(index, shown, cx).into_any_element()
        } else {
            self.render_answer(index, shown, is_last && self.status == Status::Streaming, cx).into_any_element()
        }
    }

    fn render_question(&self, index: usize, shown: &Shown, cx: &App) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let parts = &shown.reply.message.parts;
        let texts: Vec<_> = parts
            .iter()
            .enumerate()
            .filter_map(|(at, part)| match part {
                Part::Text(text) => {
                    Some(SelectableText::new(("ai-question", index * 100 + at), text.clone()).in_paint_order())
                }
                _ => None,
            })
            .collect();
        let files: Vec<_> = parts
            .iter()
            .zip(&shown.pictures)
            .filter_map(|(part, picture)| match part {
                Part::File(file) => Some((file, picture.clone())),
                _ => None,
            })
            .enumerate()
            .map(|(at, (file, picture))| render_sent(at, file, picture, cx))
            .collect();
        let has_text = !texts.is_empty();
        div().flex().justify_end().text_size(SIZE).child(
            div()
                .ml(px(50.0))
                .min_w_0()
                .p_2()
                .rounded(px(8.0))
                .bg(colors.hover)
                .children(texts)
                .when(!has_text, |bubble| bubble.child("(no text content)"))
                .when(!files.is_empty(), |bubble| {
                    let strip = div().id(("ai-sent", index)).flex().gap_2().overflow_x_scroll().children(files);
                    bubble.child(div().mt_2().pt_2().border_t_1().border_color(colors.border).child(strip))
                }),
        )
    }

    fn render_answer(
        &self,
        index: usize,
        shown: &Shown,
        streaming: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let parts = &shown.reply.message.parts;
        let groups = groups(parts);
        let is_empty = groups.is_empty();
        let mut content = Vec::new();
        for group in groups {
            match group {
                Group::Text(at) => content.extend(shown.texts[at].clone().map(IntoElement::into_any_element)),
                Group::Tools(tools) => content.extend(self.render_tools(parts, tools, streaming, cx)),
            }
        }
        let thinking = streaming.then(|| thinking(parts)).flatten();
        div()
            .w_full()
            .min_w_0()
            .px_2()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(SIZE)
            .children(content)
            .when(is_empty && !streaming, |answer| answer.child("(no text content)"))
            .children(thinking.map(|thinking| render_thinking(&thinking, cx)))
            .when(!streaming && !is_empty, |answer| answer.child(self.render_feedback(index, shown, cx)))
    }

    fn render_feedback(&self, index: usize, shown: &Shown, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let button = |good: bool, name: &str, label: &'static str| {
            let chosen = shown.feedback == Some(good);
            Button::new((if good { "ai-good" } else { "ai-bad" }, index))
                .ghost()
                .xsmall()
                .icon(icon(name).text_color(if chosen { colors.accent } else { colors.secondary_text }))
                .tooltip(label)
                .accessibility_label(label)
                .aria_selected(chosen)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(shown) = this.messages.get_mut(index) {
                        shown.feedback = (shown.feedback != Some(good)).then_some(good);
                        cx.notify();
                    }
                }))
        };
        let text = shown.reply.message.text();
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .child(button(true, "thumbs-up", "Good Response"))
            .child(button(false, "thumbs-down", "Bad Response"))
            .when(!text.trim().is_empty(), |row| {
                let copy = Clipboard::new(("ai-copy", index)).value(text);
                row.child(copy.tooltip("Copy Message").accessibility_label("Copy Message"))
            })
    }

    /// The button with the mode in use, and the list it opens.
    pub fn render_modes(&self, has_begun: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let config = self.modes.read(cx).configs().and_then(|configs| configs.get(&self.mode));
        let (name, picture) = match config {
            Some(config) => (modes::display_name(config), modes::icon(config).to_string()),
            None => (format!("Invalid ({})", self.mode), "circle-question".into()),
        };
        let knows_tools = config.is_none_or(|config| config.ai_capabilities.iter().any(|known| known == "tools"));
        let trigger = Button::new("ai-mode")
            .outline()
            .xsmall()
            .tooltip(format!("AI Mode: {name}"))
            .accessibility_label(format!("AI Mode: {name}"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(11.0))
                    .text_color(colors.secondary_text)
                    .child(icon(&picture).size_3())
                    .child(name)
                    .child(icon("chevron-down").size_2p5()),
            );
        let chat = cx.entity();
        let list = Popover::new("ai-modes")
            .trigger(trigger)
            .p_0()
            .content(move |_, _, cx| render_mode_list(&chat, has_begun, cx));
        div().flex().flex_col().items_start().child(list).when(self.has_widget_access && !knows_tools, |modes| {
            modes.child(
                div()
                    .id("ai-no-tools")
                    .mt_1()
                    .ml_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(10.0))
                    .text_color(colors.warning)
                    .child(icon("triangle-exclamation").size_3())
                    .child("No Tools Support")
                    .tooltip(|window, cx| {
                        Tooltip::element(|_, _| div().max_w(px(320.0)).child(NO_TOOLS)).build(window, cx)
                    }),
            )
        })
    }
}

fn render_mode_list(chat: &Entity<Chat>, has_begun: bool, cx: &mut Context<PopoverState>) -> AnyElement {
    let colors = Colors::get(cx);
    let (current, configs) = {
        let chat = chat.read(cx);
        (chat.mode.clone(), chat.modes.read(cx).configs().cloned().unwrap_or_default())
    };
    let row = |id: ElementId, label: String, usable: bool| {
        gpui_kit::base::Button::new(id)
            .accessibility_label(label)
            .disabled(!usable)
            .w_full()
            .px_3()
            .py_1()
            .flex()
            .flex_col()
            .items_start()
            .gap_0p5()
            .line_height(relative(1.4))
            .text_color(if usable { colors.secondary_text } else { colors.grey_text })
            .when(usable, |row| row.cursor_pointer().hover(|row| row.bg(colors.hover)))
    };
    let line = || div().w_full().flex().items_center().gap_2().text_sm();
    let rule = || div().my_1().h(px(1.0)).bg(colors.border);
    let mut list = div().py_1().min_w(px(280.0)).max_w(px(360.0)).flex().flex_col();
    for (at, section) in modes::sections(&configs, &current, has_begun).into_iter().enumerate() {
        list = list.when(at > 0, |list| list.child(rule())).when(has_begun, |list| {
            let title = div().text_center().text_size(px(10.0)).text_color(colors.secondary_text);
            let hint = div().text_center().text_size(px(11.0)).text_color(colors.error);
            list.child(title.pt_1().pb_1().child(section.title.to_uppercase()))
                .when(!section.usable, |list| list.child(hint.pb_1().child("(Start a New Chat to Switch)")))
        });
        for mode in section.modes {
            let config = &configs[mode];
            let (name, is_current) = (modes::display_name(config), mode == current);
            let head = line()
                .child(icon(modes::icon(config)).size_3p5())
                .child(div().flex_1().when(is_current, |name| name.font_bold()).child(name.clone()))
                .when(is_current, |line| line.child(icon("check").size_3p5()));
            let description = config.display_description.lines().map(|line| div().child(line.to_string()));
            let (chat, mode) = (chat.clone(), mode.to_string());
            let entry = row(SharedString::from(format!("mode-{mode}")).into(), name, section.usable)
                .child(head)
                .child(div().pl(px(22.0)).text_xs().text_color(colors.grey_text).children(description))
                .on_click(cx.listener(move |popover, _, window, cx| {
                    chat.update(cx, |chat, cx| chat.set_mode(&mode, cx));
                    popover.dismiss(window, cx);
                    window.focus(&chat.focus_handle(cx), cx);
                }));
            list = list.child(entry);
        }
    }
    let action = |id: &'static str, name: &str, label: &'static str| {
        row(id.into(), label.into(), true).child(line().child(icon(name).size_3p5()).child(label))
    };
    let new_chat = {
        let chat = chat.clone();
        cx.listener(move |popover: &mut PopoverState, _: &ClickEvent, window, cx| {
            chat.update(cx, |chat, cx| chat.new_chat(cx));
            popover.dismiss(window, cx);
            window.focus(&chat.focus_handle(cx), cx);
        })
    };
    let configure = {
        let chat = chat.clone();
        cx.listener(move |popover: &mut PopoverState, _: &ClickEvent, window, cx| {
            chat.update(cx, |_, cx| Chat::open_configuration(cx));
            popover.dismiss(window, cx);
        })
    };
    list.child(rule())
        .child(action("mode-new-chat", "plus", "New Chat").on_click(new_chat))
        .child(action("mode-configure", "gear", "Configure Modes").on_click(configure))
        .into_any_element()
}

fn render_thinking(thinking: &Thinking<'_>, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::get(cx);
    let (sign, message) = match thinking {
        Thinking::Approvals => {
            (icon("clock").size_4().text_color(colors.warning).into_any_element(), "Waiting for Tool Approvals...")
        }
        Thinking::Aloud(_) => (dots(colors.text).into_any_element(), "AI is thinking..."),
        Thinking::Silent => (dots(colors.text).into_any_element(), ""),
    };
    let aloud = match thinking {
        Thinking::Aloud(text) => Some(SharedString::from((*text).to_string())),
        _ => None,
    };
    let line = px(20.0);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .h(line)
                .flex()
                .items_center()
                .gap_2()
                .child(sign)
                .child(div().text_sm().text_color(colors.secondary_text).child(message)),
        )
        // In a box that keeps its height; of a longer text the end.
        .children(aloud.map(|text| {
            div()
                .h(line * 3.0)
                .pl_9()
                .max_w(px(600.0))
                .overflow_hidden()
                .flex()
                .flex_col()
                .justify_end()
                .text_sm()
                .line_height(line)
                .text_color(colors.grey_text)
                .child(div().flex_none().w_full().min_h_full().child(text))
        }))
}

fn dots(color: Hsla) -> impl IntoElement {
    let dot = || div().size(px(8.0)).rounded_full().bg(color);
    let pulse = Animation::new(Duration::from_secs(2)).repeat().with_easing(pulsating_between(0.4, 1.0));
    div().flex().items_center().gap_1().children([dot(), dot(), dot()]).with_animation(
        "ai-dots",
        pulse,
        |dots, opacity| dots.opacity(opacity),
    )
}

/// A picture or an icon, for a file.
pub fn thumbnail(name: &str, mime: &str, picture: Option<Arc<Image>>, cx: &App) -> Div {
    let colors = Colors::get(cx);
    let frame = div().size_12().flex_none().flex().items_center().justify_center().rounded(px(4.0)).overflow_hidden();
    match picture {
        Some(picture) => frame.child(img(picture).size_full().object_fit(ObjectFit::Cover)),
        None => {
            let sign = icon(files::icon(name, mime)).size_5().text_color(colors.secondary_text);
            frame.bg(colors.hover).child(sign)
        }
    }
}

fn render_sent(at: usize, file: &SentFile, picture: Option<Arc<Image>>, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::get(cx);
    let name = SharedString::from(if file.name.is_empty() { "File" } else { &file.name }.to_string());
    let whole = name.clone();
    div()
        .id(("ai-sent-file", at))
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
        .flex_none()
        .w(px(80.0))
        .p_2()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .rounded(px(8.0))
        .bg(colors.hover)
        .child(thumbnail(&name, &file.mime, picture, cx))
        .child(
            div()
                .w_full()
                .truncate()
                .text_center()
                .text_size(px(10.0))
                .text_color(colors.secondary_text)
                .child(files::short_name(&name).to_string()),
        )
}

#[cfg(test)]
mod tests {
    use wave_backend::{Part, ToolUse};

    use super::{Group, Thinking, groups, thinking};

    fn text(text: &str) -> Part {
        Part::Text(text.into())
    }

    fn tool(approval: &str) -> Part {
        Part::ToolUse(ToolUse { approval: approval.into(), ..ToolUse::default() })
    }

    #[test]
    fn neighbouring_tools_are_one_group() {
        let parts = [Part::Hidden, text("a"), tool(""), Part::Hidden, tool(""), text("b"), tool("")];
        let expected = [Group::Text(1), Group::Tools(2..5), Group::Text(5), Group::Tools(6..7)];
        assert_eq!(groups(&parts), expected);
        assert!(groups(&[Part::Hidden, Part::Reasoning("a".into())]).is_empty());
    }

    #[test]
    fn an_answer_says_what_it_is_waiting_for() {
        assert_eq!(thinking(&[]), Some(Thinking::Silent));
        assert_eq!(thinking(&[text("a")]), None);
        assert_eq!(thinking(&[text("a"), Part::Hidden]), Some(Thinking::Silent));
        assert_eq!(thinking(&[Part::Reasoning("one\n\ntwo\nthree".into())]), Some(Thinking::Aloud("two\nthree")));
        assert_eq!(thinking(&[tool("needs-approval"), text("a")]), Some(Thinking::Approvals));
        assert_eq!(thinking(&[tool("user-approved")]), Some(Thinking::Silent));
    }
}
