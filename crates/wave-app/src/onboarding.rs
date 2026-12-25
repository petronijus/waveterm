//! What a new user sees first: a welcome, and a tour of four features. The
//! store remembers that they saw it, as Wave's does.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{Client as Stored, CommandSetMetaData};
use wave_backend::{Client, Meta, ORef};

use crate::icons::icon;
use crate::keys;
use crate::state::{AppState, call};
use crate::theme::Colors;

/// Wave's own number for this tour, so that the store says the same as after
/// Wave's.
const TOUR: &str = "v0.14.6";
const LAST_TOUR: &str = "onboarding:lastversion";
const WIDTH: f32 = 800.0;
const PAGE_HEIGHT: f32 = 400.0;

/// One of its kind for the app, not for every window.
struct Offered;

impl Global for Offered {}

/// Welcomes a new user in the first window that asks. Does nothing for others.
pub fn offer(client: &Client, window: &mut Window, cx: &mut App) {
    // The checks start in an empty home, which is always new. The one that is
    // about the welcome asks for it.
    let is_checked = cfg!(feature = "driver") && std::env::var_os("GPUI_KIT_DRIVER").is_some();
    if cx.has_global::<Offered>() || is_checked && std::env::var_os("WAVETERM_NEXT_WELCOME").is_none() {
        return;
    }
    cx.set_global(Offered);
    let asked = call(client, |client| client.service::<Stored>("client", "GetClientData", "", json!([])));
    window
        .spawn(cx, async move |cx| match asked.await {
            Ok(stored) if stored.tos_agreed == 0 => {
                let _ = cx.update(|window, cx| show(stored.oid, window, cx));
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "whether the user is new is not known"),
        })
        .detach();
}

fn show(stored: String, window: &mut Window, cx: &mut App) {
    let tour = cx.new(|cx| Tour { stored, page: None, focus: cx.focus_handle() });
    keys::set_enabled(false, cx);
    cx.observe_release(&tour, |_, cx| keys::set_enabled(true, cx)).detach();
    tour.focus_handle(cx).focus(window, cx);
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(WIDTH)).centered().close_button(false).overlay_closable(false).keyboard(false).child(tour.clone())
    });
}

struct Tour {
    /// The client's name in the store.
    stored: String,
    /// None is the welcome.
    page: Option<usize>,
    focus: FocusHandle,
}

struct Page {
    title: &'static str,
    intro: &'static str,
    points: &'static [(&'static str, &'static str)],
    outro: &'static str,
    picture: fn(&App) -> Div,
}

const AI_POINTS: &[(&str, &str)] = &[
    (
        "key",
        "Bring your own API keys (OpenAI, Claude, Gemini, and more) or run local models with Ollama, LM Studio, and \
         other OpenAI-compatible providers. Add a model in the AI panel's mode settings to get started.",
    ),
    ("sparkles", "Toggle the Wave AI panel with the AI button in the header"),
    #[cfg(target_os = "macos")]
    ("keyboard", "Or press Cmd+Shift+A to quickly toggle it"),
    #[cfg(not(target_os = "macos"))]
    ("keyboard", "Or press Alt+Shift+A to quickly toggle it"),
];

const MAGNIFY_POINTS: &[(&str, &str)] = &[
    #[cfg(target_os = "macos")]
    ("keyboard", "Press Cmd+M to magnify a block, and Cmd+M again to put it back"),
    #[cfg(not(target_os = "macos"))]
    ("keyboard", "Press Alt+M to magnify a block, and Alt+M again to put it back"),
    ("maximize", "Or click the magnify icon in the block's header"),
];

const PAGES: [Page; 4] = [
    Page {
        title: "Wave AI",
        intro: "Wave AI is your terminal assistant with context. It can read your terminal output, analyze \
                    widgets, read and write files, and help you solve problems faster.",
        points: AI_POINTS,
        outro: "",
        picture: chat,
    },
    Page {
        title: "Durable SSH Sessions",
        intro: "Close your laptop, switch networks, restart Wave: your remote sessions keep running.",
        points: &[
            ("link", "Shell state, running programs, and terminal history are all preserved"),
            ("arrows-rotate", "Sessions automatically reconnect when your connection is restored"),
            ("box", "Buffered output streams back in, never miss a line"),
        ],
        outro: "All the persistence of tmux, built into your terminal. Look for the shield icon to enable \
                    durability on any SSH session.",
        picture: session,
    },
    Page {
        title: "Magnify Blocks",
        intro: "Magnify any block to focus on what matters. Expand terminals, editors, and previews for a better \
                    view.",
        points: MAGNIFY_POINTS,
        outro: "",
        picture: layout,
    },
    Page {
        title: "Viewing/Editing Files",
        intro: "Wave can preview markdown, images, and video files on both local and remote machines.",
        points: &[
            ("eye", "Use wsh view [filename] to preview files in Wave's graphical viewer"),
            ("pen-to-square", "Use wsh edit [filename] to open config files or code files in Wave's graphical editor"),
        ],
        outro: "These commands work on both local and remote machines, so you can view and edit files wherever \
                    they are.",
        picture: files,
    },
];

