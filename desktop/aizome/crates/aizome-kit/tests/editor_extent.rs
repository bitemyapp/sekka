//! Horizontal scrolling and the bottom of a wrapped document.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Cursor, Key, Modifiers, NamedKey, PointerButton};
use aizome_kit::testing::Harness;
use aizome_kit::theme::{Appearance, SizeChoice};
use aizome_kit::widgets::scrollbar::LINGER;
use aizome_kit::{EditorAction, EditorContent, LineStyle, Span};
use std::sync::Arc;

struct Editor {
    content: EditorContent,
    wrap: bool,
    line_height: f64,
}

impl Program for Editor {
    type Msg = EditorAction;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.EditorExtent", "Editor", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<EditorAction>) {
        cx.open_window(WindowSpec::new("Editor").size(480.0, 260.0));
    }
    fn update(&mut self, msg: EditorAction, _: &mut Cx<EditorAction>) {
        self.content.perform(msg);
    }
    fn view(&self, _: WindowKey) -> Element<EditorAction> {
        // Like Fusen, show inline code in a monospace face within proportional text.
        text_editor(&self.content)
            .wrap(self.wrap)
            .line_height(self.line_height)
            .mono(false)
            .highlighter(
                Arc::new(|_, text| {
                    if text.starts_with('`') {
                        vec![LineStyle { range: 0..text.len(), span: Span::new("").mono() }]
                    } else {
                        Vec::new()
                    }
                }),
                1,
            )
            .on_action(|a| a)
            .id("editor")
            .into()
    }
}

fn editor(text: &str, wrap: bool) -> (Harness<Editor>, WindowKey, Rect) {
    let mut h = Harness::new(Editor { content: EditorContent::new(text), wrap, line_height: 1.6 });
    let w = h.window();
    h.focus_window(w, true);
    let rect = h.find_id(w, "editor").unwrap();
    (h, w, rect)
}

#[test]
fn cancelling_preedit_removes_horizontal_overflow() {
    let (mut h, w, e) = editor("abc", false);
    let start = e.origin() + Vec2::new(12.0, 18.0);
    h.click(w, start);
    h.ime(w, None, &"こんにちは".repeat(20));
    h.move_to(w, Point::new(e.x1 - 30.0, e.y1 - 4.0));
    assert_eq!(h.platform.cursors.values().copied().last(), Some(Cursor::Default));
    h.ime(w, None, "");
    h.scroll(w, e.center(), Vec2::new(500.0, 0.0));
    h.click(w, start);
    assert_eq!(h.program().content.cursor_position(), (0, 0));
}

#[test]
fn horizontal_scroll_reaches_trailing_spaces_before_the_caret_visits_them() {
    let (mut h, w, e) = editor(&format!("abc{}", " ".repeat(220)), false);
    h.scroll(w, e.center(), Vec2::new(1200.0, 0.0));
    h.click(w, e.origin() + Vec2::new(12.0, 18.0));
    assert!(h.program().content.selection().head > 40);
}

#[test]
fn jumping_to_the_bottom_reaches_the_styled_final_row_on_first_click() {
    let text = format!("{}`{}`", "intro\n".repeat(30), "iii ".repeat(600));
    let (mut h, w, e) = editor(&text, true);
    let bottom = Point::new(e.x1 - 4.0, e.y1 - 4.0);
    let row = e.origin() + Vec2::new(36.0, 20.0);
    h.click(w, bottom);
    h.click(w, row);
    let first = h.program().content.selection().head;
    // Once the styled line is visible, a second jump must land on the same row.
    h.click(w, bottom);
    h.click(w, row);
    assert_eq!(first, h.program().content.selection().head);
    assert!(first > text.len() - 100);
}

#[test]
fn typing_keeps_the_widest_line_in_range_until_it_is_deleted() {
    let row = format!("{}\n", "x".repeat(110));
    let text = format!("{}\n{}", "x".repeat(600), row.repeat(60));
    let (mut h, w, e) = editor(&text, false);
    h.scroll(w, e.center(), Vec2::new(2000.0, 0.0));
    h.scroll(w, e.center(), Vec2::new(0.0, 300.0));
    h.click(w, e.center());
    let (line, col) = h.program().content.cursor_position();
    assert!(line > 0);
    assert_eq!(col, 110);
    h.key(w, Key::Character("x".into()), Modifiers::NONE);
    // The caret was at the left edge. It should still be there after typing.
    h.click(w, Point::new(e.x0 + 24.0, e.center().y));
    assert!(h.program().content.cursor_position().1 >= col - 2);

    // Once the long line goes away the shorter lines set the range.
    h.send(EditorAction::Replace { range: 0..600, text: "short".into() });
    h.scroll(w, e.center(), Vec2::new(2000.0, 0.0));
    h.click(w, e.center());
    assert!(h.program().content.cursor_position().1 < 100);
}

#[test]
fn typing_beside_a_very_long_line_keeps_it_in_range() {
    // The rope keeps the end of the first line and the start of the next
    // ones together: typing there must not lose the first one's width.
    let row = format!("{}\n", "x".repeat(110));
    let text = format!("{}\n{}", "x".repeat(5000), row.repeat(60));
    let (mut h, w, e) = editor(&text, false);
    h.scroll(w, e.center(), Vec2::new(2000.0, 0.0));
    h.scroll(w, e.center(), Vec2::new(0.0, 60.0));
    let y = e.y0 + 40.0;
    h.click(w, Point::new(e.center().x, y));
    let (line, col) = h.program().content.cursor_position();
    assert!((1..8).contains(&line), "line {line} isn't beside the long one");
    assert_eq!(col, 110);
    h.key(w, Key::Character("x".into()), Modifiers::NONE);
    // The caret was at the left edge. It should still be there after typing.
    h.click(w, Point::new(e.x0 + 24.0, y));
    assert!(h.program().content.cursor_position().1 >= col - 2, "the view was pulled left");
}

