//! Help with JavaScript and TypeScript, as far as one file tells.

use std::ops::Range;

use tree_sitter::Node;

use super::scope::{Kind, Names, Symbol};
use super::syntax::{Parsed, walk};
use super::words::word;
use super::{About, CompletionItemKind, Completions, Suggestion};
use crate::views::preview::edits::is_word;

const KEYWORDS: &str = "async await break case catch class const continue debugger default delete do else export \
    extends false finally for from function get if import in instanceof let new null of return set static super \
    switch this throw true try typeof undefined var void while with yield";
const TYPE_KEYWORDS: &str = "abstract any as asserts bigint boolean declare enum implements infer interface is keyof \
    module namespace never number object override private protected public readonly satisfies string symbol type \
    unique unknown";
/// What a browser and Node have.
const GLOBALS: &str = "AbortController AggregateError Array ArrayBuffer BigInt Blob Boolean Buffer DataView Date \
    Error Event EventTarget File FormData Function Headers Infinity Intl Iterator JSON Map Math NaN Number Object \
    Promise Proxy Reflect RegExp Request Response Set String Symbol TextDecoder TextEncoder URL URLSearchParams \
    Uint8Array WeakMap WeakRef WeakSet clearInterval clearTimeout console decodeURIComponent document \
    encodeURIComponent fetch globalThis history isFinite isNaN localStorage location navigator parseFloat parseInt \
    performance process queueMicrotask require requestAnimationFrame sessionStorage setInterval setTimeout \
    structuredClone window";
const MAX_SUMMARY: usize = 400;

pub fn complete(parsed: &Parsed, offset: usize, has_types: bool) -> Option<Completions> {
    let range = word(&parsed.text, offset, is_word);
    if is_in_text(parsed, range.start) || parsed.text[range.clone()].starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let before = parsed.text[..range.start].trim_end();
    // Not after the dots of `...rest`.
    let suggestions = if before.ends_with('.') && !before.ends_with("..") {
        members(parsed, before.len() - 1, range.start)
    } else {
        let names = Names::of(parsed);
        let mut all: Vec<Suggestion> =
            names.visible(range.start).into_iter().map(|symbol| suggestion(parsed, symbol)).collect();
        let types = if has_types { TYPE_KEYWORDS } else { "" };
        let words = KEYWORDS.split_whitespace().chain(types.split_whitespace());
        all.extend(words.map(|word| Suggestion::new(word, CompletionItemKind::KEYWORD)));
        let is_free = |name: &&str| !names.visible(range.start).iter().any(|symbol| symbol.name == *name);
        let globals = GLOBALS.split_whitespace().filter(is_free);
        all.extend(globals.map(|name| Suggestion::new(name, CompletionItemKind::VARIABLE)));
        all
    };
    Some(Completions { range, suggestions })
}

fn suggestion(parsed: &Parsed, symbol: &Symbol) -> Suggestion {
    let kind = match symbol.kind {
        Kind::Function => CompletionItemKind::FUNCTION,
        Kind::Class => CompletionItemKind::CLASS,
        Kind::Constant => CompletionItemKind::CONSTANT,
        Kind::Interface | Kind::TypeAlias => CompletionItemKind::INTERFACE,
        Kind::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
        Kind::Enum => CompletionItemKind::ENUM,
        Kind::Import | Kind::Namespace => CompletionItemKind::MODULE,
        Kind::Variable | Kind::Parameter | Kind::Label => CompletionItemKind::VARIABLE,
    };
    let about = format!("{}{}", code(&summary(parsed, symbol)), comment(parsed, symbol));
    Suggestion { about, ..Suggestion::new(symbol.name, kind) }
}

/// Strings, comments and regular expressions; not what `${}` puts in.
fn is_in_text(parsed: &Parsed, offset: usize) -> bool {
    let from = offset.saturating_sub(1);
    let node = parsed.at(from..offset);
    let is_text = matches!(
        node.kind(),
        "comment"
            | "string"
            | "string_fragment"
            | "escape_sequence"
            | "regex"
            | "regex_pattern"
            | "template_string"
            | "jsx_text"
    );
    // Its quotes, which it ends with.
    let ends_here = node.end_byte() == offset && !matches!(node.kind(), "string_fragment" | "jsx_text");
    let is_line_comment = node.kind() == "comment" && parsed.of(node).starts_with("//");
    (is_text && (!ends_here || is_line_comment))
        || (matches!(node.kind(), "\"" | "'" | "`") && node.start_byte() == from && {
            // The first quote of a string that has nothing in it yet.
            node.parent().is_some_and(|string| string.start_byte() == from)
        })
}

