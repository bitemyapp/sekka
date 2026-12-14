//! Reusable scroll bars: [`ScrollBars`] for custom widgets and the kit's own
//! scrolling containers, and [`scrollbar`] as a standalone element for views
//! that keep their scroll offset in program state.
//!
//! Bars are thin (`4pt`), square and drawn over the viewport's trailing edge.
//! They show while scrolling (lingering briefly on a replaceable widget timer),
//! widen to `8pt` with a track when hovered or dragged, show the default
//! cursor where a press would take the bar (handing it back to what's under
//! the pointer after), and reserve their hit strip so controls behind them
//! cannot steal left clicks.

use std::marker::PhantomData;
use std::time::Duration;

use sidestep_ui::{Cursor, PointerButton};

use crate::element::{Common, Element, MsgMap, RawElement};
use crate::hash::PaintHasher;
use crate::layout::{Constraints, Length, Point, Rect, Size};
use crate::widget::{Event, EventCx, LayoutCx, PaintCx, SemanticRole, Semantics, Status, Widget};

/// Keyed widget timer used for overlay scroll-bar linger.
///
/// Chosen outside small widget-local keys (`0`, `1`, ...) so custom widgets
/// that also use `cx.set_timer` do not collide with [`ScrollBars`].
pub const SCROLLBAR_TIMER: u32 = 0x5343_5242;

/// How long overlay scroll bars stay after scrolling or dragging stops.
pub const LINGER: Duration = Duration::from_millis(900);

/// Resting thickness of an overlay scroll bar, in points.
pub const BAR_THIN: f64 = 4.0;
/// Thickness of an hovered or dragged scroll bar, in points.
pub const BAR_WIDE: f64 = 8.0;
const MARGIN: f64 = 2.0;
const MIN_THUMB: f64 = 24.0;
/// Extra inward reach for pressing a scroll bar (combined with `BAR_WIDE` and
/// `MARGIN`, a `12pt` target flush to the viewport edge).
const HIT_PAD: f64 = 2.0;
/// Extra inward reach for revealing/widening a scroll bar on hover (`14pt`).
const HOVER_PAD: f64 = 4.0;

/// Which edge a scroll bar runs along.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

/// Extent of one scrollable axis, in points (or any shared linear unit where
/// `content > visible + 0.5` indicates overflow).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollRange {
    pub offset: f64,
    pub visible: f64,
    pub content: f64,
}

impl ScrollRange {
    pub fn new(offset: f64, visible: f64, content: f64) -> Self {
        Self { offset, visible, content }
    }

    pub fn max(self) -> f64 {
        (self.content - self.visible).max(0.0)
    }

    pub fn overflows(self) -> bool {
        self.offset.is_finite() && self.content.is_finite() && self.visible > 0.0 && self.content > self.visible + 0.5
    }

    pub fn clamped_offset(self) -> f64 {
        self.offset.clamp(0.0, self.max())
    }

    fn thumb_len(self, track: f64) -> f64 {
        // Even a very short track needs room to move the thumb.
        let min = MIN_THUMB.min(track / 2.0);
        (track * self.visible / self.content).max(min).min(track - 1.0)
    }
}

/// Viewport and scroll extents for overlay scroll bars, in a widget's local
/// coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    /// Area the scroll bars sit inside (usually `0..size`, or below a sticky
    /// header such as a table's column header).
    pub viewport: Rect,
    pub vertical: Option<ScrollRange>,
    pub horizontal: Option<ScrollRange>,
}

impl ScrollMetrics {
    pub fn vertical(viewport: Rect, range: ScrollRange) -> Self {
        Self { viewport, vertical: Some(range), horizontal: None }
    }

    pub fn horizontal(viewport: Rect, range: ScrollRange) -> Self {
        Self { viewport, vertical: None, horizontal: Some(range) }
    }

    pub fn both(viewport: Rect, vertical: ScrollRange, horizontal: ScrollRange) -> Self {
        Self { viewport, vertical: Some(vertical), horizontal: Some(horizontal) }
    }

