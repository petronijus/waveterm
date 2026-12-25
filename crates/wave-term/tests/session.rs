//! Real programs on a real PTY.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wave_term::{Event, Session, Size, SpawnOptions};

const PATIENCE: Duration = Duration::from_secs(10);

struct Running {
    session: Session,
    events: Receiver<Event>,
    /// Events that came while something else was awaited.
    seen: RefCell<Vec<Event>>,
}

impl Running {
    #[cfg(unix)]
    fn shell(script: &str) -> Self {
        Self::start(&["/bin/sh", "-c", script])
    }

    #[cfg(windows)]
    fn shell(script: &str) -> Self {
        Self::start(&["cmd.exe", "/d", "/c", script])
    }

    fn start(command: &[&str]) -> Self {
        let (sender, events) = channel();
        let sender = Mutex::new(sender);
        let options = SpawnOptions {
            command: command.iter().map(|s| (*s).to_owned()).collect(),
            size: Size { columns: 40, rows: 10, cell_width: 8, cell_height: 16 },
            ..Default::default()
        };
        let notify = Arc::new(move |event| {
            let _ = sender.lock().unwrap().send(event);
        });
        Self { session: Session::spawn(options, notify).expect("the program starts"), events, seen: RefCell::default() }
    }

    #[cfg(unix)]
    fn key(&self, input: &wave_term::KeyInput) {
        let bytes = self.session.key_bytes(input);
        assert!(!bytes.is_empty(), "{input:?} means something");
        self.session.send(bytes);
    }

    fn wait_for_text(&self, wanted: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.session.screen().text();
            if text.contains(wanted) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {wanted:?} on the screen:\n{text}");
            self.seen.borrow_mut().extend(self.events.recv_timeout(Duration::from_millis(50)));
        }
    }

    fn wait_for_event(&self, wanted: impl Fn(&Event) -> bool) -> Event {
        if let Some(event) = self.seen.borrow().iter().find(|event| wanted(event)) {
            return event.clone();
        }
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left).expect("the event comes");
            if wanted(&event) {
                return event;
            }
            self.seen.borrow_mut().push(event);
        }
    }
}

#[test]
fn output_reaches_the_screen_and_the_exit_code_is_reported() {
    let running = Running::shell("echo hello wave&& exit 3");
    running.wait_for_text("hello wave");
    assert_eq!(running.wait_for_event(|e| matches!(e, Event::Exited(_))), Event::Exited(3));
}

#[test]
fn a_program_that_does_not_exist_is_an_error() {
    let options = SpawnOptions { command: vec!["/no/such/program".into()], ..Default::default() };
    assert!(Session::spawn(options, Arc::new(|_| {})).is_err());
}

