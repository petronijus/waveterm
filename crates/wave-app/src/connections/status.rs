//! What a connection's status means to the user: the look of its button in the
//! header and the notice over the pane. Without any drawing.

use std::collections::BTreeMap;

use wave_backend::rpc::{BlockJobStatusData, ConnKeywords, ConnStatus, FullConfigType};
use wave_backend::{Meta, rpc};

/// Below this the notice's buttons are icons.
pub const NARROW: f32 = 350.0;
/// Below this an error does not fit.
const ERROR_WIDTH: f32 = 250.0;
/// How long a durable session gets to come back after its connection did.
pub const SESSION_GRACE_MS: i64 = 20_000;
const CONNECTION_COLORS: [u32; 8] = [0x53b4ea, 0xaa67ff, 0xfda7fd, 0xef476f, 0x497bf8, 0xffa24e, 0xdbde52, 0xbd93f9];

pub const GIT_BASH: &str = "local:gitbash";

/// This computer, whatever shell it runs.
pub fn is_local(name: &str) -> bool {
    name.is_empty() || name == "local" || name.starts_with("local:")
}

pub fn is_wsl(name: &str) -> bool {
    name.starts_with("wsl://")
}

pub fn is_connected(status: &ConnStatus) -> bool {
    status.status == "connected"
}

/// Of a connection `wavesrv` said nothing about.
pub fn unknown(name: &str) -> ConnStatus {
    let is_local = is_local(name);
    ConnStatus {
        connection: name.into(),
        connected: is_local,
        status: if is_local { "connected" } else { "disconnected" }.into(),
        ..Default::default()
    }
}

/// Connections that are up have a colour each, as long as there are enough.
pub fn color(status: Option<&ConnStatus>) -> u32 {
    let number = status.map_or(1, |status| status.active_conn_num).rem_euclid(CONNECTION_COLORS.len() as i64);
    // Wave counts from one, and the eighth is number zero.
    CONNECTION_COLORS[(number as usize + CONNECTION_COLORS.len() - 1) % CONNECTION_COLORS.len()]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Secondary,
    Grey,
    Warning,
    Error,
    Connection(u32),
}

/// The button in the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub icon: &'static str,
    pub tone: Tone,
    pub spins: bool,
    pub is_crossed: bool,
    /// The whole truth, for its tooltip.
    pub title: String,
}

