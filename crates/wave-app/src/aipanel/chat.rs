//! The chat of one tab: its messages, the answer that is coming, and what is
//! being written. It goes on while another tab is shown.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::*;
use serde_json::{Value, json};
use uuid::Uuid;
use wave_backend::rpc::{
    CommandGetRTInfoData, CommandGetWaveAIChatData, CommandSetMetaData, CommandSetRTInfoData,
    CommandWaveAIAddContextData, CommandWaveAIToolApproveData, FileData, FileInfo,
};
use wave_backend::{ChatEvent, ChatMessage, ChatPart, ChatRequest, Chunk, Client, Message, Meta, ORef, Part, Reply};

use super::AiEvent;
use super::files::{self, Attachment, RemoteFile};
use super::modes::{self, Modes};
use crate::markdown::{MarkdownEvent, MarkdownOptions, MarkdownView};
use crate::pane::Placement;
use crate::state::{AppEvent, AppState, call};

/// What `wsh ai` sends to the tab it runs in.
const ADD_CONTEXT: &str = "waveaiaddcontext";
/// How long `wavesrv` gets to store what an answer had when it was stopped.
const STORE_DELAY: Duration = Duration::from_millis(500);
const DEFAULT_MAX_TOKENS: i64 = 4096;
pub(super) const BUILDER_MAX_TOKENS: i64 = 24576;

/// Where the chat is.
#[derive(Clone)]
pub enum Place {
    Tab(SharedString),
    /// A window that builds an app: always open, and always with the tools.
    Builder {
        name: SharedString,
        app: SharedString,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    /// Sent, and nothing heard yet.
    Submitted,
    Streaming,
    Failed,
}

/// A message on the screen.
pub struct Shown {
    pub reply: Reply,
    /// One per part, for the assistant's texts.
    pub texts: Vec<Option<Entity<MarkdownView>>>,
    /// One per part, for the files that have a preview.
    pub pictures: Vec<Option<Arc<Image>>>,
    /// Whether the user called the answer good or bad.
    pub feedback: Option<bool>,
}

impl Shown {
    fn new(reply: Reply, cx: &mut Context<Chat>) -> Self {
        let mut this = Self { reply, texts: Vec::new(), pictures: Vec::new(), feedback: None };
        this.follow(false, cx);
        this
    }

    /// Brings what is drawn in step with the message, whose end may still be on
    /// its way.
    fn follow(&mut self, is_growing: bool, cx: &mut Context<Chat>) {
        let message = &self.reply.message;
        let last = message.parts.len().saturating_sub(1);
        for (at, part) in message.parts.iter().enumerate() {
            if at == self.texts.len() {
                self.texts.push(None);
                self.pictures.push(match part {
                    Part::File(file) => files::picture(&file.preview),
                    _ => None,
                });
            }
            let Part::Text(text) = part else { continue };
            if message.from_user {
                continue;
            }
            let shown = self.texts[at].get_or_insert_with(|| {
                let options = MarkdownOptions { is_chat: true, ..Default::default() };
                let view = cx.new(|cx| MarkdownView::new(SharedString::default(), options, cx));
                cx.subscribe(&view, Chat::on_text).detach();
                view
            });
            shown.update(cx, |shown, cx| match is_growing && at == last {
                true => shown.set_growing_text(text.clone().into(), cx),
                false => shown.set_text(text.clone().into(), cx),
            });
        }
    }
}

pub struct Chat {
    pub(super) client: Client,
    place: Place,
    pub(super) modes: Entity<Modes>,
    /// From the tab's metadata: whether the panel is open there, how wide, and
    /// whether the tools may look at the tab's widgets.
    pub(super) is_open: bool,
    pub(super) width: Option<f32>,
    pub(super) has_widget_access: bool,
    chat_id: String,
    /// The mode in use, and the one chosen for this chat.
    pub(super) mode: String,
    chosen_mode: Option<String>,
    pub(super) max_tokens: i64,
    pub(super) status: Status,
    pub(super) is_loaded: bool,
    pub(super) messages: Vec<Shown>,
    /// The user's answers for tools, before `wavesrv` confirms them.
    pub(super) approvals: HashMap<String, String>,
    pub(super) error: Option<SharedString>,
    pub(super) input: Entity<TextareaState>,
    /// What the empty input says.
    pub(super) hint: &'static str,
    pub(super) files: Vec<Attachment>,
    /// See [`super::AiPanel::set_borders`].
    pub(super) borders: [Option<Hsla>; 2],
    pub(super) scroller: Entity<MessageScrollerState>,
    pub(super) focus: FocusHandle,
    /// Dropping it stops the answer.
    answer: Option<Task<()>>,
    _loading: Task<()>,
    _context: Option<Task<()>>,
    _events: Vec<Subscription>,
}

impl EventEmitter<AiEvent> for Chat {}

impl Focusable for Chat {
    /// The input, when there is one.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.has_modes(cx) { self.input.read(cx).focus_handle(cx) } else { self.focus.clone() }
    }
}

