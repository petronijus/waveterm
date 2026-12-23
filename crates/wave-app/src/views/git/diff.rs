//! The changes in one file, or in several one after the other, over the rest
//! of the pane. Every piece can be staged on its own.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{Diff, DiffFile, DiffHunkSeparator, DiffMode, DiffState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Meta;
use wave_backend::rpc::GitFileStatus;

use super::repository::Repository;
use super::text::{Hunk, extension, hunks};
use crate::icons::icon;
use crate::pane::BlockMeta;
use crate::theme::Colors;
use crate::views::shared::tooltip;

/// Whether the block shows diffs in one column, which it does unless told
/// otherwise. In the settings, no and nothing said look the same.
const INLINE: &str = "editor:inlinediff";

pub enum DiffEvent {
    Closed,
}

enum Content {
    Loading,
    /// Nothing to show, and why.
    Nothing(SharedString),
    Hunks(Vec<Hunk>),
}

pub struct DiffPanel {
    meta: Entity<BlockMeta>,
    repository: Entity<Repository>,
    files: Vec<GitFileStatus>,
    at: usize,
    /// Steps through several files.
    review: bool,
    staged: bool,
    content: Content,
    state: Entity<DiffState>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _repository: Subscription,
}

impl EventEmitter<DiffEvent> for DiffPanel {}

impl Focusable for DiffPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DiffPanel {
    /// `files` are not empty.
    pub fn new(
        meta: Entity<BlockMeta>,
        repository: Entity<Repository>,
        files: Vec<GitFileStatus>,
        review: bool,
        staged: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_split = meta.read(cx).get(INLINE) == Some(false);
        let mode = if is_split { DiffMode::Split } else { DiffMode::Unified };
        let state = cx.new(|cx| DiffState::new([], cx).with_mode(mode));
        // The buttons wait while git is at work.
        let observed = cx.observe(&repository, |_, _, cx| cx.notify());
        let mut this = Self {
            meta,
            repository,
            files,
            at: 0,
            review,
            staged,
            content: Content::Loading,
            state,
            focus: cx.focus_handle(),
            _load: None,
            _repository: observed,
        };
        this.load(false, cx);
        this
    }

    fn file(&self) -> &GitFileStatus {
        &self.files[self.at]
    }