pub fn look(name: &str, status: &ConnStatus, local_name: &str) -> Look {
    let plain = |icon, tone, title| Look { icon, tone, spins: false, is_crossed: false, title };
    if name == GIT_BASH {
        return plain("laptop", Tone::Secondary, "Connected to Git Bash".into());
    }
    if is_local(name) {
        let title = if local_name.is_empty() { String::new() } else { format!(" ({local_name})") };
        return plain("laptop", Tone::Secondary, format!("Connected to Local Machine{title}"));
    }
    const LINK: &str = "arrow-right-arrow-left";
    match status.status.as_str() {
        "connecting" if status.reconnect_attempt > 0 => Look {
            spins: true,
            ..plain("rotate", Tone::Warning, format!("Reconnecting to {name} (attempt {})", status.reconnect_attempt))
        },
        "connecting" => Look { spins: true, ..plain("spinner", Tone::Warning, format!("Connecting to {name}")) },
        "disconnected" if status.reconnect_next_attempt > 0 => {
            plain("clock", Tone::Grey, format!("Disconnected from {name} — retrying soon"))
        }
        "error" => {
            let error = if status.error.is_empty() { String::new() } else { format!(" ({})", status.error) };
            Look { is_crossed: true, ..plain(LINK, Tone::Error, format!("Error connecting to {name}{error}")) }
        }
        _ if !status.connected => {
            Look { is_crossed: true, ..plain(LINK, Tone::Grey, format!("Disconnected from {name}")) }
        }
        _ => match status.conn_health_status.as_str() {
            health @ ("degraded" | "stalled") => {
                Look { is_crossed: true, ..plain("signal", Tone::Warning, format!("Connection {health}: {name}")) }
            }
            _ => plain(LINK, Tone::Connection(color(Some(status))), format!("Connected to {name}")),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Connect,
    /// Drops a connection that looks alive.
    ForceConnect,
    Disconnect,
    StopRetrying,
    RetrySession,
    StartSession,
    DisableWsh,
    DismissWsh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub act: Act,
    pub label: &'static str,
    pub icon: &'static str,
    pub is_primary: bool,
}

/// What lies over the top of a pane while its connection is not well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub icon: &'static str,
    pub tone: Tone,
    pub spins: bool,
    pub title: String,
    pub details: Vec<String>,
    /// Long texts that the user may want to take along.
    pub errors: Vec<String>,
    pub buttons: Vec<Button>,
    /// Says how long something takes, so it has to be drawn again every second.
    pub ticks: bool,
}

impl Notice {
    fn new(icon: &'static str, tone: Tone, title: impl Into<String>) -> Self {
        Self {
            icon,
            tone,
            spins: false,
            title: title.into(),
            details: Vec::new(),
            errors: Vec::new(),
            buttons: Vec::new(),
            ticks: false,
        }
    }

    fn working(title: impl Into<String>) -> Self {
        Self { spins: true, ..Self::new("spinner", Tone::Warning, title) }
    }

    fn detail(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        if !text.is_empty() {
            self.details.push(text);
        }
        self
    }

    fn button(mut self, act: Act, label: &'static str, icon: &'static str) -> Self {
        self.buttons.push(Button { act, label, icon, is_primary: false });
        self
    }

    fn connect(self, label: &'static str) -> Self {
        self.button(Act::Connect, label, "rotate-right")
    }

    fn stop(self) -> Self {
        self.button(Act::StopRetrying, "Stop", "hand")
    }
}

/// What a notice depends on besides the connection.
#[derive(Debug, Clone, Default)]
pub struct Situation<'a> {
    /// In milliseconds since 1970, as in the status.
    pub now: i64,
    pub width: f32,
    pub is_choosing: bool,
    /// `conn:wshenabled` of the connection.
    pub is_wsh_wanted: bool,
    /// Only of a terminal that is configured to have one.
    pub session: Option<&'a BlockJobStatusData>,
    /// Since when the session is gone although its connection is there.
    pub session_lost: Option<i64>,
}

pub fn notice(name: &str, status: &ConnStatus, situation: &Situation) -> Option<Notice> {
    let is_up = is_connected(status);
    let is_down = matches!(status.status.as_str(), "disconnected" | "error");
    let retries = status.can_auto_reconnect && !status.suppress_auto_reconnect;
    let permanent = permanent_error(&status.error_code);

    if is_up && !status.wsh_error.is_empty() && situation.is_wsh_wanted {
        let mut notice = Notice::new("triangle-exclamation", Tone::Warning, format!("Connected to \"{name}\""))
            .button(Act::DisableWsh, "always disable wsh", "ban")
            .button(Act::DismissWsh, "Dismiss", "xmark");
        notice.errors.push(format!("unable to use wsh: {}", status.wsh_error));
        return Some(notice);
    }
    if is_up && status.conn_health_status == "stalled" {
        return Some(stalled(name, status, retries, situation.now));
    }
    if is_up {
        return situation.session.and_then(|session| session_notice(session, situation));
    }
    if status.auth_queue_waiting && (is_down || status.status == "connecting") {
        return Some(
            Notice::new("hourglass-half", Tone::Warning, format!("Waiting to sign in to \"{name}\"…"))
                .detail("Waiting for another sign-in to finish…"),
        );
    }
    let is_retrying = retries && status.status == "connecting" && status.reconnect_attempt > 0;
    let is_counting = retries && status.status == "disconnected" && status.reconnect_next_attempt > 0;
    let gave_up = status.reconnect_gave_up && is_down && permanent.is_none();
    let is_disconnected = permanent.is_some()
        || (status.status == "disconnected" && !status.connected && !retries)
        || (status.suppress_auto_reconnect && is_down);
    // It retries by itself, and says so in a moment: a short loss of the
    // network should not flash.
    let is_brief = retries && status.status == "disconnected";
    if !(is_retrying || is_counting || gave_up || is_disconnected) && (situation.is_choosing || is_brief) {
        return None;
    }
    if status.flapping_mode {
        let attempt = match status.reconnect_attempt {
            attempt if attempt > 0 => format!(" (attempt {attempt})"),
            _ => String::new(),
        };
        return Some(Notice::working(format!("Network unstable — retrying…{attempt}")));
    }
    if is_retrying {
        let attempt = status.reconnect_attempt;
        return Some(Notice::working(format!("Attempt {attempt} — connecting to \"{name}\"…")).stop());
    }
    if is_counting {
        return Some(counting(status, situation.now));
    }
    if gave_up {
        return Some(given_up(name, status));
    }
    if is_disconnected {
        return Some(disconnected(name, status, permanent, situation.now));
    }
    if status.status == "connecting" {
        return Some(Notice::working(format!("Connecting to \"{name}\"...")));
    }
    let mut notice = Notice::new("triangle-exclamation", Tone::Warning, format!("Disconnected from \"{name}\""))
        .connect("Reconnect");
    if status.status == "error" && !status.error.is_empty() && situation.width >= ERROR_WIDTH {
        notice.errors.push(format!("error: {}", status.error));
    }
    Some(notice)
}

