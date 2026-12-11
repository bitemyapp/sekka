//! Reusable scroll bars across `text_editor`, `scroll`, `table`, `split`,
//! and the standalone `scrollbar` element.

use std::time::Duration;

use aizome_kit::column;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Cursor, PointerButton};
use aizome_kit::testing::Harness;
use aizome_kit::widgets::scrollbar::LINGER;
use aizome_kit::{EditorAction, EditorContent};

/// Count pixels in `rect` whose RGBA values differ between two snapshots.
fn diff_pixels<P: Program>(h: &mut Harness<P>, w: WindowKey, a: &[u8], rect: Rect) -> usize {
    let b = h.render_rect(w, rect, 1.0).to_rgba8().expect("rgba");
    assert_eq!(a.len(), b.len());
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(x, y)| x != y).count()
}

fn snap<P: Program>(h: &mut Harness<P>, w: WindowKey, rect: Rect) -> Vec<u8> {
    h.render_rect(w, rect, 1.0).to_rgba8().expect("rgba")
}

// 1. TextEditor scrollbars (wrapped, single long paragraph, unwrapped, timers, cursor).

struct EditorApp {
    content: EditorContent,
    wrap: bool,
    clicked: Vec<usize>,
}

#[derive(Clone, Debug)]
enum EditorMsg {
    Edit(EditorAction),
    Clicked(usize),
}

impl EditorApp {
    fn new(text: &str, wrap: bool) -> Self {
        Self { content: EditorContent::new(text), wrap, clicked: Vec::new() }
    }
}

impl Program for EditorApp {
    type Msg = EditorMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ScrollEditor", "ScrollEditor", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<EditorMsg>) {
        cx.open_window(WindowSpec::new("ScrollEditor").size(480.0, 260.0));
    }

    fn update(&mut self, msg: EditorMsg, _cx: &mut Cx<EditorMsg>) {
        match msg {
            EditorMsg::Edit(a) => {
                self.content.perform(a);
            }
            EditorMsg::Clicked(at) => self.clicked.push(at),
        }
    }

    fn view(&self, _w: WindowKey) -> Element<EditorMsg> {
        let rope = self.content.rope().clone();
        text_editor(&self.content)
            .wrap(self.wrap)
            .on_action(EditorMsg::Edit)
            .on_click(move |at, _| (rope.get_char(at) == Some('[')).then_some(EditorMsg::Clicked(at)))
            .id("editor")
            .into()
    }
}

#[test]
fn text_editor_scrollbar_clicks_drags_and_sets_cursor_without_moving_caret() {
    let text: String = (0..120).map(|i| format!("- [ ] Line {i:03}: [clickable] note content\n")).collect();
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();

    // Place caret near the start of line 0.
    h.click(w, Point::new(e.x0 + 60.0, e.y0 + 18.0));
    let start_sel = h.program().content.selection();
    assert_eq!(h.program().content.cursor_position().0, 0);

    // Cursor switches to Text over content, Default over the scrollbar strip, and back to Text.
    h.move_to(w, Point::new(e.x0 + 100.0, e.y0 + 60.0));
    assert_eq!(h.platform.cursors.values().copied().last(), Some(Cursor::Text));
    h.move_to(w, Point::new(e.x1 - 4.0, e.y0 + 60.0));
    assert_eq!(h.platform.cursors.values().copied().last(), Some(Cursor::Default));
    h.move_to(w, Point::new(e.x0 + 100.0, e.y0 + 60.0));
    assert_eq!(h.platform.cursors.values().copied().last(), Some(Cursor::Text));

    // Clicking the scrollbar track near the bottom scrolls without moving the caret or firing on_click.
    h.click(w, Point::new(e.x1 - 4.0, e.y1 - 24.0));
    assert_eq!(h.program().content.selection(), start_sel, "scrollbar click must not move caret");
    assert!(h.program().clicked.is_empty(), "scrollbar click must not fire on_click");

    // Clicking inside the text area now lands on a far-down line.
    h.click(w, Point::new(e.x0 + 80.0, e.y0 + 20.0));
    let (jumped_line, _) = h.program().content.cursor_position();
    assert!(jumped_line > 60, "expected track click to scroll deep into document, landed at line {jumped_line}");

    // Dragging the thumb back to the top scrolls back to line 0.
    let before_drag = h.program().content.selection();
    h.drag(w, Point::new(e.x1 - 4.0, e.y1 - 24.0), Point::new(e.x1 - 4.0, e.y0 + 8.0), 8);
    assert_eq!(h.program().content.selection(), before_drag, "scrollbar drag must not move caret");
    h.click(w, Point::new(e.x0 + 80.0, e.y0 + 20.0));
    assert_eq!(h.program().content.cursor_position().0, 0, "dragging thumb to top returned to line 0");
}