/// What can follow a dot: first what the file says about the value before it,
/// then the names of all properties in the file.
fn members(parsed: &Parsed, dot: usize, caret: usize) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = owner(parsed, dot).map(|owner| own_members(parsed, owner)).unwrap_or_default();
    walk(parsed.root(), |node| {
        if matches!(node.kind(), "property_identifier" | "shorthand_property_identifier") && node.start_byte() != caret
        {
            let name = parsed.of(node);
            if !found.iter().any(|known| known.label == name) {
                found.push(Suggestion::new(name, CompletionItemKind::TEXT));
            }
        }
        true
    });
    found
}

/// The class, enumeration or object that is before a dot.
fn owner(parsed: &Parsed, dot: usize) -> Option<Node<'_>> {
    let value = parsed.at(parsed.text[..dot].trim_end().len().checked_sub(1)?..dot);
    if value.kind() == "this" {
        let around = std::iter::successors(value.parent(), |node| node.parent());
        return around.into_iter().find(|node| node.kind() == "class_body");
    }
    if value.kind() != "identifier" {
        return None;
    }
    let names = Names::of(parsed);
    let (_, symbol) = names.symbol_at(value.start_byte())?;
    let declaration = parsed.at(symbol.declaration.clone());
    match symbol.kind {
        Kind::Enum => declaration.child_by_field_name("body"),
        Kind::Constant | Kind::Variable => {
            let mut value = declaration.child_by_field_name("value")?;
            // `{ … } as const`
            while matches!(value.kind(), "as_expression" | "satisfies_expression" | "parenthesized_expression") {
                value = value.named_child(0)?;
            }
            (value.kind() == "object").then_some(value)
        }
        _ => None,
    }
}

fn own_members(parsed: &Parsed, owner: Node) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = Vec::new();
    for member in owner.named_children(&mut owner.walk()) {
        let name = member.child_by_field_name("name").or_else(|| member.child_by_field_name("key"));
        // A plain member of an enumeration, `{ a }`
        let name = name.unwrap_or(member);
        if !matches!(
            name.kind(),
            "property_identifier" | "private_property_identifier" | "shorthand_property_identifier"
        ) {
            continue;
        }
        let kind = match member.kind() {
            "method_definition" => CompletionItemKind::METHOD,
            "enum_assignment" => CompletionItemKind::ENUM_MEMBER,
            _ if owner.kind() == "enum_body" => CompletionItemKind::ENUM_MEMBER,
            _ => CompletionItemKind::PROPERTY,
        };
        let label = parsed.of(name);
        if label != "constructor" && !found.iter().any(|known| known.label == label) {
            let about = code(&until_body(parsed, member));
            found.push(Suggestion { about, ..Suggestion::new(label, kind) });
        }
    }
    found
}

pub fn about(parsed: &Parsed, offset: usize) -> Option<About> {
    let names = Names::of(parsed);
    let (range, symbol) = names.symbol_at(offset)?;
    let text = format!("{}{}", code(&summary(parsed, symbol)), comment(parsed, symbol));
    Some(About { range, text })
}

/// The name at a place, and where it is declared.
pub fn definition(parsed: &Parsed, offset: usize) -> Option<(Range<usize>, Range<usize>)> {
    let names = Names::of(parsed);
    if let Some((range, symbol)) = names.symbol_at(offset) {
        return Some((range, symbol.definitions[0].clone()));
    }
    // `this.name` and `Enum.name`
    let property = parsed.at(word(&parsed.text, offset, is_word));
    if !matches!(property.kind(), "property_identifier" | "private_property_identifier") {
        return None;
    }
    let dot = parsed.text[..property.start_byte()].trim_end().strip_suffix('.')?.len();
    let owner = owner(parsed, dot)?;
    let is_same = |member: &Node| {
        let name = member.child_by_field_name("name").or_else(|| member.child_by_field_name("key")).unwrap_or(*member);
        parsed.of(name) == parsed.of(property)
    };
    let member = owner.named_children(&mut owner.walk()).find(is_same)?;
    let name = member.child_by_field_name("name").or_else(|| member.child_by_field_name("key")).unwrap_or(member);
    Some((property.byte_range(), name.byte_range()))
}

/// A declaration without what it does.
fn summary(parsed: &Parsed, symbol: &Symbol) -> String {
    let node = parsed.at(symbol.declaration.clone());
    let text = until_body(parsed, node);
    match symbol.kind {
        Kind::Parameter => format!("(parameter) {text}"),
        Kind::Constant | Kind::Variable => {
            let word = node.parent().and_then(|statement| statement.child(0)).map_or("let", |word| word.kind());
            let word = if matches!(word, "const" | "let" | "var") { word } else { "let" };
            format!("{word} {text}")
        }
        Kind::TypeParameter => format!("(type parameter) {text}"),
        Kind::Label => format!("(label) {}", symbol.name),
        Kind::Import => {
            let around = std::iter::successors(Some(node), |node| node.parent());
            let statement = around.into_iter().find(|node| node.kind() == "import_statement");
            statement.map_or(text, |statement| cut(parsed.of(statement)))
        }
        _ => text,
    }
}

