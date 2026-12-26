//! PDF, video, audio and the pictures only a browser knows, in the system's
//! web view. `wavesrv` hands out files to whoever has its key, and a page must
//! not have that: it gets the one file through [`Share`], an address on this
//! computer that nobody can guess and that ends with the pane.

use std::collections::HashMap;
use std::io::{self, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::FileInfo;
use wry::NewWindowResponse;

use super::kind::Kind;
use crate::files::clean_mime_type;
use crate::theme::Colors;
use crate::webhost::host::Host;
use crate::webhost::{FirstClicks, Store};

/// The keyboard went into the page.
pub struct Focused;

/// Says when the page, or the frame with the PDF in it, takes the keyboard.
const FOCUS_SCRIPT: &str = "for (const name of ['focus', 'pointerdown', 'blur']) \
     window.addEventListener(name, () => { \
         if (name !== 'blur' || document.activeElement?.tagName === 'IFRAME') window.ipc.postMessage('focused'); \
     }, true);";

/// Says when a film or a sound starts and stops. Its events do not bubble, but
/// can be caught on their way down.
const SOUND_SCRIPT: &str = "for (const name of ['playing', 'pause', 'ended', 'emptied']) \
     document.addEventListener(name, () => window.ipc.postMessage(name === 'playing' ? 'playing' : 'silent'), true);";

enum Told {
    Focused,
    Playing(bool),
}

const MAX_HEAD: usize = 16 * 1024;
const PATIENCE: Duration = Duration::from_secs(30);

pub struct MediaView {
    host: Entity<Host>,
    is_playing: bool,
    first_clicks: Option<FirstClicks>,
    _share: Share,
    _events: Task<()>,
    _host: Subscription,
}

impl EventEmitter<Focused> for MediaView {}

impl MediaView {
    pub fn open(
        client: &Client,
        address: String,
        info: &FileInfo,
        kind: Kind,
        window: &mut Window,
        cx: &mut App,
    ) -> anyhow::Result<Entity<Self>> {
        let share = Share::new(Shared {
            client: client.clone(),
            address,
            mime_type: clean_mime_type(&info.mime_type).to_string(),
            size: u64::try_from(info.size).unwrap_or_default(),
            kind,
        })?;
        let (sender, mut events) = unbounded();
        let allowed = share.url();
        let host = Host::open(Store::Own, window, cx, move |builder| {
            let builder = builder
                .with_url(&allowed)
                .with_focused(false)
                .with_accept_first_mouse(true)
                .with_initialization_script(FOCUS_SCRIPT)
                .with_initialization_script(SOUND_SCRIPT);
            FirstClicks::script(builder)
                .with_navigation_handler(move |url| url.starts_with(&allowed))
                .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
                .with_download_started_handler(|_, _| false)
                .with_ipc_handler(move |request| {
                    let told = match request.body().as_str() {
                        "focused" => Told::Focused,
                        "playing" => Told::Playing(true),
                        "silent" => Told::Playing(false),
                        _ => return,
                    };
                    let _ = sender.unbounded_send(told);
                })
        })?;
        Ok(cx.new(|cx: &mut Context<Self>| {
            let events = cx.spawn(async move |this, cx| {
                while let Some(told) = events.next().await {
                    let told = this.update(cx, |this, cx| match told {
                        Told::Focused => cx.emit(Focused),
                        Told::Playing(is_playing) => this.is_playing = is_playing,
                    });
                    if told.is_err() {
                        return;
                    }
                }
            });
            let mut this = Self {
                is_playing: false,
                first_clicks: None,
                _share: share,
                _events: events,
                _host: cx.observe(&host, |this, _, cx| {
                    this.watch(cx);
                    cx.notify();
                }),
                host,
            };
            this.watch(cx);
            this
        }))
    }

    fn watch(&mut self, cx: &App) {
        if let (Some(view), None) = (self.host.read(cx).view(), &self.first_clicks) {
            self.first_clicks = Some(FirstClicks::watch(view.read(cx).raw()));
        }
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    pub fn set_visible(&self, visible: bool, cx: &mut Context<Self>) {
        self.host.read(cx).with(cx, move |view| {
            if let Err(error) = view.set_visible(visible) {
                tracing::warn!(%error, "the web view refused");
            }
        });
    }

    pub fn release_keyboard(&self, cx: &App) {
        self.host.read(cx).with(cx, |view| {
            if let Err(error) = view.raw().focus_parent() {
                tracing::warn!(%error, "the web view kept the keyboard");
            }
        });
    }
}

impl Render for MediaView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let host = self.host.read(cx);
        let problem = host.problem().map(|reason| {
            let reason =
                div().p_4().text_sm().text_center().text_color(Colors::get(cx).secondary_text).child(reason.clone());
            div().size_full().flex().items_center().justify_center().child(reason)
        });
        div().size_full().children(host.view().cloned()).children(problem)
    }
}

