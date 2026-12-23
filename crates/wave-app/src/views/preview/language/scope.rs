//! Names in JavaScript and TypeScript: which declaration each of them means.
//!
//! This follows the language's rules for scopes within one file: hoisting,
//! blocks, parameters, destructuring, imports, and types beside values. What
//! an expression evaluates to is not known here, so nothing is said about the
//! properties of a value, except where the file itself writes them down.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use tree_sitter::Node;

use super::syntax::Parsed;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Function,
    Class,
    Constant,
    Variable,
    Parameter,
    Import,
    Interface,
    TypeAlias,
    TypeParameter,
    Enum,
    Namespace,
    Label,
}

impl Kind {
    /// Whether it is there when the program runs, for the types, or both.
    fn spaces(self) -> u8 {
        match self {
            Self::Interface | Self::TypeAlias | Self::TypeParameter => TYPE,
            Self::Class | Self::Import | Self::Enum | Self::Namespace => VALUE | TYPE,
            Self::Label => LABEL,
            _ => VALUE,
        }
    }
}

const VALUE: u8 = 1;
const TYPE: u8 = 2;
const LABEL: u8 = 4;

/// How a name is written, which matters when it gets another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Plain,
    /// `{ a }`, which is `{ a: a }`.
    Property,
    /// `import { a }`, which is `import { a as a }`.
    Import,
    Export,
}

#[derive(Debug)]
struct Mention {
    range: Range<usize>,
    scope: usize,
    spaces: u8,
    form: Form,
    symbol: Option<usize>,
}

#[derive(Debug)]
pub struct Symbol<'a> {
    pub name: &'a str,
    pub kind: Kind,
    /// Of the name in its declarations.
    pub definitions: Vec<Range<usize>>,
    /// The whole of the first declaration.
    pub declaration: Range<usize>,
    scope: usize,
}

struct Scope<'a> {
    parent: Option<usize>,
    range: Range<usize>,
    /// `var` goes up to one of these.
    is_function: bool,
    symbols: HashMap<&'a str, Vec<usize>>,
}

pub struct Names<'a> {
    parsed: &'a Parsed,
    scopes: Vec<Scope<'a>>,
    symbols: Vec<Symbol<'a>>,
    /// In the order of the text.
    mentions: Vec<Mention>,
}

impl<'a> Names<'a> {
    pub fn of(parsed: &'a Parsed) -> Self {
        let whole = Scope { parent: None, range: 0..parsed.text.len(), is_function: true, symbols: HashMap::new() };
        let mut names = Self { parsed, scopes: vec![whole], symbols: Vec::new(), mentions: Vec::new() };
        // Not by recursion: a long sum is as deep as it has parts.
        // And a node looks for its parent from the root on, so that it is told.
        let mut open = vec![(parsed.root(), None, 0)];
        while let Some((node, parent, outer)) = open.pop() {
            let mut inner = outer;
            if let Some(is_function) = opens_scope(node, parent) {
                let scope =
                    Scope { parent: Some(outer), range: node.byte_range(), is_function, symbols: HashMap::new() };
                names.scopes.push(scope);
                inner = names.scopes.len() - 1;
            }
            names.declare(node, parent, outer, inner);
            names.mention(node, parent, inner);
            let children: Vec<Node> = node.children(&mut node.walk()).collect();
            open.extend(children.into_iter().rev().map(|child| (child, Some(node), inner)));
        }
        names.resolve();
        names
    }