fn stalled(name: &str, status: &ConnStatus, retries: bool, now: i64) -> Notice {
    let since = status.last_activity_before_stalled_time;
    let silence = if since > 0 { elapsed(now - since) } else { String::new() };
    let silence = if silence.is_empty() { silence } else { format!(" (no activity for {silence})") };
    let mut notice =
        Notice::new("triangle-exclamation", Tone::Warning, format!("Connection to \"{name}\" is stalled{silence}"))
            .detail(if retries { "Attempting to recover automatically…" } else { "" })
            .button(Act::ForceConnect, "Reconnect Now", "rotate-right")
            .button(Act::Disconnect, "Disconnect", "link-slash");
    notice.buttons[0].is_primary = true;
    notice.ticks = since > 0;
    notice
}

fn counting(status: &ConnStatus, now: i64) -> Notice {
    let title = match countdown(status.reconnect_next_attempt, now) {
        Some(left) => format!("Retrying in {left}"),
        None => "Retrying now…".into(),
    };
    let mut notice = Notice::new("clock", Tone::Grey, title);
    if !status.reconnect_error.is_empty() {
        notice = notice.detail(format!("Last attempt failed: {}", status.reconnect_error));
    }
    Notice { ticks: status.reconnect_next_attempt > now, ..notice.stop().connect("Reconnect now") }
}

/// Wave stopped trying, and why.
fn given_up(name: &str, status: &ConnStatus) -> Notice {
    let notice = |icon, tone, title: &str| Notice::new(icon, tone, format!("{title} — \"{name}\""));
    let notice = match status.reconnect_stop_reason.as_str() {
        "max-duration" => {
            let recovery = "Will try again when the network returns or you click Reconnect.";
            let detail = match status.reconnect_error.as_str() {
                "" => recovery.into(),
                error => format!("Last error: {error}. {recovery}"),
            };
            notice("circle-pause", Tone::Grey, "Auto-retry paused after the time limit").detail(detail)
        }
        "auth-failed" => notice("key", Tone::Error, "Authentication failed")
            .detail("Check your credentials and click Reconnect to try again.")
            .detail(&*status.error),
        "connection-refused" => notice("plug-circle-xmark", Tone::Warning, "SSH refused the connection")
            .detail("The server may be starting up — click Reconnect when ready."),
        _ => notice("circle-pause", Tone::Grey, "Auto-retry stopped"),
    };
    notice.connect("Reconnect")
}

fn disconnected(name: &str, status: &ConnStatus, permanent: Option<(&str, &str)>, now: i64) -> Notice {
    if let Some((title, hint)) = permanent {
        return Notice::new("shield-halved", Tone::Error, format!("{title} — \"{name}\""))
            .detail(hint)
            .detail(&*status.error)
            .connect("Reconnect");
    }
    let mut notice =
        Notice::new("link-slash", Tone::Error, format!("Disconnected from \"{name}\"")).detail(&*status.error);
    if status.reconnect_next_attempt > 0 {
        if let Some(left) = countdown(status.reconnect_next_attempt, now) {
            notice = notice.detail(format!("Auto-retrying in {left}"));
            notice.ticks = true;
        }
        notice = notice.stop();
    } else if status.suppress_auto_reconnect {
        notice = notice.detail("Auto-retry stopped — click Reconnect when ready");
    } else if !status.can_auto_reconnect {
        notice = notice.detail("Sign in required — click Reconnect or focus this tab to enter your credentials");
    }
    notice.connect("Reconnect")
}

