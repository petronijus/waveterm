//! What is done to a text before the kit's markdown view gets it: Wave's own
//! blocks and the HTML the view does not know become code blocks in languages
//! of our own, which [`super`] draws.

use std::collections::HashMap;
use std::ops::Range;

use markdown::mdast::Node;
use markdown::{Constructs, ParseOptions};
use serde::{Deserialize, Serialize};

pub const FILE: &str = "wave-file";
pub const VIDEO: &str = "wave-video";
pub const DETAILS: &str = "wave-details";

/// A file the text carries with it, between `@@@start` and `@@@end`.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct CarriedFile {
    pub name: String,
    pub size: usize,
}

/// What `<details>` hides.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Details {
    pub title: String,
    pub is_open: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    pub text: String,
    /// With its `#`.
    pub anchor: String,
    pub level: u8,
    /// Which of the text's outermost blocks it is in.
    pub block: usize,
    /// Written as markdown, not as HTML.
    pub is_listed: bool,
}

#[derive(Debug, Default)]
pub struct Source {
    pub text: String,
    pub headings: Vec<Heading>,
}

impl Source {
    pub fn new(text: &str, is_dark: bool) -> Self {
        let mut text = with_carried_files(text);
        let mut tree = parse(&text);
        let edits = tree.as_ref().map(|tree| edits(&text, tree, is_dark)).unwrap_or_default();
        if !edits.is_empty() {
            text = apply(&text, edits);
            tree = parse(&text);
        }
        let mut headings = Vec::new();
        if let Some(Node::Root(root)) = &tree {
            // Footnotes are moved to the end.
            let blocks = root.children.iter().filter(|node| !matches!(node, Node::FootnoteDefinition(_)));
            for (block, node) in blocks.enumerate() {
                find_headings(node, block, is_dark, &mut headings);
            }
        }
        let mut seen = HashMap::new();
        for heading in &mut headings {
            heading.anchor = format!("#{}", unique(slug(&heading.text), &mut seen));
        }
        Self { text, headings }
    }
}

fn parse(text: &str) -> Option<Node> {
    let constructs = Constructs { math_flow: true, math_text: true, ..Constructs::gfm() };
    let options = ParseOptions { constructs, math_text_single_dollar: false, ..ParseOptions::gfm() };
    markdown::to_mdast(text, &options).ok()
}

/// A code block that holds any text.
fn fenced(language: &str, content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{language}\n{content}\n{fence}")
}

fn as_block<T: Serialize>(language: &str, value: &T) -> String {
    fenced(language, &serde_json::to_string(value).unwrap_or_default())
}

/// Puts a code block in place of each `@@@start type "name" {options}` and
/// what follows up to its `@@@end type "name"`, or to the end.
fn with_carried_files(text: &str) -> String {
    if !text.starts_with("@@@start ") && !text.contains("\n@@@start ") {
        return text.to_string();
    }
    let mut result: Vec<String> = Vec::new();
    let mut open: Option<(&str, String, Vec<&str>)> = None;
    let close = |name: &str, content: &[&str]| {
        let size = content.join("\n").len();
        as_block(FILE, &CarriedFile { name: name.to_string(), size })
    };
    for line in text.split('\n') {
        if let Some((kind, name, content)) = &mut open {
            if line.strip_prefix("@@@end ").and_then(marker) == Some((*kind, name.clone())) {
                result.push(close(name, content));
                open = None;
            } else {
                content.push(line);
            }
            continue;
        }
        match line.strip_prefix("@@@start ").and_then(marker) {
            Some((kind, name)) => open = Some((kind, name, Vec::new())),
            None => result.push(line.to_string()),
        }
    }
    if let Some((_, name, content)) = open {
        result.push(close(&name, &content));
    }
    result.join("\n")
}

/// `type "name" …`.
fn marker(text: &str) -> Option<(&str, String)> {
    let (kind, rest) = text.split_once(char::is_whitespace)?;
    let is_word = !kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let name = serde_json::Deserializer::from_str(rest.trim_start()).into_iter::<String>().next()?.ok()?;
    is_word.then_some((kind, name))
}

fn apply(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut result = String::with_capacity(text.len());
    let mut at = 0;
    for (range, new) in edits {
        if range.start < at {
            continue;
        }
        result.push_str(&text[at..range.start]);
        result.push_str(&new);
        at = range.end;
    }
    result.push_str(&text[at..]);
    result
}

