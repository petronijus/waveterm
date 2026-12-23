//! What any language can have: the words of the text itself.

use std::collections::HashMap;
use std::ops::Range;

use super::{CompletionItemKind, Completions, Suggestion};
use crate::views::preview::edits::is_word;

const MIN_LENGTH: usize = 2;

/// The part of a word before a place, and the rest of it.
pub fn word(text: &str, offset: usize, is_part: impl Fn(char) -> bool) -> Range<usize> {
    let start = text[..offset].trim_end_matches(&is_part).len();
    let end = text.len() - text[offset..].trim_start_matches(&is_part).len();
    start..end
}

/// Those near the caret first.
pub fn complete(text: &str, offset: usize) -> Option<Completions> {
    let range = word(text, offset, is_word);
    let mut nearest: HashMap<&str, usize> = HashMap::new();
    for (start, word) in words(text) {
        if start == range.start || word.len() < MIN_LENGTH || word.starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let distance = start.abs_diff(offset);
        nearest.entry(word).and_modify(|least| *least = distance.min(*least)).or_insert(distance);
    }
    let mut words: Vec<(&str, usize)> = nearest.into_iter().collect();
    words.sort_by_key(|(word, distance)| (*distance, *word));
    let suggestions = words.into_iter().map(|(word, _)| Suggestion::new(word, CompletionItemKind::TEXT)).collect();
    Some(Completions { range, suggestions })
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        at += text[at..].find(is_word)?;
        let start = at;
        at = start + text[start..].find(|c| !is_word(c)).unwrap_or(text.len() - start);
        Some((start, &text[start..at]))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_near_the_caret_come_first() {
        let text = "alpha beta 12 x\nal gamma beta";
        let found = complete(text, 18).unwrap();
        let labels: Vec<_> = found.suggestions.iter().map(|suggestion| suggestion.label.as_str()).collect();
        assert_eq!((found.range, labels), (16..18, vec!["gamma", "beta", "alpha"]));
    }

    #[test]
    fn a_word_goes_on_behind_the_caret() {
        assert_eq!(word("a bcd e", 3, is_word), 2..5);
        assert_eq!(word("a  e", 2, is_word), 2..2);
    }
}