#[test]
fn many_sessions_can_start_at_once() {
    let threads: Vec<_> = (0..8)
        .map(|n| {
            std::thread::spawn(move || {
                Running::shell(&format!("echo number {n}")).wait_for_text(&format!("number {n}"))
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("every session starts");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use wave_term::{KeyInput, Modifiers, Rgb, SelectionKind};

    #[test]
    fn typed_keys_reach_the_program() {
        let running = Running::shell("read line; echo \"got <$line>\"; sleep 5");
        for key in ["w", "a", "v", "e"] {
            let input = KeyInput { key: key.into(), text: Some(key.into()), ..Default::default() };
            running.key(&input);
        }
        running.key(&KeyInput { key: "enter".into(), ..Default::default() });
        running.wait_for_text("got <wave>");
    }

    #[test]
    fn control_c_interrupts() {
        let running = Running::shell("trap 'echo interrupted; exit 0' INT; echo ready; while :; do sleep 0.1; done");
        running.wait_for_text("ready");
        let modifiers = Modifiers { ctrl: true, ..Default::default() };
        running.key(&KeyInput { key: "c".into(), modifiers, ..Default::default() });
        running.wait_for_text("interrupted");
    }

    #[test]
    fn shifted_letters_are_typed_as_text() {
        let running = Running::shell("read line; echo \"got <$line>\"; sleep 5");
        let modifiers = Modifiers { shift: true, ..Default::default() };
        running.key(&KeyInput { key: "w".into(), text: Some("W".into()), modifiers, repeat: false });
        running.key(&KeyInput { key: "enter".into(), ..Default::default() });
        running.wait_for_text("got <W>");
    }

    #[test]
    fn alt_is_sent_as_an_escape_prefix() {
        let running = Running::shell(
            "stty raw -echo; echo ready; dd bs=1 count=2 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5",
        );
        running.wait_for_text("ready");
        let modifiers = Modifiers { alt: true, ..Default::default() };
        running.key(&KeyInput { key: "f".into(), text: Some("f".into()), modifiers, repeat: false });
        running.wait_for_text("1b 66");
    }

    #[test]
    fn the_program_sees_a_resize() {
        let running = Running::shell("trap 'stty size' WINCH; echo ready; while :; do sleep 0.1; done");
        running.wait_for_text("ready");
        running.session.resize(Size { columns: 61, rows: 17, cell_width: 8, cell_height: 16 });
        running.wait_for_text("17 61");
        assert_eq!(running.session.screen().columns, 61);
    }

    #[test]
    fn cells_become_runs_by_style_and_wide_characters_stand_alone() {
        let running = Running::shell("printf 'ab\\033[1;38;2;1;2;3mcd\\033[0m \\344\\270\\226e'; sleep 5");
        running.wait_for_text("世e");
        let screen = running.session.screen();
        let runs: Vec<_> = screen.rows[0].runs.iter().map(|r| (r.column, r.columns, r.text.as_str())).collect();
        assert_eq!(runs, [(0, 2, "ab"), (2, 2, "cd"), (5, 2, "世"), (7, 1, "e")]);
        let bold = &screen.rows[0].runs[1].style;
        assert!(bold.bold);
        assert_eq!(bold.fg, Rgb::new(1, 2, 3));
    }

    #[test]
    fn unchanged_rows_are_shared_between_screens() {
        let running = Running::shell("echo first; read _; echo second; sleep 5");
        running.wait_for_text("first");
        let before = running.session.screen();
        running.key(&KeyInput { key: "enter".into(), ..Default::default() });
        running.wait_for_text("second");
        let after = running.session.screen();
        assert!(Arc::ptr_eq(&before.rows[0], &after.rows[0]));
        assert!(!Arc::ptr_eq(&before.rows[2], &after.rows[2]));
    }

    #[test]
    fn a_held_screen_is_shown_once_its_program_goes_quiet() {
        let running = Running::shell("printf '\\033[?2026hheld'; sleep 5");
        running.wait_for_text("held");
    }

    #[test]
    fn a_word_can_be_selected_and_copied() {
        let running = Running::shell("echo one two three; sleep 5");
        running.wait_for_text("three");
        running.session.start_selection(SelectionKind::Word, 0, 5);
        assert_eq!(running.session.selected_text().as_deref(), Some("two"));
        running.session.start_selection(SelectionKind::Cell, 0, 0);
        assert_eq!(running.session.selected_text(), None);
        running.session.extend_selection(0, 6);
        assert_eq!(running.session.selected_text().as_deref(), Some("one two"));
    }

    #[test]
    fn title_and_clipboard_requests_are_events() {
        let running = Running::shell("printf '\\033]2;my title\\007\\033]52;c;d2F2ZQ==\\007'; sleep 5");
        running.wait_for_event(|e| *e == Event::Title("my title".into()));
        running.wait_for_event(|e| *e == Event::Copy("wave".into()));
    }

    #[test]
    fn history_scrolls_and_typing_returns_to_the_prompt() {
        let running = Running::shell("i=0; while [ $i -lt 50 ]; do echo line$i; i=$((i+1)); done; cat");
        running.wait_for_text("line49");
        running.session.scroll(20);
        let back = running.session.screen();
        assert_eq!(back.scrolled_back(), 20);
        assert!(!back.text().contains("line49"));
        running.key(&KeyInput { key: "x".into(), text: Some("x".into()), ..Default::default() });
        running.wait_for_text("line49");
        assert_eq!(running.session.screen().scrolled_back(), 0);
    }
}
