//! A git repository: what changed, staging and committing, branches, the
//! remote, stashes and the history.

mod dialogs;
mod diff;
mod repository;
mod text;

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{VirtualListScrollHandle, v_virtual_list};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::{Value, json};
use wave_backend::Meta;
use wave_backend::rpc::{GitFileStatus, ProjectConfigRequest};

use self::dialogs::{Authenticate, Closed, Discard, backdrop};
use self::diff::{DiffEvent, DiffPanel};
use self::repository::{Repository, RepositoryEvent};
use self::text::{ago, letter, project_at, project_name};
use super::shared::connection::{Connection, ConnectionEvent};
use super::shared::notice::Notice;
use super::shared::path_picker::{PathPicker, PathPickerEvent, Place, hung};
use super::shared::picker::{Choice, Picker, PickerEvent};
use super::shared::{Seen, tooltip};
use crate::icons::icon;
use crate::pane::{BlockMeta, Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, call};
use crate::theme::Colors;

/// A line of the list. The changes and the history scroll as one.
#[derive(Clone, Copy)]
enum Row {
    Clean,
    Section {
        staged: bool,
        count: usize,
    },
    /// Its number in the status.
    File {
        staged: bool,
        at: usize,
    },
    History,
    Commit(usize),
    NoCommits,
    More,
}

impl Row {
    fn height(self) -> Pixels {
        px(match self {
            Self::Clean => 44.0,
            Self::Commit(_) => 40.0,
            Self::NoCommits => 32.0,
            Self::Section { .. } | Self::File { .. } | Self::History => 25.0,
            Self::More => 28.0,
        })
    }
}

/// Lies over the pane and has the keyboard.
enum Overlay {
    Path(Entity<PathPicker>),
    /// With what a choice stands for, and whether it is to be created.
    Branches(Entity<Picker>, Vec<(String, bool)>),
    Discard(Entity<Discard>),
    Authenticate(Entity<Authenticate>),
}

struct GitView {
    context: PaneContext,
    connection: Entity<Connection>,
    repository: Entity<Repository>,
    notice: Entity<Notice>,
    rows: Rc<Vec<Row>>,
    sizes: Rc<Vec<Size<Pixels>>>,
    scroll: VirtualListScrollHandle,
    message: Entity<TextareaState>,
    amend: bool,
    diff: Option<(Entity<DiffPanel>, Subscription)>,
    overlay: Option<(Overlay, Subscription)>,
    seen: Seen,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| GitView::new(context, window, cx))))
}

/// The folder a block is about. `git:root` is from older versions of Wave.
fn path_of(meta: &BlockMeta) -> &str {
    let mut paths = ["cmd:cwd", "file", "git:root"].map(|key| meta.text(key)).into_iter();
    paths.find(|path| !path.trim().is_empty()).unwrap_or("~")
}

impl EventEmitter<PaneEvent> for GitView {}

impl Focusable for GitView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match (&self.overlay, &self.diff) {
            (Some((overlay, _)), _) => overlay.focus_handle(cx),
            (None, Some((diff, _))) => diff.focus_handle(cx),
            (None, None) => self.focus.clone(),
        }
    }
}

impl Focusable for Overlay {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Path(picker) => picker.focus_handle(cx),
            Self::Branches(picker, _) => picker.focus_handle(cx),
            Self::Discard(dialog) => dialog.focus_handle(cx),
            Self::Authenticate(dialog) => dialog.focus_handle(cx),
        }
    }
}

impl PaneView for GitView {
    fn title(&self, _: &App) -> SharedString {
        "Git".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "code-branch".into()
    }