    fn declare(&mut self, node: Node<'a>, parent: Option<Node>, outer: usize, inner: usize) {
        let named = |field: &str| node.child_by_field_name(field);
        match node.kind() {
            "variable_declarator" => {
                let Some((pattern, statement)) = named("name").zip(parent) else { return };
                let is_var = statement.kind() == "variable_declaration";
                let kind = if statement.child(0).is_some_and(|word| word.kind() == "const") {
                    Kind::Constant
                } else {
                    Kind::Variable
                };
                let scope = if is_var { self.function_around(outer) } else { outer };
                self.bind(pattern, kind, scope, node);
            }
            "for_in_statement" => {
                let Some((kind, left)) = named("kind").zip(named("left")) else { return };
                let scope = if kind.kind() == "var" { self.function_around(outer) } else { inner };
                let kind = if kind.kind() == "const" { Kind::Constant } else { Kind::Variable };
                self.bind(left, kind, scope, left);
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                self.name(named("name"), Kind::Function, outer, node);
            }
            "function_expression" | "generator_function" => self.name(named("name"), Kind::Function, inner, node),
            "class_declaration" | "abstract_class_declaration" => self.name(named("name"), Kind::Class, outer, node),
            "class" => self.name(named("name"), Kind::Class, inner, node),
            "formal_parameters" => {
                for parameter in node.named_children(&mut node.walk()) {
                    self.bind(parameter, Kind::Parameter, outer, parameter);
                }
            }
            "arrow_function" => {
                if let Some(parameter) = named("parameter") {
                    self.bind(parameter, Kind::Parameter, inner, parameter);
                }
            }
            "catch_clause" => {
                if let Some(parameter) = named("parameter") {
                    self.bind(parameter, Kind::Variable, inner, parameter);
                }
            }
            "index_signature" => self.name(named("name"), Kind::Parameter, inner, node),
            "import_specifier" => self.name(named("alias").or(named("name")), Kind::Import, outer, node),
            "import_clause" | "namespace_import" | "import_require_clause" => {
                let name = node.named_children(&mut node.walk()).find(|child| child.kind() == "identifier");
                self.name(name, Kind::Import, outer, node);
            }
            "import_alias" => self.name(node.named_child(0), Kind::Import, outer, node),
            "interface_declaration" => self.name(named("name"), Kind::Interface, outer, node),
            "type_alias_declaration" => self.name(named("name"), Kind::TypeAlias, outer, node),
            "enum_declaration" => self.name(named("name"), Kind::Enum, outer, node),
            "internal_module" | "module" => self.name(named("name"), Kind::Namespace, outer, node),
            "type_parameter" | "mapped_type_clause" => self.name(named("name"), Kind::TypeParameter, outer, node),
            "infer_type" => self.name(node.named_child(0), Kind::TypeParameter, outer, node),
            "labeled_statement" => self.name(named("label"), Kind::Label, inner, node),
            _ => {}
        }
    }

    fn function_around(&self, mut scope: usize) -> usize {
        while !self.scopes[scope].is_function {
            scope = self.scopes[scope].parent.unwrap_or_default();
        }
        scope
    }

    fn name(&mut self, name: Option<Node<'a>>, kind: Kind, scope: usize, declaration: Node) {
        let name = name.filter(|name| matches!(name.kind(), "identifier" | "type_identifier" | "statement_identifier"));
        if let Some(name) = name {
            self.add(name, kind, scope, declaration);
        }
    }

    /// Declares every name in a pattern.
    fn bind(&mut self, pattern: Node<'a>, kind: Kind, scope: usize, declaration: Node) {
        let mut open = vec![pattern];
        while let Some(node) = open.pop() {
            match node.kind() {
                "identifier" | "shorthand_property_identifier_pattern" => self.add(node, kind, scope, declaration),
                "object_pattern" | "array_pattern" | "rest_pattern" => {
                    let parts: Vec<Node> = node.named_children(&mut node.walk()).collect();
                    open.extend(parts.into_iter().rev());
                }
                "pair_pattern" => open.extend(node.child_by_field_name("value")),
                "assignment_pattern" | "object_assignment_pattern" => open.extend(node.child_by_field_name("left")),
                "required_parameter" | "optional_parameter" => open.extend(node.child_by_field_name("pattern")),
                _ => {}
            }
        }
    }

