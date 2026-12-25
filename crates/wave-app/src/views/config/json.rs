//! JSON as somebody types it: where everything is, what is wrong with it, and
//! what one of Wave's schemas (`schema/*.json`) knows about a place in it.
//!
//! The schemas are generated from Go types and use a small part of JSON
//! Schema: `type`, `enum`, `anyOf`, `$ref` into `$defs`, `properties`,
//! `additionalProperties`, `required`, `items` and `description`. That part is
//! what [`Schema`] knows.

use std::collections::HashSet;
use std::ops::Range;

use serde_json::Value;

/// How deep brackets may nest. Hardly a file comes near it; one that is only
/// brackets must not end the app.
const DEPTH_LIMIT: usize = 200;

/// Which JSON a file is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Strict,
    /// With comments, and commas after the last entries, as many tools read
    /// their configuration.
    Comments,
    /// <https://json5.org>
    Json5,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub range: Range<usize>,
    pub message: String,
    /// Otherwise it is JSON, but not what the schema says.
    pub is_syntax: bool,
}

#[derive(Debug)]
pub struct Node {
    range: Range<usize>,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Object(Vec<Member>),
    Array(Vec<Node>),
    Text,
    Number,
    Bool,
    Null,
    /// Something that is no value; the parser has said so.
    Broken,
}

impl Kind {
    fn name(&self) -> &'static str {
        match self {
            Self::Object(_) => "object",
            Self::Array(_) => "array",
            Self::Text => "string",
            Self::Number => "number",
            Self::Bool => "boolean",
            Self::Null => "null",
            Self::Broken => "",
        }
    }
}

#[derive(Debug)]
struct Member {
    key: String,
    key_range: Range<usize>,
    value: Option<Node>,
}

pub struct Document<'a> {
    text: &'a str,
    root: Option<Node>,
    problems: Vec<Problem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step<'a> {
    Key(&'a str),
    Item,
}

impl<'a> Document<'a> {
    pub fn parse(text: &'a str) -> Self {
        Self::parse_as(text, Dialect::Strict)
    }

    pub fn parse_as(text: &'a str, dialect: Dialect) -> Self {
        let mut parser = Parser { text, at: 0, depth: 0, dialect, problems: Vec::new() };
        parser.space();
        let root = (parser.at < text.len()).then(|| parser.value());
        parser.space();
        if parser.at < text.len() && parser.problems.is_empty() {
            parser.problem(parser.at..text.len(), "nothing may follow the end of the document");
        }
        Self { text, root, problems: parser.problems }
    }

    /// The first thing that keeps the text from being JSON.
    pub fn syntax_error(&self) -> Option<&Problem> {
        self.problems.first()
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// Keys that an object has twice; of their values only the last one counts.
    pub fn repeated_keys(&self) -> Vec<Problem> {
        let mut found = Vec::new();
        let mut open: Vec<&Node> = self.root.iter().collect();
        while let Some(node) = open.pop() {
            match &node.kind {
                Kind::Object(members) => {
                    let mut seen = HashSet::new();
                    for member in members {
                        if !seen.insert(&member.key) {
                            let message = format!("“{}” is here twice", member.key);
                            found.push(Problem { range: member.key_range.clone(), message, is_syntax: false });
                        }
                    }
                    open.extend(members.iter().filter_map(|member| member.value.as_ref()));
                }
                Kind::Array(items) => open.extend(items),
                _ => {}
            }
        }
        found.sort_by_key(|problem| problem.range.start);
        found
    }

    /// Without a schema the entries of a list tell each other what they have:
    /// the keys that the others have too, but not this one.
    pub fn keys_of_siblings(&self, offset: usize) -> Option<Completions> {
        let place = Place::of(self.text, offset).filter(|place| place.value_of.is_none())?;
        let (path, members) = self.object_at(place.range.start)?;
        let mut keys: Vec<&str> = Vec::new();
        self.collect_keys(self.root.as_ref()?, &path, &mut keys);
        let others: Vec<&str> = members
            .iter()
            .filter(|member| !member.key_range.contains(&place.range.start))
            .map(|member| member.key.as_str())
            .collect();
        let typed = &self.text[place.range.start..offset];
        let typed = typed.trim_start_matches(['"', '\'']).to_lowercase();
        keys.retain(|key| !others.contains(key) && key.to_lowercase().contains(&typed));
        // What is typed right now is a key by itself.
        let own = self.text[place.range.clone()].trim_matches(['"', '\'']);
        let key = |key: &&str| {
            let text = Value::from(*key).to_string();
            Suggestion {
                label: (*key).into(),
                insert: if place.has_colon { text } else { format!("{text}: ") },
                detail: String::new(),
                description: String::new(),
                is_key: true,
            }
        };
        let suggestions = keys.iter().filter(|key| **key != own).map(key).collect();
        Some(Completions { range: place.range, suggestions })
    }

    /// Of all objects at the end of a path, whichever entry of a list they are.
    fn collect_keys<'b>(&'b self, node: &'b Node, path: &[Step], keys: &mut Vec<&'b str>) {
        let Some((step, rest)) = path.split_first() else {
            if let Kind::Object(members) = &node.kind {
                for member in members {
                    if !keys.contains(&member.key.as_str()) {
                        keys.push(&member.key);
                    }
                }
            }
            return;
        };
        match (&node.kind, step) {
            (Kind::Object(members), Step::Key(key)) => {
                let values = members.iter().filter(|member| member.key == *key);
                values
                    .filter_map(|member| member.value.as_ref())
                    .for_each(|value| self.collect_keys(value, rest, keys));
            }
            (Kind::Array(items), Step::Item) => items.iter().for_each(|item| self.collect_keys(item, rest, keys)),
            _ => {}
        }
    }

