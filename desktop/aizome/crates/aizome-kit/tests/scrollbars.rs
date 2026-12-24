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
    // Revealing the new caret must keep the clicked row in view.
    h.click(w, Point::new(e.x0 + 90.0, e.y0 + 20.0));
    assert!(h.program().content.selection().head.abs_diff(head) < 20, "the editor jumped after the click");
}

#[test]
fn editor_reflow_keeps_the_last_wrapped_row_visible() {
    let mut h = Harness::new(EditorApp::new(&"paragraph ".repeat(200), true));
    let w = h.window();
    let e = h.find_id(w, "editor").unwrap();
    h.click(w, Point::new(e.x1 - 4.0, e.y1 - 4.0));
    // A wider window wraps the same paragraph into many fewer rows.
    // The old offset would put even the last row above the viewport.
    h.resize(w, Size::new(960.0, 260.0));
    h.move_to(w, Point::new(50.0, 50.0));
    h.advance(LINGER + Duration::from_millis(50));
    let pixels = snap(&mut h, w, Rect::new(0.0, 0.0, 940.0, 120.0));
    let rgba = pixels.as_chunks::<4>().0;
    assert!(rgba.iter().any(|p| p != &rgba[0]), "the editor is blank after reflow");
}

#[test]
fn text_editor_two_line_wrapped_final_paragraph_reaches_bottom() {
    let text = format!("Title\n{}", "wrapped final paragraph body ".repeat(260));
    let mut h = Harness::new(EditorApp::new(&text, true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();

    // Clicking the very bottom of the scrollbar must reach the end of the
    // wrapped second line, not stop at line 1 offset 0.
    h.click(w, Point::new(e.x1 - 4.0, e.y1 - 4.0));
    h.click(w, Point::new(e.x0 + 60.0, e.y0 + 20.0));
    let head = h.program().content.selection().head;
    assert!(head > 2_500, "expected scrollbar to reach bottom of wrapped final paragraph, got char {head}");
}

#[test]
fn text_editor_shift_wheel_does_not_scroll_short_unwrapped_doc_offscreen() {
    let mut h = Harness::new(EditorApp::new("abc", false));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();
    let bottom_strip = Rect::new(e.x0, e.y1 - 12.0, e.x1, e.y1);
    let before = snap(&mut h, w, bottom_strip);

    // Repeated horizontal wheel / Shift+wheel right must stay at offset 0 and
    // never manufacture a horizontal scrollbar for short content.
    h.key_down(w, aizome_kit::sidestep_ui::Key::Unidentified, aizome_kit::sidestep_ui::Modifiers::SHIFT);
    for _ in 0..8 {
        h.scroll(w, e.center(), Vec2::new(0.0, 120.0));
    }
    h.key_up(w, aizome_kit::sidestep_ui::Key::Unidentified, aizome_kit::sidestep_ui::Modifiers::NONE);
    h.scroll(w, e.center(), Vec2::new(240.0, 0.0));
    assert_eq!(diff_pixels(&mut h, w, &before, bottom_strip), 0, "short unwrapped doc manufactured horizontal bar");

    // Clicking the start of the text still hits the beginning of "abc" (not scrolled offscreen).
    h.click(w, Point::new(e.x0 + 12.0, e.y0 + 18.0));
    assert_eq!(h.program().content.cursor_position(), (0, 0));
}

#[test]
fn text_editor_ime_preedit_overflow_drags_with_composed_height() {
    let mut h = Harness::new(EditorApp::new("", true));
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "editor").unwrap();
    h.click(w, Point::new(e.x0 + 20.0, e.y0 + 18.0));

    // Active IME composition makes the single line wrap beyond the viewport.
    let preedit = "composed text ".repeat(220);
    h.ime(w, None, &preedit);
    let body_strip = Rect::new(e.x0 + 8.0, e.y0 + 8.0, e.x1 - 16.0, e.y0 + 80.0);
    let at_top = snap(&mut h, w, body_strip);

    // Dragging the scrollbar down must scroll the composed paragraph rather
    // than re-measuring with an empty preedit and clamping back to zero.
    h.drag(w, Point::new(e.x1 - 4.0, e.y0 + 10.0), Point::new(e.x1 - 4.0, e.y1 - 10.0), 6);
    assert!(
        diff_pixels(&mut h, w, &at_top, body_strip) > 0,
        "dragging scrollbar during IME preedit clamped back to top"
    );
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
fn text_editor_100k_line_drag_only_highlights_a_few_viewports() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let text: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
    let hits = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(EditorEdgeApp {
        doc: EditorContent::new(&text),
        wrap: true,
        highlight_count: hits.clone(),
        count_line: None,
    });
    let w = h.window();
    h.focus_window(w, true);
    let e = h.find_id(w, "edge-ed").unwrap();

    hits.store(0, Ordering::Relaxed);
    h.drag(w, Point::new(e.x1 - 4.0, e.y0 + 8.0), Point::new(e.x1 - 4.0, e.y1 - 12.0), 10);
    // Allow several layouts of the 180pt viewport per step, regardless of
    // machine load. A scan of the lines crossed would cost tens of thousands.
    let calls = hits.load(Ordering::Relaxed);
    assert!((1..1_000).contains(&calls), "drag highlighted {calls} lines");
    h.click(w, Point::new(e.x0 + 60.0, e.y0 + 20.0));
    let (line, _) = h.program().doc.cursor_position();
    assert!(line > 80_000, "expected scrollbar drag near bottom of 100k doc, landed on line {line}");
}

#[test]
fn unwrapped_scrollbar_jump_highlights_the_top_line_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 101 line breaks put the middle of the track halfway through line 50.
    // Unwrapped scrolling only needs the line number to place it at the top.
    let hits = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(EditorEdgeApp {
        doc: EditorContent::new(&"line\n".repeat(101)),
        wrap: false,
        highlight_count: hits.clone(),
        count_line: Some(50),
    });
    let w = h.window();
    let e = h.find_id(w, "edge-ed").unwrap();
    hits.store(0, Ordering::Relaxed);
    h.click(w, Point::new(e.x1 - 4.0, e.center().y));
    assert_eq!(hits.load(Ordering::Relaxed), 1);
}