    fn add(&mut self, name: Node<'a>, kind: Kind, scope: usize, declaration: Node) {
        let (range, name) = (name.byte_range(), self.parsed.of(name));
        let same_name = self.scopes[scope].symbols.entry(name).or_default();
        // Overloads, interfaces in parts, `var` once more.
        let known = same_name.iter().find(|symbol| self.symbols[**symbol].kind.spaces() & kind.spaces() != 0);
        if let Some(symbol) = known {
            return self.symbols[*symbol].definitions.push(range);
        }
        same_name.push(self.symbols.len());
        let declaration = declaration.byte_range();
        self.symbols.push(Symbol { name, kind, definitions: vec![range], declaration, scope });
    }

    fn mention(&mut self, node: Node, parent: Option<Node>, scope: usize) {
        let parent_kind = parent.map_or("", |parent| parent.kind());
        let is_field = |field: &str| parent.and_then(|parent| parent.child_by_field_name(field)) == Some(node);
        let has_alias = || parent.is_some_and(|parent| parent.child_by_field_name("alias").is_some());
        let (spaces, form) = match (node.kind(), parent_kind) {
            // The name in the other module.
            ("identifier", "import_specifier") if has_alias() && is_field("name") => return,
            ("identifier", "import_specifier") if !has_alias() => (VALUE | TYPE, Form::Import),
            ("identifier", "namespace_export") => return,
            ("identifier", "export_specifier") => {
                let clause = parent.and_then(|parent| parent.parent()).and_then(|clause| clause.parent());
                let is_elsewhere = clause.is_some_and(|statement| statement.child_by_field_name("source").is_some());
                if is_elsewhere || (has_alias() && is_field("alias")) {
                    return;
                }
                (VALUE | TYPE, if has_alias() { Form::Plain } else { Form::Export })
            }
            ("identifier", "export_statement" | "nested_type_identifier" | "import_alias") => {
                (VALUE | TYPE, Form::Plain)
            }
            ("identifier", _) => (VALUE, Form::Plain),
            ("shorthand_property_identifier" | "shorthand_property_identifier_pattern", _) => (VALUE, Form::Property),
            ("type_identifier", "nested_type_identifier") => return,
            ("type_identifier", _) => (TYPE, Form::Plain),
            ("statement_identifier", _) => (LABEL, Form::Plain),
            _ => return,
        };
        self.mentions.push(Mention { range: node.byte_range(), scope, spaces, form, symbol: None });
    }

    fn resolve(&mut self) {
        let defined: HashMap<usize, usize> = self
            .symbols
            .iter()
            .enumerate()
            .flat_map(|(at, symbol)| symbol.definitions.iter().map(move |range| (range.start, at)))
            .collect();
        for at in 0..self.mentions.len() {
            let mention = &self.mentions[at];
            let name = &self.parsed.text[mention.range.clone()];
            let found = defined.get(&mention.range.start).copied();
            self.mentions[at].symbol = found.or_else(|| self.look_up(name, mention.scope, mention.spaces));
        }
    }

    fn look_up(&self, name: &str, scope: usize, spaces: u8) -> Option<usize> {
        self.scopes_from(scope).find_map(|scope| {
            let symbols = self.scopes[scope].symbols.get(name)?;
            symbols.iter().copied().find(|symbol| self.symbols[*symbol].kind.spaces() & spaces != 0)
        })
    }

