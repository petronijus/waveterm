//! An Excalidraw drawing. The page (`tools/web/src/excalidraw.jsx`) has
//! Excalidraw itself; here its drawing is read and stored.

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{CommandEventReadHistoryData, CommandExcalidrawPushData, FileData, FileInfo, event};
use wave_backend::{Client, RpcError};

use crate::pane::{Pane, PaneContext, PaneEvent, PaneView};
use crate::state::{AppState, Listener, call, listen};
use crate::webhost::pages::OwnPage;
use crate::webhost::{Page, PageEvent, PageOptions, Site, Store};

/// After the last change; the page has waited 0.2 s by then.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(1300);
/// Of the file as it goes to `wavesrv`.
const MAX_SIZE: usize = 8 * 1024 * 1024;

/// Drawings may embed other pages, such as a video.
const PAGE: OwnPage = OwnPage { name: "excalidraw", policy: "img-src 'self' data: blob:; frame-src https:" };

/// A drawing that is not stored yet, and where it belongs.
struct Draft {
    file: String,
    text: String,
}

struct Excalidraw {
    context: PaneContext,
    page: Entity<Page>,
    /// As the drawing was read from; the metadata may name another by now.
    file: Option<String>,
    is_dirty: bool,
    draft: Option<Draft>,
    /// Counts what happened to the drawing, to know whether a stored one is
    /// still the newest.
    changes: u64,
    /// One came since the page listens, so the last one of before is old.
    was_pushed: bool,
    _saving: Task<()>,
    _events: Option<Listener>,
    _subscriptions: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    let options = PageOptions { url: PAGE.url(), site: Site::Own(PAGE, None), store: Store::Own, user_agent: None };
    let page = Page::open(options, window, cx)?;
    Ok(Box::new(cx.new(|cx| Excalidraw::new(context, page, cx))))
}

impl EventEmitter<PaneEvent> for Excalidraw {}

impl Focusable for Excalidraw {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.page.focus_handle(cx)
    }
}

impl Excalidraw {
    fn new(context: PaneContext, page: Entity<Page>, cx: &mut Context<Self>) -> Self {
        let block = context.block.clone();
        cx.spawn(async move |this, cx| {
            // That it could not be made the tab says.
            if let Ok(block) = blocking::unblock(move || block.wait()).await {
                let _ = this.update(cx, |this, cx| {
                    let scope = format!("block:{block}");
                    let client = this.context.client.clone();
                    let events = listen(cx, &client, event::EXCALIDRAW_PUSHSCENE, Some(&scope), |this, event, cx| {
                        this.push(event.data.clone(), cx);
                    });
                    this._events = Some(events);
                });
            }
        })
        .detach();
        let subscriptions = vec![
            cx.subscribe(&page, |this, _, event, cx| match event {
                PageEvent::Message(message) => this.on_message(message, cx),
                PageEvent::NewWindow(url) | PageEvent::Leaves(url) => cx.open_url(url),
                PageEvent::Focused => cx.emit(PaneEvent::Focused),
                PageEvent::Changed | PageEvent::Arrived(_) | PageEvent::HasFocus(_) => {}
            }),
            cx.observe(&context.meta, |this, _, cx| {
                let file = this.file_now(cx);
                if this.file != file {
                    // Excalidraw takes its first drawing when it starts.
                    this.save_now(cx);
                    this.file = file;
                    this.page.update(cx, |page, cx| page.reload(cx));
                }
                cx.emit(PaneEvent::Changed);
            }),
            cx.on_release(|this, cx| this.save_now(cx)),
        ];
        let mut this = Self {
            context,
            page,
            file: None,
            is_dirty: false,
            draft: None,
            changes: 0,
            was_pushed: false,
            _saving: Task::ready(()),
            _events: None,
            _subscriptions: subscriptions,
        };
        this.file = this.file_now(cx);
        this
    }

