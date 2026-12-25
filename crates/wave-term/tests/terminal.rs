//! A terminal that is fed by hand, as one is whose program runs elsewhere.

use std::sync::{Arc, Mutex};

use wave_term::{
    CursorShape, Event, Feed, Link, Match, Options, Query, Rgb, SelectionKind, Session, ShellEvent, Size, Span, Theme,
};

/// Keeps what it is sent.
struct Program(Arc<Mutex<Vec<u8>>>);

impl Link for Program {
    fn write(&self, bytes: Vec<u8>) {
        self.0.lock().unwrap().extend(bytes);
    }
    fn resize(&self, _: Size) {}
}

struct Terminal {
    session: Session,
    feed: Feed,
    events: Arc<Mutex<Vec<Event>>>,
    replies: Arc<Mutex<Vec<u8>>>,
}

impl Terminal {
    fn new(columns: u16, rows: u16) -> Self {
        Self::with(columns, rows, Options::default())
    }

    fn with(columns: u16, rows: u16, options: Options) -> Self {
        let (events, replies) = (Arc::<Mutex<Vec<Event>>>::default(), Arc::<Mutex<Vec<u8>>>::default());
        let (on_event, on_reply) = (Arc::clone(&events), Arc::clone(&replies));
        let (session, feed) = Session::attach(
            size(columns, rows),
            Theme::default(),
            options,
            Box::new(Program(Arc::clone(&replies))),
            Box::new(move |bytes| on_reply.lock().unwrap().extend(bytes)),
            Arc::new(move |event| on_event.lock().unwrap().push(event)),
        )
        .expect("a terminal");
        Self { session, feed, events, replies }
    }

    fn output(&mut self, text: &str) -> &mut Self {
        self.feed.output(text.as_bytes());
        self
    }

    fn text(&self) -> String {
        self.session.screen().text()
    }

    /// What the program was told, control characters written out.
    fn replies(&self) -> String {
        let bytes = std::mem::take(&mut *self.replies.lock().unwrap());
        String::from_utf8(bytes).unwrap().escape_debug().to_string()
    }

    fn cursor(&self) -> (usize, usize) {
        self.session.screen().cursor.map(|cursor| (cursor.row, cursor.column)).expect("a cursor")
    }
}

fn size(columns: u16, rows: u16) -> Size {
    Size { columns, rows, cell_width: 10, cell_height: 20 }
}

/// A shell that starts in a terminal with old text must go on below it, in
/// whatever sizes the terminal was in the meantime. A window that is not laid
/// out yet has none, and used to be passed on as two columns and one row.
#[test]
fn the_cursor_keeps_its_place_when_the_grid_changes() {
    let prompt = "Someones-Computer:/ petronijus$ ";
    let sizes = [size(80, 24), size(0, 0), size(40, 1), size(10, 2), size(33, 2), size(146, 40)];
    for first in sizes {
        for second in sizes {
            for last in [size(73, 19), size(80, 24), size(200, 50)] {
                let mut terminal = Terminal::new(first.columns, first.rows);
                for line in 0..30 {
                    terminal.output(&format!("{prompt}echo {line} in a line that is broken here and there\r\n"));
                }
                terminal.output(prompt);
                terminal.session.resize(second);
                terminal.session.resize(last);
                terminal.output("\x1b[0m\x1b]16162;R\x07\r\nNEW$ ");
                let text = terminal.text();
                let end = format!("{}\nNEW$", prompt.trim_end());
                assert!(text.ends_with(&end), "{first:?}, {second:?}, {last:?}:\n{text}");
            }
        }
    }
}

#[test]
fn new_colours_are_everywhere_at_once() {
    let mut terminal = Terminal::new(20, 3);
    terminal.output("plain \x1b[31mred\x1b]11;?\x07");
    assert_eq!(terminal.replies(), r"\u{1b}]11;rgb:1111/1313/1818\u{7}");
    let (paper, ink, red) = (Rgb::new(250, 251, 252), Rgb::new(1, 1, 1), Rgb::new(200, 0, 0));
    let mut theme = Theme { background: paper, foreground: ink, ..Theme::default() };
    theme.ansi[1] = red;
    terminal.session.set_theme(theme);
    let screen = terminal.session.screen();
    assert_eq!(screen.background, paper);
    let colors: Vec<_> = screen.rows[0].runs.iter().map(|run| (run.style.fg, run.style.bg)).collect();
    assert_eq!(colors, [(ink, None), (red, None)]);
    terminal.output("\x1b]11;?\x07");
    assert_eq!(terminal.replies(), r"\u{1b}]11;rgb:fafa/fbfb/fcfc\u{7}");
}

