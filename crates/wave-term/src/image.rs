//! Images that a program puts between its text: iTerm2's inline images, and
//! handing any image over to Ghostty. Ghostty places, scrolls and forgets
//! images of kitty's protocol only, so the others become such images.

use std::io::Cursor;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use image::imageops::{FilterType, resize};
use image::{ImageReader, Limits, RgbaImage};

use crate::Size;

/// Pixels as red, green, blue and alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// More would only fill the memory; Ghostty takes no more either.
const SIDE_LIMIT: u32 = 10_000;
const MEMORY_LIMIT: u64 = 400 << 20;

/// What stands after `File=` and before the colon.
#[derive(Debug, Default, PartialEq, Eq)]
struct Header {
    is_inline: bool,
    width: Length,
    height: Length,
    ignores_ratio: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Length {
    #[default]
    Auto,
    Cells(u32),
    Pixels(u32),
    Percent(u32),
}

impl Length {
    fn parse(text: &str) -> Self {
        let number = |digits: &str| digits.trim().parse().ok().filter(|n| *n > 0);
        let length = if let Some(digits) = text.strip_suffix("px") {
            number(digits).map(Self::Pixels)
        } else if let Some(digits) = text.strip_suffix('%') {
            number(digits).map(Self::Percent)
        } else {
            number(text).map(Self::Cells)
        };
        length.unwrap_or_default()
    }

    fn in_pixels(self, cell: u16, whole: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Cells(count) => Some(count as f32 * f32::from(cell)),
            Self::Pixels(count) => Some(count as f32),
            Self::Percent(percent) => Some(percent as f32 / 100.0 * whole),
        }
    }
}

impl Header {
    fn parse(text: &str) -> Self {
        let mut header = Self::default();
        for (key, value) in text.split(';').filter_map(|part| part.split_once('=')) {
            match key {
                "inline" => header.is_inline = value == "1",
                "width" => header.width = Length::parse(value),
                "height" => header.height = Length::parse(value),
                "preserveAspectRatio" => header.ignores_ratio = value == "0",
                _ => {}
            }
        }
        header
    }

    /// The pixels an image of `width` by `height` takes in a grid. One that
    /// asks for nothing keeps its size, or shrinks until all of it can be
    /// seen, with a row left for the prompt.
    fn size(&self, (width, height): (u32, u32), grid: Size) -> (u32, u32) {
        let (width, height) = (width as f32, height as f32);
        let whole_width = f32::from(grid.columns) * f32::from(grid.cell_width);
        let whole_height = f32::from(grid.rows) * f32::from(grid.cell_height);
        let wanted_width = self.width.in_pixels(grid.cell_width, whole_width);
        let wanted_height = self.height.in_pixels(grid.cell_height, whole_height);
        let scale = match (wanted_width, wanted_height) {
            (Some(w), Some(h)) if self.ignores_ratio => return whole((w, h)),
            (Some(w), Some(h)) => (w / width).min(h / height),
            (Some(w), None) => w / width,
            (None, Some(h)) => h / height,
            (None, None) => {
                let room = (whole_height - f32::from(grid.cell_height)).max(f32::from(grid.cell_height));
                (whole_width / width).min(room / height).min(1.0)
            }
        };
        whole((width * scale, height * scale))
    }
}

fn whole((width, height): (f32, f32)) -> (u32, u32) {
    let side = |length: f32| (length.round() as u32).clamp(1, SIDE_LIMIT);
    (side(width), side(height))
}

/// The image of an `OSC 1337`, if it is one that is to be shown.
pub(crate) fn decode_iterm(data: &[u8], grid: Size) -> Option<Image> {
    let data = data.strip_prefix(b"File=")?;
    let colon = data.iter().position(|b| *b == b':')?;
    let header = Header::parse(std::str::from_utf8(&data[..colon]).ok()?);
    if !header.is_inline {
        return None;
    }
    // Some programs break the lines of what they encode.
    let encoded: Vec<u8> = data[colon + 1..].iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
    let file = BASE64_STANDARD.decode(encoded).ok()?;
    let picture = match decode_file(&file) {
        Ok(picture) => picture,
        Err(error) => {
            tracing::debug!(%error, "an inline image could not be read");
            return None;
        }
    };
    let size = header.size(picture.dimensions(), grid);
    let picture =
        if size == picture.dimensions() { picture } else { resize(&picture, size.0, size.1, FilterType::Triangle) };
    Some(Image { width: picture.width(), height: picture.height(), pixels: picture.into_raw() })
}

