//! Scrolling moves what's drawn as pixels and draws only what it uncovers:
//! each frame, composed as a compositor's buffer gets it (the last frame
//! moved, the damage drawn), must be the window drawn whole.

use std::sync::Arc;

use aizome_kit::column;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Modifiers, NamedKey};
use aizome_kit::testing::{FrameCheck, Harness};
use aizome_kit::widget::{PaintCx, Widget};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    List,
    Scroll,
    Table,
    Tree,
    Editor,
    MarkedEditor,
    Covered,
    Underlaid,
    OverflowingEdge,
    OverflowingFill,
    Well,
    Framed,
}

struct Pages {
    page: Page,
    selected: Vec<usize>,
    reveal: Option<usize>,
    content: EditorContent,
    open: Arc<std::collections::HashSet<u64>>,
}

struct EditorMark;

const MARK: Rect = Rect::new(160.0, 140.0, 168.0, 144.0);

impl Widget for EditorMark {
    fn name(&self) -> &'static str {
        "editor-mark"
    }

    fn paint_over(&self, cx: &mut PaintCx) {
        cx.canvas.fill_rect(MARK, Color::hex(0xff0099));
    }

    fn fixed_over_children(&self) -> &[Rect] {
        &[MARK]
    }
}

#[derive(Clone, Debug)]
enum Msg {
    Select(Vec<usize>),
    Reveal(usize),
    Edit(EditorAction),
    Pressed,
}

impl Pages {
    fn new(page: Page) -> Pages {
        let text: String = (0..400)
            .map(|i| format!("Line {i}: operations stay in points, each window at its output's scale.\n"))
            .collect();
        Pages {
            page,
            selected: vec![3],
            reveal: None,
            content: EditorContent::new(&text),
            open: Arc::new((0..40u64).map(|i| i * 100).collect()),
        }
    }
}

