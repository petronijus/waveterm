//! Controls for the settings people change most. Each writes its key at once;
//! the text beside them follows.

use blackbox::issue::is_repo;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{FullConfigType, SyncStatusData};
use wave_backend::{Client, Meta};

use super::parts::{choice, help, icon_button, row, section, toggle};
use super::{pick_folder, submit};
use crate::state::{AppEvent, AppState, call};
use crate::theme::Colors;

/// Of `notify:commanddonethresholdms`, as `wavesrv` has it.
const DEFAULT_THRESHOLD_MS: i64 = 30_000;

/// How a key is shown and typed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Unit {
    Text,
    FontSize,
    /// The key has milliseconds.
    Seconds,
    /// `owner/name`; its address on GitHub may be pasted.
    Repository,
}

impl Unit {
    fn show(self, value: &Value) -> String {
        match (self, value) {
            (_, Value::Null) => String::new(),
            (_, Value::String(text)) => text.clone(),
            (Self::Seconds, value) => value.as_f64().map(|ms| (ms / 1000.0).round().to_string()).unwrap_or_default(),
            (_, value) => value.as_f64().map_or_else(|| value.to_string(), |number| number.to_string()),
        }
    }

    /// What to store: null removes the key. None for what is no value.
    fn read(self, typed: &str) -> Option<Value> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Some(Value::Null);
        }
        let number = || typed.parse::<f64>().ok().filter(|number| number.is_finite());
        match self {
            Self::Text => Some(typed.into()),
            Self::Repository => {
                let name =
                    typed.trim_start_matches("https://github.com/").trim_end_matches('/').trim_end_matches(".git");
                is_repo(name).then(|| name.into())
            }
            Self::FontSize => number().map(|size| whole(size.clamp(4.0, 64.0))),
            Self::Seconds => number().filter(|seconds| *seconds > 0.0).map(|seconds| whole((seconds * 1000.0).round())),
        }
    }
}

/// Go does not take `12.0` for an integer.
fn whole(number: f64) -> Value {
    if number.fract() == 0.0 { json!(number as i64) } else { json!(number) }
}