#[test]
fn programs_learn_of_dark_and_light() {
    let dark = Theme::default();
    let darker = Theme { background: Rgb::new(0, 0, 0), ..dark };
    let light = Theme { background: Rgb::new(255, 255, 255), foreground: Rgb::new(0, 0, 0), ..dark };
    let mut terminal = Terminal::new(20, 3);
    terminal.output("\x1b[?996n");
    assert_eq!(terminal.replies(), r"\u{1b}[?997;1n");
    terminal.session.set_theme(light);
    assert_eq!(terminal.replies(), "", "nobody asked to be told");
    terminal.output("\x1b[?996n");
    assert_eq!(terminal.replies(), r"\u{1b}[?997;2n");
    terminal.output("\x1b[?2031h");
    terminal.session.set_theme(dark);
    assert_eq!(terminal.replies(), r"\u{1b}[?997;1n");
    terminal.session.set_theme(darker);
    assert_eq!(terminal.replies(), "", "still dark");
}

#[test]
fn the_cursor_is_as_set_until_a_program_wants_another() {
    let options = Options { cursor: CursorShape::Bar, cursor_blinks: true, ..Options::default() };
    let mut terminal = Terminal::with(20, 3, options);
    let shape = |terminal: &Terminal| {
        let cursor = terminal.session.screen().cursor.unwrap();
        (cursor.shape, cursor.blinks)
    };
    assert_eq!(shape(&terminal), (CursorShape::Bar, true));
    terminal.output("\x1b[4 q");
    assert_eq!(shape(&terminal), (CursorShape::Underline, false));
    terminal.output("\x1b[0 q");
    assert_eq!(shape(&terminal), (CursorShape::Bar, true));
    terminal.session.set_options(Options::default());
    assert_eq!(shape(&terminal), (CursorShape::Block, false));
}

#[test]
fn sixels_are_offered_and_shown() {
    let mut terminal = Terminal::new(20, 6);
    terminal.output("\x1b[c\x1b[?2;1;0S");
    assert_eq!(terminal.replies(), r"\u{1b}[?62;4;22c\u{1b}[?2;0;200;120S");
    // 25 by 30 pixels in cells of 10 by 20.
    terminal.output("ab\x1bP0;1;0q\"1;1;25;30#1;2;100;0;0!25~\x1b\\");
    let screen = terminal.session.screen();
    let [image] = &screen.images[..] else { panic!("{:?}", screen.images) };
    assert_eq!((image.x, image.y, image.width, image.height), (20, 0, 25, 30));
    assert_eq!((image.picture.width, image.picture.height), (25, 30));
    assert_eq!(image.picture.pixels[..4], [0, 0, 255, 255]);
    assert_eq!(terminal.cursor(), (1, 2));
    // It moves with the text, out of the view at last.
    terminal.output("\r\n1\r\n2\r\n3\r\n4\r\n5");
    assert_eq!(terminal.session.screen().images[0].y, -20);
    terminal.output("\r\n6\r\n7");
    assert_eq!(terminal.session.screen().images.len(), 0);
}

#[test]
fn sixels_stay_at_the_top_if_a_program_wants_it() {
    let mut terminal = Terminal::new(20, 3);
    let sixels = "\x1bP0;1;0q\"1;1;10;90#1;2;100;0;0!10~\x1b\\";
    terminal.output(&format!("a\r\nbc\x1b[?80h{sixels}"));
    let screen = terminal.session.screen();
    assert_eq!((screen.images[0].x, screen.images[0].y), (0, 0));
    assert_eq!((terminal.cursor(), screen.scrolled_back(), screen.total), ((1, 2), 0, 3));
    terminal.output(&format!("\x1b[?80l{sixels}"));
    assert!(terminal.session.screen().total > 3, "an image that moves with the text makes room");
}

#[test]
fn inline_images_and_kittys_are_shown() {
    // One red pixel.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
    let mut terminal = Terminal::new(20, 6);
    terminal.output(&format!("\x1b]1337;File=inline=1;width=3;height=1;preserveAspectRatio=0:{png}\x07"));
    let screen = terminal.session.screen();
    assert_eq!((screen.images[0].width, screen.images[0].height), (30, 20));
    terminal.output(&format!("\x1b[4;1H\x1b_Ga=T,f=100,c=2,r=2;{png}\x1b\\"));
    let screen = terminal.session.screen();
    assert_eq!(screen.images.len(), 2);
    assert_eq!((screen.images[1].y, screen.images[1].width, screen.images[1].height), (60, 20, 40));
    assert_eq!(screen.images[1].picture.pixels.len(), 4);
}

