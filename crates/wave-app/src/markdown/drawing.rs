//! Diagrams and formulas, drawn as pictures.

use std::panic::catch_unwind;

use gpui_kit::*;
use mermaid_rs_renderer::{LayoutConfig, RenderOptions, Theme};
use ratex_layout::LayoutOptions;
use ratex_svg::SvgOptions;

use crate::picture::Picture;

/// Around a formula, so that nothing is cut off.
const PADDING: f64 = 1.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Drawing {
    Diagram {
        text: SharedString,
        is_dark: bool,
    },
    Formula {
        text: SharedString,
        /// On lines of its own.
        is_block: bool,
        /// In tenths of a pixel.
        size: u32,
        /// As `0xrrggbb`.
        color: u32,
    },
}

pub struct Drawn {
    pub picture: Picture,
    /// Of a formula, from its top.
    pub baseline: Option<Pixels>,
}

impl Drawing {
    /// On a thread that may wait.
    pub fn draw(&self, renderer: &SvgRenderer) -> Result<Drawn, String> {
        // Both renderers are young, and a text that breaks one must not take
        // the app with it.
        let drawn = catch_unwind(|| match self {
            Self::Diagram { text, is_dark } => diagram(text, *is_dark).map(|svg| (svg, None)),
            Self::Formula { text, is_block, size, color } => {
                let (svg, baseline) = formula(text, *is_block, f64::from(*size) / 10.0, *color)?;
                Ok((svg, Some(px(baseline as f32))))
            }
        });
        let (svg, baseline) = drawn.map_err(|_| "The text cannot be drawn".to_string())??;
        let picture = Picture::decode("image/svg+xml", svg.into_bytes(), renderer);
        Ok(Drawn { picture: picture.map_err(|error| format!("{error:#}"))?, baseline })
    }
}

fn diagram(text: &str, is_dark: bool) -> Result<String, String> {
    let theme = if is_dark { Theme::dark() } else { Theme::mermaid_default() };
    let theme = Theme { background: "none".into(), ..theme };
    let options = RenderOptions { theme, layout: LayoutConfig::default() };
    mermaid_rs_renderer::render_with_options(&with_line_breaks(text), options).map_err(|error| format!("{error:#}"))
}

/// Without `<br>`, which Mermaid knows and the renderer does not.
fn with_line_breaks(text: &str) -> String {
    let mut parts = text.split('<');
    let mut result = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let tag = part.split_once('>').filter(|(tag, _)| tag.trim_end_matches('/').trim().eq_ignore_ascii_case("br"));
        match tag {
            Some((_, rest)) => {
                result.push('\n');
                result.push_str(rest);
            }
            None => {
                result.push('<');
                result.push_str(part);
            }
        }
    }
    result.trim_end().replace("\r\n", "\n")
}

/// The drawing and where its baseline is.
fn formula(text: &str, is_block: bool, size: f64, color: u32) -> Result<(String, f64), String> {
    let text = if is_block { text.to_string() } else { format!("\\textstyle {text}") };
    let nodes = ratex_parser::parse(&text).map_err(|error| error.to_string())?;
    let mut options = LayoutOptions::default();
    let part = |shift: u32| (color >> shift & 0xff) as f32 / 255.0;
    (options.color.r, options.color.g, options.color.b) = (part(16), part(8), part(0));
    let list = ratex_layout::to_display_list(&ratex_layout::layout(&nodes, &options));
    let options = SvgOptions {
        font_size: size,
        padding: PADDING,
        stroke_width: size / 25.0,
        embed_glyphs: true,
        ..Default::default()
    };
    Ok((ratex_svg::render_to_svg(&list, &options), list.height * size + PADDING))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{SvgRenderer, px};

    use super::{Drawing, with_line_breaks};

    #[test]
    fn breaks_become_lines() {
        assert_eq!(with_line_breaks("a<br/>b<BR >c<b>d --> e < f\n\n"), "a\nb\nc<b>d --> e < f");
    }

    #[test]
    fn diagrams_and_formulas_are_drawn() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let text = "graph TD\n  A[Start] --> B{Is it?}\n  B -->|yes| C[End]".into();
        let drawn = Drawing::Diagram { text, is_dark: true }.draw(&renderer).unwrap();
        assert!(drawn.picture.size.width > px(40.0) && drawn.baseline.is_none());

        let formula =
            |text: &str| Drawing::Formula { text: text.to_string().into(), is_block: true, size: 140, color: 0xffffff };
        let drawn = formula(r"\frac{a}{b} + \sqrt{x^2}").draw(&renderer).unwrap();
        assert!(drawn.baseline.unwrap() > px(10.0) && drawn.baseline.unwrap() < drawn.picture.size.height);
        assert!(formula(r"\frac{a}{").draw(&renderer).is_err());
    }
}