impl Program for Pages {
    type Msg = Msg;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.Scrolling", "Scrolling", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("Scrolling").size(400.0, 300.0));
    }
    fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
        match msg {
            Msg::Select(s) => self.selected = s,
            Msg::Reveal(r) => self.reveal = Some(r),
            Msg::Edit(a) => {
                self.content.perform(a);
            }
            Msg::Pressed => {}
        }
    }
    fn view(&self, _w: WindowKey) -> Element<Msg> {
        let rows = |i: usize| {
            aizome_kit::row![
                icon(Icon::FileText).size(14.0),
                text(format!("file-{i:05}.md")),
                spacer(),
                text(format!("{} KB", i * 7)).mono()
            ]
            .spacing(8.0)
            .padding([0.0, 10.0])
        };
        match self.page {
            Page::List => virtual_list(10_000, 24.0, rows)
                .selected(self.selected.iter().copied())
                .on_select(Msg::Select)
                .id("view")
                .into(),
            Page::Scroll => scroll(
                column(
                    (0..80)
                        .map(|i| {
                            if i % 3 == 0 {
                                button(format!("Button {i}")).on_press(Msg::Pressed).id(format!("b{i}")).into()
                            } else {
                                text(format!("A line of text, number {i}, long enough to wrap at this width maybe."))
                                    .wrap()
                                    .into()
                            }
                        })
                        .collect::<Vec<_>>(),
                )
                .spacing(6.0)
                .padding(12.0),
            )
            .id("view")
            .into(),
            Page::Table => {
                let mut t = table(
                    vec![
                        Column::new("Name").width(220.0),
                        Column::new("Kind").width(160.0),
                        Column::new("Size").width(120.0).align_end(),
                    ],
                    5_000,
                    |r, c| -> Element<Msg> {
                        match c {
                            0 => text(format!("file-{r:05}.md")).into(),
                            1 => text("Markdown document").role(Role::Text2).into(),
                            _ => text(format!("{} KB", r * 13 % 9000)).mono().into(),
                        }
                    },
                )
                .selected(self.selected.iter().copied())
                .on_select(Msg::Select);
                if let Some(r) = self.reveal {
                    t = t.reveal(r);
                }
                t.id("view").into()
            }
            Page::Tree => {
                let items: Vec<TreeItem> = (0..40u64)
                    .map(|b| {
                        TreeItem::branch(
                            b * 100,
                            format!("folder {b}"),
                            (1..8)
                                .map(|l| TreeItem::leaf(b * 100 + l, format!("file {l}")).icon(Icon::FileText))
                                .collect(),
                        )
                        .icon(Icon::Folder)
                    })
                    .collect();
                tree(items).expanded(self.open.clone()).id("view").into()
            }
            Page::Editor | Page::MarkedEditor => {
                let editor = text_editor(&self.content).on_action(Msg::Edit).line_numbers(true).wrap(false).id("view");
                if self.page == Page::MarkedEditor {
                    Element::new(EditorMark, vec![editor.into()])
                } else {
                    editor.into()
                }
            }
            Page::Covered => stack![
                virtual_list(10_000, 24.0, rows).id("view"),
                container(text("Over the list")).padding(8.0).fill(Tone::Raised).border(Edge::Line).center(),
            ]
            .into(),
            Page::Underlaid => stack![
                container(spacer()).border(Edge::Line).width(Fill).height(Fill),
                scroll(
                    column((0..80).map(|i| text(format!("Underlaid row {i}")).into()).collect::<Vec<_>>())
                        .spacing(6.0)
                        .padding(12.0),
                )
                .id("view"),
            ]
            .into(),
            Page::OverflowingEdge | Page::OverflowingFill => {
                let content = container(text("Content")).width(600.0).height(500.0);
                let frame = container(scroll(content).both().id("view")).padding(-20.0);
                let frame = if self.page == Page::OverflowingEdge {
                    frame.edges(Edge::Line, Sides { top: true, right: false, bottom: false, left: true })
                } else {
                    frame.fill(Tone::Sunk)
                };
                container(frame).padding(40.0).into()
            }
            // Rows with nothing under them but the well's fill, flush
            // against its edge (as Tansu's SMART attributes are), wider
            // than the well.
            Page::Well => container(
                scroll(
                    column(
                        (0..80)
                            .map(|i| {
                                text(format!("Attribute {i}: a reading wide enough that the well scrolls sideways as well as down"))
                                    .into()
                            })
                            .collect::<Vec<_>>(),
                    )
                    .spacing(5.0)
                    .padding(10.0),
                )
                .both()
                .id("view"),
            )
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .bevel()
            .into(),
            // A table between edges above and below it (as the file
            // chooser's is).
            Page::Framed => container(
                table(
                    vec![Column::new("Name").width(240.0), Column::new("Size").width(120.0).align_end()],
                    5_000,
                    |r, c| -> Element<Msg> {
                        match c {
                            0 => text(format!("file-{r:05}.md")).into(),
                            _ => text(format!("{} KB", r * 13 % 9000)).mono().into(),
                        }
                    },
                )
                .id("view"),
            )
            .edges(Edge::Line, Sides { top: true, right: false, bottom: true, left: false })
            .into(),
        }
    }
}

fn harness(page: Page) -> (Harness<Pages>, WindowKey) {
    let mut h = Harness::new(Pages::new(page));
    let w = h.window();
    h.focus_window(w, true);
    // The first frame: drawn whole.
    h.check_frame(w);
    (h, w)
}

fn scroll_by(h: &mut Harness<Pages>, w: WindowKey, delta: Vec2) -> FrameCheck {
    let at = h.find_id(w, "view").unwrap().center();
    h.scroll(w, at, delta);
    h.check_frame(w)
}

#[track_caller]
fn moved(c: FrameCheck, area: f64) {
    assert_eq!(c.differs, 0.0, "the frame composed differs from the window drawn whole: {c:?}");
    assert!(c.moves > 0, "pixels moved: {c:?}");
    assert!(c.damaged < area, "drawn: {c:?}, more than {area} pt²");
}

const WINDOW: f64 = 400.0 * 300.0;

#[test]
fn a_list_moves_its_rows_and_draws_the_strip() {
    let (mut h, w) = harness(Page::List);
    for d in [40.0, 40.0, 13.0, -27.0, 200.0, -80.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), 400.0 * (f64::abs(d) + 40.0));
    }
    // A selection changing as it scrolls.
    h.click(w, Point::new(100.0, 100.0));
    h.check_frame(w);
    h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
    // (What waited to be drawn is drawn where it was and where it went.)
    let c = scroll_by(&mut h, w, Vec2::new(0.0, 48.0));
    moved(c, WINDOW * 0.6);
}

