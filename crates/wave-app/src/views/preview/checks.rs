//! Mistakes in a file that can be seen without running it: the syntax of a few
//! languages, and Wave's own configuration against its schemas.

use std::ops::Range;

use raffia::{Parser, ast::Stylesheet};

use super::language::{Parsed, Syntax, css_warnings, walk};
use crate::backend;
use crate::files::native_path;
use crate::views::config;
use crate::views::config::json::{Dialect, Document, Problem, Schema};

const MAX_MISTAKES: usize = 100;
/// Marked at most, so that one mistake does not underline half of a file.
const MAX_LENGTH: usize = 200;

#[derive(Debug, PartialEq)]
pub struct Mistake {
    /// In bytes.
    pub range: Range<usize>,
    pub text: String,
    /// The file can be read, but it does not say what is expected.
    pub is_warning: bool,
}

pub fn json(text: &str, dialect: Dialect, schema: Option<&Schema>) -> Vec<Mistake> {
    // A source map may begin with a line that keeps it from being a script.
    let skipped = if text.starts_with(")]}'") { text.find('\n').unwrap_or(text.len()) } else { 0 };
    let document = Document::parse_as(&text[skipped..], dialect);
    let mut problems = schema.map_or_else(|| document.problems().to_vec(), |schema| schema.check(&document));
    problems.extend(document.repeated_keys());
    let to_mistake = |problem: Problem| {
        let mut message = problem.message.chars();
        let first = message.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        Mistake {
            range: problem.range.start + skipped..problem.range.end + skipped,
            text: first + message.as_str(),
            is_warning: !problem.is_syntax,
        }
    };
    problems.into_iter().take(MAX_MISTAKES).map(to_mistake).collect()
}

pub fn by_grammar(parsed: &Parsed) -> Vec<Mistake> {
    let mut mistakes = Vec::new();
    walk(parsed.root(), |node| {
        if mistakes.len() >= MAX_MISTAKES {
            return false;
        }
        if node.is_error() || node.is_missing() {
            let text = if node.is_missing() { format!("Expected {}", node.kind()) } else { "Syntax error".into() };
            let start = node.start_byte();
            let range = visible(&parsed.text, start..node.end_byte().min(start + MAX_LENGTH));
            mistakes.push(Mistake { range, text, is_warning: false });
        }
        // What is inside of an error is no news.
        node.has_error() && !node.is_error()
    });
    mistakes
}

/// At least one character, and no part of one.
fn visible(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text.floor_char_boundary(range.start);
    let end = text.ceil_char_boundary(range.end.max(start + 1));
    start..end
}

pub fn style_sheet(text: &str, syntax: Syntax) -> Vec<Mistake> {
    let grammar = match syntax {
        Syntax::Css => raffia::Syntax::Css,
        Syntax::Scss => raffia::Syntax::Scss,
        Syntax::Less => raffia::Syntax::Less,
    };
    let mut parser = Parser::new(text, grammar);
    // It stops at the first mistake it cannot get over.
    let last = parser.parse::<Stylesheet>().err();
    let mut mistakes: Vec<Mistake> = parser
        .recoverable_errors()
        .iter()
        .chain(&last)
        .take(MAX_MISTAKES)
        .map(|error| {
            let (start, end) = (error.span.start, error.span.end.min(error.span.start + MAX_LENGTH));
            // At the end of the text there is nothing to mark but what is before.
            let start = if start >= text.trim_end().len() { text.trim_end().len().saturating_sub(1) } else { start };
            let mut message = error.kind.to_string();
            message[..1].make_ascii_uppercase();
            Mistake { range: visible(text, start..end.max(start)), text: message, is_warning: false }
        })
        .collect();
    mistakes.extend(css_warnings(text, syntax).into_iter().take(MAX_MISTAKES));
    mistakes
}

/// For one of Wave's configuration files.
pub fn schema(path: &str) -> Option<&'static Schema> {
    let directory = backend::config_directory().ok()?;
    config::schema(native_path(path).strip_prefix(directory).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked<'a>(text: &'a str, mistakes: &[Mistake]) -> Vec<&'a str> {
        mistakes.iter().map(|mistake| &text[mistake.range.clone()]).collect()
    }

    #[test]
    fn broken_json_is_marked_where_it_breaks() {
        let text = "{\n  \"a\": 1,\n}";
        let mistakes = json(text, Dialect::Strict, None);
        assert_eq!(marked(text, &mistakes), [","]);
        assert_eq!(mistakes[0].text, "A comma may not follow the last entry");
        assert!(json(text, Dialect::Comments, None).is_empty());
        assert!(json(" ", Dialect::Strict, None).is_empty());
        assert!(json(")]}'\n{\"version\": 3}", Dialect::Strict, None).is_empty());
        assert_eq!(json(")]}'\n{\"a\": }", Dialect::Strict, None)[0].range, 6..9);
    }

    #[test]
    fn a_schema_warns() {
        let schema = Schema::parse(r#"{ "properties": { "size": { "type": "number" } } }"#);
        let text = r#"{"size": "big"}"#;
        let mistakes = json(text, Dialect::Strict, Some(&schema));
        assert_eq!((marked(text, &mistakes), mistakes[0].is_warning), (vec!["\"big\""], true));
        assert!(json(r#"{"size": 1}"#, Dialect::Strict, Some(&schema)).is_empty());
    }

    #[test]
    fn a_grammar_finds_mistakes() {
        let check = |text: &str| by_grammar(&Parsed::new(text.into(), "javascript").unwrap()).len();
        assert_eq!(check("const a = 1;\n"), 0);
        assert!(check("const = = 1;\n") > 0);
    }

    #[test]
    fn right_style_sheets_have_no_mistakes() {
        let scss = "@use 'a' as b;\n$size: 1px !default; // c\n@mixin m($x: 1, $rest...) { &:hover { width: $x * 2 } }\n\
            %p { top: 0 }\n@each $n in a, b { .x-#{$n} { @extend %p; @include m($size) { left: 0 } } }\n\
            @function f($a) { @if $a == 1 { @return b.$c } @else { @return math.div($a, 2) } }\n\
            .y { font: { size: f(1) } > a { color: rgba(#fff, 0.5) } $map: (a: 1, b: 2); }\n";
        assert_eq!(style_sheet(scss, Syntax::Scss), []);
        let less = "@import (reference) 'a';\n@size: 1px; // c\n@{size}-b { top: ~'calc(1px)' }\n\
            .m(@x; @y: 2) when (@x > 1) { width: (@x * 2) }\n.a { .m(1; 2); &:extend(.b all); color: fade(@c, 10%) }\n\
            @rules: { top: 0 };\n.c { @rules(); @media (min-width: 1px) { left: 0 } }\n";
        assert_eq!(style_sheet(less, Syntax::Less), []);
        let css = "@layer a, b;\n:root { --x: { a: b }; --y: 1 }\n.a { &:hover { top: 0 } @media print { left: 0 } }\n\
            @container (width > 1px) { a { inset: 0 } }\n@supports (display: grid) { b::after { content: '\\201C' } }\n";
        assert_eq!(style_sheet(css, Syntax::Css), []);
    }

    #[test]
    fn broken_style_sheets_are_marked() {
        for text in ["a { color: ", "a { color red; }", "a { b: (1 }", "ž { content: 'a\n }"] {
            let mistakes = style_sheet(text, Syntax::Css);
            assert!(mistakes.iter().any(|mistake| !mistake.is_warning), "{text}: {mistakes:?}");
            assert_eq!(marked(text, &mistakes).len(), mistakes.len());
        }
    }
}