    fn file_now(&self, cx: &App) -> Option<String> {
        let meta = self.context.meta.read(cx);
        let connection = match meta.text("connection") {
            "" => "local",
            connection => connection,
        };
        let file = meta.text("file");
        (!file.is_empty()).then(|| format!("wsh://{connection}/{file}"))
    }

    fn on_message(&mut self, message: &Value, cx: &mut Context<Self>) {
        match message["type"].as_str().unwrap_or_default() {
            "ready" => self.load(cx),
            "changed" => {
                self.changes += 1;
                self.set_dirty(true, cx);
            }
            "draft" => {
                let (Some(file), Some(text)) = (self.file.clone(), message["text"].as_str()) else { return };
                self.draft = Some(Draft { file, text: text.into() });
                self._saving = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(AUTOSAVE_DELAY).await;
                    let _ = this.update(cx, |this, cx| this.save(cx));
                });
            }
            _ => {}
        }
    }

    fn set_dirty(&mut self, is_dirty: bool, cx: &mut Context<Self>) {
        if self.is_dirty != is_dirty {
            self.is_dirty = is_dirty;
            cx.emit(PaneEvent::Changed);
        }
    }

    fn tell(&self, message: Value, cx: &mut Context<Self>) {
        self.page.update(cx, |page, cx| page.send(message, cx));
    }

    fn complain(&self, status: &str, text: &str, cx: &mut Context<Self>) {
        self.tell(json!({ "type": "problem", "status": status, "text": text }), cx);
    }

    /// The file, and what was pushed before this pane was there to hear it.
    fn load(&mut self, cx: &mut Context<Self>) {
        // The page starts anew, maybe because someone loaded it again.
        self.save_now(cx);
        self.was_pushed = false;
        self.set_dirty(false, cx);
        let (file, block) = (self.file.clone(), self.context.block.clone());
        let read = call(&self.context.client, move |client| {
            let (scene, problem) = match file.as_deref().map(|file| read(client, file)).transpose() {
                Ok(scene) => (scene.flatten(), None),
                Err(error) => (None, Some(error)),
            };
            let push = match block.wait().map_err(RpcError::Remote).and_then(|block| last_push(client, &block)) {
                Ok(push) => push.filter(|push| scene.as_ref().is_none_or(|scene| scene.is_before(push))),
                Err(error) => {
                    tracing::warn!(%error, "what was drawn by wsh before");
                    None
                }
            };
            Ok((scene, problem, push))
        });
        let file = self.file.clone();
        cx.spawn(async move |this, cx| {
            let Ok((scene, problem, push)) = read.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.file != file {
                    return;
                }
                this.tell(json!({ "type": "open", "text": scene.map(|scene| scene.text) }), cx);
                if let Some(error) = problem {
                    this.complain("File Read Failed", &error.to_string(), cx);
                }
                if let Some(push) = push.filter(|_| !this.was_pushed) {
                    this.push(json!(push), cx);
                }
            });
        })
        .detach();
    }

    fn push(&mut self, data: Value, cx: &mut Context<Self>) {
        self.was_pushed = true;
        self.tell(json!({ "type": "push", "data": data }), cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.take() else { return };
        let changes = self.changes;
        let (sender, stored) = futures::channel::oneshot::channel();
        // In order with the drafts before it.
        AppState::backend(cx, |backend| {
            backend.run("store a drawing", move |client| {
                let _ = sender.send(write(client, &draft));
                Ok(())
            });
        });
        cx.spawn(async move |this, cx| {
            let Ok(stored) = stored.await else { return };
            let _ = this.update(cx, |this, cx| match stored {
                Ok(()) if this.changes == changes => this.set_dirty(false, cx),
                Ok(()) => {}
                Err((status, text)) => this.complain(status, &text, cx),
            });
        })
        .detach();
    }

    /// What is left when nobody is there any more to see a problem.
    fn save_now(&mut self, cx: &App) {
        if let Some(draft) = self.draft.take() {
            AppState::backend(cx, |backend| {
                backend.run("store a drawing", move |client| {
                    write(client, &draft).map_err(|(status, text)| RpcError::Remote(format!("{status}: {text}")))
                });
            });
        }
    }
}