    /// `again` after a piece was staged: the rest stays in sight meanwhile,
    /// and an empty rest closes the panel.
    fn load(&mut self, again: bool, cx: &mut Context<Self>) {
        if !again {
            self.content = Content::Loading;
        }
        let diff = self.repository.read(cx).diff(self.file(), self.staged, cx);
        let extension = extension(&self.file().path);
        self._load = Some(cx.spawn(async move |this, cx| {
            let diff = diff.await;
            // A big file takes a while, which nobody should notice.
            let content = cx.background_spawn(async move {
                match diff {
                    Err(error) => (Content::Nothing(format!("Error: {error}").into()), Vec::new()),
                    Ok(diff) if diff.binary => (Content::Nothing("Binary file — no text diff".into()), Vec::new()),
                    Ok(diff) => {
                        let hunks = hunks(&diff.diff, &extension);
                        let patches: String = hunks.iter().map(|hunk| hunk.patch.as_str()).collect();
                        match DiffFile::parse(&patches) {
                            _ if hunks.is_empty() => (Content::Nothing("No changes".into()), Vec::new()),
                            Ok(files) => (Content::Hunks(hunks), files),
                            Err(error) => (Content::Nothing(format!("Error: {}", error.message()).into()), Vec::new()),
                        }
                    }
                }
            });
            let (content, files) = content.await;
            let _ = this.update(cx, |this, cx| {
                if again && !this.review && files.is_empty() {
                    cx.emit(DiffEvent::Closed);
                    return;
                }
                this.content = content;
                this.state.update(cx, |state, cx| state.set_files(files, cx));
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        let inline = self.state.read(cx).mode() == DiffMode::Split;
        let mode = if inline { DiffMode::Unified } else { DiffMode::Split };
        self.state.update(cx, |state, cx| state.set_mode(mode, cx));
        self.meta.update(cx, |meta, cx| meta.set(Meta::from_iter([(INLINE.to_string(), inline.into())]), cx));
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(at) = self.at.checked_add_signed(by).filter(|at| self.review && *at < self.files.len()) {
            self.at = at;
            self.load(false, cx);
        }
    }

    fn apply(&mut self, hunk: usize, cx: &mut Context<Self>) {
        let (path, unstage) = (self.file().path.clone(), self.staged);
        let done = self.repository.update(cx, |repository, cx| repository.apply_hunk(path, hunk, unstage, cx));
        let at = self.at;
        cx.spawn(async move |this, cx| {
            if done.await {
                let _ = this.update(cx, |this, cx| {
                    if this.at == at {
                        this.load(true, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let shift = event.keystroke.modifiers.shift;
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(DiffEvent::Closed),
            "f7" => self.step(if shift { -1 } else { 1 }, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let path = SharedString::from(self.file().path.clone());
        let step = |id: &'static str, name: &'static str, title: &'static str, enabled: bool| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon(name))
                .tooltip(title)
                .accessibility_label(title)
                .disabled(!enabled)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .text_xs()
            .when(self.review, |bar| {
                let position = format!("{}/{}", self.at + 1, self.files.len());
                let previous = step("previous-file", "chevron-left", "Previous file (Shift+F7)", self.at > 0);
                let next = step("next-file", "chevron-right", "Next file (F7)", self.at + 1 < self.files.len());
                bar.child(previous.on_click(cx.listener(|this, _, _, cx| this.step(-1, cx))))
                    .child(next.on_click(cx.listener(|this, _, _, cx| this.step(1, cx))))
                    .child(
                        div()
                            .id("position")
                            .role(Role::Status)
                            .aria_label(format!("File {position}"))
                            .test_support()
                            .flex_none()
                            .text_color(colors.secondary_text)
                            .child(position),
                    )
            })
            .child(icon("file-lines").size_3p5().flex_none().text_color(colors.secondary_text))
            .child(
                div()
                    .id("diff-path")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(colors.text)
                    .child(path.clone())
                    .tooltip(tooltip(path)),
            )
            .child({
                let is_split = self.state.read(cx).mode() == DiffMode::Split;
                let (name, title) =
                    if is_split { ("rows-2", "Show inline") } else { ("columns-2", "Show side by side") };
                step("diff-mode", name, title, true).on_click(cx.listener(|this, _, _, cx| this.toggle_mode(cx)))
            })
            .child({
                let title = if self.review { "Exit review (Esc)" } else { "Close diff (Esc)" };
                step("close-diff", "xmark", title, true).on_click(cx.listener(|_, _, _, cx| cx.emit(DiffEvent::Closed)))
            })
    }

    fn render_hunks(&self, hunks: &[Hunk], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        // A new file is staged as a whole, and a conflict when it is solved.
        let can_stage = !self.file().untracked && !hunks.iter().any(|hunk| hunk.combined);
        let headers: Vec<SharedString> = hunks.iter().map(|hunk| hunk.header.clone().into()).collect();
        let (staged, busy) = (self.staged, self.repository.read(cx).busy);
        let this = cx.weak_entity();
        Diff::new(&self.state)
            .hunk_separator(DiffHunkSeparator::Simple)
            .render_header(move |file, _, _| {
                // The files are called by the number of their hunk, see `hunks`.
                let number = file.path().split('.').next().and_then(|number| number.parse::<usize>().ok());
                let at = number.unwrap_or_default();
                let (label, name) = if staged { ("Unstage", "minus") } else { ("Stage", "plus") };
                let this = this.clone();
                let header = headers.get(at).cloned().unwrap_or_default();
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_size(px(11.0))
                    .text_color(colors.secondary_text)
                    .child(div().flex_1().min_w_0().truncate().child(header))
                    .when(can_stage, |row| {
                        row.child(
                            Button::new(("apply-hunk", at))
                                .ghost()
                                .xsmall()
                                .icon(icon(name))
                                .label(label)
                                .accessibility_label(format!("{label} hunk {}", at + 1))
                                .tooltip(if staged { "Unstage this hunk" } else { "Stage this hunk" })
                                .disabled(busy)
                                .on_click(move |_, _, cx| {
                                    let _ = this.update(cx, |this, cx| this.apply(at, cx));
                                }),
                        )
                    })
            })
            .size_full()
    }
}

impl Render for DiffPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let hint = |text: SharedString| div().p_3().text_xs().text_color(colors.secondary_text).child(text);
        let content = match &self.content {
            Content::Loading => hint("Loading…".into()).into_any_element(),
            Content::Nothing(why) => hint(why.clone()).italic().into_any_element(),
            Content::Hunks(hunks) => self.render_hunks(hunks, cx).into_any_element(),
        };
        div()
            .id("diff")
            .role(Role::Group)
            .aria_label(format!("Changes in {}", self.file().path))
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .bg(colors.panel)
            .child(self.render_bar(cx))
            .child(div().flex_1().min_h_0().child(content))
    }
}
