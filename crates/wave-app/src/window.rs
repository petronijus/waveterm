//! A window: one workspace of Wave's store with its tabs, of which one is
//! shown, between the panel of Wave AI and the widgets.
//!
//! The store is the truth. What the user does shows at once and goes to the
//! store; what comes back from there, or from another program, is followed.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::base::TextSelection;
use gpui_kit::component::{ActiveTheme as _, TitleBar, WindowExt as _, input};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use wave_backend::rpc::{CommandSetMetaData, Tab, Workspace};
use wave_backend::{Client, Meta, ORef, Request};

use crate::aipanel::{AiEvent, AiPanel, FocusAi, HideAi, NewChat, OpenPanels};
use crate::backend::read_tab;
use crate::badges::Badges;
use crate::connections::{self, Prompts, ServerNotice};
use crate::dialogs::{self, Question};
use crate::keys::{self, Command, RunCommand};
use crate::layout::Direction;
use crate::menu::{self, Menu};
use crate::pane::Placement;
use crate::sidebar::Sidebar;
use crate::state::{AppEvent, AppState, ObjectUpdate, call};
use crate::syncmenu::SyncMenu;
use crate::tab::{CoverPanes, OpenBlock, TabEvent, TabView, frame};
use crate::tabbar::Bar;
use crate::updater::UpdateBanner;
use crate::windows::{self, Stored, change};
use crate::workspaces::Switcher;
use crate::{Copy, Paste, appmenu, background, flight, notify, onboarding, tabbar, theme, webhost};

const WIDGETS: &str = "layout:widgetsvisible";
/// How long a badge stays when the user comes to look at it, and when it
/// appears while they already do.
const SEEN_AFTER_SWITCH: Duration = Duration::from_millis(500);
const SEEN: Duration = Duration::from_secs(3);

/// Stands in for the windows when there is no `wavesrv`.
pub struct Problem(pub SharedString);

impl Render for Problem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(TitleBar::new().child(div().text_xs().child(crate::package::NAME)))
            .child(
                div()
                    .id("problem")
                    .role(Role::Alert)
                    .aria_label(self.0.clone())
                    .test_support()
                    .p_4()
                    .child(self.0.clone()),
            )
    }
}

/// Unless the settings say how many tabs keep their panes.
const CACHED_TABS: usize = 10;
/// At the tabs that could not go yet.
const LOOK_AGAIN: Duration = Duration::from_secs(5 * 60);

/// A tab that was shown: its panes stay when another one is.
struct OpenTab {
    id: String,
    view: Entity<TabView>,
    hidden: Option<Instant>,
    _client: Task<()>,
    _events: [Subscription; 2],
}

pub struct AppWindow {
    id: SharedString,
    client: Client,
    workspace: Workspace,
    tabs: HashMap<String, Tab>,
    open: Vec<OpenTab>,
    /// The tab whose panes are drawn, or are being read.
    shown: String,
    /// Changes of this window that the store does not have yet. Until then it
    /// reports an older active tab, or an older order.
    changing: usize,
    pub(crate) bar: Bar,
    pub(crate) switcher: Entity<Switcher>,
    pub(crate) sync: Entity<SyncMenu>,
    ai: Entity<AiPanel>,
    sidebar: Entity<Sidebar>,
    pub(crate) update: Entity<UpdateBanner>,
    server_notice: Entity<ServerNotice>,
    prompts: Entity<Prompts>,
    /// Wave AI has the keyboard.
    is_ai_active: bool,
    /// Something lies over the panes, so their native views are hidden.
    is_covered: bool,
    /// A popup of the widgets does.
    has_popup: bool,
    problem: Option<SharedString>,
    seen: Option<(String, Task<()>)>,
    _place: Option<Task<()>>,
    _eviction: Option<Task<()>>,
    _events: Vec<Subscription>,
}

