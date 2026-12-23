//! Reading the text of the grid and its history: logical lines, the links in
//! them, and searching. Nothing here knows the terminal; it works on rows that
//! the emulator hands over.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use url::Url;

/// A row with what is needed to find a character's column again.
#[derive(Debug, Clone, Default)]
pub(crate) struct Line {
    /// Without the blanks at its end.
    pub text: String,
    /// The column of each character of `text`.
    pub columns: Vec<u16>,
    /// The terminal broke the line above to make this one.
    pub continues: bool,
    /// Its last column is taken, so the program may have broken it there.
    pub is_full: bool,
}

/// An address in the text, or one that a program put behind it (OSC 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hyperlink {
    pub address: String,
    /// The text need not be the address.
    pub is_hidden: bool,
    pub spans: Vec<Span>,
}

/// Columns of a row, the end not included. Rows count from the oldest one in
/// the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub row: usize,
    pub start: usize,
    pub end: usize,
}

/// A line is followed no further than this for an address in it.
const LINK_LIMIT: usize = 2048;

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = r#"(?:https?|HTTPS?)://[^\s"'!*(){}|\\^<>`]*[^\s"':,.!?{}|\\^~\[\]`()<>]"#;
    Regex::new(pattern).expect("the pattern is right")
});

/// The addresses in the line that `row` is part of. Lines are followed over
/// the terminal's own breaks, and over those that a program made exactly at
/// the terminal's edge.
pub(crate) fn find_links(row: usize, line: impl Fn(usize) -> Option<Line>) -> Vec<Hyperlink> {
    let Some(current) = line(row) else { return Vec::new() };
    let above = |row: usize| row.checked_sub(1).and_then(&line);
    let mut lines = vec![current];
    let mut top = row;
    let mut length = 0;
    while length < LINK_LIMIT && !lines[0].text.starts_with(' ') {
        let Some(previous) = above(top) else { break };
        if !lines[0].continues && !previous.is_full {
            break;
        }
        length += previous.text.len();
        let is_last = previous.text.contains(' ');
        lines.insert(0, previous);
        top -= 1;
        if is_last {
            break;
        }
    }
    length = 0;
    while length < LINK_LIMIT
        && let Some(next) = line(top + lines.len())
        && (next.continues || lines[lines.len() - 1].is_full)
    {
        length += next.text.len();
        let is_last = next.text.contains(' ');
        lines.push(next);
        if is_last {
            break;
        }
    }

    let text: String = lines.iter().map(|line| line.text.as_str()).collect();
    let is_address = |address: &str| Url::parse(address).is_ok_and(|url| url.has_host());
    let found = ADDRESS.find_iter(&text).filter(|found| is_address(found.as_str()));
    found
        .map(|found| {
            let mut spans = Vec::new();
            let mut start = 0;
            for (index, line) in lines.iter().enumerate() {
                let end = start + line.text.len();
                if found.start() < end && found.end() > start {
                    let from = line.column_at(found.start().saturating_sub(start));
                    let to = line.column_after(found.end().min(end) - start);
                    spans.push(Span { row: top + index, start: from, end: to });
                }
                start = end;
            }
            Hyperlink { address: found.as_str().to_owned(), is_hidden: false, spans }
        })
        .collect()
}

impl Line {
    fn column_at(&self, byte: usize) -> usize {
        self.columns.get(self.text[..byte].chars().count()).copied().unwrap_or_default().into()
    }

    /// The column after the character that ends at `byte`. The second half of
    /// a wide one is left out, which nobody sees in an underline.
    fn column_after(&self, byte: usize) -> usize {
        let last = self.text[..byte].chars().count().saturating_sub(1);
        self.columns.get(last).map_or(0, |column| usize::from(*column) + 1)
    }
}

/// What to look for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    pub text: String,
    pub is_case_sensitive: bool,
    pub is_whole_word: bool,
    pub is_regex: bool,
}

/// What ends a word, besides white space.
const WORD_ENDS: &str = "~!@#$%^&*()+`-=[]{}|\\;:\"',./<>?";

impl Query {
    fn compile(&self) -> Option<Regex> {
        if self.text.is_empty() {
            return None;
        }
        let pattern = if self.is_regex { self.text.clone() } else { regex::escape(&self.text) };
        RegexBuilder::new(&pattern).case_insensitive(!self.is_case_sensitive).build().ok()
    }
}

/// A row's text, and whether the row before was too short for its line.
pub(crate) type TextRow = (String, bool);

/// A place in the text: a row, and a byte in it.
pub(crate) type Place = (usize, usize);