// 2. ScrollWidget: full-width children must not steal scrollbar clicks, hover clears on leave,
//    vertical-only scroll views don't paint horizontal bars, and linger resets properly.

#[test]
fn both_scrollbars_take_drags_over_a_draggable_child() {
    struct Canvas;
    impl Program for Canvas {
        type Msg = ();
        fn info(&self) -> AppInfo {
            AppInfo::new("org.aizome.Canvas", "Canvas", "Test")
        }
        fn launched(&mut self, cx: &mut Cx<()>) {
            cx.open_window(WindowSpec::new("Canvas").size(400.0, 300.0));
        }
        fn update(&mut self, _: (), _: &mut Cx<()>) {
            panic!("a scrollbar drag reached the canvas");
        }
        fn view(&self, _: WindowKey) -> Element<()> {
            let child = mouse_area(space(0.0)).on_drag(|_| ()).width(2000.0).height(2000.0).id("canvas");
            scroll(child).both().into()
        }
    }
    let mut h = Harness::new(Canvas);
    let w = h.window();
    let before = h.find_id(w, "canvas").unwrap();
    h.drag(w, Point::new(20.0, 297.0), Point::new(220.0, 297.0), 6);
    let mid = h.find_id(w, "canvas").unwrap();
    assert!(mid.x0 < before.x0 && mid.y0 == before.y0);
    h.drag(w, Point::new(397.0, 20.0), Point::new(397.0, 180.0), 6);
    let after = h.find_id(w, "canvas").unwrap();
    assert!(after.y0 < mid.y0 && after.x0 == mid.x0);
}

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
fn a_column_resize_released_back_in_the_header_rechecks_the_cursor() {
    // At 5 points the minimum width stops the divider following the
    // pointer. At 230 points the divider ends up under the pointer again.
    for (x, expected) in [(5.0, Cursor::Default), (230.0, Cursor::ColResize)] {
        let mut h = Harness::new(TableApp { selected: Vec::new(), sorted: None });
        let w = h.window();
        let t = h.find_id(w, "table").unwrap();
        let grip = Point::new(t.x0 + 200.0, t.y0 + 10.0);
        h.press(w, grip, PointerButton::Left, 1);
        h.move_to(w, Point::new(t.x0 - 10.0, grip.y));
        let to = Point::new(t.x0 + x, grip.y);
        h.move_to(w, to);
        assert_eq!(cursor(&h), Some(Cursor::ColResize));
        h.release(w, to, PointerButton::Left);
        assert_eq!(cursor(&h), Some(expected));
    }
}