#[test]
fn text_editor_single_wrapped_paragraph_scrolls_via_scrollbar() {
    let text = "wrapped paragraph text ".repeat(260);
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();

    // Drag scrollbar down to the bottom of the single wrapped paragraph.
    h.click(w, Point::new(e.x1 - 4.0, e.y1 - 16.0));
    h.click(w, Point::new(e.x0 + 60.0, e.y0 + 20.0));
    let head = h.program().content.selection().head;
    assert!(head > 2_000, "expected scrollbar to scroll deep into wrapped single line, got char {head}");
}

#[test]
fn text_editor_unwrapped_horizontal_scrollbar_drags() {
    let long_line = (0..180).map(|i| format!("w{i:03} ")).collect::<String>();
    let text: String = (0..40).map(|i| format!("{i:02}: {long_line}\n")).collect();
    let mut h = Harness::new(EditorApp::new(&text, false));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();

    // Click near the right end of the horizontal scrollbar along the bottom edge.
    h.click(w, Point::new(e.x1 - 36.0, e.y1 - 4.0));
    h.click(w, Point::new(e.x0 + 40.0, e.y0 + 20.0));
    let (_, col) = h.program().content.cursor_position();
    assert!(col > 40, "expected horizontal scrollbar click to scroll right, landed at col {col}");
}

#[test]
fn text_editor_linger_timer_resets_on_repeated_scroll_and_hides_deterministically() {
    let text: String = (0..100).map(|i| format!("Line {i:03}\n")).collect();
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    let e = h.find_id(w, "editor").unwrap();
    let strip = Rect::new(e.x1 - 12.0, e.y0, e.x1, e.y1);

    // At rest (no scroll, no hover), capture the empty bar strip.
    let at_rest = snap(&mut h, w, strip);

    // Scroll once -> bar appears.
    h.scroll(w, e.center(), Vec2::new(0.0, 42.0));
    assert!(diff_pixels(&mut h, w, &at_rest, strip) > 0, "bar should appear after scroll");

    // Advance 600ms (< LINGER) and scroll again -> replaceable timer resets!
    h.advance(Duration::from_millis(600));
    h.scroll(w, e.center(), Vec2::new(0.0, 42.0));
    // Another 500ms (1100ms since first scroll, 500ms since second): bar must STILL show.
    h.advance(Duration::from_millis(500));
    assert!(diff_pixels(&mut h, w, &at_rest, strip) > 0, "bar hid early on stale timer");

    // Another 500ms (1000ms > LINGER since second scroll): bar hides cleanly.
    h.advance(Duration::from_millis(500));
    assert_eq!(diff_pixels(&mut h, w, &at_rest, strip), 0, "bar did not hide after LINGER");
}

