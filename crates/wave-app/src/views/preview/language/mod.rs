//! What the editor knows about the language of a file: suggestions, help,
//! where names come from, and how a text is laid out. All of it works within
//! one file, on a thread that may wait.

mod brackets;
mod css;
mod format;
mod help;
mod html;
mod outline;
mod scope;
mod script;
mod sheet;
mod syntax;
mod words;

use std::ops::Range;
use std::path::Path;

use lsp_types::CompletionItemKind;

pub use self::css::warnings as css_warnings;
pub use self::format::Layout;
pub use self::help::{connect, to_lsp};
pub use self::outline::{MAX_SYMBOLS, Spot};
pub use self::sheet::Syntax;
use self::syntax::Parses;
pub use self::syntax::{Parsed, register_style_sheets, walk};
use super::checks::{self, Mistake};
use super::kind;
use crate::views::config::json::{self, Dialect, Document, Schema};

/// Of a larger text nothing but its colours is looked at, so that typing in
/// it stays quick; Monaco has such a limit too.
pub const MAX_TEXT: usize = 1024 * 1024;
/// In the list of suggestions.
const MAX_SUGGESTIONS: usize = 200;

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub label: String,
    /// What replaces [`Completions::range`].
    pub insert: String,
    pub detail: String,
    /// In Markdown.
    pub about: String,
    pub kind: CompletionItemKind,
}

impl Suggestion {
    fn new(label: impl Into<String>, kind: CompletionItemKind) -> Self {
        let label = label.into();
        Self { insert: label.clone(), label, detail: String::new(), about: String::new(), kind }
    }
}

#[derive(Debug, PartialEq)]
pub struct Completions {
    pub range: Range<usize>,
    pub suggestions: Vec<Suggestion>,
}

#[derive(Debug, PartialEq)]
pub struct About {
    pub range: Range<usize>,
    /// In Markdown.
    pub text: String,
}

/// The marks around comments.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Comments {
    pub line: Option<&'static str>,
    pub block: Option<(&'static str, &'static str)>,
}

impl Comments {
    fn of(language: &str) -> Self {
        const C: Option<(&str, &str)> = Some(("/*", "*/"));
        const MARKUP: Option<(&str, &str)> = Some(("<!--", "-->"));
        let (line, block) = match language {
            "c" | "cpp" | "csharp" | "go" | "java" | "javascript" | "json" | "kotlin" | "less" | "php" | "proto"
            | "rust" | "scala" | "scss" | "swift" | "tsx" | "typescript" => (Some("//"), C),
            "zig" => (Some("//"), None),
            "css" => (None, C),
            "astro" | "ejs" | "erb" | "html" | "markdown" | "svelte" => (None, MARKUP),
            "lua" => (Some("--"), Some(("--[[", "]]"))),
            "sql" => (Some("--"), C),
            "cmake" => (Some("#"), Some(("#[[", "]]"))),
            "bash" | "elixir" | "graphql" | "make" | "python" | "ruby" | "toml" | "yaml" => (Some("#"), None),
            _ => (None, None),
        };
        Self { line, block }
    }
}

/// What a file is, and the trees of its text.
pub struct Language {
    pub name: &'static str,
    path: String,
    dialect: Dialect,
    /// Of one of Wave's configuration files.
    schema: Option<&'static Schema>,
    parses: Parses,
}

impl Language {
    pub fn new(name: &'static str, path: &str, schema: Option<&'static Schema>) -> Self {
        Self { name, path: path.into(), dialect: kind::json_dialect(path), schema, parses: Parses::new(name) }
    }

    /// One of Wave's configuration files.
    pub fn of_config(path: &str, schema: &'static Schema) -> Self {
        Self::new("json", path, Some(schema))
    }

    pub fn comments(&self) -> Comments {
        match (self.name, self.dialect) {
            ("json", Dialect::Strict) => Comments::default(),
            (name, _) => Comments::of(name),
        }
    }

    fn is_script(&self) -> bool {
        matches!(self.name, "javascript" | "typescript" | "tsx")
    }

    fn syntax(&self) -> Option<Syntax> {
        Syntax::of(self.name)
    }

