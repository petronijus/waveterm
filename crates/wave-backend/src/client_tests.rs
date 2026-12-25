//! The client against a server of this file's own, which can be told to
//! misbehave. The real `wavesrv` is in `tests/wavesrv.rs`.

use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tungstenite::{Message, WebSocket};

use crate::client::{Client, Request, RpcError};
use crate::place::{Addresses, Place};

const WAIT: Duration = Duration::from_secs(5);

struct Server {
    place: Arc<Place>,
    connections: Receiver<Connection>,
}

struct Connection(WebSocket<TcpStream>);

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let place = Arc::new(Place::default());
        place.set_up(Addresses { websocket: address, web: address });
        let (sender, connections) = channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                stream.set_read_timeout(Some(WAIT)).unwrap();
                if sender.send(Connection(tungstenite::accept(stream).unwrap())).is_err() {
                    return;
                }
            }
        });
        Self { place, connections }
    }

    fn connect(&self) -> (Client, Connection) {
        let client = Client::connect(Arc::clone(&self.place), "key".into(), "tab:1".into()).unwrap();
        let mut connection = self.connections.recv_timeout(WAIT).unwrap();
        let announce = connection.receive();
        assert_eq!((&announce["command"], &announce["data"]), (&json!("routeannounce"), &json!("tab:1")));
        (client, connection)
    }
}

impl Connection {
    fn receive(&mut self) -> Value {
        let text = self.0.read().unwrap();
        let mut value: Value = serde_json::from_str(text.to_text().unwrap()).unwrap();
        if value["wscommand"] == "rpc" { value["message"].take() } else { value }
    }

    fn send(&mut self, value: &Value) {
        self.0.send(Message::text(value.to_string())).unwrap();
    }

    fn rpc(&mut self, message: &Value) {
        self.send(&json!({ "eventtype": "rpc", "data": message }));
    }

    fn event(&mut self, event: &str, scope: &str, data: &Value) {
        let event = json!({ "event": event, "scopes": [scope], "data": data });
        self.rpc(&json!({ "command": "eventrecv", "data": event }));
    }
}

#[test]
fn commands_get_their_own_answers() {
    let (client, mut server) = Server::start().connect();
    let calls: Vec<_> = ["one", "two"]
        .map(|key| {
            let client = client.clone();
            thread::spawn(move || client.rpc().get_tab(key).unwrap().unwrap().name)
        })
        .into();
    let requests = [server.receive(), server.receive()];
    for request in requests.iter().rev() {
        let name = format!("tab {}", request["data"].as_str().unwrap());
        server.rpc(&json!({ "resid": request["reqid"], "data": { "name": name } }));
    }
    let names: Vec<_> = calls.into_iter().map(|call| call.join().unwrap()).collect();
    assert_eq!(names, ["tab one", "tab two"]);
}

#[test]
fn a_command_fails_with_what_the_server_said_or_by_time() {
    let (client, mut server) = Server::start().connect();
    let call = {
        let client = client.clone();
        thread::spawn(move || client.rpc().get_tab("x"))
    };
    let request = server.receive();
    server.rpc(&json!({ "resid": request["reqid"], "error": "no such tab" }));
    assert_eq!(call.join().unwrap(), Err(RpcError::Remote("no such tab".into())));
    let unanswered = client.rpc().timeout(Duration::from_millis(1)).get_tab("x");
    assert_eq!(unanswered, Err(RpcError::Timeout("gettab".into())));
}

#[test]
fn a_stream_ends_with_its_last_answer_and_is_cancelled_when_dropped() {
    let (client, mut server) = Server::start().connect();
    let stream = client.rpc().stream_test().unwrap();
    let request = server.receive();
    for number in 1..=2 {
        server.rpc(&json!({ "resid": request["reqid"], "cont": true, "data": number }));
    }
    server.rpc(&json!({ "resid": request["reqid"] }));
    assert_eq!(stream.collect::<Result<Vec<_>, _>>().unwrap(), [1, 2]);

    let stream = client.rpc().stream_test().unwrap();
    let request = server.receive();
    drop(stream);
    let cancel = server.receive();
    assert_eq!((&cancel["reqid"], &cancel["cancel"]), (&request["reqid"], &json!(true)));
}

#[test]
fn events_reach_the_subscribers_of_their_scope() {
    let (client, mut server) = Server::start().connect();
    let (sender, seen) = channel();
    let one = client.subscribe("blockfile", Some("block:1"), {
        let sender = sender.clone();
        move |event| sender.send(format!("one {}", event.data)).unwrap()
    });
    assert_eq!(server.receive()["data"], json!({ "event": "blockfile", "scopes": ["block:1"] }));
    let all = client.subscribe("blockfile", None, move |event| sender.send(format!("all {}", event.data)).unwrap());
    assert_eq!(server.receive()["data"], json!({ "event": "blockfile", "allscopes": true }));

    server.event("blockfile", "block:2", &json!(2));
    assert_eq!(seen.recv_timeout(WAIT).unwrap(), "all 2");
    drop(all);
    assert_eq!(server.receive()["data"], json!({ "event": "blockfile", "scopes": ["block:1"] }));
    server.event("blockfile", "block:1", &json!(1));
    assert_eq!(seen.recv_timeout(WAIT).unwrap(), "one 1");
    drop(one);
    let last = server.receive();
    assert_eq!((&last["command"], &last["data"]), (&json!("eventunsub"), &json!("blockfile")));
}