/// Trying again does not help with these: title and what to do.
fn permanent_error(code: &str) -> Option<(&'static str, &'static str)> {
    const HOST_KEY: &str = "Host key verification failed";
    Some(match code {
        "hostkey-changed" => (
            HOST_KEY,
            "The remote host key has changed. This can mean the server was reinstalled — or a MITM attack. Update your \
             known_hosts only if you trust this change. Auto-retry is stopped.",
        ),
        "hostkey-revoked" => (HOST_KEY, "The remote host key has been revoked. Auto-retry is stopped."),
        "hostkey-verify" => (HOST_KEY, "Could not verify the remote host key. Auto-retry is stopped."),
        "knownhosts-none" | "knownhosts-format" => {
            ("known_hosts problem", "Check your known_hosts file configuration. Auto-retry is stopped.")
        }
        "config-parse" | "config-default" => {
            ("SSH config error", "Fix your SSH configuration, then click Reconnect. Auto-retry is stopped.")
        }
        _ => return None,
    })
}

/// The connection is up, but its durable session may not be.
fn session_notice(session: &BlockJobStatusData, situation: &Situation) -> Option<Notice> {
    if session.drain_active && session.drain_remaining_bytes > 0 {
        let total = session.drain_total_bytes;
        let progress = match total > 0 {
            true => format!(" ({} / {})", bytes((total - session.drain_remaining_bytes).max(0)), bytes(total)),
            false => String::new(),
        };
        return Some(Notice::working(format!("Catching up on output from while disconnected…{progress}")));
    }
    let is_late = situation.session_lost.is_some_and(|since| situation.now - since >= SESSION_GRACE_MS);
    match (session.status.as_str(), session.done_reason.as_str()) {
        ("disconnected", _) if is_late => Some(
            Notice::new("triangle-exclamation", Tone::Error, "Session reconnect failed")
                .detail("The host is connected, but the durable session could not be restored.")
                .button(Act::RetrySession, "Retry", "rotate-right"),
        ),
        ("disconnected" | "init", _) => Some(
            Notice::working("Reconnecting session…")
                .detail("SSH is connected; restoring the durable terminal session."),
        ),
        ("done", "gone") => Some(
            Notice::new("ghost", Tone::Error, "Remote session ended")
                .detail(
                    "The durable session is no longer running on the remote host (reboot or process exit). Start a new \
                     durable session to continue.",
                )
                .button(Act::StartSession, "Start new durable session", "shield"),
        ),
        _ => None,
    }
}

fn elapsed(milliseconds: i64) -> String {
    let seconds = milliseconds / 1000;
    let (minutes, hours) = (seconds / 60, seconds / 3600);
    match () {
        () if milliseconds <= 0 => String::new(),
        () if seconds < 60 => format!("{seconds}s"),
        () if minutes < 60 => format!("{minutes}m"),
        () if hours >= 24 => "more than a day".into(),
        () if minutes % 60 == 0 => format!("{hours}h"),
        () => format!("{hours}h{}m", minutes % 60),
    }
}

/// None when it is time.
fn countdown(at: i64, now: i64) -> Option<String> {
    let left = (at - now).max(0).unsigned_abs().div_ceil(1000);
    (left > 0).then(|| format!("{left}s"))
}

fn bytes(count: i64) -> String {
    const KIB: f64 = 1024.0;
    match count as f64 {
        size if size < KIB => format!("{count} B"),
        size if size < KIB * KIB => format!("{:.1} KB", size / KIB),
        size => format!("{:.1} MB", size / KIB / KIB),
    }
}