    fn header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let path = SharedString::from(self.repository.read(cx).path().to_string());
        let text = div()
            .id("git-path")
            .role(Role::Button)
            .aria_label(format!("Repository {path}"))
            .test_support()
            .truncate()
            .cursor_pointer()
            .text_color(colors.secondary_text)
            .hover(|style| style.text_color(colors.text))
            .child(path)
            .on_click(cx.listener(|this, _, window, cx| this.choose_path(window, cx)));
        Some(text.into_any_element())
    }

    fn actions(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let button = |id: &'static str, name: &'static str, title: &'static str| {
            Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(title).accessibility_label(title)
        };
        let is_bookmarked = self.bookmark(cx).is_some();
        let star = if is_bookmarked {
            button("bookmark", "star-fill", "Remove project bookmark")
        } else {
            button("bookmark", "star", "Bookmark folder as project")
        };
        let mut actions =
            vec![star.on_click(cx.listener(|this, _, _, cx| this.toggle_bookmark(cx))).into_any_element()];
        let repository = self.repository.read(cx);
        if repository.root().is_some() {
            let refresh = button("refresh", "arrows-rotate", "Refresh").disabled(repository.busy);
            let refresh = refresh.on_click(
                cx.listener(|this, _, _, cx| this.repository.update(cx, |repository, cx| repository.refresh(cx))),
            );
            actions.push(refresh.into_any_element());
        }
        actions
    }

    fn has_connection(&self, _: &App) -> bool {
        true
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if command != PaneCommand::Escape {
            return false;
        }
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        } else if self.diff.is_some() {
            self.close_diff(window, cx);
        } else {
            return false;
        }
        true
    }

    fn set_visible(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.seen.set_pane(visible);
        self.on_seen(cx);
    }
}

