//! What panes do with files of this and other computers: their addresses, how
//! names, sizes and times are written, the entries that open a file somewhere
//! else, and files that are dragged from one pane to another.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::{io, thread};

use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use wave_backend::rpc::{FileInfo, FullConfigType};
use wave_backend::{Client, Meta, RpcError};

use crate::icons::icon;
use crate::menu::Menu;
use crate::pane::{PaneEvent, Placement};
use crate::theme::{self, Colors};

/// Whether a block's `connection` is this computer.
pub fn is_local(connection: &str) -> bool {
    connection.is_empty() || connection == "local" || connection.starts_with("local:")
}

/// The address `wavesrv` knows a file by.
pub fn uri(path: &str, connection: &str) -> String {
    format!("wsh://{}/{path}", if connection.is_empty() { "local" } else { connection })
}

/// The last part of a path of any system.
pub fn base_name(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    if name.is_empty() { path } else { name }
}

/// A name in a directory, both as `wavesrv` writes them.
pub fn join(directory: &str, name: &str) -> String {
    format!("{}/{name}", directory.trim_end_matches('/'))
}

/// Where a path leads that is written in a directory, or in a file of it.
pub fn resolve(directory: &str, path: &str) -> String {
    let has_drive = matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic());
    if path.is_empty() || path.starts_with(['/', '~', '\\']) || has_drive {
        return path.into();
    }
    join(directory, path)
}

/// `~` as the system knows it.
pub fn native_path(path: &str) -> PathBuf {
    let inside = path.strip_prefix('~').filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
    match (inside, std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => path.into(),
    }
}

