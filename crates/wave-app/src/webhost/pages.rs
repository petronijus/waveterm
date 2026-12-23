//! The app's own pages (Excalidraw, programs that draw with Wave's virtual
//! DOM): built by `just build-pages` from `tools/web`, carried in the binary,
//! and served to their web views under a scheme of their own. Only they can
//! send messages, and they load nothing but themselves and what the app hands
//! them, so the key of `wavesrv` is never near them.

use std::borrow::Cow;

use percent_encoding::percent_decode_str;
use rust_embed::{EmbeddedFile, RustEmbed};
use wry::http::header::{CONTENT_SECURITY_POLICY, CONTENT_TYPE};
use wry::http::{Request, Response, StatusCode};
use wry::{RequestAsyncResponder, WebViewBuilder};

const SCHEME: &str = "wave-page";

/// WebView2 has no schemes of its own; `wry` makes them hosts.
const ORIGIN: &str = if cfg!(windows) { "http://wave-page.localhost" } else { "wave-page://localhost" };

/// What a page asks for under `resource/`, answered by its pane.
pub type Resources = Box<dyn Fn(String, RequestAsyncResponder) + Send + Sync>;

#[derive(RustEmbed)]
#[folder = "../../assets/web"]
struct Files;

/// The file `<name>.html`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnPage {
    pub name: &'static str,
    /// Beyond what all of them may do; see `Content-Security-Policy`.
    pub policy: &'static str,
}

impl OwnPage {
    pub fn url(self) -> String {
        format!("{SCHEME}://localhost/{}.html", self.name)
    }

    fn policy(self) -> String {
        format!(
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             font-src 'self' data:; connect-src 'self' data: blob:; worker-src 'self' blob:; object-src 'none'; \
             base-uri 'none'; form-action 'none'; {}",
            self.policy
        )
    }
}

/// Whether an address is one of these pages: the sender of a message, or
/// where one of them wants to go.
pub fn is_own(url: &str) -> bool {
    url.strip_prefix(ORIGIN).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn serve<'a>(builder: WebViewBuilder<'a>, page: OwnPage, resources: Option<Resources>) -> WebViewBuilder<'a> {
    let policy = page.policy();
    builder.with_asynchronous_custom_protocol(SCHEME.into(), move |_, request: Request<Vec<u8>>, responder| {
        let path = percent_decode_str(request.uri().path().trim_start_matches('/')).decode_utf8_lossy().into_owned();
        if let Some(resource) = path.strip_prefix("resource/") {
            let query = request.uri().query().map(|query| format!("?{query}")).unwrap_or_default();
            return match &resources {
                Some(resources) => resources(format!("/{resource}{query}"), responder),
                None => responder.respond(refused(StatusCode::NOT_FOUND)),
            };
        }
        match Files::get(&path) {
            Some(EmbeddedFile { data, .. }) => responder.respond(
                Response::builder()
                    .header(CONTENT_TYPE, content_type(&path))
                    .header(CONTENT_SECURITY_POLICY, &policy)
                    .body(data)
                    .expect("the headers are valid"),
            ),
            None => responder.respond(refused(StatusCode::NOT_FOUND)),
        }
    })
}

pub fn refused(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    let mut response = Response::new(Cow::default());
    *response.status_mut() = status;
    response
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_pages_are_there() {
        for page in ["excalidraw", "vdom"] {
            for file in ["html", "js", "css"] {
                assert!(Files::get(&format!("{page}.{file}")).is_some(), "{page}.{file}: just build-pages");
            }
        }
        assert!(Files::iter().any(|file| file.starts_with("fonts/Excalifont/")));
    }

    #[test]
    fn only_the_apps_own_pages_count_as_such() {
        assert!(is_own(&format!("{ORIGIN}/excalidraw.html")));
        for url in ["https://example.com/", "wave-page://localhost.evil.com/", "http://wave-page.localhost.evil.com/"] {
            assert!(!is_own(url), "{url}");
        }
    }
}