fn span(node: &Node) -> Range<usize> {
    node.position().map_or(0..0, |position| position.start.offset..position.end.offset)
}

/// In the order of the text; a later one may be inside of an earlier one.
fn edits(text: &str, tree: &Node, is_dark: bool) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    let mut html = Vec::new();
    escape_dollars(text, tree, &mut edits);
    find_html(tree, &mut html);
    let is_html = |at: usize| html.iter().any(|range: &Range<usize>| range.contains(&at));
    let mut done = 0;
    for range in &html {
        let mut at = range.start.max(done);
        while let Some((start, name)) = next_tag(text, at, range.end, &["details", "picture", "video"]) {
            at = start + 1;
            let Some((inner, end)) = element(text, start, name, &is_html) else { continue };
            let new = match name {
                "picture" => picture(&text[inner], is_dark),
                // They are blocks, which only the outermost level can take.
                _ if !text[..start].ends_with('\n') && start != 0 && name == "details" => continue,
                "video" => video(&text[start..inner.start], &text[inner]),
                _ => details(&text[start..inner.start], &text[inner]),
            };
            edits.push((start..end, new));
            (at, done) = (end, end);
        }
    }
    edits
}

/// One dollar is a dollar; only two of them begin a formula.
fn escape_dollars(text: &str, node: &Node, edits: &mut Vec<(Range<usize>, String)>) {
    if let Node::Text(_) = node {
        let range = span(node);
        let bytes = text.as_bytes();
        let is_dollar = |at: usize| bytes.get(at) == Some(&b'$');
        for at in range.filter(|at| is_dollar(*at)) {
            let before = at.checked_sub(1);
            if !before.is_some_and(|at| bytes[at] == b'\\' || is_dollar(at)) && !is_dollar(at + 1) {
                edits.push((at..at, "\\".into()));
            }
        }
        return;
    }
    // An address that is its own text would lead elsewhere.
    if let Node::Link(link) = node
        && link.children.first().is_some_and(|child| span(child) == span(node))
    {
        return;
    }
    for child in node.children().into_iter().flatten() {
        escape_dollars(text, child, edits);
    }
}

fn find_html(node: &Node, found: &mut Vec<Range<usize>>) {
    if let Node::Html(_) = node {
        found.push(span(node));
    }
    for child in node.children().into_iter().flatten() {
        find_html(child, found);
    }
}

/// The first of these tags that opens between the two places.
fn next_tag<'a>(text: &str, from: usize, to: usize, names: &[&'a str]) -> Option<(usize, &'a str)> {
    let part = text.get(from..to)?;
    part.match_indices('<').find_map(|(at, _)| {
        let name = names.iter().find(|name| is_tag(&part[at + 1..], name))?;
        Some((from + at, *name))
    })
}

fn is_tag(text: &str, name: &str) -> bool {
    let end = text.as_bytes().get(name.len());
    text.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name))
        && end.is_none_or(|end| !end.is_ascii_alphanumeric() && *end != b'-')
}

/// What is inside of the element that opens at `start`, and where it ends.
fn element(text: &str, start: usize, name: &str, is_html: &dyn Fn(usize) -> bool) -> Option<(Range<usize>, usize)> {
    let inner = start + tag_end(&text[start..])?;
    let mut depth = 1;
    for (at, _) in text[inner..].match_indices('<').map(|(at, tag)| (inner + at, tag)) {
        let rest = &text[at + 1..];
        let closes = rest.strip_prefix('/').is_some_and(|rest| is_tag(rest, name));
        if !closes && !is_tag(rest, name) || !is_html(at) {
            continue;
        }
        depth = if closes { depth - 1 } else { depth + 1 };
        if depth == 0 {
            return Some((inner..at, at + tag_end(&text[at..])?));
        }
    }
    None
}

/// Behind the `>` of a tag, which may have others in its attributes.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in tag.char_indices() {
        match (quote, c) {
            (None, '>') => return Some(at + 1),
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), _) if open == c => quote = None,
            _ => {}
        }
    }
    None
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let tag = &tag[..tag_end(tag)? - 1];
    let mut rest = tag[1..].trim_start_matches(|c: char| !c.is_whitespace());
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let end = rest.find(|c: char| c.is_whitespace() || c == '=')?.max(1);
        let (key, after) = rest.split_at_checked(end)?;
        let mut value = "";
        rest = after.trim_start();
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(quote) => after[1..].split_once(quote)?,
                None => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            };
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(value.replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&"));
        }
    }
}