fn decode_file(file: &[u8]) -> image::ImageResult<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(file)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(SIDE_LIMIT);
    limits.max_image_height = Some(SIDE_LIMIT);
    limits.max_alloc = Some(MEMORY_LIMIT);
    reader.limits(limits);
    Ok(reader.decode()?.into_rgba8())
}

impl Image {
    /// The sequence that puts it at the cursor, which then goes to its end or
    /// stays.
    pub(crate) fn to_kitty(&self, moves_cursor: bool) -> Vec<u8> {
        let stays = u8::from(!moves_cursor);
        let mut sequence = format!("\x1b_Ga=T,f=32,q=2,C={stays},s={},v={};", self.width, self.height);
        BASE64_STANDARD.encode_string(&self.pixels, &mut sequence);
        sequence.push_str("\x1b\\");
        sequence.into_bytes()
    }
}

/// The answer to XTSMGRAPHICS: how many colours, or how large a sixel image
/// may be. `parameters` are those between `CSI ?` and `S`.
pub(crate) fn describe_sixels(parameters: &[u8], grid: Size) -> Option<String> {
    const SUCCESS: u8 = 0;
    let text = std::str::from_utf8(parameters).ok()?;
    let mut parts = text.split(';').map(|part| part.parse::<u32>().ok());
    let (item, action) = (parts.next()??, parts.next()??);
    match (item, action) {
        // To read it, to set it back, to ask for the largest; nothing can be
        // set, so to set it answers with what is.
        (1, 1..=4) => Some(format!("\x1b[?1;{SUCCESS};1024S")),
        (2, 1..=4) => {
            let width = u32::from(grid.columns) * u32::from(grid.cell_width);
            let height = u32::from(grid.rows) * u32::from(grid.cell_height);
            Some(format!("\x1b[?2;{SUCCESS};{width};{height}S"))
        }
        (1 | 2, _) => Some(format!("\x1b[?{item};2S")),
        _ => Some(format!("\x1b[?{item};1S")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Size = Size { columns: 40, rows: 11, cell_width: 10, cell_height: 20 };

    #[test]
    fn an_image_gets_the_size_it_asks_for() {
        for (header, image, expected) in [
            ("inline=1", (100, 50), (100, 50)),
            // Too wide, then too high: ten of the eleven rows are for it.
            ("inline=1", (800, 100), (400, 50)),
            ("inline=1", (100, 400), (50, 200)),
            ("width=20", (100, 50), (200, 100)),
            ("height=2", (100, 50), (80, 40)),
            ("width=50%;height=auto", (100, 50), (200, 100)),
            ("width=30px;height=30px", (100, 50), (30, 15)),
            ("width=30px;height=30px;preserveAspectRatio=0", (100, 50), (30, 30)),
            ("width=nonsense", (100, 50), (100, 50)),
        ] {
            assert_eq!(Header::parse(header).size(image, GRID), expected, "{header} for {image:?}");
        }
    }

    #[test]
    fn an_inline_image_is_decoded_and_a_download_is_not() {
        let mut file = Vec::new();
        let picture = RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 255]));
        picture.write_to(&mut Cursor::new(&mut file), image::ImageFormat::Png).unwrap();
        let encoded = BASE64_STANDARD.encode(file);
        let (start, end) = encoded.split_at(8);
        let decoded = decode_iterm(format!("File=inline=1:{start}\r\n{end}").as_bytes(), GRID).unwrap();
        assert_eq!((decoded.width, decoded.height, &decoded.pixels[..4]), (2, 1, &[1, 2, 3, 255][..]));
        assert_eq!(decode_iterm(format!("File=inline=0:{encoded}").as_bytes(), GRID), None);
        assert_eq!(decode_iterm(b"File=inline=1:bm90IGFuIGltYWdl", GRID), None);
        assert_eq!(decode_iterm(b"SetMark", GRID), None);
    }

    #[test]
    fn questions_about_sixels_are_answered() {
        let ask = |text: &str| describe_sixels(text.as_bytes(), GRID).unwrap_or_default();
        assert_eq!(ask("1;1;0"), "\x1b[?1;0;1024S");
        assert_eq!(ask("2;1;0"), "\x1b[?2;0;400;220S");
        assert_eq!(ask("3;1;0"), "\x1b[?3;1S");
        assert_eq!(ask("1;9"), "\x1b[?1;2S");
        assert_eq!(ask(""), "");
    }
}