    /// Line and column of a place, from 1.
    pub fn line_and_column(&self, offset: usize) -> (usize, usize) {
        let before = &self.text[..offset];
        let line = before.rfind('\n').map_or(0, |end| end + 1);
        (before.matches('\n').count() + 1, before[line..].chars().count() + 1)
    }

    /// The same document as `JSON.stringify(…, null, 2)` writes it, with the
    /// numbers and the order of the keys as they are. Only for one without a
    /// syntax error.
    pub fn formatted(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        if let Some(root) = &self.root {
            self.write(root, 0, &mut out);
        }
        out
    }

    fn write(&self, node: &Node, depth: usize, out: &mut String) {
        let line = |out: &mut String, depth: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n("  ", depth));
        };
        match &node.kind {
            Kind::Object(members) if !members.is_empty() => {
                out.push('{');
                for (index, member) in members.iter().enumerate() {
                    out.push_str(if index == 0 { "" } else { "," });
                    line(out, depth + 1);
                    out.push_str(&self.text[member.key_range.clone()]);
                    out.push_str(": ");
                    if let Some(value) = &member.value {
                        self.write(value, depth + 1, out);
                    }
                }
                line(out, depth);
                out.push('}');
            }
            Kind::Array(items) if !items.is_empty() => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    out.push_str(if index == 0 { "" } else { "," });
                    line(out, depth + 1);
                    self.write(item, depth + 1, out);
                }
                line(out, depth);
                out.push(']');
            }
            Kind::Object(_) => out.push_str("{}"),
            Kind::Array(_) => out.push_str("[]"),
            _ => out.push_str(&self.text[node.range.clone()]),
        }
    }

    /// The deepest object around a place, and the way to it.
    fn object_at(&self, offset: usize) -> Option<(Vec<Step<'_>>, &[Member])> {
        let mut path = Vec::new();
        let mut found = None;
        let mut node = self.root.as_ref()?;
        loop {
            match &node.kind {
                Kind::Object(members) if node.range.start < offset => {
                    found = Some((path.clone(), members.as_slice()));
                    let inside = members.iter().find_map(|member| {
                        let value = member.value.as_ref().filter(|value| value.contains(offset))?;
                        Some((member.key.as_str(), value))
                    });
                    let Some((key, value)) = inside else { return found };
                    path.push(Step::Key(key));
                    node = value;
                }
                Kind::Array(items) => {
                    let Some(item) = items.iter().find(|item| item.contains(offset)) else { return found };
                    path.push(Step::Item);
                    node = item;
                }
                _ => return found,
            }
        }
    }
}

impl Node {
    /// Whether a caret there edits it.
    fn contains(&self, offset: usize) -> bool {
        (self.range.start..=self.range.end).contains(&offset)
    }
}

