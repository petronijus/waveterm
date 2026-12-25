//! Wave AI's chat: one request per message of the user, answered with
//! server-sent events in the AI SDK's "UI message stream" format, out of which
//! [`Reply`] builds the assistant's message.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{AUTH_HEADER, Client};
use crate::generated::{UIMessage, UIMessagePart};

const PATH: &str = "/api/post-chat-message";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The server says something every second, also while a tool waits for the
/// user's approval; when it does not, it is gone.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
/// Ends a stream that was not cut off.
const DONE: &str = "[DONE]";

/// A message of the user with what the answer depends on.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatRequest {
    pub msg: ChatMessage,
    #[serde(rename = "chatid")]
    pub chat_id: String,
    /// Whether the tools that read terminals, files and other widgets are
    /// there.
    #[serde(rename = "widgetaccess")]
    pub widget_access: bool,
    #[serde(rename = "aimode")]
    pub mode: String,
    /// Of the tab the chat is in, or else of the builder and its app.
    #[serde(rename = "tabid", skip_serializing_if = "String::is_empty")]
    pub tab_id: String,
    #[serde(rename = "builderid", skip_serializing_if = "String::is_empty")]
    pub builder_id: String,
    #[serde(rename = "builderappid", skip_serializing_if = "String::is_empty")]
    pub builder_app_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ChatMessage {
    #[serde(rename = "messageid")]
    pub message_id: String,
    pub parts: Vec<ChatPart>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ChatPart {
    Text {
        text: String,
    },
    File {
        #[serde(rename = "filename")]
        name: String,
        #[serde(rename = "mimetype")]
        mime: String,
        /// A `data:` URL with the whole content.
        url: String,
        size: u64,
        /// A `data:` URL with a small picture of it.
        #[serde(rename = "previewurl", skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
}

/// One event of the answer. The ones that say nothing about the message are
/// [`Chunk::Other`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum Chunk {
    Start {
        #[serde(default)]
        message_id: String,
    },
    /// The model is asked, again after every round of tools.
    StartStep,
    TextStart {
        id: String,
    },
    TextDelta {
        id: String,
        delta: String,
    },
    TextEnd {
        id: String,
    },
    ReasoningStart {
        id: String,
    },
    ReasoningDelta {
        id: String,
        delta: String,
    },
    ReasoningEnd {
        id: String,
    },
    ToolInputStart {
        tool_call_id: String,
    },
    ToolInputAvailable {
        tool_call_id: String,
    },
    #[serde(rename = "data-tooluse")]
    ToolUse {
        #[serde(default)]
        id: String,
        data: Box<ToolUse>,
    },
    #[serde(rename = "data-toolprogress")]
    ToolProgress {
        #[serde(default)]
        id: String,
        data: ToolProgress,
    },
    FinishStep,
    Error {
        error_text: String,
    },
    #[serde(other)]
    Other,
}

/// A tool the model called. The names are those of the store, `pending`,
/// `completed` and `error` for the status, `needs-approval` and so on for the
/// approval.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ToolUse {
    #[serde(rename = "toolcallid")]
    pub call_id: String,
    #[serde(rename = "toolname")]
    pub name: String,
    #[serde(rename = "tooldesc")]
    pub description: String,
    pub status: String,
    /// When it ran, in milliseconds since 1970.
    #[serde(rename = "runts")]
    pub ran_at: i64,
    #[serde(rename = "errormessage")]
    pub error: String,
    pub approval: String,
    /// The widget it is about.
    #[serde(rename = "blockid")]
    pub block_id: String,
    /// The copy of a file from before the tool wrote it.
    #[serde(rename = "writebackupfilename")]
    pub backup: String,
    /// The file it writes.
    #[serde(rename = "inputfilename")]
    pub file: String,
}

/// What a tool says before it is ready to run.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct ToolProgress {
    #[serde(rename = "toolcallid")]
    pub call_id: String,
    #[serde(rename = "toolname")]
    pub name: String,
    #[serde(rename = "statuslines", deserialize_with = "crate::json::null_as_default")]
    pub lines: Vec<String>,
}