#[test]
fn text_editor_caret_blink_and_scroll_linger_do_not_interfere() {
    let text: String = (0..100).map(|i| format!("Line {i:03}\n")).collect();
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();
    h.click(w, Point::new(e.x0 + 20.0, e.y0 + 18.0));
    // Capture resting bar strip with line 0 highlighted; scrolling down and back
    // keeps line 0's band in place while arming both blink and linger timers.
    let bar_strip = Rect::new(e.x1 - 12.0, e.y0, e.x1, e.y1);
    let at_rest = snap(&mut h, w, bar_strip);

    h.scroll(w, e.center(), Vec2::new(0.0, 21.0));
    h.scroll(w, e.center(), Vec2::new(0.0, -21.0));
    assert!(diff_pixels(&mut h, w, &at_rest, bar_strip) > 0, "scrollbar should show after scroll");

    // Caret blink (530ms) fires (damaging the caret) without hiding the scrollbar (900ms).
    h.take_damage(w);
    h.advance(Duration::from_millis(550));
    assert!(!h.take_damage(w).is_empty(), "caret blink should still tick while scrollbar lingers");
    assert!(diff_pixels(&mut h, w, &at_rest, bar_strip) > 0, "caret blink hid scrollbar early");

    // Once LINGER elapses, scrollbar hides cleanly.
    h.advance(Duration::from_millis(400));
    assert_eq!(diff_pixels(&mut h, w, &at_rest, bar_strip), 0, "scrollbar did not hide after LINGER");
}

#[test]
fn text_editor_100k_line_scrollbar_drags_fast() {
    let text: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();

    let started = std::time::Instant::now();
    h.drag(w, Point::new(e.x1 - 4.0, e.y0 + 8.0), Point::new(e.x1 - 4.0, e.y1 - 12.0), 10);
    assert!(started.elapsed() < Duration::from_secs(3), "100k scrollbar drag was too slow");
    h.click(w, Point::new(e.x0 + 60.0, e.y0 + 20.0));
    let (line, _) = h.program().content.cursor_position();
    assert!(line > 80_000, "expected scrollbar drag near bottom of 100k doc, landed on line {line}");
}

// 2. ScrollWidget: full-width children must not steal scrollbar clicks, hover clears on leave,
//    vertical-only scroll views don't paint horizontal bars, and linger resets properly.

struct SidebarScroll {
    pressed: Vec<usize>,
    wide: bool,
}

#[derive(Clone, Debug)]
enum SidebarMsg {
    Press(usize),
}

impl Program for SidebarScroll {
    type Msg = SidebarMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.SidebarScroll", "SidebarScroll", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<SidebarMsg>) {
        cx.open_window(WindowSpec::new("SidebarScroll").size(260.0, 220.0));
    }

    fn update(&mut self, msg: SidebarMsg, _cx: &mut Cx<SidebarMsg>) {
        let SidebarMsg::Press(i) = msg;
        self.pressed.push(i);
    }

    fn view(&self, _w: WindowKey) -> Element<SidebarMsg> {
        let items: Vec<Element<SidebarMsg>> = (0..40)
            .map(|i| {
                let label = if self.wide {
                    format!("Very wide sidebar folder item number {i:02} that exceeds 260 points easily")
                } else {
                    format!("Folder {i:02}")
                };
                sidebar_item(Icon::Folder, label, i == 0).on_press(SidebarMsg::Press(i)).id(format!("row{i}")).into()
            })
            .collect();
        scroll(aizome_kit::widgets::layout::column(items).width(if self.wide { Length::Fixed(500.0) } else { Fill }))
            .id("scroller")
            .into()
    }
}

