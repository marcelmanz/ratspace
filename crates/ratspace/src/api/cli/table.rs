//! Compact, width-aware tables for human-readable CLI lists.
use super::help;
use anyhow::Result;
use clap::builder::styling::RgbColor;
use comfy_table::{
    Attribute, Cell, Color, ColumnConstraint, ContentArrangement, LineStyle, Table, TableStyle,
};
use std::io::Write;

pub(super) struct Listing<const N: usize> {
    table: Table,
    color: bool,
}

fn rgb(RgbColor(r, g, b): RgbColor) -> Color {
    Color::Rgb { r, g, b }
}

impl<const N: usize> Listing<N> {
    pub fn new(headers: [&str; N]) -> Self {
        let mut table = Table::new();
        // A newly allocated PTY may report zero columns before the first resize.
        if table.width() == Some(0) {
            table.set_width(80);
        }
        let color = table.is_tty()
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
            && std::env::var_os("TERM").is_none_or(|v| v != "dumb");
        table
            .load_style(
                TableStyle::new().header_separator(LineStyle::none().fill('─').junction('─')),
            )
            .set_content_arrangement(ContentArrangement::Dynamic)
            .set_header(headers.map(|s| {
                let cell = Cell::new(s);
                if color {
                    cell.fg(rgb(help::YELLOW)).add_attribute(Attribute::Bold)
                } else {
                    cell
                }
            }));
        Self { table, color }
    }

    pub fn hide_below(&mut self, column: usize, width: u16) {
        if self.table.width().is_some_and(|w| w < width) {
            self.hide(column);
        }
    }

    pub fn hide(&mut self, column: usize) {
        if let Some(column) = self.table.column_mut(column) {
            column.set_constraint(ColumnConstraint::Hidden);
        }
    }

    pub fn row(&mut self, values: [&str; N]) {
        self.table
            .add_row(values.into_iter().enumerate().map(|(i, value)| {
                // Remote titles and program-supplied values must stay inside their cell.
                let cell = Cell::new(value.replace(char::is_control, " "));
                if i == 0 && self.color {
                    cell.fg(rgb(help::BLUE))
                } else {
                    cell
                }
            }));
    }

    pub fn print(self, empty: &str) -> Result<()> {
        let mut out = std::io::stdout().lock();
        if self.table.row_count() == 0 {
            writeln!(out, "{empty}")?;
        } else {
            for line in self.table.lines() {
                writeln!(out, "{}", line.trim_end())?;
            }
        }
        Ok(())
    }
}
