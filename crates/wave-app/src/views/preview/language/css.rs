//! Help with CSS, SCSS and Less: what the browsers know, from Microsoft's data
//! that Monaco uses too, and the names a style sheet gives itself.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use serde::Deserialize;

use super::sheet::{End, Sheet, Statement, Syntax, is_name};
use super::words::word;
use super::{About, CompletionItemKind, Completions, Suggestion};
use crate::views::preview::checks::Mistake;

#[derive(Deserialize)]
struct Data {
    /// The most used first.
    properties: Vec<Property>,
    rules: Vec<Entry>,
    pseudo_classes: Vec<Entry>,
    pseudo_elements: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Property {
    name: String,
    about: String,
    syntax: String,
    /// What its value may be besides the words in `values`.
    kinds: Vec<String>,
    values: Vec<Entry>,
    /// Only in this rule, such as `@font-face`.
    of: String,
    /// Browsers never agreed on it, or gave it up.
    old: bool,
}

#[derive(Deserialize)]
pub struct Entry {
    pub name: String,
    #[serde(default)]
    pub about: String,
}

static DATA: LazyLock<Data> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../web-data/css.json")).expect("the data comes with the app")
});

const COLORS: &str = "aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet \
    brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan \
    darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred \
    darksalmon darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue \
    dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray \
    green greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen \
    lemonchiffon lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink \
    lightsalmon lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen \
    linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue \
    mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream mistyrose moccasin navajowhite navy \
    oldlace olive olivedrab orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred papayawhip \
    peachpuff peru pink plum powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown \
    seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal \
    thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen transparent currentcolor";

/// What the kinds of a property stand for: words, and functions to call.
const KINDS: [(&str, &str, &str); 9] = [
    ("color", "", "rgb hsl oklch oklab color-mix light-dark"),
    ("length", "", "calc min max clamp"),
    ("image", "none", "url linear-gradient radial-gradient conic-gradient repeating-linear-gradient image-set"),
    ("line-style", "none hidden dotted dashed solid double groove ridge inset outset", ""),
    ("line-width", "thin medium thick", ""),
    ("repeat", "repeat repeat-x repeat-y no-repeat round space", ""),
    ("position", "top right bottom left center", ""),
    ("box", "border-box padding-box content-box", ""),
    ("timing-function", "ease ease-in ease-out ease-in-out linear step-start step-end", "cubic-bezier steps linear"),
];
const SCSS_RULES: &str =
    "at-root debug each else error extend for forward function if include mixin return use warn while";
/// Of SCSS, Less, tools, and rules newer than the data.
const MORE_RULES: &str = "apply config custom-media custom-selector plugin position-try reference responsive screen \
    source tailwind theme utility variant variants when";
const MEDIA: &str = "all and not only print screen";
const FEATURES: &str = "aspect-ratio color-gamut display-mode forced-colors height hover max-height max-width \
    min-height min-width orientation pointer prefers-color-scheme prefers-contrast prefers-reduced-motion resolution \
    width";
const FOR_EVERY: &str = "inherit initial unset revert revert-layer";

fn property(name: &str) -> Option<&'static Property> {
    DATA.properties.iter().find(|property| property.name == name)
}

fn many(words: &str, kind: CompletionItemKind) -> impl Iterator<Item = Suggestion> {
    words.split_whitespace().map(move |word| Suggestion::new(word, kind))
}

fn entry(entry: &Entry, kind: CompletionItemKind) -> Suggestion {
    Suggestion { about: entry.about.clone(), ..Suggestion::new(entry.name.as_str(), kind) }
}