impl AppWindow {
    pub fn new(client: Client, stored: Stored, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Stored { window: object, workspace, tabs } = stored;
        let id: SharedString = object.oid.into();
        let this = cx.weak_entity();
        let switcher = cx.new(|cx| Switcher::new(this, cx));
        let window_view = cx.weak_entity();
        let sync = cx.new(|cx| SyncMenu::new(window_view, cx));
        let mut events = vec![
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| match event {
                AppEvent::Object(update) => this.on_update(update, window, cx),
                AppEvent::Config => this.on_config(window, cx),
                _ => {}
            }),
            cx.observe_window_bounds(window, Self::on_moved),
            cx.observe_window_activation(window, Self::on_activation),
            cx.observe(&switcher, |_, _, cx| cx.notify()),
            cx.observe(&sync, |_, _, cx| cx.notify()),
        ];
        if let Some(badges) = Badges::entity(cx) {
            events.push(cx.observe_in(&badges, window, |this, _, window, cx| {
                this.look_at_badges(SEEN, window, cx);
                cx.notify();
            }));
        }
        window.set_window_title(crate::package::NAME);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            // The answer may have to wait for the user.
            let view = view.clone();
            window.defer(cx, move |window, cx| {
                let _ = view.update(cx, |view, cx| view.close(window, cx));
            });
            false
        });
        let ai = cx.new(|cx| AiPanel::new(window, cx));
        events.push(cx.subscribe_in(&ai, window, Self::on_ai));
        events.push(cx.observe_in(&ai, window, |_, ai, window, cx| {
            let is_open = ai.read(cx).is_open(cx);
            OpenPanels::set(is_open, window, cx);
            cx.notify();
        }));
        events.push(cx.on_release_in(window, |_, window, cx| OpenPanels::set(false, window, cx)));
        let sidebar = cx.new(|cx| {
            let mut sidebar = Sidebar::new(window, cx);
            sidebar.set_workspace(workspace.oid.clone(), cx);
            sidebar
        });
        let prompts = cx.new(|cx| Prompts::new(window, cx));
        events.push(cx.observe(&prompts, |_, _, cx| cx.notify()));
        let active = workspace.active_tab_id.clone();
        let mut this = Self {
            id,
            client,
            workspace,
            tabs: tabs.into_iter().map(|tab| (tab.oid.clone(), tab)).collect(),
            open: Vec::new(),
            shown: String::new(),
            changing: 0,
            bar: Bar::default(),
            switcher,
            sync,
            ai,
            sidebar,
            update: cx.new(|cx| UpdateBanner::new(window, cx)),
            server_notice: cx.new(ServerNotice::new),
            prompts,
            is_ai_active: false,
            is_covered: false,
            has_popup: false,
            problem: None,
            seen: None,
            _place: None,
            _eviction: None,
            _events: events,
        };
        this.present(&active, window, cx);
        this
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.get(id)
    }

    /// The tab that is shown.
    pub fn active_tab(&self) -> &str {
        &self.shown
    }

    /// The panes of a tab, when it is open.
    pub fn view(&self, tab: &str) -> Option<Entity<TabView>> {
        self.open.iter().find(|open| open.id == tab).map(|open| open.view.clone())
    }

    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.open.iter().any(|open| self.has_unsaved_in(&open.id, cx))
    }

    pub(crate) fn has_unsaved_in(&self, tab: &str, cx: &App) -> bool {
        self.view(tab).is_some_and(|view| view.read(cx).has_unsaved(cx)) || self.ai.read(cx).has_unsaved(tab, cx)
    }

    pub fn ask_block(
        &mut self,
        block: &str,
        command: &str,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Request> {
        self.open.iter().try_fold(request, |request, open| {
            open.view.update(cx, |view, cx| view.ask_block(block, command, request, window, cx))
        })
    }

    /// What the window shows of the store.
    pub fn objects(&self, names: &mut Vec<ORef>, cx: &App) {
        names.push(ORef::new("workspace", &self.workspace.oid));
        names.extend(self.workspace.tab_ids.iter().map(|tab| ORef::new("tab", tab)));
        for open in &self.open {
            open.view.read(cx).objects(names);
        }
    }

    // ── what the store says ──────────────────────────────────────────────

    fn on_update(&mut self, update: &ObjectUpdate, window: &mut Window, cx: &mut Context<Self>) {
        match &*update.otype {
            "workspace" if *update.oid == self.workspace.oid => {
                if let Ok(workspace) = Workspace::deserialize(&*update.value) {
                    self.follow(workspace, window, cx);
                }
            }
            "tab" if self.workspace.tab_ids.iter().any(|tab| *tab == *update.oid) => {
                if let Ok(tab) = Tab::deserialize(&*update.value) {
                    self.tabs.insert(tab.oid.clone(), tab);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn follow(&mut self, stored: Workspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing > 0 {
            // Only what this window is not changing itself. The rest is read
            // when its changes are done.
            self.workspace.name = stored.name;
            (self.workspace.icon, self.workspace.color) = (stored.icon, stored.color);
            self.workspace.meta = stored.meta;
            return cx.notify();
        }
        self.workspace = stored;
        let known = &self.workspace.tab_ids;
        self.tabs.retain(|id, _| known.contains(id));
        self.open.retain(|open| known.contains(&open.id));
        self.read_missing_tabs(cx);
        let active = self.workspace.active_tab_id.clone();
        self.present(&active, window, cx);
        cx.notify();
    }

    fn read_missing_tabs(&self, cx: &mut Context<Self>) {
        let missing: Vec<String> =
            self.workspace.tab_ids.iter().filter(|id| !self.tabs.contains_key(*id)).cloned().collect();
        if missing.is_empty() {
            return;
        }
        let tabs = call(&self.client, move |client| {
            Ok(missing.iter().filter_map(|id| client.object::<Tab>("tab", id).ok()).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let tabs = tabs.await?;
            this.update(cx, |this, cx| {
                for tab in tabs {
                    // An update may have been faster, and is newer.
                    this.tabs.entry(tab.oid.clone()).or_insert(tab);
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    /// Changes the workspace in the store, and then follows what it is there.
    fn change_workspace<T: Send + 'static>(
        &mut self,
        what: &'static str,
        act: impl FnOnce(&Client) -> Result<T, wave_backend::RpcError> + Send + 'static,
        then: impl FnOnce(&mut Self, Option<T>, &mut Window, &mut Context<Self>) + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.changing += 1;
        let changed = change(cx, what, act);
        let id = self.workspace.oid.clone();
        cx.spawn_in(window, async move |this, cx| {
            let answer = changed.await.ok();
            let is_last = this.update_in(cx, |this, window, cx| {
                this.changing -= 1;
                then(this, answer, window, cx);
                this.changing == 0 && this.workspace.oid == id
            });
            if !matches!(is_last, Ok(true)) {
                return;
            }
            let Ok(client) = this.update(cx, |this, _| this.client.clone()) else { return };
            if let Ok(stored) = call(&client, move |client| client.object::<Workspace>("workspace", &id)).await {
                let _ = this.update_in(cx, |this, window, cx| {
                    if stored.oid == this.workspace.oid {
                        this.follow(stored, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    /// Of the workspace or one of its tabs; null removes a key.
    pub(crate) fn set_meta(&mut self, otype: &str, id: &str, changes: Meta, cx: &mut Context<Self>) {
        let meta = match otype {
            "workspace" => Some(&mut self.workspace.meta),
            _ => self.tabs.get_mut(id).map(|tab| &mut tab.meta),
        };
        if let Some(meta) = meta {
            for (key, value) in &changes {
                match value {
                    Value::Null => drop(meta.remove(key)),
                    value => drop(meta.insert(key.clone(), value.clone())),
                }
            }
        }
        let data = CommandSetMetaData { oref: ORef::new(otype, id), meta: changes };
        AppState::backend(cx, |backend| backend.run("describe a tab", move |client| client.rpc().set_meta(&data)));
        cx.notify();
    }

    fn on_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_background_appearance(theme::window_surface(&AppState::config(cx).settings, cx).appearance);
        self.evict(window, cx);
        cx.notify();
    }

    // ── tabs ─────────────────────────────────────────────────────────────

    /// Draws a tab; the store knows already.
    fn present(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown == tab {
            return;
        }
        let old = std::mem::replace(&mut self.shown, tab.to_string());
        self.problem = None;
        if let Some(open) = self.open.iter_mut().find(|open| open.id == old) {
            open.hidden = Some(Instant::now());
            open.view.clone().update(cx, |view, cx| view.set_visible(false, window, cx));
        }
        self.bar.reveal(tab);
        match self.open.iter_mut().find(|open| open.id == tab) {
            Some(open) => {
                open.hidden = None;
                let view = open.view.clone();
                view.update(cx, |view, cx| {
                    view.set_covered(self.is_covered, window, cx);
                    view.set_visible(true, window, cx);
                });
                self.show_chat(tab, window, cx);
                self.refocus(window, cx);
            }
            None => {
                window.blur(cx);
                self.read(tab.to_string(), window, cx);
            }
        }
        self.evict(window, cx);
        self.look_at_badges(SEEN_AFTER_SWITCH, window, cx);
        cx.notify();
    }

    fn read(&self, tab: String, window: &Window, cx: &mut Context<Self>) {
        if tab.is_empty() {
            return;
        }
        let contents = call(&self.client, {
            let tab = tab.clone();
            move |client| read_tab(client, &tab)
        });
        cx.spawn_in(window, async move |this, cx| {
            let contents = contents.await;
            this.update_in(cx, |this, window, cx| {
                if this.shown != tab || this.view(&tab).is_some() {
                    return;
                }
                match contents {
                    Ok(contents) => {
                        this.tabs.insert(tab.clone(), contents.tab.clone());
                        let client = this.client.clone();
                        let view = cx.new(|cx| TabView::new(client, contents, window, cx));
                        this.show_chat(&tab, window, cx);
                        this.add(tab, view, window, cx);
                        onboarding::offer(&this.client, window, cx);
                        flight::offer(window, cx);
                    }
                    Err(error) => this.problem = Some(format!("The tab could not be read: {error}").into()),
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn add(&mut self, id: String, view: Entity<TabView>, window: &mut Window, cx: &mut Context<Self>) {
        let tab = id.clone();
        let events = [
            cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
                TabEvent::Empty => this.on_empty(&tab, window, cx),
                TabEvent::DiffClosed if this.is_ai_panel_open(cx) => this.focus_ai_panel(window, cx),
                TabEvent::DiffClosed => {}
                TabEvent::AddContext(text) => this.ai.update(cx, |ai, cx| ai.add_context(text, window, cx)),
            }),
            cx.observe_in(&view, window, |this, _, window, cx| this.look_at_badges(SEEN_AFTER_SWITCH, window, cx)),
        ];
        if self.is_covered {
            view.update(cx, |view, cx| view.set_covered(true, window, cx));
        }
        let client = Self::answer_others(id.clone(), window, cx);
        self.open.push(OpenTab { id, view, hidden: None, _client: client, _events: events });
        self.look_at_badges(SEEN_AFTER_SWITCH, window, cx);
        self.evict(window, cx);
    }

    /// Lets go of tabs nobody looked at for long, or that are too many. Their
    /// programs go on in `wavesrv`.
    fn evict(&mut self, window: &Window, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        let most = usize::try_from(config.settings.window_maxtabcachesize).ok().filter(|most| *most > 0);
        let most = most.unwrap_or(CACHED_TABS);
        let minutes = config.settings.window_tabcacheidlemins.unwrap_or(60).unsigned_abs();
        let limit = Duration::from_secs(minutes * 60);
        let hidden: Vec<(String, Duration)> = self
            .open
            .iter()
            .filter(|open| !Self::must_stay(open, cx))
            .filter_map(|open| Some((open.id.clone(), open.hidden?.elapsed())))
            .collect();
        let (gone, next) = evicted(hidden, self.open.len(), most, limit);
        self.open.retain(|open| !gone.contains(&open.id));
        // One that has to stay may go later, and nobody says when.
        let kept = self.open.iter().any(|open| open.hidden.is_some() && Self::must_stay(open, cx));
        let next = next.into_iter().chain(kept.then_some(LOOK_AGAIN)).min();
        self._eviction = next.map(|after| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(after).await;
                let _ = this.update_in(cx, |this, window, cx| this.evict(window, cx));
            })
        });
    }

    /// Forgets the panes of every hidden tab.
    /// The views of all panes in the tabs that are open.
    pub fn kinds(&self, cx: &App) -> Vec<String> {
        self.open.iter().flat_map(|tab| tab.view.read(cx).kinds(cx)).collect()
    }

    pub fn clear_tab_cache(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown.clone();
        self.open.retain(|open| open.id == shown || Self::must_stay(open, cx));
    }

    /// Something would be lost with its panes, or fall silent.
    fn must_stay(open: &OpenTab, cx: &App) -> bool {
        let view = open.view.read(cx);
        view.has_unsaved(cx) || view.is_audible(cx)
    }

    /// Reads the shown tab again.
    pub fn reload_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = std::mem::take(&mut self.shown);
        self.open.retain(|open| open.id != tab);
        self.present(&tab, window, cx);
    }

    pub fn show_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown == tab || !self.workspace.tab_ids.iter().any(|id| id == tab) {
            return;
        }
        self.workspace.active_tab_id = tab.to_string();
        self.present(tab, window, cx);
        let arguments = json!([self.workspace.oid, tab]);
        let act = move |client: &Client| client.service::<Value>("workspace", "SetActiveTab", "", arguments);
        self.change_workspace("show a tab", act, |_, _, _, _| {}, window, cx);
    }

    /// `wavesrv` shows another tab, for `wsh` or a session.
    pub fn on_active_tab(&mut self, workspace: &str, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.oid == workspace {
            self.show_tab(tab, window, cx);
        }
    }

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let arguments = json!([self.workspace.oid, "", true]);
        let act = move |client: &Client| client.service::<String>("workspace", "CreateTab", "", arguments);
        self.change_workspace("make a tab", act, |_, _, _, _| {}, window, cx);
    }

    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab(&self.shown.clone(), window, cx);
    }

    /// Asks first, when the settings or something unsaved want that.
    pub fn close_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.has_unsaved_in(tab, cx);
        if !unsaved && !AppState::config(cx).settings.tab_confirmclose {
            return self.close_tab_now(tab, window, cx);
        }
        let text = match unsaved {
            true => "This tab has unsaved changes. Are you sure you want to close it and lose them?",
            false => "Are you sure you want to close this tab?",
        };
        let (view, tab) = (cx.weak_entity(), tab.to_string());
        let question = Question { title: "Confirm".into(), text: text.into(), yes: "Close Tab".into() };
        dialogs::ask(question, window, cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| view.close_tab_now(&tab, window, cx));
        });
    }

    pub(crate) fn close_tab_now(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Closed {
            #[serde(rename = "closewindow")]
            window: bool,
        }
        let Some(at) = self.workspace.tab_ids.iter().position(|id| id == tab) else { return };
        self.workspace.tab_ids.remove(at);
        self.open.retain(|open| open.id != tab);
        if self.shown == tab {
            // As `wavesrv` picks the next one.
            let next = self.workspace.tab_ids.get(at.saturating_sub(1)).cloned().unwrap_or_default();
            self.workspace.active_tab_id.clone_from(&next);
            self.present(&next, window, cx);
        }
        let arguments = json!([self.workspace.oid, tab, true]);
        let act = move |client: &Client| client.service::<Closed>("workspace", "CloseTab", "", arguments);
        let then = |this: &mut Self, closed: Option<Closed>, window: &mut Window, cx: &mut Context<Self>| {
            if closed.is_some_and(|closed| closed.window) {
                this.close(window, cx);
            }
        };
        self.change_workspace("close a tab", act, then, window, cx);
        cx.notify();
    }

    /// Brings back the tab that was closed last.
    pub fn undo_close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reopen_tab("", window, cx);
    }

    /// Of the closed ones; the last when `tab` is empty.
    pub fn reopen_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let arguments = json!([self.workspace.oid, tab]);
        let act = move |client: &Client| client.service::<String>("workspace", "UndoCloseTab", "", arguments);
        self.change_workspace("bring a tab back", act, |_, _, _, _| {}, window, cx);
    }

    pub fn duplicate_tab(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tab = tab.to_string();
        let act = move |client: &Client| client.rpc().duplicate_tab(&tab);
        self.change_workspace("duplicate a tab", act, |_, _, _, _| {}, window, cx);
    }

    pub fn rename_tab(&mut self, tab: &str, name: &str, cx: &mut Context<Self>) {
        if let Some(known) = self.tabs.get_mut(tab) {
            known.name = name.to_string();
        }
        let (tab, name) = (tab.to_string(), name.to_string());
        AppState::backend(cx, |backend| {
            backend.run("rename a tab", move |client| client.rpc().update_tab_name(&tab, &name));
        });
        cx.notify();
    }

    pub(crate) fn order_tabs(&mut self, order: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.tab_ids == order {
            return;
        }
        self.workspace.tab_ids.clone_from(&order);
        let workspace = self.workspace.oid.clone();
        let act = move |client: &Client| client.rpc().update_workspace_tab_ids(&workspace, &order);
        self.change_workspace("order the tabs", act, |_, _, _, _| {}, window, cx);
        cx.notify();
    }

    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(1, window, cx);
    }

    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(self.workspace.tab_ids.len().saturating_sub(1), window, cx);
    }

    fn step_tab(&mut self, by: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = &self.workspace.tab_ids;
        let Some(at) = tabs.iter().position(|tab| *tab == self.shown) else { return };
        let tab = tabs[(at + by) % tabs.len()].clone();
        self.show_tab(&tab, window, cx);
    }

    /// `number` counts from 1.
    pub fn switch_tab(&mut self, number: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = number.checked_sub(1).and_then(|at| self.workspace.tab_ids.get(at));
        if let Some(tab) = tab.cloned() {
            self.show_tab(&tab, window, cx);
        }
    }

    /// The keyboard to the active pane.
    pub fn refocus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.view(&self.shown) {
            view.update(cx, |view, cx| view.refocus(window, cx));
        }
    }

    /// Badges go when the user looks at what they are for.
    fn look_at_badges(&mut self, after: Duration, window: &Window, cx: &mut Context<Self>) {
        let Some(badges) = Badges::entity(cx).filter(|_| window.is_window_active()) else {
            self.seen = None;
            return;
        };
        let block = self.view(&self.shown).and_then(|view| view.read(cx).active_block());
        let objects = [block.map(|block| format!("block:{block}")), Some(format!("tab:{}", self.shown))];
        let marked: Vec<String> =
            objects.into_iter().flatten().filter(|oref| badges.read(cx).clears_on_focus(oref)).collect();
        if marked.is_empty() {
            self.seen = None;
            return;
        }
        let what = marked.join(" ");
        if self.seen.as_ref().is_some_and(|(seen, _)| *seen == what) {
            return;
        }
        let clear = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |this, cx| {
                for oref in &marked {
                    badges.read(cx).clear(oref);
                }
                if let Some((_, task)) = this.seen.take() {
                    // It is the one that runs this.
                    task.detach();
                }
            });
        });
        self.seen = Some((what, clear));
    }

    // ── commands ─────────────────────────────────────────────────────────

    /// What the panes did not do.
    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let is_ai_active = self.ai.read(cx).has_focus(window, cx);
        match command {
            Command::NextTab => self.next_tab(window, cx),
            Command::PreviousTab => self.previous_tab(window, cx),
            Command::NewTab => self.new_tab(window, cx),
            Command::CloseTab => self.close_active_tab(window, cx),
            Command::ReopenTab => self.undo_close_tab(window, cx),
            Command::SwitchTab(number) => self.switch_tab(number, window, cx),
            Command::Rename => self.rename_active_tab(window, cx),
            Command::ToggleAi => self.toggle_ai_panel(window, cx),
            Command::FocusAi | Command::FocusAiWindows => self.focus_ai_panel(window, cx),
            Command::CloseBlock if is_ai_active => self.hide_ai_panel(window, cx),
            Command::Focus(Direction::Right) if is_ai_active => self.refocus(window, cx),
            Command::Focus(Direction::Left) if is_ai_active => {}
            _ => {
                // Panes with the keyboard were asked already.
                let view = self.view(&self.shown).filter(|view| !view.read(cx).has_focus(window, cx));
                if view.is_some_and(|view| view.update(cx, |view, cx| view.run(command, window, cx))) {
                    return;
                }
                if command == Command::Focus(Direction::Left) && !keys::leaves_arrows(cx) {
                    return self.focus_ai_panel(window, cx);
                }
                cx.propagate();
            }
        }
    }

    // ── panels ───────────────────────────────────────────────────────────

    pub fn is_ai_panel_open(&self, cx: &App) -> bool {
        self.ai.read(cx).is_open(cx)
    }

    pub fn toggle_ai_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.update(cx, |ai, cx| ai.toggle(window, cx));
    }

    /// Opens it when it is hidden.
    pub fn focus_ai_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.update(cx, |ai, cx| ai.focus(window, cx));
    }

    pub fn hide_ai_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.update(cx, |ai, cx| ai.hide(window, cx));
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.ai.update(cx, |ai, cx| ai.new_chat(cx));
    }

    fn show_chat(&self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(tab) {
            self.ai.update(cx, |ai, cx| ai.open_tab(&self.client, tab, window, cx));
        }
    }

    fn on_ai(&mut self, _: &Entity<AiPanel>, event: &AiEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AiEvent::Open(meta, placement) => self.open_block(meta.clone(), *placement, window, cx),
            AiEvent::FocusBlocks => self.refocus(window, cx),
            AiEvent::Highlight(block) => {
                if let Some(view) = self.view(&self.shown) {
                    view.update(cx, |view, cx| view.highlight_block(block.as_deref(), cx));
                }
            }
        }
    }

    /// Without panes the tab closes, unless there is a chat to go on with.
    fn on_empty(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(tab).filter(|_| self.shown == tab && self.ai.read(cx).has_content(cx)) else {
            return self.close_tab(tab, window, cx);
        };
        let start_over = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            view.update(cx, |view, cx| view.start_over(window, cx));
            this.focus_ai_panel(window, cx);
        };
        if !self.view(tab).is_some_and(|view| view.read(cx).has_unsaved(cx)) {
            return start_over(self, window, cx);
        }
        let question = Question {
            title: "Confirm".into(),
            text: "This block has unsaved changes. Are you sure you want to close it and lose them?".into(),
            yes: "Close Block".into(),
        };
        let this = cx.weak_entity();
        dialogs::ask(question, window, cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| start_over(this, window, cx));
        });
    }

    pub fn has_widgets(&self) -> bool {
        self.workspace.meta.get(WIDGETS) != Some(&false.into())
    }

    pub fn toggle_widgets(&mut self, cx: &mut Context<Self>) {
        let (id, shown) = (self.workspace.oid.clone(), !self.has_widgets());
        self.set_meta("workspace", &id, [(WIDGETS.to_string(), shown.into())].into_iter().collect(), cx);
    }

    // ── the workspace ────────────────────────────────────────────────────

    /// Shows another workspace here; one that has a window already is brought
    /// to the front instead, by `wavesrv`.
    pub fn switch_workspace(&mut self, workspace: &str, window: &mut Window, cx: &mut Context<Self>) {
        if workspace == self.workspace.oid {
            return;
        }
        let ws = workspace.to_string();
        // Leaving a workspace without a name deletes it, which is more than
        // one tab is worth.
        if self.is_unsaved_workspace() && self.workspace.tab_ids.len() > 1 {
            return self.open_beside(ws, cx);
        }
        let id = self.id.clone();
        let read = change(cx, "switch the workspace", move |client| {
            let arguments = json!([&*id, ws]);
            let Some(workspace) = client.service::<Option<Workspace>>("window", "SwitchWorkspace", "", arguments)?
            else {
                return Ok(None);
            };
            let tabs: Vec<Tab> = workspace.tab_ids.iter().filter_map(|id| client.object("tab", id).ok()).collect();
            Ok(Some((workspace, tabs)))
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some((workspace, tabs))) = read.await {
                let _ = this.update_in(cx, |this, window, cx| this.take_workspace(workspace, tabs, window, cx));
            }
        })
        .detach();
    }

    /// In a window of its own, or the one it has.
    fn open_beside(&self, workspace: String, cx: &mut Context<Self>) {
        cx.defer(move |cx| match windows::of_workspace(&workspace, cx) {
            Some((window, _)) => windows::focus(&window, cx),
            None => windows::open_workspace(workspace, cx),
        });
    }

    fn take_workspace(&mut self, workspace: Workspace, tabs: Vec<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_workspace(workspace.oid.clone(), cx));
        self.workspace = workspace;
        self.tabs = tabs.into_iter().map(|tab| (tab.oid.clone(), tab)).collect();
        self.open.clear();
        self.shown.clear();
        let active = self.workspace.active_tab_id.clone();
        self.present(&active, window, cx);
        cx.notify();
    }

    /// Without a name it goes with its window.
    pub fn is_unsaved_workspace(&self) -> bool {
        self.workspace.name.is_empty() || self.workspace.icon.is_empty()
    }

    pub fn create_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let made = change(cx, "make a workspace", |client| {
            client.service::<String>("workspace", "CreateWorkspace", "", json!(["", "", "", true]))
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(workspace) = made.await {
                let _ = this.update_in(cx, |this, window, cx| this.switch_workspace(&workspace, window, cx));
            }
        })
        .detach();
    }

    /// Asks first. The window goes on with the workspace `wavesrv` picks, or
    /// closes.
    pub fn delete_workspace(&mut self, workspace: &str, window: &mut Window, cx: &mut Context<Self>) {
        let question = Question {
            title: "Confirm".into(),
            text: "Deleting workspace will also delete its contents. Continue?".into(),
            yes: "Delete Workspace".into(),
        };
        let (view, workspace) = (cx.weak_entity(), workspace.to_string());
        dialogs::ask(question, window, cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| {
                let is_here = workspace == view.workspace.oid;
                let next = change(cx, "delete a workspace", move |client| {
                    client.service::<String>("workspace", "DeleteWorkspace", "", json!([workspace]))
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(next) = next.await
                        && is_here
                        && !next.is_empty()
                    {
                        let _ = this.update_in(cx, |this, window, cx| this.switch_workspace(&next, window, cx));
                    }
                })
                .detach();
            });
        });
    }

    // ── the window itself ────────────────────────────────────────────────

    /// The user closes the window, which deletes a workspace without a name.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        let settings = &config.settings;
        // The next start brings the last one back.
        if windows::is_quitting(cx) || (settings.window_savelastwindow && windows::count(cx) == 1) {
            return self.remove(window, cx);
        }
        let loses_tabs =
            settings.window_confirmclose && self.is_unsaved_workspace() && self.workspace.tab_ids.len() > 1;
        let text = match (self.has_unsaved(cx), loses_tabs) {
            (true, _) => "Window has unsaved changes, closing it will lose them. Continue?",
            (_, true) => "Window has unsaved tabs, closing window will delete existing tabs. Continue?",
            _ => return self.close_now(window, cx),
        };
        let view = cx.weak_entity();
        let question = Question { title: "Confirm".into(), text: text.into(), yes: "Close Window".into() };
        dialogs::ask(question, window, cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| view.close_now(window, cx));
        });
    }

    fn close_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.id.clone();
        AppState::backend(cx, |backend| {
            backend.run("close a window", move |client| {
                client.service::<Value>("window", "CloseWindow", "", json!([&*id, true])).map(drop)
            });
        });
        self.remove(window, cx);
    }

    fn remove(&mut self, window: &mut Window, _: &mut Context<Self>) {
        window.remove_window();
    }

    fn on_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        self._place = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(windows::REST).await;
            let _ = this.update_in(cx, |this, window, cx| this.store_place(window, cx));
        }));
    }

    fn store_place(&self, window: &Window, cx: &App) {
        if window.is_fullscreen() {
            return;
        }
        let bounds = window.inner_window_bounds().get_bounds();
        let whole = |side: Pixels| side.as_f32().round() as i64;
        let place = json!({ "x": whole(bounds.origin.x), "y": whole(bounds.origin.y) });
        let extent = json!({ "width": whole(bounds.size.width), "height": whole(bounds.size.height) });
        let display = window.display(cx).and_then(|display| display.uuid().ok()).map(|uuid| uuid.to_string());
        let id = self.id.clone();
        AppState::backend(cx, |backend| {
            backend.run("store where a window is", move |client| {
                client.service::<Value>("window", "SetWindowPosAndSize", "", json!([&*id, place, extent]))?;
                let meta = [(windows::DISPLAY_KEY.to_string(), display.into())].into_iter().collect();
                client.rpc().set_meta(&CommandSetMetaData { oref: ORef::new("window", &id), meta })
            });
        });
    }

    fn on_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.look_at_badges(SEEN_AFTER_SWITCH, window, cx);
        appmenu::on_windows_changed(cx);
        if !window.is_window_active() {
            return;
        }
        let id = self.id.clone();
        windows::on_focused(&id, cx);
        notify::on_focused(&id, cx);
        AppState::backend(cx, |backend| {
            backend.run("remember the last window", move |client| {
                client.service::<Value>("client", "FocusWindow", "", json!([&*id])).map(drop)
            });
        });
    }

    /// For a press on what has no menu of its own.
    fn show_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if menu::is_coming(cx) || is_over_input(event.position, window, cx) {
            return;
        }
        let mut shown = Menu::new();
        let selected = TextSelection::selected_text(window, cx);
        if !selected.is_empty() {
            shown = shown
                .item("Copy", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(selected.clone())))
                .separator();
        }
        let copied = cx.read_from_clipboard().and_then(|copied| copied.text());
        if let Some((url, host)) = copied.as_deref().and_then(web_address) {
            shown = shown.item(format!("Open Clipboard URL ({host})"), move |window, cx| {
                let block = OpenBlock { meta: webhost::browser(&url), placement: Placement::Auto };
                keys::tell_panes(&block, window, cx);
            });
        }
        shown.show(event.position, window, cx);
    }

    /// Native views lie above everything that is drawn, so they go while a
    /// dialog or a popover is open.
    fn cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_ai_active = self.ai.read(cx).has_focus(window, cx);
        if std::mem::replace(&mut self.is_ai_active, is_ai_active) != is_ai_active
            && let Some(view) = self.view(&self.shown)
        {
            cx.defer(move |cx| view.update(cx, |view, cx| view.set_aside(is_ai_active, cx)));
        }
        let is_covered = window.has_active_dialog(cx)
            || connections::is_asking(window, cx)
            || self.switcher.read(cx).is_open()
            || self.sync.read(cx).is_open()
            || self.has_popup;
        if self.is_covered == is_covered {
            return;
        }
        self.is_covered = is_covered;
        if let Some(view) = self.view(&self.shown) {
            window.defer(cx, move |window, cx| view.update(cx, |view, cx| view.set_covered(is_covered, window, cx)));
        }
    }

    /// A new block in the tab that is shown.
    pub fn open_block(&mut self, meta: Meta, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.view(&self.shown) {
            view.update(cx, |view, cx| view.open_block(meta, placement, window, cx));
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.drag_tab(event, window, cx);
    }

    fn end_drags(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_tab(window, cx);
    }
}

