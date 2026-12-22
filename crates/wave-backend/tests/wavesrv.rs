//! Against the real `wavesrv`, in a store of its own. Needs its path in
//! `WAVESRV`; `just test-backend` finds it in a checkout of Wave.

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use wave_backend::{Client, Server, ServerOptions, open_terminal};
use wave_term::{Event, KeyInput, Session, Size, Theme};

const PATIENCE: Duration = Duration::from_secs(20);

fn start(directory: &Path) -> Server {
    let program = std::env::var_os("WAVESRV").expect("WAVESRV is the path of wavesrv");
    let config = directory.join("config");
    if !config.exists() {
        std::fs::create_dir(&config).unwrap();
        // A shell without the settings of whoever runs the tests.
        let settings = json!({ "telemetry:enabled": false, "term:localshellpath": "/bin/sh" });
        std::fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    }
    Server::start(&ServerOptions { program: program.into(), data: directory.join("data"), config }).unwrap()
}

fn first_tab(client: &Client) -> String {
    client.current_tab().unwrap().oid
}

fn create_terminal(client: &Client, tab: &str) -> String {
    let meta = json!({ "view": "term", "controller": "shell" });
    client.create_block(tab, meta.as_object().unwrap()).unwrap()
}

struct Terminal {
    session: Session,
    events: Receiver<Event>,
}

impl Terminal {
    fn open(client: &Client, tab: &str, block: &str) -> Self {
        let (sender, events) = channel();
        let sender = Mutex::new(sender);
        let notify = Arc::new(move |event| {
            let _ = sender.lock().unwrap().send(event);
        });
        let size = Size { columns: 60, rows: 12, cell_width: 8, cell_height: 16 };
        let block = block.to_string();
        let session = open_terminal(client, tab, move || Ok(block), Some(size), Theme::default(), notify).unwrap();
        Self { session, events }
    }

    fn run(&self, command: &str) {
        self.session.text(command);
        self.session.key(&KeyInput { key: "enter".into(), ..Default::default() });
    }

