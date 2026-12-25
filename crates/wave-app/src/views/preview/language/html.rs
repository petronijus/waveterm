//! Help with HTML: its tags and attributes from Microsoft's data that Monaco
//! uses too, classes and ids, and what is in `<style>` and `<script>`.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use serde::Deserialize;

use super::css::{self, Entry};
use super::sheet::Syntax;
use super::syntax::Parsed;
use super::words::word;
use super::{About, CompletionItemKind, Completions, MAX_SYMBOLS, Spot, Suggestion, scope, script};

#[derive(Deserialize)]
struct Data {
    tags: Vec<Tag>,
    /// Those of every tag.
    attributes: Vec<Attribute>,
    /// What the `set` of an attribute allows.
    sets: HashMap<String, Vec<Entry>>,
}

#[derive(Deserialize)]
struct Tag {
    #[serde(flatten)]
    entry: Entry,
    /// It has no end.
    #[serde(default)]
    void: bool,
    #[serde(default)]
    attributes: Vec<Attribute>,
}

#[derive(Deserialize)]
struct Attribute {
    #[serde(flatten)]
    entry: Entry,
    #[serde(default)]
    set: String,
}

/// The set of attributes that are there or not, without a value.
const NO_VALUE: &str = "v";

static DATA: LazyLock<Data> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../web-data/html.json")).expect("the data comes with the app")
});

pub fn tags() -> impl Iterator<Item = &'static Entry> {
    DATA.tags.iter().map(|tag| &tag.entry)
}

fn tag(name: &str) -> Option<&'static Tag> {
    DATA.tags.iter().find(|tag| tag.entry.name.eq_ignore_ascii_case(name))
}

fn attributes_of(name: &str) -> impl Iterator<Item = &'static Attribute> {
    tag(name).into_iter().flat_map(|tag| &tag.attributes).chain(&DATA.attributes)
}

#[derive(Debug)]
struct Written {
    name: Range<usize>,
    is_end: bool,
    /// From `<` to behind `>`.
    range: Range<usize>,
    is_complete: bool,
    /// `<br/>`
    is_alone: bool,
    /// Names, and values without their quotes.
    attributes: Vec<(Range<usize>, Option<Range<usize>>)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Inside {
    Style(Syntax),
    Script(&'static str),
    Other,
}

struct Page<'a> {
    text: &'a str,
    tags: Vec<Written>,
    /// What is in `<style>` and `<script>`, and comments.
    raw: Vec<(Range<usize>, Inside)>,
}

impl<'a> Page<'a> {
    fn new(text: &'a str) -> Self {
        let mut page = Self { text, tags: Vec::new(), raw: Vec::new() };
        let mut at = 0;
        while let Some(start) = text[at..].find('<').map(|found| at + found) {
            let rest = &text[start..];
            if rest.starts_with("<!--") {
                let end = rest.find("-->").map_or(text.len(), |end| start + end + 3);
                page.raw.push((start..end, Inside::Other));
                at = end;
                continue;
            }
            let is_end = rest.starts_with("</");
            let name = start + 1 + usize::from(is_end);
            let length = text[name..].find(|c| !is_tag_name(c)).unwrap_or(text.len() - name);
            let name = name..name + length;
            // A tag being written has no name yet.
            let is_tag = length > 0 || matches!(rest.trim_end(), "<" | "</") || rest[1..].starts_with(['\n', '/']);
            if !is_tag {
                at = start + 1;
                continue;
            }
            let tag = page.tag(start, name, is_end);
            at = tag.range.end;
            let element = text[tag.name.clone()].to_ascii_lowercase();
            if tag.is_complete && !is_end && !tag.is_alone && matches!(element.as_str(), "style" | "script") {
                let inside = page.kind_of(&tag, element == "style");
                let end = format!("</{element}");
                let lower = text[at..].to_ascii_lowercase();
                let end = lower.find(&end).map_or(text.len(), |end| at + end);
                page.raw.push((at..end, inside));
                at = end;
            }
            page.tags.push(tag);
        }
        page
    }