/// Goes on after a mistake, so that help works in a document that is being
/// written.
struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
    dialect: Dialect,
    problems: Vec<Problem>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.at += 1,
                Some(b'/') if self.text[self.at..].starts_with("//") => self.comment("\n", ""),
                Some(b'/') if self.text[self.at..].starts_with("/*") => {
                    self.comment("*/", "this comment is not closed")
                }
                _ => return,
            }
        }
    }

    fn comment(&mut self, end: &str, if_open: &str) {
        let start = self.at;
        let length = self.text[start + 2..].find(end);
        self.at = length.map_or(self.text.len(), |length| start + 2 + length + end.len());
        if self.dialect == Dialect::Strict {
            self.problem(start..self.at, "JSON has no comments");
        } else if length.is_none() && !if_open.is_empty() {
            self.problem(start..start + 2, if_open);
        }
    }

    fn is_quote(&self) -> bool {
        self.peek() == Some(b'"') || (self.dialect == Dialect::Json5 && self.peek() == Some(b'\''))
    }

    fn problem(&mut self, range: Range<usize>, message: impl Into<String>) {
        self.problems.push(Problem { range, message: message.into(), is_syntax: true });
    }

    /// The character here, to point at; the last one at the end of the text.
    fn here(&self) -> Range<usize> {
        match self.text[self.at..].chars().next() {
            Some(char) => self.at..self.at + char.len_utf8(),
            None => self.text.floor_char_boundary(self.at.saturating_sub(1))..self.at,
        }
    }

    fn value(&mut self) -> Node {
        let start = self.at;
        let kind = match self.peek() {
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::array),
            Some(_) if self.is_quote() => {
                self.string();
                Kind::Text
            }
            Some(b'+' | b'.') if self.dialect == Dialect::Json5 => self.word(),
            Some(b'-' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z') => self.word(),
            _ => {
                self.problem(self.here(), "a value is expected here");
                Kind::Broken
            }
        };
        Node { range: start..self.at, kind }
    }

    fn nested(&mut self, parse: fn(&mut Self) -> Kind) -> Kind {
        if self.depth == DEPTH_LIMIT {
            self.problem(self.here(), "this is nested too deeply");
            self.at = self.text.len();
            return Kind::Broken;
        }
        self.depth += 1;
        self.at += 1;
        let kind = parse(self);
        self.depth -= 1;
        kind
    }

    fn object(&mut self) -> Kind {
        let mut members = Vec::new();
        self.items(b'}', |this| {
            let start = this.at;
            let key = if this.is_quote() {
                this.string()
            } else if let Some(name) = this.name() {
                name
            } else {
                this.problem(this.here(), "a key in double quotes is expected here");
                return false;
            };
            let key_range = start..this.at;
            this.space();
            if this.peek() != Some(b':') {
                this.problem(key_range.clone(), "a colon and a value are expected after this key");
                members.push(Member { key, key_range, value: None });
                return true;
            }
            this.at += 1;
            this.space();
            let value = match this.peek() {
                Some(b',' | b'}') | None => {
                    this.problem(key_range.clone(), "this key has no value");
                    None
                }
                _ => Some(this.value()),
            };
            members.push(Member { key, key_range, value });
            true
        });
        Kind::Object(members)
    }

    fn array(&mut self) -> Kind {
        let mut items = Vec::new();
        self.items(b']', |this| {
            let item = this.value();
            let is_value = !matches!(item.kind, Kind::Broken);
            items.push(item);
            is_value
        });
        Kind::Array(items)
    }

    /// What is between two brackets. `item` returns false where it cannot go
    /// on; everything up to the next comma or bracket is skipped then.
    fn items(&mut self, end: u8, mut item: impl FnMut(&mut Self) -> bool) {
        let start = self.at - 1;
        let mut comma: Option<usize> = None;
        let mut is_first = true;
        loop {
            self.space();
            match self.peek() {
                None => return self.problem(start..start + 1, "this bracket is not closed"),
                Some(byte) if byte == end => {
                    if let Some(comma) = comma.filter(|_| self.dialect == Dialect::Strict) {
                        self.problem(comma..comma + 1, "a comma may not follow the last entry");
                    }
                    self.at += 1;
                    return;
                }
                Some(b',') => {
                    if is_first || comma.is_some() {
                        self.problem(self.here(), "an entry is expected before this comma");
                    }
                    comma = Some(self.at);
                    is_first = false;
                    self.at += 1;
                }
                // The end of what is around it.
                Some(b'}' | b']') => return self.problem(start..start + 1, "this bracket is not closed"),
                Some(_) => {
                    if !is_first && comma.is_none() {
                        self.problem(self.here(), "a comma is expected before this");
                    }
                    (is_first, comma) = (false, None);
                    if !item(self) {
                        let rest = &self.text[self.at..];
                        self.at += rest.find([',', '}', ']', '\n', '"']).unwrap_or(rest.len());
                    }
                }
            }
        }
    }

    /// A key without quotes.
    fn name(&mut self) -> Option<String> {
        if self.dialect != Dialect::Json5 {
            return None;
        }
        let rest = &self.text[self.at..];
        let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        let name = &rest[..rest.find(|c| !is_part(c)).unwrap_or(rest.len())];
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        self.at += name.len();
        Some(name.into())
    }

    /// The text of a string; it ends at the end of its line at the latest.
    fn string(&mut self) -> String {
        let start = self.at;
        let quote = self.peek();
        self.at += 1;
        loop {
            match self.peek() {
                None | Some(b'\n') => {
                    self.problem(start..self.at, "this string is not closed");
                    return self.text[start + 1..self.at].trim_end().into();
                }
                Some(byte) if Some(byte) == quote => {
                    self.at += 1;
                    let range = start..self.at;
                    if self.dialect == Dialect::Json5 {
                        return unescaped(&self.text[start + 1..self.at - 1]);
                    }
                    return serde_json::from_str(&self.text[range.clone()]).unwrap_or_else(|_| {
                        self.problem(range.clone(), "this string has an invalid escape or character");
                        self.text[start + 1..self.at - 1].into()
                    });
                }
                Some(b'\\') => {
                    self.at += 1;
                    self.at = self.here().end;
                }
                Some(_) => self.at = self.here().end,
            }
        }
    }

    fn word(&mut self) -> Kind {
        let rest = &self.text[self.at..];
        let ends = |char: char| !(char.is_ascii_alphanumeric() || matches!(char, '-' | '+' | '.' | '_'));
        let word = &rest[..rest.find(ends).unwrap_or(rest.len())];
        let range = self.at..self.at + word.len();
        self.at = range.end;
        match word {
            "true" | "false" => Kind::Bool,
            "null" => Kind::Null,
            _ if self.dialect == Dialect::Json5 && is_json5_number(word) => Kind::Number,
            _ if serde_json::from_str::<serde_json::Number>(word).is_ok() => Kind::Number,
            _ => {
                self.problem(range, format!("“{word}” is no value"));
                Kind::Broken
            }
        }
    }
}

