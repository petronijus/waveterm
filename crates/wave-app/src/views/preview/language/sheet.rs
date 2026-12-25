//! The parts of a style sheet, also of one that is being written: its
//! statements and blocks, and where in them a name has which meaning.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Css,
    Scss,
    Less,
}

impl Syntax {
    pub fn of(language: &str) -> Option<Self> {
        match language {
            "css" => Some(Self::Css),
            "scss" => Some(Self::Scss),
            "less" => Some(Self::Less),
            _ => None,
        }
    }

    /// How a value is put into a word.
    fn interpolation(self) -> Option<&'static str> {
        match self {
            Self::Css => None,
            Self::Scss => Some("#{"),
            Self::Less => Some("@{"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Semicolon,
    /// A block follows.
    Block(usize),
    /// The end of the block around it, or of the text.
    Outside,
}

#[derive(Debug, Clone)]
pub struct Statement {
    /// From its first word up to what ends it.
    pub range: Range<usize>,
    pub block: Option<usize>,
    pub end: End,
}

#[derive(Debug)]
pub struct Block {
    pub statement: usize,
    /// Between its brackets.
    pub body: Range<usize>,
    pub parent: Option<usize>,
}

pub struct Sheet<'a> {
    pub text: &'a str,
    pub syntax: Syntax,
    pub statements: Vec<Statement>,
    pub blocks: Vec<Block>,
    /// Comments and strings.
    quiet: Vec<Range<usize>>,
}

impl<'a> Sheet<'a> {
    pub fn new(text: &'a str, syntax: Syntax) -> Self {
        let mut sheet = Self { text, syntax, statements: Vec::new(), blocks: Vec::new(), quiet: Vec::new() };
        sheet.read();
        sheet
    }

    fn read(&mut self) {
        let bytes = self.text.as_bytes();
        let (mut at, mut start, mut depth) = (0, None, 0_usize);
        let mut open: Option<usize> = None;
        while at < bytes.len() {
            if !self.text.is_char_boundary(at) {
                at += 1;
                continue;
            }
            if let Some(end) = self.comment_end(at) {
                self.quiet.push(at..end);
                at = end;
                continue;
            }
            let byte = bytes[at];
            if byte.is_ascii_whitespace() {
                at += 1;
                continue;
            }
            let is_end = byte == b';' && (depth == 0 || self.syntax != Syntax::Less);
            if !is_end && !matches!(byte, b'{' | b'}') {
                start.get_or_insert(at);
            }
            if let Some(end) = self.interpolation_end(at) {
                start.get_or_insert(at);
                at = end;
                continue;
            }
            match byte {
                b'"' | b'\'' => at = self.string(at),
                b'(' if ends_with_url(&bytes[..at]) => at = self.address_end(at),
                b'(' | b'[' => {
                    depth += 1;
                    at += 1;
                }
                b')' | b']' => {
                    depth = depth.saturating_sub(1);
                    at += 1;
                }
                b'\\' => at = self.text.ceil_char_boundary((at + 2).min(bytes.len())),
                _ if is_end => {
                    self.end(&mut start, at, open, End::Semicolon);
                    (at, depth) = (at + 1, 0);
                }
                b'{' => {
                    let block = self.blocks.len();
                    start.get_or_insert(at);
                    self.end(&mut start, at, open, End::Block(block));
                    let statement = self.statements.len() - 1;
                    self.blocks.push(Block { statement, body: at + 1..bytes.len(), parent: open });
                    open = Some(block);
                    (at, depth) = (at + 1, 0);
                }
                b'}' => {
                    self.end(&mut start, at, open, End::Outside);
                    if let Some(block) = open {
                        self.blocks[block].body.end = at;
                        open = self.blocks[block].parent;
                    }
                    (at, depth) = (at + 1, 0);
                }
                _ => at += 1,
            }
        }
        self.end(&mut start, bytes.len(), open, End::Outside);
    }

    fn end(&mut self, start: &mut Option<usize>, end: usize, block: Option<usize>, how: End) {
        let Some(start) = start.take() else { return };
        let end = start + self.text[start..end].trim_end().len();
        self.statements.push(Statement { range: start..end, block, end: how });
    }

