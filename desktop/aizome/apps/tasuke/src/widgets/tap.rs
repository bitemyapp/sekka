//! Something pressable made of other elements: a step that opens, a
//! suggestion, a choice with its explanation. Hover shades it, Tab reaches
//! it, Return and Space press it, which the kit's `mouse_area` doesn't do.

use std::sync::Arc;

use aizome_kit::Element;
use aizome_kit::draw;
use aizome_kit::element::MsgFn;
use aizome_kit::hash::PaintHasher;
use aizome_kit::layout::{Constraints, Point, Rect, Size};
use aizome_kit::sidestep_ui::PointerButton;
use aizome_kit::widget::{
    Event, EventCx, FocusRing, Focusable, LayoutCx, PaintCx, SemanticAction, SemanticRole, Semantics, Status, Widget,
};

pub struct Tap<Msg> {
    content: Element<Msg>,
    on_press: MsgFn,
    bleed: f64,
    chosen: bool,
    label: Option<Arc<str>>,
}

/// `content`, sending `msg` when it's pressed.
pub fn tap<Msg: Clone + Send + 'static>(content: impl Into<Element<Msg>>, msg: Msg) -> Tap<Msg> {
    Tap { content: content.into(), on_press: MsgFn::new(msg), bleed: 0.0, chosen: false, label: None }
}

impl<Msg> Tap<Msg> {
    /// Shade this much past its sides, so a line whose words are lined up
    /// with the text around it still has room about them.
    pub fn bleed(mut self, points: f64) -> Self {
        self.bleed = points;
        self
    }

    /// It's the one chosen: shaded without the pointer.
    pub fn chosen(mut self, on: bool) -> Self {
        self.chosen = on;
        self
    }

    /// What assistive technology calls it.
    pub fn named(mut self, label: impl Into<Arc<str>>) -> Self {
        self.label = Some(label.into());
        self
    }
}

impl<Msg> From<Tap<Msg>> for Element<Msg> {
    fn from(t: Tap<Msg>) -> Element<Msg> {
        Element::new(
            TapWidget { on_press: t.on_press, bleed: t.bleed, chosen: t.chosen, label: t.label },
            vec![t.content],
        )
    }
}

struct TapWidget {
    on_press: MsgFn,
    bleed: f64,
    chosen: bool,
    label: Option<Arc<str>>,
}

impl TapWidget {
    fn face(&self, size: Size) -> Rect {
        Rect::new(-self.bleed, 0.0, size.width + self.bleed, size.height)
    }
}

impl Widget for TapWidget {
    fn name(&self) -> &'static str {
        "tap"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let s = cx.layout_child(0, bc);
        cx.place_child(0, Point::ZERO);
        bc.constrain(s)
    }

    fn paint(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        let r = self.face(cx.size());
        if cx.is_pressed() {
            cx.canvas.fill_rect(r, t.sunk());
        } else if self.chosen {
            cx.canvas.fill_rect(r, t.selection().with_alpha(0.28));
        } else if cx.is_hovered() {
            cx.canvas.fill_rect(r, t.selection().with_alpha(0.16));
        }
    }

    fn paint_over(&self, cx: &mut PaintCx) {
        if cx.focus_visible() {
            let c = cx.theme().focus();
            draw::border(cx.canvas, self.face(cx.size()), c, 2.0);
        }
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.add(&self.chosen).f64(self.bleed);
    }

    fn overflow(&self) -> f64 {
        self.bleed
    }

    fn hit(&self) -> bool {
        true
    }

    fn focusable(&self) -> Focusable {
        Focusable::Tab
    }

    fn focus_ring(&self) -> FocusRing {
        FocusRing::Never
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        match event {
            Event::PointerDown { button: PointerButton::Left, .. } => {
                cx.invalidate();
                Status::Handled
            }
            Event::PointerUp { pos, button: PointerButton::Left, .. } => {
                cx.invalidate();
                if cx.bounds().contains(*pos) {
                    cx.emit(&self.on_press);
                }
                Status::Handled
            }
            _ => Status::Ignored,
        }
    }

    fn activate(&mut self, cx: &mut EventCx) -> bool {
        cx.emit(&self.on_press);
        true
    }

    fn semantics(&self) -> Option<Semantics> {
        Some(Semantics {
            role: SemanticRole::Button,
            label: self.label.as_deref().map(str::to_owned),
            selected: self.chosen.then_some(true),
            actions: vec![SemanticAction::Click, SemanticAction::Focus],
            ..Default::default()
        })
    }
}