#[test]
fn offscreen_wrapped_line_reflows_on_size_and_line_height_changes() {
    let text = format!("{}{}", "short\n".repeat(40), "word ".repeat(1100));
    let large = Appearance { size: SizeChoice::Large, ..Appearance::default() };
    for (appearance, line_height) in [(large, 1.6), (Appearance::default(), 2.5)] {
        let mut fresh =
            Harness::with(Editor { content: EditorContent::new(&text), wrap: true, line_height }, appearance, false);
        let (mut changed, _, e) = editor(&text, true);
        changed.program_mut().line_height = line_height;
        changed.set_appearance(appearance);
        changed.send(EditorAction::Select(Default::default()));
        // A midpoint jump should land at the same row as a fresh layout.
        let jump = |h: &mut Harness<Editor>| {
            let w = h.window();
            h.click(w, Point::new(e.x1 - 4.0, e.center().y));
            h.click(w, e.origin() + Vec2::new(32.0, 20.0));
            h.program().content.selection().head
        };
        assert_eq!(jump(&mut changed), jump(&mut fresh));
    }
}

#[test]
fn home_restores_the_whole_first_row_of_a_wrapped_paragraph() {
    let (mut h, w, e) = editor(&"A long wrapped paragraph. ".repeat(100), true);
    // Compare the text away from the blinking caret and the overlay scrollbar.
    let body = Rect::new(e.x0 + 32.0, e.y0, e.x1 - 16.0, e.y1);
    let snapshot = |h: &mut Harness<Editor>| h.render_rect(w, body, 1.0).to_rgba8().unwrap();
    h.click(w, e.origin() + Vec2::new(12.0, 18.0));
    let fresh = snapshot(&mut h);
    h.named(w, NamedKey::ArrowRight, Modifiers::NONE);
    h.scroll(w, e.center(), Vec2::new(0.0, 310.0));
    assert!(snapshot(&mut h) != fresh);
    h.named(w, NamedKey::Home, Modifiers::NONE);
    assert_eq!(h.program().content.selection().head, 0);
    assert!(snapshot(&mut h) == fresh, "Home left the top row partially scrolled");
}

#[test]
fn clicking_without_moving_keeps_the_editor_scrollbar_wide() {
    let (mut h, w, e) = editor(&"line\n".repeat(100), true);
    let strip = Rect::new(e.x1 - 12.0, e.y1 - 40.0, e.x1, e.y1);
    let track = |h: &mut Harness<Editor>| h.render_rect(w, strip, 1.0).to_rgba8().unwrap();
    let idle = track(&mut h);
    let pos = Point::new(e.x1 - 13.0, e.y0 + 30.0);
    h.move_to(w, pos);
    let wide = track(&mut h);
    assert!(wide != idle);
    h.press(w, pos, PointerButton::Left, 1);
    assert!(track(&mut h) == wide);
    h.release(w, pos, PointerButton::Left);
    h.advance(LINGER);
    assert!(track(&mut h) == wide);
}

#[test]
fn selecting_just_inside_the_scrollbar_hover_strip_clears_the_track() {
    for cancel in [false, true] {
        let (mut h, w, e) = editor(&"line\n".repeat(100), true);
        // Sample the track below the selection, away from the caret.
        let strip = Rect::new(e.x1 - 12.0, e.y1 - 40.0, e.x1, e.y1);
        let track = |h: &mut Harness<Editor>| h.render_rect(w, strip, 1.0).to_rgba8().unwrap();
        let idle = track(&mut h);
        let start = Point::new(e.x1 - 13.0, e.y0 + 30.0);
        h.move_to(w, start);
        assert!(track(&mut h) != idle, "the hover strip should widen the bar");
        h.press(w, start, PointerButton::Left, 1);
        h.move_to(w, e.center());
        assert!(!h.program().content.selection().is_empty());
        if cancel {
            h.leave(w);
        } else {
            h.release(w, e.center(), PointerButton::Left);
        }
        h.advance(LINGER);
        assert!(track(&mut h) == idle, "selection left the track visible (cancel={cancel})");
    }
}

#[test]
fn cancelling_a_selection_frees_the_scrollbar() {
    let (mut h, w, e) = editor(&"line\n".repeat(100), true);
    h.press(w, e.origin() + Vec2::new(20.0, 18.0), PointerButton::Left, 1);
    h.move_to(w, e.center());
    let selection = h.program().content.selection();
    assert!(!selection.is_empty());
    h.leave(w);
    let bar = Point::new(e.x1 - 4.0, e.y1 - 4.0);
    h.enter(w, bar);
    h.click(w, bar);
    assert_eq!(h.program().content.selection(), selection);
    h.click(w, e.origin() + Vec2::new(32.0, 20.0));
    assert!(h.program().content.cursor_position().0 > 90);
}

#[test]
fn page_down_reveals_then_hides_the_scrollbar() {
    let (mut h, w, e) = editor(&"line\n".repeat(100), true);
    h.click(w, e.origin() + Vec2::new(20.0, 18.0));
    for _ in 0..2 {
        h.key(w, Key::Named(NamedKey::PageDown), Modifiers::NONE);
    }
    let strip = Rect::new(e.x1 - 12.0, e.y0, e.x1, e.y1);
    let bar = h.render_rect(w, strip, 1.0).to_rgba8().unwrap();
    h.advance(LINGER);
    assert!(bar != h.render_rect(w, strip, 1.0).to_rgba8().unwrap());
}
