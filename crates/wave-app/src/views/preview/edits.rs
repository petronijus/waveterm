//! What the editor's commands do to a text: from the text and its selections
//! to the changes and the selections after them. Nothing here knows the
//! interface.

use std::cmp::Reverse;
use std::ops::Range;

use gpui_kit::component::input::{Rope, RopeExt as _};
use similar::{DiffTag, TextDiff};

/// In bytes, and whether the caret is at its start. The first one of a list is
/// the active one.
pub type Selection = (Range<usize>, bool);
pub type Edit = (Range<usize>, String);

#[derive(Debug, Default, PartialEq)]
pub struct Change {
    /// In the order of the text, apart from each other, all measured in the
    /// text before the change.
    pub edits: Vec<Edit>,
    /// Measured in the text after it.
    pub selections: Vec<Selection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Upper,
    Lower,
    Title,
}

/// The changes that make one text out of another, line by line, so that what
/// is the same in both keeps its marks, its folds and the caret.
pub fn differences(old: &str, new: &str) -> Vec<Edit> {
    let diff = TextDiff::from_lines(old, new);
    let starts = |lines: Vec<&str>| {
        let ends = lines.iter().scan(0, |end, line| {
            *end += line.len();
            Some(*end)
        });
        std::iter::once(0).chain(ends).collect::<Vec<usize>>()
    };
    let (from, to) = (starts(diff.iter_old_slices().collect()), starts(diff.iter_new_slices().collect()));
    let changed = diff.ops().iter().filter(|op| op.tag() != DiffTag::Equal);
    changed
        .map(|op| {
            let (rows, new_rows) = (op.old_range(), op.new_range());
            let range = from[rows.start]..from[rows.end];
            let text = &new[to[new_rows.start]..to[new_rows.end]];
            let removed = &old[range.clone()];
            // The ends that are the same in both stay as well.
            let same = |a: Option<char>, b: Option<char>| a.is_some() && a == b;
            let (mut a, mut b) = (removed.chars(), text.chars());
            let mut before = 0;
            while let (Some(x), Some(y)) = (a.clone().next(), b.clone().next()) {
                if x != y {
                    break;
                }
                a.next();
                b.next();
                before += x.len_utf8();
            }
            let mut after = 0;
            while same(a.clone().next_back(), b.clone().next_back()) {
                after += a.next_back().map_or(0, char::len_utf8);
                b.next_back();
            }
            (range.start + before..range.end - after, text[before..text.len() - after].to_owned())
        })
        .collect()
}

/// Where a place in a text is after changes that move words but keep them:
/// behind as many letters as before.
pub fn carried(old: &str, edits: &[Edit], offset: usize) -> usize {
    let mut moved = offset;
    for (range, new) in edits {
        if range.end <= offset {
            moved = moved + new.len() - range.len();
        } else if range.start < offset {
            let letters = old[range.start..offset].chars().filter(|c| !c.is_whitespace()).count();
            let mut places = new.char_indices().filter(|(_, c)| !c.is_whitespace());
            let place = match letters {
                0 => 0,
                letters => places.nth(letters - 1).map_or(new.len(), |(at, c)| at + c.len_utf8()),
            };
            return moved - (offset - range.start) + place;
        } else {
            break;
        }
    }
    moved
}

/// Of the text's lines.
pub fn line_break(text: &Rope) -> &'static str {
    if text.lines_len() > 1 && text.slice_line(0).to_string().ends_with('\r') { "\r\n" } else { "\n" }
}

/// Of a line, without its end.
fn content(text: &Rope, row: usize) -> Range<usize> {
    let (start, end) = (text.line_start_offset(row), text.line_end_offset(row));
    let is_crlf = end > start && text.char_at(end - 1) == Some('\r');
    start..end - usize::from(is_crlf)
}

pub fn line(text: &Rope, row: usize) -> String {
    text.slice(content(text, row)).to_string()
}