#[test]
fn a_cancelled_column_resize_does_not_disable_the_scrollbar() {
    let mut h = Harness::new(TableApp { selected: Vec::new(), sorted: None });
    let w = h.window();
    let t = h.find_id(w, "table").unwrap();
    let grip = Point::new(t.x0 + 200.0, t.y0 + 10.0);
    h.press(w, grip, PointerButton::Left, 1);
    assert_eq!(cursor(&h), Some(Cursor::ColResize));
    h.leave(w);
    let bar = Point::new(t.x1 - 4.0, t.y1 - 30.0);
    h.enter(w, bar);
    h.click(w, bar);
    assert!(h.program().selected.is_empty());
    assert!(!h.texts(w).iter().any(|s| s == "item-000"));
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
        let right = container(text_field("Right pane").id("right")).width(Fill).height(Fill);
        split(left, right).first_size(200.0).on_resize(SplitMsg::Resize).into()
    }
}

#[test]
fn leaving_the_divider_restores_the_new_panes_cursor() {
    let mut h = Harness::new(SplitApp { resized: Vec::new() });
    let w = h.window();
    let left = h.find_id(w, "left").unwrap();
    let right = h.find_id(w, "right").unwrap();
    let cursor = |h: &Harness<SplitApp>| h.platform.cursors.values().copied().last();
    h.move_to(w, Point::new(left.x1 + 1.0, left.center().y));
    assert_eq!(cursor(&h), Some(Cursor::ColResize));
    h.move_to(w, right.center());
    assert_eq!(cursor(&h), Some(Cursor::Text));
}

#[test]
fn a_divider_keeps_its_resize_cursor_while_dragging_across_a_pane() {
    let mut h = Harness::new(SplitApp { resized: Vec::new() });
    let w = h.window();
    let left = h.find_id(w, "left").unwrap();
    let divider = Point::new(left.x1 + 1.0, left.center().y);
    let pane = h.find_id(w, "right").unwrap().center();
    h.press(w, divider, PointerButton::Left, 1);
    assert_eq!(cursor(&h), Some(Cursor::ColResize));
    h.move_to(w, pane);
    assert_eq!(cursor(&h), Some(Cursor::ColResize));
    h.release(w, pane, PointerButton::Left);
    assert_eq!(cursor(&h), Some(Cursor::ColResize), "the divider moved with the pointer");
}