pub fn complete(text: &str, offset: usize, syntax: Syntax) -> Option<Completions> {
    let sheet = Sheet::new(text, syntax);
    if sheet.is_caret_quiet(offset) {
        return None;
    }
    let names = Names::of(&sheet);
    let bare = word(text, offset, is_name);
    let sign = text[..bare.start].chars().next_back().filter(|c| "$@%.#:&!".contains(*c));
    let range = bare.start - usize::from(sign.is_some())..bare.end;
    let head = sheet.head(offset);
    let block = sheet.block_at(offset);
    let is_first_word = head.trim_start().len() <= offset - range.start;
    let variables = || match syntax {
        Syntax::Css => Vec::new(),
        _ => names.offered(NameKind::Variable, block, offset),
    };
    let suggestions = if let Some(rule) = sheet.rule(head) {
        if is_first_word && head.len() == rule.len() + 1 {
            let mut found: Vec<Suggestion> =
                DATA.rules.iter().map(|rule| entry(rule, CompletionItemKind::KEYWORD)).collect();
            let own = if syntax == Syntax::Scss { SCSS_RULES } else { "" };
            found.extend(
                own.split(' ')
                    .filter(|name| !name.is_empty())
                    .map(|name| Suggestion::new(format!("@{name}"), CompletionItemKind::KEYWORD)),
            );
            if syntax == Syntax::Less {
                found.extend(variables());
            }
            found
        } else {
            let mut found = match rule {
                "include" => names.offered(NameKind::Mixin, block, offset),
                "extend" => {
                    let mut found = names.offered(NameKind::Placeholder, block, offset);
                    found.extend(names.offered(NameKind::Class, block, offset));
                    found
                }
                "media" => {
                    let mut found: Vec<_> = many(MEDIA, CompletionItemKind::KEYWORD).collect();
                    found.extend(many(FEATURES, CompletionItemKind::PROPERTY));
                    found
                }
                "return" | "if" | "else" => names.offered(NameKind::Function, block, offset),
                _ => Vec::new(),
            };
            found.extend(variables());
            found
        }
    } else if let Some(name) = value_of(&sheet, head, offset, block) {
        if sign == Some('#') {
            return None;
        }
        let mut found = values(&name, &names, block, offset);
        found.extend(variables());
        found.extend(names.offered(NameKind::Function, block, offset));
        if sign == Some('!') {
            found = vec![Suggestion::new("!important", CompletionItemKind::KEYWORD)];
            if syntax == Syntax::Scss && name.starts_with('$') {
                found.extend(many("!default !global", CompletionItemKind::KEYWORD));
            }
        }
        found
    } else {
        let mut found = Vec::new();
        if sheet.has_properties(block) && is_first_word && matches!(sign, None | Some('$' | '@' | '.' | '&')) {
            if sign.is_none() {
                found.extend(properties(&sheet, block, text[range.end..].trim_start().starts_with(':')));
            }
            found.extend(variables());
        }
        if !sheet.has_properties(block) || syntax != Syntax::Css || head.contains(['&', '>', '~', ' ']) {
            found.extend(selectors(&names, sign, text[..range.start].ends_with(':'), block, offset));
        }
        found
    };
    // The sign belongs to the word only for names that begin with it.
    let has_signs = suggestions.iter().any(|suggestion| suggestion.label.starts_with(|c| Some(c) == sign));
    let range = match sign {
        Some(':') if text[..range.start].ends_with(':') && has_signs => range.start - 1..range.end,
        Some(_) if has_signs => range,
        _ => bare,
    };
    (!text[range.start..offset].starts_with(|c: char| c.is_ascii_digit())).then_some(Completions { range, suggestions })
}

/// The property whose value is written at the end of a statement's start.
fn value_of(sheet: &Sheet, head: &str, offset: usize, block: Option<usize>) -> Option<String> {
    let colon = sheet.colon(offset - head.len()..offset)?;
    let colon = colon - (offset - head.len());
    let name = head[..colon].trim();
    let is_variable = name.starts_with("--") || name.starts_with(['$', '@']);
    let has_space = head[colon + 1..].starts_with(char::is_whitespace);
    let is_word = !name.is_empty() && name.chars().all(is_name);
    let is_property = is_word && sheet.has_properties(block) && (property(name).is_some() || has_space);
    (is_variable || is_property).then(|| name.to_string())
}

fn properties(sheet: &Sheet, block: Option<usize>, has_colon: bool) -> Vec<Suggestion> {
    let rule = block.and_then(|block| sheet.rule(sheet.prelude(block)));
    let own_rule = rule.map(|rule| format!("@{rule}")).filter(|rule| DATA.properties.iter().any(|p| p.of == *rule));
    let fits = |property: &&Property| match &own_rule {
        Some(rule) => property.of == *rule,
        None => property.of.is_empty() && !property.old,
    };
    let suggestion = |property: &Property| Suggestion {
        insert: if has_colon { property.name.clone() } else { format!("{}: ", property.name) },
        about: describe(property),
        ..Suggestion::new(property.name.as_str(), CompletionItemKind::PROPERTY)
    };
    DATA.properties.iter().filter(fits).map(suggestion).collect()
}