#[test]
fn a_scroll_view_moves_its_content() {
    let (mut h, w) = harness(Page::Scroll);
    for d in [40.0, 41.0, -15.0, 120.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), 400.0 * (f64::abs(d) + 40.0));
    }
    // A focused button (its ring reaches out of it) scrolled.
    h.named(w, NamedKey::Tab, Modifiers::NONE);
    h.check_frame(w);
    moved(scroll_by(&mut h, w, Vec2::new(0.0, -40.0)), WINDOW * 0.5);
}

#[test]
fn a_table_moves_its_rows_and_its_header_sideways() {
    let (mut h, w) = harness(Page::Table);
    moved(scroll_by(&mut h, w, Vec2::new(0.0, 40.0)), WINDOW * 0.25);
    moved(scroll_by(&mut h, w, Vec2::new(0.0, 24.0)), WINDOW * 0.25);
    moved(scroll_by(&mut h, w, Vec2::new(30.0, 0.0)), WINDOW * 0.25);
    moved(scroll_by(&mut h, w, Vec2::new(-10.0, 40.0)), WINDOW * 0.4);
}

#[test]
fn an_outline_moves_its_rows() {
    let (mut h, w) = harness(Page::Tree);
    for d in [40.0, 48.0, -24.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), WINDOW * 0.3);
    }
}

#[test]
fn an_editor_moves_its_lines() {
    let (mut h, w) = harness(Page::Editor);
    for d in [40.0, 63.0, -21.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), WINDOW * 0.35);
    }
    // Sideways, the text moves and the gutter stays.
    moved(scroll_by(&mut h, w, Vec2::new(30.0, 0.0)), WINDOW * 0.3);
    // The caret going down a page scrolls it too.
    let e = h.find_id(w, "view").unwrap();
    h.click(w, Point::new(e.x0 + 120.0, e.y0 + 40.0));
    h.check_frame(w);
    for _ in 0..14 {
        h.named(w, NamedKey::ArrowDown, Modifiers::NONE);
        let c = h.check_frame(w);
        assert_eq!(c.differs, 0.0, "{c:?}");
    }
}

#[test]
fn an_editor_scrolls_smoothly_by_sub_line_deltas() {
    let (mut h, w) = harness(Page::Editor);
    // Touchpad-sized deltas (< 21pt line height) moving down across line
    // boundaries and back up must move pixels every step and compose cleanly.
    for d in [5.0, 5.0, 5.0, 5.0, 5.0, 5.0, -5.0, -5.0, -5.0, -5.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), WINDOW * 0.35);
    }
}

#[test]
fn two_editor_moves_carry_a_fixed_marks_pixels_to_their_final_destination() {
    let mut h = Harness::new(Pages::new(Page::MarkedEditor));
    let w = h.window();
    h.focus_window(w, true);
    h.check_frame_exact(w, 1.0);
    // The text moves sideways first. Then the text and gutter move vertically.
    let at = h.find_id(w, "view").unwrap().center();
    h.scroll(w, at, Vec2::new(26.0, 24.0));
    let c = h.check_frame_exact(w, 1.0);
    assert_eq!(c.moves, 2, "{c:?}");
    assert_eq!(c.differing_pixels, 0, "{c:?}");
}

#[test]
fn something_drawn_over_a_list_has_it_drawn_whole() {
    let (mut h, w) = harness(Page::Covered);
    let c = scroll_by(&mut h, w, Vec2::new(0.0, 40.0));
    assert_eq!(c.differs, 0.0, "{c:?}");
    assert_eq!(c.moves, 0, "nothing moved under what's over it: {c:?}");
}

#[test]
fn scrolling_past_a_parents_bounds_keeps_its_edges_and_fill_in_place() {
    for page in [Page::OverflowingEdge, Page::OverflowingFill] {
        let mut h = Harness::new(Pages::new(page));
        let w = h.window();
        h.focus_window(w, true);
        h.check_frame_exact(w, 1.0);
        let at = h.find_id(w, "view").unwrap().center();
        for (x, y) in [(8.0, 0.0), (0.0, 8.0), (-4.0, -4.0), (-4.0, 0.0), (0.0, -4.0)] {
            h.scroll(w, at, Vec2::new(x, y));
            let c = h.check_frame_exact(w, 1.0);
            assert!(c.rasterized_pixels > 0, "{page:?} after ({x}, {y}): {c:?}");
            assert_eq!(c.differing_pixels, 0, "{page:?} after ({x}, {y}): {c:?}");
        }
    }
}

