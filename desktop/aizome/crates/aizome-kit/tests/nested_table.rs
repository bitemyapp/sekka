//! A cell can scroll under both the table's header and its scrollbars.

use aizome_kit::prelude::*;
use aizome_kit::testing::Harness;

struct ScrollingCells;

impl Program for ScrollingCells {
    type Msg = ();
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ScrollingCells", "Scrolling cells", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<()>) {
        cx.open_window(WindowSpec::new("Scrolling cells").size(300.0, 200.0));
    }
    fn update(&mut self, _: (), _: &mut Cx<()>) {}
    fn view(&self, _: WindowKey) -> Element<()> {
        let columns = vec![Column::new("Nested").width(200.0), Column::new("More").width(200.0)];
        table(columns, 2, |_, col| -> Element<()> {
            if col == 0 {
                scroll(container(text("Tall cell")).width(180.0).height(400.0)).into()
            } else {
                text("Other").into()
            }
        })
        .row_height(100.0)
        .into()
    }
}

fn scroll_first_cell(table_delta: Vec2) {
    let mut h = Harness::new(ScrollingCells);
    let w = h.window();
    // Scroll over the plain column to position the table, then inside the
    // first cell. The same point in the cell is visible in both cases.
    h.scroll(w, Point::new(260.0, 150.0), table_delta);
    h.check_frame_exact(w, 2.0);
    h.scroll(w, Point::new(80.0, 125.0), Vec2::new(0.0, 35.0));
    let frame = h.check_frame_exact(w, 2.0);
    assert!(frame.copied_pixels > 0, "{frame:?}");
    assert_eq!(frame.differing_pixels, 0, "{frame:?}");
}

#[test]
fn scrolling_a_cell_keeps_the_tables_horizontal_scrollbar_in_place() {
    // The first row fills the body down to the horizontal track.
    scroll_first_cell(Vec2::new(4.0, 0.0));
}

#[test]
fn scrolling_a_cell_keeps_the_tables_header_in_place() {
    // The top forty points of the first row are behind the header.
    scroll_first_cell(Vec2::new(0.0, 40.0));
}