#[test]
fn text_is_found_with_its_columns() {
    let mut terminal = Terminal::new(10, 3);
    terminal.output("abc wave\r\n世世 Wave\r\n1234567wave\r\nend");
    let find = |text: &str| terminal.session.find(&Query { text: text.into(), ..Query::default() });
    let at = |start, end| Match { start, end };
    assert_eq!(find("wave"), [at((0, 4), (0, 8)), at((1, 5), (1, 9)), at((2, 7), (3, 1))]);
    assert_eq!(find("世"), [at((1, 0), (1, 2)), at((1, 2), (1, 4))]);
    assert_eq!(at((2, 7), (3, 1)).on_row(2, 10), Some(7..10));
    assert_eq!(at((2, 7), (3, 1)).on_row(3, 10), Some(0..1));
    assert_eq!(at((2, 7), (3, 1)).on_row(4, 10), None);
}

#[test]
fn lines_are_counted_from_the_last() {
    let mut terminal = Terminal::new(10, 4);
    terminal.output("one\r\ntwo\r\n0123456789abc\r\nfour\r\nfive");
    let lines = terminal.session.lines(0, None);
    assert_eq!((lines.total, lines.start), (6, 0));
    assert_eq!(lines.lines, ["one", "two", "0123456789abc", "four", "five"]);
    assert_eq!(terminal.session.lines(1, Some(4)).lines, ["0123456789abc", "four"]);
    assert_eq!(terminal.session.contents(), "one\ntwo\n0123456789abc\nfour\nfive");
}

#[test]
fn the_last_command_is_between_two_prompts() {
    let mut terminal = Terminal::new(20, 5);
    terminal.output("old\r\n\x1b]16162;A\x07$ first\r\n1\r\n");
    terminal.output("\x1b]16162;A\x07$ second\r\n2\r\n3\r\n\r\n\x1b]16162;A\x07$ ");
    assert_eq!(terminal.session.last_command().lines, ["$ second", "2", "3", ""]);
}

#[test]
fn links_are_found_under_the_pointer() {
    let mut terminal = Terminal::new(20, 3);
    terminal.output("世 https://a.io/long/way x\r\n");
    terminal.output("\x1b]8;;https://b.io\x07here\x1b]8;;\x07 \x1b]8;;file:///etc\x07no\x1b]8;;\x07");
    let link = terminal.session.link_at(0, 5).expect("a link");
    assert_eq!((link.address.as_str(), link.is_hidden), ("https://a.io/long/way", false));
    assert_eq!(link.spans, [Span { row: 0, start: 3, end: 20 }, Span { row: 1, start: 0, end: 4 }]);
    assert_eq!(terminal.session.link_at(1, 2), Some(link));
    assert_eq!(terminal.session.link_at(0, 0), None);
    let hidden = terminal.session.link_at(2, 3).expect("a link");
    assert_eq!((hidden.address.as_str(), hidden.is_hidden), ("https://b.io", true));
    assert_eq!(hidden.spans, [Span { row: 2, start: 0, end: 4 }]);
    assert_eq!(terminal.session.link_at(2, 5), None);
    assert!(terminal.session.screen().rows[2].runs[0].style.is_link);
}

#[test]
fn the_line_that_is_typed_is_read_over_its_rows() {
    let mut terminal = Terminal::new(10, 4);
    terminal.output("old\r\n$ echo some words gco");
    assert_eq!(terminal.session.text_before_cursor(), "$ echo some words gco");
    terminal.output(" ");
    assert_eq!(terminal.session.text_before_cursor(), "$ echo some words gco ");
    terminal.output("\r");
    assert_eq!(terminal.session.text_before_cursor(), "$ echo some words gc");
}

#[test]
fn clearing_leaves_the_line_with_the_cursor() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("1\r\n2\r\n3\r\n4\r\n5\r\n$ typed\x1b[2D");
    terminal.session.clear();
    let screen = terminal.session.screen();
    assert_eq!((screen.text().as_str(), screen.total), ("$ typed", 4));
    assert_eq!(terminal.cursor(), (0, 5));
}

#[test]
fn a_snapshot_draws_the_same_again() {
    let mut terminal = Terminal::new(20, 4);
    for line in 0..10 {
        terminal.output(&format!("\x1b[3{}mline {line} which is longer than the row\x1b[0m\r\n", line % 8));
    }
    terminal.output("\x1b[?2004h\x1b[?1000h\x1b[1m$ typed\x1b[2D");
    let snapshot = terminal.feed.snapshot().expect("a snapshot");
    assert_eq!((snapshot.size, &snapshot.modes[..]), (size(20, 4), &[1000, 2004][..]));

    let mut other = Terminal::new(31, 7);
    other.feed.restore(&snapshot);
    assert_eq!(other.session.contents(), terminal.session.contents());
    assert!(other.session.takes_bracketed_paste());
    other.session.resize(size(20, 4));
    assert_eq!(other.text(), terminal.text());
    assert_eq!(other.cursor(), terminal.cursor());
    other.output("X");
    terminal.output("X");
    assert_eq!(other.session.screen().rows, terminal.session.screen().rows);
}