/// For a POSIX shell, untouched when it needs no quotes.
pub fn shell_quote(text: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+,=~".contains(c);
    match text {
        "" => "''".into(),
        _ if text.chars().all(is_plain) => text.into(),
        // The shell opens `~` only outside of quotes.
        _ if text.starts_with("~/") => format!("~/{}", shell_quote(&text[2..])),
        _ => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

/// As Wave writes sizes: three digits and one letter, `1.21k`.
pub fn size_text(bytes: i64) -> String {
    match bytes {
        ..0 => return "-".into(),
        0..1024 => return format!("{bytes}{}", if bytes == 0 { "B" } else { "b" }),
        _ => {}
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if value >= 100.0 { 0 } else { 1 + usize::from(value < 10.0) };
    let mut text = format!("{value:.decimals$}");
    if text.contains('.') {
        text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
    }
    text.push(['b', 'k', 'm', 'g', 't'][unit]);
    text
}

/// With the time for a change of this year, else only the day.
pub fn time_text(milliseconds: i64, now: Timestamp, zone: &TimeZone) -> String {
    let Ok(time) = Timestamp::from_millisecond(milliseconds) else { return String::new() };
    let time = time.to_zoned_datetime(zone.clone());
    let format = if time.year() == now.to_zoned_datetime(zone.clone()).year() { "%b %e %H:%M" } else { "%Y-%m-%d" };
    time.strftime(format).to_string()
}

/// The part of a mimetype that says what it is.
pub fn clean_mime_type(mime_type: &str) -> &str {
    mime_type.split(';').next().unwrap_or_default().trim()
}

/// The icon and colour of a kind of file, from Wave's `mimetypes`: its own
/// entry, or that of a shorter name (`text/css`, then `text`).
pub fn look(mime_type: &str, config: &FullConfigType, cx: &App) -> (SharedString, Hsla) {
    let known = &config.mime_types;
    let mut name = clean_mime_type(mime_type);
    while !name.is_empty() && known.get(name).is_none_or(|entry| entry.icon.is_empty()) {
        name = name.char_indices().next_back().map_or("", |(at, _)| &name[..at]);
    }
    let entry = known.get(name);
    let colors = Colors::get(cx);
    let color = entry.map_or("", |entry| entry.color.as_str());
    let color = match color.strip_prefix("var(--term-").and_then(|name| name.strip_suffix(')')) {
        Some(name) => terminal_color(name, config, cx),
        None => theme::parse(color),
    };
    let name = entry.map_or("file", |entry| entry.icon.as_str());
    (name.to_string().into(), color.unwrap_or(colors.text))
}

fn terminal_color(name: &str, config: &FullConfigType, cx: &App) -> Option<Hsla> {
    const NAMES: [&str; 8] = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    let (name, bright) = name.strip_prefix("bright-").map_or((name, 0), |name| (name, 8));
    let index = NAMES.iter().position(|known| *known == name)? + bright;
    let color = theme::terminal(config, "", cx).ansi[index];
    Some(rgb(u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)).into())
}

/// A file or directory that is dragged. Others may take it too: the AI panel
/// attaches it, a terminal writes its path.
#[derive(Clone, PartialEq, Debug)]
pub struct DraggedFile {
    pub uri: String,
    pub name: String,
    pub path: String,
    /// The directory it lies in.
    pub parent: String,
    pub connection: String,
    pub is_dir: bool,
    pub mime_type: String,
}

/// What is under the pointer while a file is dragged.
pub struct DragLabel {
    name: SharedString,
    icon: SharedString,
}

impl DragLabel {
    pub fn new(file: &DraggedFile) -> Self {
        let icon = if file.is_dir { "folder" } else { "file" };
        Self { name: file.name.clone().into(), icon: icon.into() }
    }
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(colors.modal)
            .border_1()
            .border_color(colors.border)
            .text_xs()
            .text_color(colors.text)
            .child(icon(&self.icon).size_3p5())
            .child(self.name.clone())
    }
}

/// How a view asks its tab for something.
pub type Emit = Rc<dyn Fn(PaneEvent, &mut Window, &mut App)>;

/// The entries every list of files has for one of them: show it outside of the
/// app, and open it, a terminal or Git in another block.
pub fn open_menu(file: &FileInfo, connection: &str, client: &Client, emit: &Emit) -> Menu {
    let directory = if file.is_dir { &file.path } else { &file.dir };
    let mut menu = Menu::new();
    if is_local(connection) {
        let shown = native_path(directory);
        menu = menu.item(REVEAL, move |_, cx| cx.open_with_system(&shown));
        if !file.is_dir {
            let path = native_path(&file.path);
            menu = menu.item("Open File in Default Application", move |_, cx| cx.open_with_system(&path));
        }
    } else if !file.is_dir {
        let (client, address) = (client.clone(), uri(&file.path, connection));
        let name = base_name(&file.path).to_string();
        menu = menu.item("Download File", move |window, cx| download(&client, &address, &name, window, cx));
    }
    let block = |view: &str, more: &[(&str, &str)]| {
        let mut meta: Meta =
            [("view", view)].iter().chain(more).map(|(key, value)| ((*key).to_string(), (*value).into())).collect();
        if !connection.is_empty() {
            meta.insert("connection".into(), connection.into());
        }
        meta
    };
    let open = |menu: Menu, label: &'static str, meta: Meta| {
        let emit = Rc::clone(emit);
        menu.item(label, move |window, cx| emit(PaneEvent::Open(meta.clone(), Placement::Auto), window, cx))
    };
    menu = menu.separator();
    if !file.is_dir {
        menu = open(menu, "Open Preview in New Block", block("preview", &[("file", &file.path)]));
    }
    menu = open(menu, "Open Terminal Here", block("term", &[("controller", "shell"), ("cmd:cwd", directory)]));
    open(menu, "Open Git Here", block("git", &[("cmd:cwd", directory)]))
}

#[cfg(target_os = "macos")]
const REVEAL: &str = "Reveal in Finder";
#[cfg(target_os = "windows")]
const REVEAL: &str = "Reveal in Explorer";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const REVEAL: &str = "Reveal in File Manager";

/// The block for a web page, when the settings want pages here and not in the
/// system's browser.
pub fn page(url: &str, config: &FullConfigType) -> Option<Meta> {
    let meta = || Meta::from_iter([("view".to_string(), "web".into()), ("url".to_string(), url.into())]);
    config.settings.web_openlinksinternally.then(meta)
}

/// A web page in the system's browser, or beside the pane when the settings
/// say so.
pub fn open_link(url: &str, config: &FullConfigType, emit: &Emit, window: &mut Window, cx: &mut App) {
    match page(url, config) {
        Some(meta) => emit(PaneEvent::Open(meta, Placement::Auto), window, cx),
        None => cx.open_url(url),
    }
}

