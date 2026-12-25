//! The symbols of a file: what it declares, in the order of the text.

use std::ops::Range;

use tree_sitter::Node;

use super::sheet::{End, Sheet, Syntax};
use super::syntax::{Parsed, walk};

/// More of them nobody reads.
pub const MAX_SYMBOLS: usize = 5000;

#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub name: String,
    /// What it is, in a word.
    pub detail: &'static str,
    /// In how many others it is.
    pub depth: usize,
    /// Of its name.
    pub range: Range<usize>,
}

/// From a syntax tree.
pub fn of_tree(parsed: &Parsed) -> Vec<Spot> {
    let mut found: Vec<Spot> = Vec::new();
    // Where those end that the walk is in.
    let mut around: Vec<usize> = Vec::new();
    walk(parsed.root(), |node| {
        around.retain(|end| node.start_byte() < *end);
        if let Some((name, detail)) = declared(parsed, node) {
            let text = parsed.of(name).trim_matches(['"', '\'']);
            found.push(Spot { name: text.into(), detail, depth: around.len(), range: name.byte_range() });
            around.push(node.end_byte());
        }
        found.len() < MAX_SYMBOLS
    });
    found
}

/// The name that a node declares, and as what.
fn declared<'a>(parsed: &Parsed, node: Node<'a>) -> Option<(Node<'a>, &'static str)> {
    let named = |field: &str| node.child_by_field_name(field);
    match node.kind() {
        "variable_declarator" => {
            let name = named("name").filter(|name| name.kind() == "identifier")?;
            let is_constant = node.parent()?.child(0).is_some_and(|word| parsed.of(word) == "const");
            Some((name, if is_constant { "constant" } else { "variable" }))
        }
        "public_field_definition" | "field_definition" | "property_signature" => {
            Some((named("name").or_else(|| named("property"))?, "property"))
        }
        // Of an object in a script, or an entry of JSON.
        "pair" | "block_mapping_pair" => {
            let key = named("key")?;
            match named("value").map_or("", |value| value.kind()) {
                "arrow_function" | "function_expression" | "generator_function" => Some((key, "method")),
                _ if matches!(key.kind(), "property_identifier" | "computed_property_name") => None,
                _ if key.kind() == "string" && parsed.root().kind() == "program" => None,
                "object" | "block_node" => Some((key, "object")),
                "array" => Some((key, "list")),
                _ => Some((key, "value")),
            }
        }
        "impl_item" => Some((named("type")?, "implementation")),
        "internal_module" => Some((named("name")?, "module")),
        "enum_variant" | "enum_assignment" | "enum_constant" => Some((named("name")?, "member")),
        kind => {
            let (words, last) = kind.rsplit_once('_').unwrap_or((kind, "definition"));
            let declares = match last {
                "declaration" | "definition" | "item" | "spec" | "signature" => true,
                // `struct a b;` only uses it.
                "specifier" => named("body").is_some(),
                "method" => words == "singleton",
                _ => false,
            };
            let detail = kind.split('_').find_map(kind_of).filter(|_| declares)?;
            Some((named("name")?, detail))
        }
    }
}

fn kind_of(word: &str) -> Option<&'static str> {
    Some(match word {
        "function" => "function",
        "method" => "method",
        "constructor" => "constructor",
        "class" => "class",
        "struct" => "struct",
        "enum" => "enum",
        "trait" => "trait",
        "interface" => "interface",
        "type" => "type",
        "const" => "constant",
        "static" => "variable",
        "macro" => "macro",
        "mod" | "module" | "namespace" => "module",
        _ => return None,
    })
}

