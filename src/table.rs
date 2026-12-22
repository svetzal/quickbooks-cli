use std::fmt;

use comfy_table::{Table as Grid, presets::UTF8_FULL_CONDENSED};

/// A table for people. Cells come from remote records, so control characters are removed.
pub struct Table(Grid);

impl Table {
    pub fn new(headings: &[&str]) -> Self {
        let mut grid = Grid::new();
        grid.load_style(UTF8_FULL_CONDENSED);
        grid.set_header(headings);
        Self(grid)
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.0
            .add_row(cells.iter().map(|cell| crate::qbo::api::printable(cell)));
    }
}

impl fmt::Display for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
