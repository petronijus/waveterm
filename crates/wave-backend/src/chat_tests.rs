//! The chat against streams that a real `wavesrv` sent for a made-up model
//! (`tools/dev/ui/ai.py`), recorded in `chat_streams`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::chat::{ChatEvent, ChatMessage, ChatPart, ChatRequest, ChatStream, Chunk, Message, Part, Reply};
use crate::client::Client;
use crate::generated::UIMessage;
use crate::place::{Addresses, Place};

const WAIT: Duration = Duration::from_secs(5);
const TEXT: &str = include_str!("chat_streams/text.sse");
const REASONING: &str = include_str!("chat_streams/reasoning.sse");
const APPROVAL: &str = include_str!("chat_streams/approval.sse");
const WRITE: &str = include_str!("chat_streams/write.sse");
const ERROR: &str = include_str!("chat_streams/error.txt");

/// A client whose HTTP server is the listener that comes with it.
fn client() -> (Client, TcpListener) {
    let websocket = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = websocket.local_addr().unwrap();
    thread::spawn(move || {
        let connections: Vec<_> =
            websocket.incoming().map(|stream| tungstenite::accept(stream.unwrap()).ok()).collect();
        drop(connections);
    });
    let web = TcpListener::bind("127.0.0.1:0").unwrap();
    let place = Arc::new(Place::default());
    place.set_up(Addresses { websocket: address, web: web.local_addr().unwrap() });
    (Client::connect(place, "key".into(), "tab:1".into()).unwrap(), web)
}

fn ask(client: &Client, text: &str) -> (ChatStream, Receiver<ChatEvent>) {
    let parts = vec![ChatPart::Text { text: text.into() }];
    let request = ChatRequest {
        msg: ChatMessage { message_id: "m".into(), parts },
        chat_id: "c".into(),
        widget_access: true,
        mode: "fake".into(),
        tab_id: "1".into(),
        ..ChatRequest::default()
    };
    let (sender, events) = channel();
    (client.chat(&request, move |event| drop(sender.send(event))), events)
}

fn request(socket: &mut TcpStream) -> (String, Value) {
    socket.set_read_timeout(Some(WAIT)).unwrap();
    let mut text = String::new();
    loop {
        let mut part = [0; 4096];
        let count = socket.read(&mut part).unwrap();
        text.push_str(std::str::from_utf8(&part[..count]).unwrap());
        if let Some((head, body)) = text.split_once("\r\n\r\n")
            && let Ok(body) = serde_json::from_str(body)
        {
            return (head.to_string(), body);
        }
    }
}

/// What the interface has after an answer of the server.
fn receive(status: &str, body: &'static str) -> (Reply, Result<(), String>) {
    let (client, web) = client();
    let (_stream, events) = ask(&client, "hello");
    let (mut socket, _) = web.accept().unwrap();
    request(&mut socket);
    write!(socket, "HTTP/1.0 {status}\r\nContent-Type: text/event-stream\r\n\r\n").unwrap();
    // In pieces that end anywhere.
    for piece in body.as_bytes().chunks(97) {
        socket.write_all(piece).unwrap();
    }
    drop(socket);
    let mut reply = Reply::default();
    loop {
        match events.recv_timeout(WAIT).unwrap() {
            ChatEvent::Chunk(chunk) => _ = reply.apply(chunk),
            ChatEvent::End(result) => return (reply, result),
        }
    }
}

#[test]
fn a_message_is_posted_as_wave_posts_it() {
    let (client, web) = client();
    let (_stream, _events) = ask(&client, "hello");
    let (head, body) = request(&mut web.accept().unwrap().0);
    assert!(head.starts_with("POST /api/post-chat-message HTTP/1.0\r\n"), "{head}");
    assert!(head.contains("\r\nX-AuthKey: key\r\n"), "{head}");
    let message = json!({ "messageid": "m", "parts": [{ "type": "text", "text": "hello" }] });
    let expected = json!({ "msg": message, "chatid": "c", "widgetaccess": true, "aimode": "fake", "tabid": "1" });
    assert_eq!(body, expected);

    let file = |preview| ChatPart::File {
        name: "a.png".into(),
        mime: "image/png".into(),
        url: "data:image/png;base64,AA==".into(),
        size: 1,
        preview,
    };
    let expected = json!({
        "type": "file", "filename": "a.png", "mimetype": "image/png", "url": "data:image/png;base64,AA==", "size": 1,
    });
    assert_eq!(serde_json::to_value(file(None)).unwrap(), expected);
    assert_eq!(serde_json::to_value(file(Some("data:".into()))).unwrap()["previewurl"], "data:");
}