pub fn of_sheet(text: &str, syntax: Syntax) -> Vec<Spot> {
    let sheet = Sheet::new(text, syntax);
    // A block comes after the one that it is in.
    let mut depths: Vec<usize> = Vec::with_capacity(sheet.blocks.len());
    for block in &sheet.blocks {
        depths.push(block.parent.map_or(0, |parent| depths[parent] + 1));
    }
    let entry = |statement: &super::sheet::Statement| {
        let depth = statement.block.map_or(0, |block| depths[block] + 1);
        let entry = |range: Range<usize>, detail| {
            let name = text[range.clone()].split_whitespace().collect::<Vec<_>>().join(" ");
            Some(Spot { name, detail, depth, range })
        };
        if let Some((name, _)) = sheet.declaration(statement) {
            let is_variable = text[name.clone()].starts_with(['$', '@']) || text[name.clone()].starts_with("--");
            return entry(name, "variable").filter(|_| is_variable);
        }
        let is_rule = sheet.rule(&text[statement.range.clone()]).is_some();
        let has_block = matches!(statement.end, End::Block(_)) && !statement.range.is_empty();
        entry(statement.range.clone(), if is_rule { "rule" } else { "selector" }).filter(|_| has_block)
    };
    sheet.statements.iter().filter_map(entry).filter(|entry| entry.name != "{").take(MAX_SYMBOLS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::preview::language::{Language, register_style_sheets};

    fn outline(name: &'static str, path: &str, text: &str) -> Vec<String> {
        register_style_sheets();
        let entries = Language::new(name, path, None).outline(text);
        for entry in &entries {
            assert!(text.get(entry.range.clone()).is_some());
        }
        let line = |entry: &Spot| format!("{}{} {}", "  ".repeat(entry.depth), entry.detail, entry.name);
        entries.iter().map(line).collect()
    }

    #[test]
    fn a_script_has_what_it_declares() {
        let text = "import x from 'y';\nconst a = 1, { b } = c;\nexport default class C extends D {\n  n = 1;\n  \
                    m(p) { let q; }\n}\nconst f = async () => { function g() {} };\n\
                    export const o = { k: 1, 'l': 2, h() {}, i: () => 1 };\n";
        let expected = [
            "constant a",
            "class C",
            "  property n",
            "  method m",
            "    variable q",
            "constant f",
            "  function g",
            "constant o",
            "  method h",
            "  method i",
        ];
        assert_eq!(outline("javascript", "a.js", text), expected);
        let text = "interface I { a: string; b(): void }\ntype T<X> = I | X;\nenum E { One = 1 }\n\
                    declare function f(a: T<I>): void;\nabstract class A { private z?: E }\nnamespace N { let v }\n";
        let expected = [
            "interface I",
            "  property a",
            "  method b",
            "type T",
            "enum E",
            "  member One",
            "function f",
            "class A",
            "  property z",
            "module N",
            "  variable v",
        ];
        assert_eq!(outline("typescript", "a.ts", text), expected);
    }

    #[test]
    fn a_style_sheet_has_its_rules() {
        let text = "$a: 1px;\n@media (x) {\n  .b,\n  .c > d { color: red; --e: 1; &:hover { top: 0 } }\n}\n";
        let expected =
            ["variable $a", "rule @media (x)", "  selector .b, .c > d", "    variable --e", "    selector &:hover"];
        assert_eq!(outline("scss", "a.scss", text), expected);
    }

    #[test]
    fn markup_and_data_have_their_parts() {
        let text = "<main id=\"a\"><br><p class=\"b  c\">x</p></main><p>y";
        assert_eq!(outline("html", "a.html", text), ["element main#a", "  element br", "  element p.b.c", "element p"]);
        let text = "{ \"a\": { \"b\": [ { \"c\": 1 } ] }, \"d\": null }";
        assert_eq!(outline("json", "a.json", text), ["object a", "  list b", "    value c", "value d"]);
        assert_eq!(outline("yaml", "a.yaml", "a:\n  b: 1\nc: 2\n"), ["object a", "  value b", "value c"]);
    }

    #[test]
    fn other_languages_have_theirs() {
        let text = "mod m { struct S { f: u8 } }\nimpl S { fn g(&self) { h(); } }\nenum E { V }\nconst C: u8 = 1;\n";
        let expected =
            ["module m", "  struct S", "implementation S", "  function g", "enum E", "  member V", "constant C"];
        assert_eq!(outline("rust", "a.rs", text), expected);
        assert_eq!(outline("python", "a.py", "class A:\n    def b(self):\n        c()\n"), ["class A", "  function b"]);
        assert!(outline("text", "a.txt", "class A").is_empty());
    }
}
