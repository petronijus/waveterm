//! How a terminal looks and behaves: the block's metadata says it first, then
//! the connection it runs on, then the settings.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use wave_backend::Meta;
use wave_backend::rpc::FullConfigType;
use wave_term::{CursorShape, Options};

const FONT_SIZE: f64 = 12.0;
const SCROLLBACK: i64 = 2000;
const MOST_SCROLLBACK: i64 = 50_000;
const TRANSPARENCY: f64 = 0.5;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub font_size: f64,
    /// As CSS has it: one or more, separated by commas. Empty for the usual.
    pub font_family: String,
    /// Empty for the usual.
    pub theme: String,
    /// 0 hides what is behind the pane, 1 shows all of it.
    pub transparency: f64,
    pub options: Options,
    pub shift_enter_is_newline: bool,
    pub option_is_meta: bool,
    pub bell_sounds: bool,
    pub bell_marks: bool,
    pub copies_selection: bool,
    /// Programs may set the clipboard only in the terminal that is used.
    pub guards_clipboard: bool,
    pub trims_copy: bool,
    pub unwraps_copy: bool,
    pub ctrl_v_pastes: bool,
    pub opens_links_inside: bool,
    pub aliases: BTreeMap<String, String>,
}

impl Settings {
    pub fn of(meta: &Meta, config: &FullConfigType) -> Self {
        let settings = &config.settings;
        let connection = config.connections.get(text(meta, "connection").as_deref().unwrap_or_default());
        let of_connection = |key: fn(&wave_backend::rpc::ConnKeywords) -> &String| {
            connection.map(key).filter(|text| !text.is_empty()).cloned()
        };
        let is_on = |key, setting: Option<bool>, otherwise| own(meta, key).or(setting).unwrap_or(otherwise);

        let size = own(meta, "term:fontsize")
            .or(connection.map(|connection| connection.term_fontsize).filter(|size| *size != 0.0))
            .or(Some(settings.term_fontsize).filter(|size| *size != 0.0));
        // None at all is not on offer in Wave either.
        let scrollback = own(meta, "term:scrollback").filter(|rows| *rows != 0);
        let scrollback = scrollback.or(settings.term_scrollback.filter(|rows| *rows != 0)).unwrap_or(SCROLLBACK);
        let cursor = text(meta, "term:cursor").unwrap_or_else(|| settings.term_cursor.clone());
        let transparency: Option<f64> = own(meta, "term:transparency").or(settings.term_transparency);
        let osc52 = text(meta, "term:osc52").unwrap_or_else(|| settings.term_osc52.clone());
        Self {
            font_size: size.filter(|size| (4.0..=64.0).contains(size)).unwrap_or(FONT_SIZE),
            font_family: Some(settings.term_fontfamily.clone())
                .filter(|family| !family.is_empty())
                .or_else(|| of_connection(|connection| &connection.term_fontfamily))
                .unwrap_or_default(),
            theme: text(meta, "term:theme")
                .or_else(|| of_connection(|connection| &connection.term_theme))
                .unwrap_or_default(),
            transparency: transparency.unwrap_or(TRANSPARENCY).clamp(0.0, 1.0),
            options: Options {
                scrollback: scrollback.clamp(0, MOST_SCROLLBACK) as usize,
                cursor: match cursor.as_str() {
                    "underline" => CursorShape::Underline,
                    "bar" => CursorShape::Bar,
                    _ => CursorShape::Block,
                },
                cursor_blinks: is_on("term:cursorblink", settings.term_cursorblink, false),
                bracketed_paste: is_on("term:allowbracketedpaste", settings.term_allowbracketedpaste, true),
            },
            shift_enter_is_newline: is_on("term:shiftenternewline", settings.term_shiftenternewline, true),
            option_is_meta: is_on("term:macoptionismeta", settings.term_macoptionismeta, false),
            bell_sounds: is_on("term:bellsound", settings.term_bellsound, false),
            bell_marks: is_on("term:bellindicator", settings.term_bellindicator, false),
            copies_selection: settings.term_copyonselect.unwrap_or(true),
            guards_clipboard: osc52 == "focus",
            trims_copy: settings.term_trimtrailingwhitespace.unwrap_or(true),
            unwraps_copy: settings.term_copyunwrap.unwrap_or(true),
            // On macOS it is a key of the program.
            ctrl_v_pastes: !cfg!(target_os = "macos") && settings.app_ctrlvpaste.unwrap_or(cfg!(windows)),
            opens_links_inside: settings.web_openlinksinternally,
            aliases: settings.term_aliases.clone(),
        }
    }
}

fn own<T: DeserializeOwned>(meta: &Meta, key: &str) -> Option<T> {
    meta.get(key).and_then(|value| T::deserialize(value).ok())
}

fn text(meta: &Meta, key: &str) -> Option<String> {
    own::<String>(meta, key).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wave_term::CursorShape;

    use super::*;

    fn of(meta: Value, config: Value) -> Settings {
        let Value::Object(meta) = meta else { unreachable!() };
        Settings::of(&meta, &serde_json::from_value(config).unwrap())
    }

    #[test]
    fn a_block_comes_before_its_connection_and_that_before_the_settings() {
        let config = json!({
            "settings": { "term:fontsize": 13, "term:theme": "one", "term:cursor": "bar", "term:transparency": 0 },
            "connections": { "me@there": { "term:fontsize": 15, "term:theme": "two", "term:fontfamily": "Mono" } },
        });
        let local = of(json!({}), config.clone());
        assert_eq!((local.font_size, local.theme.as_str(), local.transparency), (13.0, "", 0.0));
        assert_eq!(local.options.cursor, CursorShape::Bar);
        let remote = of(json!({ "connection": "me@there" }), config.clone());
        assert_eq!((remote.font_size, remote.theme.as_str(), remote.font_family.as_str()), (15.0, "two", "Mono"));
        let own =
            json!({ "connection": "me@there", "term:fontsize": 20, "term:theme": "three", "term:cursor": "block" });
        let own = of(own, config);
        assert_eq!((own.font_size, own.theme.as_str(), own.options.cursor), (20.0, "three", CursorShape::Block));
    }

    #[test]
    fn what_makes_no_sense_is_left_out() {
        let settings = of(
            json!({ "term:fontsize": 200, "term:scrollback": 1_000_000, "term:transparency": 7, "term:theme": null }),
            json!({ "settings": {} }),
        );
        assert_eq!((settings.font_size, settings.options.scrollback), (12.0, 50_000));
        assert_eq!((settings.transparency, settings.theme.as_str()), (1.0, ""));
        assert_eq!(of(json!({ "term:scrollback": -5 }), json!({})).options.scrollback, 0);
        assert_eq!(of(json!({}), json!({})).options.scrollback, 2000);
    }
}
