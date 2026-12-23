//! Puts a terminal's output together exactly as it is in the block's file.
//!
//! What a program writes comes as events, and events can go missing: a
//! connection that breaks loses those on their way, and `wavesrv` drops the
//! oldest for a client that does not take them. One lost piece garbles a
//! full-screen program until it draws everything again. So every event says
//! where in the file it belongs: a gap is read from the file, and what the
//! terminal has already is left out. How the output is cut into events means
//! nothing.

/// The file, and the terminal that shows it.
pub(super) trait Terminal {
    /// What the file has from `offset` on, or the newest of it that is left,
    /// and the file's whole size. None if it cannot be read.
    fn read(&mut self, offset: i64) -> Option<(Vec<u8>, i64)>;
    fn write(&mut self, bytes: &[u8]);
    /// The file was emptied.
    fn clear(&mut self);
}

pub(super) struct Sequencer {
    /// Up to where in the file the terminal is.
    next: i64,
}

impl Sequencer {
    pub(super) fn new(next: i64) -> Self {
        Self { next }
    }

    pub(super) fn position(&self) -> i64 {
        self.next
    }

    pub(super) fn append(&mut self, offset: i64, bytes: &[u8], terminal: &mut impl Terminal) {
        if offset > self.next {
            self.check(terminal);
            // Output is in the file before its event is sent, so what is still
            // missing will not come. If the file cannot be read, it is better
            // to show what there is than nothing any more.
            self.next = self.next.max(offset);
        }
        let known = usize::try_from(self.next - offset).unwrap_or(usize::MAX);
        if let Some(new) = bytes.get(known..).filter(|new| !new.is_empty()) {
            self.next = offset + bytes.len() as i64;
            terminal.write(new);
        }
    }

    pub(super) fn truncate(&mut self, terminal: &mut impl Terminal) {
        self.next = 0;
        terminal.clear();
    }

    /// Another `wavesrv` runs, whose file may lack the end of what the one
    /// before it had: a crash loses the last seconds. The terminal keeps that,
    /// and goes on where the file does.
    pub(super) fn go_on_from_file(&mut self, terminal: &mut impl Terminal) {
        let Some((_, size)) = terminal.read(self.next) else { return };
        if size < self.next {
            self.next = size;
        } else {
            self.check(terminal);
        }
    }

