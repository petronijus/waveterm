//! New versions of the app: looks for them on GitHub, fetches and checks them
//! in the background, and puts them in place when the app ends. The settings
//! are Wave's `autoupdate:*`. What the system's package manager installed is
//! only told about, and so is a copy that this user may not replace.
//!
//! [`Updater`] is the model, [`UpdateBanner`] the element for a tab bar.

mod download;
mod install;
mod release;

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use semver::Version;
use wave_backend::rpc::SettingsType;

use crate::icons::icon;
use crate::notify;
use crate::package::{self, Kind};
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;
use install::Prepared;
pub use release::Release;

/// In the data directory.
const DIRECTORY: &str = "updates";
const NOTIFICATION: &str = "update";
/// A setting of nearly nothing must not make it ask all the time.
const SHORTEST_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    UpToDate,
    Checking,
    /// There is a new version, and somebody else has to install it.
    Available,
    Downloading,
    /// It is in place after the next end of the app.
    Ready,
    Installing,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
struct Settings {
    is_enabled: bool,
    interval: Duration,
    on_quit: bool,
    channel: String,
}

impl Settings {
    /// Wave writes the channel of the running version into the settings when
    /// they have none; here it is only used.
    fn of(settings: &SettingsType, current: &Version) -> Self {
        let channel = match settings.autoupdate_channel.as_str() {
            "" => release::channel_of(current),
            channel => channel,
        };
        Self {
            is_enabled: settings.autoupdate_enabled,
            interval: Duration::from_millis(settings.autoupdate_intervalms.max(0.0) as u64).max(SHORTEST_INTERVAL),
            on_quit: settings.autoupdate_installonquit,
            channel: channel.into(),
        }
    }
}

/// What a check found out.
enum Found {
    Nothing,
    /// Somebody else has to install it.
    News(Release),
    Update(Release),
}

pub struct Updater {
    kind: Option<Kind>,
    current: Version,
    directory: PathBuf,
    /// None until the configuration is there.
    settings: Option<Settings>,
    status: Status,
    release: Option<Release>,
    prepared: Option<Prepared>,
    is_checking: bool,
    /// They want to hear the end of the check that runs: a problem, or none.
    askers: Vec<oneshot::Sender<Option<String>>>,
    is_restarting: bool,
    /// By the clock on the wall: another one stands still while the computer
    /// sleeps.
    last_check: Option<SystemTime>,
    _next: Option<Task<()>>,
}

struct Shared(Entity<Updater>);

impl Global for Shared {}