    fn tag(&self, start: usize, name: Range<usize>, is_end: bool) -> Written {
        let text = self.text;
        let mut at = name.end;
        let mut attributes = Vec::new();
        let written = |end: usize, is_complete, attributes| Written {
            is_alone: text[..end].ends_with("/>"),
            range: start..end,
            name: name.clone(),
            is_end,
            is_complete,
            attributes,
        };
        loop {
            at = skip(text, at, |c| c.is_whitespace() || c == '/');
            match text[at..].chars().next() {
                Some('>') => return written(at + 1, true, attributes),
                // The next tag; this one is not finished.
                None | Some('<') => return written(at, false, attributes),
                Some(_) => {}
            }
            let own = at..skip(text, at, |c| !(c.is_whitespace() || "=></".contains(c)));
            at = own.end;
            if own.is_empty() {
                at += text[at..].chars().next().map_or(0, char::len_utf8);
            }
            let equals = skip(text, at, char::is_whitespace);
            if !text[equals..].starts_with('=') || own.is_empty() {
                if !own.is_empty() {
                    attributes.push((own, None));
                    continue;
                }
                if !text[equals..].starts_with('=') {
                    continue;
                }
            }
            let start = skip(text, equals + usize::from(text[equals..].starts_with('=')), char::is_whitespace);
            let value = match text[start..].chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let rest = &text[start + 1..];
                    let end = start + 1 + rest.find(quote).or(rest.find('>')).unwrap_or(rest.len());
                    at = end + usize::from(text[end..].starts_with(quote));
                    start + 1..end
                }
                _ => {
                    at = skip(text, start, |c| !(c.is_whitespace() || c == '>'));
                    start..at
                }
            };
            attributes.push((own, Some(value)));
        }
    }

    fn kind_of(&self, tag: &Written, is_style: bool) -> Inside {
        let value = |name: &str| self.value(tag, name).unwrap_or_default();
        if is_style {
            return Inside::Style(Syntax::of(value("lang")).unwrap_or(Syntax::Css));
        }
        match (value("type"), value("lang")) {
            (_, "ts" | "typescript") => Inside::Script("typescript"),
            (_, "tsx") => Inside::Script("tsx"),
            ("" | "module" | "text/javascript" | "application/javascript" | "text/babel", _) => {
                Inside::Script("javascript")
            }
            _ => Inside::Other,
        }
    }

    fn value(&self, tag: &Written, name: &str) -> Option<&'a str> {
        let (_, value) = tag.attributes.iter().find(|(own, _)| self.text[own.clone()].eq_ignore_ascii_case(name))?;
        value.clone().map(|value| &self.text[value])
    }

    fn raw_at(&self, offset: usize) -> Option<(Range<usize>, Inside)> {
        self.raw.iter().find(|(range, _)| range.start <= offset && offset <= range.end).cloned()
    }

    fn tag_at(&self, offset: usize) -> Option<&Written> {
        self.tags.iter().find(|tag| {
            tag.range.start < offset && (offset < tag.range.end || (offset == tag.range.end && !tag.is_complete))
        })
    }

    /// The tags that belong together, by their places in `tags`.
    fn pairs(&self) -> Vec<(usize, usize)> {
        let mut open: Vec<usize> = Vec::new();
        let mut pairs = Vec::new();
        for (at, own) in self.tags.iter().enumerate() {
            let name = &self.text[own.name.clone()];
            if !own.is_end {
                if !own.is_alone && !tag(name).is_some_and(|tag| tag.void) {
                    open.push(at);
                }
                continue;
            }
            let start =
                open.iter().rposition(|open| self.text[self.tags[*open].name.clone()].eq_ignore_ascii_case(name));
            if let Some(start) = start {
                pairs.push((open[start], at));
                open.truncate(start);
            }
        }
        pairs
    }

    /// The element around a place that has no end yet, else the innermost one.
    fn open_at(&self, offset: usize) -> Option<&'a str> {
        let pairs = self.pairs();
        let ends: HashMap<usize, usize> = pairs.into_iter().collect();
        let is_open = |(at, own): &(usize, &Written)| {
            let name = &self.text[own.name.clone()];
            let ends_later = ends.get(at).is_none_or(|end| self.tags[*end].range.end >= offset);
            !own.is_end && !own.is_alone && ends_later && !name.is_empty() && !tag(name).is_some_and(|tag| tag.void)
        };
        let before = self.tags.iter().enumerate().take_while(|(_, own)| own.range.start < offset);
        let around: Vec<_> = before.filter(is_open).collect();
        let (_, own) = around.iter().rev().find(|(at, _)| !ends.contains_key(at)).or(around.last())?;
        Some(&self.text[own.name.clone()])
    }

    /// Every class and id, with what names them: whether it is a class,
    /// where, and whether it is the id of an element.
    fn names(&self) -> Vec<(bool, Range<usize>, bool)> {
        let mut names = Vec::new();
        for own in &self.tags {
            for (attribute, value) in &own.attributes {
                let Some(value) = value.clone() else { continue };
                let attribute = self.text[attribute.clone()].to_ascii_lowercase();
                let words = |value: Range<usize>| {
                    let text = &self.text[value.clone()];
                    let start = move |word: &str| value.start + (word.as_ptr() as usize - text.as_ptr() as usize);
                    text.split_whitespace().map(move |word| start(word)..start(word) + word.len())
                };
                match attribute.as_str() {
                    "class" => names.extend(words(value).map(|word| (true, word, false))),
                    "id" => names.extend(words(value).map(|word| (false, word, true))),
                    "for" | "aria-labelledby" | "aria-describedby" | "aria-controls" | "list" | "form"
                    | "popovertarget" => names.extend(words(value).map(|word| (false, word, false))),
                    "href" if self.text[value.clone()].starts_with('#') && value.len() > 1 => {
                        names.push((false, value.start + 1..value.end, false));
                    }
                    _ => {}
                }
            }
        }
        for (range, inside) in &self.raw {
            if matches!(inside, Inside::Style(_)) {
                let own = css::classes_and_ids(&self.text[range.clone()]);
                names.extend(own.into_iter().map(|(is_class, name)| (is_class, shift(name, range.start), false)));
            }
        }
        names.sort_by_key(|(_, range, _)| range.start);
        names
    }

    fn name_at(&self, offset: usize) -> Option<(bool, Range<usize>)> {
        let names = self.names();
        let found = names.into_iter().find(|(_, range, _)| (range.start..=range.end).contains(&offset))?;
        Some((found.0, found.1))
    }
}

