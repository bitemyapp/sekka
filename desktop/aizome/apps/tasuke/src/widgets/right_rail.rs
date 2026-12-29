//! Persistent adaptive right-rail layout: keeps child `0` (the conversation /
//! page stack) at a fixed tree position so `follow_scroll` and composer cursor
//! state survive toggling the rail open and closed.
//!
//! Above [`DOCK_THRESHOLD`] points the rail docks in-flow on the right with a
//! draggable divider; below it the rail floats as a right-edge overlay drawer
//! with a click-away scrim so the composer bar is never crushed.

use aizome_kit::element::{Element, MsgFn, MsgMap};
use aizome_kit::hash::PaintHasher;
use aizome_kit::layout::{Constraints, Point, Rect, Size};
use aizome_kit::sidestep_ui::{Cursor, PointerButton};
use aizome_kit::widget::{Event, EventCx, LayoutCx, PaintCx, SemanticRole, Semantics, Status, Widget};

use crate::git::{MAX_RAIL_WIDTH, MIN_RAIL_WIDTH};

/// Minimum available width (center + rail) required to dock in-flow.
/// With a 284pt left sidebar, 860pt corresponds to a ~1144pt window.
pub const DOCK_THRESHOLD: f64 = 860.0;

/// Minimum center width preserved when docking the rail.
const MIN_CENTER_WIDTH: f64 = 420.0;

/// Pointer grab radius (points) on each side of the 1pt divider.
const GRAB: f64 = 4.0;

pub fn right_rail<Msg>(
    center: Element<Msg>,
    rail: Option<Element<Msg>>,
    width: f64,
    on_resize: impl Fn(f64) -> Msg + 'static,
    on_dismiss: Msg,
) -> Element<Msg>
where
    Msg: Clone + Send + 'static,
{
    let has_rail = rail.is_some();
    let mut children = Vec::with_capacity(if has_rail { 2 } else { 1 });
    children.push(center);
    if let Some(r) = rail {
        children.push(r);
    }
    let widget = RightRailWidget {
        has_rail,
        width,
        on_resize: MsgMap::new(on_resize),
        on_dismiss: MsgFn::new(on_dismiss),
        docked: false,
        rail_w: 0.0,
        divider_x: 0.0,
        total_w: 0.0,
    };
    Element::new(widget, children)
}

#[derive(Default)]
struct RailDragState {
    dragging: Option<f64>,
    near: bool,
}

struct RightRailWidget {
    has_rail: bool,
    width: f64,
    on_resize: MsgMap<f64>,
    on_dismiss: MsgFn,
    docked: bool,
    rail_w: f64,
    divider_x: f64,
    total_w: f64,
}

impl RightRailWidget {
    fn near_divider(&self, pos: Point) -> bool {
        self.has_rail && self.docked && (pos.x - (self.divider_x + 0.5)).abs() <= GRAB
    }

    fn divider_rect(&self, height: f64) -> Rect {
        Rect::new(self.divider_x, 0.0, self.divider_x + 1.0, height)
    }
}