#[test]
fn a_cancelled_split_drag_does_not_resize_on_reentry() {
    let mut h = Harness::new(SplitApp { resized: Vec::new() });
    let w = h.window();
    let left = h.find_id(w, "left").unwrap();
    h.press(w, Point::new(left.x1 + 1.0, left.center().y), PointerButton::Left, 1);
    h.leave(w);
    h.enter(w, left.center());
    h.move_to(w, Point::new(left.x1 - 6.0, left.center().y));
    assert!(h.program().resized.is_empty());
    assert_eq!(h.find_id(w, "left").unwrap(), left);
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
fn invalid_ranges_and_tracks_too_short_for_a_thumb_are_inert() {
    let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
    for range in [ScrollRange::new(0.0, 100.0, f64::INFINITY), ScrollRange::new(f64::NAN, 100.0, 500.0)] {
        assert!(!ScrollMetrics::vertical(viewport, range).has(ScrollAxis::Vertical));
    }
    // Only 1.25 points remain between the margins. Both the rounded thumb
    // and its travel need at least one point.
    let range = ScrollRange::new(0.0, 5.25, 40.0);
    let v = ScrollMetrics::vertical(Rect::new(0.0, 0.0, 20.0, 5.25), range);
    let h = ScrollMetrics::horizontal(Rect::new(0.0, 0.0, 5.25, 20.0), range);
    assert!(!v.has(ScrollAxis::Vertical));
    assert!(!h.has(ScrollAxis::Horizontal));
}

#[test]
fn short_tracks_allow_thumb_travel_on_both_axes() {
    let range = ScrollRange::new(0.0, 32.0, 500.0);
    let bars = ScrollMetrics::both(Rect::new(0.0, 0.0, 32.0, 32.0), range, range);
    let (track, thumb) = bars.bar(ScrollAxis::Vertical, true).unwrap();
    assert!(thumb.height() > 0.0 && thumb.height() < track.height());
    let (track, thumb) = bars.bar(ScrollAxis::Horizontal, true).unwrap();
    assert!(thumb.width() > 0.0 && thumb.width() < track.width());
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
fn a_thumb_keeps_its_cursor_as_fields_scroll_under_the_pointer() {
    let mut h = Harness::new(FieldsScroll);
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let field = h.find_id(w, "f2").unwrap().center();
    h.move_to(w, field);
    h.press(w, Point::new(s.x1 - 4.0, s.y0 + 8.0), PointerButton::Left, 1);
    assert_eq!(cursor(&h), Some(Cursor::Default));
    h.move_to(w, field);
    assert_eq!(cursor(&h), Some(Cursor::Default));
    h.release(w, field, PointerButton::Left);
    assert_eq!(cursor(&h), Some(Cursor::Text));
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
    h.press(w, Point::new(e.x1 - 4.0, e.y0 + 8.0), PointerButton::Left, 1);
    h.move_to(w, t.center());
    assert_eq!(cursor(&h), Some(Cursor::Default), "the thumb owns the cursor until release");
    h.release(w, t.center(), PointerButton::Left);
    assert_eq!(cursor(&h), Some(Cursor::Pointer), "the target's cursor once the drag ends over it");
    assert_eq!(h.program().pressed, 0, "the drag's release must not press the target");

    // Back on the editor's text: its own cursor.
    h.move_to(w, e.center());
    assert_eq!(cursor(&h), Some(Cursor::Text));

    // On returning to the editor the thumb still wins over the text cursor.
    let start = Point::new(e.x1 - 4.0, e.y1 - 8.0);
    h.press(w, start, PointerButton::Left, 1);
    h.move_to(w, t.center());
    h.move_to(w, start);
    h.release(w, start, PointerButton::Left);
    assert_eq!(cursor(&h), Some(Cursor::Default));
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

// 6. Drag cancellation on surface leave, sibling cursor restoration,
//    disappearing-bar release ownership, large-range drag precision, and
//    passive unbound standalone scroll bars.

struct DragEdgeApp {
    v: f64,
    content: f64,
    parent_releases: usize,
    button_presses: usize,
    editor: EditorContent,
}

#[derive(Clone, Debug)]
enum DragEdgeMsg {
    V(f64),
    Fit,
    ParentRelease,
    Button,
    Edit(EditorAction),
}

impl Program for DragEdgeApp {
    type Msg = DragEdgeMsg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.DragEdge", "DragEdge", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<DragEdgeMsg>) {
        cx.open_window(WindowSpec::new("DragEdge").size(480.0, 240.0));
    }

    fn update(&mut self, msg: DragEdgeMsg, _cx: &mut Cx<DragEdgeMsg>) {
        match msg {
            DragEdgeMsg::V(v) => self.v = v,
            DragEdgeMsg::Fit => self.content = 100.0,
            DragEdgeMsg::ParentRelease => self.parent_releases += 1,
            DragEdgeMsg::Button => self.button_presses += 1,
            DragEdgeMsg::Edit(a) => {
                self.editor.perform(a);
            }
        }
    }

    fn view(&self, _w: WindowKey) -> Element<DragEdgeMsg> {
        aizome_kit::row![
            mouse_area(
                scrollbar(ScrollAxis::Vertical, ScrollRange::new(self.v, 200.0, self.content))
                    .always_visible(true)
                    .on_scroll(DragEdgeMsg::V)
                    .height(200.0)
                    .id("bar"),
            )
            .on_release(DragEdgeMsg::ParentRelease),
            scrollbar::<DragEdgeMsg>(ScrollAxis::Vertical, ScrollRange::new(0.0, 200.0, 1000.0))
                .always_visible(true)
                .height(200.0)
                .id("unbound"),
            text_editor(&self.editor).on_action(DragEdgeMsg::Edit).width(220.0).height(200.0).id("ed"),
            button("Sibling").on_press(DragEdgeMsg::Button).id("btn"),
        ]
        .spacing(12.0)
        .into()
    }
}

#[test]
fn drag_cancels_on_leave_preserves_sibling_cursor_owns_disappearing_release_and_avoids_large_range_jump() {
    let text: String = (0..80).map(|i| format!("Line {i:03}\n")).collect();
    let mut h = Harness::new(DragEdgeApp {
        v: 5_000.0,
        content: 2_000_200.0,
        parent_releases: 0,
        button_presses: 0,
        editor: EditorContent::new(&text),
    });
    let w = h.window();
    let bar = h.find_id(w, "bar").unwrap();
    let unbound = h.find_id(w, "unbound").unwrap();
    let ed = h.find_id(w, "ed").unwrap();
    let btn = h.find_id(w, "btn").unwrap();

    // Huge range (2,000,000 pt) at offset 5,000: thumb rounds to top, yet
    // pressing the thumb and moving sideways at the same Y must not jump to 0.
    let thumb_at = Point::new(bar.center().x, bar.y0 + 10.0);
    h.press(w, thumb_at, PointerButton::Left, 1);
    h.move_to(w, Point::new(bar.center().x + 4.0, bar.y0 + 10.0));
    assert!((h.program().v - 5_000.0).abs() < 1e-6, "sideways thumb move jumped from 5000 to {}", h.program().v);

    // Ordinary drag crossing onto a sibling widget continues updating offset.
    h.move_to(w, Point::new(btn.center().x, bar.y0 + 80.0));
    assert!(h.program().v > 500_000.0, "drag across widget boundary stopped updating: {}", h.program().v);

    // Surface leave mid-drag (compositor grab) cancels capture so returning
    // and moving unpressed does not keep dragging the thumb.
    let before_leave = h.program().v;
    h.leave(w);
    h.enter(w, Point::new(bar.center().x, bar.y0 + 150.0));
    h.move_to(w, Point::new(bar.center().x, bar.y0 + 160.0));
    assert!(
        (h.program().v - before_leave).abs() < 1e-6,
        "drag stayed stuck after surface leave: {} -> {}",
        before_leave,
        h.program().v
    );

    // Unbound standalone bar without on_scroll is passive to track clicks.
    let unbound_before = snap(&mut h, w, unbound);
    h.click(w, Point::new(unbound.center().x, unbound.y1 - 12.0));
    assert_eq!(diff_pixels(&mut h, w, &unbound_before, unbound), 0, "unbound scrollbar mutated on track click");

    // Releasing an editor's scrollbar drag over a sibling button must not leave
    // Cursor::Text stuck on the sibling button.
    h.press(w, Point::new(ed.x1 - 4.0, ed.y0 + 12.0), PointerButton::Left, 1);
    h.move_to(w, btn.center());
    h.release(w, btn.center(), PointerButton::Left);
    assert_eq!(
        h.platform.cursors.values().copied().last(),
        Some(Cursor::Default),
        "releasing editor scrollbar over sibling button left wrong cursor"
    );

    // Shrinking content to fit mid-drag suppresses further offset updates while
    // still consuming the matching release so parent mouse_area does not fire.
    h.press(w, Point::new(bar.center().x, bar.y0 + 10.0), PointerButton::Left, 1);
    h.send(DragEdgeMsg::Fit);
    let frozen = h.program().v;
    h.move_to(w, Point::new(bar.center().x, bar.y1 - 12.0));
    assert!((h.program().v - frozen).abs() < 1e-6, "vanished bar emitted scroll mid-drag");
    h.release(w, Point::new(bar.center().x, bar.y1 - 12.0), PointerButton::Left);
    assert_eq!(h.program().parent_releases, 0, "disappearing bar leaked release to parent mouse_area");
}

#[derive(Clone, Debug)]
enum EditorEdgeMsg {
    Action(EditorAction),
    SetWrap(bool),
}

struct EditorEdgeApp {
    doc: EditorContent,
    wrap: bool,
    highlight_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    count_line: Option<usize>,
}

impl Program for EditorEdgeApp {
    type Msg = EditorEdgeMsg;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.EditorEdge", "EditorEdge", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<Self::Msg>) {
        cx.open_window(WindowSpec::new("Editor edge").size(300.0, 180.0));
    }
    fn update(&mut self, msg: Self::Msg, _cx: &mut Cx<Self::Msg>) {
        match msg {
            EditorEdgeMsg::Action(a) => {
                self.doc.perform(a);
            }
            EditorEdgeMsg::SetWrap(w) => self.wrap = w,
        }
    }
    fn view(&self, _w: WindowKey) -> Element<Self::Msg> {
        let count_line = self.count_line;
        let hits = self.highlight_count.clone();
        text_editor(&self.doc)
            .wrap(self.wrap)
            .highlighter(
                std::sync::Arc::new(move |line, _text| {
                    if count_line.is_none_or(|i| i == line) {
                        hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    Vec::new()
                }),
                1,
            )
            .on_action(EditorEdgeMsg::Action)
            .width(Length::Fill)
            .height(Length::Fill)
            .id("edge-ed")
            .into()
    }
}

#[test]
fn editor_unwrap_resets_top_offset_skips_eof_highlight_and_keeps_horizontal_scroll() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Wrapped layout on page 1 does not invoke the syntax highlighter on an
    //    off-screen final line, and disabling wrap after dragging deep into a
    //    wrapped paragraph resets top_offset so the line remains visible.
    let mut lines: Vec<String> = vec!["word ".repeat(140)];
    for i in 1..40 {
        lines.push(format!("short {i}"));
    }
    lines.push("tail ".repeat(80));
    let eof_line = lines.len() - 1;
    let hits = Arc::new(AtomicUsize::new(0));
    let mut h = Harness::new(EditorEdgeApp {
        doc: EditorContent::new(&lines.join("\n")),
        wrap: true,
        highlight_count: hits.clone(),
        count_line: Some(eof_line),
    });
    let w = h.window();
    h.focus_window(w, true);
    h.render(w, 1.0);
    assert_eq!(hits.load(Ordering::Relaxed), 0, "off-screen EOF line invoked syntax highlighter");

    // Drag partway into wrapped line 0, then turn off wrapping: pixels must not go blank.
    let ed = h.find_id(w, "edge-ed").unwrap();
    h.scroll(w, ed.center(), Vec2::new(0.0, 220.0));
    h.send(EditorEdgeMsg::SetWrap(false));
    let img = h.render(w, 1.0).to_rgba8().unwrap();
    let bg = &img[0..4];
    let non_bg = img.as_chunks::<4>().0.iter().filter(|p| p.as_slice() != bg).count();
    assert!(non_bg > 50, "disabling wrap left editor blank (non-bg pixels: {non_bg})");

    // 2. In unwrapped mode, scroll right on long line 0, then scroll vertically
    //    through short lines and back to line 0: horizontal position is preserved.
    h.scroll(w, ed.center(), Vec2::new(0.0, -500.0));
    let top_before = h.render(w, 1.0).to_rgba8().unwrap();
    h.scroll(w, ed.center(), Vec2::new(160.0, 0.0));
    let top_scrolled = h.render(w, 1.0).to_rgba8().unwrap();
    assert_ne!(top_before, top_scrolled, "unwrapped horizontal scroll did not move line 0");
    h.scroll(w, ed.center(), Vec2::new(0.0, 320.0));
    h.render(w, 1.0);
    h.scroll(w, ed.center(), Vec2::new(0.0, -320.0));
    let top_back = h.render(w, 1.0).to_rgba8().unwrap();
    assert_eq!(top_scrolled, top_back, "vertical scroll through short lines discarded scroll_x");
}

struct NestedScrollApp;

impl Program for NestedScrollApp {
    type Msg = ();
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.NestedScroll", "NestedScroll", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<()>) {
        cx.open_window(WindowSpec::new("Nested scroll").size(260.0, 180.0));
    }
    fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}
    fn view(&self, _w: WindowKey) -> Element<()> {
        let rows: Vec<Element<()>> = (0..40).map(|i| text(format!("nested row {i:02}")).into()).collect();
        let inner = scroll(column(rows).spacing(4.0).width(Length::Fixed(420.0)))
            .width(Length::Fixed(420.0))
            .height(Length::Fixed(180.0))
            .id("inner-scroll");
        scroll(inner).horizontal().width(Length::Fill).height(Length::Fill).id("outer-scroll").into()
    }
}