    fn extension(&self) -> String {
        Path::new(&self.path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
    }

    /// Tags mean something only in these; `html` also colours other markup.
    fn is_html(&self) -> bool {
        self.name == "html" && !matches!(self.extension().as_str(), "xml" | "svg" | "plist")
    }

    pub fn forget(&self) {
        self.parses.forget();
    }

    pub fn check(&self, text: &str) -> Vec<Mistake> {
        match self.name {
            "json" => checks::json(text, self.dialect, self.schema),
            "javascript" | "typescript" | "tsx" | "yaml" => {
                self.parses.get(text).map(|parsed| checks::by_grammar(&parsed)).unwrap_or_default()
            }
            _ => self.syntax().map(|syntax| checks::style_sheet(text, syntax)).unwrap_or_default(),
        }
    }

    /// What could stand at the caret, the likeliest first.
    pub fn complete(&self, text: &str, offset: usize) -> Option<Completions> {
        let mut found = match self.name {
            "json" => return self.complete_json(text, offset),
            _ if self.is_script() => script::complete(&*self.parses.get(text)?, offset, self.name != "javascript")?,
            _ if self.is_html() => html::complete(text, offset)?,
            _ => match self.syntax() {
                Some(syntax) => css::complete(text, offset, syntax)?,
                None => words::complete(text, offset)?,
            },
        };
        let typed = &text[found.range.start..offset];
        found.suggestions = ranked(found.suggestions, typed);
        // The word is there already.
        found.suggestions.retain(|suggestion| suggestion.insert != text[found.range.clone()] || typed.is_empty());
        Some(found)
    }

    fn complete_json(&self, text: &str, offset: usize) -> Option<Completions> {
        let document = Document::parse_as(text, self.dialect);
        let found = match self.schema {
            Some(schema) => schema.complete(&document, offset),
            None => document.keys_of_siblings(offset),
        }?;
        let suggestion = |suggestion: json::Suggestion| Suggestion {
            label: suggestion.label,
            insert: suggestion.insert,
            detail: suggestion.detail,
            about: suggestion.description,
            kind: if suggestion.is_key { CompletionItemKind::PROPERTY } else { CompletionItemKind::VALUE },
        };
        Some(Completions { range: found.range, suggestions: found.suggestions.into_iter().map(suggestion).collect() })
    }

    pub fn about(&self, text: &str, offset: usize) -> Option<About> {
        match self.name {
            "json" => {
                let about = self.schema?.about(&Document::parse_as(text, self.dialect), offset)?;
                Some(About { range: about.range, text: about.text })
            }
            _ if self.is_script() => script::about(&*self.parses.get(text)?, offset),
            _ if self.is_html() => html::about(text, offset),
            _ => css::about(text, offset, self.syntax()?),
        }
    }

    /// The name at a place, and where it is declared.
    pub fn definition(&self, text: &str, offset: usize) -> Option<(Range<usize>, Range<usize>)> {
        match self.syntax() {
            _ if self.is_script() => script::definition(&*self.parses.get(text)?, offset),
            _ if self.is_html() => html::definition(text, offset),
            Some(syntax) => css::definition(text, offset, syntax),
            None => None,
        }
    }

    /// What the file declares.
    pub fn outline(&self, text: &str) -> Vec<Spot> {
        match self.syntax() {
            _ if self.is_html() => html::outline(text),
            Some(syntax) => outline::of_sheet(text, syntax),
            None => self.parses.get(text).map(|parsed| outline::of_tree(&parsed)).unwrap_or_default(),
        }
    }

    /// Everywhere the name at a place means the same; in a language that is not
    /// known better, the same word.
    pub fn occurrences(&self, text: &str, offset: usize) -> Vec<Range<usize>> {
        let known = match self.syntax() {
            _ if self.is_script() => {
                self.parses.get(text).map(|parsed| scope::Names::of(&parsed).occurrences(offset)).unwrap_or_default()
            }
            _ if self.is_html() => html::occurrences(text, offset),
            Some(syntax) => css::occurrences(text, offset, syntax),
            None => Vec::new(),
        };
        if !known.is_empty() {
            return known;
        }
        let word = words::word(text, offset, super::edits::is_word);
        super::edits::occurrences(text, &text[word], true)
    }

    /// The changes that give the name at a place another one, or why it cannot
    /// have it.
    pub fn rename(&self, text: &str, offset: usize, new: &str) -> Result<Vec<(Range<usize>, String)>, String> {
        let is_name = |new: &str| {
            !new.is_empty() && new.chars().all(super::edits::is_word) && !new.starts_with(|c: char| c.is_ascii_digit())
        };
        match self.syntax() {
            _ if self.is_script() => {
                if !is_name(new) {
                    return Err(format!("“{new}” is no name."));
                }
                let parsed = self.parses.get(text).ok_or("The text cannot be read.")?;
                scope::Names::of(&parsed).rename(offset, new)
            }
            _ if self.is_html() => html::rename(text, offset, new),
            Some(syntax) => css::rename(text, offset, new, syntax),
            None => Err("Names can be changed in JavaScript, TypeScript, CSS, SCSS, Less and HTML.".into()),
        }
    }

    /// The name at a place that can get another one, or why there is none.
    pub fn name_at(&self, text: &str, offset: usize) -> Result<Range<usize>, String> {
        let is_part = |c| super::edits::is_word(c) || (c == '-' && !self.is_script());
        // Asking for another name is what tells all the reasons.
        let new = format!("{}__renamed", &text[words::word(text, offset, is_part)]);
        let places = self.rename(text, offset, &new)?;
        let is_here = |(place, _): &(Range<usize>, String)| (place.start..=place.end).contains(&offset);
        places.into_iter().find(is_here).map(|(place, _)| place).ok_or_else(|| "There is no name here.".into())
    }

    /// Whether it is known where a name comes from.
    pub fn has_names(&self) -> bool {
        self.is_script() || self.is_html() || self.syntax().is_some()
    }

    pub fn matching_brackets(
        &self,
        text: &str,
        offset: usize,
        looks_around: bool,
    ) -> Option<(Range<usize>, Range<usize>)> {
        let tag = self.is_html().then(|| html::matching_tags(text, offset)).flatten();
        tag.or_else(|| brackets::matching(text, self.parses.get(text).as_deref(), offset, looks_around))
    }

    pub fn larger(&self, text: &str, selection: &Range<usize>) -> Option<Range<usize>> {
        brackets::larger(&*self.parses.get(text)?, selection)
    }

    pub fn can_format(&self) -> bool {
        format::is_known(self.name, &self.extension())
    }

    /// The text laid out anew, or only a part of it.
    pub fn format(&self, text: &str, range: Option<Range<usize>>, layout: Layout) -> Result<String, String> {
        format::format(self.name, &self.path, self.dialect, text, range, layout)
    }
}

/// The suggestions that fit what is typed: those that begin like it, then
/// those with a part that does, then those that have its letters in this order.
fn ranked(suggestions: Vec<Suggestion>, typed: &str) -> Vec<Suggestion> {
    let mut fitting: Vec<(u8, Suggestion)> =
        suggestions.into_iter().filter_map(|suggestion| Some((rank(&suggestion.label, typed)?, suggestion))).collect();
    fitting.sort_by_key(|(rank, _)| *rank);
    fitting.truncate(MAX_SUGGESTIONS);
    fitting.into_iter().map(|(_, suggestion)| suggestion).collect()
}

fn rank(label: &str, typed: &str) -> Option<u8> {
    if label.starts_with(typed) {
        return Some(0);
    }
    let (lower, wanted) = (label.to_lowercase(), typed.to_lowercase());
    if lower.starts_with(&wanted) {
        return Some(1);
    }
    let begins_part = |(at, _): (usize, &str)| {
        let mut around = label.get(..at).into_iter().flat_map(|before| before.chars().next_back());
        let is_capital = label.get(at..).and_then(|rest| rest.chars().next()).is_some_and(char::is_uppercase);
        around.any(|before| !before.is_alphanumeric()) || is_capital
    };
    if lower.match_indices(&wanted).any(begins_part) {
        return Some(2);
    }
    if lower.contains(&wanted) {
        return Some(3);
    }
    let mut letters = lower.chars();
    // The first letter has to be the first one, else nearly everything fits.
    let begins = lower.chars().find(|c| c.is_alphanumeric()) == wanted.chars().find(|c| c.is_alphanumeric());
    (begins && wanted.chars().all(|c| letters.any(|letter| letter == c))).then_some(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_are_in_the_order_of_their_fit() {
        let all = ["reborder", "Border", "borderRight", "bold-order", "x-border", "bxoxrxd", "aborted"];
        let all = all.map(|label| Suggestion::new(label, CompletionItemKind::TEXT)).to_vec();
        let labels: Vec<String> = ranked(all, "bord").into_iter().map(|suggestion| suggestion.label).collect();
        assert_eq!(labels, ["borderRight", "Border", "x-border", "reborder", "bold-order", "bxoxrxd"]);
    }

    #[test]
    fn a_language_knows_its_comments() {
        let comments = |name, path| Language::new(name, path, None).comments();
        assert_eq!(comments("json", "a.json").line, None);
        assert_eq!(comments("json", "tsconfig.json").line, Some("//"));
        assert_eq!(comments("css", "a.css"), Comments { line: None, block: Some(("/*", "*/")) });
        assert_eq!(comments("python", "a.py").line, Some("#"));
    }

    #[test]
    fn a_word_that_is_complete_gets_no_suggestion() {
        let language = Language::new("text", "a.txt", None);
        let labels = |text: &str, offset| {
            let found = language.complete(text, offset).unwrap();
            found.suggestions.into_iter().map(|suggestion| suggestion.label).collect::<Vec<_>>()
        };
        assert!(labels("word word", 9).is_empty());
        assert_eq!(labels("words word", 10), ["words"]);
    }
}