fn values(name: &str, names: &Names, block: Option<usize>, offset: usize) -> Vec<Suggestion> {
    let mut found: Vec<Suggestion> = Vec::new();
    // In a variable a colour is as likely as anything.
    let colors_only = Property { kinds: vec!["color".into()], ..Default::default() };
    let property = property(name).unwrap_or(&colors_only);
    found.extend(property.values.iter().map(|value| entry(value, CompletionItemKind::VALUE)));
    let function = |name: &str| {
        let insert = format!("{name}(");
        Suggestion { insert, ..Suggestion::new(format!("{name}()"), CompletionItemKind::FUNCTION) }
    };
    for (_, words, functions) in KINDS.iter().filter(|(kind, ..)| property.kinds.iter().any(|own| own == kind)) {
        found.extend(many(words, CompletionItemKind::VALUE));
        found.extend(functions.split_whitespace().map(function));
    }
    if matches!(name, "animation" | "animation-name") {
        found.extend(names.offered(NameKind::Keyframes, block, offset));
    }
    let custom = names.offered(NameKind::Custom, block, offset);
    if !custom.is_empty() {
        found.push(function("var"));
        // Inside of `var()` only the name is missing.
        let is_in_var = names.sheet.text[..offset].trim_end_matches(is_name).ends_with("var(");
        found.extend(custom.into_iter().map(|custom| {
            let insert = if is_in_var { custom.label.clone() } else { format!("var({})", custom.label) };
            Suggestion { insert, ..custom }
        }));
    }
    if property.kinds.iter().any(|kind| kind == "color") {
        found.extend(many(COLORS, CompletionItemKind::COLOR));
    }
    found.extend(many(FOR_EVERY, CompletionItemKind::KEYWORD));
    let mut seen = HashSet::new();
    found.retain(|suggestion| seen.insert(suggestion.label.clone()));
    found
}

fn selectors(
    names: &Names,
    sign: Option<char>,
    is_element: bool,
    block: Option<usize>,
    offset: usize,
) -> Vec<Suggestion> {
    match sign {
        Some(':') => {
            let mut found: Vec<Suggestion> = Vec::new();
            if !is_element {
                found.extend(DATA.pseudo_classes.iter().map(|own| entry(own, CompletionItemKind::FUNCTION)));
            }
            found.extend(DATA.pseudo_elements.iter().map(|own| entry(own, CompletionItemKind::FUNCTION)));
            let mut seen = HashSet::new();
            found.retain(|suggestion| seen.insert(suggestion.label.clone()));
            found
        }
        Some('.') => names.offered(NameKind::Class, block, offset),
        Some('#') => names.offered(NameKind::Id, block, offset),
        Some('%') => names.offered(NameKind::Placeholder, block, offset),
        None => super::html::tags().map(|tag| entry(tag, CompletionItemKind::CLASS)).collect(),
        _ => Vec::new(),
    }
}

fn describe(property: &Property) -> String {
    let mut text = property.about.clone();
    if !property.syntax.is_empty() {
        text += &format!("\n\nSyntax: `{}`", property.syntax);
    }
    if property.old {
        text += "\n\nNot every browser knows it.";
    }
    text.trim_start().into()
}

pub fn about(text: &str, offset: usize, syntax: Syntax) -> Option<About> {
    let sheet = Sheet::new(text, syntax);
    if sheet.is_quiet(offset) {
        return None;
    }
    let names = Names::of(&sheet);
    if let Some(mention) = names.at(offset) {
        let definition = names.definition(mention)?;
        let text = format!("```{}\n{}\n```", language(syntax), names.declaration(definition));
        return Some(About { range: mention.range.clone(), text });
    }
    let bare = word(text, offset, is_name);
    let name = &text[bare.clone()];
    let after = sheet.statements.partition_point(|statement| statement.range.start <= offset);
    let statement = &sheet.statements[after.checked_sub(1)?];
    if !(statement.range.start..=statement.range.end).contains(&offset) || name.is_empty() {
        return None;
    }
    let found = |range: Range<usize>, title: &str, about: &str| {
        let text = format!("`{title}`{}{about}", if about.is_empty() { "" } else { "\n\n" });
        Some(About { range, text })
    };
    let before = &text[..bare.start];
    if before.ends_with('@') {
        let rule = DATA.rules.iter().find(|rule| rule.name[1..] == *name)?;
        return found(bare.start - 1..bare.end, &rule.name, &rule.about);
    }
    if let Some((declared, _)) = sheet.declaration(statement) {
        let property = property(&text[declared.clone()])?;
        if declared.contains(&bare.start) {
            return found(declared, &property.name, &describe(property));
        }
        let value = property.values.iter().find(|value| value.name == name)?;
        return found(bare, &value.name, &value.about);
    }
    if before.ends_with(':') {
        let pseudo = DATA.pseudo_classes.iter().chain(&DATA.pseudo_elements);
        let own = pseudo.into_iter().find(|own| own.name.trim_start_matches(':') == name)?;
        return found(bare, &own.name, &own.about);
    }
    let tag = super::html::tags().find(|tag| tag.name == name)?;
    let is_tag = matches!(statement.end, End::Block(_)) && !before.ends_with(['.', '#', '%', '[']);
    is_tag.then(|| found(bare, &format!("<{name}>"), &tag.about))?
}