#[test]
fn nested_scroll_repairs_parent_overlay_scrollbar_on_vertical_scroll() {
    let mut h = Harness::new(NestedScrollApp);
    let w = h.window();
    let outer = h.find_id(w, "outer-scroll").unwrap();
    // Show outer horizontal scrollbar, paint baseline, then scroll inner vertically.
    h.scroll(w, outer.center(), Vec2::new(40.0, 0.0));
    h.check_frame_exact(w, 2.0);
    h.scroll(w, outer.center(), Vec2::new(0.0, 96.0));
    let frame = h.check_frame_exact(w, 2.0);
    assert!(frame.copied_pixels > 0, "{frame:?}");
    assert_eq!(frame.differing_pixels, 0, "inner vertical scroll copied outer horizontal scrollbar: {frame:?}");
}

#[test]
fn a_cancelled_bar_drag_does_not_click_a_sibling_on_release() {
    let mut h = Harness::new(DragEdgeApp {
        v: 0.0,
        content: 2000.0,
        parent_releases: 0,
        button_presses: 0,
        editor: EditorContent::new(""),
    });
    let w = h.window();
    let bar = h.find_id(w, "bar").unwrap();
    let button = h.find_id(w, "btn").unwrap().center();
    h.press(w, Point::new(bar.center().x, bar.y0 + 10.0), PointerButton::Left, 1);
    h.move_to(w, bar.center());
    h.leave(w);
    h.enter(w, button);
    h.release(w, button, PointerButton::Left);
    assert_eq!(h.program().button_presses, 0);
    h.click(w, button);
    assert_eq!(h.program().button_presses, 1);
}

