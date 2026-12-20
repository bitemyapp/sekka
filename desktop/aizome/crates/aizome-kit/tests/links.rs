//! Links in rich text: `Span::link` and `RichText::on_link`.

use std::sync::Arc;

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Cursor, Modifiers, PointerButton};
use aizome_kit::testing::Harness;

const ADDRESS: &str = "https://example.com/a/rather/long/address/that/takes/more/than/one/line?of=text&and=more";

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Open(String),
    Around,
    Menu,
}

/// A paragraph with a link, 220pt wide, in an area that takes the presses
/// the link doesn't.
struct Page {
    spans: Vec<Span>,
    heard: Vec<Msg>,
}

impl Program for Page {
    type Msg = Msg;

    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.LinkTest", "LinkTest", "Test")
    }

    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("LinkTest").size(400.0, 300.0));
    }

    fn update(&mut self, msg: Msg, _cx: &mut Cx<Msg>) {
        self.heard.push(msg);
    }

    fn view(&self, _w: WindowKey) -> Element<Msg> {
        let paragraph = rich_text(self.spans.clone()).wrap().on_link(Msg::Open).width(220.0).id("paragraph");
        mouse_area(paragraph).on_press(Msg::Around).on_right_click(|_| Msg::Menu).into()
    }
}

fn page(spans: Vec<Span>) -> (Harness<Page>, WindowKey) {
    let mut h = Harness::new(Page { spans, heard: Vec::new() });
    let w = h.window();
    h.render(w, 1.0);
    (h, w)
}

/// Where links show, line by line, with their targets.
fn links(h: &Harness<Page>, w: WindowKey) -> Vec<(String, Rect)> {
    let mut out = Vec::new();
    for element in h.inspected(w) {
        for part in element["parts"].as_array().into_iter().flatten() {
            let r: Vec<f64> = part["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let name = part["name"].as_str().unwrap().to_owned();
            out.push((name, Rect::from_origin_size((r[0], r[1]), (r[2], r[3]))));
        }
    }
    out
}

fn cursor(h: &Harness<Page>) -> Cursor {
    h.platform.cursors.values().next().copied().unwrap_or(Cursor::Default)
}

#[test]
fn every_line_of_a_wrapped_link_opens_it() {
    let (mut h, w) = page(vec![Span::new("the thing: "), Span::new(ADDRESS).link(ADDRESS), Span::new(" and more")]);
    let lines = links(&h, w);
    assert!(lines.len() >= 3, "the link wraps: {lines:?}");
    for (target, r) in &lines {
        assert_eq!(target, ADDRESS);
        h.move_to(w, r.center());
        assert_eq!(cursor(&h), Cursor::Pointer);
        h.click(w, r.center());
        assert_eq!(std::mem::take(&mut h.program_mut().heard), [Msg::Open(ADDRESS.into())]);
    }
}

#[test]
fn text_and_room_beside_a_link_are_not_the_link() {
    let (mut h, w) = page(vec![Span::new("the thing: "), Span::new(ADDRESS).link(ADDRESS), Span::new(" and more")]);
    let paragraph = h.find_id(w, "paragraph").expect("the paragraph");
    let lines = links(&h, w);
    let before = Point::new(paragraph.x0 + 4.0, lines[0].1.center().y);
    // Past the end of the first line, where the address didn't fit.
    let beside = lines.iter().map(|(_, r)| Point::new(paragraph.x1 - 0.5, r.center().y));
    let beside = beside.zip(&lines).find(|(p, (_, r))| p.x > r.x1 + 2.0).expect("a line shorter than the paragraph").0;
    for p in [before, beside] {
        // From the link, so the cursor has to change back.
        h.move_to(w, lines[0].1.center());
        h.move_to(w, p);
        assert_eq!(cursor(&h), Cursor::Default, "at {p:?}");
        h.click(w, p);
        assert_eq!(std::mem::take(&mut h.program_mut().heard), [Msg::Around], "at {p:?}");
    }
}

#[test]
fn a_click_is_a_press_and_a_release_on_the_same_link() {
    let (one, two) = ("https://one.example", "https://two.example");
    let (mut h, w) = page(vec![Span::new("one").link(one), Span::new(" or "), Span::new("two").link(two)]);
    let at: Vec<Point> = links(&h, w).iter().map(|(_, r)| r.center()).collect();
    assert_eq!(at.len(), 2);
    h.press(w, at[0], PointerButton::Left, 1);
    h.release(w, at[1], PointerButton::Left);
    h.press(w, at[0], PointerButton::Left, 1);
    h.release(w, Point::new(390.0, 290.0), PointerButton::Left);
    assert_eq!(h.program().heard, []);
    h.click(w, at[1]);
    assert_eq!(h.program().heard, [Msg::Open(two.into())]);
}

#[test]
fn a_right_click_on_a_link_goes_to_what_is_around_it() {
    let (mut h, w) = page(vec![Span::new("one").link("https://one.example")]);
    let at = links(&h, w)[0].1.center();
    h.press(w, at, PointerButton::Right, 1);
    h.release(w, at, PointerButton::Right);
    assert_eq!(std::mem::take(&mut h.program_mut().heard), [Msg::Menu]);
    h.click_with(w, at, Modifiers::CONTROL);
    assert!(!h.program().heard.contains(&Msg::Open("https://one.example".into())));
}

#[test]
fn spans_with_one_target_are_one_link() {
    let target: Arc<str> = "https://example.com".into();
    let (mut h, w) =
        page(vec![Span::new("https://").link(target.clone()), Span::new("example.com").link(target).bold()]);
    let lines = links(&h, w);
    let (first, last) = (lines[0].1, lines[lines.len() - 1].1);
    h.press(w, Point::new(first.x0 + 2.0, first.center().y), PointerButton::Left, 1);
    h.release(w, Point::new(last.x1 - 2.0, last.center().y), PointerButton::Left);
    assert_eq!(h.program().heard, [Msg::Open("https://example.com".into())]);
}

#[test]
fn duplicate_target_occurrences_are_distinct_and_hover_damage_is_exact() {
    let url = "https://sekka.computer/";
    let (mut h, w) = page(vec![Span::new("first").link(url), Span::new(" and "), Span::new("second").link(url)]);
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);

    let rects: Vec<Rect> = links(&h, w).into_iter().map(|(_, r)| r).collect();
    assert_eq!(rects.len(), 2);

    // Hovering first link paints highlight with exact damage and sets Pointer cursor.
    h.move_to(w, rects[0].center());
    assert_eq!(cursor(&h), Cursor::Pointer);
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);

    // Pressing first occurrence and releasing on second occurrence with the same URL must cancel.
    h.press(w, rects[0].center(), PointerButton::Left, 1);
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);
    h.move_to(w, rects[1].center());
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);
    h.release(w, rects[1].center(), PointerButton::Left);
    assert_eq!(h.program().heard, []);
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);

    // Leaving the window resets the pointer cursor to Default and clears hover highlight cleanly.
    h.move_to(w, rects[1].center());
    assert_eq!(cursor(&h), Cursor::Pointer);
    h.leave(w);
    assert_eq!(cursor(&h), Cursor::Default);
    assert_eq!(h.check_frame_exact(w, 1.0).differing_pixels, 0);
}
