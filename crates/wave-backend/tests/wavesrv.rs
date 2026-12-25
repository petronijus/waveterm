//! Against the real `wavesrv`, in a store of its own. Needs its path in
//! `WAVESRV`; `just test-backend` finds it in a checkout of Wave.

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use wave_backend::{
    BlockTerminal, Client, Server, ServerEvent, ServerOptions, TerminalEvent, TerminalLook, open_terminal,
};
use wave_term::{KeyInput, Options, Size};

const PATIENCE: Duration = Duration::from_secs(20);
/// An older `wavesrv` hands out 7,000 lines a second, and a terminal that is
/// flooded holds up the others there: `a_flood_holds_nobody_up` needs one that
/// joins what programs write (Wave after 0.14.6-pj.35).
const PATIENCE_WITH_A_FLOOD: Duration = Duration::from_secs(90);

fn start(directory: &Path) -> Server {
    start_watched(directory, |_| {})
}

fn start_watched(directory: &Path, on_event: impl Fn(ServerEvent) + Send + Sync + 'static) -> Server {
    let program = std::env::var_os("WAVESRV").expect("WAVESRV is the path of wavesrv");
    let config = directory.join("config");
    if !config.exists() {
        std::fs::create_dir(&config).unwrap();
        // A shell without the settings of whoever runs the tests.
        let settings = json!({ "telemetry:enabled": false, "term:localshellpath": "/bin/sh" });
        std::fs::write(config.join("settings.json"), settings.to_string()).unwrap();
    }
    let options = ServerOptions { program: program.into(), data: directory.join("data"), config };
    Server::start_watched(&options, on_event).unwrap()
}

fn first_tab(client: &Client) -> String {
    client.current_tab().unwrap().oid
}

fn create_terminal(client: &Client, tab: &str) -> String {
    let meta = json!({ "view": "term", "controller": "shell" });
    client.create_block(tab, meta.as_object().unwrap()).unwrap()
}

fn look(size: Option<Size>) -> TerminalLook {
    TerminalLook { size, options: Options { scrollback: 10_000, ..Options::default() }, ..TerminalLook::default() }
}