#[test]
fn releasing_a_second_button_does_not_drop_the_scrollbar_drag() {
    let mut h = Harness::new(DragEdgeApp {
        v: 0.0,
        content: 2000.0,
        parent_releases: 0,
        button_presses: 0,
        editor: EditorContent::new(""),
    });
    let w = h.window();
    let bar = h.find_id(w, "bar").unwrap();
    let button = h.find_id(w, "btn").unwrap().center();
    let start = Point::new(bar.center().x, bar.y0 + 10.0);
    h.press(w, start, PointerButton::Left, 1);
    h.press(w, start, PointerButton::Middle, 1);
    h.release(w, start, PointerButton::Middle);
    h.move_to(w, bar.center());
    assert!(h.program().v > 0.0);
    h.release(w, button, PointerButton::Left);
    assert_eq!(h.program().button_presses, 0);
}

#[test]
fn leaving_over_a_child_clears_the_parent_bar_hover() {
    let mut h = Harness::new(SidebarScroll { pressed: Vec::new(), wide: false });
    let w = h.window();
    let s = h.find_id(w, "scroller").unwrap();
    let strip = Rect::new(s.x1 - 10.0, s.y0, s.x1, s.y1);
    let resting = snap(&mut h, w, strip);
    // Within the hover strip but outside the hit strip, so the child is hot.
    h.move_to(w, Point::new(s.x1 - 13.0, s.y0 + 50.0));
    assert!(diff_pixels(&mut h, w, &resting, strip) > 0);
    h.leave(w);
    h.advance(LINGER + Duration::from_millis(100));
    assert_eq!(diff_pixels(&mut h, w, &resting, strip), 0);
}