fn has_attribute(tag: &str, name: &str) -> bool {
    let end = tag_end(tag).unwrap_or(tag.len());
    let words = tag[..end].trim_end_matches(['>', '/']).split_whitespace().skip(1);
    attribute(tag, name).is_some() || words.into_iter().any(|word| word.eq_ignore_ascii_case(name))
}

/// The one a browser would take, as a plain `<img>`.
fn picture(inner: &str, is_dark: bool) -> String {
    let tags = |name: &'static str| {
        let mut at = 0;
        std::iter::from_fn(move || {
            let (start, _) = next_tag(inner, at, inner.len(), &[name])?;
            at = start + 1;
            Some(&inner[start..])
        })
    };
    let Some(image) = tags("img").next() else { return String::new() };
    let wanted = if is_dark { "dark" } else { "light" };
    let fits = |tag: &&str| match attribute(tag, "media") {
        Some(media) => media.contains("prefers-color-scheme") && media.contains(wanted),
        None => true,
    };
    let source = tags("source").find(fits).and_then(|tag| attribute(tag, "srcset"));
    let source = source.and_then(|set| Some(set.trim().split([' ', ',']).next()?.to_string()));
    let mut result = "<img".to_string();
    let source = source.filter(|source| !source.is_empty()).or_else(|| attribute(image, "src"));
    let others = ["alt", "title", "width", "height", "align"].map(|name| (name, attribute(image, name)));
    for (name, value) in [("src", source)].into_iter().chain(others) {
        if let Some(value) = value {
            let value = value.replace('&', "&amp;").replace('"', "&quot;");
            result.push_str(&format!(" {name}=\"{value}\""));
        }
    }
    result + ">"
}

fn video(tag: &str, inner: &str) -> String {
    let source = || next_tag(inner, 0, inner.len(), &["source"]).and_then(|(at, _)| attribute(&inner[at..], "src"));
    match attribute(tag, "src").or_else(source) {
        Some(address) => format!("\n\n{}\n\n", fenced(VIDEO, &address)),
        None => "[video]".into(),
    }
}

fn details(tag: &str, inner: &str) -> String {
    let summary = next_tag(inner, 0, inner.len(), &["summary"]);
    let summary = summary.and_then(|(start, name)| element(inner, start, name, &|_| true).map(|found| (start, found)));
    let (title, text) = match summary {
        Some((start, (title, end))) => (plain(&inner[title]), format!("{}{}", &inner[..start], &inner[end..])),
        None => (String::new(), inner.to_string()),
    };
    let title = if title.is_empty() { "Details".into() } else { title };
    let details = Details { title, is_open: has_attribute(tag, "open"), text: text.trim_matches('\n').to_string() };
    format!("\n\n{}\n\n", as_block(DETAILS, &details))
}