/// The places where the query is found, from the oldest on: first and last
/// place, the last not included. `limit` keeps the newest.
pub(crate) fn find(rows: &[TextRow], query: &Query, limit: usize) -> Vec<(Place, Place)> {
    let Some(pattern) = query.compile() else { return Vec::new() };
    let mut found = Vec::new();
    let mut end = rows.len();
    while end > 0 && found.len() < limit {
        let start = rows[..end].iter().rposition(|(_, continues)| !continues).unwrap_or(0);
        let line = &rows[start..end];
        let joined: String;
        let text = match line {
            [(text, _)] => text,
            line => {
                joined = line.iter().map(|(text, _)| text.as_str()).collect();
                &joined
            }
        };
        let matches: Vec<_> = pattern.find_iter(text).filter(|m| !m.is_empty()).collect();
        for found_here in matches.into_iter().rev() {
            if query.is_whole_word && !is_word(text, found_here.start(), found_here.end()) {
                continue;
            }
            // The end belongs to the row of the last character.
            let last = found_here.end() - 1;
            let (first_row, first) = place(line, found_here.start());
            let (last_row, last) = place(line, last);
            found.push(((start + first_row, first), (start + last_row, last + 1)));
        }
        end = start;
    }
    found.truncate(limit);
    found.reverse();
    found
}

fn place(line: &[TextRow], mut byte: usize) -> Place {
    for (index, (text, _)) in line.iter().enumerate() {
        if byte < text.len() {
            return (index, byte);
        }
        byte -= text.len();
    }
    (line.len() - 1, 0)
}

fn is_word(text: &str, start: usize, end: usize) -> bool {
    let is_end = |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || WORD_ENDS.contains(c));
    is_end(text[..start].chars().next_back()) && is_end(text[end..].chars().next())
}

/// Rows as the lines the program wrote. `is_whole` says that the last row is
/// the last of the terminal, whose empty rows nobody wrote.
pub(crate) fn join_lines(rows: &[TextRow], is_whole: bool) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for (text, continues) in rows {
        match lines.last_mut() {
            Some(line) if *continues => line.push_str(text),
            _ => lines.push(text.clone()),
        }
    }
    for line in &mut lines {
        line.truncate(line.trim_end().len());
    }
    if is_whole {
        let used = lines.iter().rposition(|line| !line.is_empty()).map_or(0, |last| last + 1);
        lines.truncate(used);
    }
    lines
}