fn is_tag_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')
}

fn skip(text: &str, at: usize, is_skipped: impl Fn(char) -> bool) -> usize {
    text[at..].find(|c| !is_skipped(c)).map_or(text.len(), |length| at + length)
}

fn shift(range: Range<usize>, by: usize) -> Range<usize> {
    range.start + by..range.end + by
}

pub fn complete(text: &str, offset: usize) -> Option<Completions> {
    let page = Page::new(text);
    if let Some((range, inside)) = page.raw_at(offset) {
        let (part, at) = (&text[range.clone()], offset - range.start);
        let found = match inside {
            Inside::Style(syntax) => css::complete(part, at, syntax),
            Inside::Script(language) => {
                script::complete(&Parsed::new(part.into(), language)?, at, language != "javascript")
            }
            Inside::Other => None,
        }?;
        return Some(Completions { range: shift(found.range, range.start), ..found });
    }
    let own = page.tag_at(offset)?;
    if offset <= own.name.end {
        let range = own.name.start..own.name.end.max(offset);
        if !own.is_end {
            let suggestions = DATA.tags.iter().map(|tag| Suggestion {
                about: tag.entry.about.clone(),
                ..Suggestion::new(tag.entry.name.as_str(), CompletionItemKind::PROPERTY)
            });
            return Some(Completions { range, suggestions: suggestions.collect() });
        }
        let name = page.open_at(own.range.start)?;
        let end = if own.is_complete { "" } else { ">" };
        let suggestion =
            Suggestion { insert: format!("{name}{end}"), ..Suggestion::new(name, CompletionItemKind::PROPERTY) };
        return Some(Completions { range, suggestions: vec![suggestion] });
    }
    if own.is_end {
        return None;
    }
    let element = &text[own.name.clone()];
    let is_in = |range: &Range<usize>| range.start <= offset && offset <= range.end;
    let valued = own.attributes.iter().find(|(_, value)| value.as_ref().is_some_and(is_in));
    if let Some((attribute, _)) = valued {
        let range = word(text, offset, |c| !c.is_whitespace() && !"\"'<>=#".contains(c));
        let suggestions = values(&page, element, &text[attribute.clone()], &range);
        return Some(Completions { range, suggestions });
    }
    let range = own.attributes.iter().find(|(name, _)| is_in(name)).map_or(offset..offset, |(name, _)| name.clone());
    if text[..range.start].ends_with(['"', '\'', '=']) {
        return None;
    }
    let taken: HashSet<&str> =
        own.attributes.iter().filter(|(name, _)| *name != range).map(|(name, _)| &text[name.clone()]).collect();
    let has_value = text[range.end..].starts_with('=');
    let mut seen = HashSet::new();
    let suggestions = attributes_of(element)
        .filter(|attribute| !taken.contains(attribute.entry.name.as_str()) && seen.insert(&attribute.entry.name))
        .map(|attribute| {
            let name = attribute.entry.name.as_str();
            let end = if attribute.set == NO_VALUE || has_value { "" } else { "=" };
            Suggestion {
                insert: format!("{name}{end}"),
                about: attribute.entry.about.clone(),
                ..Suggestion::new(name, CompletionItemKind::VALUE)
            }
        });
    Some(Completions { range, suggestions: suggestions.collect() })
}