    pub fn range(&self, axis: ScrollAxis) -> Option<ScrollRange> {
        match axis {
            ScrollAxis::Vertical => self.vertical,
            ScrollAxis::Horizontal => self.horizontal,
        }
    }

    pub fn set_offset(&mut self, axis: ScrollAxis, offset: f64) {
        let slot = match axis {
            ScrollAxis::Vertical => &mut self.vertical,
            ScrollAxis::Horizontal => &mut self.horizontal,
        };
        if let Some(r) = slot {
            r.offset = offset.clamp(0.0, r.max());
        }
    }

    fn overflows(&self, axis: ScrollAxis) -> bool {
        self.range(axis).is_some_and(ScrollRange::overflows)
    }

    fn both_overflow(&self) -> bool {
        self.overflows(ScrollAxis::Vertical) && self.overflows(ScrollAxis::Horizontal)
    }

    /// Unrounded `(track, thumb_start, thumb_len)` along `axis` in local
    /// coordinates, if `axis` overflows and has room for a track.
    fn bar_geometry(&self, axis: ScrollAxis, wide: bool) -> Option<(Rect, f64, f64)> {
        let range = self.range(axis).filter(|r| r.overflows())?;
        let vp = self.viewport;
        let w = if wide { BAR_WIDE } else { BAR_THIN };
        let corner = if self.both_overflow() { BAR_WIDE + 2.0 * MARGIN } else { MARGIN };
        // Reserve a point each for the thumb and its travel on either axis.
        match axis {
            ScrollAxis::Vertical => {
                let y0 = vp.y0 + MARGIN;
                let y1 = vp.y1 - corner;
                if y1 < y0 + 2.0 || vp.width() <= 1.0 {
                    return None;
                }
                let x1 = (vp.x1 - MARGIN).max(vp.x0 + 1.0);
                let x0 = (x1 - w).max(vp.x0);
                let track = Rect::new(x0, y0, x1, y1);
                let len = range.thumb_len(track.height());
                let frac = (range.clamped_offset() / range.max()).clamp(0.0, 1.0);
                let start = track.y0 + (track.height() - len) * frac;
                Some((track, start, len))
            }
            ScrollAxis::Horizontal => {
                let x0 = vp.x0 + MARGIN;
                let x1 = vp.x1 - corner;
                if x1 < x0 + 2.0 || vp.height() <= 1.0 {
                    return None;
                }
                let y1 = (vp.y1 - MARGIN).max(vp.y0 + 1.0);
                let y0 = (y1 - w).max(vp.y0);
                let track = Rect::new(x0, y0, x1, y1);
                let len = range.thumb_len(track.width());
                let frac = (range.clamped_offset() / range.max()).clamp(0.0, 1.0);
                let start = track.x0 + (track.width() - len) * frac;
                Some((track, start, len))
            }
        }
    }

    /// Track and thumb rectangles for `axis` in local coordinates, if that
    /// axis overflows and has room for a track.
    pub fn bar(&self, axis: ScrollAxis, wide: bool) -> Option<(Rect, Rect)> {
        let (track, start, len) = self.bar_geometry(axis, wide)?;
        let thumb = match axis {
            ScrollAxis::Vertical => Rect::new(track.x0, start.round(), track.x1, (start + len).round()),
            ScrollAxis::Horizontal => Rect::new(start.round(), track.y0, (start + len).round(), track.y1),
        };
        Some((track, thumb))
    }

    /// Whether `axis` has an active scroll bar.
    pub fn has(&self, axis: ScrollAxis) -> bool {
        self.bar(axis, true).is_some()
    }

    /// Click/drag hit strip for `axis`, flush to the viewport's trailing edge.
    pub fn hit_rect(&self, axis: ScrollAxis) -> Option<Rect> {
        self.strip(axis, HIT_PAD)
    }