fn is_json5_number(word: &str) -> bool {
    let bare = word.strip_prefix(['+', '-']).unwrap_or(word);
    if let Some(digits) = bare.strip_prefix("0x").or_else(|| bare.strip_prefix("0X")) {
        return !digits.is_empty() && digits.chars().all(|c| c.is_ascii_hexdigit());
    }
    matches!(bare, "Infinity" | "NaN")
        || (bare.starts_with(|c: char| c.is_ascii_digit() || c == '.') && bare.parse::<f64>().is_ok())
}

/// What JSON5 writes as `text`: more characters may be escaped than in JSON,
/// the ends of lines too.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            None => break,
            Some('\n') => {}
            Some(kind @ ('u' | 'x')) => {
                let code: String = chars.by_ref().take(if kind == 'u' { 4 } else { 2 }).collect();
                let char = u32::from_str_radix(&code, 16).ok().and_then(char::from_u32);
                out.push(char.unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            Some(c) => out.push(match c {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'v' => '\u{b}',
                '0' => '\0',
                c => c,
            }),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// In the list.
    pub label: String,
    /// What replaces [`Completions::range`].
    pub insert: String,
    pub detail: String,
    pub description: String,
    pub is_key: bool,
}

#[derive(Debug, PartialEq)]
pub struct Completions {
    /// The word the caret is in, its quotes included.
    pub range: Range<usize>,
    pub suggestions: Vec<Suggestion>,
}

#[derive(Debug, PartialEq)]
pub struct About {
    pub range: Range<usize>,
    /// In Markdown.
    pub text: String,
}

/// One of Wave's schemas, read once.
pub struct Schema(Value);

impl Schema {
    pub fn parse(text: &str) -> Self {
        Self(serde_json::from_str(text).expect("a schema that comes with the app"))
    }

    /// Everything wrong with a document, its syntax first.
    pub fn check(&self, document: &Document) -> Vec<Problem> {
        let mut problems = document.problems.clone();
        if let Some(root) = &document.root {
            self.check_node(document.text, root, &self.0, &mut problems);
        }
        problems
    }

    fn check_node(&self, text: &str, node: &Node, schema: &Value, problems: &mut Vec<Problem>) {
        let choices = self.choices(schema);
        // Of several choices the first is the one that says most.
        let mut first = None;
        for choice in &choices {
            let mut found = Vec::new();
            self.check_choice(text, node, choice, &mut found);
            if found.is_empty() {
                return;
            }
            first.get_or_insert(found);
        }
        problems.extend(first.unwrap_or_default());
    }

    fn check_choice(&self, text: &str, node: &Node, schema: &Value, problems: &mut Vec<Problem>) {
        let mut problem = |range: &Range<usize>, message: String| {
            problems.push(Problem { range: range.clone(), message, is_syntax: false });
        };
        if matches!(node.kind, Kind::Broken) {
            return;
        }
        if let Some(expected) = schema["type"].as_str() {
            let is_right = match expected {
                "integer" => is_integer(&text[node.range.clone()], &node.kind),
                expected => node.kind.name() == expected,
            };
            if !is_right {
                return problem(&node.range, format!("this should be {}", with_article(expected)));
            }
        }
        if let (Some(allowed), Ok(value)) =
            (schema["enum"].as_array(), serde_json::from_str::<Value>(&text[node.range.clone()]))
            && !allowed.contains(&value)
        {
            let allowed: Vec<String> = allowed.iter().map(Value::to_string).collect();
            return problem(&node.range, format!("this should be one of {}", allowed.join(", ")));
        }
        match &node.kind {
            Kind::Object(members) => {
                for required in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if !members.iter().any(|member| member.key == required) {
                        let start = node.range.start;
                        problem(&(start..start + 1), format!("“{required}” is missing"));
                    }
                }
                for member in members {
                    match self.member(schema, &member.key) {
                        Some(schema) => {
                            if let Some(value) = &member.value {
                                self.check_node(text, value, schema, problems);
                            }
                        }
                        None if schema["additionalProperties"] == Value::Bool(false) => problems.push(Problem {
                            range: member.key_range.clone(),
                            message: format!("“{}” is not a known key", member.key),
                            is_syntax: false,
                        }),
                        None => {}
                    }
                }
            }
            Kind::Array(items) => {
                if let Some(schema) = schema.get("items") {
                    for item in items {
                        self.check_node(text, item, schema, problems);
                    }
                }
            }
            _ => {}
        }
    }

    /// What could stand at the caret.
    pub fn complete(&self, document: &Document, offset: usize) -> Option<Completions> {
        let place = Place::of(document.text, offset)?;
        let (path, members) = document.object_at(place.range.start).unwrap_or_default();
        let suggestions = match &place.value_of {
            None => {
                let has = |key: &str| {
                    members.iter().any(|member| member.key == key && !member.key_range.contains(&place.range.start))
                };
                self.at(&path)
                    .iter()
                    .filter_map(|schema| schema["properties"].as_object())
                    .flatten()
                    .filter(|(key, _)| !has(key))
                    .map(|(key, schema)| self.key(key, schema, place.has_colon))
                    .collect()
            }
            Some(key) => {
                let of_member = self.at(&path).into_iter().filter_map(|schema| self.member(schema, key));
                of_member.flat_map(|schema| self.values(schema)).collect()
            }
        };
        let typed = document.text[place.range.start..offset].trim_start_matches('"').to_lowercase();
        let mut suggestions: Vec<Suggestion> = suggestions;
        suggestions.retain(|suggestion| suggestion.label.to_lowercase().contains(&typed));
        // What begins like the typed text comes first, in the schema's order.
        suggestions.sort_by_key(|suggestion| !suggestion.label.to_lowercase().starts_with(&typed));
        Some(Completions { range: place.range, suggestions })
    }

    fn key(&self, key: &str, schema: &Value, has_colon: bool) -> Suggestion {
        let text = Value::from(key).to_string();
        Suggestion {
            label: key.into(),
            insert: if has_colon { text } else { format!("{text}: ") },
            detail: self.kinds(schema),
            description: self.description(schema),
            is_key: true,
        }
    }

    fn values(&self, schema: &Value) -> Vec<Suggestion> {
        let suggestion = |label: String, insert: String| Suggestion {
            label,
            insert,
            detail: String::new(),
            description: String::new(),
            is_key: false,
        };
        let mut values: Vec<Suggestion> = Vec::new();
        for choice in self.choices(schema) {
            let own = match (choice["enum"].as_array(), choice["type"].as_str()) {
                (Some(allowed), _) => allowed
                    .iter()
                    .map(|value| {
                        suggestion(value.as_str().map_or_else(|| value.to_string(), Into::into), value.to_string())
                    })
                    .collect(),
                (None, Some("boolean")) => ["true", "false"].map(|word| suggestion(word.into(), word.into())).to_vec(),
                (None, Some("null")) => vec![suggestion("null".into(), "null".into())],
                (None, Some("object")) => vec![suggestion("{}".into(), "{}".into())],
                (None, Some("array")) => vec![suggestion("[]".into(), "[]".into())],
                _ => Vec::new(),
            };
            values.extend(own);
        }
        values
    }

    /// What the schema says about the key at a place, or about the key whose
    /// value is there.
    pub fn about(&self, document: &Document, offset: usize) -> Option<About> {
        let (path, members) = document.object_at(offset)?;
        let member = members.iter().find(|member| {
            let value = member.value.as_ref();
            member.key_range.contains(&offset) || value.is_some_and(|value| value.range.contains(&offset))
        })?;
        let schemas = self.at(&path);
        let schema = schemas.iter().find_map(|schema| self.member(schema, &member.key))?;
        let mut text = format!("`{}`", member.key);
        let kinds = self.kinds(schema);
        if !kinds.is_empty() {
            text += &format!(" · {kinds}");
        }
        let description = self.description(schema);
        if !description.is_empty() {
            text += &format!("\n\n{description}");
        }
        let allowed: Vec<String> = self
            .choices(schema)
            .iter()
            .filter_map(|choice| choice["enum"].as_array())
            .flatten()
            .map(|value| format!("`{value}`"))
            .collect();
        if !allowed.is_empty() {
            text += &format!("\n\nAllowed: {}", allowed.join(", "));
        }
        Some(About { range: member.key_range.clone(), text })
    }

    /// The schemas a value may follow, references resolved.
    fn choices<'a>(&'a self, schema: &'a Value) -> Vec<&'a Value> {
        if let Some(definition) = schema["$ref"].as_str().and_then(|name| name.strip_prefix('#')) {
            return self.0.pointer(definition).map(|schema| self.choices(schema)).unwrap_or_default();
        }
        match schema["anyOf"].as_array() {
            Some(choices) => choices.iter().flat_map(|schema| self.choices(schema)).collect(),
            None => vec![schema],
        }
    }

    fn member<'a>(&self, schema: &'a Value, key: &str) -> Option<&'a Value> {
        schema["properties"].get(key).or_else(|| schema.get("additionalProperties").filter(|rest| rest.is_object()))
    }

    /// The schemas for what is at the end of a path.
    fn at(&self, path: &[Step]) -> Vec<&Value> {
        path.iter().fold(self.choices(&self.0), |schemas, step| {
            let next = schemas.into_iter().filter_map(|schema| match step {
                Step::Key(key) => self.member(schema, key),
                Step::Item => schema.get("items"),
            });
            next.flat_map(|schema| self.choices(schema)).collect()
        })
    }

    fn kinds(&self, schema: &Value) -> String {
        let mut kinds: Vec<&str> = Vec::new();
        for choice in self.choices(schema) {
            let kind = if choice["enum"].is_array() { "string" } else { choice["type"].as_str().unwrap_or_default() };
            if !kind.is_empty() && !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds.join(" or ")
    }

    fn description(&self, schema: &Value) -> String {
        let own = schema["description"].as_str();
        let of_choices = || self.choices(schema).iter().find_map(|choice| choice["description"].as_str());
        own.or_else(of_choices).unwrap_or_default().into()
    }
}

