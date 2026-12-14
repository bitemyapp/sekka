//! The rows of one of Tasuke's own tables, as they are or as a backup has
//! them: searched, sorted, and one at a time written over below.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::widgets::table::{Column as TableColumn, table};
use aizome_kit::{column, row};

use super::memory::notice;
use super::para;
use crate::app::{Msg, Page, Tasuke};
use crate::memory::{Act, Cell, Draft, Row, Rows, TableView, counted};
use crate::time::capital;

const WIDE: f64 = 980.0;
const ROW: f64 = 30.0;
/// How many rows show before the table scrolls by itself.
const SHOWN: usize = 12;

pub fn view(app: &Tasuke) -> Element<Msg> {
    let Some(view) = &app.looking.table else { return space(0.0) };
    let clock = app.clock();
    let moment = view.backup.as_ref().and_then(|f| app.looking.moments.iter().find(|m| m.file == *f));
    let (from, page) = match (&view.backup, moment) {
        (None, _) => ("Memory".to_owned(), Page::Memory),
        (Some(_), Some(m)) => (capital(&clock.moment(m.at)), Page::Backup),
        (Some(_), None) => ("The backup".to_owned(), Page::Backup),
    };
    let mut top: Vec<Element<Msg>> = vec![
        button(from).icon(Icon::ChevronLeft).compact().on_press(Msg::Show(page)).id("table-back").into(),
        text(view.name.clone()).size(18.0).weight(700.0).into(),
        spacer().into(),
    ];
    if view.backup.is_none() {
        top.push(
            button("Delete the table")
                .destructive()
                .on_press(Msg::MemoryDropTable(view.name.clone()))
                .tooltip("A backup is made first")
                .into(),
        );
    }
    let mut head = column![row_of(top).spacing(12.0).align(Align::Center).width(Fill)].spacing(10.0).width(Fill);
    let mut parts: Vec<Element<Msg>> = Vec::new();
    parts.extend(notice(app));
    match &view.rows {
        None => parts.push(progress_indeterminate().width(240.0).into()),
        Some(Err(e)) => parts.push(super::note(Icon::TriangleAlert, Role::Warning, capital(e))),
        Some(Ok(found)) => {
            head = head.push(para(said(view, found)));
            parts.push(search(view, found));
            if found.rows.is_empty() {
                let words = if view.find.trim().is_empty() { "It has no rows." } else { "No row has those words." };
                parts.push(super::panel(text(words).size(13.0).role(Role::Text3)));
            } else {
                parts.push(grid(view, found));
            }
            if let Some(row) = view.chosen_row() {
                parts.push(one(view, found, row));
            }
        }
    }
    parts.insert(0, head.into());
    scroll(
        container(column_of(parts).spacing(16.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([22.0, 32.0, 36.0, 32.0])
            .width(Fill),
    )
    .key("table")
    .into()
}

/// What can be done with it.
fn said(view: &TableView, found: &Rows) -> &'static str {
    match (view.backup.is_some(), found.editable, found.table.kind.as_str()) {
        (true, ..) => "As the backup has it. Choose a row to read all of it.",
        (_, true, _) => "Tasuke made this to keep things in order. Choose a row to read all of it, or to change it.",
        (_, _, "view") => "It's worked out from Tasuke's other tables, so what's in it is changed there.",
        _ => "Choose a row to read all of it. Tasuke can change it if you ask; one row at a time can't be here.",
    }
}

fn search(view: &TableView, found: &Rows) -> Element<Msg> {
    let shown = found.rows.len() as u64;
    let count = match view.find.trim().is_empty() {
        _ if shown < found.found => format!("the first {shown} of {}", found.found),
        true => counted(found.found as usize, "row", "rows"),
        false => format!("{} of {}", found.found, counted(found.table.row_count as usize, "row", "rows")),
    };
    row![
        search_field(&view.find)
            .placeholder("Search its rows")
            .on_change(|w| Msg::Memory(Act::FindRows(w)))
            .width(Fill)
            .id("table-search"),
        text(count).mono().size(11.5).role(Role::Text3),
    ]
    .spacing(12.0)
    .align(Align::Center)
    .width(Fill)
    .into()
}

fn is_number(c: &Cell) -> bool {
    matches!(c, Cell::Integer(_) | Cell::Real(_))
}

fn grid(view: &TableView, found: &Rows) -> Element<Msg> {
    let columns: Vec<TableColumn> = found
        .table
        .columns
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let cells = || found.rows.iter().take(100).filter_map(|r| r.cells.get(i));
            let longest = cells().map(|c| c.words().chars().take(46).count()).max().unwrap_or(0);
            let width = (longest as f64 * 7.0).max(name.chars().count() as f64 * 7.5 + 18.0) + 18.0;
            let column = TableColumn::new(name.clone()).width(width.clamp(64.0, 340.0)).min_width(48.0).sortable();
            let numbers = cells().all(|c| is_number(c) || *c == Cell::Null) && cells().any(is_number);
            if numbers { column.align_end() } else { column }
        })
        .collect();
    let rows = found.rows.clone();
    let height = ROW * (rows.len().min(SHOWN) + 1) as f64 + 2.0;
    let mut grid = table(columns, rows.len(), move |r, c| match rows[r].cells.get(c) {
        None | Some(Cell::Null) => text("–").size(12.5).role(Role::Text3),
        Some(cell) => {
            let words: String = cell.words().chars().take(160).map(|c| if c.is_control() { ' ' } else { c }).collect();
            text(words).size(12.5).role(if matches!(cell, Cell::Blob(_)) { Role::Text3 } else { Role::Text })
        }
    })
    .row_height(ROW)
    .selected(view.chosen)
    .on_select(|picked| Msg::Memory(Act::ChooseRow(picked.first().copied())))
    .on_sort(|column, ascending| Msg::Memory(Act::SortRows(column, ascending)));
    if let Some((column, ascending)) = view.sort {
        grid = grid.sorted(column, ascending);
    }
    container(grid.height(height).width(Fill)).border(Edge::Line).width(Fill).into()
}

