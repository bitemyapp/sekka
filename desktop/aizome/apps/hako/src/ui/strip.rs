//! The browser's strip of columns, NeXT's way: each folder opened makes
//! a column to the right, and the strip scrolls sideways to keep the
//! newest in sight. Dividers between columns drag to resize them all.

use aizome_kit::element::{Element, MsgFn};
use aizome_kit::hash::PaintHasher;
use aizome_kit::sidestep_ui::{Cursor, PointerButton};
use aizome_kit::widget::{Event, EventCx, LayoutCx, PaintCx, Status, Widget};
use aizome_kit::{
    Constraints, Layoutable, Length, Point, Rect, ScrollBarEvent, ScrollBarState, ScrollBars, ScrollMetrics,
    ScrollRange, Size,
};
use std::rc::Rc;

/// A strip of `columns`, each `width` wide (the last as wide as given by
/// `last_width`). It shows column `reveal.0` whole (with the ones after
/// it) each time `reveal.1` changes.
pub fn strip<Msg: Clone + Send + 'static>(
    columns: Vec<Element<Msg>>,
    width: f64,
    last_width: f64,
    reveal: (usize, u64),
    on_resize: Rc<dyn Fn(f64) -> Msg>,
) -> Element<Msg> {
    let n = columns.len();
    let mut el = Element::new(
        Strip {
            width,
            last_width,
            n,
            reveal,
            on_resize,
            content: 0.0,
            viewport: 0.0,
            height: 0.0,
            bars: ScrollMetrics::default(),
            fixed: Vec::new(),
        },
        columns,
    );
    el = el.width(Length::Fill).height(Length::Fill);
    el
}

struct Strip<Msg> {
    width: f64,
    last_width: f64,
    n: usize,
    reveal: (usize, u64),
    on_resize: Rc<dyn Fn(f64) -> Msg>,
    content: f64,
    viewport: f64,
    height: f64,
    bars: ScrollMetrics,
    fixed: Vec<Rect>,
}

#[derive(Default)]
struct StripState {
    offset: f64,
    reveal_gen: u64,
    follow: bool,
    /// A divider being dragged: how many columns are left of it.
    resizing: Option<f64>,
    near: bool,
}

/// The height of the dividers' grips, at the foot of the strip.
pub const GRIP: f64 = 18.0;

impl<Msg: Clone + Send + 'static> Strip<Msg> {
    fn x_of(&self, i: usize) -> f64 {
        i as f64 * self.width
    }

    fn bar_metrics(&self, offset: f64) -> ScrollMetrics {
        ScrollMetrics::horizontal(
            Rect::from_origin_size(Point::ZERO, Size::new(self.viewport, self.height)),
            ScrollRange::new(offset, self.viewport, self.content),
        )
    }

    /// Where the dividers in sight are, across a strip scrolled to `offset`.
    fn dividers(&self, offset: f64) -> impl Iterator<Item = f64> + '_ {
        (1..self.n).map(move |i| self.x_of(i) - offset).filter(|&x| x > 0.0 && x < self.viewport)
    }

    /// The grip drawn at the foot of the divider at `x`.
    fn grip(&self, x: f64) -> Rect {
        Rect::new(x - 4.0, self.height - GRIP + 5.0, x + 4.0, self.height - 5.0)
    }

    /// Whether `x` (content points) at `y` is on a divider's grip, at
    /// its foot.
    fn divider_at(&self, x: f64, y: f64, height: f64) -> bool {
        y >= height - GRIP && (1..=self.n.saturating_sub(1)).any(|i| (self.x_of(i) - x).abs() <= 5.0)
    }
}

