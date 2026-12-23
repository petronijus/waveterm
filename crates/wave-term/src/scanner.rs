//! Takes the sequences out of a program's output that Ghostty's terminal does
//! not know, so that they are handled at exactly the place where they stand:
//! Wave's shell integration, the working directory, and images that are not
//! kitty's.

/// What the output is made of, in its order.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Piece<'a> {
    /// For Ghostty.
    Bytes(&'a [u8]),
    /// An operating system command of [`WANTED`]: its number and the rest.
    Osc(u32, Vec<u8>),
    /// An image: the parameters before its `q`, and the data after it.
    Sixel(Vec<u8>, Vec<u8>),
    /// The parameters of XTSMGRAPHICS (`CSI ? … S`), a question about sixels.
    Graphics(Vec<u8>),
    /// Whether sixels stay at the top left from now on (DECSDM, mode 80). The
    /// sequence comes after it, as it may set other modes too.
    Fixed(bool),
    /// The program takes the alternate screen: the sequence that says so,
    /// which is Ghostty's to handle.
    Alternate(&'a [u8]),
}

/// The working directory, iTerm2's (images), and Wave's shell integration.
const WANTED: [u32; 3] = [7, 1337, 16162];
/// No longer sequence is kept; it would be a program gone wrong. An image of
/// 24 MiB fits.
const LIMIT: usize = 32 << 20;
/// More digits and semicolons than any sequence of interest begins with.
const PREFIX_LIMIT: usize = 32;

const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;
const ESC: u8 = 0x1b;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    /// After ESC.
    Escape,
    /// In the number of an operating system command.
    OscNumber,
    /// In the parameters of a device control string.
    DcsParameters,
    /// After `CSI ?`.
    CsiPrivate,
    /// After `CSI`.
    Csi,
    Osc(u32),
    Sixel,
}

pub(crate) struct Scanner {
    state: State,
    /// A sequence's start, until it is clear whose it is.
    held: Vec<u8>,
    /// The content of a sequence of ours.
    body: Vec<u8>,
    overflown: bool,
}

impl Scanner {
    pub(crate) fn new() -> Self {
        Self { state: State::Ground, held: Vec::new(), body: Vec::new(), overflown: false }
    }