/// A file that went along with a message of the user.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SentFile {
    #[serde(rename = "filename")]
    pub name: String,
    pub size: u64,
    #[serde(rename = "mimetype")]
    pub mime: String,
    #[serde(rename = "previewurl")]
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Reasoning(String),
    ToolUse(ToolUse),
    ToolProgress(ToolProgress),
    File(SentFile),
    /// Something the chat does not show, but which says that what came before
    /// it is finished.
    Hidden,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub id: String,
    pub from_user: bool,
    pub parts: Vec<Part>,
}

impl Message {
    /// All of its text, paragraphs between the parts.
    pub fn text(&self) -> String {
        let texts = self.parts.iter().filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n\n")
    }
}

/// From the store of `wavesrv`.
impl From<UIMessage> for Message {
    fn from(message: UIMessage) -> Self {
        Self {
            id: message.id,
            from_user: message.role == "user",
            parts: message.parts.into_iter().map(Part::from).collect(),
        }
    }
}

impl From<UIMessagePart> for Part {
    fn from(part: UIMessagePart) -> Self {
        fn data<T: for<'a> Deserialize<'a>>(data: Value, part: fn(T) -> Part) -> Part {
            serde_json::from_value(data).map_or(Part::Hidden, part)
        }
        match part.r#type.as_str() {
            "text" => Self::Text(part.text),
            "reasoning" => Self::Reasoning(part.text),
            "data-tooluse" => data(part.data, Self::ToolUse),
            "data-toolprogress" => data(part.data, Self::ToolProgress),
            "data-userfile" => data(part.data, Self::File),
            _ => Self::Hidden,
        }
    }
}

/// The message that a stream builds.
#[derive(Debug, Default)]
pub struct Reply {
    pub message: Message,
    /// Parts that still grow, by the stream's name for them.
    open: HashMap<String, usize>,
    /// Parts with data, which a later one of the same name replaces.
    data: HashMap<String, usize>,
}

/// A message that is complete already.
impl From<Message> for Reply {
    fn from(message: Message) -> Self {
        Self { message, ..Self::default() }
    }
}

impl Reply {
    /// Whether the message is another one now.
    pub fn apply(&mut self, chunk: Chunk) -> bool {
        match chunk {
            Chunk::Start { message_id } => self.message.id = message_id,
            Chunk::StartStep | Chunk::ToolInputStart { .. } => self.message.parts.push(Part::Hidden),
            Chunk::TextStart { id } => self.start(id, Part::Text(String::new())),
            Chunk::TextDelta { id, delta } => self.grow(id, &delta, Part::Text),
            Chunk::ReasoningStart { id } => self.start(id, Part::Reasoning(String::new())),
            Chunk::ReasoningDelta { id, delta } => self.grow(id, &delta, Part::Reasoning),
            Chunk::TextEnd { id } | Chunk::ReasoningEnd { id } => {
                self.open.remove(&id);
                return false;
            }
            Chunk::FinishStep => {
                self.open.clear();
                return false;
            }
            Chunk::ToolUse { id, data } => {
                let id = format!("use {}", if id.is_empty() { &data.call_id } else { &id });
                self.replace(id, Part::ToolUse(*data));
            }
            Chunk::ToolProgress { id, data } => {
                let id = format!("progress {}", if id.is_empty() { &data.call_id } else { &id });
                self.replace(id, Part::ToolProgress(data));
            }
            Chunk::ToolInputAvailable { .. } | Chunk::Error { .. } | Chunk::Other => return false,
        }
        true
    }

    fn start(&mut self, id: String, part: Part) {
        self.open.insert(id, self.message.parts.len());
        self.message.parts.push(part);
    }

    fn grow(&mut self, id: String, delta: &str, part: fn(String) -> Part) {
        let at = self.open.get(&id).copied();
        match at.and_then(|at| self.message.parts.get_mut(at)) {
            Some(Part::Text(text) | Part::Reasoning(text)) => text.push_str(delta),
            // `wavesrv` drops events when it cannot send them fast enough, the
            // start of a text as well.
            _ => self.start(id, part(delta.to_string())),
        }
    }

    fn replace(&mut self, id: String, part: Part) {
        match self.data.get(&id) {
            Some(at) => self.message.parts[*at] = part,
            None => {
                self.data.insert(id, self.message.parts.len());
                self.message.parts.push(part);
            }
        }
    }
}

