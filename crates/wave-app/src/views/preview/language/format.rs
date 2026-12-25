//! Laying out a text anew, with formatters for JavaScript and TypeScript
//! (dprint), CSS, SCSS and Less (malva), HTML (markup_fmt) and YAML
//! (pretty_yaml), and one of its own for JSON, which keeps the comments.

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;

use dprint_plugin_typescript as script;
use dprint_plugin_typescript::configuration::{QuoteStyle, Semicolons, TrailingCommas};
use similar::TextDiff;

use crate::views::config::json::Dialect;

/// As Monaco's formatter for HTML.
const WIDTH: usize = 120;

/// How a text is indented.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub width: usize,
    pub has_tabs: bool,
}

pub fn is_known(language: &str, extension: &str) -> bool {
    match language {
        "html" => markup(extension).is_some(),
        "css" | "scss" | "less" | "javascript" | "typescript" | "tsx" | "json" | "yaml" => true,
        "astro" | "svelte" => true,
        _ => false,
    }
}

fn markup(extension: &str) -> Option<markup_fmt::Language> {
    match extension {
        "html" | "htm" | "xhtml" => Some(markup_fmt::Language::Html),
        extension => markup_fmt::detect_language(format!("a.{extension}")),
    }
}

/// `range` limits the changes to the lines it touches.
pub fn format(
    language: &str,
    path: &str,
    dialect: Dialect,
    text: &str,
    range: Option<Range<usize>>,
    layout: Layout,
) -> Result<String, String> {
    let is_crlf = text.contains("\r\n");
    let unix = if is_crlf { Cow::Owned(text.replace("\r\n", "\n")) } else { Cow::Borrowed(text) };
    let extension = Path::new(path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut formatted = whole(language, &extension, dialect, &unix, layout)?;
    if is_crlf {
        formatted = formatted.replace('\n', "\r\n");
    }
    Ok(match range {
        Some(range) => only_in(text, &formatted, &range),
        None => formatted,
    })
}

fn whole(language: &str, extension: &str, dialect: Dialect, text: &str, layout: Layout) -> Result<String, String> {
    match language {
        "json" => Ok(json(text, dialect, layout)),
        "css" => style(text, malva::Syntax::Css, layout),
        "scss" => style(text, malva::Syntax::Scss, layout),
        "less" => style(text, malva::Syntax::Less, layout),
        "yaml" => yaml(text, layout),
        "javascript" => code(text, "jsx", layout, WIDTH),
        "tsx" => code(text, "tsx", layout, WIDTH),
        // `<T>a` is a cast here, a tag in `tsx`.
        "typescript" => code(text, if matches!(extension, "mts" | "cts") { extension } else { "ts" }, layout, WIDTH),
        "astro" | "svelte" => page(text, extension_or(extension, language), layout),
        "html" => page(text, extension, layout),
        _ => Err("There is no formatter for this kind of file.".into()),
    }
}

fn extension_or<'a>(extension: &'a str, language: &'a str) -> &'a str {
    if markup(extension).is_some() { extension } else { language }
}

fn first_line(error: impl ToString) -> String {
    let error = error.to_string();
    error.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim().into()
}

fn style(text: &str, syntax: malva::Syntax, layout: Layout) -> Result<String, String> {
    let mut options = malva::config::FormatOptions::default();
    options.layout.print_width = WIDTH;
    options.layout.indent_width = layout.width;
    options.layout.use_tabs = layout.has_tabs;
    options.language.hex_case = malva::config::HexCase::Ignore;
    if prefers_single_quotes(text) {
        options.language.quotes = malva::config::Quotes::PreferSingle;
    }
    malva::format_text(text, syntax, &options).map_err(first_line)
}

fn yaml(text: &str, layout: Layout) -> Result<String, String> {
    let mut options = pretty_yaml::config::FormatOptions::default();
    options.layout.print_width = WIDTH;
    // It cannot be indented by tabs.
    options.layout.indent_width = if layout.has_tabs { 2 } else { layout.width };
    options.language.trailing_comma = false;
    if prefers_single_quotes(text) {
        options.language.quotes = pretty_yaml::config::Quotes::PreferSingle;
    }
    let indentation = |line: &str| line.len() - line.trim_start().len();
    let mut lines = text.lines().zip(text.lines().skip(1));
    let is_flat = lines.any(|(key, item)| {
        key.trim_end().ends_with(':') && item.trim_start().starts_with("- ") && indentation(key) == indentation(item)
    });
    options.language.indent_block_sequence_in_map = !is_flat;
    pretty_yaml::format_text(text, &options).map_err(first_line)
}

/// In the style the text has already, which its own formatter in Monaco does
/// not touch either.
fn code(text: &str, extension: &str, layout: Layout, width: usize) -> Result<String, String> {
    let lines = || text.lines().map(str::trim_end);
    let next = lines().skip(1).map(str::trim_start);
    let ends = lines().zip(next).filter(|(_, next)| next.starts_with([')', ']', '}']));
    let (with, without) = ends.fold((0, 0), |(with, without), (line, next)| match line.chars().next_back() {
        Some(',') => (with + 1, without),
        // The end of a block, or of something that is empty.
        Some(';' | '{' | '}' | '(' | '[') | None => (with, without),
        _ if next.starts_with('}') => (with, without),
        _ => (with, without + 1),
    });
    let has_semicolons = lines().any(|line| line.ends_with(';'));
    let has_statements = lines().any(|line| line.ends_with([')', '\'', '"']));
    let quotes = if prefers_single_quotes(text) { QuoteStyle::PreferSingle } else { QuoteStyle::PreferDouble };
    let mut config = script::configuration::ConfigurationBuilder::new();
    config
        .line_width(width as u32)
        .indent_width(layout.width as u8)
        .use_tabs(layout.has_tabs)
        .quote_style(quotes)
        .trailing_commas(if with == 0 && without > 0 { TrailingCommas::Never } else { TrailingCommas::OnlyMultiLine })
        .semicolons(if !has_semicolons && has_statements { Semicolons::Asi } else { Semicolons::Prefer });
    let config = config.build();
    let options = script::FormatTextOptions {
        path: Path::new("text"),
        extension: Some(extension),
        text,
        config: &config,
        external_formatter: None,
        memory: &script::FormatMemory::new(),
    };
    // None when nothing changes.
    let formatted = script::format_text(options).map_err(|error| first_line(format!("{error:#}")))?;
    Ok(formatted.unwrap_or_else(|| text.into()))
}

fn page(text: &str, extension: &str, layout: Layout) -> Result<String, String> {
    let language = markup(extension).ok_or("There is no formatter for this kind of file.")?;
    let mut options = markup_fmt::config::FormatOptions::default();
    options.layout.print_width = WIDTH;
    options.layout.indent_width = layout.width;
    options.layout.use_tabs = layout.has_tabs;
    options.language.html_script_indent = Some(true);
    options.language.html_style_indent = Some(true);
    markup_fmt::format_text(text, language, &options, |text, hints| Ok(embedded(text, &hints, layout)))
        .map_err(first_line)
}

/// A style sheet or a script in a page. What cannot be read stays as it is,
/// and does not keep the page from its format.
fn embedded<'a>(text: &'a str, hints: &markup_fmt::Hints, layout: Layout) -> Cow<'a, str> {
    let formatted = match hints.ext {
        _ if hints.attr => return Cow::Borrowed(text),
        "css" => style(text, malva::Syntax::Css, layout),
        "scss" => style(text, malva::Syntax::Scss, layout),
        "less" => style(text, malva::Syntax::Less, layout),
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" => code(text, hints.ext, layout, hints.print_width),
        "json" => Ok(json(text, Dialect::Strict, layout)),
        _ => return Cow::Borrowed(text),
    };
    formatted.map_or(Cow::Borrowed(text), Cow::Owned)
}

