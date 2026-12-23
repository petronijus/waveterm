//! Syntax trees, kept between two looks at a text so that the next one reads
//! only what changed.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};
use parking_lot::Mutex;
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

pub struct Parsed {
    pub text: String,
    pub tree: Tree,
}

impl Parsed {
    pub fn new(text: String, language: &str) -> Option<Self> {
        let tree = parser(language)?.parse(&text, None)?;
        Some(Self { text, tree })
    }

    pub fn root(&self) -> Node<'_> {
        self.tree.root_node()
    }

    pub fn of(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    /// The smallest node around a range.
    pub fn at(&self, range: Range<usize>) -> Node<'_> {
        self.root().descendant_for_byte_range(range.start, range.end).unwrap_or(self.root())
    }
}

fn parser(language: &str) -> Option<Parser> {
    let grammar = LanguageRegistry::singleton().language(language)?.language?;
    let mut parser = Parser::new();
    parser.set_language(&grammar).ok()?;
    Some(parser)
}

pub struct Parses {
    language: &'static str,
    last: Mutex<Option<Arc<Parsed>>>,
}

impl Parses {
    pub fn new(language: &'static str) -> Self {
        Self { language, last: Mutex::new(None) }
    }

    /// None for a language without a grammar. On a thread that may wait.
    pub fn get(&self, text: &str) -> Option<Arc<Parsed>> {
        let mut last = self.last.lock();
        if let Some(last) = last.as_ref().filter(|last| last.text == text) {
            return Some(Arc::clone(last));
        }
        let old = last.take().map(|last| {
            let mut tree = last.tree.clone();
            tree.edit(&difference(&last.text, text));
            tree
        });
        let tree = parser(self.language)?.parse(text, old.as_ref())?;
        let parsed = Arc::new(Parsed { text: text.into(), tree });
        *last = Some(Arc::clone(&parsed));
        Some(parsed)
    }

    /// Frees the memory while nobody edits.
    pub fn forget(&self) {
        if let Some(mut last) = self.last.try_lock() {
            *last = None;
        }
    }
}

/// The one edit that makes `new` of `old`.
fn difference(old: &str, new: &str) -> InputEdit {
    let limit = old.len().min(new.len());
    let same = |(a, b): &(u8, u8)| a == b;
    let start = old.bytes().zip(new.bytes()).take_while(same).count();
    let start = new.floor_char_boundary(old.floor_char_boundary(start));
    let end = old.bytes().rev().zip(new.bytes().rev()).take(limit - start).take_while(same).count();
    let mut end = end;
    while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
        end -= 1;
    }
    let (old_end, new_end) = (old.len() - end, new.len() - end);
    InputEdit {
        start_byte: start,
        old_end_byte: old_end,
        new_end_byte: new_end,
        start_position: point(old, start),
        old_end_position: point(old, old_end),
        new_end_position: point(new, new_end),
    }
}

fn point(text: &str, offset: usize) -> Point {
    let before = &text.as_bytes()[..offset];
    let line = before.iter().rposition(|byte| *byte == b'\n').map_or(0, |end| end + 1);
    Point::new(before.iter().filter(|byte| **byte == b'\n').count(), offset - line)
}

/// Every node, parents before their children, as long as `enter` lets it in.
pub fn walk<'a>(root: Node<'a>, mut enter: impl FnMut(Node<'a>) -> bool) {
    let mut cursor = root.walk();
    loop {
        let goes_in = enter(cursor.node()) && cursor.goto_first_child();
        while !goes_in && !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// The grammars that GPUI Kit does not have. Their own queries only colour
/// what they add to CSS, and use names the kit has no colours for.
pub fn register_style_sheets() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for (name, language, highlights) in [
            ("scss", tree_sitter_scss::language(), concat!(include_str!("style.scm"), include_str!("scss.scm"))),
            ("less", tree_sitter_less::language(), concat!(include_str!("style.scm"), include_str!("less.scm"))),
        ] {
            registry.register(name, &GrammarConfig::new(name, language, Vec::new(), highlights, "", ""));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_tree_is_like_a_new_one() {
        let parses = Parses::new("javascript");
        let mut text = String::from("const a = 'ž';\nfunction f() { return a }\n");
        for (at, new) in [(0, "let ř = 1;\n"), (3, "ž"), (30, " + 2"), (0, "")] {
            let at = text.floor_char_boundary(at);
            text.insert_str(at, new);
            let next = parses.get(&text).unwrap();
            assert_eq!(next.root().to_sexp(), Parsed::new(text.clone(), "javascript").unwrap().root().to_sexp());
        }
        assert!(Parses::new("text").get("a").is_none());
    }

    #[test]
    fn a_difference_keeps_to_whole_characters() {
        let edit = difference("aěb", "ařb");
        assert_eq!((edit.start_byte, edit.old_end_byte, edit.new_end_byte), (1, 3, 3));
        let edit = difference("aaa", "aa");
        assert_eq!((edit.start_byte, edit.old_end_byte, edit.new_end_byte), (2, 3, 2));
    }

    /// The colours come from queries, which fail as a whole without a word.
    #[test]
    fn style_sheets_have_their_grammars() {
        register_style_sheets();
        for (name, text) in [
            (
                "scss",
                "$a: 1px;\n// b\n@mixin m($x: 2) { &:hover { width: $x } }\n.a { @include m(1); .b & { top: $a } }\n",
            ),
            ("less", "@a: 1px;\n// b\n.m(@x) { width: @x }\n.a { .m(1px); &:hover { top: @a } }\n"),
        ] {
            let config = LanguageRegistry::singleton().language(name).unwrap();
            let query = tree_sitter::Query::new(&config.language.unwrap(), &config.highlights);
            assert!(query.is_ok(), "{name}: {:?}", query.err());
            let parsed = Parsed::new(text.into(), name).unwrap();
            assert!(!parsed.root().has_error(), "{name}: {}", parsed.root().to_sexp());
        }
    }
}
