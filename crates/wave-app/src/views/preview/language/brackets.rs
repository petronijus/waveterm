//! Which brackets belong together.

use std::ops::Range;

use super::syntax::Parsed;

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
/// How far the other one is looked for.
const REACH: usize = 500_000;

/// The brackets of a caret right behind or before one of them, else of the
/// nearest ones around it if `looks_around`. `parsed` tells those in strings
/// and comments apart.
pub fn matching(
    text: &str,
    parsed: Option<&Parsed>,
    offset: usize,
    looks_around: bool,
) -> Option<(Range<usize>, Range<usize>)> {
    let is_code = |at: usize| parsed.is_none_or(|parsed| is_token(parsed, at));
    let bytes = text.as_bytes();
    let beside = [Some(offset), offset.checked_sub(1)].into_iter().flatten();
    for at in beside {
        let Some(&byte) = bytes.get(at) else { continue };
        for (open, close) in PAIRS {
            let other = if byte == open as u8 && is_code(at) {
                partner(text, at + 1..text.len().min(at + REACH), (open, close), is_code)
            } else if byte == close as u8 && is_code(at) {
                partner_before(text, at.saturating_sub(REACH)..at, (open, close), is_code)
            } else {
                continue;
            };
            return other.map(|other| (at.min(other)..at.min(other) + 1, at.max(other)..at.max(other) + 1));
        }
    }
    if !looks_around {
        return None;
    }
    let before = offset.saturating_sub(REACH)..offset;
    let opens = PAIRS.iter().filter_map(|pair| Some((partner_before(text, before.clone(), *pair, is_code)?, *pair)));
    let (start, pair) = opens.max_by_key(|(start, _)| *start)?;
    let end = partner(text, offset..text.len().min(offset + REACH), pair, is_code)?;
    Some((start..start + 1, end..end + 1))
}

fn partner(text: &str, range: Range<usize>, pair: (char, char), is_code: impl Fn(usize) -> bool) -> Option<usize> {
    let bytes = text.as_bytes()[range.clone()].iter().enumerate().map(|(at, byte)| (range.start + at, *byte));
    first_unpaired(bytes, pair, is_code)
}

fn partner_before(
    text: &str,
    range: Range<usize>,
    (open, close): (char, char),
    is_code: impl Fn(usize) -> bool,
) -> Option<usize> {
    let bytes = text.as_bytes()[range.clone()].iter().enumerate().rev().map(|(at, byte)| (range.start + at, *byte));
    first_unpaired(bytes, (close, open), is_code)
}

fn first_unpaired(
    bytes: impl Iterator<Item = (usize, u8)>,
    (open, close): (char, char),
    is_code: impl Fn(usize) -> bool,
) -> Option<usize> {
    let mut depth = 0;
    for (at, byte) in bytes {
        if byte == open as u8 && is_code(at) {
            depth += 1;
        } else if byte == close as u8 && is_code(at) {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        }
    }
    None
}

/// A bracket is a word of the grammar by itself, or ends one like `${`; in a
/// string it is a part of a longer one.
fn is_token(parsed: &Parsed, at: usize) -> bool {
    let node = parsed.at(at..at + 1);
    let is_bracket = |kind: &str| kind.len() <= 3 && kind.ends_with(['(', ')', '[', ']', '{', '}']);
    node.child_count() == 0 && (is_bracket(node.kind()) || node.is_error())
}

/// The next larger part of the program around a selection.
pub fn larger(parsed: &Parsed, selection: &Range<usize>) -> Option<Range<usize>> {
    let mut node = parsed.at(selection.clone());
    loop {
        let range = node.byte_range();
        let contains = range.start <= selection.start && range.end >= selection.end;
        if contains && range.len() > selection.len() {
            return Some(range);
        }
        node = node.parent()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(text: &str, language: &str, offset: usize, looks_around: bool) -> Option<(usize, usize)> {
        let parsed = Parsed::new(text.into(), language);
        matching(text, parsed.as_ref(), offset, looks_around).map(|(open, close)| (open.start, close.start))
    }

    #[test]
    fn brackets_find_each_other() {
        let text = "f(a, ')', [b])";
        assert_eq!(pair(text, "javascript", 1, false), Some((1, 13)));
        assert_eq!(pair(text, "javascript", 14, false), Some((1, 13)));
        assert_eq!(pair(text, "javascript", 6, false), None);
        assert_eq!(pair(text, "javascript", 3, false), None);
        assert_eq!(pair(text, "javascript", 3, true), Some((1, 13)));
        assert_eq!(pair("(a", "javascript", 0, false), None);
        assert_eq!(pair("a (b) c", "text", 3, true), Some((2, 4)));
        assert_eq!(pair("`${a}`", "javascript", 3, false), Some((2, 4)));
    }

    #[test]
    fn a_selection_grows_with_the_program() {
        let text = "f(a + b, c);";
        let parsed = Parsed::new(text.into(), "javascript").unwrap();
        let mut range = 2..2;
        let mut seen = Vec::new();
        while let Some(next) = larger(&parsed, &range) {
            seen.push(&text[next.clone()]);
            range = next;
        }
        assert_eq!(seen, ["a", "a + b", "(a + b, c)", "f(a + b, c)", "f(a + b, c);"]);
    }
}