    /// Hover-reveal strip for `axis`, flush to the viewport's trailing edge.
    pub fn hover_rect(&self, axis: ScrollAxis) -> Option<Rect> {
        self.strip(axis, HOVER_PAD)
    }

    /// The wide track of `axis` with `pad` more inward, out to the
    /// viewport's trailing edge. It stays in the viewport however small
    /// that is: past it is something else's (a table's header).
    fn strip(&self, axis: ScrollAxis, pad: f64) -> Option<Rect> {
        let (track, _) = self.bar(axis, true)?;
        let vp = self.viewport;
        Some(match axis {
            ScrollAxis::Vertical => Rect::new((track.x0 - pad).max(vp.x0), track.y0, vp.x1, track.y1),
            ScrollAxis::Horizontal => Rect::new(track.x0, (track.y0 - pad).max(vp.y0), track.x1, vp.y1),
        })
    }

    /// Which bar's hit strip contains `pos`, if any.
    pub fn hit_axis(&self, pos: Point) -> Option<ScrollAxis> {
        [ScrollAxis::Vertical, ScrollAxis::Horizontal]
            .into_iter()
            .find(|&axis| self.hit_rect(axis).is_some_and(|r| r.contains(pos)))
    }

    /// Which bar's hover strip contains `pos`, if any.
    pub fn hover_axis(&self, pos: Point) -> Option<ScrollAxis> {
        [ScrollAxis::Vertical, ScrollAxis::Horizontal]
            .into_iter()
            .find(|&axis| self.hover_rect(axis).is_some_and(|r| r.contains(pos)))
    }

    /// Whether `pos` falls on an active scroll bar's hit strip.
    ///
    /// Use this from [`Widget::hit_children`] (`!self.bars.hits_bar(pos)`) so
    /// interactive children behind an overlay scroll bar do not steal clicks.
    pub fn hits_bar(&self, pos: Point) -> bool {
        self.hit_axis(pos).is_some()
    }

    /// Wide track rectangles (inflated for pixel-snapping margins), for
    /// [`LayoutCx::scrolled`]'s `fixed` argument and damage invalidation.
    pub fn tracks(&self) -> Vec<Rect> {
        [ScrollAxis::Vertical, ScrollAxis::Horizontal]
            .into_iter()
            .filter_map(|axis| self.bar(axis, true).map(|(t, _)| t.inflate(2.0, 2.0)))
            .collect()
    }

    fn axis_coord(axis: ScrollAxis, pos: Point) -> f64 {
        match axis {
            ScrollAxis::Vertical => pos.y,
            ScrollAxis::Horizontal => pos.x,
        }
    }

    fn track_travel(axis: ScrollAxis, track: Rect, thumb_len: f64) -> f64 {
        let track_len = match axis {
            ScrollAxis::Vertical => track.height(),
            ScrollAxis::Horizontal => track.width(),
        };
        (track_len - thumb_len).max(0.0)
    }