impl Tour {
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = ORef::new("client", &self.stored);
        AppState::backend(cx, |backend| {
            // It also fills the first tab with Wave's starter layout.
            backend.run("remember the welcome", |client| {
                client.service::<Value>("client", "AgreeTos", "", json!([])).map(drop)
            });
            backend.run("remember the tour", move |wavesrv| {
                let meta = Meta::from_iter([(LAST_TOUR.into(), TOUR.into())]);
                wavesrv.rpc().set_meta(&CommandSetMetaData { oref: client, meta })
            });
        });
        self.turn(Some(0), window, cx);
    }

    fn turn(&mut self, page: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Some(page) if page >= PAGES.len() => window.close_dialog(cx),
            page => self.page = page,
        }
        cx.notify();
    }

    fn render_welcome(cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_5()
            .py_8()
            .child(icon("terminal").size_12().text_color(colors.accent))
            .child(div().text_2xl().child("Welcome to Wave Terminal"))
            .child(div().max_w(px(400.0)).text_center().text_color(colors.secondary_text).child(
                "Terminals, files, web pages and an assistant side by side. Usage data is off, and you need no account.",
            ))
            .child(
                Button::new("welcome-continue")
                    .label("Continue")
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.begin(window, cx))),
            )
    }

    fn render_page(index: usize, cx: &mut Context<Self>) -> Div {
        let page = &PAGES[index];
        let colors = Colors::get(cx);
        let points = page.points.iter().map(|(name, text)| {
            div()
                .flex()
                .gap_3()
                .child(icon(name).small().flex_shrink_0().mt_0p5().text_color(colors.accent))
                .child(div().flex_1().min_w_0().child(*text))
        });
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap_4()
            .text_color(colors.secondary_text)
            .child(page.intro)
            .children(points)
            .when(!page.outro.is_empty(), |this| this.child(page.outro));
        let picture = (page.picture)(cx)
            .w(px(330.0))
            .h(px(280.0))
            .flex_shrink_0()
            .p_3()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(colors.border)
            .bg(colors.background)
            .text_sm();
        let is_last = index + 1 == PAGES.len();
        let side = || div().flex_1().flex().items_center().gap_2();
        let footer =
            div()
                .flex()
                .items_center()
                .child(
                    side()
                        .when(index > 0, |this| {
                            this.child(Button::new("tour-previous").label("Prev").ghost().small().on_click(
                                cx.listener(move |this, _, window, cx| this.turn(Some(index - 1), window, cx)),
                            ))
                        })
                        .child(div().text_sm().text_color(colors.grey_text).child(format!(
                            "{} of {}",
                            index + 1,
                            PAGES.len()
                        ))),
                )
                .child(
                    Button::new("tour-next")
                        .label(if is_last { "Get Started" } else { "Next" })
                        .primary()
                        .on_click(cx.listener(move |this, _, window, cx| this.turn(Some(index + 1), window, cx))),
                )
                .child(side().justify_end().when(!is_last, |this| {
                    this.child(
                        Button::new("tour-skip")
                            .label("Skip Feature Tour")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| this.turn(Some(PAGES.len()), window, cx))),
                    )
                }));
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(div().text_2xl().child(page.title))
            .child(div().min_h(px(PAGE_HEIGHT - 60.0)).flex().items_center().gap_6().child(text).child(picture))
            .child(footer)
    }
}

impl Focusable for Tour {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Tour {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.page {
            None => Self::render_welcome(cx),
            Some(index) => Self::render_page(index, cx),
        };
        div().track_focus(&self.focus).text_sm().child(content)
    }
}

fn chat(cx: &App) -> Div {
    let colors = Colors::get(cx);
    let radius = cx.theme().radius_lg;
    let own = |text: &'static str| {
        div().flex().justify_end().child(div().px_3().py_2().rounded(radius).bg(colors.accent_background).child(text))
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(own("Why does my build fail?"))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(colors.grey_text)
                .child(icon("check").small().text_color(colors.success))
                .child("Read the terminal"),
        )
        .child("The linker cannot find libssl. Install the development package, then build again.")
        .child(own("Do it for me"))
}

fn session(cx: &App) -> Div {
    let colors = Colors::get(cx);
    div()
        .flex()
        .flex_col()
        .gap_2()
        .font_family(cx.theme().mono_font_family.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon("shield").small().text_color(colors.accent))
                .child("user@server"),
        )
        .child("$ tail -f deploy.log")
        .child("Building image")
        .child("Pushing layers")
        .child(div().text_color(colors.warning).child("Connection lost"))
        .child(div().text_color(colors.success).child("Reconnected"))
        .child("Rolling out 3 of 3")
        .child("Deployed")
}

fn layout(cx: &App) -> Div {
    let colors = Colors::get(cx);
    let radius = cx.theme().radius;
    let block = move |name: &str| {
        div()
            .flex_1()
            .min_h_0()
            .rounded(radius)
            .border_1()
            .border_color(colors.border)
            .p_2()
            .text_color(colors.grey_text)
            .child(icon(name).small())
    };
    let column = || div().flex_1().flex().flex_col().gap_2();
    div()
        .relative()
        .flex()
        .gap_2()
        .child(column().child(block("terminal")))
        .child(column().child(block("chart-line")).child(block("globe")).child(block("folder")))
        .child(
            div()
                .absolute()
                .inset_8()
                .rounded(radius)
                .border_1()
                .border_color(colors.accent)
                .bg(colors.modal)
                .shadow_lg()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().flex().justify_between().child(icon("terminal").small()).child(icon("maximize").small()))
                .child(div().font_family(cx.theme().mono_font_family.clone()).child("$ make test")),
        )
}

fn files(cx: &App) -> Div {
    let colors = Colors::get(cx);
    let command = |command: &'static str, name: &'static str, file: &'static str| {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().font_family(cx.theme().mono_font_family.clone()).child(command))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(colors.border)
                    .child(icon(name).small().text_color(colors.accent))
                    .child(file),
            )
    };
    div().flex().flex_col().gap_4().child(command("$ wsh edit ~/.bashrc", "file-lines", "~/.bashrc")).child(command(
        "$ wsh view ~/logo.png",
        "image",
        "~/logo.png",
    ))
}