#[test]
fn scroll_view_bar_does_not_activate_full_width_children_and_hides_after_linger() {
    let mut h = Harness::new(SidebarScroll { pressed: Vec::new(), wide: false });
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let before_y = h.find_id(w, "row0").unwrap().y0;

    // Click and drag along the right edge directly over full-width sidebar items.
    h.click(w, Point::new(s.x1 - 4.0, s.y1 - 20.0));
    assert!(h.program().pressed.is_empty(), "clicking scrollbar activated a child: {:?}", h.program().pressed);
    let after_y = h.find_id(w, "row0").unwrap().y0;
    assert!(after_y < before_y - 100.0, "scrollbar click did not scroll: {before_y} -> {after_y}");

    // Clicking away from the scrollbar still activates the sidebar item normally.
    h.click(w, Point::new(s.x0 + 40.0, s.y0 + 12.0));
    assert_eq!(h.program().pressed.len(), 1);

    // Move pointer away and wait for LINGER -> bar hides cleanly.
    let strip = Rect::new(s.x1 - 12.0, s.y0, s.x1, s.y1);
    h.move_to(w, Point::new(s.x0 + 10.0, s.y0 + 10.0));
    h.advance(LINGER + Duration::from_millis(50));
    let at_rest = snap(&mut h, w, strip);

    // Hovering reveals the bar; leaving clears hover.
    h.move_to(w, Point::new(s.x1 - 4.0, s.y0 + 40.0));
    assert!(diff_pixels(&mut h, w, &at_rest, strip) > 0, "hover should reveal bar");
    h.move_to(w, Point::new(s.x0 + 10.0, s.y0 + 10.0));
    assert_eq!(diff_pixels(&mut h, w, &at_rest, strip), 0, "leaving bar should hide un-lingering bar");
}

#[test]
fn vertical_only_scroll_view_has_no_horizontal_scrollbar() {
    let mut h = Harness::new(SidebarScroll { pressed: Vec::new(), wide: true });
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let bottom_strip = Rect::new(s.x0 + 4.0, s.y1 - 10.0, s.x1 - 16.0, s.y1);
    let before = snap(&mut h, w, bottom_strip);
    h.scroll(w, s.center(), Vec2::new(0.0, 48.0));
    h.move_to(w, Point::new(s.center().x, s.y1 - 4.0));
    // Scroll row0 back to 0 so the underlying row pixels match, while linger is still active.
    h.scroll(w, s.center(), Vec2::new(0.0, -48.0));
    assert_eq!(diff_pixels(&mut h, w, &before, bottom_strip), 0, "vertical-only scroll drew a horizontal bar");
}

// 3. TableWidget: vertical bar starts below sticky header, horizontal bar sits at bottom,
//    and bar clicks don't select rows or block header clicks.

struct TableApp {
    selected: Vec<usize>,
    sorted: Option<(usize, bool)>,
}

#[derive(Clone, Debug)]
enum TableMsg {
    Select(Vec<usize>),
    Sort(usize, bool),
}

impl Program for TableApp {
    type Msg = TableMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ScrollTable", "ScrollTable", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<TableMsg>) {
        cx.open_window(WindowSpec::new("ScrollTable").size(320.0, 240.0));
    }

    fn update(&mut self, msg: TableMsg, _cx: &mut Cx<TableMsg>) {
        match msg {
            TableMsg::Select(s) => self.selected = s,
            TableMsg::Sort(c, asc) => self.sorted = Some((c, asc)),
        }
    }

    fn view(&self, _w: WindowKey) -> Element<TableMsg> {
        let mut t = table(
            vec![
                Column::new("Name").width(200.0).sortable(),
                Column::new("Kind").width(180.0).sortable(),
                Column::new("Size").width(140.0).sortable(),
            ],
            200,
            |r, c| -> Element<TableMsg> {
                match c {
                    0 => text(format!("item-{r:03}")).into(),
                    1 => text("Document").into(),
                    _ => text(format!("{r} KB")).mono().into(),
                }
            },
        )
        .selected(self.selected.iter().copied())
        .on_select(TableMsg::Select)
        .on_sort(TableMsg::Sort)
        .id("table");
        if let Some((c, asc)) = self.sorted {
            t = t.sorted(c, asc);
        }
        t.into()
    }
}