fn language(syntax: Syntax) -> &'static str {
    match syntax {
        Syntax::Css => "css",
        Syntax::Scss => "scss",
        Syntax::Less => "less",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NameKind {
    /// `--a`
    Custom,
    /// `$a` or `@a`
    Variable,
    Mixin,
    Function,
    Keyframes,
    Placeholder,
    /// In Less also a mixin.
    Class,
    Id,
}

#[derive(Debug)]
struct Mention {
    range: Range<usize>,
    kind: NameKind,
    is_definition: bool,
    statement: usize,
    /// Where it would be declared.
    block: Option<usize>,
}

struct Names<'a> {
    sheet: &'a Sheet<'a>,
    mentions: Vec<Mention>,
}

impl<'a> Names<'a> {
    fn of(sheet: &'a Sheet<'a>) -> Self {
        let mut names = Self { sheet, mentions: Vec::new() };
        for index in 0..sheet.statements.len() {
            names.read(index);
        }
        let defined: HashSet<(NameKind, &str)> =
            names.mentions.iter().filter(|name| name.is_definition).map(|name| (name.kind, names.text(name))).collect();
        // Words that are names only if something has them.
        let is_known = |mention: &Mention| {
            !matches!(mention.kind, NameKind::Function | NameKind::Keyframes)
                || defined.contains(&(mention.kind, &sheet.text[mention.range.clone()]))
        };
        let mentions = std::mem::take(&mut names.mentions);
        names.mentions = mentions.into_iter().filter(is_known).collect();
        names
    }