    /// Offset and centered thumb anchor for a track click outside the thumb.
    fn track_jump(&self, axis: ScrollAxis, pos: Point) -> Option<(f64, f64)> {
        let range = self.range(axis).filter(|r| r.overflows())?;
        let (track, _, len) = self.bar_geometry(axis, true)?;
        let track_start = match axis {
            ScrollAxis::Vertical => track.y0,
            ScrollAxis::Horizontal => track.x0,
        };
        let travel = Self::track_travel(axis, track, len);
        let frac = if travel > 0.0 {
            ((Self::axis_coord(axis, pos) - len / 2.0 - track_start) / travel).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let offset = frac * range.max();
        let anchor_pos = track_start + frac * travel + len / 2.0;
        Some((offset, anchor_pos))
    }

    /// Offset during a drag anchored to `(anchor_pos, anchor_offset)` at press time.
    fn drag_offset(&self, drag: Drag, pos: Point) -> Option<f64> {
        let range = self.range(drag.axis).filter(|r| r.overflows())?;
        let (track, _, len) = self.bar_geometry(drag.axis, true)?;
        let travel = Self::track_travel(drag.axis, track, len);
        if travel <= 0.0 {
            return Some(drag.anchor_offset.clamp(0.0, range.max()));
        }
        let delta = Self::axis_coord(drag.axis, pos) - drag.anchor_pos;
        Some((drag.anchor_offset + (delta / travel) * range.max()).clamp(0.0, range.max()))
    }
}

/// Active scroll-bar drag anchored to press-time pointer & content coordinates.
#[derive(Clone, Copy, Debug)]
struct Drag {
    axis: ScrollAxis,
    anchor_pos: f64,
    anchor_offset: f64,
    /// Cleared if overflow disappears mid-drag so offset updates stop while
    /// capture and the matching release stay owned by the scroll bar.
    active: bool,
}

/// Outcome of feeding an event to [`ScrollBars::event`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollBarEvent {
    /// Not for the scroll bars.
    Ignored,
    /// Consumed by the scroll bars (linger timer, thumb press, drag end)
    /// without changing the offset.
    Handled,
    /// The user clicked a track or dragged a thumb to this new offset.
    ScrollTo { axis: ScrollAxis, offset: f64 },
}

/// Persistent overlay-scrollbar state stored under a widget's node id
/// (`cx.state::<ScrollBarState>()`).
#[derive(Default, Debug)]
pub struct ScrollBarState {
    metrics: ScrollMetrics,
    linger: bool,
    hover: Option<ScrollAxis>,
    /// The pointer is on a bar's hit strip and the bars set the default
    /// cursor for it (to hand back on leaving).
    on_bar: bool,
    drag: Option<Drag>,
}

impl ScrollBarState {
    fn axis_wide(&self, axis: ScrollAxis) -> bool {
        self.hover == Some(axis) || self.drag.is_some_and(|d| d.active && d.axis == axis)
    }

    fn axis_shown(&self, axis: ScrollAxis, always_visible: bool) -> bool {
        always_visible || self.linger || self.axis_wide(axis)
    }

    fn drawn_bar(&self, axis: ScrollAxis, always_visible: bool) -> Option<(Rect, Rect, bool)> {
        if !self.axis_shown(axis, always_visible) {
            return None;
        }
        let wide = self.axis_wide(axis);
        self.metrics.bar(axis, wide).map(|(t, th)| (t, th, wide))
    }

    /// Whether either scroll bar is currently being dragged.
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some_and(|d| d.active)
    }

    /// Which scroll bar is hovered, if any.
    pub fn hovered_axis(&self) -> Option<ScrollAxis> {
        self.hover
    }

    /// Whether the linger timer is keeping the bars shown.
    pub fn is_lingering(&self) -> bool {
        self.linger
    }

    /// The last synced metrics.
    pub fn metrics(&self) -> ScrollMetrics {
        self.metrics
    }
}

/// Overlay scroll bars for any [`Widget`].
///
/// Typical usage inside a custom scrollable widget:
/// - In `layout`: store `self.bars = bars.sync(cx, metrics);`
/// - In `hit_children`: return `!self.bars.hits_bar(pos)`
/// - In `paint_over`: call `bars.paint(cx)`
/// - On wheel/key scroll: call `bars.notify_scrolled(cx, metrics)`
/// - In `event`: run `bars.event(cx, event)` before content pointer handling
///
/// Off a bar, the cursor is the widget's own ([`Widget::cursor`]) or its
/// child's: the bars hand it back with [`EventCx::reset_cursor`].
#[derive(Clone, Copy, Debug)]
pub struct ScrollBars {
    /// Keep the thin bar visible whenever content overflows rather than hiding
    /// after [`LINGER`].
    pub always_visible: bool,
}

impl Default for ScrollBars {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollBars {
    pub const fn new() -> Self {
        Self { always_visible: false }
    }

    pub const fn always_visible(mut self, on: bool) -> Self {
        self.always_visible = on;
        self
    }

