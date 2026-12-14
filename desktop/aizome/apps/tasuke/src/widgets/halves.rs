//! Two things to choose between, side by side with a line between them, or
//! one above the other where there isn't the width. As tall as the taller:
//! a row with a `divider().vertical()` takes all the height it's offered,
//! which on a page that scrolls is the window's.

use aizome_kit::Element;
use aizome_kit::hash::PaintHasher;
use aizome_kit::layout::{Constraints, Point, Rect, Size};
use aizome_kit::widget::{LayoutCx, PaintCx, Widget};

/// `one` beside `other`, each at least `narrowest` wide.
pub fn halves<Msg>(one: Element<Msg>, other: Element<Msg>, narrowest: f64) -> Element<Msg> {
    Element::new(Halves { narrowest, line: Rect::ZERO }, vec![one, other])
}

struct Halves {
    narrowest: f64,
    /// Where the line between them went.
    line: Rect,
}

impl Widget for Halves {
    fn name(&self) -> &'static str {
        "halves"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let width = if bc.max.width.is_finite() { bc.max.width } else { 2.0 * self.narrowest + 1.0 };
        let of = |w: f64| Constraints { min: Size::new(w, 0.0), max: Size::new(w, f64::INFINITY) };
        let left = ((width - 1.0) / 2.0).floor();
        let size = if left >= self.narrowest {
            let a = cx.layout_child(0, of(left));
            let b = cx.layout_child(1, of(width - left - 1.0));
            let height = a.height.max(b.height);
            cx.place_child(0, Point::ZERO);
            cx.place_child(1, Point::new(left + 1.0, 0.0));
            self.line = Rect::new(left, 0.0, left + 1.0, height);
            Size::new(width, height)
        } else {
            let a = cx.layout_child(0, of(width));
            let b = cx.layout_child(1, of(width));
            cx.place_child(0, Point::ZERO);
            cx.place_child(1, Point::new(0.0, a.height + 1.0));
            self.line = Rect::new(0.0, a.height, width, a.height + 1.0);
            Size::new(width, a.height + 1.0 + b.height)
        };
        bc.constrain(size)
    }

    fn paint(&self, cx: &mut PaintCx) {
        let line = cx.theme().line();
        cx.canvas.fill_rect(self.line, line);
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.f64(self.line.x0).f64(self.line.y0).f64(self.line.x1).f64(self.line.y1);
    }
}