    fn text(&self, mention: &Mention) -> &'a str {
        &self.sheet.text[mention.range.clone()]
    }

    fn read(&mut self, index: usize) {
        let (sheet, text) = (self.sheet, self.sheet.text);
        let statement: &Statement = &sheet.statements[index];
        let rule = sheet.rule(&text[statement.range.clone()]).unwrap_or_default();
        let declaration = sheet.declaration(statement);
        let own_name = declaration.as_ref().map(|(name, _)| name.start);
        let value_start = declaration.as_ref().map_or(usize::MAX, |(_, value)| value.start);
        let property = declaration.map(|(name, _)| &text[name]).unwrap_or_default();
        let inner = if let End::Block(block) = statement.end { Some(block) } else { None };
        let is_selector = (rule.is_empty() && own_name.is_none()) || rule == "extend";
        let has_parameters = matches!(rule, "mixin" | "function")
            || (sheet.syntax == Syntax::Less && inner.is_some() && rule.is_empty());
        let mut depth = 0;
        let mut at = statement.range.start;
        while at < statement.range.end {
            let c = text[at..].chars().next().unwrap_or_default();
            if sheet.is_quiet(at) {
                at += c.len_utf8();
                continue;
            }
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            let name_start = at + if "$@.#%".contains(c) { c.len_utf8() } else { 0 };
            // `@{name}` and `#{$name}`
            let is_put_in = c == '@' && text[name_start..].starts_with('{');
            let name_start = name_start + usize::from(is_put_in);
            let length = text[name_start..].find(|c| !is_name(c)).unwrap_or(text.len() - name_start);
            if length == 0 {
                at += c.len_utf8();
                continue;
            }
            let range = name_start..name_start + length;
            let (before, after) = (&text[statement.range.start..at], &text[range.end..statement.range.end]);
            let first = text[range.clone()].chars().next().unwrap_or_default();
            let is_number = first.is_ascii_digit();
            let is_after_word = before.ends_with(|c: char| is_name(c) || c == ')');
            at = range.end;
            let is_own = own_name == Some(range.start) || own_name.is_some_and(|own| own + 1 == range.start);
            // The first name of a parameter, not of its default.
            let part = before.rsplit(['(', ',', ';']).next().unwrap_or_default();
            let is_parameter = has_parameters && depth == 1 && part.trim().is_empty();
            let found = match c {
                _ if text[range.clone()].starts_with("--") => {
                    Some((NameKind::Custom, is_own || (rule == "property" && depth == 0)))
                }
                '$' if sheet.syntax == Syntax::Scss && !before.ends_with('.') => {
                    let is_loop =
                        matches!(rule, "each" | "for") && !before.contains(" in ") && !before.contains(" from ");
                    let is_argument = !is_parameter && depth > 0 && after.trim_start().starts_with(':');
                    (!is_argument).then_some((NameKind::Variable, is_own || is_parameter || is_loop))
                }
                '@' if sheet.syntax == Syntax::Less => {
                    let is_rule = before.is_empty() && !rule.is_empty() && !after.starts_with('(');
                    (!is_rule).then_some((NameKind::Variable, is_own || is_parameter))
                }
                '%' if is_selector && !is_after_word => Some((NameKind::Placeholder, inner.is_some())),
                '.' if is_selector && !is_number && depth == 0 => Some((NameKind::Class, inner.is_some())),
                '#' if is_selector && depth == 0 && !text[name_start..].starts_with('{') => {
                    Some((NameKind::Id, inner.is_some()))
                }
                '$' | '@' | '.' | '#' | '%' => None,
                _ if rule == "mixin" && depth == 0 && before.trim_end().ends_with("mixin") => {
                    Some((NameKind::Mixin, true))
                }
                _ if rule == "include" && depth == 0 && !after.starts_with('.') && !before.ends_with('.') => {
                    before.trim_end().ends_with("include").then_some((NameKind::Mixin, false))
                }
                _ if rule == "function" && before.trim_end().ends_with("function") => Some((NameKind::Function, true)),
                _ if rule.ends_with("keyframes") && before.trim_end().ends_with("keyframes") => {
                    Some((NameKind::Keyframes, true))
                }
                _ if after.starts_with('(') && !before.ends_with('.') => Some((NameKind::Function, false)),
                _ if range.start >= value_start && matches!(property, "animation" | "animation-name") => {
                    Some((NameKind::Keyframes, false))
                }
                _ => None,
            };
            let Some((kind, is_definition)) = found else { continue };
            let is_inner = is_parameter || (matches!(rule, "each" | "for") && is_definition);
            let block = if is_inner { inner } else { statement.block };
            self.mentions.push(Mention { range, kind, is_definition, statement: index, block });
        }
    }

    fn at(&self, offset: usize) -> Option<&Mention> {
        self.mentions.iter().find(|mention| {
            // With the sign before it.
            let start = mention.range.start - usize::from(!self.text(mention).starts_with("--"));
            (start..=mention.range.end).contains(&offset)
        })
    }

    fn blocks_from(&self, block: Option<usize>) -> impl Iterator<Item = usize> {
        std::iter::successors(block, |block| self.sheet.blocks[*block].parent)
    }

    /// The block a variable belongs to; none for the whole sheet.
    fn home(&self, name: &str, block: Option<usize>) -> Option<usize> {
        let declares = |block: Option<usize>| {
            self.mentions.iter().any(|mention| {
                mention.kind == NameKind::Variable
                    && mention.is_definition
                    && mention.block == block
                    && self.text(mention) == name
            })
        };
        let mut homes = self.blocks_from(block).filter(|block| declares(Some(*block)));
        if self.sheet.syntax == Syntax::Less {
            return homes.next();
        }
        // In SCSS a value given further in goes to the variable around it,
        // but to one of the whole sheet only from `@if` and loops.
        let home = homes.last()?;
        let is_flow = |block: usize| {
            let rule = self.sheet.rule(self.sheet.prelude(block));
            matches!(rule, Some("if" | "else" | "each" | "for" | "while"))
        };
        let is_parameter = self.mentions.iter().any(|mention| {
            mention.is_definition
                && mention.block == Some(home)
                && self.text(mention) == name
                && self.sheet.statements[mention.statement].end == End::Block(home)
        });
        let is_of_sheet = !is_parameter && self.blocks_from(Some(home)).all(is_flow) && declares(None);
        (!is_of_sheet).then_some(home)
    }

    fn is_same(&self, one: &Mention, other: &Mention) -> bool {
        let is_same_name = one.kind == other.kind && self.text(one) == self.text(other);
        is_same_name
            && (one.kind != NameKind::Variable
                || self.home(self.text(one), one.block) == self.home(self.text(other), other.block))
    }

    fn same(&self, mention: &Mention) -> Vec<&Mention> {
        self.mentions.iter().filter(|other| self.is_same(mention, other)).collect()
    }

    fn definition(&self, mention: &Mention) -> Option<&Mention> {
        self.same(mention).into_iter().find(|other| other.is_definition)
    }

    fn declaration(&self, mention: &Mention) -> String {
        let statement = &self.sheet.text[self.sheet.statements[mention.statement].range.clone()];
        let end = statement.floor_char_boundary(300);
        format!("{}{}", &statement[..end], if end < statement.len() { " …" } else { "" })
    }

    /// The names of a kind that can be used at a place.
    fn offered(&self, kind: NameKind, block: Option<usize>, offset: usize) -> Vec<Suggestion> {
        let mut seen = HashSet::new();
        let is_seen = |mention: &&Mention| {
            mention.block.is_none() || self.blocks_from(block).any(|around| Some(around) == mention.block)
        };
        let item = match kind {
            NameKind::Custom | NameKind::Variable => CompletionItemKind::VARIABLE,
            NameKind::Mixin | NameKind::Function => CompletionItemKind::FUNCTION,
            _ => CompletionItemKind::CLASS,
        };
        let sign = match (kind, self.sheet.syntax) {
            (NameKind::Variable, Syntax::Less) => "@",
            (NameKind::Variable, _) => "$",
            (NameKind::Class, _) => ".",
            (NameKind::Id, _) => "#",
            (NameKind::Placeholder, _) => "%",
            _ => "",
        };
        let is_typed = |mention: &&Mention| (mention.range.start..=mention.range.end).contains(&offset);
        let of_kind = self.mentions.iter().filter(|mention| mention.kind == kind && mention.is_definition);
        of_kind
            .filter(|mention| kind != NameKind::Variable || is_seen(mention))
            .filter(|mention| !is_typed(mention) && seen.insert(self.text(mention)))
            .map(|mention| Suggestion {
                about: format!("```{}\n{}\n```", language(self.sheet.syntax), self.declaration(mention)),
                ..Suggestion::new(format!("{sign}{}", self.text(mention)), item)
            })
            .collect()
    }
}

