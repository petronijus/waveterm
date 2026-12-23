//! What a shell with Wave's integration says about itself: where it is, and
//! which command it runs (`OSC 7` and `OSC 16162`, whose senders are the
//! scripts in Wave's `shellutil`).

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;

/// Longer commands are not worth keeping; the scripts have the same limit.
const COMMAND_LIMIT: usize = 8192;
const DIRECTORY_LIMIT: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// The shell waits at its prompt.
    Prompt,
    /// It runs a command, unknown when the shell could not say which.
    Command(Option<String>),
    /// The command ended.
    Done(Option<i64>),
    About(ShellInfo),
    /// Whether nothing is typed at the prompt yet.
    InputEmpty(bool),
    /// Another program took the terminal over.
    Reset,
}

/// Empty and `None` is what the shell did not say.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct ShellInfo {
    pub shell: String,
    #[serde(rename = "shellversion")]
    pub version: String,
    pub uname: String,
    pub integration: Option<bool>,
    pub omz: Option<bool>,
    pub comp: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Data {
    cmd64: Option<String>,
    exitcode: Option<i64>,
    inputempty: Option<bool>,
}

impl ShellEvent {
    /// From what stands after the `16162;`.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let data = String::from_utf8_lossy(data);
        let (command, json) = data.split_once(';').unwrap_or((&data, "{}"));
        let content = || serde_json::from_str::<Data>(json).unwrap_or_default();
        Some(match command {
            "A" => Self::Prompt,
            "C" => Self::Command(content().cmd64.filter(|text| !text.is_empty()).and_then(|text| decode(&text))),
            "D" => Self::Done(content().exitcode),
            "M" => Self::About(serde_json::from_str(json).unwrap_or_default()),
            "I" => Self::InputEmpty(content().inputempty?),
            "R" => Self::Reset,
            _ => return None,
        })
    }
}

fn decode(encoded: &str) -> Option<String> {
    let size = (encoded.len() * 3).div_ceil(4);
    if size > COMMAND_LIMIT {
        return Some(format!("# command too large ({size} bytes)"));
    }
    String::from_utf8(BASE64_STANDARD.decode(encoded).ok()?).ok()
}

/// The path of a `file:` address as shells report it.
pub(crate) fn parse_directory(data: &[u8]) -> Option<String> {
    if data.len() > DIRECTORY_LIMIT {
        return None;
    }
    let rest = std::str::from_utf8(data).ok()?.strip_prefix("file:")?;
    // The computer's name is of no use: the block knows its connection.
    let path = match rest.strip_prefix("//") {
        Some(rest) => &rest[rest.find('/')?..],
        None => rest,
    };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let mut path = decode_percents(path)?;
    if path.starts_with("//") {
        path.remove(0);
    }
    if let [b'/', drive, b':', b'/' | b'\\', ..] = path.as_bytes()
        && drive.is_ascii_alphabetic()
    {
        return Some(path[1..].replace('\\', "/"));
    }
    if path.starts_with("/\\\\") {
        path.remove(0);
    }
    (!path.is_empty()).then_some(path)
}

fn decode_percents(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_integration_scripts_are_understood() {
        let about = ShellInfo {
            shell: "zsh".into(),
            version: "5.9".into(),
            uname: "Darwin arm64".into(),
            integration: Some(true),
            ..Default::default()
        };
        for (data, expected) in [
            ("A", Some(ShellEvent::Prompt)),
            ("C", Some(ShellEvent::Command(None))),
            (r#"C;{"cmd64":"bHMgLWxhO2VjaG8="}"#, Some(ShellEvent::Command(Some("ls -la;echo".into())))),
            (r#"C;{"cmd64":"***"}"#, Some(ShellEvent::Command(None))),
            (r#"D;{"exitcode":130}"#, Some(ShellEvent::Done(Some(130)))),
            ("D", Some(ShellEvent::Done(None))),
            (r#"I;{"inputempty":true}"#, Some(ShellEvent::InputEmpty(true))),
            ("I", None),
            (
                r#"M;{"shell":"zsh","shellversion":"5.9","uname":"Darwin arm64","integration":true}"#,
                Some(ShellEvent::About(about)),
            ),
            ("R", Some(ShellEvent::Reset)),
            ("X", None),
            ("", None),
        ] {
            assert_eq!(ShellEvent::parse(data.as_bytes()), expected, "{data}");
        }
    }

    #[test]
    fn a_huge_command_is_only_named() {
        let data = format!(r#"C;{{"cmd64":"{}"}}"#, "QUFB".repeat(3000));
        let expected = "# command too large (9000 bytes)";
        assert_eq!(ShellEvent::parse(data.as_bytes()), Some(ShellEvent::Command(Some(expected.into()))));
    }

    #[test]
    fn directories_are_read_from_addresses() {
        for (data, expected) in [
            ("file://localhost/Users/me/My%20Files", Some("/Users/me/My Files")),
            ("file:///tmp", Some("/tmp")),
            ("file://host//tmp", Some("/tmp")),
            ("file://host/a%23b%3Fc", Some("/a#b?c")),
            ("file://host/%C5%BElu%C5%A5", Some("/žluť")),
            ("file://host/C:/Users/me", Some("C:/Users/me")),
            ("file://host/C:%5CUsers%5Cme", Some("C:/Users/me")),
            ("file://host/%5C%5Cserver%5Cshare", Some("\\\\server\\share")),
            ("https://example.com/x", None),
            ("file://host", None),
            ("file://host/%zz", None),
            ("", None),
        ] {
            assert_eq!(parse_directory(data.as_bytes()).as_deref(), expected, "{data}");
        }
        assert_eq!(parse_directory(format!("file:///{}", "a".repeat(2000)).as_bytes()), None);
    }
}