impl Updater {
    /// After [`AppState::start`]: `wavesrv` has to end before an update is put
    /// in place, and what quits the app does so in the order of these calls.
    pub fn start(data: &Path, cx: &mut App) {
        let directory = data.join(DIRECTORY);
        let updater = cx.new(|cx: &mut Context<Self>| {
            cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    this.on_config(cx);
                }
            })
            .detach();
            // As a future, for those run one after another, and the first one
            // ends `wavesrv`.
            cx.on_app_quit(|this, _| {
                let finish = this.on_quit();
                async move { finish() }
            })
            .detach();
            Self {
                kind: package::kind(),
                current: Version::parse(package::VERSION).expect("cargo has checked it"),
                directory,
                settings: None,
                status: Status::UpToDate,
                release: None,
                prepared: None,
                is_checking: false,
                askers: Vec::new(),
                is_restarting: false,
                last_check: None,
                _next: None,
            }
        });
        cx.set_global(Shared(updater));
    }

    pub fn entity(cx: &App) -> Entity<Self> {
        cx.global::<Shared>().0.clone()
    }

    /// `latest`, or the kind of prereleases that this copy follows.
    pub fn channel(&self) -> &str {
        self.settings.as_ref().map_or(release::STABLE, |settings| &settings.channel)
    }

    /// What to tell somebody who asks for the channel, as Wave does.
    pub fn named_channel(&self) -> &str {
        if self.kind.is_none() { "dev" } else { self.channel() }
    }

    fn on_config(&mut self, cx: &mut Context<Self>) {
        let settings = Settings::of(&AppState::config(cx).settings, &self.current);
        let before = self.settings.replace(settings.clone());
        if before.as_ref() == Some(&settings) {
            return;
        }
        if before.is_some_and(|before| before.channel != settings.channel) {
            self.last_check = None;
        }
        self.check_when_due(cx);
    }

    /// Now, when the time has come, or later by itself.
    pub fn check_when_due(&mut self, cx: &mut Context<Self>) {
        self._next = None;
        let Some(settings) = self.settings.as_ref().filter(|settings| settings.is_enabled && self.kind.is_some())
        else {
            return;
        };
        // A clock that was set back counts as time that has passed.
        let passed = self.last_check.and_then(|last| last.elapsed().ok());
        let left = passed.map_or(Duration::ZERO, |passed| settings.interval.saturating_sub(passed));
        if left.is_zero() {
            return self.check(cx);
        }
        self._next = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(left).await;
            let _ = this.update(cx, |this, cx| this.check_when_due(cx));
        }));
    }

    /// Looks for a new version and fetches it.
    fn check(&mut self, cx: &mut Context<Self>) {
        let Some(kind) = self.kind.filter(|_| !self.is_checking && self.status != Status::Installing) else { return };
        self.is_checking = true;
        self.last_check = Some(SystemTime::now());
        // What is known already stays in sight meanwhile.
        if !matches!(self.status, Status::Ready | Status::Available) {
            self.set_status(Status::Checking, cx);
        }
        let (current, channel) = (self.current.clone(), self.channel().to_string());
        let find = blocking::unblock(move || {
            let release = release::find(&current, &channel, |version| kind.file(version))?;
            Ok::<_, anyhow::Error>(match release {
                None => Found::Nothing,
                Some(release) if download::key().is_some() && install::is_replaceable(kind) => Found::Update(release),
                Some(release) => Found::News(release),
            })
        });
        cx.spawn(async move |this, cx| {
            let result = match find.await {
                Ok(found) => Self::follow(&this, kind, found, cx).await,
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.is_checking = false;
                let problem = result.err().map(|error| format!("{error:#}"));
                if let Some(problem) = &problem {
                    tracing::warn!("no update: {problem}");
                    // What was found before is as good as it was.
                    if !matches!(this.status, Status::Ready | Status::Available) {
                        this.set_status(Status::Error, cx);
                    }
                }
                for asker in this.askers.drain(..) {
                    let _ = asker.send(problem.clone());
                }
                this.check_when_due(cx);
            });
        })
        .detach();
    }

    async fn follow(this: &WeakEntity<Self>, kind: Kind, found: Found, cx: &mut AsyncApp) -> Result<()> {
        let release = match found {
            Found::Nothing => {
                return this.update(cx, |this, cx| {
                    // When there was one, it was withdrawn.
                    this.prepared = None;
                    this.release = None;
                    this.set_status(Status::UpToDate, cx);
                    let directory = this.directory.clone();
                    blocking::unblock(move || install::clean_up(kind, &directory, None)).detach();
                });
            }
            Found::News(release) => {
                return this.update(cx, |this, cx| {
                    this.prepared = None;
                    this.release = Some(release);
                    this.set_status(Status::Available, cx);
                });
            }
            Found::Update(release) => release,
        };
        let directory = this.update(cx, |this, cx| {
            let known = this.release.as_ref().filter(|_| this.prepared.is_some());
            if known.is_some_and(|known| known.version == release.version) {
                return None;
            }
            tracing::info!(version = %release.version, "downloading an update");
            // Its files are about to go.
            this.prepared = None;
            this.set_status(Status::Downloading, cx);
            Some(this.directory.clone())
        })?;
        let Some(directory) = directory else { return Ok(()) };
        let prepared = blocking::unblock({
            let release = release.clone();
            move || {
                let key = download::key().context("this build has no key for updates")?;
                install::clean_up(kind, &directory, Some(&release.package.name));
                let file = download::fetch(&release, &key, &directory)?;
                install::prepare(kind, &file, &release.version.to_string(), &directory)
            }
        });
        let prepared = prepared.await?;
        this.update(cx, |this, cx| {
            tracing::info!(version = %release.version, "an update is ready");
            this.prepared = Some(prepared);
            this.release = Some(release);
            this.set_status(Status::Ready, cx);
            // On macOS the first one asks for permission.
            if !package::is_driven() {
                let notification = SystemNotification {
                    tag: NOTIFICATION.into(),
                    title: package::NAME.into(),
                    body: format!("A new version of {} is ready to install.", package::NAME).into(),
                    actions: Vec::new(),
                };
                notify::post(notification, false, cx);
            }
        })
    }

    fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(prepared) = self.prepared.as_ref().filter(|_| self.status == Status::Ready) else { return };
        self.is_restarting = true;
        let program = match prepared {
            Prepared::Swap { old, .. } => Some(old.clone()),
            Prepared::Setup(_) => None,
        };
        self.set_status(Status::Installing, cx);
        cx.defer(move |cx| match program {
            Some(program) if !package::is_driven() => {
                // A directory is not a program, a bundle and an image are.
                let is_directory = package::kind() == Some(Kind::Tar);
                cx.set_restart_path(if is_directory { program.join(package::PROGRAM) } else { program });
                cx.restart();
            }
            _ => cx.quit(),
        });
    }

    /// What is left to do when `wavesrv` is gone.
    fn on_quit(&mut self) -> impl FnOnce() + use<> {
        let is_restarting = self.is_restarting;
        let is_wanted = is_restarting || self.settings.as_ref().is_some_and(|settings| settings.on_quit);
        let prepared = self.prepared.take().filter(|_| is_wanted);
        move || {
            let Some(prepared) = prepared else { return };
            match install::install(prepared, is_restarting) {
                Ok(_) => tracing::info!("the update is in place"),
                Err(error) => tracing::error!("the update failed: {error:#}"),
            }
            #[cfg(all(feature = "driver", unix))]
            if is_restarting && package::is_driven() {
                start_driven();
            }
        }
    }
}

