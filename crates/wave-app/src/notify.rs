//! Notifications of the system: what `wsh notify` sends, commands that took
//! long, and agents that wait for an answer. A click leads to the tab.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::*;
use serde::Deserialize;
use wave_backend::rpc::event;

use crate::state::{AppState, Listener, listen};
use crate::windows;

const DEFAULT_THRESHOLD_MS: i64 = 30_000;
/// Commands that finish within this time share one notification.
const TOGETHER: Duration = Duration::from_secs(5);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Activity {
    #[serde(rename = "blockid")]
    block: String,
    state: String,
    #[serde(rename = "durationms")]
    duration: i64,
    command: String,
    #[serde(rename = "agentkind")]
    agent: String,
    #[serde(rename = "tabid")]
    tab: String,
    #[serde(rename = "tabname")]
    tab_name: String,
    #[serde(rename = "workspaceid")]
    workspace: String,
}

struct Finished {
    tab: String,
    tab_name: String,
    text: String,
}

struct Notifier {
    /// By window; empty for a workspace that no window shows.
    waiting: HashMap<String, (Vec<Finished>, Task<()>)>,
    next: usize,
    /// Where a click on a notification leads, by its tag: window and tab.
    targets: HashMap<SharedString, (String, String)>,
    _activity: Listener,
}

struct Shared(Entity<Notifier>);

impl Global for Shared {}

pub fn start(cx: &mut App) {
    let Some(client) = AppState::client(cx).filter(|_| !cx.has_global::<Shared>()) else { return };
    let notifier = cx.new(|cx| {
        let activity = listen(cx, &client, event::BLOCK_TERMACTIVITY, None, |this: &mut Notifier, event, cx| {
            match Activity::deserialize(&event.data) {
                Ok(activity) => this.on_activity(activity, cx),
                Err(error) => tracing::warn!(%error, "unreadable terminal activity"),
            }
        });
        Notifier { waiting: HashMap::new(), next: 0, targets: HashMap::new(), _activity: activity }
    });
    cx.set_global(Shared(notifier));
}

/// A click on a notification; the app has one handler for all of them.
pub fn on_response(response: &SystemNotificationResponse, cx: &mut App) {
    let Some(notifier) = cx.try_global::<Shared>().map(|shared| shared.0.clone()) else { return };
    let target = notifier.update(cx, |this, _| this.targets.remove(&response.tag));
    if let Some((window, tab)) = target {
        go_to(window, tab, cx);
    }
}

fn go_to(window: String, tab: String, cx: &mut App) {
    if window.is_empty() {
        return cx.activate(true);
    }
    windows::focus_then(
        &window,
        move |view, window, cx| {
            if !tab.is_empty() {
                view.show_tab(&tab, window, cx);
            }
        },
        cx,
    );
}

/// `window` and `tab` are where a click leads; either may be empty.
pub fn show(title: String, body: String, is_silent: bool, window: String, tab: String, cx: &mut App) {
    if let Some(Shared(notifier)) = cx.try_global::<Shared>() {
        notifier.clone().update(cx, |this, cx| this.show(title, body, is_silent, window, tab, cx));
    }
}

/// GPUI's notifications never make a sound on macOS and Windows. On Linux the
/// desktop decides, as it does for Wave.
pub fn post(notification: SystemNotification, is_silent: bool, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if !is_silent && aloud::is_possible() {
        // The system's service may let it wait.
        return blocking::unblock(move || aloud::post(&notification)).detach();
    }
    #[cfg(target_os = "windows")]
    if !is_silent {
        aloud::play();
    }
    #[cfg(target_os = "linux")]
    let _ = is_silent;
    cx.show_system_notification(notification);
}

/// The same request as GPUI's, with a sound. A click on it comes to GPUI's
/// delegate of the notification centre, which knows it by the tag.
#[cfg(target_os = "macos")]
mod aloud {
    use block2::RcBlock;
    use gpui_kit::SystemNotification;
    use objc2::rc::autoreleasepool;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest, UNNotificationSound,
        UNUserNotificationCenter,
    };

    /// The centre ends a program that is in no bundle.
    pub fn is_possible() -> bool {
        NSBundle::mainBundle().bundleIdentifier().is_some()
    }

    pub fn post(notification: &SystemNotification) {
        autoreleasepool(|_| {
            let center = UNUserNotificationCenter::currentNotificationCenter();
            // The system asks the user once and remembers the answer.
            let answered = RcBlock::new(|is_granted: Bool, _: *mut NSError| {
                if !is_granted.as_bool() {
                    tracing::info!("the user does not want notifications");
                }
            });
            let wanted = UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound;
            center.requestAuthorizationWithOptions_completionHandler(wanted, &answered);
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&notification.title));
            content.setBody(&NSString::from_str(&notification.body));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let tag = NSString::from_str(&notification.tag);
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&tag, &content, None);
            let posted = RcBlock::new(|error: *mut NSError| {
                // SAFETY: the system passes a valid error or null, for as long as this runs.
                if let Some(error) = unsafe { error.as_ref() } {
                    tracing::warn!(error = %error.localizedDescription(), "a notification is not shown");
                }
            });
            center.addNotificationRequest_withCompletionHandler(&request, Some(&posted));
        });
    }
}