/// Which hidden tabs go now, and when to look again. `hidden` has how long
/// each was not seen; no limit when that is zero.
fn evicted(
    mut hidden: Vec<(String, Duration)>,
    open: usize,
    most: usize,
    limit: Duration,
) -> (Vec<String>, Option<Duration>) {
    hidden.sort_by_key(|(_, since)| std::cmp::Reverse(*since));
    let too_many = open.saturating_sub(most);
    let is_old = |since: Duration| !limit.is_zero() && since >= limit;
    let (mut gone, mut next) = (Vec::new(), None);
    for (at, (id, since)) in hidden.into_iter().enumerate() {
        if at < too_many || is_old(since) {
            gone.push(id);
        } else if next.is_none() && !limit.is_zero() {
            next = Some(limit - since);
        }
    }
    (gone, next)
}

/// Above the panes, to move the window by where there is no title bar.
fn drag_strip() -> impl IntoElement {
    div().flex_none().h(px(8.0)).on_mouse_down(MouseButton::Left, |event, window, _| match event.click_count {
        2 => window.titlebar_double_click(),
        _ => window.start_window_move(),
    })
}

/// A text field shows its own menu when the button goes up.
fn is_over_input(at: Point<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    let Some(input) = window.focused_input(cx) else { return false };
    let bounds = input
        .as_input()
        .map(|input| input.read(cx).input_bounds())
        .or_else(|| input.as_textarea().map(|input| input.read(cx).input_bounds()))
        .or_else(|| input.as_editor().map(|input| input.read(cx).input_bounds()));
    bounds.is_some_and(|bounds| bounds.contains(&at))
}