    /// Sync metrics during `layout`, repairing any visible bar whose geometry
    /// changed and clearing stale hover/drag if an axis stopped overflowing.
    pub fn sync(&self, cx: &mut LayoutCx, metrics: ScrollMetrics) -> ScrollMetrics {
        let mut damage = Vec::new();
        {
            let st = cx.state::<ScrollBarState>();
            let old = [
                st.drawn_bar(ScrollAxis::Vertical, self.always_visible),
                st.drawn_bar(ScrollAxis::Horizontal, self.always_visible),
            ];
            st.metrics = metrics;
            if let Some(axis) = st.hover
                && !metrics.has(axis)
            {
                st.hover = None;
            }
            if let Some(drag) = st.drag.as_mut()
                && !metrics.has(drag.axis)
            {
                drag.active = false;
            }
            let new = [
                st.drawn_bar(ScrollAxis::Vertical, self.always_visible),
                st.drawn_bar(ScrollAxis::Horizontal, self.always_visible),
            ];
            for (before, after) in old.into_iter().zip(new) {
                if before != after {
                    if let Some((t, _, _)) = before {
                        damage.push(t.inflate(2.0, 2.0));
                    }
                    if let Some((t, _, _)) = after {
                        damage.push(t.inflate(2.0, 2.0));
                    }
                }
            }
        }
        for r in damage {
            cx.invalidate_rect(r);
        }
        metrics
    }

    /// Show the bars after a scroll from an event handler and arm (or reset)
    /// the replaceable linger timer.
    pub fn notify_scrolled(&self, cx: &mut EventCx, metrics: ScrollMetrics) {
        let st = cx.state::<ScrollBarState>();
        st.metrics = metrics;
        if !self.always_visible {
            st.linger = true;
            cx.set_timer(SCROLLBAR_TIMER, LINGER);
        }
        Self::invalidate_tracks_event(cx, &metrics);
    }

    /// Show the bars after a scroll detected during `layout` (e.g. a
    /// program-owned scroll offset or reveal) and arm/reset the linger timer.
    pub fn notify_scrolled_in_layout(&self, cx: &mut LayoutCx, metrics: ScrollMetrics) {
        let st = cx.state::<ScrollBarState>();
        st.metrics = metrics;
        if !self.always_visible {
            st.linger = true;
            cx.set_timer(SCROLLBAR_TIMER, LINGER);
        }
        for r in metrics.tracks() {
            cx.invalidate_rect(r);
        }
    }

    /// Route events when the content can also take a drag. A press just
    /// beyond a track can widen it without grabbing it. Keep that hover
    /// for a click, but clear it as soon as a selection, pan or resize
    /// leaves the strip, even if it never leaves the widget.
    pub fn event_with_content_drag(&self, cx: &mut EventCx, event: &Event, dragging: bool) -> ScrollBarEvent {
        if !dragging || matches!(event, Event::Timer(_) | Event::PointerLeave | Event::PointerCancel) {
            return self.event(cx, event);
        }
        if let Event::PointerMove { pos, .. } | Event::PointerUp { pos, .. } = event {
            let st = cx.state::<ScrollBarState>();
            if st.hover.is_some() && st.metrics.hover_axis(*pos) != st.hover {
                self.leave(cx);
            }
        }
        ScrollBarEvent::Ignored
    }