    pub(crate) fn scan(&mut self, mut input: &[u8], mut take: impl FnMut(Piece<'_>)) {
        while !input.is_empty() {
            let used = match self.state {
                State::Ground => {
                    let plain = memchr::memchr(ESC, input).unwrap_or(input.len());
                    if plain > 0 {
                        take(Piece::Bytes(&input[..plain]));
                    }
                    if plain < input.len() {
                        self.hold(ESC, State::Escape);
                        plain + 1
                    } else {
                        plain
                    }
                }
                State::Osc(_) | State::Sixel => self.collect(input, &mut take),
                _ => self.classify(input[0], &mut take),
            };
            input = &input[used..];
        }
    }

    fn hold(&mut self, byte: u8, state: State) {
        self.held.push(byte);
        self.state = state;
    }

    /// One byte of a sequence's start. Returns how many were used: none when
    /// the byte does not belong to it.
    fn classify(&mut self, byte: u8, take: &mut impl FnMut(Piece<'_>)) -> usize {
        let is_parameter = byte.is_ascii_digit() || byte == b';';
        match (self.state, byte) {
            (State::Escape, b']') => self.hold(byte, State::OscNumber),
            (State::Escape, b'P') => self.hold(byte, State::DcsParameters),
            (State::Escape, b'[') => self.hold(byte, State::Csi),
            (State::Csi, b'?') => self.hold(byte, State::CsiPrivate),
            (State::OscNumber, b'0'..=b'9') if self.held.len() < PREFIX_LIMIT => self.held.push(byte),
            (State::OscNumber, b';' | BEL | ESC) if self.osc_number().is_some_and(|n| WANTED.contains(&n)) => {
                self.state = State::Osc(self.osc_number().unwrap_or_default());
                self.held.clear();
                return usize::from(byte == b';');
            }
            (State::DcsParameters | State::CsiPrivate, _) if is_parameter && self.held.len() < PREFIX_LIMIT => {
                self.held.push(byte);
            }
            (State::DcsParameters, b'q') => self.state = State::Sixel,
            (State::CsiPrivate, b'S') => {
                take(Piece::Graphics(self.held.split_off(3)));
                self.release();
            }
            (State::CsiPrivate, b'h' | b'l') => {
                if self.has_mode(&[b"80"]) {
                    take(Piece::Fixed(byte == b'h'));
                }
                let takes_alternate = byte == b'h' && self.has_mode(&[b"47", b"1047", b"1049"]);
                self.held.push(byte);
                take(if takes_alternate { Piece::Alternate(&self.held) } else { Piece::Bytes(&self.held) });
                self.release();
            }
            _ => {
                take(Piece::Bytes(&self.held));
                self.release();
                return 0;
            }
        }
        1
    }

    fn release(&mut self) {
        self.held.clear();
        self.state = State::Ground;
    }

    fn has_mode(&self, wanted: &[&[u8]]) -> bool {
        self.held[3..].split(|b| *b == b';').any(|mode| wanted.contains(&mode))
    }

    fn osc_number(&self) -> Option<u32> {
        std::str::from_utf8(self.held.get(2..)?).ok()?.parse().ok()
    }

    /// The content of a sequence of ours, up to its end.
    fn collect(&mut self, input: &[u8], take: &mut impl FnMut(Piece<'_>)) -> usize {
        let is_osc = matches!(self.state, State::Osc(_));
        let is_end = |byte: u8| byte == ESC || byte == CAN || byte == SUB || is_osc && byte == BEL;
        let end = input.iter().position(|byte| is_end(*byte));
        let content = &input[..end.unwrap_or(input.len())];
        if self.body.len() + content.len() > LIMIT {
            self.overflown = true;
            self.body = Vec::new();
        }
        if !self.overflown {
            self.body.extend_from_slice(content);
        }
        let Some(end) = end else { return input.len() };
        let (body, state) = (std::mem::take(&mut self.body), self.state);
        let parameters = self.held.get(2..).unwrap_or_default().to_vec();
        self.release();
        let is_whole = !std::mem::take(&mut self.overflown) && !matches!(input[end], CAN | SUB);
        match state {
            State::Osc(number) if is_whole => take(Piece::Osc(number, body)),
            State::Sixel if is_whole => take(Piece::Sixel(parameters, body)),
            _ => {}
        }
        // An ESC ends the sequence and starts the next, mostly `ESC \`.
        if input[end] == ESC { end } else { end + 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::{Piece, Scanner};

    /// Bytes for Ghostty in one text, the others marked, however it is cut.
    fn scanned(input: &[u8], cut: usize) -> String {
        let (mut scanner, mut out) = (Scanner::new(), String::new());
        for part in input.chunks(cut) {
            scanner.scan(part, |piece| match piece {
                Piece::Bytes(bytes) => out.push_str(&String::from_utf8_lossy(bytes)),
                Piece::Osc(number, data) => {
                    out.push_str(&format!("<osc {number} {}>", String::from_utf8_lossy(&data)));
                }
                Piece::Sixel(parameters, data) => {
                    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                    out.push_str(&format!("<sixel {} {}>", text(&parameters), text(&data)));
                }
                Piece::Fixed(is_fixed) => out.push_str(&format!("<fixed {is_fixed}>")),
                Piece::Alternate(bytes) => out.push_str(&format!("<alternate {}>", bytes.escape_ascii())),
                Piece::Graphics(parameters) => {
                    out.push_str(&format!("<graphics {}>", String::from_utf8_lossy(&parameters)));
                }
            });
        }
        out
    }

    #[test]
    fn own_sequences_are_taken_out_and_the_rest_passes() {
        for (input, expected) in [
            ("plain \x1b[1mbold\x1b[0m", "plain \x1b[1mbold\x1b[0m"),
            ("a\x1b]7;file://h/x\x07b", "a<osc 7 file://h/x>b"),
            ("a\x1b]16162;A\x1b\\b", "a<osc 16162 A>\x1b\\b"),
            ("\x1b]16162\x07b", "<osc 16162 >b"),
            ("\x1b]0;title\x07\x1b]71;x\x07", "\x1b]0;title\x07\x1b]71;x\x07"),
            ("\x1b]1337;File=inline=1:QUJD\x07", "<osc 1337 File=inline=1:QUJD>"),
            ("\x1bP0;1;0q#0~\x1b\\x", "<sixel 0;1;0 #0~>\x1b\\x"),
            ("\x1bP$qm\x1b\\\x1bP+q544e\x1b\\", "\x1bP$qm\x1b\\\x1bP+q544e\x1b\\"),
            ("\x1b[?2;1;0S\x1b[?25h\x1b[3S", "<graphics 2;1;0>\x1b[?25h\x1b[3S"),
            ("a\x1b[?25;1049hb\x1b[?1049l", "a<alternate \\x1b[?25;1049h>b\x1b[?1049l"),
            ("\x1b[?80h\x1b[?80;7l\x1b[?8h", "<fixed true>\x1b[?80h<fixed false>\x1b[?80;7l\x1b[?8h"),
            ("\x1b]7;cancelled\x18after", "after"),
            ("\x1b\x1b]7;x\x07", "\x1b<osc 7 x>"),
            ("\x1b[\x1b]7;x\x07", "\x1b[<osc 7 x>"),
        ] {
            for cut in [1, 2, 3, 5, 1000] {
                assert_eq!(scanned(input.as_bytes(), cut), expected, "{input:?} in pieces of {cut}");
            }
        }
    }

    #[test]
    fn bytes_that_are_no_text_pass_unchanged() {
        let input: Vec<u8> = (0..=255).filter(|byte| *byte != 0x1b).chain([0x1b, 0xff]).collect();
        let mut out = Vec::new();
        Scanner::new().scan(&input, |piece| match piece {
            Piece::Bytes(bytes) => out.extend_from_slice(bytes),
            other => panic!("{other:?}"),
        });
        assert_eq!(out, input);
    }
}