#[test]
fn table_scrollbar_clears_sticky_header_and_does_not_select_rows() {
    let mut h = Harness::new(TableApp { selected: Vec::new(), sorted: None });
    let w = h.window();
    let t = h.find_id(w, "table").unwrap();

    // Header right edge belongs to the header (not the vertical scrollbar): clicking sorts column 1.
    let header_right = Rect::new(t.x1 - 12.0, t.y0, t.x1, t.y0 + 24.0);
    let header_before = snap(&mut h, w, header_right);
    h.scroll(w, t.center(), Vec2::new(0.0, 24.0));
    assert_eq!(diff_pixels(&mut h, w, &header_before, header_right), 0, "vertical scrollbar painted over table header");

    h.click(w, Point::new(t.x1 - 6.0, t.y0 + 12.0));
    assert_eq!(h.program().sorted, Some((1, true)), "header click near right edge should still sort");

    // Clicking the vertical scrollbar below the header scrolls rows without selecting any row.
    h.click(w, Point::new(t.x1 - 4.0, t.y1 - 30.0));
    assert!(h.program().selected.is_empty(), "vertical scrollbar click selected a row: {:?}", h.program().selected);
    assert!(!h.texts(w).iter().any(|s| s == "item-000"), "table did not scroll vertically");

    // Clicking the horizontal scrollbar at the bottom scrolls columns without selecting rows.
    h.click(w, Point::new(t.x1 - 36.0, t.y1 - 4.0));
    assert!(h.program().selected.is_empty(), "horizontal scrollbar click selected a row");
    assert!(h.texts(w).iter().any(|s| s.ends_with(" KB")), "horizontal scrollbar did not reveal Size column");
}

// 4. SplitWidget: divider must not steal the first pane's adjacent scrollbar.

struct SplitApp {
    resized: Vec<f64>,
}

#[derive(Clone, Debug)]
enum SplitMsg {
    Resize(f64),
}

impl Program for SplitApp {
    type Msg = SplitMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ScrollSplit", "ScrollSplit", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<SplitMsg>) {
        cx.open_window(WindowSpec::new("ScrollSplit").size(500.0, 240.0));
    }

    fn update(&mut self, msg: SplitMsg, _cx: &mut Cx<SplitMsg>) {
        let SplitMsg::Resize(at) = msg;
        self.resized.push(at);
    }

    fn view(&self, _w: WindowKey) -> Element<SplitMsg> {
        let left = scroll(
            aizome_kit::widgets::layout::column(
                (0..40).map(|i| text(format!("Left item {i:02}")).id(format!("l{i}")).into()).collect::<Vec<_>>(),
            )
            .spacing(8.0)
            .padding(8.0),
        )
        .id("left");
        let right = container(text("Right pane")).width(Fill).height(Fill).id("right");
        split(left, right).first_size(200.0).on_resize(SplitMsg::Resize).into()
    }
}

#[test]
fn split_divider_does_not_steal_first_pane_scrollbar() {
    let mut h = Harness::new(SplitApp { resized: Vec::new() });
    let w = h.window();
    let left = h.find_id(w, "left").unwrap();
    let before_y = h.find_id(w, "l0").unwrap().y0;

    // The divider reaches 3.5pt into the first pane (over the inner end of
    // its bar, so a press beside it resizes); the rest of the bar is the
    // bar's. Drag at `left.x1 - 6.0` (`at - 6.0`), on the widened track.
    h.drag(w, Point::new(left.x1 - 6.0, left.y0 + 16.0), Point::new(left.x1 - 6.0, left.y1 - 24.0), 6);
    assert!(h.program().resized.is_empty(), "split divider stole first-pane scrollbar drag: {:?}", h.program().resized);
    let after_y = h.find_id(w, "l0").unwrap().y0;
    assert!(after_y < before_y - 80.0, "first-pane scrollbar did not scroll: {before_y} -> {after_y}");

    // Dragging the divider itself (`left.x1 + 1.0`) still resizes the split.
    h.drag(w, Point::new(left.x1 + 1.0, left.center().y), Point::new(left.x1 + 41.0, left.center().y), 4);
    assert!(!h.program().resized.is_empty(), "split divider stopped resizing");
    assert!(h.find_id(w, "left").unwrap().width() > 220.0);
}