/// The history is behind the alternate screen then, but not lost.
#[test]
fn a_snapshot_has_both_screens() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("1\r\n2\r\n3\r\n4\r\n5\r\n$ edit\r\n\x1b[?1049h\x1b[Heditor");
    for columns in [20, 13] {
        terminal.session.resize(size(columns, 3));
        let snapshot = terminal.feed.snapshot().expect("a snapshot");
        let mut other = Terminal::new(30, 7);
        other.feed.restore(&snapshot);
        assert_eq!(other.text(), "editor");
        assert_eq!(other.feed.snapshot().unwrap().text.matches("edit").count(), 2);
        other.output("\x1b[?1049l$ next");
        assert_eq!(other.session.contents(), "1\n2\n3\n4\n5\n$ edit\n$ next");
    }
}

#[test]
fn what_the_shell_says_is_told_only_when_it_is_said() {
    let mut terminal = Terminal::new(20, 4);
    let said = "\x1b]7;file://h/tmp\x07\x1b]16162;C\x07\x1b]2;title\x07\x07";
    terminal.feed.replay(said.as_bytes());
    let told = |terminal: &Terminal| {
        let mut events = std::mem::take(&mut *terminal.events.lock().unwrap());
        events.retain(|event| *event != Event::Changed);
        events
    };
    assert_eq!(told(&terminal), [Event::Title("title".into())]);
    terminal.output(said);
    let shell = [Event::Directory("/tmp".into()), Event::Shell(ShellEvent::Command(None))];
    assert_eq!(told(&terminal)[..2], shell);
}

#[test]
fn a_new_shell_is_not_on_the_old_programs_screen() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("shell\x1b[?1049heditor");
    assert!(!terminal.text().contains("shell"));
    terminal.output("\x1b]16162;R\x07");
    assert_eq!(terminal.text(), "shell");
}

/// A program that redraws everything in one update, its history too, must not
/// leave the view somewhere in the old history.
#[test]
fn a_redraw_of_everything_ends_at_the_bottom() {
    let mut terminal = Terminal::new(20, 4);
    let lines: String = (0..30).map(|line| format!("line {line}\r\n")).collect();
    terminal.output(&lines);
    terminal.session.scroll(10);
    assert_eq!(terminal.session.screen().scrolled_back(), 10);
    terminal.output(&format!("\x1b[?2026h\x1b[2J\x1b[3J\x1b[H{lines}\x1b[?2026l"));
    assert_eq!(terminal.session.screen().scrolled_back(), 0);
}

#[test]
fn blocks_and_words_can_be_selected() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("abcd (some.word) x\r\nefgh");
    terminal.session.start_selection(SelectionKind::Rectangle, 0, 1);
    terminal.session.extend_selection(1, 2);
    assert_eq!(terminal.session.selected_text().as_deref(), Some("bc\nfg"));
    assert_eq!(terminal.session.screen().rows[1].selected, Some((1, 2)));
    terminal.session.start_selection(SelectionKind::Word, 0, 8);
    assert_eq!(terminal.session.selected_text().as_deref(), Some("some.word"));
    terminal.session.clear_selection();
    assert_eq!(terminal.session.selected_text(), None);
}

#[test]
fn clipboard_requests_have_limits() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("\x1b]52;p;d2F2ZQ==\x07\x1b]52;c;?\x07");
    terminal.output(&format!("\x1b]52;c;{}\x07", "QUFB".repeat(40_000)));
    let events = terminal.events.lock().unwrap();
    let copies: Vec<_> = events.iter().filter(|event| matches!(event, Event::Copy(_))).collect();
    assert_eq!(copies, [&Event::Copy("wave".into())]);
    assert_eq!(terminal.replies(), "");
}

/// What a view laid out for a row holds as long as the row is the same `Arc`.
#[test]
fn rows_that_move_or_are_erased_again_stay_the_same() {
    let mut terminal = Terminal::new(20, 4);
    terminal.output("one\r\n\x1b[1mtwo\x1b[0m\r\nthree\r\nfour");
    let before = terminal.session.screen();
    terminal.output("\r\nfive");
    let after = terminal.session.screen();
    assert_eq!(after.text(), "two\nthree\nfour\nfive");
    for line in 0..3 {
        assert!(Arc::ptr_eq(&before.rows[line + 1], &after.rows[line]), "row {line}");
    }
    terminal.output("\x1b[2;1H\x1b[J");
    let erased = terminal.session.screen();
    terminal.output("\x1b[J");
    let again = terminal.session.screen();
    for line in 0..4 {
        assert!(Arc::ptr_eq(&erased.rows[line], &again.rows[line]), "row {line}");
    }
}