impl GitView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connection = Connection::new(&context, cx);
        let notice = cx.new(|_| Notice::default());
        let seen = Seen::new(window);
        let repository = cx.new(|cx| {
            let (client, path) = (context.client.clone(), path_of(context.meta.read(cx)).to_string());
            Repository::new(client, connection.clone(), path, seen.get(), notice.clone(), cx)
        });
        let message = cx.new(|cx| TextareaState::new(window, cx).rows(2).placeholder("Commit message…"));
        let events = vec![
            cx.subscribe_in(&connection, window, |this, _, event, window, cx| {
                match event {
                    ConnectionEvent::Switched => this.go_to_path(window, cx),
                    ConnectionEvent::Status => this.repository.update(cx, |repository, cx| repository.poll(cx)),
                }
                cx.notify();
            }),
            cx.observe_in(&context.meta, window, |this, meta, window, cx| {
                if this.repository.read(cx).path() != path_of(meta.read(cx)) {
                    this.go_to_path(window, cx);
                }
            }),
            cx.observe(&repository, |this, _, cx| {
                this.lay_out(cx);
                this.fill_branches(cx);
                // The buttons of the header too.
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }),
            cx.subscribe_in(&repository, window, |this, repository, event, window, cx| {
                let RepositoryEvent::Credentials { host, username, rejected } = event;
                let (repository, rejected) = (repository.clone(), *rejected);
                let (host, username) = (host.clone(), username.clone());
                let dialog = cx.new(|cx| Authenticate::new(repository, host, username, rejected, window, cx));
                let events = cx.subscribe_in(&dialog, window, |this, _, _: &Closed, window, cx| {
                    this.close_overlay(window, cx);
                });
                this.show(Overlay::Authenticate(dialog), events, window, cx);
            }),
            cx.subscribe_in(&message, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } if this.can_commit(cx) => this.commit(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    cx.emit(PaneEvent::Changed);
                }
            }),
            cx.observe_window_visibility(window, |this, _, window, cx| {
                this.seen.update_window(window);
                this.on_seen(cx);
            }),
        ];
        let mut this = Self {
            context,
            connection,
            repository,
            notice,
            rows: Rc::default(),
            sizes: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            message,
            amend: false,
            diff: None,
            overlay: None,
            seen,
            focus: cx.focus_handle(),
            _events: events,
        };
        this.lay_out(cx);
        this
    }

    fn on_seen(&mut self, cx: &mut Context<Self>) {
        let seen = self.seen.get();
        self.repository.update(cx, |repository, cx| repository.set_seen(seen, cx));
    }

    /// What was open is about the repository from before.
    fn go_to_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = path_of(self.context.meta.read(cx)).to_string();
        if !matches!(self.overlay, None | Some((Overlay::Path(_), _))) {
            self.close_overlay(window, cx);
        }
        if self.diff.is_some() {
            self.close_diff(window, cx);
        }
        self.repository.update(cx, |repository, cx| repository.go_to(path, cx));
        cx.emit(PaneEvent::Changed);
    }

    fn lay_out(&mut self, cx: &App) {
        let repository = self.repository.read(cx);
        let mut rows = Vec::new();
        let files = repository.files();
        for staged in [true, false] {
            let is_here = |file: &GitFileStatus| if staged { file.staged } else { file.unstaged };
            let here = files.iter().enumerate().filter(|(_, file)| is_here(file));
            let here: Vec<_> = here.map(|(at, _)| Row::File { staged, at }).collect();
            if !here.is_empty() {
                rows.push(Row::Section { staged, count: here.len() });
                rows.extend(here);
            }
        }
        if rows.is_empty() && repository.status.is_some() {
            rows.push(Row::Clean);
        }
        rows.push(Row::History);
        rows.extend((0..repository.commits.len()).map(Row::Commit));
        if repository.commits.is_empty() {
            rows.push(Row::NoCommits);
        } else if repository.has_more {
            rows.push(Row::More);
        }
        self.sizes = Rc::new(rows.iter().map(|row| size(px(0.0), row.height())).collect());
        self.rows = Rc::new(rows);
    }

    fn show(&mut self, overlay: Overlay, events: Subscription, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&overlay.focus_handle(cx), cx);
        self.overlay = Some((overlay, events));
        cx.notify();
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() {
            window.focus(&self.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn close_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff.take().is_some() {
            window.focus(&self.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn choose_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connection = self.connection.read(cx);
        let place = Place {
            route: Some(connection.route()),
            connection: connection.name().into(),
            folder: self.repository.read(cx).path().into(),
        };
        let client = self.context.client.clone();
        let picker = cx.new(|cx| PathPicker::new(client, place, true, "Git repository path…", window, cx));
        let events = cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            if let PathPickerEvent::Picked { path, .. } = event {
                // The keys a project of the connections panel sets too.
                let changes =
                    [("git:root", Value::Null), ("cmd:cwd", path.as_str().into()), ("file", path.as_str().into())];
                let changes: Meta = changes.into_iter().map(|(key, value)| (key.to_string(), value)).collect();
                this.context.meta.update(cx, |meta, cx| meta.set(changes, cx));
            }
            if !matches!(event, PathPickerEvent::Picked { browsing: true, .. }) {
                this.close_overlay(window, cx);
            }
        });
        self.show(Overlay::Path(picker), events, window, cx);
    }

    fn choose_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.repository.update(cx, |repository, cx| repository.refresh_branches(cx));
        let picker = cx.new(|cx| Picker::new("Switch or create branch…", window, cx));
        let events = cx.subscribe_in(&picker, window, |this, picker, event, window, cx| match event {
            PickerEvent::Text(_) => this.fill_branches(cx),
            PickerEvent::Complete(at) => {
                if let Some((Overlay::Branches(_, branches), _)) = &this.overlay
                    && let Some((name, _)) = branches.get(*at)
                {
                    let name = name.clone();
                    picker.update(cx, |picker, cx| picker.set_text(name, window, cx));
                }
            }
            PickerEvent::Picked(at) => {
                let Some((Overlay::Branches(_, branches), _)) = &this.overlay else { return };
                let Some((name, create)) = at.and_then(|at| branches.get(at)).cloned() else { return };
                this.close_overlay(window, cx);
                this.repository.update(cx, |repository, cx| repository.checkout(name, create, cx));
            }
            PickerEvent::Closed => this.close_overlay(window, cx),
        });
        self.show(Overlay::Branches(picker, Vec::new()), events, window, cx);
        self.fill_branches(cx);
    }

    /// The branches with the text in their names, and a new one called so.
    fn fill_branches(&mut self, cx: &mut Context<Self>) {
        let Some((Overlay::Branches(picker, targets), _)) = &mut self.overlay else { return };
        let text = picker.read(cx).text(cx).trim().to_string();
        let branches = &self.repository.read(cx).branches;
        let mut choices = Vec::new();
        targets.clear();
        for branch in branches {
            if let Some(matches) = matching(&branch.name, &text) {
                targets.push((branch.name.clone(), false));
                choices.push(Choice {
                    icon: "code-branch".into(),
                    label: branch.name.clone().into(),
                    matches,
                    current: branch.is_current,
                    ..Default::default()
                });
            }
        }
        if !text.is_empty() && !branches.iter().any(|branch| branch.name == text) {
            choices.push(Choice {
                icon: "plus".into(),
                label: format!("Create branch \"{text}\"").into(),
                ..Default::default()
            });
            targets.push((text, true));
        }
        picker.clone().update(cx, |picker, cx| picker.set_choices(choices, "No branches", cx));
    }

    fn open_diff(
        &mut self,
        files: Vec<GitFileStatus>,
        review: bool,
        staged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (meta, repository) = (self.context.meta.clone(), self.repository.clone());
        let panel = cx.new(|cx| DiffPanel::new(meta, repository, files, review, staged, cx));
        let events = cx.subscribe_in(&panel, window, |this, _, _: &DiffEvent, window, cx| this.close_diff(window, cx));
        window.focus(&panel.focus_handle(cx), cx);
        self.diff = Some((panel, events));
        cx.notify();
    }

    fn ask_discard(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        let dialog = cx.new(|cx| Discard::new(repository, path, cx));
        let events = cx.subscribe_in(&dialog, window, |this, _, _: &Closed, window, cx| this.close_overlay(window, cx));
        self.show(Overlay::Discard(dialog), events, window, cx);
    }

    fn staged_count(&self, cx: &App) -> usize {
        self.repository.read(cx).files().iter().filter(|file| file.staged).count()
    }

    fn can_commit(&self, cx: &App) -> bool {
        let has_message = !self.message.read(cx).value().trim().is_empty();
        !self.repository.read(cx).busy && (self.amend || (has_message && self.staged_count(cx) > 0))
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx).value().to_string();
        let amend = self.amend;
        let done = self.repository.update(cx, |repository, cx| repository.commit(message.clone(), amend, cx));
        cx.spawn_in(window, async move |this, cx| {
            if done.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    // Unless the next one is being written already.
                    if this.message.read(cx).value() == message.as_str() {
                        this.message.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    this.amend = false;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The name of the project this folder is.
    fn bookmark(&self, cx: &App) -> Option<String> {
        let home = std::env::home_dir().unwrap_or_default();
        let (config, connection) = (AppState::config(cx), self.connection.read(cx).name());
        let path = self.repository.read(cx).path();
        project_at(path, connection, &home.to_string_lossy(), &config.projects).cloned()
    }

    fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let existing = self.bookmark(cx);
        let config = AppState::config(cx);
        let path = self.repository.read(cx).path().to_string();
        let connection = self.connection.read(cx);
        let last = config.projects.values().map(|project| project.display_order).reduce(f64::max);
        let mut project = json!({ "path": path, "display:order": last.unwrap_or_default() + 1.0 });
        if !connection.is_local() {
            project["connection"] = connection.name().into();
        }
        let name = project_name(&path, &config.projects);
        let meta_map_type = project.as_object().cloned().unwrap_or_default().into_iter().collect();
        let done = call(&self.context.client, move |client| match existing {
            Some(name) => client.remove_project(&name),
            None => client.rpc().set_projects_config(&ProjectConfigRequest { name, meta_map_type }),
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                let _ = this.update(cx, |this, cx| {
                    this.notice.update(cx, |notice, cx| notice.failure(format!("Bookmark failed: {error}"), cx));
                });
            }
        })
        .detach();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let repository = self.repository.read(cx);
        let status = repository.status.clone().unwrap_or_default();
        let branch = match &repository.status {
            None => "…".to_string(),
            Some(status) if status.detached => format!("(detached {})", status.head),
            Some(status) => status.branch.clone(),
        };
        let distance: Vec<_> = [("↑", status.ahead), ("↓", status.behind)]
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(arrow, count)| format!("{arrow}{count}"))
            .collect();
        let title = format!("Switch branch (current: {branch})");
        let busy = repository.busy;
        let error = repository.error.clone();
        type Act = fn(&mut Repository, &mut Context<Repository>);
        let button = |id: &'static str, name: &'static str, title: SharedString, act: Act, cx: &mut Context<Self>| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon(name))
                .tooltip(title.clone())
                .accessibility_label(title)
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.repository.update(cx, act)))
        };
        let mut buttons = vec![
            button("fetch", "cloud-arrow-down", "Fetch".into(), |git, cx| git.sync("fetch", cx), cx),
            button("pull", "arrow-down", "Pull".into(), |git, cx| git.sync("pull", cx), cx),
            button("push", "arrow-up", "Push".into(), Repository::push, cx),
            button("stash", "box-archive", "Stash changes".into(), |git, cx| git.stash("push", cx), cx),
        ];
        if status.stash_count > 0 {
            let title = format!("Pop stash ({})", status.stash_count).into();
            buttons.push(button("pop-stash", "package-open", title, |git, cx| git.stash("pop", cx), cx));
        }
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .text_xs()
            .text_color(colors.secondary_text)
            .child(
                div()
                    .id("branch")
                    .role(Role::Button)
                    .aria_label(format!("Branch {branch}"))
                    .test_support()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(colors.border)
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.hover).text_color(colors.text))
                    .child(icon("code-branch").size_3().flex_none())
                    .child(div().min_w_0().truncate().child(branch))
                    .child(icon("caret-down").size_3().flex_none())
                    .tooltip(tooltip(title))
                    .on_click(cx.listener(|this, _, window, cx| this.choose_branch(window, cx))),
            )
            .when(!distance.is_empty(), |bar| {
                let distance = distance.join(" ");
                bar.child(
                    div()
                        .id("distance")
                        .role(Role::Status)
                        .aria_label(distance.clone())
                        .test_support()
                        .flex_none()
                        .px_1()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(distance),
                )
            })
            .children(error.map(|error| {
                div()
                    .id("stale")
                    .flex_none()
                    .child(icon("triangle-exclamation").size_3p5().text_color(colors.warning))
                    .tooltip(tooltip(format!("Auto-refresh failing — shown data may be stale: {error}")))
            }))
            .child(div().flex_1().min_w_2())
            .children(buttons)
    }

    fn render_section(&self, staged: bool, count: usize, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let link = |id: &'static str, label: &'static str, name: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(name)
                .test_support()
                .cursor_pointer()
                .hover(|style| style.text_color(colors.text))
                .child(label)
        };
        let (review, all, label, title) = if staged {
            ("review-staged", "unstage-all", "Unstage all", format!("STAGED ({count})"))
        } else {
            ("review-changes", "stage-all", "Stage all", format!("CHANGES ({count})"))
        };
        section(colors)
            .child(div().flex_1().child(title))
            .child(link(review, "Review", if staged { "Review staged" } else { "Review changes" }).on_click(
                cx.listener(move |this, _, window, cx| {
                    let files = this.repository.read(cx).files().iter();
                    let files = files.filter(|file| if staged { file.staged } else { file.unstaged });
                    this.open_diff(files.cloned().collect(), true, staged, window, cx);
                }),
            ))
            .child(link(all, label, label).on_click(cx.listener(move |this, _, _, cx| {
                this.repository.update(cx, |repository, cx| {
                    if staged { repository.unstage(Vec::new(), cx) } else { repository.stage(Vec::new(), cx) }
                });
            })))
    }

    fn render_file(&self, staged: bool, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let repository = self.repository.read(cx);
        let Some(file) = repository.files().get(at) else { return div().into_any_element() };
        let colors = Colors::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let letter = letter(file, staged, &colors);
        let name =
            if file.orig_path.is_empty() { file.path.clone() } else { format!("{} → {}", file.orig_path, file.path) };
        let count = |sign: &str, count: i64, color: Hsla| {
            (count > 0).then(|| div().text_color(color).child(format!("{sign}{count}")))
        };
        let group = SharedString::from(format!("file-{staged}-{at}"));
        let button = |id: &'static str, name: &'static str, title: &'static str| {
            Button::new(SharedString::from(format!("{id}-{staged}-{at}")))
                .ghost()
                .xsmall()
                .icon(icon(name))
                .tooltip(title)
                .accessibility_label(format!("{title} {}", file.path))
                .disabled(repository.busy)
        };
        let (discard, move_it) = (file.path.clone(), file.path.clone());
        let to_open = file.clone();
        div()
            .id(group.clone())
            .group(group.clone())
            .role(Role::Row)
            .aria_label(format!("{} {}", letter.title, file.path))
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .size_full()
            .px_3()
            .text_xs()
            .cursor_pointer()
            .hover(|style| style.bg(colors.hover))
            .child(
                div()
                    .id("letter")
                    .w_3()
                    .flex_none()
                    .font_family(mono.clone())
                    .font_weight(FontWeight::BOLD)
                    .text_color(letter.color)
                    .child(letter.letter)
                    .tooltip(tooltip(letter.title)),
            )
            .child(
                div()
                    .id("path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(name)
                    .tooltip(tooltip(format!("{} — double-click to view changes", file.path))),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_1()
                    .font_family(mono)
                    .when(file.binary, |counts| counts.text_color(colors.secondary_text).child("bin"))
                    .when(!file.binary, |counts| {
                        counts.children(count("+", file.added, colors.success)).children(count(
                            "-",
                            file.removed,
                            colors.error,
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap_1()
                    .opacity(0.0)
                    .group_hover(group, |style| style.opacity(1.0))
                    .when(!staged, |buttons| {
                        buttons.child(button("discard", "trash", "Discard changes").on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.ask_discard(discard.clone(), window, cx);
                            },
                        )))
                    })
                    .child({
                        let (name, title) = if staged { ("minus", "Unstage") } else { ("plus", "Stage") };
                        button("move", name, title).on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let paths = vec![move_it.clone()];
                            this.repository.update(cx, |repository, cx| {
                                if staged { repository.unstage(paths, cx) } else { repository.stage(paths, cx) }
                            });
                        }))
                    }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.open_diff(vec![to_open.clone()], false, staged, window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_history_header(&self, cx: &mut Context<Self>) -> Div {
        let colors = Colors::get(cx);
        let only_branch = self.repository.read(cx).only_branch;
        let choice = |id: &'static str, label: &'static str, is_on: bool, only: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(is_on)
                .test_support()
                .px_1p5()
                .rounded(px(3.0))
                .text_size(px(10.0))
                .cursor_pointer()
                .when(is_on, |choice| choice.bg(colors.accent).text_color(cx.theme().primary_foreground))
                .when(!is_on, |choice| choice.hover(|style| style.text_color(colors.text)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.repository.update(cx, |repository, cx| repository.set_only_branch(only, cx));
                }))
        };
        let all = choice("history-all", "All", !only_branch, false, cx);
        let branch = choice("history-branch", "Branch", only_branch, true, cx);
        section(colors).child(div().flex_1().child("HISTORY")).child(
            div()
                .flex()
                .gap_0p5()
                .p_0p5()
                .rounded(px(4.0))
                .bg(colors.hover)
                .child(all)
                .child(branch.tooltip(tooltip("Only commits unique to the current branch"))),
        )
    }

    fn render_commit(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(commit) = self.repository.read(cx).commits.get(at) else { return div().into_any_element() };
        let colors = Colors::get(cx);
        let when = ago(commit.ts, Timestamp::now().as_second());
        div()
            .id(("commit", at))
            .role(Role::Row)
            .aria_label(commit.subject.clone())
            .test_support()
            .flex()
            .flex_col()
            .justify_center()
            .size_full()
            .px_3()
            .text_xs()
            .hover(|style| style.bg(colors.hover))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(colors.accent)
                            .child(commit.hash.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(commit.subject.clone())),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_size(px(11.0))
                    .text_color(colors.secondary_text)
                    .child(div().min_w_0().truncate().child(commit.author.clone()))
                    .child("·")
                    .child(div().flex_none().child(when)),
            )
            .tooltip(tooltip(commit.subject.clone()))
            .into_any_element()
    }

    fn render_row(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let hint = |text: &'static str| {
            let hint = div().flex().items_center().size_full().px_3();
            hint.text_xs().italic().text_color(colors.secondary_text).child(text).into_any_element()
        };
        match row {
            Row::Clean => hint("No changes — working tree clean"),
            Row::Section { staged, count } => self.render_section(staged, count, cx).into_any_element(),
            Row::File { staged, at } => self.render_file(staged, at, cx),
            Row::History => self.render_history_header(cx).into_any_element(),
            Row::Commit(at) => self.render_commit(at, cx),
            Row::NoCommits if self.repository.read(cx).only_branch => hint("No commits unique to this branch"),
            Row::NoCommits => hint("No commits"),
            Row::More => div()
                .id("more")
                .role(Role::Button)
                .aria_label("Load more")
                .test_support()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .text_xs()
                .cursor_pointer()
                .text_color(colors.secondary_text)
                .hover(|style| style.text_color(colors.text))
                .child("Load more…")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.repository.update(cx, |repository, cx| repository.load_more(cx));
                }))
                .into_any_element(),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = Rc::clone(&self.rows);
        let render = move |this: &mut Self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>| {
            let height = |row: Row| div().w_full().h(row.height());
            range
                .filter_map(|at| rows.get(at).copied())
                .map(|row| height(row).child(this.render_row(row, cx)))
                .collect::<Vec<_>>()
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                v_virtual_list(cx.entity(), "changes", Rc::clone(&self.sizes), render)
                    .track_scroll(&self.scroll)
                    .size_full(),
            )
            .child(Scrollbar::vertical(&self.scroll))
    }

    fn render_commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let label = match self.staged_count(cx) {
            0 => "Commit".to_string(),
            count => format!("Commit ({count})"),
        };
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1p5()
            .p_2()
            .border_t_1()
            .border_color(colors.border)
            // Of the two keys the text field on macOS knows only Command.
            .when(cfg!(target_os = "macos"), |commit| {
                commit.capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let is_ctrl = event.keystroke.modifiers == Modifiers { control: true, ..Default::default() };
                    if is_ctrl && event.keystroke.key == "enter" && this.can_commit(cx) {
                        cx.stop_propagation();
                        this.commit(window, cx);
                    }
                }))
            })
            .child(Textarea::new(&self.message).small().text_xs().aria_label("Commit message"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(colors.secondary_text)
                    .child(Checkbox::new("amend").xsmall().label("Amend").checked(self.amend).on_change(cx.listener(
                        |this, amend: &bool, _, cx| {
                            this.amend = *amend;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("commit")
                            .primary()
                            .xsmall()
                            .label(label)
                            .disabled(!self.can_commit(cx))
                            .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx))),
                    ),
            )
    }

    fn render_missing(&self, why: &str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        centered(colors)
            .flex_col()
            .gap_2()
            .px_6()
            .text_center()
            .child(icon("code-branch").size_6().text_color(colors.secondary_text.opacity(0.4)))
            .child("No git repository found")
            .when(!why.is_empty(), |hint| hint.child(div().max_w_full().text_xs().opacity(0.6).child(why.to_string())))
            .child(Button::new("retry").link().xsmall().label("Retry").on_click(cx.listener(|this, _, _, cx| {
                this.repository.update(cx, |repository, cx| repository.refresh(cx));
            })))
    }
}