/// The chosen row, a line for each of its columns: to write over in the
/// table as it is, to read in a backup.
fn one(view: &TableView, found: &Rows, row: &Row) -> Element<Msg> {
    let editable = found.editable && row.id.is_some();
    let mut lines: Vec<Element<Msg>> = Vec::new();
    for (i, (name, cell)) in found.table.columns.iter().zip(&row.cells).enumerate() {
        let field: Element<Msg> = match view.drafts.get(i) {
            Some(Draft::Line(words)) if editable => text_field(words)
                .placeholder(if *cell == Cell::Null { "nothing" } else { "" })
                .on_change(move |w| Msg::Memory(Act::WriteCell(i, w)))
                .on_submit(Msg::Memory(Act::SaveRow))
                .width(Fill)
                .into(),
            Some(Draft::Lines(words)) if editable => container(
                text_editor(words)
                    .mono(false)
                    .size(13.0)
                    .current_line(false)
                    .padding(8.0)
                    .on_action(move |a| Msg::Memory(Act::WriteLines(i, a)))
                    .height(110.0)
                    .width(Fill),
            )
            .fill(Tone::Sunk)
            .border(Edge::Line2)
            .width(Fill)
            .into(),
            Some(Draft::Fixed(words)) if editable => container(text(words.clone()).size(13.0).role(Role::Text2)).padding([4.0, 7.0]).width(Fill).into(),
            _ if *cell == Cell::Null => text("nothing").size(13.0).role(Role::Text3).into(),
            _ => text(cell.words()).size(13.0).wrap().line_height(1.45).width(Fill).into(),
        };
        lines.push(
            row![container(text(name.clone()).mono().size(12.0).role(Role::Text2)).padding([4.0, 0.0]).width(150.0), field]
                .spacing(12.0)
                .align(Align::Start)
                .width(Fill)
                .into(),
        );
    }
    if editable {
        let changed = view.rewritten().is_some();
        lines.push(
            row![
                button("Delete the row").destructive().compact().on_press(Msg::Memory(Act::DeleteRow)).id("row-delete"),
                spacer(),
                button("Start over").compact().enabled(changed).on_press(Msg::Memory(Act::PutRowRight)),
                button("Save")
                    .primary()
                    .compact()
                    .enabled(changed)
                    .on_press(Msg::Memory(Act::SaveRow))
                    .id("row-save"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .padding([6.0, 0.0, 0.0, 0.0])
            .width(Fill)
            .into(),
        );
    }
    super::panel(column_of(lines).spacing(8.0).width(Fill)).key(("row", row.id, view.chosen))
}