impl Widget for RightRailWidget {
    fn name(&self) -> &'static str {
        "right-rail"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = Size::new(
            if bc.max.width.is_finite() { bc.max.width } else { 900.0 },
            if bc.max.height.is_finite() { bc.max.height } else { 600.0 },
        );
        self.total_w = size.width;
        if !self.has_rail || cx.child_count() < 2 {
            self.docked = false;
            self.rail_w = 0.0;
            self.divider_x = size.width;
            cx.layout_child(0, Constraints::tight(size));
            cx.place_child(0, Point::ZERO);
            return size;
        }
        if size.width >= DOCK_THRESHOLD {
            self.docked = true;
            let max_rail = MAX_RAIL_WIDTH.min((size.width - MIN_CENTER_WIDTH - 1.0).max(MIN_RAIL_WIDTH));
            let rail_w = self.width.clamp(MIN_RAIL_WIDTH, max_rail).round();
            let center_w = (size.width - rail_w - 1.0).max(0.0);
            self.rail_w = rail_w;
            self.divider_x = center_w;
            cx.layout_child(0, Constraints::tight(Size::new(center_w, size.height)));
            cx.place_child(0, Point::ZERO);
            cx.layout_child(1, Constraints::tight(Size::new(rail_w, size.height)));
            cx.place_child(1, Point::new(center_w + 1.0, 0.0));
        } else {
            self.docked = false;
            let max_drawer = (size.width - 36.0).max(200.0);
            let rail_w = self.width.clamp(MIN_RAIL_WIDTH.min(max_drawer), max_drawer).round();
            let drawer_x = (size.width - rail_w).max(0.0);
            self.rail_w = rail_w;
            self.divider_x = drawer_x;
            // Keep center at full width so composer and reading column never crush.
            cx.layout_child(0, Constraints::tight(size));
            cx.place_child(0, Point::ZERO);
            cx.layout_child(1, Constraints::tight(Size::new(rail_w, size.height)));
            cx.place_child(1, Point::new(drawer_x, 0.0));
        }
        size
    }

    fn paint(&self, cx: &mut PaintCx) {
        if !self.has_rail || !self.docked {
            return;
        }
        let t = cx.theme();
        let size = cx.size();
        cx.canvas.fill_rect(
            Rect::new(self.divider_x + 1.0, 0.0, size.width, size.height),
            t.sunk(),
        );
        let active = cx.state::<RailDragState>().is_some_and(|s| s.dragging.is_some() || s.near);
        cx.canvas.fill_rect(self.divider_rect(size.height), if active { t.focus() } else { t.line() });
    }

    fn paint_over(&self, cx: &mut PaintCx) {
        if !self.has_rail || self.docked {
            return;
        }
        let t = cx.theme();
        let size = cx.size();
        let dx = self.divider_x;
        // Scrim only covers the area to the left of the overlay drawer so child 1 stays crisp.
        if dx > 0.0 {
            cx.canvas.fill_rect(Rect::new(0.0, 0.0, dx, size.height), t.slab().with_alpha(0.32));
            if t.shadows() {
                let s = t.metrics.shadow;
                cx.canvas.fill_rect(Rect::new((dx - s).max(0.0), 0.0, dx, size.height), t.slab());
            }
        }
        cx.canvas.fill_rect(Rect::new(dx, 0.0, dx + 1.0, size.height), t.bevel_lo());
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.add(&(self.has_rail, self.docked))
            .f64(self.rail_w)
            .f64(self.divider_x)
            .f64(self.total_w);
    }

    fn hit(&self) -> bool {
        self.has_rail
    }

    fn hit_children(&self, pos: Point) -> bool {
        if !self.has_rail {
            return true;
        }
        if self.docked {
            !self.near_divider(pos)
        } else {
            pos.x >= self.divider_x
        }
    }

    fn hover_paints(&self) -> bool {
        false
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if !self.has_rail {
            return Status::Ignored;
        }
        if !self.docked {
            return match event {
                Event::PointerDown { pos, button: PointerButton::Left, .. } if pos.x < self.divider_x => {
                    cx.emit(&self.on_dismiss);
                    Status::Handled
                }
                Event::PointerDown { pos, .. } | Event::PointerUp { pos, .. } | Event::Scroll { pos, .. }
                    if pos.x < self.divider_x =>
                {
                    Status::Handled
                }
                _ => Status::Ignored,
            };
        }
        match event {
            Event::PointerMove { pos, .. } => {
                if let Some(grab) = cx.state::<RailDragState>().dragging {
                    let div_x = pos.x - grab;
                    let max_rail =
                        MAX_RAIL_WIDTH.min((self.total_w - MIN_CENTER_WIDTH - 1.0).max(MIN_RAIL_WIDTH));
                    let new_w = (self.total_w - div_x - 1.0).clamp(MIN_RAIL_WIDTH, max_rail).round();
                    let map = self.on_resize.clone();
                    cx.emit(&MsgFn::from_fn(move || map.make(new_w)));
                    return Status::Handled;
                }
                let near = self.near_divider(*pos);
                if near != cx.state::<RailDragState>().near {
                    cx.state::<RailDragState>().near = near;
                    cx.invalidate_rect(self.divider_rect(cx.size().height));
                    cx.set_cursor(if near { Cursor::ColResize } else { Cursor::Default });
                }
                Status::Ignored
            }
            Event::PointerDown { pos, button: PointerButton::Left, .. } if self.near_divider(*pos) => {
                let grab = pos.x - self.divider_x;
                cx.state::<RailDragState>().dragging = Some(grab);
                cx.capture_pointer();
                Status::Handled
            }
            Event::PointerUp { .. } if cx.state::<RailDragState>().dragging.is_some() => {
                cx.state::<RailDragState>().dragging = None;
                cx.release_pointer();
                cx.invalidate();
                Status::Handled
            }
            Event::PointerLeave => {
                if std::mem::take(&mut cx.state::<RailDragState>().near) {
                    cx.invalidate_rect(self.divider_rect(cx.size().height));
                    cx.set_cursor(Cursor::Default);
                }
                Status::Ignored
            }
            _ => Status::Ignored,
        }
    }

    fn semantics(&self) -> Option<Semantics> {
        if self.has_rail && self.docked {
            Some(Semantics { role: SemanticRole::Splitter, range: Some((0.0, 1.0, self.rail_w)), ..Default::default() })
        } else {
            None
        }
    }
}