    fn wait_for_text(&self, wanted: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.session.screen().text();
            if text.contains(wanted) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {wanted:?} on the screen:\n{text}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_exit(&self) -> i32 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Event::Exited(code) = self.events.recv_timeout(left).expect("the program ends") {
                return code;
            }
        }
    }
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_block_is_a_terminal() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    assert!(!server.version().is_empty());
    let client = server.connect("tab:test-one").unwrap();
    let tab = first_tab(&client);
    let block = create_terminal(&client, &tab);
    let terminal = Terminal::open(&client, &tab, &block);

    terminal.run("echo $((40 + 2)) of $(stty size)");
    terminal.wait_for_text("42 of 12 60");
    terminal.session.resize(Size { columns: 72, rows: 20, cell_width: 8, cell_height: 16 });
    terminal.run("sleep 0.2; echo now $(stty size)");
    terminal.wait_for_text("now 20 72");

    // A second view, as after a restart of the interface: the past is there,
    // once, and the same shell goes on.
    let other = server.connect("tab:test-two").unwrap();
    let again = Terminal::open(&other, &tab, &block);
    let text = again.wait_for_text("now 20 72");
    assert_eq!(text.matches("42 of 12 60").count(), 1, "{text}");
    again.run("echo both");
    again.wait_for_text("\nboth");
    terminal.wait_for_text("\nboth");

    terminal.run("exit 3");
    assert_eq!(terminal.wait_for_exit(), 3);

    create_terminal(&client, &tab);
    client.delete_block(&block).unwrap();
    assert!(!client.rpc().get_tab(&tab).unwrap().unwrap().block_ids.contains(&block));
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_start_waits_for_the_one_before_it_to_end() {
    let directory = tempfile::tempdir().unwrap();
    let first = start(directory.path());
    let ending = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        drop(first);
    });
    start(directory.path()).connect("tab:test").unwrap().current_tab().unwrap();
    ending.join().unwrap();
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_window_is_in_the_store() {
    let directory = tempfile::tempdir().unwrap();
    let (tab, blocks) = {
        let server = start(directory.path());
        let client = server.connect("tab:test").unwrap();
        let tab = client.current_tab().unwrap();
        assert!(tab.block_ids.is_empty(), "the first tab of all is empty");
        let blocks = [create_terminal(&client, &tab.oid), create_terminal(&client, &tab.oid)];
        assert_eq!(client.block(&blocks[0]).unwrap().meta["view"], "term");

        let mut layout = client.layout(&tab).unwrap();
        layout.root_node = json!({ "id": "root", "flexDirection": "row", "size": 10 });
        layout.focused_node_id = "root".into();
        client.set_layout(&layout).unwrap();
        (tab, blocks)
    };
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let again = client.current_tab().unwrap();
    assert_eq!((&again.oid, &again.block_ids[..]), (&tab.oid, &blocks[..]));
    let layout = client.layout(&again).unwrap();
    assert_eq!((layout.focused_node_id.as_str(), &layout.root_node["id"]), ("root", &json!("root")));

    for block in &blocks {
        client.delete_block(block).unwrap();
    }
    assert!(client.current_tab().is_err(), "the last block takes the window with it");
    drop((client, server));
    let server = start(directory.path());
    let tab = server.connect("tab:test").unwrap().current_tab().unwrap();
    assert_eq!(tab.block_ids.len(), 1, "a window after the first comes with a terminal");
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn the_past_outlives_the_server() {
    let directory = tempfile::tempdir().unwrap();
    let (tab, block) = {
        let server = start(directory.path());
        let client = server.connect("tab:test").unwrap();
        let tab = first_tab(&client);
        let block = create_terminal(&client, &tab);
        let terminal = Terminal::open(&client, &tab, &block);
        terminal.run("echo $((6 * 7)) before");
        terminal.wait_for_text("42 before");
        (tab, block)
    };
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    assert!(client.rpc().get_tab(&tab).unwrap().unwrap().block_ids.contains(&block));
    let terminal = Terminal::open(&client, &tab, &block);
    terminal.wait_for_text("42 before");
    terminal.run("echo $((6 * 8)) after");
    terminal.wait_for_text("48 after");
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn typing_does_not_wait_for_the_block() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let (sender, events) = channel();
    let sender = Mutex::new(sender);
    let notify = Arc::new(move |event| {
        let _ = sender.lock().unwrap().send(event);
    });
    let (made, block) = channel();
    let wait = move || block.recv().unwrap();
    let session = open_terminal(&client, &tab, wait, None, Theme::default(), notify).unwrap();
    let terminal = Terminal { session, events };
    terminal.run("echo early $(stty size)");
    terminal.session.resize(Size { columns: 61, rows: 13, cell_width: 8, cell_height: 16 });
    made.send(Ok(create_terminal(&client, &tab))).unwrap();
    terminal.wait_for_text("early 13 61");

    let session =
        open_terminal(&client, &tab, || Err("no such thing".into()), None, Theme::default(), Arc::new(|_| {}));
    Terminal { session: session.unwrap(), events: channel().1 }.wait_for_text("no such thing");
}

#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn all_output_arrives_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let block = create_terminal(&client, &tab);
    let terminal = Terminal::open(&client, &tab, &block);
    terminal.run("echo ready$((1 + 1))");
    terminal.wait_for_text("ready2");
    terminal.run("seq 1 20000; echo the end$((1 + 1))");
    let text = terminal.wait_for_text("the end2");
    let numbers: Vec<u32> = text.lines().filter_map(|line| line.trim().parse().ok()).collect();
    assert!(numbers.len() >= 9 && numbers.windows(2).all(|pair| pair[1] == pair[0] + 1), "{text}");
    assert_eq!(numbers.last(), Some(&20_000));
}