    fn comment_end(&self, at: usize) -> Option<usize> {
        let rest = &self.text[at..];
        let length = if let Some(comment) = rest.strip_prefix("/*") {
            comment.find("*/").map(|length| length + 4)
        } else if self.syntax != Syntax::Css && rest.starts_with("//") {
            rest.find('\n')
        } else {
            return None;
        };
        Some(at + length.unwrap_or(rest.len()))
    }

    fn interpolation_end(&self, at: usize) -> Option<usize> {
        // Callers go byte by byte; none begins inside of a character.
        let rest = self.text.get(at..)?.strip_prefix(self.syntax.interpolation()?)?;
        let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
        Some(at + 2 + line.find('}').map_or(line.len(), |end| end + 1))
    }

    /// Notes a string and returns its end. What is put into it is not quiet.
    fn string(&mut self, start: usize) -> usize {
        let bytes = self.text.as_bytes();
        let (mut from, mut at) = (start, start + 1);
        while let Some(&byte) = bytes.get(at) {
            if let Some(end) = self.interpolation_end(at) {
                self.quiet.push(from..at);
                (from, at) = (end, end);
                continue;
            }
            match byte {
                // It is not closed.
                b'\n' => break,
                b'\\' => at = self.text.ceil_char_boundary((at + 2).min(bytes.len())),
                _ => {
                    at += 1;
                    if byte == bytes[start] {
                        break;
                    }
                }
            }
        }
        self.quiet.push(from..at);
        at
    }

    /// Of `url(…)` without quotes, in which anything may stand.
    fn address_end(&mut self, open: usize) -> usize {
        let inside = &self.text[open + 1..];
        let begin = inside.trim_start();
        let is_plain = !begin.starts_with(['"', '\'', '$', '@']) && !begin.starts_with("#{");
        let end = inside.find([')', '\n']).unwrap_or(inside.len());
        if !is_plain {
            return open + 1;
        }
        self.quiet.push(open + 1..open + 1 + end);
        open + 1 + end
    }

    /// In a comment or a string.
    pub fn is_quiet(&self, offset: usize) -> bool {
        let next = self.quiet.partition_point(|range| range.end <= offset);
        self.quiet.get(next).is_some_and(|range| range.start <= offset)
    }

    /// Whether a caret there writes a comment or a string.
    pub fn is_caret_quiet(&self, offset: usize) -> bool {
        let around = self.quiet.iter().find(|range| range.start < offset && offset <= range.end);
        around.is_some_and(|range| {
            let text = &self.text[range.clone()];
            let is_closed = if text.starts_with("/*") {
                text.len() > 3 && text.ends_with("*/")
            } else if text.starts_with("//") {
                false
            } else {
                text.len() > 1 && text.ends_with(['"', '\'']) && text.starts_with(['"', '\''])
            };
            offset < range.end || !is_closed
        })
    }

    /// The innermost block around a place.
    pub fn block_at(&self, offset: usize) -> Option<usize> {
        self.blocks.iter().rposition(|block| block.body.start <= offset && offset <= block.body.end)
    }

    /// The statement a caret is in, as far as it is written before it.
    pub fn head(&self, offset: usize) -> &'a str {
        let after = self.statements.partition_point(|statement| statement.range.start < offset);
        let Some(statement) = after.checked_sub(1).map(|at| &self.statements[at]) else { return "" };
        let between = self.text.get(statement.range.end..offset).unwrap_or_default();
        // Behind its end nothing of it is written any more.
        let is_over = between.contains([';', '{', '}']) && statement.end != End::Outside
            || (statement.end == End::Outside && between.contains('}'));
        if is_over { "" } else { &self.text[statement.range.start..offset] }
    }

