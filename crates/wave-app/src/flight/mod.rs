//! Wave's flight recorder: `blackbox` watches this run from outside, and a
//! crash, a hang or a panic becomes a report. With consent (`debug:reports`) it
//! goes to GitHub as an issue.
//!
//! What [`note`] and [`blackbox::set`] get is a part of that issue. So it names
//! kinds and numbers only: no path, no address, no title, nothing that somebody
//! typed. The log can have those, and it stays on this computer.

mod meters;
mod offer;

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use blackbox::issue::{GitHub, compose, is_repo, link};
use blackbox::redact::Redactor;
use blackbox::report::{Delivery, Kind, Report};
use blackbox::vitals::Group;
use blackbox::{Event, Recorder, Sending, When};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::*;
use wave_backend::rpc::SettingsType;
use wave_backend::{LastWords, Meta};

pub use self::meters::{Slow, slowest};
pub use self::offer::describe_problem;
use crate::pane::Placement;
use crate::state::{AppEvent, AppState};
use crate::{notify, package, windows};
pub use blackbox::note;

/// In the data directory.
const FOLDER: &str = "blackbox";
/// The crates that are this program; `waveterm` is the one of `main.rs`.
const OWN: [&str; 3] = ["waveterm", "wave_backend", "wave_term"];
pub const SERVER: &str = "wavesrv";
pub const WEB: &str = "web";
/// Of the app, `wavesrv` and the web pages together. What runs in a terminal is
/// not a part of it.
const MEMORY_LIMIT_MB: f32 = 4096.0;
const NOTIFICATION: &str = "report ";

/// Processes that belong to the app, by a part of their path.
pub fn groups() -> Vec<Group> {
    let web = if cfg!(windows) { "msedgewebview2" } else { "WebKit" };
    vec![Group::new(SERVER, "wavesrv"), Group::new(WEB, web)]
}

/// The guard starts, and crashes are caught from here on. What it tells is for
/// [`init`].
pub fn start(data: &Path) -> UnboundedReceiver<Event> {
    let (sender, events) = unbounded();
    let recorder = Recorder::new(package::NAME, package::VERSION, data.join(FOLDER))
        .own(&OWN)
        .memory_limit_mb(Some(MEMORY_LIMIT_MB))
        .on_event(move |event| drop(sender.unbounded_send(event)));
    let recorder = groups().iter().fold(recorder, |recorder, group| recorder.group(&group.name, &group.path));
    let recorder = match package::built() {
        Some(at) => recorder.built(at),
        None => recorder,
    };
    if let Err(error) = recorder.start() {
        tracing::warn!(error = format!("{error:#}"), "a crash will leave no report");
    }
    blackbox::set("package", package::kind().map_or_else(|| "cargo".into(), |kind| format!("{kind:?}")));
    note("started");
    events
}

pub enum FlightEvent {
    /// There is another report, or something became of one.
    Reports,
}

struct Flight {
    /// The user heard of these in this run.
    told: HashSet<String>,
    /// The settings are known, and what an earlier run left was looked at.
    is_ready: bool,
    /// From an earlier run, for the first window that can ask about it.
    left: Option<Report>,
    /// There is one question in a run; others would only be in the way.
    has_asked: bool,
    started: jiff::Timestamp,
    overlay: ::gpui::DebugFrameOverlayMode,
}

impl EventEmitter<FlightEvent> for Flight {}

struct Shared(Entity<Flight>);

impl Global for Shared {}