#[cfg(target_os = "windows")]
mod aloud {
    use ::windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    use ::windows::core::w;

    /// The sound that a notification has unless it says otherwise.
    pub fn play() {
        // SAFETY: the name is a constant that ends with a zero, and the sound is
        // the user's own, so there is no module to keep.
        let is_played = unsafe { PlaySoundW(w!("Notification.Default"), None, SND_ALIAS | SND_ASYNC | SND_NODEFAULT) };
        if !is_played.as_bool() {
            tracing::debug!("no sound for a notification");
        }
    }
}

/// Who looks at the window sees what finished there.
pub fn on_focused(window: &str, cx: &mut App) {
    if let Some(Shared(notifier)) = cx.try_global::<Shared>() {
        notifier.clone().update(cx, |this, _| this.waiting.remove(window));
    }
}

impl Notifier {
    fn show(&mut self, title: String, body: String, is_silent: bool, window: String, tab: String, cx: &mut App) {
        self.next += 1;
        let tag: SharedString = format!("wave-{}", self.next).into();
        self.targets.insert(tag.clone(), (window, tab));
        let notification = SystemNotification { tag, title: title.into(), body: body.into(), actions: Vec::new() };
        post(notification, is_silent, cx);
    }

    fn on_activity(&mut self, activity: Activity, cx: &mut Context<Self>) {
        if activity.block.is_empty() {
            return;
        }
        let window = windows::of_workspace(&activity.workspace, cx);
        if window.as_ref().is_some_and(|(_, is_active)| *is_active) {
            return;
        }
        let window = window.map(|(id, _)| id).unwrap_or_default();
        let tab_name = if activity.tab_name.is_empty() { "Terminal".into() } else { activity.tab_name };
        match activity.state.as_str() {
            "waiting" => {
                let title = format!("{} is waiting for you", agent(&activity.agent));
                self.show(title, tab_name, false, window, activity.tab, cx);
            }
            "done" => {
                let config = AppState::config(cx);
                let threshold = config.settings.notify_commanddonethresholdms.unwrap_or(DEFAULT_THRESHOLD_MS);
                if !config.settings.notify_commanddone || activity.duration < threshold {
                    return;
                }
                let text = if activity.command.is_empty() { "Command finished".into() } else { activity.command };
                let finished = Finished { tab: activity.tab, tab_name, text };
                if let Some((waiting, _)) = self.waiting.get_mut(&window) {
                    return waiting.push(finished);
                }
                let send = cx.spawn({
                    let window = window.clone();
                    async move |this, cx| {
                        cx.background_executor().timer(TOGETHER).await;
                        let _ = this.update(cx, |this, cx| this.send(window, cx));
                    }
                });
                self.waiting.insert(window, (vec![finished], send));
            }
            _ => {}
        }
    }

    fn send(&mut self, window: String, cx: &mut Context<Self>) {
        let Some((finished, task)) = self.waiting.remove(&window) else { return };
        // It is the one that runs this.
        task.detach();
        let (title, body) = summary(&finished);
        let tab = finished.last().map(|last| last.tab.clone()).unwrap_or_default();
        self.show(title, body, false, window, tab, cx);
    }
}

/// `claude` as a name.
fn agent(kind: &str) -> String {
    let mut letters = kind.chars();
    letters.next().map_or_else(|| "Agent".into(), |first| first.to_uppercase().chain(letters).collect())
}

fn summary(finished: &[Finished]) -> (String, String) {
    match finished {
        [one] => (one.tab_name.clone(), one.text.clone()),
        many => {
            let lines: Vec<String> = many.iter().map(|one| format!("{}: {}", one.tab_name, one.text)).collect();
            (format!("{} commands finished", many.len()), lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Finished, agent, summary};

    #[test]
    fn several_commands_share_a_notification() {
        let finished = |tab: &str, text: &str| Finished { tab: "id".into(), tab_name: tab.into(), text: text.into() };
        assert_eq!(summary(&[finished("T1", "make")]), ("T1".into(), "make".into()));
        assert_eq!(
            summary(&[finished("T1", "make"), finished("T2", "cargo test")]),
            ("2 commands finished".into(), "T1: make\nT2: cargo test".into())
        );
    }

    #[test]
    fn an_agent_has_a_name() {
        assert_eq!((agent("claude"), agent("")), ("Claude".into(), "Agent".into()));
    }
}
