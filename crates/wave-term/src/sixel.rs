//! Decodes sixel images: six pixels in a character, colours from registers.

use crate::image::Image;
use crate::screen::Rgb;

/// As many as xterm.js takes.
const PIXEL_LIMIT: usize = 1 << 24;
const REGISTERS: usize = 1024;

/// The VT340's, for images that do not define their own.
const FIRST_COLORS: [u32; 16] = [
    0x000000, 0x3333cc, 0xcc2121, 0x33cc33, 0xcc33cc, 0x33cccc, 0xcccc33, 0x878787, 0x424242, 0x545499, 0x994242,
    0x549954, 0x995499, 0x549999, 0x999954, 0xcccccc,
];

enum Step {
    /// The bits of six pixels, repeated.
    Pixels(u8, usize),
    Color(usize),
    Define(usize, Rgb),
    /// The size the image says it has.
    Raster(usize, usize),
    /// Back to the left, in the same band.
    Return,
    NextBand,
}

struct Steps<'a>(&'a [u8]);

impl Steps<'_> {
    fn numbers(&mut self) -> Vec<usize> {
        let end = self.0.iter().position(|b| !b.is_ascii_digit() && *b != b';').unwrap_or(self.0.len());
        let (numbers, rest) = self.0.split_at(end);
        self.0 = rest;
        let number =
            |part: &[u8]| part.iter().fold(0usize, |n, b| n.saturating_mul(10).saturating_add((b - b'0').into()));
        numbers.split(|b| *b == b';').map(number).collect()
    }
}

impl Iterator for Steps<'_> {
    type Item = Step;

    fn next(&mut self) -> Option<Step> {
        loop {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            return Some(match byte {
                b'?'..=b'~' => Step::Pixels(byte - b'?', 1),
                b'!' => {
                    let count = self.numbers()[0].max(1);
                    let [byte @ b'?'..=b'~', rest @ ..] = self.0 else { continue };
                    self.0 = rest;
                    Step::Pixels(byte - b'?', count)
                }
                b'#' => match self.numbers()[..] {
                    [register, 1, h, l, s] => Step::Define(register % REGISTERS, from_hls(h, l, s)),
                    [register, 2, r, g, b] => Step::Define(register % REGISTERS, from_percent(r, g, b)),
                    [register, ..] => Step::Color(register % REGISTERS),
                    [] => continue,
                },
                b'"' => match self.numbers()[..] {
                    [_, _, width, height, ..] => Step::Raster(width, height),
                    _ => continue,
                },
                b'$' => Step::Return,
                b'-' => Step::NextBand,
                _ => continue,
            });
        }
    }
}

/// `parameters` are what stands before the `q`. Where the image has no pixel,
/// it is transparent if it asks for that, and `background` if not.
pub(crate) fn decode(parameters: &[u8], data: &[u8], background: Rgb) -> Option<Image> {
    let (width, height) = extent(data)?;
    let is_transparent = parameters.split(|b| *b == b';').nth(1) == Some(b"1");
    let empty = if is_transparent { [0; 4] } else { opaque(background) };
    let mut pixels = vec![empty; width * height];
    let mut registers = [[0, 0, 0, 0xff]; REGISTERS];
    for (register, color) in registers.iter_mut().zip(FIRST_COLORS) {
        *register = opaque(Rgb::new((color >> 16) as u8, (color >> 8) as u8, color as u8));
    }
    let (mut color, mut x, mut y) = (registers[0], 0, 0);
    for step in Steps(data) {
        match step {
            Step::Pixels(bits, count) => {
                let end = (x + count).min(width);
                for line in (0..6).filter(|line| bits & 1 << line != 0 && y + line < height) {
                    let start = (y + line) * width;
                    if x < end {
                        pixels[start + x..start + end].fill(color);
                    }
                }
                x = end;
            }
            Step::Color(register) => color = registers[register],
            Step::Define(register, new) => {
                registers[register] = opaque(new);
                color = registers[register];
            }
            Step::Return => x = 0,
            Step::NextBand => (x, y) = (0, y + 6),
            Step::Raster(..) => {}
        }
    }
    Some(Image { width: width as u32, height: height as u32, pixels: pixels.into_flattened() })
}

