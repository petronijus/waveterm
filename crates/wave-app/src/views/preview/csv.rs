//! A CSV file as a table.

use std::cmp::Ordering;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::prelude::*;
use gpui_kit::*;

const DELIMITERS: [u8; 4] = *b",\t|;";
const MIN_WIDTH: usize = 6;
const MAX_WIDTH: usize = 40;

pub struct CsvView {
    table: Entity<TableState<Rows>>,
}

impl CsvView {
    pub fn new(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(Rows::parse(text), window, cx)
                .sortable(true)
                .col_movable(false)
                .cell_selectable(true)
                .row_header(false)
        });
        Self { table }
    }
}

impl Render for CsvView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let table = DataTable::new(&self.table).bordered(true).small().accessibility_label("Table");
        div().id("table").test_support().size_full().p_1p5().text_xs().child(table)
    }
}

#[derive(Debug)]
struct Rows {
    titles: Vec<SharedString>,
    rows: Vec<Vec<SharedString>>,
    /// How the rows are shown, as places in `rows`.
    order: Vec<usize>,
    /// In characters.
    widths: Vec<usize>,
}

impl Rows {
    fn parse(text: &str) -> Self {
        let text = text.trim();
        let delimiter = delimiter(text);
        let mut rows = records(text, delimiter);
        // Wave's guess: titles start with a letter or a quote, data with a digit.
        let has_titles = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '"');
        let columns = rows.iter().map(Vec::len).max().unwrap_or_default();
        let mut titles = if has_titles && !rows.is_empty() { rows.remove(0) } else { Vec::new() };
        for at in titles.len()..columns {
            titles.push(format!("Column {}", at + 1).into());
        }
        let longest = |at: usize| {
            let cells = rows.iter().take(200).filter_map(|row| row.get(at)).chain([&titles[at]]);
            cells.map(|cell| cell.chars().count()).max().unwrap_or_default().clamp(MIN_WIDTH, MAX_WIDTH)
        };
        let widths = (0..columns).map(longest).collect();
        Self { order: (0..rows.len()).collect(), titles, rows, widths }
    }

    fn cell(&self, row: usize, column: usize) -> SharedString {
        let row = self.order.get(row).and_then(|at| self.rows.get(*at));
        row.and_then(|row| row.get(column)).cloned().unwrap_or_default()
    }

    fn sort(&mut self, column: usize, sort: ColumnSort) {
        self.order = (0..self.rows.len()).collect();
        let cell = |at: &usize| self.rows[*at].get(column).map_or("", |cell| cell.as_str());
        match sort {
            ColumnSort::Default => {}
            ColumnSort::Ascending => self.order.sort_by(|a, b| compare(cell(a), cell(b))),
            ColumnSort::Descending => self.order.sort_by(|a, b| compare(cell(b), cell(a))),
        }
    }
}

fn records(text: &str, delimiter: u8) -> Vec<Vec<SharedString>> {
    let reader =
        ::csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(delimiter).from_reader(text.as_bytes());
    let to_cells = |record: ::csv::StringRecord| record.iter().map(|cell| cell.to_string().into()).collect();
    reader.into_records().filter_map(Result::ok).map(to_cells).collect()
}

/// The one that splits the first lines into the most columns, all of them into
/// as many.
fn delimiter(text: &str) -> u8 {
    let start = text.match_indices('\n').nth(9).map_or(text, |(end, _)| &text[..end]);
    let columns = |delimiter: u8| {
        let counts: Vec<usize> = records(start, delimiter).iter().map(Vec::len).collect();
        let first = counts.first().copied().unwrap_or_default();
        if counts.iter().all(|count| *count == first) { first } else { 0 }
    };
    // The first of equals.
    DELIMITERS
        .into_iter()
        .rev()
        .max_by_key(|delimiter| columns(*delimiter))
        .filter(|best| columns(*best) > 1)
        .unwrap_or(b',')
}

/// Numbers by value and before text.
fn compare(a: &str, b: &str) -> Ordering {
    match (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => a.total_cmp(&b),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        _ => a.to_lowercase().cmp(&b.to_lowercase()),
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.titles.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, at: usize, _: &App) -> Column {
        let width = px(44.0 + 7.5 * self.widths[at] as f32);
        Column::new(at.to_string(), self.titles[at].clone()).width(width).sortable()
    }

    fn perform_sort(&mut self, at: usize, sort: ColumnSort, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        self.sort(at, sort);
        cx.notify();
    }

    fn render_td(
        &mut self,
        row: usize,
        column: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().truncate().child(self.cell(row, column))
    }

    fn cell_label(&self, row: usize, column: usize, _: &App) -> Option<SharedString> {
        Some(self.cell(row, column))
    }

    fn cell_text(&self, row: usize, column: usize, _: &App) -> String {
        self.cell(row, column).to_string()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::table::ColumnSort;

    use super::Rows;

    fn column(rows: &Rows, column: usize) -> Vec<String> {
        (0..rows.rows.len()).map(|row| rows.cell(row, column).to_string()).collect()
    }

    #[test]
    fn titles_are_found_or_made() {
        let rows = Rows::parse("name,size\n\"a, b\",10\nc,9\n");
        assert_eq!(rows.titles, ["name", "size"]);
        assert_eq!(column(&rows, 0), ["a, b", "c"]);
        let rows = Rows::parse("1;2\n3;4;5");
        assert_eq!(rows.titles, ["Column 1"]);
        let rows = Rows::parse("1;2\n3;4");
        assert_eq!(rows.titles, ["Column 1", "Column 2"]);
        assert!(Rows::parse("").titles.is_empty());
    }

    #[test]
    fn short_rows_have_empty_cells() {
        let rows = Rows::parse("a,b\n1\n2,3");
        assert_eq!(column(&rows, 1), ["", "3"]);
    }

    #[test]
    fn numbers_sort_by_value() {
        let mut rows = Rows::parse("n\n10\n9\nx\n-1.5");
        rows.sort(0, ColumnSort::Ascending);
        assert_eq!(column(&rows, 0), ["-1.5", "9", "10", "x"]);
        rows.sort(0, ColumnSort::Descending);
        assert_eq!(column(&rows, 0), ["x", "10", "9", "-1.5"]);
        rows.sort(0, ColumnSort::Default);
        assert_eq!(column(&rows, 0), ["10", "9", "x", "-1.5"]);
    }
}