    /// Reads what may be missing without a later event that tells of it.
    pub(super) fn check(&mut self, terminal: &mut impl Terminal) {
        let Some((mut bytes, mut size)) = terminal.read(self.next) else { return };
        if size < self.next {
            // Emptied while no events came.
            self.truncate(terminal);
            let Some(content) = terminal.read(0) else { return };
            (bytes, size) = content;
        }
        // The start of what is missing may have left the file, which keeps
        // only the newest.
        let start = size - bytes.len() as i64;
        if !bytes.is_empty() {
            self.next = self.next.max(start);
            self.append(start, &bytes, terminal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `wavesrv`'s file, and what the terminal shows of it.
    struct Fake {
        file: String,
        /// How many bytes the file keeps.
        ring: usize,
        is_readable: bool,
        reads: usize,
        screen: String,
    }

    impl Terminal for Fake {
        fn read(&mut self, offset: i64) -> Option<(Vec<u8>, i64)> {
            self.reads += 1;
            let size = self.file.len();
            let start = (offset as usize).max(size.saturating_sub(self.ring)).min(size);
            self.is_readable.then(|| (self.file.as_bytes()[start..].to_vec(), size as i64))
        }

        fn write(&mut self, bytes: &[u8]) {
            self.screen.push_str(std::str::from_utf8(bytes).unwrap());
        }

        fn clear(&mut self) {
            self.screen.clear();
        }
    }

    type Piece = (i64, String);

    struct Test {
        fake: Fake,
        sequencer: Sequencer,
    }

    impl Test {
        fn new() -> Self {
            Self::after("")
        }

        /// The terminal has `past` from the file already.
        fn after(past: &str) -> Self {
            let fake = Fake { file: past.into(), ring: usize::MAX, is_readable: true, reads: 0, screen: String::new() };
            Self { fake, sequencer: Sequencer::new(past.len() as i64) }
        }

        fn append(&mut self, text: &str) -> Piece {
            let offset = self.fake.file.len() as i64;
            self.fake.file.push_str(text);
            (offset, text.into())
        }

        fn deliver(&mut self, (offset, text): Piece) {
            self.sequencer.append(offset, text.as_bytes(), &mut self.fake);
        }

        fn output(&mut self, text: &str) {
            let piece = self.append(text);
            self.deliver(piece);
        }

        fn check(&mut self) {
            self.sequencer.check(&mut self.fake);
        }

        fn shows(&self, text: &str, reads: usize) {
            assert_eq!((self.fake.screen.as_str(), self.fake.reads), (text, reads));
        }
    }

    #[test]
    fn output_in_order_needs_no_file() {
        let mut test = Test::new();
        test.output("one ");
        test.output("two");
        test.shows("one two", 0);
        assert_eq!(test.sequencer.position(), 7);
    }

    #[test]
    fn output_that_came_while_the_past_was_read_follows_it() {
        let mut test = Test::after("loaded ");
        test.output("meanwhile");
        test.shows("meanwhile", 0);
    }

    #[test]
    fn output_that_the_past_had_already_is_left_out() {
        let mut test = Test::new();
        let pieces = [test.append("abc"), test.append("def")];
        test.sequencer = Sequencer::new(4);
        pieces.into_iter().for_each(|piece| test.deliver(piece));
        test.shows("ef", 0);
        assert_eq!(test.sequencer.position(), 6);
    }

    #[test]
    fn a_lost_piece_is_read_before_the_next_is_shown() {
        let mut test = Test::new();
        test.output("a");
        test.append("LOST");
        let pieces = [test.append("b"), test.append("c")];
        pieces.into_iter().for_each(|piece| test.deliver(piece));
        test.shows("aLOSTbc", 1);
        test.output("d");
        test.shows("aLOSTbcd", 1);
    }

    /// The server joins what waits, so an event may begin before the end of
    /// what was read from the file, and end after it.
    #[test]
    fn joined_output_may_overlap_what_was_read() {
        let mut test = Test::new();
        test.append("ab");
        test.check();
        test.append("cdef");
        test.deliver((1, "bcdef".into()));
        test.shows("abcdef", 1);
        test.deliver((0, "abc".into()));
        test.shows("abcdef", 1);
    }

    /// `wavesrv` crashed before it stored everything, and another one goes on.
    #[test]
    fn a_file_that_lost_its_end_does_not_take_it_from_the_screen() {
        let mut test = Test::new();
        test.output("stored, lost. ");
        test.fake.file.truncate("stored, ".len());
        test.sequencer.go_on_from_file(&mut test.fake);
        test.output("next");
        test.shows("stored, lost. next", 1);

        // One that ended in order has everything, also what came last.
        test.append(" unseen");
        test.sequencer.go_on_from_file(&mut test.fake);
        test.output(" more");
        assert_eq!(test.fake.screen, "stored, lost. next unseen more");
    }

    #[test]
    fn the_last_piece_is_found_when_nothing_follows_it() {
        let mut test = Test::new();
        test.output("a");
        test.append("final frame");
        test.check();
        test.shows("afinal frame", 1);
    }

    #[test]
    fn a_check_finds_nothing_when_nothing_is_missing() {
        let mut test = Test::new();
        test.check();
        test.output("a");
        test.check();
        test.shows("a", 2);
    }

    #[test]
    fn events_may_come_in_the_wrong_order() {
        let mut test = Test::new();
        let (a, b) = (test.append("a"), test.append("b"));
        test.deliver(b);
        test.deliver(a);
        test.shows("ab", 1);
    }

    #[test]
    fn it_goes_on_after_what_has_left_the_file() {
        let mut test = Test::new();
        test.fake.ring = 4;
        test.append("0123456789");
        test.output("X");
        test.shows("789X", 1);
        assert_eq!(test.sequencer.position(), 11);
        test.output("Y");
        test.shows("789XY", 1);
    }

    #[test]
    fn it_starts_again_with_an_emptied_file() {
        let mut test = Test::new();
        test.output("old");
        test.fake.file.clear();
        test.sequencer.truncate(&mut test.fake);
        test.output("new");
        test.shows("new", 0);
    }

    /// The file was emptied and written again before the event that says so
    /// was handled.
    #[test]
    fn a_read_may_be_ahead_of_the_events() {
        let mut test = Test::new();
        test.output("old content");
        let late = test.append("late");
        test.fake.file.clear();
        let new = test.append("new");
        test.check();
        test.shows("new", 2);
        test.deliver(late);
        test.sequencer.truncate(&mut test.fake);
        test.deliver(new);
        test.shows("new", 3);
    }

    #[test]
    fn an_emptied_file_is_noticed_without_an_event() {
        let mut test = Test::new();
        test.output("old content");
        test.fake.file.clear();
        test.append("new");
        test.check();
        test.shows("new", 2);
        test.output(" more");
        test.shows("new more", 2);
    }

    #[test]
    fn output_goes_on_when_the_file_cannot_be_read() {
        let mut test = Test::new();
        test.fake.is_readable = false;
        test.append("LOST");
        test.output("next");
        test.output(" one");
        test.shows("next one", 1);
    }

    #[test]
    fn what_the_file_never_has_is_read_for_once() {
        let mut test = Test::new();
        test.deliver((100, "x".into()));
        test.deliver((101, "y".into()));
        test.shows("xy", 1);
    }
}