// 5. Standalone `scrollbar(axis, range)` element.

struct StandaloneBar {
    v: f64,
    h: f64,
    content: f64,
}

#[derive(Clone, Debug)]
enum BarMsg {
    V(f64),
    H(f64),
    Fit,
}

impl Program for StandaloneBar {
    type Msg = BarMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.StandaloneBar", "StandaloneBar", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<BarMsg>) {
        cx.open_window(WindowSpec::new("StandaloneBar").size(300.0, 240.0));
    }

    fn update(&mut self, msg: BarMsg, _cx: &mut Cx<BarMsg>) {
        match msg {
            BarMsg::V(v) => self.v = v,
            BarMsg::H(x) => self.h = x,
            BarMsg::Fit => self.content = 100.0,
        }
    }

    fn view(&self, _w: WindowKey) -> Element<BarMsg> {
        column![
            aizome_kit::row![
                spacer(),
                scrollbar(ScrollAxis::Vertical, ScrollRange::new(self.v, 200.0, self.content))
                    .always_visible(true)
                    .on_scroll(BarMsg::V)
                    .height(200.0)
                    .id("vbar"),
            ]
            .height(200.0),
            scrollbar(ScrollAxis::Horizontal, ScrollRange::new(self.h, 280.0, self.content))
                .always_visible(true)
                .on_scroll(BarMsg::H)
                .width(280.0)
                .id("hbar"),
        ]
        .into()
    }
}

#[test]
fn standalone_scrollbar_clicks_drags_and_is_inert_when_content_fits() {
    let mut h = Harness::new(StandaloneBar { v: 0.0, h: 0.0, content: 1000.0 });
    let w = h.window();
    let vb = h.find_id(w, "vbar").unwrap();
    let hb = h.find_id(w, "hbar").unwrap();

    // Clicking on the thumb itself (at top) does not jump before dragging.
    h.press(w, Point::new(vb.center().x, vb.y0 + 10.0), PointerButton::Left, 1);
    assert_eq!(h.program().v, 0.0, "thumb press jumped unexpectedly");
    h.release(w, Point::new(vb.center().x, vb.y0 + 10.0), PointerButton::Left);

    // Dragging the vertical thumb scrolls smoothly.
    h.drag(w, Point::new(vb.center().x, vb.y0 + 10.0), Point::new(vb.center().x, vb.y1 - 10.0), 6);
    assert!(h.program().v > 650.0, "expected vertical drag near bottom, got {}", h.program().v);

    // Clicking the horizontal track jumps horizontally.
    h.click(w, Point::new(hb.x1 - 20.0, hb.center().y));
    assert!(h.program().h > 500.0, "expected horizontal track click near right, got {}", h.program().h);

    // When content fits within visible, both bars become inert.
    h.send(BarMsg::Fit);
    let v_before = h.program().v;
    h.click(w, Point::new(vb.center().x, vb.center().y));
    assert_eq!(h.program().v, v_before, "non-overflowing standalone bar emitted scroll");
}

#[test]
fn scroll_view_with_shifted_viewport_stays_within_bounds_at_scale_2() {
    // Also exercise exact-frame compositing while scrollbar is hovered & dragged.
    let mut h = Harness::new(SidebarScroll { pressed: Vec::new(), wide: false });
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    h.check_frame_exact(w, 2.0);
    h.scroll(w, s.center(), Vec2::new(0.0, 36.0));
    let frame = h.check_frame_exact(w, 2.0);
    assert_eq!(frame.differing_pixels, 0, "scroll with overlay bar must composite cleanly: {frame:?}");
    h.move_to(w, Point::new(s.x1 - 4.0, s.y0 + 40.0));
    let frame = h.check_frame_exact(w, 2.0);
    assert_eq!(frame.differing_pixels, 0, "hovering bar must composite cleanly: {frame:?}");
    h.advance(LINGER + Duration::from_millis(50));
    let frame = h.check_frame_exact(w, 2.0);
    assert_eq!(frame.differing_pixels, 0, "hiding bar after linger must composite cleanly: {frame:?}");
}

