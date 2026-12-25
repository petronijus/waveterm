//! Pictures, decoded away from the interface.

use std::sync::Arc;

use gpui_kit::*;

use crate::files::clean_mime_type;

/// Whether the app can draw this kind of picture itself.
pub fn is_known(mime_type: &str) -> bool {
    ImageFormat::from_mime_type(clean_mime_type(mime_type)).is_some()
}

/// A decoded picture, and the drawing it was made from if it can be made again
/// with more detail.
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub size: Size<Pixels>,
    pub drawing: Option<Arc<ParsedSvg>>,
    pub detail: f32,
}

impl Picture {
    /// On a thread that may wait.
    pub fn decode(mime_type: &str, bytes: Vec<u8>, renderer: &SvgRenderer) -> anyhow::Result<Self> {
        let format = ImageFormat::from_mime_type(clean_mime_type(mime_type))
            .ok_or_else(|| anyhow::anyhow!("{mime_type} is not a kind of picture that is known"))?;
        if format == ImageFormat::Svg {
            return Self::draw(Arc::new(renderer.parse_svg(&bytes)?), 1.0, renderer);
        }
        let image = Image::from_bytes(format, bytes).to_image_data(renderer.clone())?;
        let size = image.size(0).map(|side| px(i32::from(side) as f32));
        Ok(Self { image, size, drawing: None, detail: 1.0 })
    }

    pub fn draw(drawing: Arc<ParsedSvg>, detail: f32, renderer: &SvgRenderer) -> anyhow::Result<Self> {
        let image = renderer.render_parsed(&drawing, detail)?;
        // GPUI draws two pixels for one, for screens that have them.
        let size = image.size(0).map(|side| px(i32::from(side) as f32 / 2.0 / detail));
        Ok(Self { image, size, drawing: Some(drawing), detail })
    }
}
