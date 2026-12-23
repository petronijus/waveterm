//! HTTPS for what the application itself reads: its release notes, and the
//! pictures in them and in other Markdown.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::anyhow;
use futures::AsyncReadExt as _;
use futures::future::BoxFuture;
use gpui_kit::http_client::http::HeaderValue;
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url};
use gpui_kit::*;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const TIMEOUT: Duration = Duration::from_secs(10);
/// A picture larger than this is not worth the memory.
const LIMIT: u64 = 64 << 20;

/// Trusts whom the system trusts.
pub fn tls() -> TlsConfig {
    // Deprecated for lacking post-quantum keys; the other provider needs CMake
    // and NASM wherever the app is built.
    #[expect(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

/// It answers a status such as 404 like any other.
pub fn agent() -> &'static Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        Agent::config_builder()
            .tls_config(tls())
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(concat!("WaveTerm/", env!("CARGO_PKG_VERSION")))
            .build()
            .into()
    })
}

/// Lets GPUI load pictures from the web.
pub fn init(cx: &mut App) {
    cx.set_http_client(Arc::new(Http));
}

struct Http;

impl HttpClient for Http {
    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(&self, request: Request<AsyncBody>) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        Box::pin(async move {
            let (parts, mut body) = request.into_parts();
            let mut sent = Vec::new();
            body.read_to_end(&mut sent).await?;
            let request = Request::from_parts(parts, sent);
            let answer = blocking::unblock(move || {
                let (parts, mut body) = agent().run(request)?.into_parts();
                let bytes = body.with_config().limit(LIMIT).read_to_vec()?;
                Ok::<_, ureq::Error>(Response::from_parts(parts, AsyncBody::from(bytes)))
            });
            answer.await.map_err(|error| anyhow!("{error}"))
        })
    }
}