fn values(page: &Page, element: &str, attribute: &str, typed: &Range<usize>) -> Vec<Suggestion> {
    if matches!(attribute, "class" | "id" | "for" | "href") {
        let mut seen = HashSet::new();
        let names = page.names().into_iter().filter(|(is_class, range, _)| {
            *is_class == (attribute == "class") && range != typed && seen.insert(&page.text[range.clone()])
        });
        return names.map(|(_, range, _)| Suggestion::new(&page.text[range], CompletionItemKind::REFERENCE)).collect();
    }
    let set = attributes_of(element).find(|own| own.entry.name.eq_ignore_ascii_case(attribute)).map(|own| &own.set);
    let values = set.and_then(|set| DATA.sets.get(set)).into_iter().flatten();
    values
        .map(|value| Suggestion {
            about: value.about.clone(),
            ..Suggestion::new(value.name.as_str(), CompletionItemKind::VALUE)
        })
        .collect()
}

pub fn about(text: &str, offset: usize) -> Option<About> {
    let page = Page::new(text);
    if let Some((range, inside)) = page.raw_at(offset) {
        let (part, at) = (&text[range.clone()], offset - range.start);
        let found = match inside {
            Inside::Style(syntax) => css::about(part, at, syntax),
            Inside::Script(language) => script::about(&Parsed::new(part.into(), language)?, at),
            Inside::Other => None,
        }?;
        return Some(About { range: shift(found.range, range.start), ..found });
    }
    let own = page.tag_at(offset)?;
    let element = &text[own.name.clone()];
    let tell = |range: &Range<usize>, title: String, about: &str| About {
        range: range.clone(),
        text: format!("`{title}`\n\n{about}").trim_end().into(),
    };
    if own.name.contains(&offset) {
        return Some(tell(&own.name, format!("<{element}>"), &tag(element)?.entry.about));
    }
    let (name, _) = own.attributes.iter().find(|(name, _)| name.contains(&offset))?;
    let attribute = attributes_of(element).find(|own| own.entry.name.eq_ignore_ascii_case(&text[name.clone()]))?;
    Some(tell(name, attribute.entry.name.clone(), &attribute.entry.about))
}

