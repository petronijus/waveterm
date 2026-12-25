//! A report as an issue on GitHub. It goes through `gh`, GitHub's own command,
//! so the program neither has a token nor sees one. Without `gh` there is a
//! page to fill in for the browser.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use jiff::{SignedDuration, Timestamp};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::inbox::Inbox;
use crate::redact::Redactor;
use crate::report::{Delivery, Frame, Kind, Report};
use crate::stack;

pub const LABEL: &str = "blackbox";
/// GitHub takes 65536 characters.
const LONGEST: usize = 60_000;
/// Browsers and GitHub's own servers take about 8 kB.
const LONGEST_LINK: usize = 7_500;
const FRAMES: usize = 50;
/// A fault that makes a new fingerprint each time must not flood anybody.
const ISSUES_A_DAY: usize = 10;
const PATIENCE: Duration = Duration::from_secs(40);
const KNOWN: &str = "issues.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub title: String,
    pub body: String,
}

/// Exactly what is sent. Private lines of the trail and the dump are not in it.
pub fn compose(report: &Report, redactor: &Redactor) -> Text {
    let mut body = summary(report);
    let mut reason = report.cause.reason.clone();
    if !report.cause.message.is_empty() {
        reason = format!("{reason}: {}", report.cause.message);
    }
    if let Some(place) = &report.cause.place {
        reason = format!("{reason}\nat {}", stack::short_file(place));
    }
    body += &format!("\n{}\n", fenced(&redactor.text(reason.trim_start_matches(": "))));
    for remark in &report.cause.remarks {
        body += &format!("\n{}\n", redactor.text(remark));
    }
    if let Some(thread) = report.blamed().filter(|thread| !thread.frames.is_empty()) {
        body += &format!("\n### Thread `{}`\n\n", redactor.text(&thread.name));
        body += &format!("{}\n", fenced(&redactor.code(&listed(&thread.frames, FRAMES))));
    }
    let others: Vec<_> = stack::busy_threads(&report.threads).take(12).collect();
    if !others.is_empty() {
        body += "\n<details><summary>Other threads in the program's own code</summary>\n";
        for thread in others {
            body += &format!("\n`{}`\n", redactor.text(&thread.name));
            body += &format!("{}\n", fenced(&redactor.code(&listed(&gist(&thread.frames), 12))));
        }
        body += "\n</details>\n";
    }
    body += &vitals(report);
    if !report.state.is_empty() {
        body += "\n<details><summary>State of the program</summary>\n\n";
        let lines = report.state.iter().map(|(name, value)| match value {
            Value::String(text) => format!("{name}: {text}"),
            other => format!("{name}: {other}"),
        });
        body += &format!("{}\n\n</details>\n", fenced(&redactor.text(&lines.collect::<Vec<_>>().join("\n"))));
    }
    let crumbs: Vec<_> = report.trail.iter().filter(|crumb| !crumb.private).collect();
    if !crumbs.is_empty() {
        body += "\n<details><summary>What happened before</summary>\n\n";
        let lines = crumbs[crumbs.len().saturating_sub(40)..].iter().map(|crumb| {
            let before = report.at.duration_since(crumb.at).as_secs_f64().max(0.0);
            format!("{:>9} before: {}", duration(before), crumb.text)
        });
        body += &format!("{}\n\n</details>\n", fenced(&redactor.text(&lines.collect::<Vec<_>>().join("\n"))));
    }
    if body.chars().count() > LONGEST {
        body = body.chars().take(LONGEST).collect::<String>() + "\n\n(cut)\n";
    }
    body += &format!(
        "\nReported by `blackbox`. The log and the memory dump stayed on the computer that had the fault, as report `{}`.\n{}\n",
        report.id,
        marker(&report.fingerprint)
    );
    Text { title: redactor.text(&report.title()), body }
}

/// The fingerprint, for the next one with the same cause.
fn marker(fingerprint: &str) -> String {
    format!("<!-- blackbox:{fingerprint} -->")
}

fn summary(report: &Report) -> String {
    let system = &report.system;
    let part = report.program.part.as_ref().map(|part| format!("`{part}` of ")).unwrap_or_default();
    let what = match report.kind {
        Kind::Crash => "crashed",
        Kind::Panic => "panicked and went on",
        Kind::Hang => "did not answer",
        Kind::Busy => "kept a processor busy",
        Kind::Memory => "took too much memory",
        Kind::Killed => "was gone without a word",
        Kind::Error => "reported an error",
        Kind::Asked => "was reported by its user",
    };
    let long = report.cause.seconds.map(|seconds| format!(" for {}", duration(seconds))).unwrap_or_default();
    let often = if report.count > 1 { format!(" It happened {} times.", report.count) } else { String::new() };
    format!(
        "{part}{} {} {what}{long}, {} after its start.{often}\n\n{} {}, {}, {} processors, {} GB of memory.\n",
        report.program.name,
        report.program.version,
        duration(report.uptime_seconds as f64),
        system.name,
        system.version,
        system.arch,
        system.processors,
        system.memory_mb.div_ceil(1024),
    )
}