struct Terminal {
    session: BlockTerminal,
    events: Receiver<TerminalEvent>,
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
        let session = open_terminal(client, tab, move || Ok(block), look(Some(size)), notify).unwrap();
        Self { session, events }
    }

    fn run(&self, command: &str) {
        self.session.send(command.into());
        self.session.send(self.session.key_bytes(&KeyInput { key: "enter".into(), ..Default::default() }));
    }

    fn wait_for_text(&self, wanted: &str) -> String {
        self.wait_long_for_text(wanted, PATIENCE)
    }

    fn wait_long_for_text(&self, wanted: &str, patience: Duration) -> String {
        let deadline = Instant::now() + patience;
        loop {
            let text = self.session.screen().text();
            if text.contains(wanted) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {wanted:?} on the screen:\n{text}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The program's exit code, if it ended.
    fn wait_for_status(&self, wanted: &str) -> i64 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).unwrap_or_else(|_| panic!("the program is never {wanted}"));
            if let TerminalEvent::Status(status) = event
                && status.shell_proc_status == wanted
            {
                return status.shell_proc_exit_code;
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
    assert_eq!(terminal.wait_for_status("done"), 3);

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

#[cfg(unix)]
#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_terminal_goes_on_with_the_next_wavesrv() {
    let directory = tempfile::tempdir().unwrap();
    let (sender, events) = channel();
    let server = start_watched(directory.path(), move |event| {
        let _ = sender.send(event);
    });
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let block = create_terminal(&client, &tab);
    let terminal = Terminal::open(&client, &tab, &block);
    terminal.session.resize(Size { columns: 72, rows: 20, cell_width: 8, cell_height: 16 });
    terminal.run("echo $((6 * 7)) before");
    terminal.wait_for_text("42 before");
    let first_address = server.connector().web().0;

    // The shell is a child of wavesrv. The file loses what was not written to
    // the disk yet, but the terminal does not.
    terminal.run("kill -KILL $PPID");
    let ended = events.recv_timeout(PATIENCE).unwrap();
    assert!(matches!(&ended, ServerEvent::Ended { reason, .. } if reason.contains("SIGKILL")), "{ended:?}");
    assert_eq!(events.recv_timeout(PATIENCE).unwrap(), ServerEvent::Restarted);
    assert_ne!(server.connector().web().0, first_address);
    assert!(client.wait_until_connected());
    assert_eq!(first_tab(&client), tab);

    terminal.run("echo $((6 * 8)) of $(stty size)");
    let text = terminal.wait_for_text("48 of 20 72");
    assert_eq!(text.matches("42 before").count(), 1, "{text}");
    client.start_terminal(&block, true);
    terminal.run("echo $((6 * 9)) of $(stty size)");
    let text = terminal.wait_for_text("54 of 20 72");
    assert_eq!(text.matches("48 of 20 72").count(), 1, "{text}");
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
    let session = open_terminal(&client, &tab, wait, look(None), notify).unwrap();
    let terminal = Terminal { session, events };
    terminal.run("echo early $(stty size)");
    terminal.session.resize(Size { columns: 61, rows: 13, cell_width: 8, cell_height: 16 });
    made.send(Ok(create_terminal(&client, &tab))).unwrap();
    terminal.wait_for_text("early 13 61");

    let session = open_terminal(&client, &tab, || Err("no such thing".into()), look(None), Arc::new(|_| {}));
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

/// Nothing typed appears twice: the system shows what comes before the shell
/// reads its input, and the shell shows it again.
#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn early_input_waits_for_the_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let terminal = Terminal::open(&client, &tab, &create_terminal(&client, &tab));
    terminal.run("echo typed $((1 + 1))");
    let text = terminal.wait_for_text("typed 2");
    assert_eq!(text.matches("echo typed").count(), 1, "{text}");

    // The old shell makes room, which nobody hears of as an end.
    while terminal.events.try_recv().is_ok() {}
    terminal.session.restart();
    terminal.run("echo again $((1 + 2))");
    let text = terminal.wait_for_text("again 3");
    assert_eq!(text.matches("echo again").count(), 1, "{text}");
    assert!(text.contains("typed 2"), "{text}");
    let mut events = terminal.events.try_iter();
    assert!(!events.any(|event| matches!(event, TerminalEvent::Status(status) if status.shell_proc_status == "done")));
}

/// With more history than the file keeps, a terminal comes back from its
/// snapshot, whole and without what the file repeats.
#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_long_past_comes_back_whole() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let block = create_terminal(&client, &tab);
    let terminal = Terminal::open(&client, &tab, &block);
    terminal.run("seq -f 'number %06g' 1 9000; echo the end$((1 + 1))");
    terminal.wait_for_text("the end2");
    let deadline = Instant::now() + PATIENCE;
    while client.read_file(&block, "cache:term:full", 0).unwrap().is_none() {
        assert!(Instant::now() < deadline, "no snapshot");
        std::thread::sleep(Duration::from_millis(100));
    }
    terminal.run("echo after the snapshot$((1 + 1))");
    terminal.wait_for_text("after the snapshot2");
    let again = Terminal::open(&client, &tab, &block);
    again.wait_for_text("after the snapshot2");
    let text = again.session.contents();
    assert_eq!(text, terminal.session.contents());
    assert_eq!(text.lines().filter(|line| line.starts_with("number")).count(), 9000);
}

/// A program that writes without end takes neither the time of the others nor
/// memory beyond the history it may have.
#[test]
#[ignore = "needs wavesrv: just test-backend"]
fn a_flood_holds_nobody_up() {
    let directory = tempfile::tempdir().unwrap();
    let server = start(directory.path());
    let client = server.connect("tab:test").unwrap();
    let tab = first_tab(&client);
    let flooded = Terminal::open(&client, &tab, &create_terminal(&client, &tab));
    let other = Terminal::open(&client, &tab, &create_terminal(&client, &tab));
    for terminal in [&flooded, &other] {
        terminal.run("echo ready$((1 + 1))");
        terminal.wait_for_text("ready2");
    }

    let begin = Instant::now();
    flooded.run("seq 1 200000; echo the end$((1 + 1))");
    let text = flooded.wait_long_for_text("the end2", PATIENCE_WITH_A_FLOOD);
    println!("seq 1 200000: {:?}", begin.elapsed());
    assert!(text.contains("\n199999\n200000\nthe end2"), "{text}");
    assert!(flooded.session.screen().total <= 10_000 + 12);

    flooded.run("while :; do echo a line of a program that never ends and does not wait; done");
    flooded.wait_for_text("never ends and does not wait\na line");
    let mut slowest = Duration::ZERO;
    for round in 0..50 {
        let begin = Instant::now();
        other.session.send(format!("echo {round}$((1 + 1))x\r").into_bytes());
        other.wait_for_text(&format!("\n{round}2x"));
        slowest = slowest.max(begin.elapsed());
    }
    println!("the slowest answer beside a flood: {slowest:?}");
    assert!(slowest < Duration::from_secs(1), "{slowest:?}");
    flooded.session.send(vec![3]);
    flooded.run("echo stopped$((1 + 1))");
    flooded.wait_for_text("stopped2");
}