// 6. The cursor goes back to what's under the pointer: a child under the
//    hover strip, or another widget a bar drag ends over.

fn cursor<P: Program>(h: &Harness<P>) -> Option<Cursor> {
    h.platform.cursors.values().copied().last()
}

struct FieldsScroll;

#[derive(Clone, Debug)]
enum FieldMsg {}

impl Program for FieldsScroll {
    type Msg = FieldMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.FieldsScroll", "FieldsScroll", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<FieldMsg>) {
        cx.open_window(WindowSpec::new("FieldsScroll").size(260.0, 220.0));
    }

    fn update(&mut self, msg: FieldMsg, _cx: &mut Cx<FieldMsg>) {
        match msg {}
    }

    fn view(&self, _w: WindowKey) -> Element<FieldMsg> {
        let rows: Vec<Element<FieldMsg>> =
            (0..30).map(|i| text_field(&format!("Field {i:02}")).id(format!("f{i}")).into()).collect();
        scroll(aizome_kit::widgets::layout::column(rows).spacing(4.0).width(Fill)).id("scroller").into()
    }
}

#[test]
fn scroll_view_hands_the_cursor_back_to_a_child_under_its_hover_strip() {
    let mut h = Harness::new(FieldsScroll);
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let f = h.find_id(w, "f2").unwrap();
    assert!(f.x1 > s.x1 - 13.0, "the field should reach under the hover strip: {f:?} in {s:?}");
    let y = f.center().y;

    h.move_to(w, Point::new(s.x0 + 60.0, y));
    assert_eq!(cursor(&h), Some(Cursor::Text));
    // On the bar's hit strip (a press there is the bar's): the default cursor.
    h.move_to(w, Point::new(s.x1 - 4.0, y));
    assert_eq!(cursor(&h), Some(Cursor::Default));
    // Past the hit strip but still in the hover strip, over the field: a
    // press there goes to the field, so its cursor shows.
    h.move_to(w, Point::new(s.x1 - 13.0, y));
    assert_eq!(cursor(&h), Some(Cursor::Text), "over the field under the hover strip");
    h.move_to(w, Point::new(s.x0 + 60.0, y));
    assert_eq!(cursor(&h), Some(Cursor::Text), "leaving the hover strip along the field");
}

struct EditorBeside {
    content: EditorContent,
    pressed: usize,
}

#[derive(Clone, Debug)]
enum BesideMsg {
    Edit(EditorAction),
    Press,
}

impl Program for EditorBeside {
    type Msg = BesideMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.EditorBeside", "EditorBeside", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<BesideMsg>) {
        cx.open_window(WindowSpec::new("EditorBeside").size(420.0, 300.0));
    }

    fn update(&mut self, msg: BesideMsg, _cx: &mut Cx<BesideMsg>) {
        match msg {
            BesideMsg::Edit(a) => {
                self.content.perform(a);
            }
            BesideMsg::Press => self.pressed += 1,
        }
    }

    fn view(&self, _w: WindowKey) -> Element<BesideMsg> {
        column![
            text_editor(&self.content).on_action(BesideMsg::Edit).height(Length::Fixed(180.0)).id("editor"),
            mouse_area(container(text("Target")).width(Fill).height(Length::Fixed(80.0)))
                .cursor(Cursor::Pointer)
                .on_press(BesideMsg::Press)
                .id("target"),
        ]
        .into()
    }
}