/// Text that was selected, as it goes to the clipboard. The terminal's own line
/// breaks are gone already; `unwrap` removes those that programs make at the
/// terminal's edge (`columns`), and `trim` the blanks at the ends of lines.
pub fn tidy_selection(text: &str, columns: usize, unwrap: bool, trim: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut lines = text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).peekable();
    let mut start = 0;
    while let Some(line) = lines.next() {
        out.push_str(line);
        let width = line.chars().count();
        let is_broken = columns > 0 && width > 0 && width.is_multiple_of(columns) && !line.ends_with(' ');
        if lines.peek().is_some() && unwrap && is_broken {
            continue;
        }
        if trim {
            out.truncate(start + out[start..].trim_end().len());
        }
        if lines.peek().is_some() {
            out.push('\n');
            start = out.len();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of a terminal with so many columns; `+` before one that the
    /// terminal itself broke off the row above.
    fn grid(columns: usize, rows: &[&str]) -> impl Fn(usize) -> Option<Line> {
        let rows: Vec<Line> = rows
            .iter()
            .map(|row| {
                let (text, continues) = row.strip_prefix('+').map_or((*row, false), |text| (text, true));
                Line {
                    text: text.trim_end().to_owned(),
                    columns: (0..text.chars().count() as u16).collect(),
                    continues,
                    is_full: text.chars().nth(columns - 1).is_some_and(|c| c != ' '),
                }
            })
            .collect();
        move |row| rows.get(row).cloned()
    }

    #[test]
    fn addresses_are_found_over_line_breaks() {
        for (columns, rows, row, expected) in [
            (40, &["see https://example.com here"][..], 0, &["https://example.com"][..]),
            (10, &["https://ab", "+c.io/x yes"], 0, &["https://abc.io/x"]),
            (10, &["https://ab", "c.io/x yes"], 0, &["https://abc.io/x"]),
            (10, &["https://ab", "c.io/x yes"], 1, &["https://abc.io/x"]),
            (10, &["https://ab", "c.io/depth", "/path stop"], 1, &["https://abc.io/depth/path"]),
            // Too short to have been broken, and a full row that ends blank.
            (12, &["https://ab", "c.io/x"], 0, &["https://ab"]),
            (10, &["https://a ", "b.io/x yes"], 0, &["https://a"]),
            (20, &["hello world"], 0, &[]),
            (60, &["(https://a.io/x), <https://b.io/y?z=1#t>."], 0, &["https://a.io/x", "https://b.io/y?z=1#t"]),
            (40, &["http:// ftp://a.io"], 0, &[]),
        ] {
            let links = find_links(row, grid(columns, rows));
            let addresses: Vec<_> = links.iter().map(|link| link.address.as_str()).collect();
            assert_eq!(addresses, expected, "{rows:?}");
        }
    }

    #[test]
    fn an_address_knows_its_columns_on_every_row() {
        let links = find_links(1, grid(10, &["x", "a https://", "b.io/x yes"]));
        assert_eq!(links[0].spans, [Span { row: 1, start: 2, end: 10 }, Span { row: 2, start: 0, end: 6 }]);
    }

    fn found(rows: &[&str], query: Query) -> Vec<(Place, Place)> {
        let rows: Vec<TextRow> = rows
            .iter()
            .map(|row| row.strip_prefix('+').map_or(((*row).to_owned(), false), |text| (text.to_owned(), true)))
            .collect();
        find(&rows, &query, 100)
    }

    fn query(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    #[test]
    fn text_is_found_in_order_and_over_the_terminals_breaks() {
        let rows = ["one Two two", "+two", "three"];
        assert_eq!(found(&rows, query("two")), [((0, 4), (0, 7)), ((0, 8), (0, 11)), ((1, 0), (1, 3))]);
        assert_eq!(found(&["abc", "+def"], query("cd")), [((0, 2), (1, 1))]);
        assert_eq!(found(&["abc", "def"], query("cd")), []);
        assert_eq!(found(&rows, query("")), []);
    }

    #[test]
    fn a_search_can_be_stricter() {
        let rows = ["Two two twofold a.b axb"];
        assert_eq!(found(&rows, Query { is_case_sensitive: true, ..query("two") }).len(), 2);
        assert_eq!(found(&rows, Query { is_whole_word: true, ..query("two") }).len(), 2);
        assert_eq!(found(&rows, query("a.b")).len(), 1);
        assert_eq!(found(&rows, Query { is_regex: true, ..query("a.b") }).len(), 2);
        assert_eq!(found(&rows, Query { is_regex: true, ..query("(") }), []);
        assert_eq!(found(&rows, Query { is_regex: true, ..query("x*") }).len(), 1);
    }

    #[test]
    fn the_newest_are_kept_when_there_are_too_many() {
        let rows: Vec<TextRow> = (0..10).map(|_| ("aa".to_owned(), false)).collect();
        let places = find(&rows, &query("a"), 3);
        assert_eq!(places, [((8, 1), (8, 2)), ((9, 0), (9, 1)), ((9, 1), (9, 2))]);
    }

    #[test]
    fn rows_become_lines() {
        let rows = [("one ", false), ("two  ", true), ("", false), ("three", false), ("", false)];
        let rows: Vec<TextRow> = rows.iter().map(|(text, continues)| ((*text).to_owned(), *continues)).collect();
        assert_eq!(join_lines(&rows, true), ["one two", "", "three"]);
        assert_eq!(join_lines(&rows, false), ["one two", "", "three", ""]);
    }

    #[test]
    fn breaks_at_the_terminals_edge_are_removed_from_a_copy() {
        let aaa = "a".repeat(20);
        for (text, expected) in [
            ("https://ex\nample.com/", "https://example.com/"),
            ("aaaaaaaaaa\nbbbbbbbbbb\ncc", "aaaaaaaaaabbbbbbbbbbcc"),
            (&format!("{aaa}\nrest"), &format!("{aaa}rest")),
            ("foo\nbar", "foo\nbar"),
            ("abcdefghi \nnext", "abcdefghi \nnext"),
            ("\n\nabc", "\n\nabc"),
            ("foo\r\nbar", "foo\nbar"),
            ("https://ex\r\nample.com/", "https://example.com/"),
        ] {
            assert_eq!(tidy_selection(text, 10, true, false), expected, "{text:?}");
        }
        assert_eq!(tidy_selection("foo\nbar", 0, true, false), "foo\nbar");
        assert_eq!(tidy_selection("https://ex\nample.com/", 10, false, false), "https://ex\nample.com/");
    }

    #[test]
    fn blanks_at_the_ends_of_lines_are_removed_from_a_copy() {
        assert_eq!(tidy_selection("foo   \nbar\t\nbaz", 0, false, true), "foo\nbar\nbaz");
        assert_eq!(tidy_selection("https://ex\nample.io/\ndone   ", 10, true, true), "https://example.io/\ndone");
        assert_eq!(tidy_selection("foo   \nbar", 10, true, false), "foo   \nbar");
        assert_eq!(tidy_selection("", 10, true, true), "");
    }
}