    /// Handle pointer and timer events for the scroll bars.
    pub fn event(&self, cx: &mut EventCx, event: &Event) -> ScrollBarEvent {
        match event {
            Event::Timer(SCROLLBAR_TIMER) => {
                let st = cx.state::<ScrollBarState>();
                let metrics = st.metrics;
                if st.linger {
                    st.linger = false;
                    Self::invalidate_tracks_event(cx, &metrics);
                }
                ScrollBarEvent::Handled
            }
            Event::PointerDown { pos, button: PointerButton::Left, .. } => {
                let metrics = cx.state::<ScrollBarState>().metrics;
                let Some(axis) = metrics.hit_axis(*pos) else {
                    return ScrollBarEvent::Ignored;
                };
                let Some((_, thumb)) = metrics.bar(axis, true) else {
                    return ScrollBarEvent::Ignored;
                };
                let Some(range) = metrics.range(axis).filter(|r| r.overflows()) else {
                    return ScrollBarEvent::Ignored;
                };
                let on_thumb = match axis {
                    ScrollAxis::Vertical => pos.y >= thumb.y0 && pos.y <= thumb.y1,
                    ScrollAxis::Horizontal => pos.x >= thumb.x0 && pos.x <= thumb.x1,
                };
                if on_thumb {
                    let st = cx.state::<ScrollBarState>();
                    st.drag = Some(Drag {
                        axis,
                        anchor_pos: ScrollMetrics::axis_coord(axis, *pos),
                        anchor_offset: range.clamped_offset(),
                        active: true,
                    });
                    st.hover = Some(axis);
                    st.on_bar = true;
                    cx.capture_drag(PointerButton::Left);
                    cx.set_cursor(Cursor::Default);
                    Self::invalidate_tracks_event(cx, &metrics);
                    return ScrollBarEvent::Handled;
                }
                let Some((offset, anchor_pos)) = metrics.track_jump(axis, *pos) else {
                    return ScrollBarEvent::Ignored;
                };
                let st = cx.state::<ScrollBarState>();
                st.drag = Some(Drag { axis, anchor_pos, anchor_offset: offset, active: true });
                st.hover = Some(axis);
                st.on_bar = true;
                st.metrics.set_offset(axis, offset);
                let updated = st.metrics;
                cx.capture_drag(PointerButton::Left);
                cx.set_cursor(Cursor::Default);
                Self::invalidate_tracks_event(cx, &updated);
                ScrollBarEvent::ScrollTo { axis, offset }
            }
            Event::PointerMove { pos, .. } => {
                let drag = cx.state::<ScrollBarState>().drag;
                if let Some(drag) = drag {
                    if !cx.is_pressed() {
                        // Missed release: end the stale drag and update hover.
                        let st = cx.state::<ScrollBarState>();
                        st.drag = None;
                        let metrics = st.metrics;
                        cx.release_pointer();
                        Self::follow(cx, *pos, true);
                        Self::invalidate_tracks_event(cx, &metrics);
                        return ScrollBarEvent::Ignored;
                    }
                    if !drag.active {
                        return ScrollBarEvent::Handled;
                    }
                    let metrics = cx.state::<ScrollBarState>().metrics;
                    let Some(offset) = metrics.drag_offset(drag, *pos) else {
                        return ScrollBarEvent::Handled;
                    };
                    let st = cx.state::<ScrollBarState>();
                    st.metrics.set_offset(drag.axis, offset);
                    let updated = st.metrics;
                    Self::invalidate_tracks_event(cx, &updated);
                    return ScrollBarEvent::ScrollTo { axis: drag.axis, offset };
                }
                Self::follow(cx, *pos, false);
                ScrollBarEvent::Ignored
            }
            Event::PointerUp { pos, button: PointerButton::Left, .. } => {
                let st = cx.state::<ScrollBarState>();
                if let Some(drag) = st.drag.take() {
                    let metrics = st.metrics;
                    if drag.active && !self.always_visible {
                        st.linger = true;
                        cx.set_timer(SCROLLBAR_TIMER, LINGER);
                    }
                    cx.release_pointer();
                    // Released anywhere: over the bar, the content, a child
                    // or another widget, which shows its own cursor again.
                    Self::follow(cx, *pos, true);
                    Self::invalidate_tracks_event(cx, &metrics);
                    return ScrollBarEvent::Handled;
                }
                ScrollBarEvent::Ignored
            }
            Event::PointerCancel => {
                let st = cx.state::<ScrollBarState>();
                let metrics = st.metrics;
                let ended = st.drag.take();
                let had_hover = st.hover.take().is_some();
                let was_on_bar = std::mem::replace(&mut st.on_bar, false);
                if ended.is_some() || had_hover || was_on_bar {
                    if ended.is_some_and(|d| d.active) && !self.always_visible {
                        st.linger = true;
                        cx.set_timer(SCROLLBAR_TIMER, LINGER);
                    }
                    cx.release_pointer();
                    cx.reset_cursor();
                    Self::invalidate_tracks_event(cx, &metrics);
                }
                ScrollBarEvent::Ignored
            }
            Event::PointerLeave => {
                self.leave(cx);
                ScrollBarEvent::Ignored
            }
            _ => ScrollBarEvent::Ignored,
        }
    }

