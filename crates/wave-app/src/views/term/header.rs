//! What the terminal shows in the pane's header: the shell's folder or the
//! command, and buttons for what is possible now.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Meta;
use wave_backend::rpc::{FetchSuggestionsData, ProjectConfigRequest, SuggestionType};

use super::{Activity, TerminalView, command, is_remote, projects};
use crate::aipanel::OpenPanels;
use crate::icons::{icon, spinner};
use crate::state::{AppState, call};
use crate::suggestions::{Chosen, Suggestions, SuggestionsEvent};
use crate::theme::Colors;

static CLAUDE: LazyLock<Arc<Image>> = LazyLock::new(|| {
    let picture = include_bytes!("../../../assets/claude-color.svg");
    Arc::new(Image::from_bytes(ImageFormat::Svg, picture.to_vec()))
});

/// How Wave's yellow buttons look, in every theme.
const YELLOW: u32 = 0xc4a000;
const HOVERED_YELLOW: u32 = 0xfce94f;

impl TerminalView {
    pub fn render_header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let row = div().flex_1().min_w_0().flex().items_center().gap_2();
        let switch = |name: &'static str, label: &'static str| {
            let button = Button::new("term-mode").ghost().xsmall().icon(icon(name)).tooltip(label);
            button.accessibility_label(label).on_click(cx.listener(|this, _, _, cx| _ = this.toggle_app(cx)))
        };
        if self.is_app(cx) {
            return Some(row.child(switch("square-terminal", "Switch back to Terminal")).into_any_element());
        }
        let row = row.when(self.has_app(cx), |row| row.child(switch("bolt", "Switch to Wave App")));
        if self.is_command(cx) {
            let command = command_line(self.context.meta.read(cx).all());
            let text = div().id("command").role(Role::Label).aria_label(command.clone()).truncate().child(command);
            return Some(row.child(text).children(self.render_result(cx)).into_any_element());
        }
        let folder = self.text(cx, "cmd:cwd");
        let row = row.when(!folder.is_empty(), |row| {
            let is_here = self.connection(cx).is_empty();
            let shown = if is_here { projects::tildify(&folder, &self.home) } else { folder };
            row.child(
                div()
                    .id("folder")
                    .role(Role::Button)
                    .aria_label(format!("Change folder: {shown}"))
                    .test_support()
                    .truncate()
                    .cursor_pointer()
                    .hover(|text| text.text_color(colors.text))
                    .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx)))
                    .child(shown),
            )
        });
        Some(row.into_any_element())
    }

    /// How the last run of a command ended.
    fn render_result(&self, cx: &App) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let result = |name: &str, color: Hsla, label: String| {
            let tooltip = label.clone();
            div()
                .id("command-result")
                .role(Role::Status)
                .aria_label(label)
                .test_support()
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(icon(name).size_3p5().text_color(color))
        };
        if self.is_restarting {
            let spinner = spinner("loader").size(rems(0.75)).color(colors.success);
            let label = "Restarting Command";
            return Some(
                div().id("command-result").role(Role::Status).aria_label(label).child(spinner).into_any_element(),
            );
        }
        let status = self.status.as_ref().filter(|status| status.shell_proc_status == "done")?;
        let shown = match status.shell_proc_exit_code {
            0 => result("check", colors.success, "Command Exited Successfully".into()),
            code => result("x", colors.error, format!("Exit Code: {code}")),
        };
        Some(shown.into_any_element())
    }

    fn render_resume(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let session = self.text(cx, "claude:sessionid");
        let is_active = self.shell.agent == Some("claude");
        if session.is_empty() || is_active || self.program_state() == "done" {
            return None;
        }
        let short: String = session.chars().take(8).collect();
        let hint = format!("Resume the Claude session this terminal last ran ({short})");
        Some(
            div()
                .id("resume-session")
                .role(Role::Button)
                .aria_label("Resume session")
                .test_support()
                .flex_none()
                .mr_1()
                .px(px(10.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(rgb(YELLOW))
                .hover(|button| button.bg(rgb(HOVERED_YELLOW)))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(gpui_kit::black())
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let (folder, now) = (this.text(cx, "claude:cwd"), this.text(cx, "cmd:cwd"));
                    this.terminal.send(command::resume_claude(&session, &folder, &now).into_bytes());
                    window.focus(&this.focus, cx);
                }))
                .child("Resume session"),
        )
    }

    pub fn render_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let colors = Colors::get(cx);
        let mut actions = Vec::new();
        if !self.is_app(cx) && !self.is_command(cx) {
            actions.extend(self.render_resume(cx).map(IntoElement::into_any_element));
        }
        let button = |id: &'static str, name: &str, label: SharedString| {
            Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(label.clone()).accessibility_label(label)
        };
        if self.is_shell(cx) && !self.text(cx, "cmd:cwd").is_empty() {
            let is_kept = self.project(cx).is_some();
            let label = if is_kept { "Remove project bookmark" } else { "Bookmark folder as project" };
            let star = button("bookmark", "star", label.into());
            let star = if is_kept { star.icon(icon("star").text_color(colors.warning)) } else { star };
            actions.push(star.on_click(cx.listener(|this, _, _, cx| this.toggle_project(cx))).into_any_element());
        }
        if OpenPanels::is_in(window, cx) {
            actions.push(self.render_integration(&colors));
        }
        let state = self.program_state();
        if self.is_app(cx) || !self.is_command(cx) && state != "done" {
            return actions;
        }
        let noun = if self.is_command(cx) { "Command" } else { "Shell" };
        let (name, label) = match state {
            "init" => ("play", format!("Click to Start {noun}")),
            "running" => ("rotate-cw", format!("{noun} Running. Click to Restart")),
            "done" => ("rotate-cw", format!("{noun} Exited. Click to Restart")),
            _ => return actions,
        };
        let restart = button("restart", name, label.into()).on_click(cx.listener(|this, _, window, cx| {
            this.restart(cx);
            window.focus(&this.focus, cx);
        }));
        actions.push(restart.into_any_element());
        actions
    }

    /// Whether Wave AI could run something here.
    fn render_integration(&self, colors: &Colors) -> AnyElement {
        let is_claude = self.shell.agent == Some("claude");
        let (color, label) = match self.shell.activity {
            None => (colors.grey_text, "No shell integration — Wave AI unable to run commands.".into()),
            Some(Activity::Ready) => (colors.accent, "Shell ready — Wave AI can run commands in this terminal.".into()),
            Some(Activity::Running) => {
                let command = self.shell.last_command.as_deref().unwrap_or_default();
                let label = match command::blocking(command, self.terminal.is_alternate()) {
                    Some(program) => format!("Wave AI integration disabled while you're inside {program}."),
                    None if is_claude => "Claude Code Detected".into(),
                    None => "Shell busy — Wave AI unable to run commands while another command is running.".into(),
                };
                (colors.warning, label)
            }
        };
        let sign = if is_claude {
            img(Arc::clone(&CLAUDE)).size(px(15.0)).into_any_element()
        } else {
            icon("sparkles").size_3p5().text_color(color).into_any_element()
        };
        let hint = SharedString::from(label);
        div()
            .id("shell-integration")
            .role(Role::Status)
            .aria_label(hint.clone())
            .test_support()
            .px_1()
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .child(sign)
            .into_any_element()
    }

    /// The home on the computer of the block.
    pub fn find_home(&self, cx: &mut Context<Self>) {
        let connection = self.connection(cx);
        let route = format!("conn:{connection}");
        let home = call(&self.context.client, move |client| {
            if !is_remote(&connection) {
                return Ok(std::env::home_dir().unwrap_or_default().to_string_lossy().into_owned());
            }
            Ok(client.rpc().route(&route).remote_get_info()?.home_dir)
        });
        cx.spawn(async move |this, cx| {
            // Not known while there is no connection; then paths stay long.
            let Ok(home) = home.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.home = home;
                cx.emit(crate::pane::PaneEvent::Changed);
            });
        })
        .detach();
    }

    /// The name of the project that the shell's folder is.
    fn project(&self, cx: &App) -> Option<String> {
        let config = AppState::config(cx);
        let (folder, connection) = (self.text(cx, "cmd:cwd"), self.connection(cx));
        projects::find(&config.projects, &folder, &connection, &self.home).map(str::to_string)
    }

    fn toggle_project(&self, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        if let Some(name) = self.project(cx) {
            return self.ask(cx, move |client| client.remove_project(&name));
        }
        let (folder, connection) = (self.text(cx, "cmd:cwd"), self.connection(cx));
        let (name, meta_map_type) = projects::entry(&config.projects, &folder, &connection, &self.home);
        let request = ProjectConfigRequest { name, meta_map_type };
        self.ask(cx, move |client| client.rpc().set_projects_config(&request));
    }

    /// Offers folders to go to, and goes on in the one that was chosen.
    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connection = self.connection(cx);
        let folder = self.text(cx, "cmd:cwd");
        let request = FetchSuggestionsData {
            suggestion_type: "file".into(),
            file_cwd: if folder.is_empty() { "~".into() } else { folder },
            file_connection: if connection.is_empty() { "local".into() } else { connection },
            ..Default::default()
        };
        let this = cx.weak_entity();
        let choose = move |suggestion: Option<&SuggestionType>, typed: &str, _: &mut Window, cx: &mut App| {
            let path = suggestion.map_or(typed, |suggestion| &suggestion.file_path);
            if !path.is_empty() {
                let _ = this.update(cx, |this, _| this.change_folder(path));
            }
            if suggestion.is_some_and(is_folder) { Chosen::Search(String::new()) } else { Chosen::Close }
        };
        let client = self.context.client.clone();
        let picker = cx.new(|cx| {
            Suggestions::new(client, request, "Change folder…", choose, window, cx).on_tab(|suggestion, _| {
                let end = if is_folder(suggestion) { "/" } else { "" };
                Some(format!("{}{end}", suggestion.file_name))
            })
        });
        let events = cx.subscribe_in(&picker, window, |this, _, event, window, cx| match event {
            SuggestionsEvent::Close => _ = this.close_overlay(window, cx),
        });
        self.picker = Some((picker, events));
        cx.notify();
    }
}

fn is_folder(suggestion: &SuggestionType) -> bool {
    suggestion.file_mimetype == "directory"
}

fn command_line(meta: &Meta) -> SharedString {
    let command = meta.get("cmd").and_then(|command| command.as_str()).unwrap_or_default();
    let arguments = meta.get("cmd:args").and_then(|arguments| arguments.as_array()).into_iter().flatten();
    let words = std::iter::once(command).chain(arguments.filter_map(|argument| argument.as_str()));
    words.collect::<Vec<_>>().join(" ").into()
}