pub fn duration(seconds: f64) -> String {
    let whole = seconds.round() as u64;
    if seconds < 10.0 {
        return format!("{seconds:.1} s");
    }
    match whole {
        ..120 => format!("{whole} s"),
        120..7200 => format!("{} min", whole / 60),
        7200..172_800 => format!("{} h {} min", whole / 3600, whole % 3600 / 60),
        _ => format!("{} days", whole / 86_400),
    }
}

/// What a thread that is not to blame waits for, and who of the program waits:
/// between the two is only how a language does it.
fn gist(frames: &[Frame]) -> Vec<Frame> {
    let mut kept: Vec<Frame> = Vec::new();
    let mut is_gap = false;
    for (at, frame) in stack::telling(frames).into_iter().enumerate() {
        if at > 0 && !frame.own {
            is_gap = true;
            continue;
        }
        if std::mem::take(&mut is_gap) {
            kept.push(Frame { function: "…".into(), ..Default::default() });
        }
        kept.push(frame);
    }
    kept
}

/// The program's own frames have a mark.
pub fn listed(frames: &[Frame], most: usize) -> String {
    let telling = stack::telling(frames);
    // Without any name the places are all there is.
    let frames = if telling.is_empty() { frames } else { &telling };
    let mut lines: Vec<String> = frames
        .iter()
        .take(most)
        .map(|frame| {
            let mark = if frame.own { '>' } else { ' ' };
            let function = if frame.function.is_empty() { "?" } else { &frame.function };
            let place = match (&frame.file, frame.line, &frame.module, frame.offset) {
                (Some(file), Some(line), ..) => format!("  {}:{line}", stack::short_file(file)),
                (Some(file), ..) => format!("  {}", stack::short_file(file)),
                (_, _, Some(module), Some(offset)) => format!("  {module}+{offset:#x}"),
                _ => String::new(),
            };
            format!("{mark} {function}{place}")
        })
        .collect();
    if frames.len() > most {
        lines.push(format!("  … {} more", frames.len() - most));
    }
    lines.join("\n")
}

fn vitals(report: &Report) -> String {
    let Some(last) = report.vitals.last() else { return String::new() };
    let highest = report.vitals.iter().map(|sample| sample.total().memory_mb).fold(0.0, f32::max);
    let now = last.total();
    let mut text = format!(
        "\n### Vital signs\n\n{:.0} MB of memory (highest {highest:.0} MB), {:.0} % of a processor. The computer had a load of {:.2} for each processor and {} MB of memory on its disk.\n",
        now.memory_mb, now.cpu, last.load, last.swap_mb
    );
    text += "\n<details><summary>The last minutes</summary>\n\n";
    text += "| before | memory | processor | load | on disk | measured |\n|---:|---:|---:|---:|---:|---|\n";
    for sample in &report.vitals[report.vitals.len().saturating_sub(18)..] {
        let total = sample.total();
        let gauges: Vec<String> =
            sample.gauges.iter().map(|(name, value)| format!("{name} {}", rounded(*value))).collect();
        text += &format!(
            "| {} | {:.0} MB | {:.0} % | {:.2} | {} MB | {} |\n",
            duration(report.at.duration_since(sample.at).as_secs_f64().max(0.0)),
            total.memory_mb,
            total.cpu,
            sample.load,
            sample.swap_mb,
            gauges.join(", ").replace('|', "/"),
        );
    }
    text + "\n</details>\n"
}

pub fn rounded(value: f64) -> String {
    if value.fract() == 0.0 || value.abs() >= 100.0 { format!("{value:.0}") } else { format!("{value:.1}") }
}

/// As code, whatever is in it: no mention of anybody, no link, no markup.
fn fenced(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{text}\n{fence}")
}