/// What the caret is at, from the text before it, as the document may be
/// broken right there.
struct Place {
    range: Range<usize>,
    /// The key whose value is typed; none when a key is typed.
    value_of: Option<String>,
    has_colon: bool,
}

impl Place {
    fn of(text: &str, offset: usize) -> Option<Self> {
        /// Of an open bracket: the last key, and whether its colon was there.
        struct Open {
            is_object: bool,
            key: Option<String>,
            has_colon: bool,
        }
        let before = &text[..offset];
        let mut open: Vec<Open> = Vec::new();
        let mut parser = Parser { text: before, at: 0, depth: 0, dialect: Dialect::Comments, problems: Vec::new() };
        let mut word = offset..offset;
        while let Some(byte) = parser.peek() {
            let start = parser.at;
            match byte {
                b'"' => {
                    let string = parser.string();
                    let is_open = !parser.problems.is_empty() && parser.at == offset;
                    parser.problems.clear();
                    if is_open || parser.at == offset {
                        word = start..offset;
                        break;
                    }
                    if let Some(open) = open.last_mut().filter(|open| open.is_object && !open.has_colon) {
                        open.key = Some(string);
                    }
                }
                b'{' | b'[' => {
                    open.push(Open { is_object: byte == b'{', key: None, has_colon: false });
                    parser.at += 1;
                }
                b'}' | b']' => {
                    open.pop();
                    parser.at += 1;
                }
                b':' | b',' => {
                    if let Some(open) = open.last_mut() {
                        open.has_colon = byte == b':';
                    }
                    parser.at += 1;
                }
                b' ' | b'\t' | b'\n' | b'\r' => parser.space(),
                b'/' if before[start..].starts_with("//") || before[start..].starts_with("/*") => {
                    parser.space();
                    parser.problems.clear();
                    // Nothing is offered in a comment.
                    let ends = |end: &str| before[start + 2..].contains(end);
                    if parser.at == offset && !ends(if before[start..].starts_with("//") { "\n" } else { "*/" }) {
                        return None;
                    }
                }
                _ => {
                    let rest = &before[start..];
                    let length = rest.find([' ', '\t', '\n', '\r', ',', ':', '{', '}', '[', ']', '"']);
                    parser.at = start + length.unwrap_or(rest.len());
                    if parser.at == offset {
                        word = start..offset;
                    }
                }
            }
        }
        let open = open.pop().filter(|open| open.is_object)?;
        // The rest of the word belongs to what is replaced.
        let rest = &text[offset..];
        let is_string = text[word.start..].starts_with('"') && word.start < offset;
        let end = if is_string {
            let line = rest.find('\n').unwrap_or(rest.len());
            let closed = before[word.start + 1..].ends_with('"');
            if closed { 0 } else { rest[..line].find('"').map_or(0, |quote| quote + 1) }
        } else {
            rest.find(|char: char| !(char.is_alphanumeric() || matches!(char, '_' | '-' | '.'))).unwrap_or(rest.len())
        };
        word.end = offset + end;
        let has_colon = text[word.end..].trim_start().starts_with(':');
        let value_of = if open.has_colon { Some(open.key?) } else { None };
        Some(Self { range: word, value_of, has_colon })
    }
}