impl<Msg: Clone + Send + 'static> Widget for Strip<Msg> {
    fn name(&self) -> &'static str {
        "hako-strip"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = bc.constrain(Size::new(
            if bc.max.width.is_finite() { bc.max.width } else { 800.0 },
            if bc.max.height.is_finite() { bc.max.height } else { 400.0 },
        ));
        let n = cx.child_count();
        self.n = n;
        let last = if n > 0 { self.last_width.max(self.width) } else { 0.0 };
        let min_content = self.width * n.saturating_sub(1) as f64 + last;
        let max_whole = n.saturating_sub(1) as f64 * self.width;
        let need =
            if min_content > size.width { ((min_content - size.width) / self.width).ceil() * self.width } else { 0.0 };
        // When columns overflow, auto-follow aligns to whole column stops and
        // stretches the final column to the viewport's right edge; use that
        // effective content width for both the scroll bar and manual clamping
        // so dragging out of auto-follow never jumps.
        let content =
            if min_content > size.width { min_content.max(size.width + need.min(max_whole)) } else { min_content };
        self.content = content;
        self.viewport = size.width;
        self.height = size.height;
        let (reveal, generation) = self.reveal;
        let st = cx.state::<StripState>();
        if generation != st.reveal_gen {
            st.reveal_gen = generation;
            st.follow = true;
        }
        // Until the person scrolls it themselves, the strip follows the
        // columns as they come (a folder's listing, a preview).
        if st.follow {
            // Show the column asked for and everything after it, or as
            // much of it as fits from its left edge.
            // Whole columns only: the strip starts at a column's edge, and
            // the last column takes what's left over.
            let from = reveal.min(n.saturating_sub(1)) as f64 * self.width;
            st.offset = need.min(from).min(max_whole);
        }
        // Keep the last column's right edge at most at the right edge
        // (columns going away pull the strip back).
        if !st.follow {
            st.offset = st.offset.clamp(0.0, (content - size.width).max(0.0)).round();
        }
        let off = st.offset;
        self.bars = ScrollBars::new().sync(cx, self.bar_metrics(off));
        // The grips too: a preview scrolls under its divider's.
        self.fixed = self.bars.tracks();
        let grips: Vec<Rect> = self.dividers(off).map(|x| self.grip(x)).collect();
        self.fixed.extend(grips);
        for i in 0..n {
            let w = if i + 1 == n { last.max(size.width - self.x_of(i) + off) } else { self.width };
            cx.layout_child(i, Constraints::tight(Size::new(w, size.height)));
            cx.place_child(i, Point::new(self.x_of(i) - off, 0.0));
        }
        size
    }

    fn paint(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        cx.canvas.fill_rect(cx.bounds(), t.surface());
    }

    fn paint_over(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        let b = cx.bounds();
        let st = cx.state::<StripState>();
        let off = st.map_or(0.0, |s| s.offset);
        let near = st.is_some_and(|s| s.near || s.resizing.is_some());
        for x in self.dividers(off) {
            cx.canvas.fill_rect(Rect::new(x - 1.0, 0.0, x, b.y1), if near { t.focus() } else { t.line() });
            // The grip at its foot: two short rules either side.
            let g = if near { t.focus() } else { t.text3() };
            let grip = self.grip(x);
            for x0 in [grip.x0, grip.x1 - 1.0] {
                cx.canvas.fill_rect(Rect::new(x0, grip.y0, x0 + 1.0, grip.y1), g);
            }
        }
        ScrollBars::new().paint(cx);
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.add(&self.n).f64(self.width).f64(self.last_width);
    }

    fn clips(&self) -> bool {
        true
    }

    fn hit(&self) -> bool {
        true
    }

    fn hit_children(&self, pos: Point) -> bool {
        !self.bars.hits_bar(pos)
    }

    fn fixed_over_children(&self) -> &[Rect] {
        &self.fixed
    }

    fn hover_paints(&self) -> bool {
        false
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        let resizing = cx.state::<StripState>().resizing.is_some();
        let off = cx.state::<StripState>().offset;
        // The dividers' grips are drawn over the foot of the strip, where
        // its bar is: on a grip the pointer is the grip's (its cursor, its
        // press), and the bar stays thin, unless the bar is being dragged.
        let on_grip = match event {
            Event::PointerDown { pos, button: PointerButton::Left, .. } | Event::PointerMove { pos, .. } => {
                self.divider_at(pos.x + off, pos.y, cx.size().height)
            }
            _ => false,
        };
        if on_grip && !cx.state::<ScrollBarState>().is_dragging() {
            ScrollBars::new().leave(cx);
        } else if !resizing || matches!(event, Event::Timer(_) | Event::PointerCancel) {
            match ScrollBars::new().event(cx, event) {
                ScrollBarEvent::ScrollTo { offset, .. } => {
                    let max = (self.content - self.viewport).max(0.0);
                    let st = cx.state::<StripState>();
                    let clamped = offset.clamp(0.0, max).round();
                    if st.offset != clamped {
                        st.offset = clamped;
                        st.follow = false;
                        cx.relayout();
                        cx.invalidate();
                    }
                    return Status::Handled;
                }
                ScrollBarEvent::Handled => return Status::Handled,
                ScrollBarEvent::Ignored => {}
            }
        }
        match event {
            Event::Scroll { delta, mods, .. } => {
                let dx = if mods.shift() && delta.x == 0.0 { delta.y } else { delta.x };
                if dx == 0.0 {
                    return Status::Ignored;
                }
                let max = (self.content - self.viewport).max(0.0);
                let st = cx.state::<StripState>();
                let before = st.offset;
                st.offset = (st.offset + dx).clamp(0.0, max).round();
                if st.offset == before {
                    return Status::Ignored;
                }
                st.follow = false;
                let off = st.offset;
                ScrollBars::new().notify_scrolled(cx, self.bar_metrics(off));
                cx.relayout();
                cx.invalidate();
                Status::Handled
            }
            Event::PointerMove { pos, .. } => {
                let off = cx.state::<StripState>().offset;
                if let Some(left) = cx.state::<StripState>().resizing {
                    // Every column takes the width that puts the divider
                    // under the pointer.
                    let w = ((pos.x + off) / left).clamp(140.0, 600.0).round();
                    if w != self.width {
                        cx.emit(&MsgFn::new((self.on_resize)(w)));
                    }
                    return Status::Handled;
                }
                let near = self.divider_at(pos.x + off, pos.y, cx.size().height);
                let st = cx.state::<StripState>();
                if near != st.near {
                    st.near = near;
                    if !near {
                        cx.reset_cursor();
                    }
                    cx.invalidate();
                }
                // On every move over a grip, not only on reaching it: the
                // strip's bar keeps the foot from the columns, so moving
                // down a grip passes from a column to the strip, and the
                // pointer shows the strip's own cursor first.
                if near {
                    cx.set_cursor(Cursor::ColResize);
                }
                Status::Ignored
            }
            Event::PointerLeave => {
                let st = cx.state::<StripState>();
                if st.near && st.resizing.is_none() {
                    st.near = false;
                    cx.reset_cursor();
                    cx.invalidate();
                }
                Status::Ignored
            }
            Event::PointerDown { pos, button: PointerButton::Left, .. } => {
                let off = cx.state::<StripState>().offset;
                if self.divider_at(pos.x + off, pos.y, cx.size().height) {
                    // The divider dragged is at a column's right edge: its
                    // width grows with the pointer, by the share of the
                    // columns before it.
                    let left = ((pos.x + off) / self.width).round().max(1.0);
                    cx.state::<StripState>().resizing = Some(left);
                    cx.capture_drag(PointerButton::Left);
                    return Status::Handled;
                }
                Status::Ignored
            }
            Event::PointerUp { pos, .. } => {
                if cx.state::<StripState>().resizing.take().is_some() {
                    let near = Rect::from_origin_size(Point::ZERO, cx.size()).contains(*pos)
                        && self.divider_at(pos.x + off, pos.y, cx.size().height);
                    cx.state::<StripState>().near = near;
                    cx.release_pointer();
                    if near {
                        cx.set_cursor(Cursor::ColResize);
                    } else {
                        cx.reset_cursor();
                    }
                    cx.invalidate();
                    return Status::Handled;
                }
                Status::Ignored
            }
            Event::PointerCancel => {
                let st = cx.state::<StripState>();
                if st.resizing.take().is_some() || st.near {
                    st.near = false;
                    cx.release_pointer();
                    cx.invalidate();
                }
                Status::Ignored
            }
            _ => Status::Ignored,
        }
    }
}