/// How large the image is: what it says, or more if it draws more.
fn extent(data: &[u8]) -> Option<(usize, usize)> {
    let (mut width, mut height, mut x, mut y) = (0usize, 0usize, 0usize, 0usize);
    for step in Steps(data) {
        match step {
            Step::Raster(w, h) => (width, height) = (width.max(w), height.max(h)),
            Step::Pixels(bits, count) => {
                x = x.saturating_add(count);
                width = width.max(x);
                height = height.max(y + 8 - bits.leading_zeros() as usize);
            }
            Step::Return => x = 0,
            Step::NextBand => (x, y) = (0, y + 6),
            Step::Color(_) | Step::Define(..) => {}
        }
    }
    let pixels = width.checked_mul(height)?;
    (pixels > 0 && pixels <= PIXEL_LIMIT).then_some((width, height))
}

fn opaque(c: Rgb) -> [u8; 4] {
    [c.r, c.g, c.b, 0xff]
}

fn from_percent(r: usize, g: usize, b: usize) -> Rgb {
    let part = |percent: usize| ((percent.min(100) * 255 + 50) / 100) as u8;
    Rgb::new(part(r), part(g), part(b))
}

/// DEC's hue starts at blue, not at red.
fn from_hls(hue: usize, lightness: usize, saturation: usize) -> Rgb {
    let hue = ((hue + 240) % 360) as f32 / 60.0;
    let (l, s) = (lightness.min(100) as f32 / 100.0, saturation.min(100) as f32 / 100.0);
    let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let second = chroma * (1.0 - (hue % 2.0 - 1.0).abs());
    let (r, g, b) = match hue as u8 {
        0 => (chroma, second, 0.0),
        1 => (second, chroma, 0.0),
        2 => (0.0, chroma, second),
        3 => (0.0, second, chroma),
        4 => (second, 0.0, chroma),
        _ => (chroma, 0.0, second),
    };
    let part = |c: f32| ((c + l - chroma / 2.0) * 255.0).round() as u8;
    Rgb::new(part(r), part(g), part(b))
}

#[cfg(test)]
mod tests {
    use super::decode;
    use crate::screen::Rgb;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const NONE: [u8; 4] = [0; 4];

    fn pixels(data: &str) -> (u32, u32, Vec<[u8; 4]>) {
        let image = decode(b"0;1;0", data.as_bytes(), Rgb::default()).expect("an image");
        (image.width, image.height, image.pixels.as_chunks().0.to_vec())
    }

    #[test]
    fn bands_colours_and_repeats_are_drawn() {
        // Two red columns of one pixel, over them a green one in the second
        // column and row, then a band below with one red pixel.
        let (width, height, drawn) = pixels("#1;2;100;0;0#2;2;0;100;0#1!2@$#2?A-#1@");
        assert_eq!((width, height), (2, 7));
        assert_eq!(drawn[..4], [RED, RED, NONE, GREEN]);
        assert_eq!(drawn[4..12], [NONE; 8]);
        assert_eq!(drawn[12..], [RED, NONE]);
    }

    #[test]
    fn the_said_size_counts_and_may_be_exceeded() {
        assert_eq!(pixels("\"1;1;4;3#1;2;100;0;0@").2.len(), 12);
        let (width, height, _) = pixels("\"1;1;1;1~~~");
        assert_eq!((width, height), (3, 6));
    }

    #[test]
    fn an_empty_place_is_the_background_unless_the_image_is_transparent() {
        let image = decode(b"0;0;0", b"\"1;1;2;1@", Rgb::new(9, 8, 7)).unwrap();
        assert_eq!(image.pixels[4..], [9, 8, 7, 255]);
    }

    #[test]
    fn hues_are_decs() {
        assert_eq!(pixels("#1;1;120;50;100@").2, [RED]);
        assert_eq!(pixels("#1;1;240;50;100@").2, [GREEN]);
        assert_eq!(pixels("#1;1;0;50;100@").2, [[0, 0, 255, 255]]);
    }

    #[test]
    fn nonsense_is_no_image() {
        assert!(decode(b"", b"", Rgb::default()).is_none());
        assert!(decode(b"", b"!", Rgb::default()).is_none());
        assert!(decode(b"", b"\"1;1;99999999;99999999@", Rgb::default()).is_none());
        assert!(decode(b"", b"!99999999999999999999999~", Rgb::default()).is_none());
    }
}