#[test]
fn text_grows_word_by_word() {
    let (reply, result) = receive("200 OK", TEXT);
    assert_eq!(result, Ok(()));
    assert_eq!(reply.message.id.len(), 36);
    assert!(!reply.message.from_user);
    let text = reply.message.text();
    assert!(text.starts_with("## Free disk space\n\nThe volume `/` is **81% full**."), "{text}");
    assert!(text.ends_with("```\n\n2. Then remove what [Homebrew](https://brew.sh) left behind.\n"), "{text}");
}

#[test]
fn reasoning_and_text_are_parts_of_their_own() {
    let (reply, result) = receive("200 OK", REASONING);
    assert_eq!(result, Ok(()));
    let thought = "The user wants a thought.\n\nSo I weigh the options one after another, slowly.";
    let parts = [Part::Hidden, Part::Reasoning(thought.into()), Part::Text("That was a thought.".into())];
    assert_eq!(reply.message.parts, parts);
}

#[test]
fn a_tool_keeps_its_place_while_it_changes() {
    let (reply, result) = receive("200 OK", WRITE);
    assert_eq!(result, Ok(()));
    let [Part::Hidden, Part::Text(before), Part::ToolUse(tool), Part::Hidden, Part::Text(after)] =
        reply.message.parts.as_slice()
    else {
        panic!("{:?}", reply.message.parts);
    };
    assert_eq!(before, "I will write it.");
    assert!(after.starts_with("The tools are done"), "{after}");
    assert_eq!((tool.name.as_str(), tool.status.as_str()), ("write_text_file", "completed"));
    assert_eq!((tool.approval.as_str(), tool.file.as_str()), ("user-approved", "/home/user/notes.txt"));
    assert!(tool.ran_at > 0 && tool.backup.ends_with(".bak"), "{tool:?}");
}

#[test]
fn a_stream_that_is_cut_off_says_so() {
    // The recording ends while two tools wait for the user.
    let (reply, result) = receive("200 OK", APPROVAL);
    assert!(result.unwrap_err().starts_with("The connection to Wave's backend is lost"));
    let waiting = |part: &&Part| matches!(part, Part::ToolUse(tool) if tool.approval == "needs-approval");
    assert_eq!(reply.message.parts.iter().filter(waiting).count(), 2);
}

#[test]
fn errors_come_with_the_words_of_the_server() {
    let (reply, result) = receive("500 Internal Server Error", ERROR);
    assert_eq!(result, Err(ERROR.trim().to_string()));
    assert_eq!(reply.message, Message::default());

    let stream =
        "data: {\"type\":\"start\",\"messageId\":\"a\"}\n\ndata: {\"type\":\"error\",\"errorText\":\"no\"}\n\n";
    let (reply, result) = receive("200 OK", stream);
    assert_eq!((reply.message.id.as_str(), result), ("a", Err("no".into())));
}

#[test]
fn a_text_without_its_start_is_kept() {
    let mut reply = Reply::default();
    let delta = |text: &str| Chunk::TextDelta { id: "t".into(), delta: text.into() };
    assert!(reply.apply(delta("a")));
    assert!(reply.apply(delta("b")));
    assert!(!reply.apply(Chunk::TextEnd { id: "t".into() }));
    assert_eq!(reply.message.parts, [Part::Text("ab".into())]);
}

#[test]
fn dropping_the_stream_hangs_up() {
    let (client, web) = client();
    let (stream, events) = ask(&client, "hello");
    let (mut socket, _) = web.accept().unwrap();
    request(&mut socket);
    write!(socket, "HTTP/1.0 200 OK\r\n\r\ndata: {{\"type\":\"start-step\"}}\n\n").unwrap();
    assert_eq!(events.recv_timeout(WAIT).unwrap(), ChatEvent::Chunk(Chunk::StartStep));
    drop(stream);
    assert_eq!(socket.read(&mut [0; 16]).unwrap(), 0);
    drop(socket);
    let after = events.recv_timeout(WAIT);
    assert_eq!(after, Err(RecvTimeoutError::Disconnected), "nothing comes after that, not even the end");
}

#[test]
fn stored_messages_have_the_same_parts() {
    let stored = json!({ "id": "u", "role": "user", "parts": [
        { "type": "text", "text": "look" },
        { "type": "data-userfile", "data": { "filename": "a.png", "size": 3, "mimetype": "image/png" } },
        { "type": "source-url", "url": "https://example.org" },
    ]});
    let message = Message::from(serde_json::from_value::<UIMessage>(stored).unwrap());
    assert!(message.from_user);
    let [Part::Text(text), Part::File(file), Part::Hidden] = message.parts.as_slice() else {
        panic!("{:?}", message.parts);
    };
    assert_eq!((text.as_str(), file.name.as_str(), file.size), ("look", "a.png", 3));
}
