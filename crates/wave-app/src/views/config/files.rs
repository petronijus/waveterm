//! The files of Wave's configuration, and what each one may contain.

use std::path::Path;
use std::sync::LazyLock;

use serde_json::Value;

use super::json::Schema;

pub struct ConfigFile {
    pub name: &'static str,
    /// In the configuration directory; also what a block's `file` says.
    pub path: &'static str,
    pub description: &'static str,
    /// The page of Wave's documentation.
    pub docs: &'static str,
    pub is_array: bool,
    /// Wave still reads it, but has something newer for it.
    pub is_deprecated: bool,
    pub schema: Option<&'static LazyLock<Schema>>,
    /// What the schema does not say. Wave takes the file only if this is right.
    pub check: fn(&Value) -> Result<(), String>,
    pub shown_as: ShownAs,
}

/// What is there besides the raw text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownAs {
    Text,
    /// Controls beside the text.
    General,
    Connections,
    /// The theme editor, or the text.
    Themes,
    /// No file that a person could read.
    Secrets,
}

const PLAIN: ConfigFile = ConfigFile {
    name: "",
    path: "",
    description: "",
    docs: "",
    is_array: false,
    is_deprecated: false,
    schema: None,
    check: |_| Ok(()),
    shown_as: ShownAs::Text,
};

macro_rules! schema {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<Schema> =
            LazyLock::new(|| Schema::parse(include_str!(concat!("../../../../../schema/", $file))));
    };
}
schema!(SETTINGS, "settings.json");
schema!(CONNECTIONS, "connections.json");
schema!(WIDGETS, "widgets.json");
schema!(AI_MODES, "waveai.json");
schema!(BACKGROUNDS, "backgrounds.json");
schema!(AI_PRESETS, "aipresets.json");

pub static FILES: [ConfigFile; 10] = [
    ConfigFile {
        name: "General",
        path: "settings.json",
        docs: "https://docs.waveterm.dev/config",
        schema: Some(&SETTINGS),
        shown_as: ShownAs::General,
        ..PLAIN
    },
    ConfigFile {
        name: "Connections & Projects",
        path: "connections.json",
        description: if cfg!(windows) {
            "SSH hosts, WSL distros & folder bookmarks"
        } else {
            "SSH hosts & folder bookmarks"
        },
        docs: "https://docs.waveterm.dev/connections",
        schema: Some(&CONNECTIONS),
        shown_as: ShownAs::Connections,
        ..PLAIN
    },
    ConfigFile {
        name: "Sidebar Widgets",
        path: "widgets.json",
        docs: "https://docs.waveterm.dev/customwidgets",
        schema: Some(&WIDGETS),
        ..PLAIN
    },
    ConfigFile {
        name: "Wave AI Modes",
        path: "waveai.json",
        description: "Local models and BYOK",
        docs: "https://docs.waveterm.dev/waveai-modes",
        schema: Some(&AI_MODES),
        check: check_ai_modes,
        ..PLAIN
    },
    ConfigFile {
        name: "Tab Backgrounds",
        path: "backgrounds.json",
        docs: "https://docs.waveterm.dev/tab-backgrounds",
        schema: Some(&BACKGROUNDS),
        ..PLAIN
    },
    ConfigFile {
        name: "Themes",
        path: "uithemes.json",
        description: "App UI color themes",
        shown_as: ShownAs::Themes,
        ..PLAIN
    },
    ConfigFile {
        name: "Keybindings",
        path: "keybindings.json",
        description: "Custom keyboard shortcuts",
        is_array: true,
        check: check_keybindings,
        ..PLAIN
    },
    ConfigFile { name: "Secrets", path: "secrets", shown_as: ShownAs::Secrets, ..PLAIN },
    ConfigFile { name: "Presets", path: PRESETS, is_deprecated: true, ..PLAIN },
    ConfigFile {
        name: "AI Presets",
        path: "presets/ai.json",
        is_deprecated: true,
        schema: Some(&AI_PRESETS),
        check: check_ai_presets,
        ..PLAIN
    },
];

/// Listed only when somebody still has it.
pub const PRESETS: &str = "presets.json";