    /// Drop the bars' hover, as if the pointer had left: for a widget that
    /// gives the pointer to something of its own drawn over the bars (a
    /// divider's grip), and sets the cursor for it itself.
    pub fn leave(&self, cx: &mut EventCx) {
        let st = cx.state::<ScrollBarState>();
        st.on_bar = false;
        if st.hover.take().is_some() {
            let metrics = st.metrics;
            Self::invalidate_tracks_event(cx, &metrics);
        }
    }

    /// Follow the pointer at `pos` outside a drag: the bar it's near
    /// widens, and the cursor is the default only where a press would take
    /// the bar (the hover strip reaches past it, over the content or a
    /// child that takes the press). Off the bar, the cursor goes back to
    /// what's under the pointer. `settle` sets it even if unchanged (after
    /// a drag, which the pointer may have ended anywhere).
    fn follow(cx: &mut EventCx, pos: Point, settle: bool) {
        let st = cx.state::<ScrollBarState>();
        let metrics = st.metrics;
        let hover = metrics.hover_axis(pos);
        let on_bar = metrics.hit_axis(pos).is_some();
        let hover_changed = std::mem::replace(&mut st.hover, hover) != hover;
        let was_on_bar = std::mem::replace(&mut st.on_bar, on_bar);
        if settle || on_bar != was_on_bar {
            if on_bar {
                cx.set_cursor(Cursor::Default);
            } else {
                cx.reset_cursor();
            }
        }
        if hover_changed {
            Self::invalidate_tracks_event(cx, &metrics);
        }
    }

    /// Draw any currently visible scroll bars.
    pub fn paint(&self, cx: &mut PaintCx) {
        let Some(st) = cx.state::<ScrollBarState>() else { return };
        let t = cx.theme();
        for axis in [ScrollAxis::Vertical, ScrollAxis::Horizontal] {
            let Some((track, thumb, wide)) = st.drawn_bar(axis, self.always_visible) else {
                continue;
            };
            if wide {
                cx.canvas.fill_rect(track, t.sunk().with_alpha(0.7));
            }
            let thumb_color = if wide { t.text3() } else { t.line2().mix(t.text3(), 0.35) };
            cx.canvas.fill_rect(thumb, thumb_color);
        }
    }

    fn invalidate_tracks_event(cx: &mut EventCx, metrics: &ScrollMetrics) {
        for r in metrics.tracks() {
            cx.invalidate_rect(r);
        }
    }
}

/// A standalone scroll bar element for views whose scroll offset lives in
/// program state:
/// `scrollbar(ScrollAxis::Vertical, ScrollRange::new(offset, view, total)).on_scroll(Msg::ScrollTo)`.
///
/// By default it stays visible whenever `range.overflows()` (widening with its
/// track on hover/drag), and disappears when the content fits. Use
/// `.always_visible(false)` for overlay-style reveal-on-hover behavior.
pub struct ScrollBar<Msg> {
    pub(crate) common: Common,
    axis: ScrollAxis,
    range: ScrollRange,
    on_scroll: Option<MsgMap<f64>>,
    always_visible: bool,
    _m: PhantomData<fn() -> Msg>,
}

crate::builder!(ScrollBar);

pub fn scrollbar<Msg>(axis: ScrollAxis, range: ScrollRange) -> ScrollBar<Msg> {
    let thickness = BAR_WIDE + 2.0 * MARGIN;
    let common = match axis {
        ScrollAxis::Vertical => Common::sized(Length::Fixed(thickness), Length::Fill),
        ScrollAxis::Horizontal => Common::sized(Length::Fill, Length::Fixed(thickness)),
    };
    ScrollBar { common, axis, range, on_scroll: None, always_visible: true, _m: PhantomData }
}

impl<Msg: Send + 'static> ScrollBar<Msg> {
    /// Sent with the new offset when the user clicks the track or drags the thumb.
    pub fn on_scroll(mut self, f: impl Fn(f64) -> Msg + 'static) -> Self {
        self.on_scroll = Some(MsgMap::new(f));
        self
    }
}