/// The page of GitHub for a new issue, filled in, for a browser that is signed
/// in. What is too long for a link is cut.
pub fn link(repo: &str, text: &Text) -> String {
    let start = format!("https://github.com/{repo}/issues/new?title={}&labels={LABEL}&body=", escaped(&text.title));
    let whole = escaped(&text.body);
    if start.len() + whole.len() <= LONGEST_LINK {
        return start + &whole;
    }
    // A cut may leave open what GitHub would then not show.
    let plain = text.body.split("<details>").next().unwrap_or_default();
    let mark = text.body.lines().last().unwrap_or_default();
    let mut end = plain.len();
    loop {
        while !plain.is_char_boundary(end) {
            end -= 1;
        }
        let is_open = plain[..end].matches("```").count() % 2 == 1;
        let body = format!("{}{}\n\n(cut)\n{mark}", &plain[..end], if is_open { "\n```" } else { "" });
        let body = escaped(&body);
        if start.len() + body.len() <= LONGEST_LINK || end == 0 {
            return start + &body;
        }
        end = end.saturating_sub(200);
    }
}

fn escaped(text: &str) -> String {
    let mut escaped = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            escaped.push(char::from(byte));
        } else {
            escaped += &format!("%{byte:02X}");
        }
    }
    escaped
}

/// Whether a text is `owner/name`, as it becomes a part of addresses.
pub fn is_repo(repo: &str) -> bool {
    static REPO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9._-]+$").expect("it is valid"));
    REPO.is_match(repo) && !repo.ends_with("/.") && !repo.ends_with("/..")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Created(String),
    /// It was known, and is told that it happened again.
    Commented(String),
    /// It was closed as fixed before this version was built.
    Reopened(String),
    /// It is known, and there is nothing new to say.
    Known(String),
}

impl Outcome {
    pub fn url(&self) -> &str {
        match self {
            Self::Created(url) | Self::Commented(url) | Self::Reopened(url) | Self::Known(url) => url,
        }
    }
}

/// What this computer knows about the issues it wrote.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    issues: Vec<KnownIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct KnownIssue {
    repo: String,
    fingerprint: String,
    number: u64,
    created: Option<Timestamp>,
    told: Timestamp,
    version: String,
}

#[derive(Debug, Deserialize)]
struct Issue {
    number: u64,
    html_url: String,
    state: String,
    #[serde(default)]
    state_reason: Option<String>,
    #[serde(default)]
    closed_at: Option<Timestamp>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    pull_request: Option<Value>,
}

pub struct GitHub {
    gh: PathBuf,
    repo: String,
}

impl GitHub {
    pub fn new(repo: &str) -> Result<Self> {
        if !is_repo(repo) {
            bail!("{repo:?} is not a repository like owner/name");
        }
        let gh = find_gh().context("the command `gh` is not installed: https://cli.github.com")?;
        Ok(Self { gh, repo: repo.into() })
    }

    /// Tells GitHub about a report: opens an issue, or adds to the one that has
    /// the same fingerprint. It waits for the network.
    pub fn tell(&self, inbox: &Inbox, report: &Report, redactor: &Redactor) -> Result<Outcome> {
        let _held = inbox.hold()?;
        let mut known: Known = inbox.read(KNOWN);
        let now = Timestamp::now();
        let is_it = |issue: &KnownIssue| issue.repo == self.repo && issue.fingerprint == report.fingerprint;
        let mine = known.issues.iter().find(|issue| is_it(issue)).cloned();
        let mut noted = KnownIssue {
            repo: self.repo.clone(),
            fingerprint: report.fingerprint.clone(),
            number: 0,
            created: None,
            told: now,
            version: report.program.version.clone(),
        };
        let outcome = match self.find(&report.fingerprint, mine.as_ref())? {
            None => {
                let day_ago = now - SignedDuration::from_hours(24);
                let today = known.issues.iter().filter(|issue| issue.created.is_some_and(|at| at > day_ago)).count();
                if today >= ISSUES_A_DAY {
                    bail!("{today} new issues within a day are enough; the report stays here");
                }
                let text = compose(report, redactor);
                let issue = json!({"title": text.title, "body": text.body, "labels": [LABEL]});
                let made: Issue = self.ask("POST", &format!("repos/{}/issues", self.repo), Some(&issue))?;
                noted.number = made.number;
                noted.created = Some(now);
                Outcome::Created(made.html_url)
            }
            Some(issue) => {
                noted.number = issue.number;
                noted.created = mine.as_ref().and_then(|mine| mine.created);
                let is_open = issue.state == "open";
                let is_new_version = mine.as_ref().is_none_or(|mine| mine.version != noted.version);
                let is_long_ago =
                    mine.as_ref().is_none_or(|mine| now.duration_since(mine.told) >= SignedDuration::from_hours(24));
                let was_fixed = issue.state_reason.as_deref().is_none_or(|reason| reason == "completed");
                let is_built_later = issue.closed_at.zip(report.program.built).is_some_and(|(at, built)| built > at);
                if is_open && (is_new_version || is_long_ago) {
                    self.comment(issue.number, &again(report, ""))?;
                    Outcome::Commented(issue.html_url)
                } else if !is_open && was_fixed && is_built_later {
                    let path = format!("repos/{}/issues/{}", self.repo, issue.number);
                    let _: Issue = self.ask("PATCH", &path, Some(&json!({"state": "open"})))?;
                    self.comment(issue.number, &again(report, "It is back in a version that was built later. "))?;
                    Outcome::Reopened(issue.html_url)
                } else {
                    if let Some(mine) = &mine {
                        noted.told = mine.told;
                    }
                    Outcome::Known(issue.html_url)
                }
            }
        };
        let number = noted.number;
        known.issues.retain(|issue| !is_it(issue));
        known.issues.push(noted);
        inbox.write(KNOWN, &known)?;
        drop(_held);
        let sent = Delivery::Sent { issue: number, url: outcome.url().into(), at: now, count: report.count };
        inbox.set_delivery(&report.id, sent)?;
        Ok(outcome)
    }

