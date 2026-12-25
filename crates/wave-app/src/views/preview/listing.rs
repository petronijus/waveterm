//! Which entries of a directory are shown, and in which order.

use std::cmp::Ordering;

use wave_backend::rpc::FileInfo;

use crate::files::clean_mime_type;

/// The entry that leads to the directory above.
pub const PARENT: &str = "..";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Mode,
    Modified,
    Size,
    Type,
}

impl Column {
    pub const ALL: [Self; 5] = [Self::Name, Self::Mode, Self::Modified, Self::Size, Self::Type];

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Mode => "Perm",
            Self::Modified => "Last Modified",
            Self::Size => "Size",
            Self::Type => "Type",
        }
    }

    pub fn width(self) -> f32 {
        match self {
            Self::Name => 200.0,
            Self::Mode => 91.0,
            Self::Modified => 97.0,
            Self::Size => 55.0,
            Self::Type => 97.0,
        }
    }

    pub fn min_width(self) -> f32 {
        match self {
            Self::Name | Self::Mode => 90.0,
            Self::Modified => 65.0,
            Self::Size => 50.0,
            Self::Type => 97.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Order {
    pub column: Column,
    pub is_descending: bool,
}

impl Order {
    /// The setting `preview:defaultsort`.
    pub fn of_setting(setting: &str) -> Self {
        match setting {
            "modtime" => Self { column: Column::Modified, is_descending: true },
            _ => Self { column: Column::Name, is_descending: false },
        }
    }

    /// For a click on a column's title.
    pub fn clicked(self, column: Column) -> Self {
        Self { column, is_descending: self.column == column && !self.is_descending }
    }

    fn compare(self, a: &FileInfo, b: &FileInfo) -> Ordering {
        let order = match self.column {
            Column::Name => compare_names(&a.name, &b.name),
            Column::Mode => a.mode_str.cmp(&b.mode_str),
            Column::Modified => a.mod_time.cmp(&b.mod_time),
            Column::Size => a.size.cmp(&b.size),
            Column::Type => clean_mime_type(&a.mime_type).cmp(clean_mime_type(&b.mime_type)),
        };
        if self.is_descending { order.reverse() } else { order }
    }
}

/// The places in `entries` of those to show: the way up first, then the ones
/// with `search` (lowercase) in their name.
pub fn arrange(entries: &[FileInfo], search: &str, shows_hidden: bool, order: Order) -> Vec<usize> {
    let is_shown = |entry: &FileInfo| {
        (shows_hidden || entry.name == PARENT || !entry.name.starts_with('.'))
            && entry.name.to_lowercase().contains(search)
    };
    let mut shown: Vec<usize> = (0..entries.len()).filter(|at| is_shown(&entries[*at])).collect();
    shown.sort_by(|a, b| {
        let (a, b) = (&entries[*a], &entries[*b]);
        (b.name == PARENT).cmp(&(a.name == PARENT)).then_with(|| order.compare(a, b))
    });
    shown
}

/// Regardless of case, and numbers by their value: `a2` before `a10`.
fn compare_names(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut left, mut right) = (a.as_str(), b.as_str());
    while !left.is_empty() && !right.is_empty() {
        let (left_part, right_part) = (part(left), part(right));
        let is_number = |part: &str| part.starts_with(|c: char| c.is_ascii_digit());
        let order = match (is_number(left_part), is_number(right_part)) {
            (true, true) => {
                let value = |part: &str| part.trim_start_matches('0').to_string();
                let (left, right) = (value(left_part), value(right_part));
                left.len().cmp(&right.len()).then_with(|| left.cmp(&right))
            }
            _ => left_part.cmp(right_part),
        };
        if order != Ordering::Equal {
            return order;
        }
        (left, right) = (&left[left_part.len()..], &right[right_part.len()..]);
    }
    left.len().cmp(&right.len())
}

/// The digits, or the text without any, that `text` starts with.
fn part(text: &str) -> &str {
    let is_digit = |c: char| c.is_ascii_digit();
    let is_number = text.starts_with(is_digit);
    let end = text.find(|c| is_digit(c) != is_number).unwrap_or(text.len());
    &text[..end]
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::FileInfo;

    use super::{Column, Order, arrange};

    fn names(shown: &[(&str, i64)], search: &str, shows_hidden: bool, order: Order) -> Vec<String> {
        let entry =
            |&(name, size): &(&str, i64)| FileInfo { name: name.into(), size, mod_time: size, ..Default::default() };
        let entries: Vec<_> = shown.iter().map(entry).collect();
        arrange(&entries, search, shows_hidden, order).into_iter().map(|at| entries[at].name.clone()).collect()
    }

    const FILES: [(&str, i64); 6] = [("b10", 1), ("B2", 5), (".hidden", 3), ("..", 0), ("a", 9), ("b2x", 4)];

    #[test]
    fn numbers_in_names_count_by_value() {
        let by_name = Order::of_setting("name");
        assert_eq!(names(&FILES, "", true, by_name), ["..", ".hidden", "a", "B2", "b2x", "b10"]);
    }

    #[test]
    fn the_way_up_stays_first() {
        let newest = Order::of_setting("modtime");
        assert_eq!(names(&FILES, "", false, newest), ["..", "a", "B2", "b2x", "b10"]);
        let descending = Order { column: Column::Name, is_descending: false }.clicked(Column::Name);
        assert_eq!(names(&FILES, "", false, descending)[..2], ["..", "b10"]);
        assert!(!descending.clicked(Column::Size).is_descending);
    }

    #[test]
    fn a_search_ignores_case() {
        assert_eq!(names(&FILES, "b2", true, Order::of_setting("")), ["B2", "b2x"]);
    }
}