/// Of a text that is nothing else, with the name of its host.
fn web_address(text: &str) -> Option<(String, String)> {
    let url = Url::parse(text).ok().filter(|url| url.scheme().starts_with("http"))?;
    let host = url.host_str()?.to_string();
    Some((url.into(), host))
}

impl Render for AppWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.cover(window, cx);
        let config = AppState::config(cx);
        let base = theme::window_surface(&config.settings, cx).background;
        let meta = self.tab(&self.shown).map(|tab| tab.meta.clone()).unwrap_or_default();
        let backdrop = background::of(&meta, &config, window, cx);
        let borders = [false, true].map(|is_active| background::border_color(&meta, &config, is_active));
        self.ai.update(cx, |ai, cx| ai.set_borders(borders, cx));
        // The panes show theirs below their headers.
        let number = self.view(&self.shown).filter(|view| view.read(cx).shows_numbers() && self.is_ai_panel_open(cx));
        let number = number.map(|_| frame::number_mark(0, cx));
        let empty = || div().size_full().flex().items_center().justify_center().text_color(cx.theme().muted_foreground);
        let content = match (&self.problem, self.view(&self.shown)) {
            (Some(problem), _) => empty().child(problem.clone()).into_any_element(),
            (None, Some(view)) => view.into_any_element(),
            (None, None) if self.shown.is_empty() => empty().child("No Active Tab").into_any_element(),
            (None, None) => empty().into_any_element(),
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(base)
            .text_color(cx.theme().foreground)
            .key_context("Window")
            .on_action(cx.listener(|this, _: &FocusAi, window, cx| this.focus_ai_panel(window, cx)))
            .on_action(cx.listener(|this, _: &HideAi, window, cx| this.hide_ai_panel(window, cx)))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| this.new_chat(cx)))
            .on_action(cx.listener(|this, RunCommand(command): &RunCommand, window, cx| this.run(*command, window, cx)))
            .on_action(cx.listener(|this, CoverPanes(is_covered): &CoverPanes, _, cx| {
                this.has_popup = *is_covered;
                cx.notify();
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if let Some(view) = this.view(&this.shown) {
                    view.update(cx, |view, cx| view.on_modifiers(event.modifiers, cx));
                }
            }))
            // The menu's Copy and Paste are the terminal's; a text field has
            // its own.
            .on_action(|_: &Copy, window, cx| window.dispatch_action(Box::new(input::Copy), cx))
            .on_action(|_: &Paste, window, cx| window.dispatch_action(Box::new(input::Paste), cx))
            .capture_any_mouse_down(|_, _, cx| menu::on_press(cx))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::show_menu))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| this.end_drags(window, cx)))
            .children(backdrop)
            .children(self.render_top_bar(cx))
            .child(
                div().flex_1().min_h_0().flex().children(self.render_left_bar(cx)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .children(tabbar::is_whole_column(cx).then(drag_strip))
                        .child(self.server_notice.clone())
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .child(div().relative().flex_none().h_full().child(self.ai.clone()).children(number))
                                .child(div().flex_1().min_w_0().child(content))
                                .children(self.has_widgets().then(|| self.sidebar.clone()))
                                .child(self.prompts.clone()),
                        ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{evicted, web_address};

    #[test]
    fn only_a_copied_web_address_can_be_opened() {
        let found = web_address(" https://ghostty.org/docs?a=b\n").unwrap();
        assert_eq!(found, ("https://ghostty.org/docs?a=b".into(), "ghostty.org".into()));
        for text in ["", "ghostty.org", "see https://ghostty.org", "file:///tmp/a", "mailto:a@b.c"] {
            assert_eq!(web_address(text), None, "{text}");
        }
    }

    #[test]
    fn the_tabs_hidden_longest_go_first() {
        let hidden = |minutes: &[(&str, u64)]| {
            minutes.iter().map(|(id, minutes)| ((*id).to_string(), Duration::from_secs(minutes * 60))).collect()
        };
        let hour = Duration::from_secs(3600);
        let some = hidden(&[("a", 5), ("b", 50), ("c", 20)]);
        assert_eq!(evicted(some, 4, 3, hour), (vec!["b".into()], Some(Duration::from_secs(40 * 60))));
        assert_eq!(evicted(hidden(&[("a", 5), ("b", 60)]), 3, 10, hour).0, ["b"]);
        assert_eq!(evicted(hidden(&[("a", 500)]), 2, 10, Duration::ZERO), (vec![], None));
        assert_eq!(evicted(vec![], 1, 10, hour), (vec![], None));
    }
}