/// Whether the shell of a block outlives its connection. None where that has no
/// meaning: not a shell in a terminal, not on another computer, or one without
/// `wsh` there, which `wavesrv` always starts as a standard shell.
pub fn durability(
    meta: &Meta,
    session: Option<&BlockJobStatusData>,
    config: &FullConfigType,
    status: &ConnStatus,
) -> Option<bool> {
    let text = |key: &str| meta.get(key).and_then(|value| value.as_str()).unwrap_or_default();
    if text("view") != "term" || text("controller") != "shell" {
        return None;
    }
    if session.is_some_and(|session| !session.job_id.is_empty()) {
        return Some(true);
    }
    let name = text("connection");
    if is_local(name) || is_wsl(name) {
        return None;
    }
    // Only a live connection knows for sure. The answer of somebody who did
    // not want wsh is in the settings of the connection.
    let has_wsh = if status.connected {
        status.wsh_enabled
    } else {
        let of_connection = keywords(&config.connections, name).and_then(|keywords| keywords.conn_wshenabled);
        of_connection.unwrap_or(config.settings.conn_wshenabled)
    };
    if !has_wsh {
        return None;
    }
    let own = meta.get("term:durable").and_then(|value| value.as_bool());
    let of_connection = || keywords(&config.connections, name).and_then(|keywords| keywords.term_durable);
    Some(own.or_else(of_connection).or(config.settings.term_durable).unwrap_or(true))
}

pub fn keywords<'a>(connections: &'a BTreeMap<String, ConnKeywords>, name: &str) -> Option<&'a ConnKeywords> {
    connections.get(name)
}

pub fn is_wsh_wanted(config: &rpc::FullConfigType, name: &str) -> bool {
    keywords(&config.connections, name).and_then(|keywords| keywords.conn_wshenabled).unwrap_or(true)
}