fn is_integer(text: &str, kind: &Kind) -> bool {
    // Go reads whole numbers into its integers, without a fraction or exponent.
    matches!(kind, Kind::Number) && !text.contains(['.', 'e', 'E'])
}

fn with_article(kind: &str) -> String {
    match kind {
        "object" | "array" | "integer" => format!("an {kind}"),
        "boolean" => "true or false".into(),
        "null" => kind.into(),
        _ => format!("a {kind}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Dialect, Document, Schema};

    const SETTINGS: &str = include_str!("../../../../../schema/settings.json");
    const WIDGETS: &str = include_str!("../../../../../schema/widgets.json");

    fn messages(schema: &str, text: &str) -> Vec<String> {
        let problems = Schema::parse(schema).check(&Document::parse(text));
        problems.into_iter().map(|problem| format!("{}: {}", &text[problem.range], problem.message)).collect()
    }

    /// `|` is the caret.
    fn complete(schema: &str, text: &str) -> (String, Vec<String>) {
        let offset = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let found = Schema::parse(schema).complete(&Document::parse(&text), offset);
        found.map_or_else(Default::default, |found| {
            let inserts = found.suggestions.into_iter().map(|suggestion| suggestion.insert).collect();
            (text[found.range].into(), inserts)
        })
    }

    #[test]
    fn a_right_document_has_no_problems() {
        assert!(
            messages(SETTINGS, r#"{"term:fontsize": 12.5, "app:tabbar": "left", "web:defaulturl": "a\"b"}"#).is_empty()
        );
        assert!(messages(SETTINGS, "").is_empty());
        assert!(
            messages(WIDGETS, r#"{"w": {"blockdef": {"meta": {"view": "my-view", "x": [1]}}}, "gone": null}"#)
                .is_empty()
        );
    }

    #[test]
    fn mistakes_are_named_where_they_are() {
        for (text, expected) in [
            (r#"{"a:b": 1}"#, r#""a:b": “a:b” is not a known key"#),
            (r#"{"term:fontsize": "12"}"#, r#""12": this should be a number"#),
            (r#"{"term:scrollback": 1.5}"#, "1.5: this should be an integer"),
            (r#"{"window:blur": 1}"#, "1: this should be true or false"),
            (r#"{"window:blur": true,}"#, ",: a comma may not follow the last entry"),
            (r#"{"window:blur": yes}"#, "yes: “yes” is no value"),
            (r#"{"window:blur"}"#, r#""window:blur": a colon and a value are expected after this key"#),
            (r#"{"window:blur": }"#, r#""window:blur": this key has no value"#),
            (r#"{"window:blur": true"#, "{: this bracket is not closed"),
            ("[]", "[]: this should be an object"),
            ("{} x", "x: nothing may follow the end of the document"),
        ] {
            assert_eq!(messages(SETTINGS, text), [expected], "{text}");
        }
        assert_eq!(messages(WIDGETS, r#"{"w": {}}"#), ["{: “blockdef” is missing"]);
    }

    #[test]
    fn a_missing_comma_does_not_hide_what_follows() {
        let text = "{\"window:blur\": true\n\"a:b\": 1}";
        assert_eq!(
            messages(SETTINGS, text),
            ["\": a comma is expected before this", "\"a:b\": “a:b” is not a known key"]
        );
    }

    #[test]
    fn a_dialect_allows_more() {
        let problems = |text: &str, dialect| {
            let document = Document::parse_as(text, dialect);
            document.problems().iter().map(|problem| problem.message.clone()).collect::<Vec<_>>()
        };
        let with_comments = "// a\n{ \"a\": [1, /* b */ 2,], }\n";
        assert!(problems(with_comments, Dialect::Comments).is_empty());
        assert_eq!(problems("{} // a", Dialect::Strict), ["JSON has no comments"]);
        assert_eq!(problems("{} /* a", Dialect::Comments), ["this comment is not closed"]);
        assert_eq!(problems("{a: 1}", Dialect::Comments).len(), 1);
        let json5 = "{a: 'it\\'s \\\n x', $b: [+1, .5, 5., 0xFF, -Infinity, NaN], \"c\": 1e3, // d\n}";
        assert!(problems(json5, Dialect::Json5).is_empty(), "{:?}", problems(json5, Dialect::Json5));
        assert_eq!(problems("{a: 0x}", Dialect::Json5), ["“0x” is no value"]);
        let repeated = Document::parse(r#"{"a": 1, "b": {"a": 1}, "a": 2}"#).repeated_keys();
        assert_eq!((repeated.len(), &repeated[0].range), (1, &(24..27)));
    }

    #[test]
    fn entries_of_a_list_tell_each_other_their_keys() {
        let keys = |text: &str| {
            let offset = text.find('|').unwrap();
            let text = text.replacen('|', "", 1);
            let found = Document::parse(&text).keys_of_siblings(offset);
            found.map(|found| found.suggestions.into_iter().map(|key| key.insert).collect::<Vec<_>>())
        };
        assert_eq!(keys(r#"[{"name": 1, "size": 2}, {"name": 1, "|"}]"#), Some(vec!["\"size\": ".into()]));
        assert_eq!(keys(r#"[{"name": 1, "size": 2}, {"n|"}]"#), Some(vec!["\"name\": ".into()]));
        assert_eq!(keys(r#"[{"name": |}]"#), None);
    }

    #[test]
    fn deep_nesting_ends() {
        assert!(Document::parse(&"[".repeat(100_000)).syntax_error().is_some());
    }

    #[test]
    fn keys_are_offered_once() {
        let (range, keys) = complete(SETTINGS, r#"{"window:blur": true, "window:bl|"}"#);
        assert_eq!((range.as_str(), keys.len()), (r#""window:bl""#, 0));
        let (range, keys) = complete(SETTINGS, "{\n  \"window:tr|\n}");
        assert_eq!((range.as_str(), keys), ("\"window:tr", vec!["\"window:transparent\": ".to_string()]));
        let (range, keys) = complete(SETTINGS, r#"{"window:tr|x": true}"#);
        assert_eq!((range.as_str(), keys), ("\"window:trx\"", vec!["\"window:transparent\"".to_string()]));
        assert!(complete(SETTINGS, "{|}").1.len() > 100);
    }

    #[test]
    fn values_follow_their_key() {
        assert_eq!(complete(SETTINGS, r#"{"window:blur": |}"#).1, ["true", "false"]);
        assert_eq!(complete(SETTINGS, r#"{"window:blur": f|, "a": 1}"#), ("f".into(), vec!["false".into()]));
        assert_eq!(complete(SETTINGS, r#"{"app:tabbar": "l|"}"#), ("\"l\"".into(), vec!["\"left\"".into()]));
        assert_eq!(complete(WIDGETS, r#"{"w": {"blockdef": {"meta": {"view": "sys|"#).1, ["\"sysinfo\""]);
        assert_eq!(complete(SETTINGS, "[|]").1.len(), 0);
    }

    #[test]
    fn a_key_says_what_it_is() {
        let schema = Schema::parse(WIDGETS);
        let text = r#"{"w": {"blockdef": {"meta": {"view": "term"}}}}"#;
        let about = schema.about(&Document::parse(text), text.find("term").unwrap()).unwrap();
        assert_eq!(&text[about.range], "\"view\"");
        assert!(about.text.starts_with("`view` · string") && about.text.contains("`\"sysinfo\"`"), "{}", about.text);
        assert_eq!(schema.about(&Document::parse(text), 0), None);
    }

    #[test]
    fn formatting_changes_only_the_space() {
        let text = r#"{"b":1.50,"a":[1,{"c":"ř\n"},[]],"e":{}}"#;
        let formatted = Document::parse(text).formatted();
        assert_eq!(
            formatted,
            "{\n  \"b\": 1.50,\n  \"a\": [\n    1,\n    {\n      \"c\": \"ř\\n\"\n    },\n    []\n  ],\n  \"e\": {}\n}"
        );
        assert_eq!(Document::parse(&formatted).formatted(), formatted);
    }

    #[test]
    fn places_have_a_line_and_a_column() {
        assert_eq!(Document::parse("{\n  ř x").line_and_column(7), (2, 5));
    }
}