/// After [`AppState::start`].
pub fn init(mut events: UnboundedReceiver<Event>, cx: &mut App) {
    let flight = cx.new(|cx: &mut Context<Flight>| {
        cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
            if matches!(event, AppEvent::Config) {
                this.on_config(cx);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.on_event(event, cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
        Flight {
            told: HashSet::new(),
            is_ready: false,
            left: None,
            has_asked: false,
            started: jiff::Timestamp::now(),
            overlay: ::gpui::DebugFrameOverlayMode::default(),
        }
    });
    cx.set_global(Shared(flight));
    meters::start(cx);
}

/// Hears when the reports are others.
pub fn follow<V: 'static>(cx: &mut Context<V>, mut act: impl FnMut(&mut V, &mut Context<V>) + 'static) -> Subscription {
    let flight = cx.global::<Shared>().0.clone();
    cx.subscribe(&flight, move |this, _, FlightEvent::Reports, cx| act(this, cx))
}

/// The same with the window.
pub fn follow_in<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    mut act: impl FnMut(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> Subscription {
    let flight = cx.global::<Shared>().0.clone();
    cx.subscribe_in(&flight, window, move |this, _, FlightEvent::Reports, window, cx| act(this, window, cx))
}

fn sending(settings: &SettingsType) -> Sending {
    let when = match settings.debug_reports.as_str() {
        "always" => When::Always,
        "never" => When::Never,
        _ => When::Ask,
    };
    Sending { repo: Some(settings.debug_reportrepo.clone()).filter(|repo| is_repo(repo)), when }
}

impl Flight {
    fn on_config(&mut self, cx: &mut Context<Self>) {
        let sending = sending(&AppState::config(cx).settings);
        if let Err(error) = blackbox::set_sending(sending) {
            tracing::warn!(error = format!("{error:#}"), "what happens with reports is not stored");
        }
        if std::mem::replace(&mut self.is_ready, true) {
            return;
        }
        // An earlier run may have ended before it could ask.
        let left = blocking::unblock(|| blackbox::inbox().map(|inbox| inbox.all()).unwrap_or_default());
        cx.spawn(async move |this, cx| {
            let left = left.await;
            this.update(cx, |this, cx| {
                // The last one is what the user wonders about.
                for report in left {
                    this.tell(report, cx);
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Reported(report) => {
                tracing::warn!(id = report.id, count = report.count, "reported: {}", report.title());
                match report.kind {
                    // Its user waits for it.
                    Kind::Asked if report.at >= self.started => show(&report.id, cx),
                    // Otherwise the settings come first.
                    _ if self.is_ready => self.tell(*report, cx),
                    _ => {}
                }
            }
            Event::Sent { id, url } => {
                tracing::info!(id, url, "a report was sent");
                if self.told.insert(id) {
                    post(&url, "A problem was reported", "Click to see the issue on GitHub.".into(), cx);
                }
            }
            Event::Unsent { id, why } => {
                tracing::warn!(id, why, "a report was not sent");
                if self.told.insert(id.clone()) {
                    post(&id, "A report could not be sent", why, cx);
                }
            }
        }
        cx.emit(FlightEvent::Reports);
    }

    /// Asks about a report, once in a run. After a crash that is a dialog, as
    /// the user wonders anyway; while they work it is a notification.
    fn tell(&mut self, report: Report, cx: &mut Context<Self>) {
        let when = sending(&AppState::config(cx).settings).when;
        let is_new = report.kind.is_fault() && report.delivery == Delivery::New;
        if !is_new || when == When::Never || self.told.contains(&report.id) {
            return;
        }
        if when == When::Always {
            // The guard sends its own; this one is from before it was allowed,
            // or nobody could be reached.
            if report.at < self.started {
                let sent = send(&report.id, cx);
                cx.spawn(async move |this, cx| {
                    let event = match sent.await {
                        Ok(url) => Event::Sent { id: report.id, url },
                        Err(error) => Event::Unsent { id: report.id, why: format!("{error:#}") },
                    };
                    this.update(cx, |this, cx| this.on_event(event, cx))
                })
                .detach_and_log_err(cx);
            }
            return;
        }
        self.told.insert(report.id.clone());
        if report.at < self.started {
            if !std::mem::replace(&mut self.has_asked, true) {
                self.left = Some(report);
                windows::in_current(|_, window, cx| offer(window, cx), cx);
            }
        } else {
            let body = format!("{}. Click to see the report.", offer::headline(&report));
            post(&report.id, "Wave noticed a problem", body, cx);
        }
    }
}

/// Asks about what an earlier run left, once there is a window for it.
pub fn offer(window: &mut Window, cx: &mut App) {
    let flight = cx.global::<Shared>().0.clone();
    if let Some(report) = flight.update(cx, |this, _| this.left.take()) {
        offer::open(report, window, cx);
    }
}

/// `target` is where a click leads: a report or an address.
fn post(target: &str, title: &str, body: String, cx: &mut App) {
    let notification = SystemNotification {
        tag: format!("{NOTIFICATION}{target}").into(),
        title: title.to_owned().into(),
        body: body.into(),
        actions: Vec::new(),
    };
    notify::post(notification, true, cx);
}

/// The app has one handler for all notifications.
pub fn on_notification(response: &SystemNotificationResponse, cx: &mut App) {
    match response.tag.strip_prefix(NOTIFICATION) {
        Some(url) if url.starts_with("https://") => cx.open_url(url),
        Some(id) => show(id, cx),
        None => {}
    }
}

/// The report in a pane, with everything that would be sent.
pub fn show(id: &str, cx: &mut App) {
    cx.activate(true);
    let meta = [("view", "debug"), ("debug:tab", "reports"), ("debug:report", id)];
    open_pane(&meta, Placement::Ephemeral, cx);
}

pub fn open_pane(meta: &[(&str, &str)], placement: Placement, cx: &mut App) {
    let meta: Meta = meta.iter().map(|(key, value)| ((*key).to_owned(), (*value).into())).collect();
    windows::in_current(move |view, window, cx| view.open_block(meta, placement, window, cx), cx);
}

/// Tells the views after something was done with a report.
pub fn changed(cx: &mut App) {
    cx.global::<Shared>().0.clone().update(cx, |_, cx| cx.emit(FlightEvent::Reports));
}

/// Sends a report now, and gives the address of its issue.
pub fn send(id: &str, cx: &App) -> Task<Result<String>> {
    let sending = sending(&AppState::config(cx).settings);
    let id = id.to_owned();
    cx.background_spawn(blocking::unblock(move || {
        let Some(repo) = sending.repo else { bail!("the setting `debug:reportrepo` names no repository") };
        let inbox = blackbox::inbox().context("nothing is recorded in this run")?;
        let report = inbox.find(&id)?;
        let outcome = GitHub::new(&repo)?.tell(&inbox, &report, &Redactor::new())?;
        Ok(outcome.url().to_owned())
    }))
}

/// GitHub's page for a new issue with the report in it, for those without `gh`.
pub fn page(report: &Report, cx: &App) -> Option<String> {
    let repo = sending(&AppState::config(cx).settings).repo?;
    Some(link(&repo, &compose(report, &Redactor::new())))
}

/// `wavesrv` ended by itself.
pub fn server_failed(last_words: LastWords) {
    note("wavesrv ended by itself");
    let tell = move || {
        let LastWords { version, status, said } = last_words;
        if let Err(error) = blackbox::part_failed(SERVER, &version, &said, &status) {
            tracing::warn!(error = format!("{error:#}"), "the end of wavesrv leaves no report");
        }
    };
    blocking::unblock(tell).detach();
}

/// Frame times in a corner of every window: hidden, short, with all numbers.
pub fn cycle_overlay(cx: &mut App) {
    let flight = cx.global::<Shared>().0.clone();
    let mode = flight.update(cx, |this, _| {
        this.overlay = this.overlay.next();
        this.overlay
    });
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| window.set_debug_frame_overlay_mode(mode));
    }
}