/// An id leads to its element, a class to its first rule.
pub fn definition(text: &str, offset: usize) -> Option<(Range<usize>, Range<usize>)> {
    let page = Page::new(text);
    if let Some((is_class, name)) = page.name_at(offset) {
        let is_same = |(own, range, _): &&(bool, Range<usize>, bool)| {
            *own == is_class && text[range.clone()] == text[name.clone()]
        };
        let names = page.names();
        let mut same = names.iter().filter(is_same);
        let is_target = |(_, range, is_id): &&(bool, Range<usize>, bool)| {
            *is_id || (is_class && page.raw_at(range.start).is_some())
        };
        return Some((name.clone(), same.find(is_target)?.1.clone()));
    }
    let (range, inside) = page.raw_at(offset)?;
    let (part, at) = (&text[range.clone()], offset - range.start);
    let (from, to) = match inside {
        Inside::Style(syntax) => css::definition(part, at, syntax),
        Inside::Script(language) => script::definition(&Parsed::new(part.into(), language)?, at),
        Inside::Other => None,
    }?;
    Some((shift(from, range.start), shift(to, range.start)))
}

pub fn occurrences(text: &str, offset: usize) -> Vec<Range<usize>> {
    let page = Page::new(text);
    if let Some((is_class, name)) = page.name_at(offset) {
        let names = page.names().into_iter();
        let same = names.filter(|(own, range, _)| *own == is_class && text[range.clone()] == text[name.clone()]);
        return same.map(|(_, range, _)| range).collect();
    }
    if let Some((range, inside)) = page.raw_at(offset) {
        let (part, at) = (&text[range.clone()], offset - range.start);
        let found = match inside {
            Inside::Style(syntax) => css::occurrences(part, at, syntax),
            Inside::Script(language) => Parsed::new(part.into(), language)
                .map(|parsed| scope::Names::of(&parsed).occurrences(at))
                .unwrap_or_default(),
            Inside::Other => Vec::new(),
        };
        return found.into_iter().map(|found| shift(found, range.start)).collect();
    }
    matching_tags(text, offset).map(|(start, end)| vec![start, end]).unwrap_or_default()
}

/// The elements, as a selector would name them.
pub fn outline(text: &str) -> Vec<Spot> {
    let page = Page::new(text);
    let ends: HashMap<usize, usize> = page.pairs().into_iter().collect();
    let mut around: Vec<usize> = Vec::new();
    let mut found = Vec::new();
    for (at, own) in page.tags.iter().enumerate().filter(|(_, own)| !own.is_end && !own.name.is_empty()) {
        around.retain(|end| at < *end);
        let mut name = text[own.name.clone()].to_string();
        let id = page.value(own, "id").into_iter().map(|id| ('#', id.trim()));
        let classes = page.value(own, "class").into_iter().flat_map(str::split_whitespace).map(|class| ('.', class));
        for (sign, part) in id.chain(classes).filter(|(_, part)| !part.is_empty()) {
            name.push(sign);
            name.push_str(part);
        }
        found.push(Spot { name, detail: "element", depth: around.len(), range: own.name.clone() });
        if found.len() == MAX_SYMBOLS {
            break;
        }
        around.extend(ends.get(&at));
    }
    found
}

/// The names of an element's two tags, if the caret is in one of them.
pub fn matching_tags(text: &str, offset: usize) -> Option<(Range<usize>, Range<usize>)> {
    let page = Page::new(text);
    let is_at = |tag: &Written| (tag.name.start..=tag.name.end).contains(&offset);
    let pairs = page.pairs().into_iter();
    let mut pairs = pairs.map(|(start, end)| (&page.tags[start], &page.tags[end]));
    let (start, end) = pairs.find(|(start, end)| is_at(start) || is_at(end))?;
    Some((start.name.clone(), end.name.clone()))
}