fn indentation(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

pub fn row(text: &Rope, offset: usize) -> usize {
    text.offset_to_point(offset).row
}

/// The lines of a selection. One that ends before the first character of a
/// line does not mean that line.
fn rows(text: &Rope, range: &Range<usize>) -> Range<usize> {
    let (first, last) = (row(text, range.start), row(text, range.end));
    let is_outside = last > first && text.line_start_offset(last) == range.end;
    first..last + usize::from(!is_outside)
}

/// The lines of all selections, neighbours as one.
fn blocks(text: &Rope, selections: &[Selection]) -> Vec<Range<usize>> {
    let mut all: Vec<Range<usize>> = selections.iter().map(|(range, _)| rows(text, range)).collect();
    all.sort_by_key(|rows| rows.start);
    let mut blocks: Vec<Range<usize>> = Vec::new();
    for rows in all {
        match blocks.last_mut() {
            Some(last) if last.end >= rows.start => last.end = last.end.max(rows.end),
            _ => blocks.push(rows),
        }
    }
    blocks
}

fn block_text(text: &Rope, rows: &Range<usize>) -> Range<usize> {
    text.line_start_offset(rows.start)..content(text, rows.end - 1).end
}

/// Where a place is after the edits; one right where something is inserted
/// goes `behind` it, or stays before it.
fn moved(offset: usize, edits: &[Edit], behind: bool) -> usize {
    let mut by = 0;
    for (range, new) in edits {
        let is_before = range.end < offset || (range.end == offset && (behind || range.start < offset));
        if !is_before {
            if range.start < offset {
                return range.start.strict_add_signed(by) + (offset - range.start).min(new.len());
            }
            break;
        }
        by += new.len() as isize - range.len() as isize;
    }
    offset.strict_add_signed(by)
}

fn follow(selections: &[Selection], edits: &[Edit]) -> Vec<Selection> {
    let follow = |(range, is_reversed): &Selection| {
        let end = moved(range.end, edits, true);
        let start = if range.is_empty() { end } else { moved(range.start, edits, false) };
        (start..end, *is_reversed)
    };
    selections.iter().map(follow).collect()
}

fn following(selections: &[Selection], edits: Vec<Edit>) -> Change {
    Change { selections: follow(selections, &edits), edits }
}

fn caret((range, is_reversed): &Selection) -> usize {
    if *is_reversed { range.start } else { range.end }
}

pub fn applied(text: &Rope, edits: &[Edit]) -> Rope {
    let mut text = text.clone();
    for (range, new) in edits.iter().rev() {
        text.replace(range.clone(), new);
    }
    text
}

/// Makes comments of the lines, or takes the marks away if all of them are.
pub fn toggle_line_comment(text: &Rope, selections: &[Selection], mark: &str) -> Change {
    let mut edits = Vec::new();
    for rows in blocks(text, selections) {
        let mut lines: Vec<(usize, String)> = rows.map(|row| (row, line(text, row))).collect();
        if lines.iter().any(|(_, line)| !line.trim().is_empty()) {
            lines.retain(|(_, line)| !line.trim().is_empty());
        }
        let is_commented = |(_, line): &(usize, String)| line.trim_start().starts_with(mark);
        let removes = lines.iter().all(is_commented);
        let column = lines.iter().map(|(_, line)| indentation(line).len()).min().unwrap_or_default();
        for (row, line) in lines {
            let start = text.line_start_offset(row);
            if removes {
                let at = start + indentation(&line).len();
                let has_space = line.trim_start()[mark.len()..].starts_with(' ');
                edits.push((at..at + mark.len() + usize::from(has_space), String::new()));
            } else {
                edits.push((start + column..start + column, format!("{mark} ")));
            }
        }
    }
    following(selections, edits)
}

/// The same for a language that has only comments with an end.
pub fn toggle_lines_as_block(text: &Rope, selections: &[Selection], (open, close): (&str, &str)) -> Change {
    let mut edits = Vec::new();
    for rows in blocks(text, selections) {
        let whole = block_text(text, &rows);
        let inside = text.slice(whole.clone()).to_string();
        let start = whole.start + indentation(&inside).len();
        let end = whole.start + inside.trim_end().len().max(start - whole.start);
        let inside = inside.trim();
        let bare = inside.strip_prefix(open).and_then(|rest| rest.strip_suffix(close));
        if let Some(bare) = bare {
            edits.extend(uncomment(start..end, bare, open, close));
        } else {
            edits.extend([(start..start, format!("{open} ")), (end..end, format!(" {close}"))]);
        }
    }
    let mut change = following(selections, edits);
    // The caret stays in the text, not behind its comment.
    for ((selection, _), (old, _)) in change.selections.iter_mut().zip(selections) {
        if old.is_empty() && change.edits.iter().any(|(range, new)| range.start == old.end && new.starts_with(' ')) {
            let at = moved(old.end, &change.edits, true) - close.len() - 1;
            *selection = at..at;
        }
    }
    change
}

fn uncomment(whole: Range<usize>, bare: &str, open: &str, close: &str) -> [Edit; 2] {
    let before = open.len() + usize::from(bare.starts_with(' '));
    let after = close.len() + usize::from(bare.len() > 1 && bare.ends_with(' '));
    [(whole.start..whole.start + before, String::new()), (whole.end - after..whole.end, String::new())]
}

/// Puts the selections into comments, or takes away those around them.
pub fn toggle_block_comment(text: &Rope, selections: &[Selection], (open, close): (&str, &str)) -> Change {
    let mut in_order: Vec<(usize, &Selection)> = selections.iter().enumerate().collect();
    in_order.sort_by_key(|(_, (range, _))| range.start);
    let mut edits: Vec<Edit> = Vec::new();
    for (_, (range, _)) in &in_order {
        let around = comment_around(text, range, open, close);
        let after_last = edits.last().map_or(0, |(range, _)| range.end);
        match around {
            Some((whole, bare)) if whole.start >= after_last => edits.extend(uncomment(whole, &bare, open, close)),
            Some(_) => {}
            None if range.is_empty() => edits.push((range.clone(), format!("{open}  {close}"))),
            None => edits
                .extend([(range.start..range.start, format!("{open} ")), (range.end..range.end, format!(" {close}"))]),
        }
    }
    let follow = |(range, is_reversed): &Selection| {
        let (start, end) = (moved(range.start, &edits, true), moved(range.end, &edits, range.is_empty()));
        let is_new = range.is_empty() && edits.iter().any(|(at, new)| at == range && !new.is_empty());
        let start = if is_new { end - close.len() - 1 } else { start };
        (start..if is_new { start } else { end.max(start) }, *is_reversed)
    };
    Change { selections: selections.iter().map(follow).collect(), edits }
}

/// The comment that starts on the first line of a selection and ends on its
/// last, with what is in it.
fn comment_around(text: &Rope, range: &Range<usize>, open: &str, close: &str) -> Option<(Range<usize>, String)> {
    let first = text.line_start_offset(row(text, range.start));
    let last = content(text, row(text, range.end)).end;
    let lines = text.slice(first..last).to_string();
    let (from, to) = (range.start - first, range.end - first);
    // The marks may be selected too.
    let limit = lines.floor_char_boundary((from + open.len()).min(lines.len()));
    let start = lines[..limit].rfind(open)?;
    let inside = start + open.len();
    let end = inside + lines[inside..].find(close)?;
    (end + close.len() >= to).then(|| (first + start..first + end + close.len(), lines[inside..end].to_string()))
}

pub fn move_lines(text: &Rope, selections: &[Selection], side: Side) -> Option<Change> {
    let blocks = blocks(text, selections);
    let is_at_edge = match side {
        Side::Above => blocks.first()?.start == 0,
        Side::Below => blocks.last()?.end == text.lines_len(),
    };
    if is_at_edge {
        return None;
    }
    let end_of_line = line_break(text);
    let by = |block: &Range<usize>| {
        let other = if side == Side::Above { block.start - 1 } else { block.end };
        (other, content(text, other).len() + end_of_line.len())
    };
    let edits: Vec<Edit> = blocks
        .iter()
        .map(|block| {
            let own = text.slice(block_text(text, block)).to_string();
            let other = line(text, by(block).0);
            match side {
                Side::Above => (block_text(text, &(block.start - 1..block.end)), format!("{own}{end_of_line}{other}")),
                Side::Below => (block_text(text, &(block.start..block.end + 1)), format!("{other}{end_of_line}{own}")),
            }
        })
        .collect();
    let follow = |(range, is_reversed): &Selection| {
        let block = blocks.iter().find(|block| block.contains(&rows(text, range).start));
        let by = block.map_or(0, |block| by(block).1);
        let at = |offset: usize| match side {
            Side::Above => offset - by,
            Side::Below => (offset + by).min(text.len()),
        };
        (at(range.start)..at(range.end), *is_reversed)
    };
    Some(Change { selections: selections.iter().map(follow).collect(), edits })
}

/// The selections go with the copy on that side.
pub fn copy_lines(text: &Rope, selections: &[Selection], side: Side) -> Change {
    let blocks = blocks(text, selections);
    let edits: Vec<Edit> = blocks
        .iter()
        .map(|block| {
            let start = text.line_start_offset(block.start);
            (start..start, format!("{}{}", text.slice(block_text(text, block)), line_break(text)))
        })
        .collect();
    let follow = |(range, is_reversed): &Selection| {
        let first = rows(text, range).start;
        let count = blocks.iter().filter(|block| block.start <= first).count() - usize::from(side == Side::Above);
        let by: usize = edits[..count].iter().map(|(_, new)| new.len()).sum();
        (range.start + by..range.end + by, *is_reversed)
    };
    Change { selections: selections.iter().map(follow).collect(), edits }
}

pub fn delete_lines(text: &Rope, selections: &[Selection]) -> Change {
    let blocks = blocks(text, selections);
    let edits: Vec<Edit> = blocks
        .iter()
        .map(|block| {
            let is_last = block.end == text.lines_len();
            let range = match (is_last, block.start) {
                (false, start) => text.line_start_offset(start)..text.line_start_offset(block.end),
                (true, 0) => 0..text.len(),
                (true, start) => content(text, start - 1).end..text.len(),
            };
            (range, String::new())
        })
        .collect();
    let after = applied(text, &edits);
    let mut carets: Vec<Selection> = Vec::new();
    for selection in selections {
        let first = rows(text, &selection.0).start;
        let gone: usize =
            blocks.iter().take_while(|block| block.start < first).map(|block| block.end.min(first) - block.start).sum();
        let row = (first - gone).min(after.lines_len() - 1);
        let column = text.offset_to_position(caret(selection)).character as usize;
        let offset = at_column(&after, row, column);
        if !carets.contains(&(offset..offset, false)) {
            carets.push((offset..offset, false));
        }
    }
    Change { edits, selections: carets }
}

/// The place in a line, or its end if it is shorter.
fn at_column(text: &Rope, row: usize, column: usize) -> usize {
    let content = content(text, row);
    let line = text.slice(content.clone()).to_string();
    line.char_indices().nth(column).map_or(content.end, |(at, _)| content.start + at)
}

/// Empty lines beside those of the carets. `level` is what a text is indented
/// by.
pub fn insert_lines(text: &Rope, selections: &[Selection], side: Side, level: &str) -> Change {
    let mut rows: Vec<usize> = selections.iter().map(|selection| row(text, caret(selection))).collect();
    let active = rows[0];
    rows.sort_unstable();
    rows.dedup();
    let mut selections = Vec::new();
    let mut edits: Vec<Edit> = Vec::new();
    let mut by = 0;
    for row in rows {
        let line = line(text, row);
        let mut indentation = indentation(&line).to_string();
        let content = content(text, row);
        let (at, new, caret) = match side {
            Side::Above => {
                let new = format!("{indentation}{}", line_break(text));
                (content.start, new, content.start + indentation.len())
            }
            Side::Below => {
                if line.trim_end().ends_with(['{', '[', '(']) {
                    indentation.push_str(level);
                }
                let new = format!("{}{indentation}", line_break(text));
                (content.end, new.clone(), content.end + new.len())
            }
        };
        let caret = caret + by;
        selections.push((row, (caret..caret, false)));
        by += new.len();
        edits.push((at..at, new));
    }
    selections.sort_by_key(|(row, _)| *row != active);
    Change { edits, selections: selections.into_iter().map(|(_, selection)| selection).collect() }
}

/// Each line with the next one, or all lines of a selection.
pub fn join_lines(text: &Rope, selections: &[Selection]) -> Change {
    let mut edits: Vec<Edit> = Vec::new();
    for block in blocks(text, selections) {
        let last = if block.len() == 1 { block.end + 1 } else { block.end }.min(text.lines_len());
        for row in block.start + 1..last {
            let (above, below) = (line(text, row - 1), line(text, row));
            let start = content(text, row - 1).start + above.trim_end().len();
            let end = content(text, row).start + indentation(&below).len();
            let has_both = !above.trim().is_empty() && !below.trim().is_empty();
            // An empty line in between belongs to the edit before.
            match edits.last_mut().filter(|(range, _)| range.end >= start) {
                Some((range, new)) => {
                    range.end = end;
                    *new = if below.trim().is_empty() { String::new() } else { " ".into() };
                }
                None => edits.push((start..end, if has_both { " ".into() } else { String::new() })),
            }
        }
    }
    let selections = selections
        .iter()
        .map(|(range, is_reversed)| {
            if range.is_empty() {
                let row = row(text, range.start);
                let joint =
                    edits.iter().find(|(edit, _)| edit.end >= range.start && self::row(text, edit.start) == row);
                let at = joint.map_or(range.start, |(edit, _)| edit.start);
                let at = moved(at, &edits, false);
                return (at..at, false);
            }
            (moved(range.start, &edits, false)..moved(range.end, &edits, true), *is_reversed)
        })
        .collect();
    Change { edits, selections }
}

/// Each selection, or the word a caret is in.
pub fn change_case(text: &Rope, selections: &[Selection], case: Case) -> Change {
    let mut ranges: Vec<Range<usize>> = selections
        .iter()
        .filter_map(|(range, _)| if range.is_empty() { word_at(text, range.start) } else { Some(range.clone()) })
        .collect();
    ranges.sort_by_key(|range| range.start);
    ranges.dedup_by(|next, last| next.start < last.end);
    let edit = |range: Range<usize>| {
        let old = text.slice(range.clone()).to_string();
        let new = match case {
            Case::Upper => old.to_uppercase(),
            Case::Lower => old.to_lowercase(),
            Case::Title => title_case(&old),
        };
        (range, new)
    };
    following(selections, ranges.into_iter().map(edit).collect())
}

fn title_case(text: &str) -> String {
    let mut is_inside = false;
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_inside {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        is_inside = c.is_alphanumeric() || c == '\'';
    }
    out
}

/// A caret alone means the whole text, as in Monaco.
fn rewrite_blocks(
    text: &Rope,
    selections: &[Selection],
    rewrite: impl Fn(Vec<String>) -> Vec<String>,
) -> Option<Change> {
    let mut edits = Vec::new();
    let is_caret = matches!(selections, [(range, _)] if range.is_empty());
    // The line behind the last line break is none of its own.
    let last = text.lines_len() - usize::from(line(text, text.lines_len() - 1).is_empty());
    let blocks = if is_caret { std::iter::once(0..last).collect() } else { blocks(text, selections) };
    for block in blocks.into_iter().filter(|block| block.len() > 1) {
        let old: Vec<String> = block.clone().map(|row| line(text, row)).collect();
        let new = rewrite(old.clone());
        if new != old {
            edits.push((block_text(text, &block), new.join(line_break(text))));
        }
    }
    (!edits.is_empty()).then(|| following(selections, edits))
}

pub fn sort_lines(text: &Rope, selections: &[Selection], is_descending: bool) -> Option<Change> {
    rewrite_blocks(text, selections, |mut lines| {
        if is_descending {
            lines.sort_by_cached_key(|line| Reverse(line.clone()))
        } else {
            lines.sort()
        };
        lines
    })
}

pub fn delete_duplicate_lines(text: &Rope, selections: &[Selection]) -> Option<Change> {
    rewrite_blocks(text, selections, |mut lines| {
        let mut seen = std::collections::HashSet::new();
        lines.retain(|line| seen.insert(line.clone()));
        lines
    })
}

pub fn trim_line_ends(text: &Rope, selections: &[Selection]) -> Change {
    let edit = |row: usize| {
        let content = content(text, row);
        let length = line(text, row).trim_end().len();
        (length < content.len()).then(|| (content.start + length..content.end, String::new()))
    };
    following(selections, (0..text.lines_len()).filter_map(edit).collect())
}

/// Writes the indentation of every line with tabs, or with spaces.
pub fn convert_indentation(text: &Rope, selections: &[Selection], to_tabs: bool, width: usize) -> Change {
    let edit = |row: usize| {
        let line = line(text, row);
        let old = indentation(&line);
        let column = old.chars().fold(0, |at, c| if c == '\t' { (at / width + 1) * width } else { at + 1 });
        let new = if to_tabs { "\t".repeat(column / width) + &" ".repeat(column % width) } else { " ".repeat(column) };
        let start = text.line_start_offset(row);
        (new != old).then(|| (start..start + old.len(), new))
    };
    following(selections, (0..text.lines_len()).filter_map(edit).collect())
}

/// Every selection as whole lines, with the end of the last one.
pub fn select_lines(text: &Rope, selections: &[Selection]) -> Vec<Selection> {
    let blocks = blocks_to_select(text, selections);
    let end =
        |rows: &Range<usize>| if rows.end == text.lines_len() { text.len() } else { text.line_start_offset(rows.end) };
    blocks.iter().map(|rows| (text.line_start_offset(rows.start)..end(rows), false)).collect()
}

fn blocks_to_select(text: &Rope, selections: &[Selection]) -> Vec<Range<usize>> {
    // Again for whole lines takes the next one too.
    let grown: Vec<Selection> = selections
        .iter()
        .map(|(range, is_reversed)| {
            let last = row(text, range.end);
            (range.start..content(text, last).end.max(range.end), *is_reversed)
        })
        .collect();
    let mut blocks: Vec<Range<usize>> =
        grown.iter().map(|(range, _)| row(text, range.start)..row(text, range.end) + 1).collect();
    blocks.sort_by_key(|rows| rows.start);
    blocks.dedup_by(|next, last| {
        let joins = next.start < last.end;
        if joins {
            last.end = last.end.max(next.end);
        }
        joins
    });
    blocks
}

pub fn carets_at_line_ends(text: &Rope, selections: &[Selection]) -> Vec<Selection> {
    let mut carets: Vec<usize> =
        selections.iter().flat_map(|(range, _)| rows(text, range)).map(|row| content(text, row).end).collect();
    carets.sort_unstable();
    carets.dedup();
    carets.into_iter().map(|at| (at..at, false)).collect()
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The word around a place, or right before it.
pub fn word_at(text: &Rope, offset: usize) -> Option<Range<usize>> {
    let offset = offset.min(text.len());
    let before: usize = text.chars_at(offset).reversed().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    let after: usize = text.chars_at(offset).take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    (before + after > 0).then(|| offset - before..offset + after)
}

fn is_whole_word(text: &str, range: &Range<usize>) -> bool {
    !text[..range.start].chars().next_back().is_some_and(is_word)
        && !text[range.end..].chars().next().is_some_and(is_word)
}

/// Every place where the text has `word`.
pub fn occurrences(text: &str, word: &str, is_whole: bool) -> Vec<Range<usize>> {
    if word.is_empty() {
        return Vec::new();
    }
    let ranges = text.match_indices(word).map(|(at, _)| at..at + word.len());
    ranges.filter(|range| !is_whole || is_whole_word(text, range)).collect()
}

/// The place to select along with the others: the next one that is not yet,
/// from the last selection around the end of the text.
pub fn next_occurrence(places: &[Range<usize>], selections: &[Selection]) -> Option<Range<usize>> {
    let from = selections.first()?.0.end;
    let is_free = |place: &&Range<usize>| !selections.iter().any(|(range, _)| range == *place);
    let after = places.iter().filter(|place| place.start >= from).find(is_free);
    after.or_else(|| places.iter().find(is_free)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` is a caret, `[` and `]` are around a selection.
    fn read(marked: &str) -> (Rope, Vec<Selection>) {
        let (mut text, mut selections, mut start) = (String::new(), Vec::new(), 0);
        for c in marked.chars() {
            match c {
                '|' => selections.push((text.len()..text.len(), false)),
                '[' => start = text.len(),
                ']' => selections.push((start..text.len(), false)),
                c => text.push(c),
            }
        }
        (Rope::from(text.as_str()), selections)
    }

    fn write(text: &Rope, change: &Change) -> String {
        let mut out = applied(text, &change.edits).to_string();
        let mut selections = change.selections.clone();
        selections.sort_by_key(|(range, _)| Reverse(range.start));
        for (range, _) in selections {
            if range.is_empty() {
                out.insert(range.start, '|');
            } else {
                out.insert(range.end, ']');
                out.insert(range.start, '[');
            }
        }
        out
    }

    fn check(from: &str, to: &str, act: impl Fn(&Rope, &[Selection]) -> Change) {
        let (text, selections) = read(from);
        assert_eq!(write(&text, &act(&text, &selections)), to, "from {from:?}");
    }

    #[test]
    fn lines_become_comments_and_back() {
        let act = |text: &Rope, selections: &[Selection]| toggle_line_comment(text, selections, "//");
        check("  a|b", "  // a|b", act);
        check("  // a|b", "  a|b", act);
        check("  //ab|", "  ab|", act);
        check("[  a\n\n    b\n]c", "[  // a\n\n  //   b\n]c", act);
        check("[// a\nb]", "[// // a\n// b]", act);
        check("|", "// |", act);
        check("a|\nx\nb|", "// a|\nx\n// b|", act);
    }

    #[test]
    fn lines_become_comments_with_an_end() {
        let act = |text: &Rope, selections: &[Selection]| toggle_lines_as_block(text, selections, ("/*", "*/"));
        check("  a: |b;", "  /* a: |b; */", act);
        check("  a: b;|", "  /* a: b;| */", act);
        check("  /* a: |b; */", "  a: |b;", act);
        check("[a\n  b]", "[/* a\n  b */]", act);
    }

    #[test]
    fn selections_become_comments_and_back() {
        let act = |text: &Rope, selections: &[Selection]| toggle_block_comment(text, selections, ("/*", "*/"));
        check("a [b] c", "a /* [b] */ c", act);
        check("a /* [b] */ c", "a [b] c", act);
        check("a [/* b */] c", "a [b] c", act);
        check("a | c", "a /* | */ c", act);
        check("a /* x|y */ c", "a x|y c", act);
        check("/* a */ [b]", "/* a */ /* [b] */", act);
    }

    #[test]
    fn lines_move() {
        let up = |text: &Rope, selections: &[Selection]| move_lines(text, selections, Side::Above).unwrap();
        let down = |text: &Rope, selections: &[Selection]| move_lines(text, selections, Side::Below).unwrap();
        check("a\nb|b\nc", "b|b\na\nc", up);
        check("a\nb|b", "b|b\na", up);
        check("[a\nb\n]c\nd", "c\n[a\nb\n]d", down);
        check("a|\r\nb", "b\r\na|", down);
        check("x\na|\ny\nb|", "a|\nx\nb|\ny", up);
        let (text, selections) = read("a|\nb");
        assert_eq!(move_lines(&text, &selections, Side::Above), None);
        let (text, selections) = read("a\nb|");
        assert_eq!(move_lines(&text, &selections, Side::Below), None);
    }

    #[test]
    fn lines_are_copied_and_deleted() {
        check("a|b\nc", "ab\na|b\nc", |text, selections| copy_lines(text, selections, Side::Below));
        check("a|b\nc", "a|b\nab\nc", |text, selections| copy_lines(text, selections, Side::Above));
        check("a|\nb\nc|", "a\na|\nb\nc\nc|", |text, selections| copy_lines(text, selections, Side::Below));
        check("ab\ncd|\nefg", "ab\nef|g", delete_lines);
        check("ab\ncd|", "ab|", delete_lines);
        check("a|", "|", delete_lines);
        check("[a\nb]\nc", "c|", delete_lines);
        check("a|\nb\nc|\nd", "b|\nd|", delete_lines);
    }

    #[test]
    fn lines_are_inserted_and_joined() {
        check("  a|b {\nc", "  ab {\n      |\nc", |text, selections| {
            insert_lines(text, selections, Side::Below, "    ")
        });
        check("x\n  a|b", "x\n  |\n  ab", |text, selections| insert_lines(text, selections, Side::Above, "  "));
        check("a|b  \n   c\nd", "ab| c\nd", join_lines);
        check("[a\n\n  b\nc]", "[a b c]", join_lines);
        check("a|", "a|", join_lines);
    }

    #[test]
    fn words_change_their_case_and_lines_their_order() {
        check("one tw|o", "one TW|O", |text, selections| change_case(text, selections, Case::Upper));
        check("[it's ONE]", "[It's One]", |text, selections| change_case(text, selections, Case::Title));
        check("[b\na\nc]", "[a\nb\nc]", |text, selections| sort_lines(text, selections, false).unwrap());
        check("[b\na\nc]", "[c\nb\na]", |text, selections| sort_lines(text, selections, true).unwrap());
        check("[a\nb\na]", "[a\nb]", |text, selections| delete_duplicate_lines(text, selections).unwrap());
    }

    #[test]
    fn space_is_tidied() {
        check("a  \r\n b\t|", "a\r\n b|", trim_line_ends);
        check("\ta\n    \tb|", "    a\n        b|", |text, all| convert_indentation(text, all, false, 4));
        check("    a\n      b|", "\ta\n\t  b|", |text, all| convert_indentation(text, all, true, 4));
    }

    #[test]
    fn lines_are_selected() {
        let select = |marked: &str| {
            let (text, selections) = read(marked);
            write(&text, &Change { edits: Vec::new(), selections: select_lines(&text, &selections) })
        };
        assert_eq!(select("a|b\ncd\ne"), "[ab\n]cd\ne");
        assert_eq!(select("[ab\n]cd\ne"), "[ab\ncd\n]e");
        assert_eq!(select("ab\n|e"), "ab\n[e]");
        let (text, selections) = read("[ab\ncd\n]e");
        assert_eq!(carets_at_line_ends(&text, &selections), [(2..2, false), (5..5, false)]);
    }

    #[test]
    fn the_next_same_word_is_found_around_the_end() {
        let text = "ab abc ab ab";
        let places = occurrences(text, "ab", true);
        assert_eq!(places, [0..2, 7..9, 10..12]);
        assert_eq!(occurrences(text, "ab", false).len(), 4);
        assert_eq!(next_occurrence(&places, &[(7..9, false)]), Some(10..12));
        assert_eq!(next_occurrence(&places, &[(10..12, false), (7..9, false)]), Some(0..2));
        let all: Vec<Selection> = places.iter().map(|place| (place.clone(), false)).collect();
        assert_eq!(next_occurrence(&places, &all), None);
        assert_eq!(word_at(&Rope::from("a $x_1 b"), 4), Some(2..6));
        assert_eq!(word_at(&Rope::from("a  b"), 2), None);
    }

    #[test]
    fn only_what_differs_changes() {
        let (old, new) = ("a {\nb: c;\n}\nd\n", "a {\n  b: c;\n}\nd\ne\n");
        let edits = differences(old, new);
        assert_eq!(edits, [(4..4, "  ".into()), (14..14, "e\n".into())]);
        assert_eq!(applied(&Rope::from(old), &edits).to_string(), new);
        assert_eq!((carried(old, &edits, 2), carried(old, &edits, 7), carried(old, &edits, 13)), (2, 9, 15));
        let (old, new) = ("a(b,c)", "a(\n  b, c\n)");
        let edits = differences(old, new);
        assert_eq!(applied(&Rope::from(old), &edits).to_string(), new);
        assert_eq!(&new[..carried(old, &edits, 4)], "a(\n  b,");
    }
}