    fn find(&self, fingerprint: &str, mine: Option<&KnownIssue>) -> Result<Option<Issue>> {
        if let Some(mine) = mine {
            match self.ask::<Issue>("GET", &format!("repos/{}/issues/{}", self.repo, mine.number), None) {
                Ok(issue) => return Ok(Some(issue)),
                // Deleted or moved away: then it is looked for as by anybody.
                Err(error) if ["HTTP 404", "HTTP 410", "HTTP 301"].iter().any(|at| error.to_string().contains(at)) => {}
                Err(error) => return Err(error),
            }
        }
        let mark = marker(fingerprint);
        let is_it = |issue: &Issue| {
            issue.pull_request.is_none() && issue.body.as_ref().is_some_and(|body| body.contains(&mark))
        };
        // The list is always up to date, unlike the search.
        for page in 1..=5 {
            let path = format!("repos/{}/issues?labels={LABEL}&state=all&per_page=100&page={page}", self.repo);
            let issues: Vec<Issue> = self.ask("GET", &path, None)?;
            let is_last = issues.len() < 100;
            if let Some(found) = issues.into_iter().find(is_it) {
                return Ok(Some(found));
            }
            if is_last {
                break;
            }
        }
        // Who has no rights in the repository cannot give a label.
        #[derive(Deserialize)]
        struct Search {
            items: Vec<Issue>,
        }
        let words = escaped(&format!("repo:{} is:issue in:body \"blackbox:{fingerprint}\"", self.repo));
        let found: Search = self.ask("GET", &format!("search/issues?q={words}"), None)?;
        Ok(found.items.into_iter().find(is_it))
    }

    fn comment(&self, issue: u64, text: &str) -> Result<()> {
        let path = format!("repos/{}/issues/{issue}/comments", self.repo);
        self.ask::<Value>("POST", &path, Some(&json!({"body": text}))).map(drop)
    }

    fn ask<T: serde::de::DeserializeOwned>(&self, method: &str, path: &str, body: Option<&Value>) -> Result<T> {
        let mut command = Command::new(&self.gh);
        command.args(["api", "--method", method, path, "--header", "X-GitHub-Api-Version: 2022-11-28"]);
        if body.is_some() {
            command.args(["--input", "-"]);
        }
        // It must never wait for somebody's answer.
        command.env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").env("NO_COLOR", "1");
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        crate::hide_window(&mut command);
        let (is_done, out, err) = finish(command, body.map(Value::to_string).unwrap_or_default(), PATIENCE)?;
        if !is_done {
            let err = err.trim();
            if err.contains("HTTP 410") && method == "POST" {
                bail!("issues are switched off in {}", self.repo);
            }
            if err.contains("gh auth login") {
                bail!("`gh` is not signed in: run `gh auth login`");
            }
            bail!("GitHub refused: {}", if err.is_empty() { "no answer" } else { err });
        }
        serde_json::from_str(&out).context("GitHub's answer has another shape")
    }
}

fn again(report: &Report, start: &str) -> String {
    let often = if report.count > 1 { format!(", {} times so far", report.count) } else { String::new() };
    format!(
        "{start}It happened in {} {} on {} {}{often}.",
        report.program.name, report.program.version, report.system.name, report.system.version
    )
}