    fn scopes_from(&self, scope: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(scope), |scope| self.scopes[*scope].parent)
    }

    fn mention_at(&self, offset: usize) -> Option<&Mention> {
        let after = self.mentions.partition_point(|mention| mention.range.start <= offset);
        // The one that starts here, or else that ends here.
        self.mentions[..after].last().filter(|mention| offset <= mention.range.end)
    }

    /// The name at a place, and what it means.
    pub fn symbol_at(&self, offset: usize) -> Option<(Range<usize>, &Symbol<'a>)> {
        let mention = self.mention_at(offset)?;
        Some((mention.range.clone(), &self.symbols[mention.symbol?]))
    }

    /// Everywhere the name at a place means the same. Names that this file
    /// does not declare are the same if they are written the same.
    pub fn occurrences(&self, offset: usize) -> Vec<Range<usize>> {
        let Some(own) = self.mention_at(offset) else { return Vec::new() };
        let text = |mention: &Mention| &self.parsed.text[mention.range.clone()];
        let is_same = |other: &&Mention| match own.symbol {
            Some(_) => other.symbol == own.symbol,
            None => other.symbol.is_none() && text(other) == text(own),
        };
        self.mentions.iter().filter(is_same).map(|mention| mention.range.clone()).collect()
    }

    /// What can be used at a place, the nearest first.
    pub fn visible(&self, offset: usize) -> Vec<&Symbol<'a>> {
        // Scopes come before those inside of them.
        let is_around = |scope: &Scope| scope.range.start < offset && offset <= scope.range.end;
        let innermost = self.scopes.iter().rposition(is_around).unwrap_or_default();
        let mut seen = HashSet::new();
        let mut visible = Vec::new();
        for scope in self.scopes_from(innermost) {
            let mut own: Vec<&Symbol> =
                self.scopes[scope].symbols.values().flatten().map(|symbol| &self.symbols[*symbol]).collect();
            own.sort_by_key(|symbol| symbol.definitions[0].start);
            // What is typed right now declares nothing yet.
            own.retain(|symbol| symbol.definitions.iter().any(|name| !(name.start..=name.end).contains(&offset)));
            visible.extend(own.into_iter().filter(|symbol| seen.insert((symbol.name, symbol.kind.spaces()))));
        }
        visible
    }

    /// The changes that give the name at a place another one, without changing
    /// what the program does, or why that cannot be.
    pub fn rename(&self, offset: usize, new: &str) -> Result<Vec<(Range<usize>, String)>, String> {
        let own = self.mention_at(offset).ok_or("There is no name here that can be changed.")?;
        let old = &self.parsed.text[own.range.clone()];
        let index = own.symbol.ok_or_else(|| format!("“{old}” is not declared in this file."))?;
        if new == old {
            return Ok(Vec::new());
        }
        let symbol = &self.symbols[index];
        let clash = Err(format!("“{new}” already means something else here."));
        let same: Vec<&Mention> = self.mentions.iter().filter(|mention| mention.symbol == Some(index)).collect();
        for mention in &same {
            // A declaration between the name and its own would take it over.
            let mut between = self.scopes_from(mention.scope).take_while(|scope| *scope != symbol.scope);
            let takes_over = |scope: usize| self.scopes[scope].symbols.contains_key(new);
            if between.any(takes_over) || takes_over(symbol.scope) {
                return clash;
            }
        }
        // And the other way round: names from further out, used in here.
        let is_inside = |mention: &&Mention| self.scopes_from(mention.scope).any(|scope| scope == symbol.scope);
        let mut inside = self.mentions.iter().filter(is_inside);
        if inside.any(|mention| &self.parsed.text[mention.range.clone()] == new) {
            return clash;
        }
        let is_definition = |mention: &Mention| symbol.definitions.contains(&mention.range);
        let edit = |mention: &&Mention| {
            let text = match mention.form {
                Form::Property => format!("{old}: {new}"),
                Form::Import if is_definition(mention) => format!("{old} as {new}"),
                Form::Export => format!("{new} as {old}"),
                _ => new.to_string(),
            };
            (mention.range.clone(), text)
        };
        Ok(same.iter().map(edit).collect())
    }
}