#[test]
fn a_bar_drag_ending_over_another_widget_shows_that_widgets_cursor() {
    let text: String = (0..120).map(|i| format!("Line {i:03}\n")).collect();
    let mut h = Harness::new(EditorBeside { content: EditorContent::new(&text), pressed: 0 });
    let w = h.window();
    let e = h.find_id(w, "editor").unwrap();
    let t = h.find_id(w, "target").unwrap();
    assert!(t.y0 >= e.y1, "the target should be below the editor: {t:?} {e:?}");

    // Take the editor's thumb and let it go over the target below.
    h.drag(w, Point::new(e.x1 - 4.0, e.y0 + 8.0), Point::new(e.x1 - 4.0, t.center().y), 6);
    assert_eq!(cursor(&h), Some(Cursor::Pointer), "the target's cursor once the drag ends over it");
    assert_eq!(h.program().pressed, 0, "the drag's release must not press the target");

    // Back on the editor's text: its own cursor.
    h.move_to(w, e.center());
    assert_eq!(cursor(&h), Some(Cursor::Text));
}

// 7. The bar's strip is kept from children for hover and the left button
//    only: right clicks, drops and the wheel still reach them.

#[derive(Default)]
struct MenuRows {
    right: Vec<usize>,
    dropped: Vec<usize>,
    pressed: Vec<usize>,
}

#[derive(Clone, Debug)]
enum RowMsg {
    Right(usize),
    Drop(usize),
    Press(usize),
}

impl Program for MenuRows {
    type Msg = RowMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.MenuRows", "MenuRows", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<RowMsg>) {
        cx.open_window(WindowSpec::new("MenuRows").size(260.0, 220.0));
    }

    fn update(&mut self, msg: RowMsg, _cx: &mut Cx<RowMsg>) {
        match msg {
            RowMsg::Right(i) => self.right.push(i),
            RowMsg::Drop(i) => self.dropped.push(i),
            RowMsg::Press(i) => self.pressed.push(i),
        }
    }

    fn view(&self, _w: WindowKey) -> Element<RowMsg> {
        let rows: Vec<Element<RowMsg>> = (0..40)
            .map(|i| {
                mouse_area(container(text(format!("Row {i:02}"))).padding(6.0).width(Fill))
                    .on_press(RowMsg::Press(i))
                    .on_right_click(move |_| RowMsg::Right(i))
                    .on_drop(move |_| RowMsg::Drop(i))
                    .id(format!("r{i}"))
                    .into()
            })
            .collect();
        scroll(aizome_kit::widgets::layout::column(rows).width(Fill)).id("scroller").into()
    }
}

#[test]
fn right_clicks_and_drops_on_a_scroll_bar_strip_reach_the_row_under_it() {
    let mut h = Harness::new(MenuRows::default());
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let r = h.find_id(w, "r1").unwrap();
    let on_bar = Point::new(s.x1 - 4.0, r.center().y);

    // A right click on the bar's strip is the row's (its menu)...
    h.press(w, on_bar, PointerButton::Right, 1);
    h.release(w, on_bar, PointerButton::Right);
    assert_eq!(h.program().right, vec![1], "right click under the bar");
    // ...and so is a drop.
    assert!(h.drop(w, on_bar, vec!["file:///tmp/dropped.txt".into()], None), "drop under the bar refused");
    assert_eq!(h.program().dropped, vec![1], "drop under the bar");

    // A left press there is still the bar's: it scrolls, and presses no row.
    let before = h.find_id(w, "r1").unwrap().y0;
    h.click(w, Point::new(s.x1 - 4.0, s.y1 - 20.0));
    assert!(h.program().pressed.is_empty(), "the bar's click pressed a row: {:?}", h.program().pressed);
    assert!(h.find_id(w, "r1").unwrap().y0 < before - 100.0, "the bar's click did not scroll");
}
