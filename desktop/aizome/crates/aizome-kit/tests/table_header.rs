//! The pointer over a table's header: rows scroll under it, its bar runs
//! below it, and a column's edge can be dragged to where something else
//! takes the pointer.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::PointerButton;
use aizome_kit::testing::Harness;

const ROW: f64 = 24.0;

struct App {
    size: Size,
    /// Beside a pane, in a split whose divider is at 200.
    split: bool,
    sorts: usize,
    opened: usize,
}

#[derive(Clone, Debug)]
enum Msg {
    Sort,
    Open,
}

impl Program for App {
    type Msg = Msg;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.TableHeader", "Table header", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("Table header").size(self.size.width, self.size.height));
    }
    fn update(&mut self, msg: Msg, _: &mut Cx<Msg>) {
        match msg {
            Msg::Sort => self.sorts += 1,
            Msg::Open => self.opened += 1,
        }
    }
    fn view(&self, _: WindowKey) -> Element<Msg> {
        let columns = vec![Column::new("Name").width(150.0).sortable(), Column::new("More").width(400.0).sortable()];
        let table = table(columns, 40, |row, col| -> Element<Msg> {
            if col == 0 {
                let name = container(text(format!("Row {row}"))).width(130.0).height(ROW);
                mouse_area(name).on_press(Msg::Open).into()
            } else {
                text("More").into()
            }
        })
        .row_height(ROW)
        .on_sort(|_, _| Msg::Sort)
        .id("table");
        if self.split { split(table, text("Pane").id("pane")).first_size(200.0).into() } else { table.into() }
    }
}

fn open(width: f64, height: f64, split: bool) -> (Harness<App>, WindowKey, Rect) {
    let h = Harness::new(App { size: Size::new(width, height), split, sorts: 0, opened: 0 });
    let w = h.window();
    let table = h.find_id(w, "table").unwrap();
    (h, w, table)
}

#[test]
fn a_cell_under_the_header_does_not_take_its_clicks() {
    let (mut h, w, table) = open(300.0, 200.0, false);
    // Half of the first row is behind the header.
    h.scroll(w, table.center(), Vec2::new(0.0, ROW / 2.0));
    h.click(w, table.origin() + Vec2::new(40.0, ROW - 6.0));
    assert_eq!((h.program().sorts, h.program().opened), (1, 0));
    // The half in sight still takes its own.
    h.click(w, table.origin() + Vec2::new(40.0, ROW + 6.0));
    assert_eq!((h.program().sorts, h.program().opened), (1, 1));
}

#[test]
fn the_bar_of_a_very_short_table_stays_below_its_header() {
    for body in [6.0, 9.0, 11.0] {
        let (mut h, w, table) = open(300.0, ROW + body, false);
        h.click(w, table.origin() + Vec2::new(40.0, ROW - 0.5));
        assert_eq!(h.program().sorts, 1, "the bar took a press on the header over a {body}pt body");
    }
}

#[test]
fn a_column_edge_dropped_under_a_divider_does_not_stay_lit() {
    let (mut h, w, table) = open(480.0, 200.0, true);
    let header = Rect::new(table.x0, table.y0, table.x1, table.y0 + ROW);
    let pane = h.find_id(w, "pane").unwrap().center() + Vec2::new(0.0, 40.0);
    let edge = table.origin() + Vec2::new(150.0, ROW / 2.0);
    // The divider has the pointer here, over the table's last points.
    let band = Point::new(table.x1 - 1.0, edge.y);
    h.move_to(w, edge);
    h.press(w, edge, PointerButton::Left, 1);
    h.move_to(w, band);
    h.release(w, band, PointerButton::Left);
    h.move_to(w, pane);
    let left = h.render_rect(w, header, 1.0).to_rgba8().unwrap();
    // Over the table and away again, which puts out any edge left lit.
    h.move_to(w, table.origin() + Vec2::new(40.0, 60.0));
    h.move_to(w, pane);
    let resting = h.render_rect(w, header, 1.0).to_rgba8().unwrap();
    assert!(left == resting, "the column's edge stayed lit with the pointer elsewhere");
}