pub fn definition(text: &str, offset: usize, syntax: Syntax) -> Option<(Range<usize>, Range<usize>)> {
    let sheet = Sheet::new(text, syntax);
    let names = Names::of(&sheet);
    let mention = names.at(offset)?;
    Some((mention.range.clone(), names.definition(mention)?.range.clone()))
}

pub fn occurrences(text: &str, offset: usize, syntax: Syntax) -> Vec<Range<usize>> {
    let sheet = Sheet::new(text, syntax);
    let names = Names::of(&sheet);
    let Some(mention) = names.at(offset) else { return Vec::new() };
    names.same(mention).into_iter().map(|mention| mention.range.clone()).collect()
}

pub fn rename(text: &str, offset: usize, new: &str, syntax: Syntax) -> Result<Vec<(Range<usize>, String)>, String> {
    let sheet = Sheet::new(text, syntax);
    let names = Names::of(&sheet);
    let mention = names.at(offset).ok_or("There is no name here that can be changed.")?;
    let is_custom = mention.kind == NameKind::Custom;
    let bare = new.trim_start_matches(['$', '@', '.', '#', '%']);
    if bare.is_empty() || !bare.chars().all(is_name) || (is_custom != bare.starts_with("--")) {
        let hint = if is_custom { "; it has to begin with two dashes" } else { "" };
        return Err(format!("“{new}” is no name{hint}."));
    }
    // Classes and ids are only used here, two may well become one.
    let is_used = |other: &Mention| other.kind == mention.kind && names.text(other) == bare;
    let may_join = matches!(mention.kind, NameKind::Class | NameKind::Id);
    if names.text(mention) != bare && !may_join && names.mentions.iter().any(is_used) {
        return Err(format!("“{new}” already means something else here."));
    }
    Ok(names.same(mention).into_iter().map(|mention| (mention.range.clone(), bare.to_string())).collect())
}

/// The classes, and the ids, that the selectors name.
pub fn classes_and_ids(text: &str) -> Vec<(bool, Range<usize>)> {
    let sheet = Sheet::new(text, Syntax::Css);
    let mentions = Names::of(&sheet).mentions.into_iter();
    let named = mentions.filter(|mention| matches!(mention.kind, NameKind::Class | NameKind::Id));
    named.map(|mention| (mention.kind == NameKind::Class, mention.range)).collect()
}

