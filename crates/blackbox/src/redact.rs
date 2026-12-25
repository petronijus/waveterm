//! Takes out of a text what is about its user and not about the fault. A
//! report can end in a public place, so in doubt it goes.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// A quoted text of this length is likely what somebody wrote, not a name.
const LONG_QUOTE: usize = 40;

static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    let known = [
        r"gh[pousr]_[A-Za-z0-9]{16,}",
        r"github_pat_[A-Za-z0-9_]{20,}",
        r"glpat-[A-Za-z0-9_-]{16,}",
        r"sk-[A-Za-z0-9_-]{16,}",
        r"xox[abpros]-[A-Za-z0-9-]{10,}",
        r"AKIA[0-9A-Z]{16}",
        r"AIza[0-9A-Za-z_-]{30,}",
        r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*",
        r"-----BEGIN[^-]*PRIVATE KEY-----[\s\S]*?(-----END[^-]*-----|$)",
    ];
    Regex::new(&known.join("|")).expect("it is valid")
});
static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    let name = r"[\w.-]*(password|passwd|secret|token|api[_-]?key|authorization|credential|cookie)[\w.-]*";
    Regex::new(&format!(r#"(?i)\b({name})(["']?\s*[=:]\s*)("[^"]*"|'[^']*'|(bearer |basic )?[^\s,;"']+)"#))
        .expect("it is valid")
});
static ADDRESSES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+|(\b[A-Za-z][A-Za-z0-9+.-]*)://[^\s\x22'<>`)\]]+")
        .expect("it is valid")
});
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b\d{1,3}(\.\d{1,3}){3}\b|\b(?:[0-9a-fA-F]{1,4}:){4,7}[0-9a-fA-F]{1,4}\b|\b(?:[0-9a-fA-F]{2}:){5}[0-9a-fA-F]{2}\b")
        .expect("it is valid")
});
static HOMES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(/Users/|/home/|\b[a-z]:[\\/]users[\\/])[^/\\\s:\x22'`]+").expect("it is valid"));
static PATHS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"~(?:[/\\][^/\\\s:\x22'`,;)]+)+").expect("it is valid"));
static QUOTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"]*)"|`([^`]*)`"#).expect("it is valid"));

/// Knows the names of this computer and its user.
pub struct Redactor {
    names: Option<Regex>,
}

impl Redactor {
    pub fn new() -> Self {
        let name = |variable: &str| std::env::var(variable).ok();
        let home = std::env::home_dir().and_then(|home| Some(home.file_name()?.to_str()?.to_owned()));
        Self::with_names([home, name("USER"), name("USERNAME"), crate::system::host()].into_iter().flatten())
    }

    fn with_names(names: impl Iterator<Item = String>) -> Self {
        // A short or common one would tear words apart.
        let common = ["root", "user", "admin", "home", "runner", "localhost"];
        let mut names: Vec<String> =
            names.filter(|name| name.len() > 3 && !common.contains(&name.to_lowercase().as_str())).collect();
        names.sort_by_key(|name| std::cmp::Reverse(name.len()));
        names.dedup();
        let any = names.iter().map(|name| regex::escape(name)).collect::<Vec<_>>().join("|");
        Self { names: (!names.is_empty()).then(|| Regex::new(&format!("(?i){any}")).expect("the names are escaped")) }
    }

    /// For what a program says about itself, such as the message of a panic.
    pub fn text(&self, text: &str) -> String {
        let text = SECRETS.replace_all(text, "<secret>");
        let text = ASSIGNED.replace_all(&text, "$1$3<secret>");
        let text = ADDRESSES.replace_all(&text, |found: &Captures| match found.get(2) {
            Some(scheme) => format!("{}://<address>", scheme.as_str()),
            None => "<e-mail>".into(),
        });
        let text = NUMBERS.replace_all(&text, "<address>");
        let text = QUOTES.replace_all(&text, |found: &Captures| {
            let quoted = found.get(1).or(found.get(2)).map_or("", |inner| inner.as_str());
            if quoted.chars().count() < LONG_QUOTE {
                found[0].to_owned()
            } else {
                format!("<text of {} characters>", quoted.chars().count())
            }
        });
        let text = HOMES.replace_all(&text, "~");
        // Below somebody's home even the names of folders are theirs.
        let text = PATHS.replace_all(&text, |found: &Captures| {
            let name = found[0].rsplit(['/', '\\']).next().unwrap_or_default();
            match name.rsplit_once('.') {
                Some((_, kind)) if kind.len() <= 5 => format!("~/….{kind}"),
                _ => "~/…".into(),
            }
        });
        match &self.names {
            Some(names) => names.replace_all(&text, "<name>").into_owned(),
            None => text.into_owned(),
        }
    }

    /// For a path or a name in the code, which is no secret where the code is
    /// public, but starts in somebody's home.
    pub fn code(&self, text: &str) -> String {
        let text = HOMES.replace_all(text, "~");
        match &self.names {
            Some(names) => names.replace_all(&text, "<name>").into_owned(),
            None => text.into_owned(),
        }
    }
}

impl Default for Redactor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_private_goes() {
        let redactor = Redactor::with_names(["jana.nova", "novak-mac", "root", "ab"].map(str::to_owned).into_iter());
        for (text, expected) in [
            ("open /Users/jana/Documents/divorce/plan.txt: denied", "open ~/….txt: denied"),
            (r"open C:\Users\Jana\notes: denied", "open ~/…: denied"),
            ("/home/jana: full", "~: full"),
            ("Novak-Mac refused jana.nova", "<name> refused <name>"),
            ("mail jana@example.co.uk now", "mail <e-mail> now"),
            ("GET https://api.example.com/v1?key=1 failed", "GET https://<address> failed"),
            ("dial 192.168.1.20:22 and fe80:0:0:0:1:2:3:4", "dial <address>:22 and <address>"),
            ("token=abc123, next", "token=<secret>, next"),
            ("Authorization: Bearer abc.def next", "Authorization: <secret> next"),
            ("using ghp_abcdefghijklmnopqrstuvwx0123456789", "using <secret>"),
            (
                "byte 5 is inside `ř` of `a whole line that somebody wrote in a terminal`",
                "byte 5 is inside `ř` of <text of 46 characters>",
            ),
            (
                "index out of bounds: the len is 3 but the index is 7",
                "index out of bounds: the len is 3 but the index is 7",
            ),
            ("at wave_app::views::term::TermView 12:34:56", "at wave_app::views::term::TermView 12:34:56"),
        ] {
            assert_eq!(redactor.text(text), expected);
        }
        assert_eq!(redactor.code("/Users/jana/dev/wave/src/main.rs"), "~/dev/wave/src/main.rs");
    }
}