    pub fn prelude(&self, block: usize) -> &'a str {
        &self.text[self.statements[self.blocks[block].statement].range.clone()]
    }

    /// The name of a rule such as `@media`, without the sign.
    pub fn rule<'t>(&self, statement: &'t str) -> Option<&'t str> {
        let rest = statement.strip_prefix('@')?;
        let name = &rest[..rest.find(|c| !is_name(c)).unwrap_or(rest.len())];
        // A variable of Less.
        let is_variable = self.syntax == Syntax::Less && rest[name.len()..].trim_start().starts_with(':');
        (!name.is_empty() && !is_variable).then_some(name)
    }

    /// The first colon that is not inside of something.
    pub fn colon(&self, range: Range<usize>) -> Option<usize> {
        let mut depth = 0;
        let mut at = range.start;
        while at < range.end {
            if let Some(end) = self.interpolation_end(at) {
                at = end;
                continue;
            }
            match self.text.as_bytes()[at] {
                _ if self.is_quiet(at) => {}
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b':' if depth == 0 => return Some(at),
                _ => {}
            }
            at += 1;
        }
        None
    }

    /// The name and the value of a declaration.
    pub fn declaration(&self, statement: &Statement) -> Option<(Range<usize>, Range<usize>)> {
        let text = &self.text[statement.range.clone()];
        if self.rule(text).is_some() {
            return None;
        }
        let colon = self.colon(statement.range.clone())?;
        let name = text[..colon - statement.range.start].trim_end();
        let is_plain = !name.is_empty() && !name.contains(|c: char| !(is_name(c) || "$@{}#+*".contains(c)));
        // Before a block only `font: { … }`; the rest are selectors.
        let has_value = !matches!(statement.end, End::Block(_)) || colon + 1 == statement.range.end;
        let start = statement.range.start;
        (is_plain && has_value).then(|| (start..start + name.len(), colon + 1..statement.range.end))
    }

    /// Whether a block has properties, or only other rules.
    pub fn has_properties(&self, block: Option<usize>) -> bool {
        let Some(block) = block else { return false };
        let parent = self.blocks[block].parent;
        match self.rule(self.prelude(block)) {
            None => true,
            Some(rule) if rule.ends_with("keyframes") => false,
            Some(
                "media" | "supports" | "container" | "layer" | "scope" | "starting-style" | "document" | "if" | "else"
                | "each" | "for" | "while" | "at-root",
            ) => self.has_properties(parent),
            Some(_) => true,
        }
    }
}

fn ends_with_url(bytes: &[u8]) -> bool {
    bytes.last_chunk::<3>().is_some_and(|end| end.eq_ignore_ascii_case(b"url"))
}

pub fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statements(text: &str, syntax: Syntax) -> Vec<&str> {
        let sheet = Sheet::new(text, syntax);
        sheet.statements.iter().map(|statement| &text[statement.range.clone()]).collect()
    }

    #[test]
    fn a_sheet_falls_into_statements() {
        let text = "@import 'a;b';\n/* x; */ .a > b { color: red; top: 0 }\n@media (x) { c {} }";
        assert_eq!(
            statements(text, Syntax::Css),
            ["@import 'a;b'", ".a > b", "color: red", "top: 0", "@media (x)", "c"]
        );
        let text = "$a: \"#{$b;}\"; // c;\n.a-#{$n} { background: url(http://x;y); }";
        assert_eq!(statements(text, Syntax::Scss), ["$a: \"#{$b;}\"", ".a-#{$n}", "background: url(http://x;y)"]);
        assert_eq!(statements(".m(@a; @b) { .n(1; 2); }", Syntax::Less), [".m(@a; @b)", ".n(1; 2)"]);
    }

    #[test]
    fn declarations_are_no_selectors() {
        let names = |text: &str| {
            let sheet = Sheet::new(text, Syntax::Scss);
            let named = sheet.statements.iter().filter_map(|statement| sheet.declaration(statement));
            named.map(|(name, value)| (text[name].to_string(), text[value].trim().to_string())).collect::<Vec<_>>()
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            names("a { a:hover { top: 1px } --x: a:b; $y: 1 }"),
            [pair("top", "1px"), pair("--x", "a:b"), pair("$y", "1")]
        );
        assert_eq!(names("a { font: { size: 1px } }"), [pair("font", ""), pair("size", "1px")]);
    }

    #[test]
    fn a_caret_knows_what_is_before_it() {
        let head = |marked: &str| {
            let offset = marked.find('|').unwrap();
            let text = marked.replacen('|', "", 1);
            Sheet::new(&text, Syntax::Css).head(offset).to_string()
        };
        assert_eq!(head("a { co|\n top: 0; }"), "co");
        assert_eq!(head("a { color: | }"), "color: ");
        assert_eq!(head("a { top: 0; | }"), "");
        assert_eq!(head("a { top: 0 } |"), "");
        assert_eq!(head("a { | }"), "");
        assert_eq!(head("a, | "), "a, ");
    }

    #[test]
    fn deep_blocks_are_no_problem() {
        assert_eq!(Sheet::new(&"{".repeat(50_000), Syntax::Css).blocks.len(), 50_000);
    }
}