fn until_body(parsed: &Parsed, node: Node) -> String {
    let value = node.child_by_field_name("value").unwrap_or(node);
    let has_code = matches!(value.kind(), "arrow_function" | "function_expression" | "class") || value == node;
    let body = value.child_by_field_name("body").filter(|_| has_code);
    let end = body.map_or(node.end_byte(), |body| body.start_byte());
    cut(parsed.text[node.start_byte()..end].trim_end().trim_end_matches("=>").trim_end())
}

fn cut(text: &str) -> String {
    let mut lines = text.lines();
    let mut out = lines.by_ref().take(8).collect::<Vec<_>>().join("\n");
    let end = out.floor_char_boundary(MAX_SUMMARY);
    if end < out.len() || lines.next().is_some() {
        out.truncate(end);
        out.push_str(" …");
    }
    out
}

fn code(text: &str) -> String {
    format!("```typescript\n{text}\n```")
}

/// The comment of a declaration, `/** … */`, as Markdown.
fn comment(parsed: &Parsed, symbol: &Symbol) -> String {
    let mut node = parsed.at(symbol.declaration.clone());
    let is_part = |parent: &Node| {
        matches!(
            parent.kind(),
            "lexical_declaration" | "variable_declaration" | "export_statement" | "ambient_declaration"
        )
    };
    while let Some(parent) = node.parent().filter(is_part) {
        node = parent;
    }
    let before = node.prev_sibling().filter(|before| before.kind() == "comment").map(|before| parsed.of(before));
    let Some(text) = before.and_then(|text| text.strip_prefix("/**")?.strip_suffix("*/")) else { return String::new() };
    let mut out = String::new();
    for line in text.lines().map(|line| line.trim().trim_start_matches('*').trim_start()) {
        // Each tag on a line of its own.
        out += if line.starts_with('@') { "\n\n" } else { "\n" };
        match line.strip_prefix('@').and_then(|tag| tag.split_once(' ')) {
            Some((tag, rest)) => out += &format!("*@{tag}* {rest}"),
            None => out += line,
        }
    }
    format!("\n\n{}", out.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(marked: &str) -> (Parsed, usize) {
        let offset = marked.find('|').unwrap();
        (Parsed::new(marked.replacen('|', "", 1), "typescript").unwrap(), offset)
    }

    fn labels(marked: &str) -> Vec<String> {
        let (parsed, offset) = read(marked);
        let found = complete(&parsed, offset, true).map(|found| found.suggestions).unwrap_or_default();
        found.into_iter().map(|suggestion| suggestion.label).collect()
    }

    #[test]
    fn names_of_the_place_are_offered() {
        let found = labels("const one = 1;\nfunction two(three) {\n  t|\n}\n");
        assert_eq!(found[..3], ["three", "one", "two"]);
        assert!(found.contains(&"typeof".into()) && found.contains(&"console".into()));
        for marked in ["'a|'", "// a|", "/* a| */", "`a|`", "\"|\"", "a = 1|"] {
            assert!(labels(marked).is_empty(), "{marked}");
        }
        assert!(!labels("`${a|}`").is_empty());
        assert!(!labels("'a' + b|").is_empty());
    }

    #[test]
    fn a_dot_is_followed_by_what_the_file_knows() {
        assert_eq!(labels("const o = { a: 1, b() {} } as const; x.y; o.|")[..3], ["a", "b", "y"]);
        assert_eq!(labels("class A { size = 1; run() { this.| } }")[..2], ["size", "run"]);
        assert_eq!(labels("enum E { One, Two = 2 } E.|")[..2], ["One", "Two"]);
        assert!(labels("f(...|)").contains(&"console".into()));
    }

    #[test]
    fn a_name_tells_its_declaration() {
        let about = |marked: &str| {
            let (parsed, offset) = read(marked);
            about(&parsed, offset).map(|about| about.text)
        };
        let text = "/** Adds.\n * @param a one */\nexport function add(a: number): number { return a }\nad|d(1)";
        let expected = "```typescript\nfunction add(a: number): number\n```\n\nAdds.\n\n*@param* a one";
        assert_eq!(about(text).as_deref(), Some(expected));
        let text = "const f = (a: string) => { a }; f|";
        assert_eq!(about(text).as_deref(), Some("```typescript\nconst f = (a: string)\n```"));
        assert_eq!(about("import { b } from 'c'; b|").as_deref(), Some("```typescript\nimport { b } from 'c';\n```"));
        assert_eq!(about("un|known"), None);
    }

    #[test]
    fn a_definition_is_found() {
        let target = |marked: &str| {
            let (parsed, offset) = read(marked);
            definition(&parsed, offset).map(|(_, target)| target.start)
        };
        assert_eq!(target("let a; { a| }"), Some(4));
        assert_eq!(target("class A { x = 1; f() { this.x| } }"), Some(10));
        assert_eq!(target("o.x|"), None);
    }
}
