//! The font of a terminal. Wave brings its own, with the symbols that prompts
//! and file managers draw, so this app does too.

use std::borrow::Cow;

use gpui_kit::*;

/// The name inside the files. Wave's setting calls it `Hack`.
const OWN: &str = "Hack Nerd Font Mono";

/// The families that can be used, asked for once: a system has hundreds.
struct Known(Vec<String>);

impl Global for Known {}

fn known(cx: &mut App) -> &[String] {
    if !cx.has_global::<Known>() {
        let own: [&'static [u8]; 4] = [
            include_bytes!("../../../fonts/hacknerdmono-regular.ttf"),
            include_bytes!("../../../fonts/hacknerdmono-bold.ttf"),
            include_bytes!("../../../fonts/hacknerdmono-italic.ttf"),
            include_bytes!("../../../fonts/hacknerdmono-bolditalic.ttf"),
        ];
        if let Err(error) = cx.text_system().add_fonts(own.map(Cow::Borrowed).to_vec()) {
            tracing::warn!(%error, "the terminal's font cannot be used");
        }
        let names = cx.text_system().all_font_names();
        cx.set_global(Known(names));
    }
    &cx.global::<Known>().0
}

/// The first of the wanted families that the system has. The others and the
/// app's own draw what it lacks.
pub fn font(wanted: &str, cx: &mut App) -> Font {
    let mut families = choose(wanted, known(cx));
    let family = families.remove(0);
    Font {
        family: family.into(),
        features: FontFeatures::disable_ligatures(),
        fallbacks: (!families.is_empty()).then(|| FontFallbacks::from_fonts(families)),
        ..Font::default()
    }
}

fn choose(wanted: &str, known: &[String]) -> Vec<String> {
    let mut families: Vec<String> = Vec::new();
    let wanted = wanted.split(',').map(|name| name.trim().trim_matches(['"', '\'']).trim());
    for name in wanted.chain([OWN]) {
        let name = match name.to_lowercase().as_str() {
            "hack" | "monospace" | "ui-monospace" => OWN,
            _ => name,
        };
        let found = known.iter().find(|known| known.eq_ignore_ascii_case(name)).map(String::as_str);
        let found = found.or_else(|| (name == OWN).then_some(OWN));
        families.extend(found.filter(|name| !families.iter().any(|known| known == name)).map(str::to_string));
    }
    families
}

#[cfg(test)]
mod tests {
    use super::{OWN, choose};

    #[test]
    fn the_first_font_that_is_there_wins() {
        let known: Vec<String> = ["Menlo", "JetBrains Mono", OWN].map(String::from).to_vec();
        let choose = |wanted| choose(wanted, &known);
        assert_eq!(choose(""), [OWN]);
        assert_eq!(choose("Hack, monospace"), [OWN]);
        assert_eq!(choose(r#""Missing Mono", 'jetbrains mono', Menlo"#), ["JetBrains Mono", "Menlo", OWN]);
        assert_eq!(choose("Hack, Menlo"), [OWN, "Menlo"]);
        assert_eq!(super::choose("Nothing", &[]), [OWN]);
    }
}