/// An app that was started from the desktop has a short `PATH`.
fn find_gh() -> Option<PathBuf> {
    if let Some(gh) = std::env::var_os("BLACKBOX_GH") {
        return Some(gh.into());
    }
    let name = if cfg!(windows) { "gh.exe" } else { "gh" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/snap/bin"].map(PathBuf::from));
    folders.extend(std::env::home_dir().map(|home| home.join(".local/bin")));
    folders.extend(std::env::var_os("ProgramFiles").map(|programs| PathBuf::from(programs).join("GitHub CLI")));
    folders.into_iter().map(|folder| folder.join(name)).find(|gh| gh.is_file())
}

/// Runs a command with a text on its input. Tells whether it went well, and
/// what it said.
fn finish(mut command: Command, input: String, patience: Duration) -> Result<(bool, String, String)> {
    let mut child = command.spawn().with_context(|| format!("cannot run {:?}", command.get_program()))?;
    let mut stdin = child.stdin.take().context("it has no input")?;
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let read = |mut from: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            from.read_to_end(&mut text).map(|_| String::from_utf8_lossy(&text).into_owned())
        })
    };
    let out = read(Box::new(child.stdout.take().context("it has no output")?));
    let err = read(Box::new(child.stderr.take().context("it has no output")?));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > patience {
            child.kill()?;
            child.wait()?;
            bail!("no answer within {} s", patience.as_secs());
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    // A command that ends early does not read its input, and that is no error.
    let _ = writer.join();
    let text = |thread: std::thread::JoinHandle<std::io::Result<String>>| thread.join().ok().and_then(Result::ok);
    Ok((status.success(), text(out).unwrap_or_default(), text(err).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::tests::report;
    use crate::report::Crumb;

    #[test]
    fn an_issue_tells_the_cause_and_nothing_private() {
        let mut report = report("feed");
        report.cause.message = "cannot open /Users/somebody/secret plan.txt @octocat ```".into();
        let crumb = |text: &str, private| Crumb { at: report.at, text: text.into(), private };
        report.trail = vec![crumb("tab opened", false), crumb("INFO opened diary", true)];
        report.state.insert("tabs".into(), 8.into());
        report.vitals.push(crate::vitals::Sample::default());
        let text = compose(&report, &Redactor::default());
        assert!(text.title.starts_with("crash: cannot open ~/…"), "{}", text.title);
        assert!(text.title.ends_with("in tool::load"), "{}", text.title);
        for part in ["Tool 1.2 crashed", "2 h 13 min after", "> tool::load", "tabs: 8", "tab opened", "````text"] {
            assert!(text.body.contains(part), "{part} is missing in\n{}", text.body);
        }
        assert!(text.body.trim_end().ends_with("<!-- blackbox:feed -->"));
        assert!(!text.body.contains("somebody") && !text.body.contains("diary"), "{}", text.body);
    }

    #[test]
    fn a_thread_that_waits_is_short() {
        let frame = |function: &str, own| Frame { function: function.into(), own, ..Default::default() };
        let stack = [("poll", false), ("lib::wait", false), ("tool::next", true), ("tool::run", true), ("main", false)];
        let listed = listed(&gist(&stack.map(|(function, own)| frame(function, own))), 12);
        assert_eq!(listed, "  poll\n  …\n> tool::next\n> tool::run");
    }

    #[test]
    fn a_link_is_never_too_long() {
        let mut report = report("feed");
        let link_of = |report: &Report| link("a/b", &compose(report, &Redactor::default()));
        assert!(link_of(&report).starts_with("https://github.com/a/b/issues/new?title=crash%3A%20SIGSEGV"));
        let frame = report.threads[0].frames[0].clone();
        report.threads[0].frames = vec![Frame { function: "ř::load".repeat(30), ..frame }; 200];
        let long = link_of(&report);
        assert!(long.len() <= LONGEST_LINK && long.ends_with("%3C%21--%20blackbox%3Afeed%20--%3E"), "{long}");
    }

    #[test]
    fn only_a_repository_becomes_an_address() {
        for repo in ["petr/wave", "a-b/c.d_e"] {
            assert!(is_repo(repo), "{repo}");
        }
        for repo in ["", "a", "a/b/c", "a/..", "a/b?x", "../b", "a b/c"] {
            assert!(!is_repo(repo), "{repo}");
        }
    }

    #[test]
    fn durations_read_well() {
        for (seconds, expected) in
            [(2.34, "2.3 s"), (75.0, "75 s"), (600.0, "10 min"), (8000.0, "2 h 13 min"), (400_000.0, "4 days")]
        {
            assert_eq!(duration(seconds), expected);
        }
    }
}