/// HTML without its tags.
fn plain(html: &str) -> String {
    let mut result = String::new();
    let mut is_tag = false;
    for c in html.chars() {
        match c {
            '<' => is_tag = true,
            '>' if is_tag => is_tag = false,
            _ if !is_tag => result.push(c),
            _ => {}
        }
    }
    let result = result.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
    result.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_headings(node: &Node, block: usize, is_dark: bool, found: &mut Vec<Heading>) {
    let new = |text: String, level, is_listed| Heading { text, anchor: String::new(), level, block, is_listed };
    match node {
        Node::Heading(heading) => found.push(new(node.to_string(), heading.depth, true)),
        Node::Html(html) => {
            let html = &html.value;
            let mut at = 0;
            while let Some((start, name)) = next_tag(html, at, html.len(), &["h1", "h2", "h3", "h4", "h5", "h6"]) {
                at = start + 1;
                if let Some((inner, _)) = element(html, start, name, &|_| true) {
                    found.push(new(plain(&html[inner]), name.as_bytes()[1] - b'0', false));
                }
            }
        }
        Node::Code(code) if code.lang.as_deref() == Some(DETAILS) => {
            let Ok(details) = serde_json::from_str::<Details>(&code.value) else { return };
            let inner = Source::new(&details.text, is_dark).headings;
            found.extend(inner.into_iter().map(|heading| Heading { block, ..heading }));
        }
        _ => {
            for child in node.children().into_iter().flatten() {
                find_headings(child, block, is_dark, found);
            }
        }
    }
}

/// As GitHub does it.
fn slug(text: &str) -> String {
    let kept = text.trim().chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '));
    kept.flat_map(char::to_lowercase).map(|c| if c == ' ' { '-' } else { c }).collect()
}

fn unique(slug: String, seen: &mut HashMap<String, usize>) -> String {
    let mut result = slug.clone();
    while seen.contains_key(&result) {
        let count = seen.get_mut(&slug).expect("the slug itself was seen before any with a number");
        *count += 1;
        result = format!("{slug}-{count}");
    }
    seen.insert(result.clone(), 0);
    result
}

/// Closes what is still open at the end of a text that is being written, so
/// that its marks do not show until the rest has come.
pub fn completed(text: &str) -> String {
    let mut result = text.to_string();
    let mut fence = None;
    let mut last = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let mark = line.trim_start();
        let ticks = mark.len() - mark.trim_start_matches(['`', '~']).len();
        match fence {
            Some((sign, length)) if ticks >= length && mark.starts_with(sign) => {
                (fence, last) = (None, at + line.len());
            }
            None if ticks >= 3 => fence = mark.chars().next().map(|sign| (sign, ticks)),
            // What is open ends with its paragraph.
            None if mark.trim().is_empty() => last = at + line.len(),
            _ => {}
        }
        at += line.len();
    }
    // The view shows an open block of code as one.
    if fence.is_some() {
        return result;
    }
    let part = &text[last..];
    let mut open: Vec<&str> = Vec::new();
    let mut link = None;
    let mut rest = part;
    while let Some(c) = rest.chars().next() {
        let offset = part.len() - rest.len();
        if c == '`' {
            let length = rest.len() - rest.trim_start_matches('`').len();
            let ticks = &rest[..length];
            match rest[length..].find(ticks) {
                Some(end) => rest = &rest[length + end + length..],
                None => {
                    // Nothing in code is a mark.
                    let has_text = !rest[length..].trim().is_empty();
                    result.truncate(result.trim_end().len());
                    if has_text {
                        result.push_str(ticks)
                    } else {
                        result.truncate(last + offset)
                    }
                    return result + &open.iter().rev().copied().collect::<String>();
                }
            }
            continue;
        }
        let mark = ["**", "__", "~~", "$$", "*", "_"].into_iter().find(|mark| rest.starts_with(mark));
        let length = match (mark, c) {
            (_, '\\') => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            (Some(mark), _) => {
                let before = part[..offset].chars().next_back();
                let after = rest[mark.len()..].chars().next();
                let is_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                let is_space = |c: Option<char>| c.is_none_or(char::is_whitespace);
                if open.last() == Some(&mark) && (!is_space(before) || mark == "$$") {
                    open.pop();
                } else if !is_space(after) && !(mark.contains('_') && is_word(before)) || mark == "$$" {
                    open.push(mark);
                } else if after.is_none() && is_space(before) {
                    // The mark came without what it marks.
                    result.truncate(last + offset);
                    break;
                }
                mark.len()
            }
            (None, '[') => {
                link = Some(offset);
                1
            }
            (None, ']') => {
                if !rest.starts_with("](") {
                    // Not a link, unless its address is still to come.
                    link = link.filter(|_| rest.len() == 1);
                    1
                } else {
                    match rest.find(')') {
                        Some(end) => {
                            link = None;
                            end + 1
                        }
                        None => {
                            // The text of the link, without half an address.
                            result.truncate(last + offset);
                            break;
                        }
                    }
                }
            }
            _ => c.len_utf8(),
        };
        rest = &rest[length.min(rest.len())..];
    }
    if let Some(start) = link {
        let start = last + start;
        let is_image = result[..start].ends_with('!');
        if is_image {
            result.truncate(start - 1);
        } else {
            result.remove(start);
        }
    }
    let end = result.trim_end().len();
    if !open.is_empty() {
        result.truncate(end);
    }
    result + &open.iter().rev().copied().collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headings(text: &str) -> Vec<(String, u8, usize)> {
        Source::new(text, true).headings.into_iter().map(|found| (found.anchor, found.level, found.block)).collect()
    }

    #[test]
    fn plain_text_stays_as_it_is() {
        for text in ["", "# A\n\ntext `$x` **b**\n", "```\n<details>\n$a$\n```\n", "a <b>c</b>\n"] {
            assert_eq!(Source::new(text, true).text, text);
        }
    }

    #[test]
    fn headings_have_anchors_like_on_github() {
        let text = "# Hello, *World*!\n\ntext\n\n## Příliš `x_y`\n\n## A\n### A\n<h2 align=\"center\">B &amp; c</h2>\n";
        let expected = [("#hello-world", 1, 0), ("#příliš-x_y", 2, 2), ("#a", 2, 3), ("#a-1", 3, 4), ("#b--c", 2, 5)];
        assert_eq!(headings(text), expected.map(|(anchor, level, block)| (anchor.to_string(), level, block)));
    }

    #[test]
    fn one_dollar_is_no_formula() {
        let text = "costs $5 or $6, not `$7` \\$8 $$x$$ https://a.b/$c\n";
        assert_eq!(Source::new(text, true).text, "costs \\$5 or \\$6, not `$7` \\$8 $$x$$ https://a.b/$c\n");
    }

    #[test]
    fn carried_files_become_blocks() {
        let text = "a\n@@@start file \"b \\\" c.txt\" {\"x\": 1}\n12345\n@@@end file \"other\"\n@@@end file \"b \\\" c.txt\"\nd";
        let size = "12345\n@@@end file \"other\"".len();
        let expected = format!("a\n```{FILE}\n{{\"name\":\"b \\\" c.txt\",\"size\":{size}}}\n```\nd");
        assert_eq!(with_carried_files(text), expected);
        assert_eq!(with_carried_files("@@@start x\n"), "@@@start x\n");
        assert!(with_carried_files("@@@start file \"a\"\n123").contains("\"size\":3"));
    }

    #[test]
    fn details_hold_what_they_hide() {
        let text = "a\n\n<details open>\n<summary><b>More</b> of it</summary>\n\n## Inside\n\n```rust\n</details>\n```\n\n</details>\n\n# After\n";
        let source = Source::new(text, true);
        let start = source.text.find('{').unwrap();
        let json = source.text[start..].lines().next().unwrap();
        let details: Details = serde_json::from_str(json).unwrap();
        assert_eq!((details.title.as_str(), details.is_open), ("More of it", true));
        assert_eq!(details.text, "## Inside\n\n```rust\n</details>\n```");
        assert_eq!(headings(text), [("#inside".to_string(), 2, 1), ("#after".to_string(), 1, 2)]);
    }

    #[test]
    fn a_picture_is_chosen_for_the_theme() {
        let text = concat!(
            "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"dark.png 2x, other.png\">\n",
            "<source media='(prefers-color-scheme: light)' srcset=light.png>\n",
            "<img alt=\"a &quot;b&quot;\" src=\"c.png\" width=300>\n</picture>\n",
        );
        let of = |is_dark| Source::new(text, is_dark).text;
        assert_eq!(of(true), "<img src=\"dark.png\" alt=\"a &quot;b&quot;\" width=\"300\">\n");
        assert_eq!(of(false), "<img src=\"light.png\" alt=\"a &quot;b&quot;\" width=\"300\">\n");
    }

    #[test]
    fn a_video_becomes_a_block() {
        let text = Source::new("<video controls>\n<source src=\"a b.mp4\">\n</video>\n", true).text;
        assert_eq!(text.trim(), format!("```{VIDEO}\na b.mp4\n```"));
        assert_eq!(Source::new("<video></video>\n", true).text.trim(), "[video]");
    }

    #[test]
    fn half_a_text_is_closed() {
        let cases = [
            ("a **b", "a **b**"),
            ("a **b *c", "a **b *c***"),
            ("a **b** c", "a **b** c"),
            ("a **", "a "),
            ("a * b", "a * b"),
            ("snake_case_name", "snake_case_name"),
            ("run `ls -l", "run `ls -l`"),
            ("run `", "run "),
            ("see [the page](https://a.", "see the page"),
            ("see [the pa", "see the pa"),
            ("see ![the pa", "see "),
            ("see [x](y) **z", "see [x](y) **z**"),
            ("**a\n\nb", "**a\n\nb"),
            ("```\n**a", "```\n**a"),
            ("- one\n- two ~~x", "- one\n- two ~~x~~"),
        ];
        for (text, expected) in cases {
            assert_eq!(completed(text), expected, "{text:?}");
        }
    }
}
