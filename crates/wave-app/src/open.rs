//! What macOS asks the app to open: a folder dropped on its icon becomes a
//! terminal there, a file a preview, a web address a page. Each goes through
//! `wavesrv`, as `wsh view` and `wsh web` do.

use std::path::{Path, PathBuf};

use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::http_client::Url;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::Client;
use wave_backend::rpc::{BlockDef, CommandCreateBlockData};

use crate::state::{AppEvent, AppState, call};
use crate::windows;

/// `addresses` may come before `wavesrv` runs: they are what started the app.
pub fn start(mut addresses: UnboundedReceiver<Vec<String>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(addresses) = addresses.next().await {
            let client = client(cx).await;
            for address in addresses {
                let Some(meta) = view_of(&address, Path::is_dir) else {
                    tracing::warn!("cannot open {address}");
                    continue;
                };
                let opened = cx.update(|cx| {
                    let tab = windows::current_tab(cx);
                    call(&client, move |client| open(client, tab, meta))
                });
                if let Err(error) = opened.await {
                    tracing::warn!(%error, "could not open {address}");
                }
            }
        }
    })
    .detach();
}

/// Once there is one.
async fn client(cx: &mut AsyncApp) -> Client {
    let (sender, mut running) = futures::channel::mpsc::unbounded();
    let _events = cx.update(|cx| {
        if let Some(client) = AppState::client(cx) {
            let _ = sender.unbounded_send(client);
        }
        cx.subscribe(&AppState::entity(cx), move |_, event, cx| {
            if let (AppEvent::Status, Some(client)) = (event, AppState::client(cx)) {
                let _ = sender.unbounded_send(client);
            }
        })
    });
    match running.next().await {
        Some(client) => client,
        // The app quits.
        None => std::future::pending().await,
    }
}

/// In the tab the user saw last, unless no window is open yet.
fn open(client: &Client, tab: Option<String>, meta: Value) -> Result<(), wave_backend::RpcError> {
    let Value::Object(meta) = meta else { return Ok(()) };
    let tab_id = tab.map_or_else(|| client.current_tab().map(|tab| tab.oid), Ok)?;
    client.rpc().create_block(&CommandCreateBlockData {
        tab_id,
        block_def: Some(BlockDef { meta: meta.into_iter().collect(), ..Default::default() }),
        focused: true,
        ..Default::default()
    })?;
    Ok(())
}

fn view_of(address: &str, is_folder: impl Fn(&Path) -> bool) -> Option<Value> {
    let url = Url::parse(address).ok()?;
    match url.scheme() {
        "http" | "https" => Some(json!({ "view": "web", "url": address })),
        "file" => {
            let path: PathBuf = url.to_file_path().ok()?;
            let text = path.to_str()?;
            Some(if is_folder(&path) {
                json!({ "view": "term", "controller": "shell", "cmd:cwd": text })
            } else {
                json!({ "view": "preview", "file": text })
            })
        }
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use serde_json::json;

    use super::view_of;

    #[test]
    fn each_kind_of_address_gets_its_view() {
        let view = |address: &str| view_of(address, |path| path.ends_with("Notes"));
        assert_eq!(view("https://ghostty.org/"), Some(json!({ "view": "web", "url": "https://ghostty.org/" })));
        assert_eq!(
            view("file:///Users/me/My%20Notes/Notes/"),
            Some(json!({ "view": "term", "controller": "shell", "cmd:cwd": "/Users/me/My Notes/Notes/" }))
        );
        assert_eq!(view("file:///tmp/a%23b.md"), Some(json!({ "view": "preview", "file": "/tmp/a#b.md" })));
        assert_eq!(view("ssh://host"), None);
    }
}