/// macOS's preview of a file, which other systems do not have.
pub fn quick_look(path: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut command = Command::new("/usr/bin/qlmanage");
    command.arg("-p").arg(native_path(path)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // It ends when its window is closed, and somebody has to wait for that.
    let shown = thread::Builder::new().name("quick-look".into()).spawn(move || command.status());
    if let Err(error) = shown {
        tracing::warn!(%error, "no thread for Quick Look");
    }
}

/// Asks where to, and writes the file there.
pub fn download(client: &Client, uri: &str, name: &str, window: &mut Window, cx: &mut App) {
    let directory = std::env::home_dir().map(|home| home.join("Downloads")).filter(|path| path.is_dir());
    let answer = cx.prompt_for_new_path(&directory.unwrap_or_else(|| native_path("~")), Some(name));
    let (client, uri, name) = (client.clone(), uri.to_string(), name.to_string());
    let task = window.spawn(cx, async move |cx| {
        let Ok(Ok(Some(target))) = answer.await else { return };
        let done = blocking::unblock(move || save(&client, &uri, &target)).await;
        let _ = cx.update(|window, cx| {
            let Err(error) = done else { return };
            let text = format!("{name} could not be downloaded.");
            let answer = window.prompt(PromptLevel::Critical, &text, Some(&error.to_string()), &["OK"], cx);
            cx.spawn(async move |_| {
                let _ = answer.await;
            })
            .detach();
        });
    });
    task.detach();
}

/// Beside the target first, so that a broken download does not replace a file.
fn save(client: &Client, uri: &str, target: &Path) -> Result<(), RpcError> {
    let failed = |error: io::Error| RpcError::Remote(format!("{}: {error}", target.display()));
    let mut part = target.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let mut stream = client.stream_file(uri, None)?;
    let written = std::fs::File::create(&part).and_then(|mut file| io::copy(&mut stream.body, &mut file));
    let whole = written.and_then(|written| match stream.length {
        Some(length) if length != written => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => std::fs::rename(&part, target),
    });
    whole.map_err(|error| {
        let _ = std::fs::remove_file(&part);
        failed(error)
    })
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;

    use super::{base_name, is_local, join, shell_quote, size_text, time_text, uri};

    #[test]
    fn paths_are_relative_to_a_directory() {
        assert_eq!(super::resolve("/a/", "b/c.md"), "/a/b/c.md");
        for path in ["/b", "~/b", "C:\\b", "c:/b", ""] {
            assert_eq!(super::resolve("/a", path), path);
        }
    }

    #[test]
    fn addresses_name_the_computer() {
        assert_eq!(uri("~/a b", ""), "wsh://local/~/a b");
        assert_eq!(uri("/etc/hosts", "me@host"), "wsh://me@host//etc/hosts");
        assert!(is_local("") && is_local("local") && is_local("local:gitbash") && !is_local("localhost"));
    }

    #[test]
    fn names_come_from_paths_of_every_system() {
        for (path, name) in [("/a/b.txt", "b.txt"), ("~/dir/", "dir"), (r"C:\Users\me", "me"), ("/", "/"), ("~", "~")] {
            assert_eq!(base_name(path), name, "{path}");
        }
        assert_eq!(join("/", "a"), "/a");
        assert_eq!(join("~/x", "a"), "~/x/a");
    }

    #[test]
    fn a_shell_reads_a_quoted_name_as_it_is() {
        for (name, quoted) in [
            ("/tmp/a-b_c.txt", "/tmp/a-b_c.txt"),
            ("a b", "'a b'"),
            ("it's", r"'it'\''s'"),
            ("$HOME", "'$HOME'"),
            ("~/a b", "~/'a b'"),
            ("", "''"),
        ] {
            assert_eq!(shell_quote(name), quoted, "{name}");
        }
    }

    #[test]
    fn sizes_have_three_digits() {
        for (bytes, text) in [
            (-1, "-"),
            (0, "0B"),
            (999, "999b"),
            (1024, "1k"),
            (1239, "1.21k"),
            (15_360, "15k"),
            (16_000, "15.6k"),
            (5_242_880, "5m"),
            (123_456_789, "118m"),
            (3_221_225_472, "3g"),
        ] {
            assert_eq!(size_text(bytes), text, "{bytes}");
        }
    }

    #[test]
    fn old_changes_show_no_time() {
        let now: Timestamp = "2026-12-23T12:00:00Z".parse().unwrap();
        let text = |time: &str| time_text(time.parse::<Timestamp>().unwrap().as_millisecond(), now, &TimeZone::UTC);
        assert_eq!(text("2026-03-05T07:08:00Z"), "Mar  5 07:08");
        assert_eq!(text("2025-12-31T23:59:00Z"), "2025-12-31");
    }
}
