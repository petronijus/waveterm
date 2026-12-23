//! "What's New": the notes of the last releases, from GitHub, with a copy on
//! disk for when it cannot be reached. Also the number of this build.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backend::data_directory;
use crate::icons::icon;
use crate::state::AppState;
use crate::theme::Colors;
use crate::{dialogs, http};

const RELEASES: &str = "https://github.com/petronijus/waveterm/releases";
const API: &str = "https://api.github.com/repos/petronijus/waveterm/releases?per_page=10";
const CACHE: &str = "changelog-cache.json";
const FRESH: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Entry {
    tag: String,
    name: String,
    #[serde(rename = "publishedat")]
    published: String,
    body: String,
    url: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Cache {
    etag: String,
    /// Milliseconds since 1970.
    #[serde(rename = "fetchedat")]
    fetched: u64,
    entries: Vec<Entry>,
}

enum Notes {
    Loading,
    /// The copy on disk stands in for GitHub.
    Stale(Vec<Entry>),
    Fresh(Vec<Entry>),
    /// Why.
    Failed(String),
}

/// Waits for GitHub, so not for the interface's thread. Never answered twice
/// at once: the second caller finds what the first one stored.
fn load(force: bool, version: &str) -> Notes {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    let path = data_directory().map(|directory| directory.join(CACHE));
    let cached = path.as_ref().ok().and_then(|path| fs::read(path).ok());
    let cached: Option<Cache> = cached.and_then(|text| serde_json::from_slice(&text).ok());
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    if let Some(cached) = &cached
        && !force
        && now.saturating_sub(cached.fetched) < FRESH.as_millis() as u64
    {
        return Notes::Fresh(cached.entries.clone());
    }
    match fetch(cached.as_ref(), version) {
        Ok(mut cache) => {
            cache.fetched = now;
            if let Ok(path) = path
                && let Err(error) = store(&path, &cache)
            {
                tracing::warn!(%error, "the changelog is not kept");
            }
            Notes::Fresh(cache.entries)
        }
        Err(error) => {
            tracing::info!(%error, "no changelog from GitHub");
            cached.map_or_else(|| Notes::Failed(format!("{error:#}")), |cached| Notes::Stale(cached.entries))
        }
    }
}

fn store(path: &std::path::Path, cache: &Cache) -> Result<()> {
    let written = path.with_extension("tmp");
    fs::write(&written, serde_json::to_vec(cache)?)?;
    Ok(fs::rename(written, path)?)
}

fn fetch(cached: Option<&Cache>, version: &str) -> Result<Cache> {
    let mut request = http::agent()
        .get(API)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .header("user-agent", format!("WaveTerm/{version}"));
    // Costs nothing of GitHub's 60 requests an hour when nothing changed.
    if let Some(cached) = cached.filter(|cached| !cached.etag.is_empty()) {
        request = request.header("if-none-match", &cached.etag);
    }
    let mut response = request.call()?;
    if let Some(cached) = cached.filter(|_| response.status() == 304) {
        return Ok(cached.clone());
    }
    if !response.status().is_success() {
        bail!("GitHub answered {}", response.status());
    }
    let etag = response.headers().get("etag").and_then(|etag| etag.to_str().ok()).unwrap_or_default().to_string();
    let releases: Vec<Value> = serde_json::from_str(&response.body_mut().read_to_string()?).context("GitHub's list")?;
    let mut entries = entries(&releases);
    let kinds: BTreeMap<String, Media> = entries
        .iter()
        .flat_map(|entry| bare_urls(&entry.body).into_iter().map(|range| entry.body[range].to_string()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|url| Some((url.clone(), media(&url).or_else(|| probe(&url))?)))
        .collect();
    for entry in &mut entries {
        entry.body = embed(&entry.body, &kinds);
    }
    Ok(Cache { etag, fetched: 0, entries })
}

fn entries(releases: &[Value]) -> Vec<Entry> {
    let of = |release: &Value| {
        let part = |key: &str| release[key].as_str().unwrap_or_default().trim().to_string();
        let or = |first: String, second: String| if first.is_empty() { second } else { first };
        Entry {
            tag: part("tag_name"),
            name: or(part("name"), part("tag_name")),
            published: or(part("published_at"), part("created_at")),
            body: part("body"),
            url: part("html_url"),
        }
    };
    releases.iter().filter(|release| release["draft"] != true).map(of).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Media {
    Image,
    Video,
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a pattern of this file")
}

fn media(url: &str) -> Option<Media> {
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\.(?:png|jpe?g|gif|webp|avif|svg)(?:\?\S*)?$"));
    static VIDEO: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\.(?:mp4|webm|mov|m4v)(?:\?\S*)?$"));
    match url {
        url if IMAGE.is_match(url) => Some(Media::Image),
        url if VIDEO.is_match(url) => Some(Media::Video),
        _ => None,
    }
}

/// GitHub's own attachments have no extension. Only they are asked: a request
/// for every link would announce the app to whoever somebody linked.
fn is_attachment(url: &str) -> bool {
    let id = url.strip_prefix("https://github.com/user-attachments/assets/");
    id.is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
}

fn probe(url: &str) -> Option<Media> {
    let response = is_attachment(url).then(|| http::agent().head(url).call())?.ok()?;
    let kind = response.headers().get("content-type")?.to_str().ok()?;
    match kind.split('/').next() {
        Some("image") if response.status().is_success() => Some(Media::Image),
        Some("video") if response.status().is_success() => Some(Media::Video),
        _ => None,
    }
}

/// The URLs that Markdown shows as they are: not in a link, a picture, a tag,
/// code or the definition of a reference.
fn bare_urls(body: &str) -> Vec<Range<usize>> {
    static URL: LazyLock<Regex> = LazyLock::new(|| pattern(r#"https?://[^\s<>)"']+"#));
    static CODE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?m)(?s:```.*?```)|`[^`\n]*`|^[ \t]*\[[^\]\n]+\]:[ \t]*\S+$"));
    let code: Vec<Range<usize>> = CODE.find_iter(body).map(|found| found.range()).collect();
    let owned = |at: usize| body[..at].ends_with(['(', '<', '"', '\'', '=']);
    let ranges = URL.find_iter(body).map(|found| found.range());
    ranges.filter(|url| !owned(url.start) && !code.iter().any(|code| code.contains(&url.start))).collect()
}

/// Shows the pictures, and offers the videos: GitHub writes only their URL.
fn embed(body: &str, kinds: &BTreeMap<String, Media>) -> String {
    let (mut out, mut last) = (String::new(), 0);
    for range in bare_urls(body) {
        let url = &body[range.clone()];
        out.push_str(&body[last..range.start]);
        match kinds.get(url) {
            Some(Media::Image) => out.push_str(&format!("![]({url})")),
            Some(Media::Video) => out.push_str(&format!("[Watch the video]({url})")),
            None => out.push_str(url),
        }
        last = range.end;
    }
    out + &body[last..]
}

/// `pj.35` of `0.14.6-pj.35`, or the whole version.
pub fn build_label(version: &str) -> String {
    let version = version.trim_start_matches('v');
    match version.rsplit_once("-pj.") {
        Some((_, number)) if !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit()) => format!("pj.{number}"),
        _ => format!("v{version}"),
    }
}

/// What the name of a release says beyond its version.
fn headline(name: &str) -> &str {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"(?i)^(?:wave\s*\((?:pj|petronijus fork)\)\s*)?(?:v?\d+\.\d+\.\d+(?:-[0-9a-z.]+)?)?[\s\u{2014}\u{2013}-]*",
        )
    });
    let end = VERSION.find(name).map_or(0, |found| found.end());
    name[end..].trim()
}

/// `Dec 22, 2026`
fn date(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut parts = iso.split('T').next()?.split('-').map(|part| part.parse::<usize>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    Some(format!("{} {day}, {year}", MONTHS.get(month.checked_sub(1)?)?))
}

pub fn open(window: &mut Window, cx: &mut App) {
    let notes = cx.new(|cx| {
        let mut view = Changelog { notes: Notes::Loading, open: None };
        view.load(false, cx);
        view
    });
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title("What's New")
            .w(px(640.0))
            .child(div().h((window.viewport_size().height * 0.7).min(px(620.0))).child(notes.clone()))
    });
}

struct Changelog {
    notes: Notes,
    /// The entries that show their text; none until there are any.
    open: Option<BTreeSet<usize>>,
}

/// The release that runs, or else the newest one.
fn first_open(entries: &[Entry], version: &str) -> usize {
    entries.iter().position(|entry| entry.is(version)).unwrap_or(0)
}

impl Entry {
    fn is(&self, version: &str) -> bool {
        self.tag.trim_start_matches('v') == version
    }
}

impl Changelog {
    fn load(&mut self, force: bool, cx: &mut Context<Self>) {
        self.notes = Notes::Loading;
        let version = AppState::config(cx).version.clone();
        let notes = blocking::unblock(move || load(force, &version));
        cx.spawn(async move |this, cx| {
            let notes = notes.await;
            this.update(cx, |this, cx| {
                if let Notes::Stale(entries) | Notes::Fresh(entries) = &notes
                    && !entries.is_empty()
                {
                    let version = &AppState::config(cx).version;
                    this.open.get_or_insert_with(|| BTreeSet::from([first_open(entries, version)]));
                }
                this.notes = notes;
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn render_entry(&self, at: usize, entry: &Entry, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let is_open = self.open.as_ref().is_some_and(|open| open.contains(&at));
        let label = build_label(&entry.tag);
        let is_current = entry.is(&AppState::config(cx).version);
        let header = div()
            .id(("release", at))
            .test_support()
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(is_open)
            .flex()
            .items_center()
            .gap_3()
            .py_2()
            .px_2()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(colors.hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                let open = this.open.get_or_insert_default();
                if !open.remove(&at) {
                    open.insert(at);
                }
                cx.notify();
            }))
            .child(icon(if is_open { "chevron-down" } else { "chevron-right" }).size_3p5())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
            .when(is_current, |header| {
                let chip = div().px_1p5().rounded(px(4.0)).text_xs().bg(colors.accent.opacity(0.2));
                header.child(chip.text_color(colors.accent).child("current"))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.secondary_text)
                    .child(headline(&entry.name).to_string()),
            )
            .children(date(&entry.published).map(|date| div().text_xs().text_color(colors.grey_text).child(date)));
        let url = entry.url.clone();
        let text = match entry.body.as_str() {
            "" => "*No notes.*",
            text => text,
        };
        let body = is_open.then(|| {
            div()
                .pl_8()
                .pr_2()
                .pb_4()
                .flex()
                .flex_col()
                .items_start()
                .gap_3()
                // As wide as the dialog, or its lines would not break.
                .child(
                    div().w_full().child(TextView::markdown(("release-notes", at), text.to_string()).selectable(true)),
                )
                .child(
                    Button::new(("release-link", at))
                        .link()
                        .small()
                        .label("View on GitHub")
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                )
        });
        div().border_b_1().border_color(colors.border).child(header).children(body)
    }
}

impl Render for Changelog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let retry = |label: &'static str, cx: &mut Context<Self>| {
            Button::new("retry").small().label(label).on_click(cx.listener(|this, _, _, cx| this.load(true, cx)))
        };
        let middle = || div().flex_1().flex().flex_col().items_center().justify_center().gap_3();
        let (notice, entries): (Option<AnyElement>, &[Entry]) = match &self.notes {
            Notes::Loading => (Some(middle().child(Spinner::new()).into_any_element()), &[]),
            Notes::Failed(reason) => {
                let reason = div().text_center().text_color(colors.grey_text).child(reason.clone());
                let text = middle().child("Could not load the changelog.").child(reason).child(retry("Try again", cx));
                (Some(text.into_any_element()), &[])
            }
            Notes::Stale(entries) => {
                let text = "Showing a cached copy \u{2014} GitHub could not be reached.";
                let row = div().flex().items_center().justify_between().text_color(colors.warning).child(text);
                (Some(row.child(retry("Retry", cx)).into_any_element()), entries)
            }
            Notes::Fresh(entries) => (None, entries),
        };
        let rows: Vec<_> =
            entries.iter().enumerate().map(|(at, entry)| self.render_entry(at, entry, cx).into_any_element()).collect();
        let footer = div()
            .flex()
            .items_center()
            .justify_between()
            .pt_3()
            .text_xs()
            .text_color(colors.grey_text)
            .child(format!("wavesrv {}", AppState::config(cx).version))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("all-releases").link().small().label("All releases").on_click(|_, _, cx| {
                        cx.open_url(RELEASES);
                    }))
                    .child(Button::new("about").link().small().label("About Wave").on_click(|_, window, cx| {
                        window.close_dialog(cx);
                        dialogs::about(window, cx);
                    })),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .children(notice)
            .when(!rows.is_empty(), |view| {
                view.child(div().id("releases").flex_1().min_h_0().overflow_y_scroll().children(rows))
            })
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::{Media, bare_urls, build_label, date, embed, entries, first_open, headline, is_attachment, media};

    const ATTACHMENT: &str = "https://github.com/user-attachments/assets/2b0b9d1e-5f2a-4f39-9a0f-9c8f2f3a1111";

    fn bare(body: &str) -> Vec<&str> {
        bare_urls(body).into_iter().map(|range| &body[range]).collect()
    }

    #[test]
    fn the_release_that_runs_is_open() {
        let releases = entries(&[json!({"tag_name": "v1.2.0"}), json!({"tag_name": "v1.1.0"})]);
        assert_eq!(first_open(&releases, "1.1.0"), 1);
        assert_eq!(first_open(&releases, "1.3.0"), 0);
    }

    #[test]
    fn only_urls_that_markdown_shows_as_text_are_bare() {
        assert_eq!(bare(&format!("see the demo\n\n{ATTACHMENT}\n")), [ATTACHMENT]);
        let owned = format!(
            "![shot]({ATTACHMENT})\n[link](https://example.com/a.png)\n<https://example.com/b.png>\n\
             <video src=\"https://example.com/c.mp4\" controls></video>"
        );
        assert_eq!(bare(&owned), [""; 0]);
        let code = "```sh\ncurl https://example.com/inside.png\n```\n`https://example.com/span.mp4`\n\
                    [ref]: https://example.com/reference.png\nhttps://example.com/real.png";
        assert_eq!(bare(code), ["https://example.com/real.png"]);
    }

    #[test]
    fn media_are_known_by_extension_or_are_githubs_own() {
        assert_eq!(media("https://example.com/a.GIF"), Some(Media::Image));
        assert_eq!(media("https://example.com/a.mp4?raw=1"), Some(Media::Video));
        assert_eq!(media("https://example.com/release"), None);
        assert!(is_attachment(ATTACHMENT));
        assert!(!is_attachment("https://example.com/user-attachments/assets/abc"));
    }

    #[test]
    fn pictures_are_shown_and_videos_linked() {
        let clip = "https://example.com/clip.mp4";
        let kinds = BTreeMap::from([(ATTACHMENT.to_string(), Media::Image), (clip.to_string(), Media::Video)]);
        assert_eq!(
            embed(&format!("before\n{ATTACHMENT}\n{clip}\nhttps://example.com/x after"), &kinds),
            format!("before\n![]({ATTACHMENT})\n[Watch the video]({clip})\nhttps://example.com/x after")
        );
    }

    #[test]
    fn releases_are_named_by_what_is_new() {
        assert_eq!(build_label("0.14.6-pj.35"), "pj.35");
        assert_eq!(build_label("v0.14.5"), "v0.14.5");
        assert_eq!(headline("v0.14.5-pj.25 \u{2014} undo close tab"), "undo close tab");
        assert_eq!(headline("Wave (pj) 0.14.5-pj.12 - signed"), "signed");
        assert_eq!(headline("Undo"), "Undo");
        assert_eq!(date("2026-12-02T10:00:00Z").as_deref(), Some("Dec 2, 2026"));
        assert_eq!(date(""), None);
    }

    #[test]
    fn drafts_are_left_out() {
        let releases = [json!({ "tag_name": "v2", "draft": true }), json!({ "tag_name": "v1", "body": " text " })];
        let found = entries(&releases);
        assert_eq!((found.len(), found[0].name.as_str(), found[0].body.as_str()), (1, "v1", "text"));
    }
}