/// GPUI starts a bundle through the system, which would put it on the desktop
/// and away from the pipes of the UI check. This one inherits them.
#[cfg(all(feature = "driver", unix))]
fn start_driven() {
    let wait = r#"while kill -0 "$0" 2>/dev/null; do sleep 0.1; done; exec "$1""#;
    let Ok(program) = std::env::current_exe() else { return };
    let process = std::process::id().to_string();
    let started = std::process::Command::new("/bin/sh").arg("-c").arg(wait).arg(process).arg(program).spawn();
    if let Err(error) = started {
        tracing::error!(%error, "the app does not start again");
    }
}

/// A click on the notification asks the same as one on the banner. Whoever
/// handles the responses of notifications passes them on.
pub fn on_notification(response: &SystemNotificationResponse, cx: &mut App) {
    if response.tag == NOTIFICATION {
        cx.activate(true);
        act(cx);
    }
}

/// The user wants to know, so there is an answer in any case.
pub fn check_now(cx: &mut App) {
    let updater = Updater::entity(cx);
    if updater.read(cx).kind.is_none() {
        return tell("This copy was built from the source code, so there are no updates for it.", cx);
    }
    let (asker, answer) = oneshot::channel();
    updater.update(cx, |updater, cx| {
        updater.askers.push(asker);
        updater.check(cx);
    });
    cx.spawn(async move |cx| {
        let Ok(problem) = answer.await else { return };
        cx.update(|cx| match (problem, updater.read(cx).status) {
            (Some(problem), _) => tell(format!("Looking for updates failed: {problem}"), cx),
            (None, Status::UpToDate) => tell("There are currently no updates available.", cx),
            // The banner says the rest.
            _ => {}
        });
    })
    .detach();
}

