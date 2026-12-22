//! Against the real `wavesrv`, in a store of its own. Needs its path in
//! `WAVESRV`; `just test-backend` finds it in a checkout of Wave.

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use wave_backend::rpc::{BlockDef, CommandCreateBlockData, CommandDeleteBlockData};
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
    let workspaces = client.rpc().workspace_list().unwrap();
    workspaces[0].workspace_data.as_ref().unwrap().active_tab_id.clone()
}

fn create_terminal(client: &Client, tab: &str) -> String {
    let meta = json!({ "view": "term", "controller": "shell" }).as_object().unwrap().clone();
    let block = CommandCreateBlockData {
        tab_id: tab.into(),
        block_def: Some(BlockDef { meta, ..Default::default() }),
        ..Default::default()
    };
    client.rpc().create_block(&block).unwrap().oid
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
        Self { session: open_terminal(client, tab, block, size, Theme::default(), notify).unwrap(), events }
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

    // A second one, because wavesrv 0.14.6 fails to delete the last of a tab.
    create_terminal(&client, &tab);
    client.rpc().delete_block(&CommandDeleteBlockData { block_id: block.clone() }).unwrap();
    assert!(!client.rpc().get_tab(&tab).unwrap().unwrap().block_ids.contains(&block));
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
