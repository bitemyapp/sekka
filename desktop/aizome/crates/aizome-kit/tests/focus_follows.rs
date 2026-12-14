//! Focusing a field by name in the update that changes the page: the
//! field the new page has under that name gets the words typed next, not
//! the one that went away with the old page.

use aizome_kit::column;
use aizome_kit::prelude::*;
use aizome_kit::testing::Harness;

#[derive(Default)]
struct Pages {
    second: bool,
    draft: String,
}

#[derive(Clone, Debug)]
enum Msg {
    Edit(String),
    /// The other page, its field focused.
    Turn,
    /// The other page, with nothing asked for.
    TurnOnly,
}

impl Program for Pages {
    type Msg = Msg;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.Pages", "Pages", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("Pages").size(320.0, 160.0));
        cx.focus("field");
    }
    fn update(&mut self, msg: Msg, cx: &mut Cx<Msg>) {
        match msg {
            Msg::Edit(s) => self.draft = s,
            Msg::Turn => {
                self.second = !self.second;
                cx.focus("field");
            }
            Msg::TurnOnly => self.second = !self.second,
        }
    }
    fn view(&self, _w: WindowKey) -> Element<Msg> {
        let field: Element<Msg> = Element::from(text_field(&self.draft).on_change(Msg::Edit)).id("field");
        if self.second {
            column![text("Second"), container(field).padding(8.0)].padding(16.0).into()
        } else {
            column![field].padding(16.0).into()
        }
    }
}

#[test]
fn the_focus_goes_to_the_new_pages_field() {
    let mut h = Harness::new(Pages::default());
    let w = h.window();
    h.type_text(w, "a");
    h.send(Msg::Turn);
    assert_eq!(h.focused_name(w).as_deref(), Some("field"));
    h.type_text(w, "b");
    h.send(Msg::Turn);
    h.type_text(w, "c");
    assert_eq!(h.program().draft.len(), 3, "{:?}", h.program().draft);
}

#[test]
fn a_page_that_asks_for_nothing_takes_no_focus() {
    let mut h = Harness::new(Pages::default());
    let w = h.window();
    h.send(Msg::TurnOnly);
    assert_eq!(h.focused_name(w), None);
}