fn prefers_single_quotes(text: &str) -> bool {
    text.matches('\'').count() > text.matches('"').count()
}

/// Works on words, not on what they mean, and so also in a broken text.
fn json(text: &str, dialect: Dialect, layout: Layout) -> String {
    let unit = if layout.has_tabs { "\t".into() } else { " ".repeat(layout.width) };
    let mut out = String::with_capacity(text.len());
    let (mut at, mut depth, mut last) = (0, 0_usize, "");
    loop {
        let start = at + (text[at..].len() - text[at..].trim_start().len());
        let has_break = text[at..start].contains('\n');
        let Some(word) = json_word(&text[start..], dialect) else { break };
        at = start + word.len();
        let is_comment = |word: &str| word.starts_with("//") || word.starts_with("/*");
        let opens = matches!(last, "{" | "[");
        let closes = matches!(word, "}" | "]");
        if closes {
            depth = depth.saturating_sub(1);
        }
        let breaks = match (last, word) {
            ("", _) => false,
            _ if is_comment(word) => has_break,
            _ if last.starts_with("//") => true,
            _ if opens && closes => false,
            (_, "," | ":") => false,
            _ => opens || closes || last == "," || (is_comment(last) && has_break),
        };
        if breaks {
            out.push('\n');
            out.extend(std::iter::repeat_n(unit.as_str(), depth));
        } else if !(last.is_empty() || matches!(word, "," | ":") || (opens && closes)) {
            out.push(' ');
        }
        out.push_str(word);
        if matches!(word, "{" | "[") {
            depth += 1;
        }
        last = word;
    }
    if text.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn json_word(text: &str, dialect: Dialect) -> Option<&str> {
    let first = text.chars().next()?;
    let length = match first {
        '{' | '}' | '[' | ']' | ',' | ':' => 1,
        '/' if text.starts_with("//") => text.find('\n').unwrap_or(text.len()),
        '/' if text.starts_with("/*") => text.find("*/").map_or(text.len(), |end| end + 2),
        '"' | '\'' if first == '"' || dialect == Dialect::Json5 => {
            let mut is_escaped = false;
            let end = text[1..].find(|c| {
                let ends = c == first && !is_escaped;
                is_escaped = c == '\\' && !is_escaped;
                ends
            });
            end.map_or(text.len(), |end| end + 2)
        }
        _ => {
            let is_end = |c: char| c.is_whitespace() || "{}[],:\"".contains(c);
            text[first.len_utf8()..].find(is_end).map_or(text.len(), |end| end + first.len_utf8())
        }
    };
    Some(text[..length].trim_end())
}

/// The old text with only those changes that touch the lines of a range.
fn only_in(old: &str, new: &str, range: &Range<usize>) -> String {
    let row = |offset: usize| old[..offset].matches('\n').count();
    let (first, last) = (row(range.start), row(range.end));
    // A selection that ends before a line does not mean that line.
    let last = if range.end > range.start && old[..range.end].ends_with('\n') { last - 1 } else { last };
    let diff = TextDiff::from_lines(old, new);
    let mut out = String::with_capacity(old.len());
    for op in diff.ops() {
        let rows = op.old_range();
        let touches = rows.start <= last && (rows.end > first || (rows.is_empty() && rows.start >= first));
        if touches {
            out.extend(op.new_range().filter_map(|line| diff.new_slice(line)));
        } else {
            out.extend(rows.filter_map(|line| diff.old_slice(line)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: Layout = Layout { width: 2, has_tabs: false };

    fn formatted(language: &str, path: &str, text: &str) -> String {
        format(language, path, Dialect::Comments, text, None, TWO).unwrap()
    }

    #[test]
    fn json_keeps_its_comments() {
        let text = "// a\n{\"b\":[1,{ }], // c\n/* d */ \"e\" : null , /* f */\n}\n";
        let expected = "// a\n{\n  \"b\": [\n    1,\n    {}\n  ], // c\n  /* d */ \"e\": null, /* f */\n}\n";
        assert_eq!(formatted("json", "a.json", text), expected);
        assert_eq!(formatted("json", "a.json", expected), expected);
        let tabs = Layout { width: 4, has_tabs: true };
        assert_eq!(format("json", "", Dialect::Json5, "[a,'b,c']", None, tabs).unwrap(), "[\n\ta,\n\t'b,c'\n]");
        assert_eq!(formatted("json", "", "[1, }"), "[\n  1,\n}");
    }

    #[test]
    fn each_language_has_its_formatter() {
        assert_eq!(formatted("css", "a.css", "a{color:#FFF;b:c}"), "a {\n  color: #FFF;\n  b: c;\n}\n");
        assert_eq!(
            formatted("scss", "a.scss", "$a:1px;// b\n.c{&:d{e:$a}}"),
            "$a: 1px; // b\n.c {\n  &:d {\n    e: $a;\n  }\n}\n"
        );
        assert_eq!(formatted("less", "a.less", "@a:1px;.c{.d(@a)}"), "@a: 1px;\n.c {\n  .d(@a);\n}\n");
        assert_eq!(formatted("yaml", "a.yml", "a:   1\nb:\n- c\n"), "a: 1\nb:\n- c\n");
        assert_eq!(
            formatted("typescript", "a.ts", "let a:number=1;let b=<T>a"),
            "let a: number = 1;\nlet b = <T> a;\n"
        );
        assert_eq!(formatted("tsx", "a.tsx", "let a=<p  b={1}/>;"), "let a = <p b={1} />;\n");
        let page = formatted("html", "a.html", "<div><style>a{b:c}</style><script>f( 1 )</script></div>");
        assert!(page.contains("    a {\n") && page.contains("f(1)"), "{page}");
    }

    #[test]
    fn code_keeps_its_style() {
        let text = "const a = 'b'\nconst c = [\n  1,\n  2\n]\nf('d')\n";
        assert_eq!(formatted("javascript", "a.js", text), text);
        let text = "const a = \"b\";\nconst c = [\n  1,\n  2,\n];\n";
        assert_eq!(formatted("javascript", "a.js", text), text);
    }

    #[test]
    fn mistakes_and_line_ends_are_handled() {
        assert!(format("css", "a.css", Dialect::Strict, "a { b: ", None, TWO).is_err());
        assert!(format("typescript", "a.ts", Dialect::Strict, "let = = 1", None, TWO).is_err());
        assert!(format("yaml", "a.yml", Dialect::Strict, "a: [", None, TWO).is_err());
        assert_eq!(formatted("css", "a.css", "a{b:c}\r\n"), "a {\r\n  b: c;\r\n}\r\n");
    }

    #[test]
    fn a_part_is_formatted_alone() {
        let text = "a{b:c}\nd{e:f}\ng{h:i}\n";
        let part = format("css", "a.css", Dialect::Strict, text, Some(8..9), TWO).unwrap();
        assert!(part.contains("d {\n  e: f;\n}\n"), "{part}");
    }
}
