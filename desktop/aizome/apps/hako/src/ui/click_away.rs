//! A click that dismisses something and still does its work, for the parts
//! of the window where nothing is dragged (the sidebar, the search field).

use aizome_kit::element::{Element, MsgFn};
use aizome_kit::sidestep_ui::{Cursor, PointerButton};
use aizome_kit::widget::{Event, EventCx, LayoutCx, Status, Widget};
use aizome_kit::{Constraints, Point, Size};

/// `child`, sending `msg` (while there is one) when the left button is
/// pressed on it. The press still reaches `child`, as a click once the
/// button is released.
///
/// An ancestor never hears of a press its child takes, so this lays a
/// cover over `child` that takes only drags: the kit hands what's under it
/// the click that no drag came of. A drag that starts under the cover does
/// nothing, and the other buttons go straight through. The pointer over the
/// cover is `cursor`, as the cover hides what `child` would show.
pub fn click_away<Msg: Clone + Send + 'static>(
    child: Element<Msg>,
    msg: Option<Msg>,
    cursor: Option<Cursor>,
) -> Element<Msg> {
    let mut children = vec![child];
    if let Some(msg) = msg {
        children.push(Element::new(Cover { msg, cursor }, Vec::new()));
    }
    Element::new(ClickAway, children)
}

struct ClickAway;

impl Widget for ClickAway {
    fn name(&self) -> &'static str {
        "hako-click-away"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = bc.constrain(cx.layout_child(0, bc));
        cx.place_child(0, Point::ZERO);
        if cx.child_count() > 1 {
            cx.layout_child(1, Constraints::tight(size));
            cx.place_child(1, Point::ZERO);
        }
        size
    }
}

struct Cover<Msg> {
    msg: Msg,
    cursor: Option<Cursor>,
}

impl<Msg: Clone + Send + 'static> Widget for Cover<Msg> {
    fn name(&self) -> &'static str {
        "hako-cover"
    }

    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.min
    }

    fn hit(&self) -> bool {
        true
    }

    fn drags_only(&self) -> bool {
        true
    }

    fn hover_paints(&self) -> bool {
        false
    }

    fn cursor(&self) -> Option<Cursor> {
        self.cursor
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        match event {
            Event::PointerDown { button: PointerButton::Left, .. } => Status::Handled,
            // Not taken, so that what's under gets the click; sent only now,
            // so that the cover is still here to be asked.
            Event::PointerUp { button: PointerButton::Left, .. } => {
                cx.emit(&MsgFn::new(self.msg.clone()));
                Status::Ignored
            }
            _ => Status::Ignored,
        }
    }
}