struct ScrollingRows;

impl Program for ScrollingRows {
    type Msg = ();
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.ScrollingRows", "Scrolling rows", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<()>) {
        cx.open_window(WindowSpec::new("Scrolling rows").size(260.0, 180.0));
    }
    fn update(&mut self, _msg: (), _cx: &mut Cx<()>) {}
    fn view(&self, _w: WindowKey) -> Element<()> {
        virtual_list(12, 100.0, |i| {
            let row = container(text(format!("Wide row {i}"))).width(520.0).height(100.0);
            scroll(row).horizontal().id(format!("row-{i}"))
        })
        .into()
    }
}

#[test]
fn scrolling_a_row_repairs_the_lists_overlay_bar() {
    let mut h = Harness::new(ScrollingRows);
    let w = h.window();
    let at = h.find_id(w, "row-0").unwrap().center();
    // Show the list's vertical bar, then move the row beneath it sideways.
    h.scroll(w, at, Vec2::new(0.0, 10.0));
    h.check_frame_exact(w, 2.0);
    h.scroll(w, at, Vec2::new(96.0, 0.0));
    let frame = h.check_frame_exact(w, 2.0);
    assert!(frame.copied_pixels > 0, "{frame:?}");
    assert_eq!(frame.differing_pixels, 0, "{frame:?}");
}