/// Where `text` is in `name`, as numbers of characters; none if it is not.
fn matching(name: &str, text: &str) -> Option<Vec<usize>> {
    let lower = |text: &str| text.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect::<Vec<_>>();
    let (name, text) = (lower(name), lower(text));
    if text.is_empty() {
        return Some(Vec::new());
    }
    let start = name.windows(text.len()).position(|part| part == text)?;
    Some((start..start + text.len()).collect())
}

fn section(colors: Colors) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .size_full()
        .px_3()
        .bg(colors.hover)
        .text_size(px(11.0))
        .text_color(colors.secondary_text)
}

fn centered(colors: Colors) -> Div {
    div().flex().items_center().justify_center().size_full().text_sm().text_color(colors.secondary_text)
}

impl Render for GitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let info = self.repository.read(cx).info.clone();
        let view = div().relative().size_full().flex().flex_col().track_focus(&self.focus);
        let view = match info {
            _ if !self.connection.read(cx).is_connected() => {
                view.child(centered(colors).child("Waiting for connection…"))
            }
            None => view.child(centered(colors).child("Loading…")),
            Some(info) if !info.is_repo => view.child(self.render_missing(&info.error_msg, cx)),
            Some(_) => view
                .child(self.render_toolbar(cx))
                .child(self.render_list(cx))
                .child(self.render_commit_box(cx))
                .children(self.diff.as_ref().map(|(diff, _)| diff.clone())),
        };
        view.child(self.notice.clone()).children(self.overlay.as_ref().map(|(overlay, _)| match overlay {
            Overlay::Path(picker) => hung(picker).into_any_element(),
            Overlay::Branches(picker, _) => {
                let frame = div().w(px(320.0)).max_w_full().max_h(px(360.0)).flex().flex_col();
                backdrop(frame.child(picker.clone())).into_any_element()
            }
            Overlay::Discard(dialog) => backdrop(dialog.clone()).into_any_element(),
            Overlay::Authenticate(dialog) => backdrop(dialog.clone()).into_any_element(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::matching;

    #[test]
    fn branches_match_by_a_part_of_their_name() {
        assert_eq!(matching("feat/Login", "log"), Some(vec![5, 6, 7]));
        assert_eq!(matching("main", ""), Some(vec![]));
        assert_eq!(matching("main", "maintenance"), None);
    }
}