#[test]
fn a_ping_is_answered_and_a_foreign_command_refused() {
    let (_client, mut server) = Server::start().connect();
    server.send(&json!({ "type": "ping", "stime": 1 }));
    assert_eq!(server.receive(), json!({ "type": "pong" }));
    server.rpc(&json!({ "command": "termgetscrollbacklines", "reqid": "7" }));
    let refusal = server.receive();
    assert_eq!(refusal["resid"], "7");
    assert!(refusal["error"].as_str().unwrap().contains("not supported"));
}

#[test]
fn a_lost_connection_comes_back_with_its_subscriptions() {
    let server = Server::start();
    let (client, mut first) = server.connect();
    let (sender, seen) = channel();
    let _events = client.subscribe("blockfile", Some("block:1"), {
        let sender = sender.clone();
        move |event| sender.send(event.data.to_string()).unwrap()
    });
    let _back = client.on_reconnect(move || sender.send("back".into()).unwrap());
    first.receive();
    let call = {
        let client = client.clone();
        thread::spawn(move || client.rpc().get_tab("x"))
    };
    first.receive();
    drop(first);
    assert_eq!(call.join().unwrap(), Err(RpcError::Disconnected));

    let mut second = server.connections.recv_timeout(WAIT).unwrap();
    assert_eq!(second.receive()["command"], "routeannounce");
    assert_eq!(second.receive()["data"], json!({ "event": "blockfile", "scopes": ["block:1"] }));
    assert_eq!(seen.recv_timeout(WAIT).unwrap(), "back");
    second.event("blockfile", "block:1", &json!("again"));
    assert_eq!(seen.recv_timeout(WAIT).unwrap(), r#""again""#);
}

#[test]
fn a_client_follows_wavesrv_to_its_new_address() {
    let (first, second) = (Server::start(), Server::start());
    let (client, connection) = first.connect();
    assert!(client.wait_until_connected());
    let starts = client.server_starts();
    first.place.set_down();
    drop(connection);
    let waiting = {
        let client = client.clone();
        thread::spawn(move || client.wait_until_connected())
    };
    assert!(first.connections.recv_timeout(Duration::from_millis(300)).is_err(), "nothing to connect to");
    first.place.set_up(second.place.addresses());
    let mut connection = second.connections.recv_timeout(WAIT).unwrap();
    assert_eq!(connection.receive()["command"], "routeannounce");
    assert!(waiting.join().unwrap());
    assert_eq!(client.server_starts(), starts + 1);
}

#[test]
fn nobody_waits_for_a_connection_when_the_app_leaves() {
    let server = Server::start();
    let (client, mut connection) = server.connect();
    server.place.set_down();
    // Ends when the client has seen that the connection is lost.
    let call = {
        let client = client.clone();
        thread::spawn(move || client.rpc().get_tab("x"))
    };
    connection.receive();
    drop(connection);
    assert_eq!(call.join().unwrap(), Err(RpcError::Disconnected));
    let waiting = {
        let client = client.clone();
        thread::spawn(move || client.wait_until_connected())
    };
    thread::sleep(Duration::from_millis(50));
    client.leave();
    assert!(!waiting.join().unwrap());
}

#[test]
fn dropping_the_client_closes_the_connection() {
    let (client, mut server) = Server::start().connect();
    drop(client);
    assert!(server.0.read().is_err());
}

#[test]
fn a_client_answers_at_more_than_one_address() {
    let server = Server::start();
    let (client, mut connection) = server.connect();
    let answer = |text: &'static str| move |request: Request| request.answer(Ok(json!([text, request.source])));
    let _own = client.serve("where", answer("tab"));
    let blocks = ["feblock:1", "feblock:2"].map(|route| {
        let serving = client.serve_at(route, "where", answer(route));
        let announced = connection.receive();
        assert_eq!((&announced["command"], &announced["source"]), (&json!("routeannounce"), &json!(route)));
        serving
    });
    let ask = |connection: &mut Connection, route: &str| {
        connection.rpc(&json!({ "command": "where", "reqid": "1", "route": route, "source": "proc:7" }));
        connection.receive()
    };
    assert_eq!(ask(&mut connection, "tab:1")["data"], json!(["tab", "proc:7"]));
    assert_eq!(ask(&mut connection, "feblock:2")["data"], json!(["feblock:2", "proc:7"]));

    let [first, second] = blocks;
    drop(first);
    let gone = connection.receive();
    assert_eq!((&gone["command"], &gone["source"]), (&json!("routeunannounce"), &json!("feblock:1")));
    assert_eq!(ask(&mut connection, "feblock:1")["data"], json!(["tab", "proc:7"]));

    drop(connection);
    let mut connection = server.connections.recv_timeout(WAIT).unwrap();
    let announced = [connection.receive(), connection.receive()].map(|message| message["source"].clone());
    assert_eq!(announced, [json!("tab:1"), json!("feblock:2")]);
    drop(second);
}