pub fn rename(text: &str, offset: usize, new: &str) -> Result<Vec<(Range<usize>, String)>, String> {
    let page = Page::new(text);
    let is_name = !new.is_empty() && !new.contains(|c: char| c.is_whitespace() || "\"'<>=/".contains(c));
    let all = |ranges: Vec<Range<usize>>| {
        if !is_name {
            return Err(format!("“{new}” is no name."));
        }
        Ok(ranges.into_iter().map(|range| (range, new.to_string())).collect())
    };
    if page.name_at(offset).is_some() {
        return all(occurrences(text, offset));
    }
    if let Some((range, inside)) = page.raw_at(offset) {
        let (part, at) = (&text[range.clone()], offset - range.start);
        let edits = match inside {
            Inside::Style(syntax) => css::rename(part, at, new, syntax)?,
            Inside::Script(language) => {
                let parsed = Parsed::new(part.into(), language).ok_or("The script cannot be read.")?;
                scope::Names::of(&parsed).rename(at, new)?
            }
            Inside::Other => Vec::new(),
        };
        return Ok(edits.into_iter().map(|(edit, new)| (shift(edit, range.start), new)).collect());
    }
    if let Some((start, end)) = matching_tags(text, offset) {
        return all(vec![start, end]);
    }
    Err("There is no name here that can be changed.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(marked: &str) -> (String, usize) {
        (marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    fn take(marked: &str, label: &str) -> Option<String> {
        let (mut text, offset) = read(marked);
        let found = complete(&text, offset)?;
        let suggestion = found.suggestions.into_iter().find(|suggestion| suggestion.label == label)?;
        text.replace_range(found.range, &suggestion.insert);
        Some(text)
    }

    #[test]
    fn suggestions_fit_the_place() {
        for (from, label, to) in [
            ("<p><se|", "section", "<p><section"),
            ("<|", "div", "<div"),
            ("<div><p>a</|", "p", "<div><p>a</p>"),
            ("<div><p>a</p></|></x>", "div", "<div><p>a</p></div></x>"),
            ("<input ty|>", "type", "<input type=>"),
            ("<input di|>", "disabled", "<input disabled>"),
            ("<input type=\"che|\">", "checkbox", "<input type=\"checkbox\">"),
            ("<a |>", "href", "<a href=>"),
            ("<style>.big {}</style><p class=\"a b|\">", "big", "<style>.big {}</style><p class=\"a big\">"),
            ("<style>a { dis| }</style>", "display", "<style>a { display:  }</style>"),
            ("<script>const one = 1; o|</script>", "one", "<script>const one = 1; one</script>"),
        ] {
            assert_eq!(take(from, label).as_deref(), Some(to), "from {from}");
        }
        let nothing = |marked: &str| {
            let (text, offset) = read(marked);
            complete(&text, offset).is_none()
        };
        assert!(nothing("<p>se|</p>") && nothing("<!-- <se| -->") && nothing("a < b|"));
    }

    #[test]
    fn names_change_where_they_mean_the_same() {
        let renamed = |marked: &str| {
            let (mut text, offset) = read(marked);
            for (range, new) in rename(&text, offset, "x")?.into_iter().rev() {
                text.replace_range(range, &new);
            }
            Ok::<_, String>(text)
        };
        for (from, to) in [
            ("<d|iv><div></div></div>", "<x><div></div></x>"),
            ("<style>.a, #a {}</style><p class=\"b |a\" id=a>", "<style>.x, #a {}</style><p class=\"b x\" id=a>"),
            ("<label for=\"|a\"><a href='#a'><i id=\"a\">", "<label for=\"x\"><a href='#x'><i id=\"x\">"),
            ("<p a><script>let |a; a</script>", "<p a><script>let x; x</script>"),
        ] {
            assert_eq!(renamed(from).as_deref(), Ok(to), "from {from}");
        }
        assert!(renamed("<p>a|</p>").is_err());
    }

    #[test]
    fn tags_and_attributes_tell_what_they_are() {
        let tell = |marked: &str| {
            let (text, offset) = read(marked);
            about(&text, offset).map(|about| about.text)
        };
        assert!(tell("<di|v>").unwrap().starts_with("`<div>`\n\n"));
        assert!(tell("<a hr|ef='x'>").unwrap().starts_with("`href`"));
        assert_eq!(tell("<p>di|v</p>"), None);
    }

    #[test]
    fn a_tag_finds_its_other_one() {
        let text = "<ul><li><br><li>a</li></ul>";
        assert_eq!(matching_tags(text, 2), Some((1..3, 24..26)));
        assert_eq!(matching_tags(text, 14), Some((13..15, 19..21)));
        assert_eq!(matching_tags(text, 6), None);
    }

    #[test]
    fn a_broken_page_ends() {
        for text in ["<a =", "<a b=\"", "<a =x>", "<style>", "<a / =\">", "</", "<é ž=š", "<a \"\" '>"] {
            Page::new(text);
        }
    }
}