/// What the reader of an answer hears.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    Chunk(Chunk),
    /// The last one: the answer is complete, or why it is not.
    End(Result<(), String>),
}

enum Connection {
    Opening,
    Open(TcpStream),
    Stopped,
}

/// An answer that is still coming. Dropping it stops the model, and the tools
/// that wait for an approval.
#[must_use]
pub struct ChatStream(Arc<Mutex<Connection>>);

impl Drop for ChatStream {
    fn drop(&mut self) {
        if let Connection::Open(socket) = std::mem::replace(&mut *self.0.lock(), Connection::Stopped) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl Client {
    /// Sends a message and hands out the answer as it comes, on a thread of its
    /// own. After the stream is dropped nothing more is handed out, except what
    /// was on its way at that moment.
    pub fn chat(&self, request: &ChatRequest, mut handle: impl FnMut(ChatEvent) + Send + 'static) -> ChatStream {
        let connection = Arc::new(Mutex::new(Connection::Opening));
        let (web, key) = self.web();
        let (key, body) = (key.to_string(), serde_json::to_vec(request).expect("strings and numbers"));
        let body = {
            let connection = Arc::clone(&connection);
            move || {
                let result = receive(web, &key, &body, &connection, |chunk| handle(ChatEvent::Chunk(chunk)));
                if !matches!(*connection.lock(), Connection::Stopped) {
                    handle(ChatEvent::End(result));
                }
            }
        };
        thread::Builder::new().name("chat".into()).spawn(body).expect("a thread for the chat");
        ChatStream(connection)
    }
}

fn receive(
    web: SocketAddr,
    key: &str,
    body: &[u8],
    connection: &Mutex<Connection>,
    mut handle: impl FnMut(Chunk),
) -> Result<(), String> {
    let lost = |error: io::Error| format!("The connection to Wave's backend is lost: {error}");
    let mut socket = TcpStream::connect_timeout(&web, CONNECT_TIMEOUT).map_err(lost)?;
    socket.set_read_timeout(Some(SILENCE_LIMIT)).map_err(lost)?;
    match &mut *connection.lock() {
        Connection::Stopped => return Ok(()),
        state => *state = Connection::Open(socket.try_clone().map_err(lost)?),
    }
    // HTTP/1.0, as its answers are not cut into chunks. An own request instead
    // of the client's agent: that one cannot be stopped while it waits.
    let head = format!(
        "POST {PATH} HTTP/1.0\r\nHost: {web}\r\n{AUTH_HEADER}: {key}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body)).map_err(lost)?;
    let mut answer = BufReader::new(socket);
    let status = read_head(&mut answer).map_err(lost)?;
    if status != 200 {
        let mut text = String::new();
        let _ = answer.read_to_string(&mut text);
        let text = text.trim();
        return Err(if text.is_empty() { format!("Wave's backend answered with {status}") } else { text.into() });
    }
    read_events(answer, &mut handle).map_err(lost)?
}

/// The status of an HTTP answer; leaves the reader at the start of its body.
fn read_head(answer: &mut impl BufRead) -> io::Result<u16> {
    let mut line = String::new();
    answer.read_line(&mut line)?;
    let status = line.split(' ').nth(1).and_then(|status| status.parse().ok());
    while !line.trim_end().is_empty() {
        line.clear();
        answer.read_line(&mut line)?;
    }
    status.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "that is not HTTP"))
}

/// Reads server-sent events until the stream says that it is complete. The
/// inner error is the model's.
fn read_events(mut answer: impl BufRead, handle: &mut impl FnMut(Chunk)) -> io::Result<Result<(), String>> {
    let (mut line, mut data) = (Vec::new(), String::new());
    loop {
        line.clear();
        if answer.read_until(b'\n', &mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if let Some(more) = text.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(more.strip_prefix(' ').unwrap_or(more));
        }
        // An empty line ends an event; other lines are comments and fields
        // without a meaning here.
        if !text.is_empty() || data.is_empty() {
            continue;
        }
        if data == DONE {
            return Ok(Ok(()));
        }
        match serde_json::from_str(&data) {
            Ok(Chunk::Error { error_text }) => return Ok(Err(error_text)),
            Ok(chunk) => handle(chunk),
            Err(error) => tracing::warn!(%error, "unreadable event in the answer of the AI"),
        }
        data.clear();
    }
}