impl Chat {
    pub fn new(
        client: &Client,
        place: Place,
        meta: &Meta,
        modes: Entity<Modes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 7).submit_on_enter(true));
        let events = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.observe_in(&modes, window, |this, _, window, cx| {
                this.choose_mode(cx);
                // The first mode brings the input.
                if this.focus.is_focused(window) {
                    window.focus(&this.focus_handle(cx), cx);
                }
                cx.notify();
            }),
            cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    this.choose_mode(cx);
                    cx.notify();
                }
            }),
        ];
        let is_builder = matches!(place, Place::Builder { .. });
        let mut this = Self {
            client: client.clone(),
            modes,
            is_open: is_builder,
            width: None,
            has_widget_access: true,
            chat_id: String::new(),
            mode: String::new(),
            chosen_mode: None,
            max_tokens: if is_builder { BUILDER_MAX_TOKENS } else { DEFAULT_MAX_TOKENS },
            place,
            status: Status::Ready,
            is_loaded: false,
            messages: Vec::new(),
            approvals: HashMap::new(),
            error: None,
            input,
            hint: "",
            borders: [None; 2],
            files: Vec::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(1, cx)),
            focus: cx.focus_handle(),
            answer: None,
            _loading: Task::ready(()),
            _context: None,
            _events: events,
        };
        if !is_builder {
            this.set_meta(meta, cx);
        }
        this.load(window, cx);
        this
    }

    /// The tab's metadata from the store.
    pub fn set_meta(&mut self, meta: &Meta, cx: &mut Context<Self>) {
        let is = |key: &str, otherwise| meta.get(key).and_then(Value::as_bool).unwrap_or(otherwise);
        self.is_open = is("waveai:panelopen", false);
        self.has_widget_access = is("waveai:widgetcontext", true);
        self.width = meta.get("waveai:panelwidth").and_then(Value::as_f64).map(|width| width as f32);
        cx.notify();
    }

    pub(super) fn is_builder(&self) -> bool {
        matches!(self.place, Place::Builder { .. })
    }

    fn oref(&self) -> ORef {
        match &self.place {
            Place::Tab(tab) => ORef::new("tab", tab),
            Place::Builder { name, .. } => ORef::new("builder", name),
        }
    }

    fn store_meta(&self, key: &str, value: Value, cx: &App) {
        let data = CommandSetMetaData { oref: self.oref(), meta: Meta::from_iter([(key.to_string(), value)]) };
        AppState::backend(cx, |backend| backend.run("describe a tab", move |client| client.rpc().set_meta(&data)));
    }

    /// What `wavesrv` keeps for the tab until it ends.
    fn store_info(&self, key: &str, value: Value, cx: &App) {
        let data = Meta::from_iter([(key.to_string(), value)]);
        let data = CommandSetRTInfoData { oref: self.oref(), data, delete: false };
        AppState::backend(cx, |backend| backend.run("describe a chat", move |client| client.rpc().set_rt_info(&data)));
    }

    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.is_open != open {
            self.is_open = open;
            self.store_meta("waveai:panelopen", open.into(), cx);
            if open {
                self.scroll_to_end(cx);
            }
            cx.notify();
        }
    }

    pub fn store_width(&self, cx: &App) {
        if let Some(width) = self.width {
            self.store_meta("waveai:panelwidth", (width.round() as i64).into(), cx);
        }
    }

    pub fn set_widget_access(&mut self, access: bool, cx: &mut Context<Self>) {
        self.has_widget_access = access;
        self.store_meta("waveai:widgetcontext", access.into(), cx);
        cx.notify();
    }

    pub fn set_max_tokens(&mut self, tokens: i64, cx: &mut Context<Self>) {
        self.max_tokens = tokens;
        self.store_info("waveai:maxoutputtokens", tokens.into(), cx);
        cx.notify();
    }

    pub fn has_modes(&self, cx: &App) -> bool {
        self.modes.read(cx).configs().is_some_and(|configs| !configs.is_empty())
    }

    pub fn set_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.chosen_mode = Some(mode.into());
        self.store_info("waveai:mode", mode.into(), cx);
        self.choose_mode(cx);
        cx.notify();
    }

    /// The chosen mode, or the default one when there is none or it is gone.
    fn choose_mode(&mut self, cx: &App) {
        let modes = self.modes.read(cx);
        let Some(configs) = modes.configs() else { return };
        if self.chosen_mode.as_ref().is_some_and(|mode| !configs.contains_key(mode)) {
            self.chosen_mode = None;
            self.store_info("waveai:mode", Value::Null, cx);
        }
        let default = || modes::default(configs, &AppState::config(cx).settings.waveai_defaultmode);
        self.mode = self.chosen_mode.clone().unwrap_or_else(default);
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let info = CommandGetRTInfoData { oref: self.oref() };
        let known = call(&self.client, move |client| {
            let info = client.rpc().get_rt_info(&info)?.unwrap_or_default();
            let messages = match info.waveai_chatid.as_str() {
                "" => Ok(Vec::new()),
                chat_id => read(client, chat_id),
            };
            Ok((info, messages))
        });
        self._loading = cx.spawn_in(window, async move |this, cx| {
            let known = known.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (info, messages) = known.unwrap_or_else(|error| (Default::default(), Err(error)));
                this.is_loaded = true;
                this.chosen_mode = Some(info.waveai_mode).filter(|mode| !mode.is_empty());
                if info.waveai_maxoutputtokens > 0 {
                    this.max_tokens = info.waveai_maxoutputtokens;
                }
                this.choose_mode(cx);
                match messages {
                    Ok(messages) if !info.waveai_chatid.is_empty() => {
                        this.chat_id = info.waveai_chatid;
                        this.show(messages, cx);
                    }
                    Ok(_) => this.new_chat(cx),
                    Err(error) => {
                        tracing::warn!(%error, "could not load the chat");
                        this.new_chat(cx);
                    }
                }
                this.serve(window, cx);
            });
        });
    }

    fn show(&mut self, messages: Vec<Message>, cx: &mut Context<Self>) {
        self.messages = messages.into_iter().map(|message| Shown::new(message.into(), cx)).collect();
        let rows = self.rows();
        self.scroller.update(cx, |scroller, cx| scroller.reset(rows, cx));
        cx.notify();
    }

    /// The list of modes is the first; the last may stand for an answer of
    /// which nothing has come yet.
    fn rows(&self) -> usize {
        1 + self.messages.len() + usize::from(self.status == Status::Submitted)
    }

    fn follow_messages(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows();
        self.scroller.update(cx, |scroller, cx| {
            let had = scroller.item_count();
            if rows > had {
                scroller.append(rows - had, cx);
            } else if rows < had {
                scroller.splice(rows..had, 0, cx);
            }
            scroller.remeasure_items(rows - 1..rows, cx);
        });
        cx.notify();
    }

    fn scroll_to_end(&self, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if !self.is_loaded {
            return;
        }
        self.answer = None;
        self.status = Status::Ready;
        self.files.clear();
        self.approvals.clear();
        self.error = None;
        self.chat_id = Uuid::new_v4().to_string();
        self.store_info("waveai:chatid", self.chat_id.as_str().into(), cx);
        self.show(Vec::new(), cx);
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.status, Status::Submitted | Status::Streaming)
    }

    pub fn has_input(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
    }

    /// Whether closing the tab would lose something: the answer ends with it.
    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.status != Status::Ready || self.has_input(cx)
    }

    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if matches!(text.as_str(), "/clear" | "/new") {
            self.set_input("", window, cx);
            return self.new_chat(cx);
        }
        if (text.is_empty() && self.files.is_empty()) || self.is_busy() || !self.is_loaded {
            return;
        }
        self.error = None;
        let files = std::mem::take(&mut self.files);
        let words = (!text.is_empty()).then_some(text);
        let parts = words.clone().map(Part::Text).into_iter().chain(files.iter().map(|file| Part::File(file.sent())));
        let message = Message { id: Uuid::new_v4().to_string(), from_user: true, parts: parts.collect() };
        self.messages.push(Shown::new(message.into(), cx));
        self.set_input("", window, cx);
        self.ask(words, files, cx);
        self.follow_messages(cx);
        self.scroll_to_end(cx);
    }

    fn ask(&mut self, words: Option<String>, files: Vec<Attachment>, cx: &mut Context<Self>) {
        self.status = Status::Submitted;
        let client = self.client.clone();
        let mut request = ChatRequest {
            msg: ChatMessage { message_id: Uuid::new_v4().to_string(), parts: Vec::new() },
            chat_id: self.chat_id.clone(),
            widget_access: self.has_widget_access,
            mode: self.mode.clone(),
            ..ChatRequest::default()
        };
        match &self.place {
            Place::Tab(tab) => request.tab_id = tab.to_string(),
            Place::Builder { name, app } => {
                (request.builder_id, request.builder_app_id) = (name.to_string(), app.to_string());
            }
        }
        let (sender, mut events) = unbounded();
        let send = move || {
            let words = words.map(|text| ChatPart::Text { text });
            request.msg.parts = words.into_iter().chain(files.iter().map(Attachment::part)).collect();
            client.chat(&request, move |event| _ = sender.unbounded_send(event))
        };
        self.answer = Some(cx.spawn(async move |this, cx| {
            let _stream = blocking::unblock(send).await;
            while let Some(event) = events.next().await {
                // All that is there, for one new frame.
                let mut batch = vec![event];
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                if this.update(cx, |this, cx| this.on_answer(batch, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn on_answer(&mut self, events: Vec<ChatEvent>, cx: &mut Context<Self>) {
        for event in events {
            match event {
                ChatEvent::Chunk(chunk) => self.on_chunk(chunk),
                ChatEvent::End(result) => {
                    self.status = if result.is_ok() { Status::Ready } else { Status::Failed };
                    if let Err(error) = result {
                        let error = if error.is_empty() { "An error occurred".into() } else { error };
                        self.error = Some(error.into());
                    }
                }
            }
        }
        let is_busy = self.is_busy();
        if let Some(last) = self.messages.last_mut() {
            last.follow(is_busy, cx);
        }
        self.follow_messages(cx);
        if !self.is_busy() {
            self.scroll_to_end(cx);
        }
    }

    fn on_text(&mut self, _: Entity<MarkdownView>, event: &MarkdownEvent, cx: &mut Context<Self>) {
        let MarkdownEvent::Link(url) = event;
        match crate::files::page(url, &AppState::config(cx)) {
            Some(meta) => cx.emit(AiEvent::Open(meta, Placement::Auto)),
            None => cx.open_url(url),
        }
    }

    fn on_chunk(&mut self, chunk: Chunk) {
        if self.status == Status::Submitted {
            self.status = Status::Streaming;
            let (texts, pictures) = (Vec::new(), Vec::new());
            self.messages.push(Shown { reply: Reply::default(), texts, pictures, feedback: None });
        }
        if let Some(last) = self.messages.last_mut() {
            last.reply.apply(chunk);
        }
    }

    /// Stops the answer, and then shows what `wavesrv` kept of it, which is
    /// what the model will remember.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if !self.is_busy() {
            return;
        }
        self.status = Status::Ready;
        let (client, chat_id) = (self.client.clone(), self.chat_id.clone());
        self.answer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STORE_DELAY).await;
            let kept = call(&client, move |client| read(client, &chat_id)).await;
            let _ = this.update(cx, |this, cx| match kept {
                Ok(messages) => this.show(messages, cx),
                Err(error) => tracing::warn!(%error, "could not read the chat after the stop"),
            });
        }));
        self.follow_messages(cx);
    }

    pub fn answer_tools(&mut self, ids: &[String], approved: bool, cx: &mut Context<Self>) {
        let approval = if approved { "user-approved" } else { "user-denied" };
        self.approvals.extend(ids.iter().map(|id| (id.clone(), approval.to_string())));
        let answer = |id: &String| CommandWaveAIToolApproveData { tool_call_id: id.clone(), approval: approval.into() };
        let answers: Vec<_> = ids.iter().map(answer).collect();
        let sent = call(&self.client, move |client| {
            answers.iter().try_for_each(|answer| client.rpc().wave_ai_tool_approve(answer))
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = sent.await {
                let _ = this.update(cx, |this, cx| this.set_error(error.to_string(), cx));
            }
        })
        .detach();
        self.follow_messages(cx);
    }

    pub fn set_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn open_diff(&self, file: &str, call_id: &str, cx: &mut Context<Self>) {
        let meta = json!({
            "view": "aifilediff",
            "file": file,
            "aifilediff:chatid": self.chat_id,
            "aifilediff:toolcallid": call_id,
        });
        open(meta, cx);
    }

    pub fn open_configuration(cx: &mut Context<Self>) {
        open(json!({ "view": "waveconfig", "file": "waveai.json" }), cx);
    }

    fn set_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx);
            input.set_selected_range(text.len()..text.len(), cx);
        });
    }

    /// Adds to what is being written, on a line of its own or after a space.
    pub fn append(&mut self, text: &str, own_line: bool, window: &mut Window, cx: &mut Context<Self>) {
        let whole = appended(&self.input.read(cx).value(), text, own_line);
        self.set_input(&whole, window, cx);
    }

    pub fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.has_modes(cx) || paths.is_empty() {
            return;
        }
        let read = blocking::unblock(move || files::read(&paths));
        cx.spawn(async move |this, cx| {
            let (files, problem) = read.await;
            this.update(cx, |this, cx| {
                this.files.extend(files);
                if let Some(problem) = problem {
                    this.set_error(problem, cx);
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    /// A picture without a file, from the clipboard.
    pub fn attach_picture(&mut self, picture: Image, cx: &mut Context<Self>) {
        let mime = picture.format.mime_type();
        let ending = mime.rsplit(['/', '+']).next().filter(|_| mime != "image/svg+xml").unwrap_or("svg");
        let name = format!("image.{ending}");
        if let Some(problem) = files::refusal(&name, picture.bytes.len() as u64, mime) {
            return self.set_error(problem, cx);
        }
        let read = blocking::unblock(move || Attachment::new(name, mime.into(), picture.bytes));
        cx.spawn(async move |this, cx| {
            let file = read.await;
            this.update(cx, |this, cx| {
                this.files.push(file);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    /// A file of the file browser, on this computer or another.
    pub fn attach_remote(&mut self, file: RemoteFile, cx: &mut Context<Self>) {
        if !self.has_modes(cx) {
            return;
        }
        let read = call(&self.client, move |client| Ok(read_remote(client, file)));
        cx.spawn(async move |this, cx| {
            let read = read.await.unwrap_or_else(|error| Err(error.to_string()));
            this.update(cx, |this, cx| match read {
                Ok(file) => {
                    this.files.push(file);
                    cx.notify();
                }
                Err(problem) => this.set_error(problem, cx),
            })
        })
        .detach_and_log_err(cx);
    }

    pub fn detach(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.files.len() {
            self.files.remove(index);
            cx.notify();
        }
    }

    /// Takes what `wsh ai` sends to this tab, one request after another.
    fn serve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Place::Tab(tab) = &self.place else { return };
        let mut requests = crate::tabclient::serve(tab, &[ADD_CONTEXT], cx);
        self._context = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some((_, request)) = requests.next().await {
                let added = async {
                    let context: CommandWaveAIAddContextData = serde_json::from_value(request.data.clone())?;
                    let files = context.files.clone();
                    let files = blocking::unblock(move || {
                        files.into_iter().map(received).collect::<Result<Vec<_>, base64::DecodeError>>()
                    });
                    let files = files.await?;
                    this.update_in(cx, |this, window, cx| this.add_context(&context, files, window, cx))
                };
                request.answer(added.await.map(|()| Value::Null).map_err(|error: anyhow::Error| error.to_string()));
            }
        }));
    }

    fn add_context(
        &mut self,
        context: &CommandWaveAIAddContextData,
        files: Vec<Attachment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_open(true, cx);
        if context.new_chat {
            self.new_chat(cx);
        }
        self.files.extend(files);
        if !context.text.is_empty() {
            self.append(&context.text, false, window, cx);
        }
        if context.submit {
            self.submit(window, cx);
        }
        cx.notify();
    }
}

/// For a look, over the other blocks.
fn open(meta: Value, cx: &mut Context<Chat>) {
    if let Value::Object(meta) = meta {
        cx.emit(AiEvent::Open(meta, Placement::Ephemeral));
    }
}

fn read(client: &Client, chat_id: &str) -> Result<Vec<Message>, wave_backend::RpcError> {
    let chat = client.rpc().get_wave_ai_chat(&CommandGetWaveAIChatData { chat_id: chat_id.into() })?;
    Ok(chat.unwrap_or_default().messages.into_iter().map(Message::from).collect())
}

fn received(file: wave_backend::rpc::AIAttachedFile) -> Result<Attachment, base64::DecodeError> {
    Ok(Attachment::new(file.name, file.r#type, BASE64_STANDARD.decode(file.data64)?))
}

fn read_remote(client: &Client, file: RemoteFile) -> Result<Attachment, String> {
    const DIRECTORY: &str = "Cannot add directories to Wave AI. Please select a file.";
    let RemoteFile { uri, name, is_directory } = file;
    if is_directory {
        return Err(DIRECTORY.into());
    }
    let failed = |error: &dyn std::fmt::Display| format!("Failed to add file: {error}");
    let named = FileData { info: Some(FileInfo { path: uri, ..FileInfo::default() }), ..FileData::default() };
    let info = client.rpc().file_info(&named).map_err(|error| failed(&error))?.unwrap_or_default();
    if info.not_found {
        return Err(format!("File not found: {name}"));
    }
    if info.is_dir {
        return Err(DIRECTORY.into());
    }
    if let Some(problem) = files::refusal(&name, info.size.max(0) as u64, &info.mime_type) {
        return Err(problem);
    }
    let content = client.rpc().file_read(&named).map_err(|error| failed(&error))?.unwrap_or_default();
    let content = BASE64_STANDARD.decode(content.data64).map_err(|error| failed(&error))?;
    if content.is_empty() {
        return Err(format!("Failed to read file: {name}"));
    }
    Ok(Attachment::new(name, info.mime_type, content))
}

fn appended(before: &str, text: &str, own_line: bool) -> String {
    let separator = match before.chars().last() {
        None | Some('\n') => "",
        Some(_) if own_line => "\n",
        Some(' ') => "",
        Some(_) => " ",
    };
    format!("{before}{separator}{text}")
}

#[cfg(test)]
mod tests {
    use super::appended;

    #[test]
    fn text_is_added_after_a_space_or_on_its_own_line() {
        assert_eq!(appended("", "b", true), "b");
        assert_eq!(appended("a", "b", false), "a b");
        assert_eq!(appended("a ", "b", false), "a b");
        assert_eq!(appended("a\n", "b", false), "a\nb");
        assert_eq!(appended("a", "b", true), "a\nb");
        assert_eq!(appended("a ", "b", true), "a \nb");
    }
}