struct Scene {
    text: String,
    /// In milliseconds.
    modified: i64,
}

impl Scene {
    /// Whether a push is newer than what is in the file.
    fn is_before(&self, push: &CommandExcalidrawPushData) -> bool {
        if push.push_id.is_empty() {
            return true;
        }
        let Ok(scene) = serde_json::from_str::<Value>(&self.text) else { return true };
        scene["wavepushid"] != push.push_id.as_str() && (push.push_ts == 0 || self.modified <= push.push_ts)
    }
}

/// None when there is no such file yet.
fn read(client: &Client, file: &str) -> Result<Option<Scene>, RpcError> {
    let data = client.rpc().file_read(&at(file))?.unwrap_or_default();
    let info = data.info.unwrap_or_default();
    if info.not_found {
        return Ok(None);
    }
    let text = BASE64_STANDARD.decode(&data.data64).map_err(|error| RpcError::Decode(error.to_string()))?;
    Ok(Some(Scene { text: String::from_utf8_lossy(&text).into_owned(), modified: info.mod_time }))
}

/// Says what went wrong and how.
fn write(client: &Client, draft: &Draft) -> Result<(), (&'static str, String)> {
    let data64 = BASE64_STANDARD.encode(&draft.text);
    if data64.len() > MAX_SIZE {
        let text = "The diagram exceeds the maximum autosave size of 8MB. \
                    Remove large embedded images to keep autosave working.";
        return Err(("Diagram Too Large", text.into()));
    }
    let stored = client.rpc().file_write(&FileData { data64, ..at(&draft.file) });
    stored.map_err(|error| ("Autosave Failed", error.to_string()))
}

fn at(file: &str) -> FileData {
    FileData { info: Some(FileInfo { path: file.into(), ..FileInfo::default() }), ..FileData::default() }
}

fn last_push(client: &Client, block: &str) -> Result<Option<CommandExcalidrawPushData>, RpcError> {
    let pushes = client.rpc().event_read_history(&CommandEventReadHistoryData {
        event: event::EXCALIDRAW_PUSHSCENE.into(),
        scope: format!("block:{block}"),
        max_items: 1,
    })?;
    let push = pushes.into_iter().flatten().next_back();
    push.map(|push| serde_json::from_value(push.data).map_err(|error| RpcError::Decode(error.to_string()))).transpose()
}

impl PaneView for Excalidraw {
    fn title(&self, cx: &App) -> SharedString {
        let name = match self.context.meta.read(cx).text("file") {
            "" => "Excalidraw",
            file => file.rsplit('/').next().unwrap_or_default(),
        };
        if self.is_dirty { format!("{name} *").into() } else { name.to_string().into() }
    }

    fn icon(&self, _: &App) -> SharedString {
        "pen-ruler".into()
    }

    fn has_unsaved(&self, _: &App) -> bool {
        self.is_dirty
    }

    fn show_native(&mut self, shown: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.page.read(cx).set_visible(shown, cx);
    }
}

impl Render for Excalidraw {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.page.clone())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wave_backend::rpc::CommandExcalidrawPushData;

    use super::Scene;

    #[test]
    fn a_push_is_drawn_unless_the_file_has_it_or_is_newer() {
        let push = CommandExcalidrawPushData { push_id: "b".into(), push_ts: 100, ..Default::default() };
        let scene = |id: &str, modified| Scene { text: json!({ "wavepushid": id }).to_string(), modified };
        assert!(scene("a", 99).is_before(&push));
        assert!(!scene("b", 99).is_before(&push));
        assert!(!scene("a", 101).is_before(&push));
        assert!(Scene { text: "no JSON".into(), modified: 101 }.is_before(&push));
    }
}