/// How long until the next look at a connection that is down while the user
/// has its tab in front of them; none when there is nothing to do for it.
pub fn heartbeat(status: &ConnStatus, is_asking: bool) -> Option<u64> {
    let is_refused = matches!(status.error_code.as_str(), "hostkey-changed" | "hostkey-revoked" | "hostkey-verify");
    if is_connected(status) || status.suppress_auto_reconnect || is_refused || is_asking {
        return None;
    }
    Some(match (status.status.as_str(), status.error_code.as_str()) {
        // `wavesrv` cancels an attempt that hangs when it is asked again.
        ("connecting", _) => 5,
        (_, "dial-error" | "dial-proxy-jump") => 10,
        _ => 30,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "me@host";

    fn status(state: &str) -> ConnStatus {
        ConnStatus {
            status: state.into(),
            connected: state == "connected",
            connection: NAME.into(),
            ..Default::default()
        }
    }

    fn show(status: &ConnStatus) -> Option<Notice> {
        notice(NAME, status, &Situation { now: 100_000, width: 600.0, is_wsh_wanted: true, ..Default::default() })
    }

    fn acts(notice: &Notice) -> Vec<Act> {
        notice.buttons.iter().map(|button| button.act).collect()
    }

    #[test]
    fn names_tell_where_a_connection_leads() {
        assert!(["", "local", GIT_BASH].into_iter().all(is_local));
        assert!(!is_local("localhost") && !is_local("wsl://Ubuntu"));
        assert!(is_wsl("wsl://Ubuntu") && !is_wsl(NAME));
        assert!(is_connected(&unknown("")) && !is_connected(&unknown(NAME)));
    }

    #[test]
    fn colours_repeat_after_the_eighth_connection() {
        let numbered = |number| color(Some(&ConnStatus { active_conn_num: number, ..Default::default() }));
        assert_eq!((numbered(1), numbered(8), numbered(9)), (0x53b4ea, 0xbd93f9, 0x53b4ea));
        assert_eq!(color(None), 0x53b4ea);
    }

    #[test]
    fn the_button_says_what_the_connection_does() {
        let seen = |status: &ConnStatus| look(NAME, status, "me@here");
        assert_eq!(look("", &unknown(""), "me@here").title, "Connected to Local Machine (me@here)");
        assert_eq!(seen(&ConnStatus { active_conn_num: 2, ..status("connected") }).tone, Tone::Connection(0xaa67ff));
        let retrying = seen(&ConnStatus { reconnect_attempt: 3, ..status("connecting") });
        assert!(retrying.spins && retrying.title.ends_with("(attempt 3)"));
        let failed = seen(&ConnStatus { error: "no route".into(), ..status("error") });
        assert!(failed.is_crossed && failed.title.ends_with("(no route)"));
        assert_eq!(seen(&ConnStatus { reconnect_next_attempt: 5, ..status("disconnected") }).icon, "clock");
        let stalled = seen(&ConnStatus { conn_health_status: "stalled".into(), ..status("connected") });
        assert_eq!(stalled.title, "Connection stalled: me@host");
    }

    #[test]
    fn a_healthy_connection_needs_no_notice() {
        assert_eq!(show(&status("connected")), None);
    }

    #[test]
    fn a_short_loss_does_not_flash() {
        let lost = ConnStatus { can_auto_reconnect: true, ..status("disconnected") };
        assert_eq!(show(&lost), None);
        let counting = show(&ConnStatus { reconnect_next_attempt: 104_200, ..lost.clone() }).unwrap();
        assert_eq!((counting.title.as_str(), counting.ticks), ("Retrying in 5s", true));
        assert_eq!(acts(&counting), [Act::StopRetrying, Act::Connect]);
        let due = show(&ConnStatus { reconnect_next_attempt: 100_000, ..lost.clone() }).unwrap();
        assert_eq!((due.title.as_str(), due.ticks), ("Retrying now…", false));
        let trying = ConnStatus { reconnect_attempt: 2, status: "connecting".into(), ..lost };
        assert_eq!(show(&trying).unwrap().title, "Attempt 2 — connecting to \"me@host\"…");
        assert_eq!(
            show(&ConnStatus { flapping_mode: true, ..trying }).unwrap().title,
            "Network unstable — retrying… (attempt 2)"
        );
    }

    #[test]
    fn a_disconnected_pane_says_what_to_do() {
        let must_sign_in = show(&status("disconnected")).unwrap();
        assert!(must_sign_in.details[0].starts_with("Sign in required"));
        let stopped = ConnStatus { suppress_auto_reconnect: true, error: "cancelled".into(), ..status("error") };
        let notice = show(&stopped).unwrap();
        assert_eq!(notice.details, ["cancelled", "Auto-retry stopped — click Reconnect when ready"]);
        assert_eq!(acts(&notice), [Act::Connect]);
    }

    #[test]
    fn trying_again_is_not_offered_as_a_cure_for_a_wrong_host_key() {
        let changed = ConnStatus {
            error_code: "hostkey-changed".into(),
            can_auto_reconnect: true,
            reconnect_gave_up: true,
            ..status("error")
        };
        assert_eq!(show(&changed).unwrap().title, "Host key verification failed — \"me@host\"");
        assert_eq!(heartbeat(&changed, false), None);
    }

    #[test]
    fn giving_up_tells_why() {
        let gave_up = |reason: &str| {
            let status = ConnStatus {
                reconnect_gave_up: true,
                reconnect_stop_reason: reason.into(),
                reconnect_error: "timeout".into(),
                ..status("error")
            };
            show(&status).unwrap()
        };
        assert!(gave_up("max-duration").details[0].starts_with("Last error: timeout. Will try again"));
        assert_eq!(gave_up("auth-failed").title, "Authentication failed — \"me@host\"");
        assert_eq!(gave_up("no-jobs").title, "Auto-retry stopped — \"me@host\"");
    }

    #[test]
    fn a_plain_error_shows_its_text_where_it_fits() {
        let failed = ConnStatus { error: "no route".into(), ..status("error") };
        assert_eq!(show(&failed).unwrap().errors, ["error: no route"]);
        let narrow = notice(NAME, &failed, &Situation { width: 200.0, ..Default::default() }).unwrap();
        assert!(narrow.errors.is_empty());
        let choosing = notice(NAME, &failed, &Situation { is_choosing: true, ..Default::default() });
        assert_eq!(choosing, None);
    }

    #[test]
    fn trouble_with_wsh_counts_only_when_it_is_wanted() {
        let failed = ConnStatus { wsh_error: "no space".into(), ..status("connected") };
        assert_eq!(acts(&show(&failed).unwrap()), [Act::DisableWsh, Act::DismissWsh]);
        assert_eq!(notice(NAME, &failed, &Situation::default()), None);
    }

    #[test]
    fn a_stalled_connection_counts_its_silence() {
        let stalled = ConnStatus {
            conn_health_status: "stalled".into(),
            last_activity_before_stalled_time: 28_000,
            ..status("connected")
        };
        let notice = show(&stalled).unwrap();
        assert_eq!(notice.title, "Connection to \"me@host\" is stalled (no activity for 1m)");
        assert_eq!(acts(&notice), [Act::ForceConnect, Act::Disconnect]);
        assert_eq!(elapsed(3_600_000 * 2), "2h");
        assert_eq!(elapsed(3_600_000 * 2 + 60_000 * 5), "2h5m");
        assert_eq!(elapsed(3_600_000 * 30), "more than a day");
    }

    #[test]
    fn a_session_gets_time_to_come_back() {
        let session =
            |state: &str| BlockJobStatusData { job_id: "job".into(), status: state.into(), ..Default::default() };
        let show = |session: &BlockJobStatusData, lost| {
            let situation =
                Situation { now: 100_000, session: Some(session), session_lost: lost, ..Default::default() };
            notice(NAME, &status("connected"), &situation).map(|notice| notice.title)
        };
        assert_eq!(show(&session("connected"), None), None);
        assert_eq!(show(&session("disconnected"), Some(90_000)).unwrap(), "Reconnecting session…");
        assert_eq!(show(&session("disconnected"), Some(80_000)).unwrap(), "Session reconnect failed");
        let gone = BlockJobStatusData { done_reason: "gone".into(), ..session("done") };
        assert_eq!(show(&gone, None).unwrap(), "Remote session ended");
        let draining = BlockJobStatusData {
            drain_active: true,
            drain_total_bytes: 3 << 20,
            drain_remaining_bytes: 1 << 20,
            ..session("connected")
        };
        assert!(show(&draining, None).unwrap().ends_with("(2.0 MB / 3.0 MB)"));
    }

    #[test]
    fn a_shell_elsewhere_is_durable_unless_somebody_says_no() {
        let meta = |more: serde_json::Value| {
            let mut meta = serde_json::json!({ "view": "term", "controller": "shell", "connection": NAME });
            meta.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            meta.as_object().unwrap().clone()
        };
        let mut config = FullConfigType::default();
        config.settings.conn_wshenabled = true;
        let away = ConnStatus::default();
        let empty = serde_json::json!({});
        assert_eq!(durability(&meta(empty.clone()), None, &config, &away), Some(true));
        assert_eq!(durability(&meta(serde_json::json!({ "connection": "" })), None, &config, &away), None);
        assert_eq!(durability(&meta(serde_json::json!({ "controller": "cmd" })), None, &config, &away), None);
        config.settings.term_durable = Some(true);
        config.connections.insert(NAME.into(), ConnKeywords { term_durable: Some(false), ..Default::default() });
        assert_eq!(durability(&meta(empty.clone()), None, &config, &away), Some(false));
        assert_eq!(durability(&meta(serde_json::json!({ "term:durable": true })), None, &config, &away), Some(true));
        let session = BlockJobStatusData { job_id: "job".into(), ..Default::default() };
        assert_eq!(durability(&meta(empty.clone()), Some(&session), &config, &away), Some(true));

        let config = FullConfigType {
            settings: rpc::SettingsType { conn_wshenabled: true, ..Default::default() },
            ..Default::default()
        };
        let live = |wsh_enabled| ConnStatus { connected: true, wsh_enabled, ..Default::default() };
        assert_eq!(durability(&meta(empty.clone()), None, &config, &live(true)), Some(true));
        assert_eq!(durability(&meta(empty.clone()), None, &config, &live(false)), None);
        assert_eq!(durability(&meta(empty.clone()), Some(&session), &config, &live(false)), Some(true));
        let mut refused = config.clone();
        refused.connections.insert(NAME.into(), ConnKeywords { conn_wshenabled: Some(false), ..Default::default() });
        assert_eq!(durability(&meta(empty.clone()), None, &refused, &away), None);
        assert_eq!(durability(&meta(empty), None, &refused, &live(true)), Some(true));
    }

    #[test]
    fn attention_brings_back_only_what_may_come_back() {
        assert_eq!(heartbeat(&status("connected"), false), None);
        assert_eq!(heartbeat(&status("disconnected"), false), Some(30));
        assert_eq!(heartbeat(&status("disconnected"), true), None);
        assert_eq!(heartbeat(&status("connecting"), false), Some(5));
        assert_eq!(heartbeat(&ConnStatus { error_code: "dial-error".into(), ..status("error") }, false), Some(10));
        assert_eq!(heartbeat(&ConnStatus { suppress_auto_reconnect: true, ..status("error") }, false), None);
    }
}