/// What a browser would silently ignore.
pub fn warnings(text: &str, syntax: Syntax) -> Vec<Mistake> {
    let sheet = Sheet::new(text, syntax);
    let mut found = Vec::new();
    let mut warn = |range: Range<usize>, text: String| found.push(Mistake { range, text, is_warning: true });
    for statement in &sheet.statements {
        let own = &text[statement.range.clone()];
        if let Some(rule) = sheet.rule(own) {
            let is_known = rule.starts_with('-')
                || DATA.rules.iter().any(|known| known.name[1..] == *rule)
                || MORE_RULES.split_whitespace().any(|known| known == rule)
                || (syntax == Syntax::Scss && SCSS_RULES.split(' ').any(|known| known == rule))
                // A set of rules kept in a variable.
                || (syntax == Syntax::Less && own[rule.len() + 1..].trim_start().starts_with(['(', '[']));
            if !is_known {
                let start = statement.range.start;
                warn(start..start + rule.len() + 1, format!("Unknown at rule @{rule}"));
            }
            continue;
        }
        let is_empty = |block: usize| {
            let body = &sheet.blocks[block].body;
            body.end < text.len() && text[body.clone()].trim().is_empty()
        };
        if let End::Block(block) = statement.end
            && syntax == Syntax::Css
            && is_empty(block)
        {
            warn(statement.range.clone(), "This rule has nothing in it".into());
        }
        let Some((name, value)) = sheet.declaration(statement).filter(|_| sheet.has_properties(statement.block)) else {
            continue;
        };
        let declared = &text[name.clone()];
        let is_plain = declared.starts_with(|c: char| c.is_ascii_alphabetic()) && declared.chars().all(is_name);
        // In `font: { … }` the names go on from there.
        let is_nested = statement.block.is_some_and(|block| sheet.prelude(block).trim_end().ends_with(':'));
        if is_plain && !is_nested && property(&declared.to_ascii_lowercase()).is_none() {
            warn(name, format!("Unknown property “{declared}”"));
        }
        for (at, _) in text[value.clone()].match_indices('#') {
            let start = value.start + at;
            let digits = &text[start + 1..value.end];
            let digits = &digits[..digits.find(|c| !is_name(c)).unwrap_or(digits.len())];
            let is_color = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_hexdigit());
            if is_color && !matches!(digits.len(), 3 | 4 | 6 | 8) && !sheet.is_quiet(start) {
                let message = "A colour has three, four, six or eight digits".into();
                warn(start..start + 1 + digits.len(), message);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(marked: &str) -> (String, usize) {
        (marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    /// What would be there after the suggestion with a label is taken.
    fn take(marked: &str, label: &str, syntax: Syntax) -> Option<String> {
        let (mut text, offset) = read(marked);
        let found = complete(&text, offset, syntax)?;
        let suggestion = found.suggestions.into_iter().find(|suggestion| suggestion.label == label)?;
        text.replace_range(found.range, &suggestion.insert);
        Some(text)
    }

    #[test]
    fn suggestions_fit_the_place() {
        for (from, label, to) in [
            ("a { col| }", "color", "a { color:  }"),
            ("a { col|: red }", "color", "a { color: red }"),
            ("a { display: fl|; }", "flex", "a { display: flex; }"),
            ("a { color: re| }", "red", "a { color: red }"),
            ("a { --x: 1; width: v| }", "--x", "a { --x: 1; width: var(--x) }"),
            ("a { --x: 1; width: var(--|) }", "--x", "a { --x: 1; width: var(--x) }"),
            ("a:ho| {}", ":hover", "a:hover {}"),
            ("a::be| {}", "::before", "a::before {}"),
            ("@med|", "@media", "@media"),
            ("@media (min|) {}", "min-width", "@media (min-width) {}"),
            ("sec| {}", "section", "section {}"),
            (".big {} .b| {}", ".big", ".big {} .big {}"),
            ("@media print { sec| }", "section", "@media print { section }"),
            ("@font-face { font-dis| }", "font-display", "@font-face { font-display:  }"),
            ("@keyframes spin {} a { animation: sp| }", "spin", "@keyframes spin {} a { animation: spin }"),
        ] {
            assert_eq!(take(from, label, Syntax::Css).as_deref(), Some(to), "from {from}");
        }
        for (from, label, to) in [
            ("$big: 1; a { width: $b| }", "$big", "$big: 1; a { width: $big }"),
            ("$big: 1; a { width: b| }", "$big", "$big: 1; a { width: $big }"),
            ("@mixin round($r) {} a { @include r| }", "round", "@mixin round($r) {} a { @include round }"),
            ("a { @inc| }", "@include", "a { @include }"),
            ("a { &:ho| }", ":hover", "a { &:hover }"),
            ("%base {} a { @extend %| }", "%base", "%base {} a { @extend %base }"),
        ] {
            assert_eq!(take(from, label, Syntax::Scss).as_deref(), Some(to), "from {from}");
        }
        assert_eq!(
            take("@big: 1; a { width: @b| }", "@big", Syntax::Less).as_deref(),
            Some("@big: 1; a { width: @big }")
        );
        assert_eq!(take("a { /* col| */ }", "color", Syntax::Css), None);
        assert_eq!(take("a { content: 'col|' }", "color", Syntax::Css), None);
    }

    #[test]
    fn names_change_where_they_mean_the_same() {
        let renamed = |marked: &str, new: &str, syntax| {
            let (mut text, offset) = read(marked);
            for (range, new) in rename(&text, offset, new, syntax)?.into_iter().rev() {
                text.replace_range(range, &new);
            }
            Ok::<_, String>(text)
        };
        for (from, new, to, syntax) in [
            (":root { --|a: 1 } b { top: var(--a) }", "--x", ":root { --x: 1 } b { top: var(--x) }", Syntax::Css),
            (".|a .b {} .a {}", "x", ".x .b {} .x {}", Syntax::Css),
            ("@keyframes |a {} b { animation: a 1s }", "x", "@keyframes x {} b { animation: x 1s }", Syntax::Css),
            (
                "$|a: 1; b { top: $a } c { $a: 2; top: $a }",
                "$x",
                "$x: 1; b { top: $x } c { $a: 2; top: $a }",
                Syntax::Scss,
            ),
            ("$|a: 1; @if $b { $a: 2 }", "x", "$x: 1; @if $b { $x: 2 }", Syntax::Scss),
            ("@mixin m($|a: 1) { top: $a } $a: 2;", "x", "@mixin m($x: 1) { top: $x } $a: 2;", Syntax::Scss),
            (
                "$|a: 1; b { @include m($a: $a); top: \"#{$a}\" }",
                "x",
                "$x: 1; b { @include m($a: $x); top: \"#{$x}\" }",
                Syntax::Scss,
            ),
            (
                "@|a: 1; .m(@a) { top: @a } b { top: @a; .c-@{a} {} }",
                "x",
                "@x: 1; .m(@a) { top: @a } b { top: @x; .c-@{x} {} }",
                Syntax::Less,
            ),
            (".|m() { top: 1 } b { .m(); }", "x", ".x() { top: 1 } b { .x(); }", Syntax::Less),
        ] {
            assert_eq!(renamed(from, new, syntax).as_deref(), Ok(to), "from {from}");
        }
        assert!(renamed("$|a: 1; $b: 2;", "b", Syntax::Scss).is_err());
        assert!(renamed("a { --|a: 1 }", "b", Syntax::Css).is_err());
        assert!(renamed("a { to|p: 1 }", "b", Syntax::Css).is_err());
    }

    #[test]
    fn a_place_tells_what_it_is() {
        let tell = |marked: &str, syntax| {
            let (text, offset) = read(marked);
            about(&text, offset, syntax).map(|about| (text[about.range].to_string(), about.text))
        };
        let (range, text) = tell("a { co|lor: red }", Syntax::Css).unwrap();
        assert!(range == "color" && text.starts_with("`color`\n\nSets the color"), "{text}");
        assert!(tell("a { display: fl|ex }", Syntax::Css).unwrap().1.contains("flex container"));
        assert!(tell("@me|dia print {}", Syntax::Css).is_some_and(|(range, _)| range == "@media"));
        assert!(tell("a:ho|ver {}", Syntax::Css).is_some());
        assert_eq!(tell("$a: 1px; b { top: $|a }", Syntax::Scss).unwrap().1, "```scss\n$a: 1px\n```");
        assert_eq!(tell("a { content: 'co|lor' }", Syntax::Css), None);
    }

    #[test]
    fn what_a_browser_would_ignore_is_marked() {
        let marked = |text: &str, syntax| {
            warnings(text, syntax).into_iter().map(|mistake| text[mistake.range].to_string()).collect::<Vec<_>>()
        };
        let text =
            "a { colr: red; --x: 1; -webkit-y: 1; color: #12345 } b {} @medai print {} c { background: url(#12345) }";
        assert_eq!(marked(text, Syntax::Css), ["colr", "#12345", "b", "@medai"]);
        let text =
            "$size: 1px; @mixin m($a) { width: $size } a { @include m(1); font: { size: 1px } &:hover { top: 0 } }";
        assert!(marked(text, Syntax::Scss).is_empty(), "{:?}", marked(text, Syntax::Scss));
        let text = "@a: 1px; @b: { top: 0 }; .m(@x) when (@x > 1) { width: @x } c { .m(@a); @b(); }";
        assert!(marked(text, Syntax::Less).is_empty(), "{:?}", marked(text, Syntax::Less));
    }
}