#[test]
fn a_well_keeps_its_edges_where_they_are() {
    // The well's edges and highlight lie under the rows' first and last
    // points: moved with them, each frame would leave a copy across the
    // rows, a line further in for every step of the scroll.
    let (mut h, w) = harness(Page::Well);
    for d in [40.0, 40.0, 13.0, -27.0, -40.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), 400.0 * (f64::abs(d) + 40.0));
    }
    // Sideways, the edges at the sides; and the bars, showing now, stay
    // over the rows that move under them, as the edges do.
    for d in [30.0, -12.0] {
        moved(scroll_by(&mut h, w, Vec2::new(d, 0.0)), 300.0 * (f64::abs(d) + 40.0));
    }
    moved(scroll_by(&mut h, w, Vec2::new(0.0, 40.0)), 400.0 * 80.0);
}

#[test]
fn a_table_between_edges_keeps_them_where_they_are() {
    let (mut h, w) = harness(Page::Framed);
    for d in [40.0, 24.0, 13.0, -27.0] {
        moved(scroll_by(&mut h, w, Vec2::new(0.0, d)), 400.0 * (f64::abs(d) + 40.0));
    }
}

#[test]
fn edges_stay_put_pixel_for_pixel_at_each_scale() {
    // Each frame drawn over the last one as it was composed, as a
    // compositor's buffer is, so that a copy left behind stays and the
    // next step adds another. (At a fractional scale Sidestep draws a move
    // that isn't whole pixels again rather than moving it; the testing
    // platform moves it regardless, so whole scales only.)
    for scale in [1.0, 2.0] {
        for page in [Page::Well, Page::Framed] {
            let mut h = Harness::new(Pages::new(page));
            let w = h.window();
            h.focus_window(w, true);
            h.check_frame_exact(w, scale);
            let at = h.find_id(w, "view").unwrap().center();
            for d in [(0.0, 40.0), (0.0, 13.0), (0.0, -27.0), (30.0, 0.0), (0.0, 24.0)] {
                h.scroll(w, at, Vec2::new(d.0, d.1));
                let c = h.check_frame_exact(w, scale);
                assert_eq!(c.differing_pixels, 0, "{page:?} at {scale}, after {d:?}: {c:?}");
                if scale == 2.0 && d.1 != 0.0 {
                    assert!(c.moves > 0, "{page:?} at {scale}, after {d:?}: pixels moved: {c:?}");
                }
            }
        }
    }
}

#[test]
fn transparent_scroll_over_bordered_sibling_leaves_no_trails() {
    let mut h = Harness::new(Pages::new(Page::Underlaid));
    let w = h.window();
    h.focus_window(w, true);
    h.check_frame_exact(w, 1.0);
    let at = h.find_id(w, "view").unwrap().center();
    for dy in [24.0, 24.0, -16.0] {
        h.scroll(w, at, Vec2::new(0.0, dy));
        let c = h.check_frame_exact(w, 1.0);
        assert_eq!(c.differing_pixels, 0, "after dy={dy}: {c:?}");
        assert_eq!(c.moves, 0, "transparent scroll over earlier sibling redraws instead of copying: {c:?}");
    }
}

#[test]
fn wide_table_reveal_leaves_no_horizontal_scrollbar_trail() {
    let mut h = Harness::new(Pages::new(Page::Table));
    let w = h.window();
    h.focus_window(w, true);
    h.check_frame_exact(w, 1.0);
    // Scroll sideways first so the horizontal scrollbar thumb is visible.
    let at = h.find_id(w, "view").unwrap().center();
    h.scroll(w, at, Vec2::new(30.0, 0.0));
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);
    // Reveal a row just past the viewport bottom so Table::layout scrolls by ~1 row.
    h.send(Msg::Reveal(12));
    let c = h.check_frame_exact(w, 1.0);
    assert_eq!(c.differing_pixels, 0, "horizontal scrollbar left a trail after reveal: {c:?}");
}