/// A file that pages of this app may read.
struct Shared {
    client: Client,
    address: String,
    mime_type: String,
    size: u64,
    kind: Kind,
}

/// Serves a file for as long as it is kept.
struct Share {
    server: Arc<FileServer>,
    token: String,
}

struct FileServer {
    port: u16,
    files: Mutex<HashMap<String, Arc<Shared>>>,
}

impl Share {
    fn new(file: Shared) -> io::Result<Self> {
        let server = FileServer::get()?;
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        server.with_files(|files| files.insert(token.clone(), Arc::new(file)));
        Ok(Self { server, token })
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.server.port, self.token)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.server.with_files(|files| files.remove(&self.token));
    }
}

impl FileServer {
    /// Started for the first file, then it only waits.
    fn get() -> io::Result<Arc<Self>> {
        static SERVER: OnceLock<Arc<FileServer>> = OnceLock::new();
        if let Some(server) = SERVER.get() {
            return Ok(Arc::clone(server));
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let server = Arc::new(Self { port: listener.local_addr()?.port(), files: Mutex::default() });
        let accepting = Arc::clone(&server);
        thread::Builder::new().name("media".into()).spawn(move || {
            for connection in listener.incoming().flatten() {
                let server = Arc::clone(&accepting);
                let answer = move || {
                    // A page that goes away in the middle of a film is no news.
                    if let Err(error) = server.answer(connection) {
                        tracing::debug!(%error, "a media request ended early");
                    }
                };
                if let Err(error) = thread::Builder::new().name("media-request".into()).spawn(answer) {
                    tracing::warn!(%error, "no thread for a media request");
                }
            }
        })?;
        Ok(Arc::clone(SERVER.get_or_init(|| server)))
    }

    fn with_files<R>(&self, act: impl FnOnce(&mut HashMap<String, Arc<Shared>>) -> R) -> R {
        act(&mut self.files.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn answer(&self, mut connection: TcpStream) -> io::Result<()> {
        connection.set_read_timeout(Some(PATIENCE))?;
        let head = read_head(&mut connection)?;
        let Some(request) = Request::parse(&head) else { return refuse(&mut connection, "400 Bad Request") };
        // A page elsewhere could point a name of its own at this computer.
        if request.host != format!("127.0.0.1:{}", self.port) {
            return refuse(&mut connection, "403 Forbidden");
        }
        if !matches!(request.method, "GET" | "HEAD") {
            return refuse(&mut connection, "405 Method Not Allowed");
        }
        let (token, name) = request.path.trim_start_matches('/').split_once('/').unwrap_or_default();
        let file = self.with_files(|files| files.get(token).cloned());
        match (file, name) {
            (Some(file), "") => send_page(&mut connection, &file, request.method == "GET"),
            (Some(file), "file") => send_file(&mut connection, &file, &request),
            _ => refuse(&mut connection, "404 Not Found"),
        }
    }
}

fn read_head(connection: &mut TcpStream) -> io::Result<String> {
    let mut head = Vec::new();
    let mut part = [0; 1024];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let count = connection.read(&mut part)?;
        if count == 0 || head.len() > MAX_HEAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        head.extend_from_slice(&part[..count]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

#[derive(Debug, PartialEq)]
struct Request<'a> {
    method: &'a str,
    path: &'a str,
    host: &'a str,
    range: Option<&'a str>,
}

impl<'a> Request<'a> {
    fn parse(head: &'a str) -> Option<Self> {
        let mut lines = head.split("\r\n");
        let mut words = lines.next()?.split(' ');
        let (method, target) = (words.next()?, words.next()?);
        let headers: Vec<_> = lines.filter_map(|line| line.split_once(':')).collect();
        let header =
            |name: &str| headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim());
        let path = target.split('?').next().unwrap_or(target);
        Some(Self { method, path, host: header("Host").unwrap_or_default(), range: header("Range") })
    }
}

/// One range within the file as `wavesrv` answers it well: closed and not past
/// the end. None for the whole file, which a server may always send.
fn range_within(range: &str, size: u64) -> Option<(u64, u64)> {
    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    let (from, to) = match (from, to) {
        ("", count) => (size.saturating_sub(count.parse().ok()?), last),
        (from, "") => (from.parse().ok()?, last),
        (from, to) => (from.parse().ok()?, to.parse::<u64>().ok()?.min(last)),
    };
    (from <= to).then_some((from, to))
}

fn refuse(connection: &mut TcpStream, status: &str) -> io::Result<()> {
    write!(connection, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

/// What a page may do: nothing but show the file.
const HEADERS: &str = "Connection: close\r\n\
     Cache-Control: no-store\r\n\
     Referrer-Policy: no-referrer\r\n\
     X-Content-Type-Options: nosniff\r\n\
     Cross-Origin-Resource-Policy: same-origin\r\n";

fn send_page(connection: &mut TcpStream, file: &Shared, with_body: bool) -> io::Result<()> {
    let page = page(file.kind);
    write!(
        connection,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Content-Security-Policy: default-src 'none'; media-src 'self'; img-src 'self'; frame-src 'self'; \
         style-src 'unsafe-inline'\r\n{HEADERS}\r\n",
        page.len()
    )?;
    if with_body { connection.write_all(page.as_bytes()) } else { Ok(()) }
}

fn page(kind: Kind) -> String {
    let content = match kind {
        Kind::Pdf => r#"<iframe src="file" title="PDF"></iframe>"#,
        Kind::Video => r#"<video controls src="file"></video>"#,
        Kind::Audio => r#"<audio controls src="file"></audio>"#,
        _ => r#"<img src="file" alt="">"#,
    };
    format!(
        "<!doctype html><meta charset=utf-8><style>html,body{{height:100%;margin:0;background:#111;overflow:hidden}}\
         body{{display:flex;align-items:center;justify-content:center;box-sizing:border-box;padding:{}px}}\
         iframe,video{{width:100%;height:100%;border:0;object-fit:contain}}audio{{width:100%}}\
         img{{max-width:100%;max-height:100%}}</style>{content}",
        if kind == Kind::Pdf { 0 } else { 10 }
    )
}

fn send_file(connection: &mut TcpStream, file: &Shared, request: &Request) -> io::Result<()> {
    let range = request.range.and_then(|range| range_within(range, file.size));
    let asked = range.map(|(from, to)| format!("bytes={from}-{to}"));
    let mut stream = match file.client.stream_file(&file.address, asked.as_deref()) {
        Ok(stream) => stream,
        Err(error) => {
            tracing::warn!(%error, "wavesrv does not send a file");
            return refuse(connection, "502 Bad Gateway");
        }
    };
    // It comes from `wavesrv`'s guess by name and content.
    let is_type = |c: char| c.is_ascii_alphanumeric() || "/+-.".contains(c);
    let mime_type = if file.mime_type.chars().all(is_type) { &file.mime_type } else { "application/octet-stream" };
    let status = if stream.content_range.is_some() { "206 Partial Content" } else { "200 OK" };
    let mut head = format!("HTTP/1.1 {status}\r\nContent-Type: {mime_type}\r\nAccept-Ranges: bytes\r\n{HEADERS}");
    if let Some(length) = stream.length {
        head += &format!("Content-Length: {length}\r\n");
    }
    if let Some(range) = &stream.content_range {
        head += &format!("Content-Range: {range}\r\n");
    }
    connection.write_all(format!("{head}\r\n").as_bytes())?;
    if request.method == "GET" {
        io::copy(&mut stream.body, connection)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Request, range_within};

    #[test]
    fn requests_are_read() {
        let head = "GET /abc/file?x HTTP/1.1\r\nhost: 127.0.0.1:80\r\nRANGE: bytes=0-\r\n\r\n";
        let request = Request::parse(head).unwrap();
        let expected = Request { method: "GET", path: "/abc/file", host: "127.0.0.1:80", range: Some("bytes=0-") };
        assert_eq!(request, expected);
        assert_eq!(Request::parse("GET\r\n\r\n"), None);
    }

    #[test]
    fn ranges_stay_within_the_file() {
        for (range, expected) in [
            ("bytes=0-", Some((0, 99))),
            ("bytes=0-1", Some((0, 1))),
            ("bytes=50-1000", Some((50, 99))),
            ("bytes=-10", Some((90, 99))),
            ("bytes=-1000", Some((0, 99))),
            ("bytes=100-", None),
            ("bytes=0-1,5-6", None),
            ("lines=0-1", None),
        ] {
            assert_eq!(range_within(range, 100), expected, "{range}");
        }
        assert_eq!(range_within("bytes=0-", 0), None);
    }
}
