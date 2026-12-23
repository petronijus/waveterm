//! The quick tips: the most useful shortcuts and commands on one page.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::pane::{PaneContext, PaneEvent, PaneView};
use crate::theme::Colors;
use crate::webhost::follow_link;

const IS_MAC: bool = cfg!(target_os = "macos");

pub struct Tips {
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl Tips {
    pub fn new(_: &PaneContext, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), scroll: ScrollHandle::new() }
    }
}

impl EventEmitter<PaneEvent> for Tips {}

impl Focusable for Tips {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for Tips {
    fn title(&self, _: &App) -> SharedString {
        "Quick Tips".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "lightbulb".into()
    }
}

impl Render for Tips {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let link = |symbol: &str, label: &'static str, url: &'static str| {
            let row = div().id(label).test_support().role(Role::Link).aria_label(label);
            column().flex_row().child(
                row.w_full().flex().items_center().gap_3().p_3().rounded_md().cursor_pointer().map(|row| {
                    row.bg(black().opacity(0.15))
                        .hover(|style| style.bg(black().opacity(0.25)).text_color(Colors::get(cx).accent))
                        .child(symbol_box(symbol, cx))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if let Some(event) = follow_link(url, false, cx) {
                                cx.emit(event);
                            }
                        }))
                }),
            )
        };
        div()
            .id("tips")
            .test_support()
            .track_focus(&self.focus)
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_y_scroll()
            .px_1p5()
            .py_2p5()
            .flex()
            .flex_col()
            .gap_6()
            .child(section("Header Icons", cx).child(columns().children([
                with_symbol("maximize", "Magnify a Block", "Cmd:m", cx),
                with_symbol("laptop", "Connect to a remote server", "Cmd:g", cx),
                with_symbol("cog", "Block Settings", "", cx),
                with_symbol("xmark-large", "Close Block", "Cmd:w", cx),
            ])))
            .child(section("Important Keybindings", cx).child(columns().gap_y_6().children(shortcuts(cx))))
            .child(section("wsh commands", cx).child(columns().gap_4().children([
                command("wsh view", "[filename|url]", "Preview files, directories, or web URLs", cx),
                command("wsh edit", "[filename]", "Edit config and code files", cx),
            ])))
            .child(section("More Tips", cx).children([
                tip("computer-mouse", "Tabs", "Right click any tab to change backgrounds or rename.", cx),
                tip("cog", "Web View", "Right click the header of a web view to set your homepage", cx),
                tip("cog", "Terminal", "Right click the header of a terminal to set its theme and font size", cx),
            ]))
            .child(section("Need More Help?", cx).child(columns().gap_2().children([
                link("sliders", "Configuration Options", "https://docs.waveterm.dev/config"),
                link("keyboard", "All Keybindings", "https://docs.waveterm.dev/keybindings"),
                link("book", "Full Documentation", "https://docs.waveterm.dev"),
            ])))
    }
}

fn shortcuts(cx: &App) -> Vec<Div> {
    let main = if IS_MAC { "Cmd" } else { "Alt" };
    let groups: [(String, [(&str, &str); 3]); 4] = [
        (
            "Main Keybindings".into(),
            [("New Tab", "Cmd:t"), ("New Terminal Block", "Cmd:n"), ("Open Wave AI Panel", "Cmd:Shift:a")],
        ),
        (
            format!("Tab Switching ({main})"),
            [("Switch To Nth Tab", "Cmd:Digit"), ("Previous Tab", "Cmd:["), ("Next Tab", "Cmd:]")],
        ),
        (
            "Block Navigation (Ctrl-Shift)".into(),
            [
                ("Navigate Between Blocks", "Ctrl:Shift:Arrows"),
                ("Focus Nth Block", "Ctrl:Shift:Digit"),
                ("Focus Wave AI", "Ctrl:Shift:0"),
            ],
        ),
        (
            "Split Blocks".into(),
            [("Split Right", "Cmd:d"), ("Split Below", "Cmd:Shift:d"), ("Split in Direction", "Ctrl:Shift:s + Arrows")],
        ),
    ];
    let accent = Colors::get(cx).accent;
    let group = |(title, tips): (String, [(&'static str, &'static str); 3])| {
        let title = div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(accent).child(title.to_uppercase());
        column()
            .flex_col()
            .gap_1p5()
            .child(title)
            .children(tips.map(|(label, chord)| row(cx).flex_col().gap_1().child(label).child(keys(chord, cx))))
    };
    groups.into_iter().map(group).collect()
}