/// Whether a node has names of its own, and whether `var` stays in it.
fn opens_scope(node: Node, parent: Option<Node>) -> Option<bool> {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "function_expression"
        | "generator_function"
        | "arrow_function"
        | "method_definition"
        | "function_signature"
        | "method_signature"
        | "abstract_method_signature"
        | "call_signature"
        | "construct_signature"
        | "function_type"
        | "constructor_type"
        | "class_static_block"
        | "internal_module"
        | "module" => Some(true),
        // The keywords are called the same.
        "class" if node.is_named() => Some(false),
        "class_declaration"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "for_statement"
        | "for_in_statement"
        | "catch_clause"
        | "switch_body"
        | "index_signature"
        | "object_type"
        | "conditional_type"
        | "labeled_statement" => Some(false),
        // The names of a function and of its body are in one scope.
        "statement_block" => {
            let of_function = parent.is_some_and(|parent| opens_scope(parent, None) == Some(true));
            (!of_function).then_some(false)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text and place of `|`.
    fn read(marked: &str) -> (Parsed, usize) {
        let offset = marked.find('|').unwrap();
        (Parsed::new(marked.replacen('|', "", 1), "tsx").unwrap(), offset)
    }

    fn renamed(marked: &str, new: &str) -> Result<String, String> {
        let (parsed, offset) = read(marked);
        let mut text = parsed.text.clone();
        for (range, new) in Names::of(&parsed).rename(offset, new)?.into_iter().rev() {
            text.replace_range(range, &new);
        }
        Ok(text)
    }

    #[test]
    fn a_name_changes_only_where_it_means_the_same() {
        for (from, to) in [
            ("let |a = 1; { let a = 2; a } a", "let x = 1; { let a = 2; a } x"),
            ("let a = 1; { let a = 2; |a } a", "let a = 1; { let x = 2; x } a"),
            ("function f(|a, b = a) { return a + o.a } a", "function f(x, b = x) { return x + o.a } a"),
            ("f(); function |f() { f() }", "x(); function x() { x() }"),
            ("{ var |a } a", "{ var x } x"),
            ("const |a = 1, b = { a, c: a }", "const x = 1, b = { a: x, c: x }"),
            ("const { |a, b: [c = a] } = o; a", "const { a: x, b: [c = x] } = o; x"),
            ("import { |a } from 'a'; a()", "import { a as x } from 'a'; x()"),
            ("import { a as |b } from 'a'; b()", "import { a as x } from 'a'; x()"),
            ("const |a = 1; export { a }", "const x = 1; export { x as a }"),
            ("for (const |a of a.b) a; a", "for (const x of x.b) x; a"),
            ("try {} catch (|a) { a } a", "try {} catch (x) { x } a"),
            ("const f = |a => a; a", "const f = x => x; a"),
            ("interface |A { a: A } const A = 1; A", "interface x { a: x } const A = 1; A"),
            ("function f<|T>(a: T): T { let T }", "function f<x>(a: x): x { let T }"),
            ("class |A {} let a: A = new A()", "class x {} let a: x = new x()"),
            ("const |C = 1; <C a={C}>C</C>", "const x = 1; <x a={x}>C</x>"),
            ("|a: for (;;) { let a; break a }", "x: for (;;) { let a; break x }"),
            ("let a = 1; ({ |a } = o)", "let x = 1; ({ a: x } = o)"),
        ] {
            assert_eq!(renamed(from, "x").as_deref(), Ok(to), "from {from}");
        }
    }

    #[test]
    fn a_name_that_would_change_the_meaning_is_refused() {
        for marked in ["let |a, x", "let |a; { let x; a }", "{ let |a; x }", "|a", "o.|a"] {
            assert!(renamed(marked, "x").is_err(), "{marked}");
        }
    }

    #[test]
    fn what_can_be_seen_depends_on_the_place() {
        let (parsed, offset) = read("import z from 'z'; function f(a) { let b; { let c } | } let d; { let e }");
        let names = Names::of(&parsed);
        let visible: Vec<&str> = names.visible(offset).iter().map(|symbol| symbol.name).collect();
        assert_eq!(visible, ["a", "b", "z", "f", "d"]);
        let (range, symbol) = names.symbol_at(7).unwrap();
        assert_eq!((range, symbol.kind), (7..8, Kind::Import));
    }

    #[test]
    fn a_long_sum_is_no_problem() {
        let text = format!("a{}", " + a".repeat(50_000));
        let parsed = Parsed::new(text, "javascript").unwrap();
        assert_eq!(Names::of(&parsed).occurrences(0).len(), 50_001);
    }
}