impl<Msg> ScrollBar<Msg> {
    /// Keep the thin bar visible whenever content overflows (`true` by default
    /// for standalone bars; set `false` for hover-to-reveal overlay behavior).
    pub fn always_visible(mut self, on: bool) -> Self {
        self.always_visible = on;
        self
    }
}

impl<Msg> From<ScrollBar<Msg>> for Element<Msg> {
    fn from(s: ScrollBar<Msg>) -> Element<Msg> {
        let w =
            ScrollBarWidget { axis: s.axis, range: s.range, on_scroll: s.on_scroll, always_visible: s.always_visible };
        Element::from_raw(RawElement::new(w, s.common, Vec::new()))
    }
}

struct ScrollBarWidget {
    axis: ScrollAxis,
    range: ScrollRange,
    on_scroll: Option<MsgMap<f64>>,
    always_visible: bool,
}

impl ScrollBarWidget {
    fn controller(&self) -> ScrollBars {
        ScrollBars::new().always_visible(self.always_visible)
    }

    fn metrics(&self, size: Size) -> ScrollMetrics {
        let vp = Rect::from_origin_size(Point::ZERO, size);
        match self.axis {
            ScrollAxis::Vertical => ScrollMetrics::vertical(vp, self.range),
            ScrollAxis::Horizontal => ScrollMetrics::horizontal(vp, self.range),
        }
    }
}

impl Widget for ScrollBarWidget {
    fn name(&self) -> &'static str {
        "scrollbar"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let thickness = BAR_WIDE + 2.0 * MARGIN;
        let size = match self.axis {
            ScrollAxis::Vertical => bc.constrain(Size::new(
                if bc.max.width.is_finite() { bc.max.width.min(thickness) } else { thickness },
                if bc.max.height.is_finite() { bc.max.height } else { 120.0 },
            )),
            ScrollAxis::Horizontal => bc.constrain(Size::new(
                if bc.max.width.is_finite() { bc.max.width } else { 120.0 },
                if bc.max.height.is_finite() { bc.max.height.min(thickness) } else { thickness },
            )),
        };
        self.controller().sync(cx, self.metrics(size));
        size
    }

    fn paint(&self, cx: &mut PaintCx) {
        self.controller().paint(cx);
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.add(&(self.axis, self.always_visible));
    }

    fn hit(&self) -> bool {
        self.range.overflows() && self.on_scroll.is_some()
    }

    fn hover_paints(&self) -> bool {
        false
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if self.on_scroll.is_none() && matches!(event, Event::PointerDown { .. }) {
            return Status::Ignored;
        }
        match self.controller().event(cx, event) {
            ScrollBarEvent::ScrollTo { offset, .. } => {
                if let Some(f) = &self.on_scroll {
                    cx.emit_any(f.make(offset));
                }
                Status::Handled
            }
            ScrollBarEvent::Handled => Status::Handled,
            ScrollBarEvent::Ignored => Status::Ignored,
        }
    }

    fn semantics(&self) -> Option<Semantics> {
        self.range.overflows().then(|| Semantics {
            role: SemanticRole::ScrollView,
            range: Some((0.0, self.range.max(), self.range.clamped_offset())),
            ..Default::default()
        })
    }
}