/// Beside the connections, not in the list.
pub static PROJECTS: ConfigFile = ConfigFile { name: "Projects", path: "projects.json", ..PLAIN };

/// The file a block names. `wsh editconfig` may name any; Wave shows the first
/// for one it does not know.
pub fn named(path: &str) -> &'static ConfigFile {
    FILES.iter().find(|file| file.path == path).unwrap_or(&FILES[0])
}

/// For the file at a path in the configuration directory.
pub fn schema(path: &Path) -> Option<&'static Schema> {
    let file = FILES.iter().find(|file| Path::new(file.path) == path)?;
    file.schema.map(|schema| &**schema)
}

fn check_ai_modes(modes: &Value) -> Result<(), String> {
    let is_allowed = |char: char| char.is_ascii_alphanumeric() || "_@.-".contains(char);
    match keys(modes).find(|key| key.is_empty() || !key.chars().all(is_allowed)) {
        Some(key) => Err(format!(
            "Invalid key “{key}”: keys must only contain letters, numbers, underscores, @, dots, and hyphens"
        )),
        None => Ok(()),
    }
}

fn check_ai_presets(presets: &Value) -> Result<(), String> {
    match keys(presets).find(|key| !key.starts_with("ai@")) {
        Some(key) => Err(format!("Invalid key “{key}”: all top-level keys must start with “ai@”")),
        None => Ok(()),
    }
}

fn check_keybindings(bindings: &Value) -> Result<(), String> {
    for (index, binding) in bindings.as_array().into_iter().flatten().enumerate() {
        let number = index + 1;
        let Some(binding) = binding.as_object() else {
            return Err(format!("Entry {number} must be an object"));
        };
        if !binding.get("command").and_then(Value::as_str).is_some_and(|command| !command.trim().is_empty()) {
            return Err(format!("Entry {number}: “command” must be a non-empty string"));
        }
        let are_strings = |keys: &Value| keys.as_array().is_some_and(|keys| keys.iter().all(Value::is_string));
        if !binding.get("keys").is_none_or(are_strings) {
            return Err(format!("Entry {number}: “keys” must be an array of strings"));
        }
        if !binding.get("commandstr").is_none_or(Value::is_string) {
            return Err(format!("Entry {number}: “commandstr” must be a string"));
        }
    }
    Ok(())
}

fn keys(object: &Value) -> impl Iterator<Item = &str> {
    object.as_object().into_iter().flat_map(|object| object.keys().map(String::as_str))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{FILES, named};

    #[test]
    fn every_schema_can_be_read() {
        for file in &FILES {
            if let Some(schema) = file.schema {
                assert!(schema.check(&super::super::json::Document::parse("{}")).is_empty(), "{}", file.path);
            }
        }
    }

    #[test]
    fn every_setting_has_an_area() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../../../schema/settings.json")).unwrap();
        let settings = &schema["$defs"]["SettingsType"]["properties"];
        let areas = include_str!("../../../../../docs/parity/settings-keys.md");
        let keys = settings.as_object().unwrap().keys().filter(|key| !key.ends_with(":*"));
        let missing: Vec<_> = keys.filter(|key| !areas.contains(&format!("| `{key}` |"))).collect();
        assert!(missing.is_empty(), "not in docs/parity/settings-keys.md: {missing:?}");
    }

    #[test]
    fn each_file_has_its_rules() {
        let check = |path: &str, value| (named(path).check)(&value).is_ok();
        assert!(check("waveai.json", json!({ "my-model@1.2": {} })));
        assert!(!check("waveai.json", json!({ "my model": {} })));
        assert!(check("presets/ai.json", json!({ "ai@x": {} })));
        assert!(!check("presets/ai.json", json!({ "bg@x": {} })));
        assert!(check("keybindings.json", json!([{ "command": "tab:new", "keys": ["Cmd:t"] }, { "command": "x" }])));
        for wrong in [json!([1]), json!([{ "keys": [] }]), json!([{ "command": "x", "keys": "Cmd:t" }])] {
            assert!(!check("keybindings.json", wrong.clone()), "{wrong}");
        }
    }
}