/// What a click on the banner does: asks whether to restart, or shows where the
/// new version is.
fn act(cx: &mut App) {
    let updater = Updater::entity(cx);
    let updater = updater.read(cx);
    let Some(release) = updater.release.clone() else { return };
    match updater.status {
        Status::Available => cx.open_url(&release.page),
        Status::Ready => in_window(cx, move |window, cx| {
            window.open_alert_dialog(cx, move |dialog, _, _| {
                dialog
                    .confirm()
                    .title(release.title.clone())
                    .description("A new version has been downloaded. Restart the application to apply the updates.")
                    .ok_text("Restart")
                    .cancel_text("Later")
                    .on_ok(|_, _, cx| {
                        Updater::entity(cx).update(cx, Updater::restart);
                        true
                    })
            });
        }),
        _ => {}
    }
}

fn tell(text: impl Into<SharedString>, cx: &mut App) {
    let text = text.into();
    in_window(cx, move |window, cx| {
        window
            .open_alert_dialog(cx, move |dialog, _, _| dialog.title("Updates").description(text.clone()).ok_text("Ok"));
    });
}

/// Later, as a click comes from a window that is busy with it.
fn in_window(cx: &mut App, act: impl FnOnce(&mut Window, &mut App) + 'static) {
    cx.defer(|cx| {
        if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
            let _ = window.update(cx, |_, window, cx| act(window, cx));
        }
    });
}

/// The button in the tab bar; nothing while there is no update.
pub struct UpdateBanner {
    _events: [Subscription; 2],
}

impl UpdateBanner {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let updater = Updater::entity(cx);
        let changes = cx.observe(&updater, |_, _, cx| cx.notify());
        // Timers stand still while the computer sleeps.
        let activation = cx.observe_window_activation(window, move |_, window, cx| {
            if window.is_window_active() {
                updater.update(cx, Updater::check_when_due);
            }
        });
        Self { _events: [changes, activation] }
    }
}

impl Render for UpdateBanner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let updater = Updater::entity(cx);
        let updater = updater.read(cx);
        let (label, hint) = match updater.status {
            Status::Ready => ("Update", SharedString::from("Click to Install Update")),
            Status::Available => {
                let version = updater.release.as_ref().map(|release| release.version.to_string());
                ("Update", format!("Version {} is out: click to see it", version.unwrap_or_default()).into())
            }
            Status::Downloading => ("Downloading", "Downloading".into()),
            Status::Installing => ("Installing", "Installing".into()),
            Status::UpToDate | Status::Checking | Status::Error => return div().into_any_element(),
        };
        let accent = Colors::get(cx).accent;
        let on_accent = cx.theme().primary_foreground;
        div()
            .id("update-banner")
            .role(Role::Button)
            .aria_label(label)
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(22.0))
            .px_2()
            .rounded(px(2.0))
            .bg(accent)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(on_accent)
            .child(icon("download").xsmall())
            .child(label)
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .when(matches!(updater.status, Status::Ready | Status::Available), |banner| {
                banner.cursor_pointer().hover(|style| style.bg(accent.opacity(0.85))).on_click(|_, _, cx| act(cx))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use semver::Version;
    use wave_backend::rpc::SettingsType;

    use super::Settings;

    #[test]
    fn a_version_follows_its_own_channel_until_the_settings_name_one() {
        let of = |channel: &str, version: &str| {
            let settings = SettingsType { autoupdate_channel: channel.into(), ..Default::default() };
            Settings::of(&settings, &Version::parse(version).unwrap()).channel
        };
        assert_eq!(of("", "1.0.0"), "latest");
        assert_eq!(of("", "1.0.0-beta.1"), "beta");
        assert_eq!(of("latest", "1.0.0-beta.1"), "latest");
    }

    #[test]
    fn it_does_not_ask_all_the_time() {
        let settings = SettingsType { autoupdate_intervalms: 0.0, ..Default::default() };
        let settings = Settings::of(&settings, &Version::new(1, 0, 0));
        assert_eq!(settings.interval, Duration::from_secs(60));
        assert!(!settings.is_enabled);
    }
}