/// As many beside each other as there is room for.
fn columns() -> Div {
    div().w_full().flex().flex_wrap().gap_3()
}

fn column() -> Div {
    div().flex().flex_1().min_w(px(230.0))
}

fn row(cx: &App) -> Div {
    let hover = Colors::get(cx).hover;
    div().flex().p_2().rounded_md().hover(move |style| style.bg(hover))
}

fn section(title: &'static str, cx: &App) -> Div {
    let colors = Colors::get(cx);
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_4()
        .p_5()
        .rounded_lg()
        .border_1()
        .border_color(colors.border)
        .bg(linear_gradient(
            135.0,
            linear_color_stop(colors.hover, 0.0),
            linear_color_stop(colors.hover.opacity(0.0), 1.0),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_xl()
                .font_weight(FontWeight::BOLD)
                .child(div().w_1().h_6().rounded_full().bg(colors.accent))
                .child(title),
        )
}

fn symbol_box(name: &str, cx: &App) -> Div {
    let colors = Colors::get(cx);
    div()
        .flex_none()
        .size_8()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.hover)
        .text_color(colors.secondary_text)
        .child(icon(name).size_4())
}

fn with_symbol(symbol: &str, label: &'static str, chord: &'static str, cx: &App) -> Div {
    let text = div().flex().flex_col().flex_1().min_w_0().gap_1().child(label);
    let text = text.when(!chord.is_empty(), |text| text.child(keys(chord, cx)));
    column().child(row(cx).w_full().items_center().gap_3().child(symbol_box(symbol, cx)).child(text))
}

fn tip(symbol: &str, about: &'static str, text: &'static str, cx: &App) -> Div {
    let whole = StyledText::new(format!("{about} - {text}")).with_highlights([(
        0..about.len(),
        HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() },
    )]);
    row(cx).items_center().gap_3().child(symbol_box(symbol, cx)).child(div().flex_1().min_w_0().child(whole))
}

fn command(name: &'static str, arguments: &'static str, about: &'static str, cx: &App) -> Div {
    let colors = Colors::get(cx);
    let line = div()
        .flex()
        .flex_wrap()
        .gap_1p5()
        .text_sm()
        .font_family(cx.theme().mono_font_family.clone())
        .child(div().text_color(colors.secondary_text).child(">"))
        .child(div().text_color(colors.accent).font_weight(FontWeight::SEMIBOLD).child(name))
        .child(div().text_color(colors.grey_text).child(arguments));
    column()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded_lg()
        .bg(black().opacity(0.15))
        .border_1()
        .border_color(colors.accent.opacity(0.3))
        .child(line)
        .child(div().text_sm().text_color(colors.secondary_text).child(about))
}

/// Of Wave's name for a shortcut, such as `Ctrl:Shift:s + Arrows`.
fn keys(chord: &str, cx: &App) -> Div {
    let colors = Colors::get(cx);
    let cap = |text: SharedString| {
        div()
            .px_2()
            .py_0p5()
            .rounded(px(3.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.highlight.opacity(0.35))
            .font_family(cx.theme().mono_font_family.clone())
            .text_xs()
            .whitespace_nowrap()
            .child(text)
    };
    let mut line = div().flex().flex_wrap().items_center().gap_1();
    for (index, part) in chord.split('+').enumerate() {
        if index > 0 {
            line = line.child(div().mx_1().text_color(colors.secondary_text).child("+"));
        }
        line = line.children(caps(part.trim()).into_iter().map(cap));
    }
    line
}

fn caps(chord: &str) -> Vec<SharedString> {
    let caps = chord.split(':').flat_map(|key| match key {
        "Cmd" if IS_MAC => vec!["⌘ Cmd".into()],
        "Cmd" => vec!["Alt".into()],
        "Ctrl" => vec!["^ Ctrl".into()],
        "Shift" => vec!["⇧ Shift".into()],
        "Arrows" => ["←", "→", "↑", "↓"].map(SharedString::from).into(),
        "Digit" => vec!["Number (1-9)".into()],
        key => vec![key.to_uppercase().into()],
    });
    caps.collect()
}

#[cfg(test)]
mod tests {
    use super::{IS_MAC, caps};

    #[test]
    fn chords_are_drawn_as_keys() {
        assert_eq!(caps("Ctrl:Shift:Arrows"), ["^ Ctrl", "⇧ Shift", "←", "→", "↑", "↓"]);
        assert_eq!(caps("Cmd:["), [if IS_MAC { "⌘ Cmd" } else { "Alt" }, "["]);
        assert_eq!(caps("Cmd:t")[1], "T");
    }
}