/// A text field for one key, stored when it loses the keyboard or on Enter, so
/// that half a word is never in the settings.
struct Field {
    key: &'static str,
    unit: Unit,
    input: Entity<InputState>,
    /// As the settings have it.
    shown: String,
    _events: Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncMode {
    Folder,
    WebDav,
}

struct Root {
    name: Entity<InputState>,
    path: Entity<InputState>,
    _events: [Subscription; 2],
}

pub struct GeneralView {
    client: Client,
    font_size: Field,
    threshold: Field,
    folder_path: Field,
    webdav_url: Field,
    webdav_user: Field,
    folder: Field,
    interval: Field,
    repository: Field,
    mode: SyncMode,
    roots: Vec<Root>,
    status: Option<Result<SyncStatusData, SharedString>>,
    is_syncing: bool,
    _config: Subscription,
}

impl GeneralView {
    pub fn new(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |key, unit, placeholder: &str| Self::field(key, unit, placeholder, window, cx);
        let font_size = field("term:fontsize", Unit::FontSize, "12");
        let threshold = field("notify:commanddonethresholdms", Unit::Seconds, "30");
        let folder_path = field("sync:folderpath", Unit::Text, "~/Nextcloud/waveterm-sync");
        let webdav_url = field("sync:webdavurl", Unit::Text, "https://host/remote.php/dav/files/<user>");
        let webdav_user = field("sync:webdavuser", Unit::Text, "");
        let folder = field("sync:folder", Unit::Text, "waveterm-sync");
        let interval = field("sync:intervalms", Unit::Seconds, "60");
        let repository = field("debug:reportrepo", Unit::Repository, "owner/name");
        let config = cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
            if matches!(event, AppEvent::Config) {
                this.follow(window, cx);
                cx.notify();
            }
        });
        let has_folder = !AppState::config(cx).settings.sync_folderpath.is_empty();
        let mut this = Self {
            font_size,
            threshold,
            folder_path,
            webdav_url,
            webdav_user,
            folder,
            interval,
            repository,
            mode: if has_folder { SyncMode::Folder } else { SyncMode::WebDav },
            roots: Vec::new(),
            status: None,
            is_syncing: false,
            client,
            _config: config,
        };
        this.follow(window, cx);
        this.ask_status(false, cx);
        this
    }

    fn field(key: &'static str, unit: Unit, placeholder: &str, window: &mut Window, cx: &mut Context<Self>) -> Field {
        let placeholder: SharedString = placeholder.to_string().into();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let events = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.commit(key, window, cx);
            }
        });
        Field { key, unit, input, shown: String::new(), _events: events }
    }

    fn fields(&mut self) -> [&mut Field; 8] {
        [
            &mut self.font_size,
            &mut self.threshold,
            &mut self.folder_path,
            &mut self.webdav_url,
            &mut self.webdav_user,
            &mut self.folder,
            &mut self.interval,
            &mut self.repository,
        ]
    }

    /// Shows what the settings have now, but leaves a field that is being
    /// typed in.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        for field in self.fields() {
            let now = field.unit.show(&setting(&config, field.key));
            if field.shown != now {
                field.shown.clone_from(&now);
                field.input.update(cx, |input, cx| input.set_value(now, window, cx));
            }
        }
        self.follow_roots(&config, window, cx);
    }

    fn commit(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.fields().into_iter().find(|field| field.key == key) else { return };
        let typed = field.input.read(cx).value();
        if typed == field.shown {
            return;
        }
        match field.unit.read(&typed) {
            Some(value) => {
                let (key, unit) = (field.key, field.unit);
                field.shown = unit.show(&value);
                let shown = field.shown.clone();
                field.input.update(cx, |input, cx| input.set_value(shown, window, cx));
                set(key, value, window, cx);
            }
            None => {
                let shown = field.shown.clone();
                field.input.update(cx, |input, cx| input.set_value(shown, window, cx));
            }
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Some(folder) = picked.await {
                cx.update(|window, cx| set("sync:folderpath", folder.into(), window, cx))?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    /// `wavesrv` takes the folder for as long as there is one, whatever the
    /// WebDAV fields say.
    fn choose(&mut self, mode: SyncMode, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = mode;
        if mode == SyncMode::WebDav && !AppState::config(cx).settings.sync_folderpath.is_empty() {
            set("sync:folderpath", Value::Null, window, cx);
        }
        cx.notify();
    }

    fn ask_status(&mut self, sync_first: bool, cx: &mut Context<Self>) {
        self.is_syncing = sync_first;
        let asked = call(&self.client, move |client| {
            // A sync over a slow network takes longer than a usual command.
            let patient = client.rpc().timeout(std::time::Duration::from_secs(120));
            if sync_first { patient.sync_now() } else { client.rpc().sync_status() }
        });
        cx.spawn(async move |this, cx| {
            let status = asked.await.map_err(|error| error.to_string().into());
            this.update(cx, |this, cx| {
                this.is_syncing = false;
                this.status = Some(status);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    /// The roots of the settings, then the rows that are half filled in.
    fn follow_roots(&mut self, config: &FullConfigType, window: &mut Window, cx: &mut Context<Self>) {
        let stored = &config.settings.sync_pathroots;
        let typed: Vec<_> = self.roots.iter().map(|root| root.values(cx)).collect();
        let complete = typed.iter().filter(|(name, path)| !name.is_empty() && !path.is_empty());
        if complete.clone().count() == stored.len()
            && complete.clone().all(|(name, path)| stored.get(name) == Some(path))
        {
            return;
        }
        let mut drafts = std::mem::take(&mut self.roots);
        drafts.retain(|root| {
            let (name, path) = root.values(cx);
            name.is_empty() || path.is_empty()
        });
        self.roots = stored.iter().map(|(name, path)| Self::root(name, path, window, cx)).collect();
        self.roots.extend(drafts);
    }

    fn root(name: &str, path: &str, window: &mut Window, cx: &mut Context<Self>) -> Root {
        let mut input = |value: &str, placeholder: &'static str| {
            let value = value.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let (name, path) = (input(name, "dev"), input(path, "~/Documents/Dev"));
        let events = [&name, &path].map(|input| {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.commit_roots(window, cx);
                }
            })
        });
        Root { name, path, _events: events }
    }

    fn commit_roots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.roots.iter().map(|root| root.values(cx));
        let roots: std::collections::BTreeMap<_, _> =
            rows.filter(|(name, path)| !name.is_empty() && !path.is_empty()).collect();
        if AppState::config(cx).settings.sync_pathroots != roots {
            set("sync:pathroots", if roots.is_empty() { Value::Null } else { json!(roots) }, window, cx);
        }
    }

    fn browse_root(&mut self, path: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        let (picked, path) = (pick_folder(cx), path.clone());
        cx.spawn_in(window, async move |this, cx| {
            if let Some(folder) = picked.await {
                this.update_in(cx, |this, window, cx| {
                    path.update(cx, |path, cx| path.set_value(folder, window, cx));
                    this.commit_roots(window, cx);
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn render_sync(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let is_on = AppState::config(cx).settings.sync_enabled;
        let colors = Colors::get(cx);
        let choose = |mode| {
            let this = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.choose(mode, window, cx));
            }
        };
        let modes = div()
            .flex()
            .gap_1()
            .p_0p5()
            .rounded(cx.theme().radius)
            .bg(colors.hover)
            .child(choice("sync-folder", "Cloud folder", self.mode == SyncMode::Folder, choose(SyncMode::Folder), cx))
            .child(choice("sync-webdav", "WebDAV", self.mode == SyncMode::WebDav, choose(SyncMode::WebDav), cx));
        let fields = match self.mode {
            SyncMode::Folder => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(help(
                    "Point Wave at a folder inside a Nextcloud / Dropbox / Drive desktop-client sync root — that client \
                     moves the files between machines, so no account or password is needed here.",
                    cx,
                ))
                .child(row(
                    "Folder path",
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(self.folder_path.show("Folder path", !is_on)))
                        .child(
                            Button::new("browse-folder")
                                .label("Browse…")
                                .small()
                                .outline()
                                .disabled(!is_on)
                                .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                        ),
                )),
            SyncMode::WebDav => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(help(
                    "Talk to a WebDAV server (e.g. Nextcloud) directly over HTTPS — no desktop client required. Set the \
                     app-password in Secrets as sync_webdavpassword.",
                    cx,
                ))
                .child(row("WebDAV URL", self.webdav_url.show("WebDAV URL", !is_on)))
                .child(row("WebDAV user", self.webdav_user.show("WebDAV user", !is_on)))
                .child(row("Folder", self.folder.show("Folder", !is_on))),
        };
        let status = self.status.as_ref().map(|status| match status {
            Ok(SyncStatusData { last_error, last_sync_ts, .. }) if last_error.is_empty() => {
                div().text_color(colors.secondary_text).child(format!("Last synced {}", ago(*last_sync_ts, now())))
            }
            Ok(SyncStatusData { last_error, .. }) => {
                div().text_color(colors.error).child(format!("Error: {last_error}"))
            }
            Err(error) => div().text_color(colors.error).child(format!("Error: {error}")),
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!is_on, |this| this.opacity(0.5))
            .child(div().flex().child(modes))
            .child(fields)
            .child(row("Interval (seconds)", self.interval.show("Interval in seconds", !is_on)))
            .child(self.render_roots(!is_on, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .mt_1()
                    .child(
                        Button::new("sync-now")
                            .label(if self.is_syncing { "Syncing…" } else { "Sync now" })
                            .small()
                            .primary()
                            .disabled(!is_on || self.is_syncing)
                            .on_click(cx.listener(|this, _, _, cx| this.ask_status(true, cx))),
                    )
                    .children(status.map(|status| status.min_w_0().text_xs())),
            )
    }

    fn render_reports(&self, cx: &App) -> impl IntoElement {
        let when = AppState::config(cx).settings.debug_reports.clone();
        let choices = [("ask", "Ask"), ("always", "Send"), ("never", "Keep here")];
        let choices = choices.map(|(value, label)| {
            let choose = move |window: &mut Window, cx: &mut App| set("debug:reports", value.into(), window, cx);
            choice(value, label, when == value, choose, cx)
        });
        let choices =
            div().flex().gap_1().p_0p5().rounded(cx.theme().radius).bg(Colors::get(cx).hover).children(choices);
        section("Crash reports")
            .child(row("After a crash", div().flex().child(choices)))
            .child(help(
                "Crashes, hangs and errors are recorded on this computer; the Debug pane shows them. One that is sent \
                 becomes an issue on GitHub, without your log, files and what is in your terminals.",
                cx,
            ))
            .child(row("Repository", self.repository.show("Repository", false)))
            .child(help(
                "Who can see it can see the reports, and it has to have issues turned on. Sent with gh when that is \
                 signed in, and otherwise from your browser.",
                cx,
            ))
    }

    fn render_roots(&self, is_disabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let add = cx.listener(|this, _, window, cx| {
            let root = Self::root("", "", window, cx);
            root.name.update(cx, |name, cx| name.focus(window, cx));
            this.roots.push(root);
            cx.notify();
        });
        let rows = self.roots.iter().enumerate().map(|(index, root)| {
            let path = root.path.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(110.0))
                        .flex_shrink_0()
                        .child(Input::new(&root.name).small().aria_label("Root name").disabled(is_disabled)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&root.path).small().aria_label("Root path").disabled(is_disabled)),
                )
                .child(
                    Button::new(("browse-root", index))
                        .label("Browse…")
                        .small()
                        .outline()
                        .disabled(is_disabled)
                        .on_click(cx.listener(move |this, _, window, cx| this.browse_root(&path, window, cx))),
                )
                .child(icon_button(("remove-root", index), "trash", "Remove root").disabled(is_disabled).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.roots.remove(index);
                        this.commit_roots(window, cx);
                        cx.notify();
                    }),
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .mt_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Path roots"))
                    .child(
                        Button::new("add-root")
                            .icon(crate::icons::icon("plus"))
                            .label("Add root")
                            .xsmall()
                            .outline()
                            .disabled(is_disabled)
                            .on_click(add),
                    ),
            )
            .child(help(
                "Saved layouts store paths as ${name}/… and resolve them through this machine-local map, so a layout \
                 saved on one OS opens in the right folders on another (e.g. dev → ~/Documents/Dev here vs D:/Dev on \
                 Windows). Use the same root names on every machine; this map itself never syncs.",
                cx,
            ))
            .children(rows)
    }
}

impl Field {
    fn show(&self, label: &'static str, is_disabled: bool) -> Input {
        Input::new(&self.input).small().aria_label(label).disabled(is_disabled)
    }
}

impl Root {
    fn values(&self, cx: &App) -> (String, String) {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        (value(&self.name), value(&self.path))
    }
}

impl Render for GeneralView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let config = AppState::config(cx);
        let settings = &config.settings;
        let switch = |id, label, key: &'static str, is_on| {
            toggle(id, label, is_on, move |is_on, window, cx| set(key, is_on.into(), window, cx))
        };
        let notifies = settings.notify_commanddone;
        div()
            .id("general-settings")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_6()
            .child(section("Terminal").child(row("Font size", self.font_size.show("Font size", false))).child(help(
                "Default font size (px) for terminal blocks. Individual blocks can still override it.",
                cx,
            )))
            .child(
                section("Notifications")
                    .child(switch("notify-commanddone", "Notify when a command finishes", "notify:commanddone", notifies))
                    .child(help(
                        "Sends a system notification when a foreground command finishes while the Wave window is \
                         unfocused. Click it to jump back to that tab.",
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .when(!notifies, |this| this.opacity(0.5))
                            .child("Minimum duration")
                            .child(
                                div()
                                    .w(px(80.0))
                                    .child(self.threshold.show("Minimum duration in seconds", !notifies)),
                            )
                            .child(div().text_color(Colors::get(cx).secondary_text).child("seconds")),
                    ),
            )
            .child(
                section("Sync")
                    .child(switch(
                        "sync-enabled",
                        "Sync settings & workspaces between machines",
                        "sync:enabled",
                        settings.sync_enabled,
                    ))
                    .child(help("Syncs config, workspaces, tabs and layout across your machines.", cx))
                    .child(self.render_sync(cx)),
            )
            .child(self.render_reports(cx))
            .child(
                section("Debug")
                    .child(switch(
                        "term-activitydebug",
                        "Debug mode (tab activity logging)",
                        "term:activitydebug",
                        settings.term_activitydebug,
                    ))
                    .child(help(
                        "Writes detailed [tabactivity] diagnostics for the tab working/done indicator and command-done \
                         notifications to the log. Leave off unless you're chasing an indicator/notification bug — it's \
                         verbose.",
                        cx,
                    )),
            )
    }
}

fn set(key: &'static str, value: Value, window: &mut Window, cx: &mut App) {
    let settings = Meta::from_iter([(key.to_string(), value)]);
    submit(window, cx, move |client| client.rpc().set_config(&settings));
}

/// As the settings have it, defaults included.
fn setting(config: &FullConfigType, key: &str) -> Value {
    let settings = serde_json::to_value(&config.settings).unwrap_or_default();
    match (key, &settings[key]) {
        ("notify:commanddonethresholdms", Value::Null) => DEFAULT_THRESHOLD_MS.into(),
        (_, value) => value.clone(),
    }
}

fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    since.as_millis() as i64
}

fn ago(then: i64, now: i64) -> String {
    if then == 0 {
        return "never".into();
    }
    match ((now - then) as f64 / 1000.0).round().max(0.0) {
        seconds if seconds < 60.0 => format!("{seconds}s ago"),
        seconds if seconds < 3600.0 => format!("{}m ago", (seconds / 60.0).round()),
        seconds => format!("{}h ago", (seconds / 3600.0).round()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Unit, ago};

    #[test]
    fn typed_numbers_become_what_the_key_holds() {
        assert_eq!(Unit::FontSize.read("13"), Some(json!(13)));
        assert_eq!(Unit::FontSize.read(" 12.5 "), Some(json!(12.5)));
        assert_eq!(Unit::FontSize.read("900"), Some(json!(64)));
        assert_eq!(Unit::FontSize.read("big"), None);
        assert_eq!(Unit::FontSize.read(""), Some(Value::Null));
        assert_eq!(Unit::Seconds.read("45"), Some(json!(45_000)));
        assert_eq!(Unit::Seconds.read("0"), None);
        assert_eq!(Unit::Text.read(" ~/Sync "), Some(json!("~/Sync")));
        assert_eq!(Unit::Repository.read("https://github.com/me/tool.git"), Some(json!("me/tool")));
        assert_eq!(Unit::Repository.read("tool"), None);
    }

    #[test]
    fn keys_are_shown_as_they_are_typed() {
        assert_eq!(Unit::Seconds.show(&json!(30_000)), "30");
        assert_eq!(Unit::FontSize.show(&json!(12.0)), "12");
        assert_eq!(Unit::Text.show(&Value::Null), "");
    }

    #[test]
    fn the_last_sync_is_told_in_words() {
        assert_eq!(ago(0, 5), "never");
        assert_eq!(ago(1_000, 31_000), "30s ago");
        assert_eq!(ago(1_000, 121_000), "2m ago");
        assert_eq!(ago(1_000, 7_201_000), "2h ago");
    }
}
