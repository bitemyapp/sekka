//! A column whose children ease to their places: a list that parts for a
//! row dragged along it and closes up after it, as the compositor's tab
//! strips part for a dragged tab (with the same ease and length,
//! `motion_ms`).
//!
//! Each child is placed at the height its view gives it. While something
//! is being dragged (`moving`), or a child is still on its way, a child
//! whose place changed eases there from where it showed; otherwise it is
//! simply there, as before (a window opening, an app folding). A child
//! that [follows](Way::Follow) is exactly where it's put: under the
//! pointer. One [let go](Way::Drop) eases from where it was let go.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use aizome_kit::element::Element;
use aizome_kit::layout::{Constraints, Point, Rect, Size};
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::widget::{Event, EventCx, LayoutCx, PaintCx, Status, Widget};
use aizome_kit::{Layoutable, hash::PaintHasher};

/// How often an easing child moves: about every frame at 120 Hz.
const FRAME: Duration = Duration::from_millis(8);

/// How a child comes to its place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Way {
    /// Easing there while things move, at once otherwise.
    Ease,
    /// Exactly where it's put, at once: under the pointer.
    Follow,
    /// Let go at `from`: it eases from there, once for each `generation`
    /// (later views with the same one ease as [`Way::Ease`] does).
    Drop { generation: u64, from: f64 },
}

/// A child of a [`glide`]: its element, the height it belongs at, and how
/// it comes there. `id` tells it from the others from one view to the
/// next (its place is remembered by it), as its element's key does.
pub struct Glided<Msg> {
    pub id: u64,
    pub y: f64,
    pub way: Way,
    pub element: Element<Msg>,
}

impl<Msg> Glided<Msg> {
    /// `element` keyed by `key`, and known by it here.
    pub fn new(key: impl std::hash::Hash, y: f64, way: Way, element: Element<Msg>) -> Glided<Msg> {
        Glided { id: id_of(&key), y, way, element: element.key(key) }
    }
}

fn id_of(key: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

/// `children` in a column of `size`, each at its own height,
/// easing there while `moving` (a drag under way, or just ended). Later
/// children draw over earlier ones and take the pointer first.
pub fn glide<Msg>(size: Size, moving: bool, children: Vec<Glided<Msg>>) -> Element<Msg> {
    let mut places = Vec::with_capacity(children.len());
    let mut elements = Vec::with_capacity(children.len());
    for c in children {
        places.push((c.id, c.y, c.way));
        elements.push(c.element);
    }
    Element::new(GlideWidget { size, moving, places }, elements)
}

/// The cubic ease-out the compositor's slides use: quick off the mark,
/// settling gently.
pub fn ease_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// A child on its way from `from` to `to`, starting at `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub from: f64,
    pub to: f64,
    pub start: Instant,
    pub length: Duration,
}

impl Track {
    /// Already there.
    pub fn at_rest(y: f64, now: Instant) -> Track {
        Track { from: y, to: y, start: now, length: Duration::ZERO }
    }

    /// Where it shows at `now`.
    pub fn at(&self, now: Instant) -> f64 {
        if self.done(now) {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f64() / self.length.as_secs_f64();
        self.to + (self.from - self.to) * (1.0 - ease_out(t))
    }

    pub fn done(&self, now: Instant) -> bool {
        self.from == self.to || now.saturating_duration_since(self.start) >= self.length
    }

    /// Keep text on device pixels in flight. The endpoints use their exact
    /// logical positions so adjacent rows share a hit-test boundary at every scale.
    fn shown(&self, now: Instant, scale: f64) -> f64 {
        let y = self.at(now);
        if y == self.from || y == self.to { y } else { (y * scale).round() / scale }
    }
}

/// What a glide remembers of each child: how it's moving, and the last
/// drop it eased from.
#[derive(Default)]
struct Tracks {
    by_id: HashMap<u64, (Track, Option<u64>)>,
}

/// How long a move takes: none without motion (Austere, or reduced
/// motion), as the compositor's.
fn length(t: &aizome_kit::Theme) -> Duration {
    if t.motion() { Duration::from_millis(t.appearance.effects.motion_ms() as u64) } else { Duration::ZERO }
}

/// Where a child shows now, and how it's moving: `old` is its last track
/// and the last drop it eased from, `ease` whether changes ease.
fn next(
    old: Option<(Track, Option<u64>)>,
    y: f64,
    way: Way,
    ease: bool,
    length: Duration,
    now: Instant,
) -> (Track, Option<u64>) {
    let dropped = old.and_then(|o| o.1);
    match way {
        Way::Follow => (Track::at_rest(y, now), dropped),
        Way::Drop { generation, from } if dropped != Some(generation) => {
            let track =
                if length.is_zero() { Track::at_rest(y, now) } else { Track { from, to: y, start: now, length } };
            (track, Some(generation))
        }
        Way::Drop { .. } | Way::Ease => match old {
            Some((t, _)) if t.to == y && !length.is_zero() => (t, dropped),
            Some((t, _)) if ease && !length.is_zero() => {
                (Track { from: t.at(now), to: y, start: now, length }, dropped)
            }
            _ => (Track::at_rest(y, now), dropped),
        },
    }
}

struct GlideWidget {
    size: Size,
    moving: bool,
    places: Vec<(u64, f64, Way)>,
}

impl Widget for GlideWidget {
    fn name(&self) -> &'static str {
        "glide"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let room = Constraints::loose(Size::new(self.size.width, f64::INFINITY));
        for i in 0..cx.child_count() {
            cx.layout_child(i, room);
        }
        let now = cx.now();
        let length = length(cx.theme());
        let scale = cx.scale().max(1.0);
        let tracks = cx.state::<Tracks>();
        let ease = self.moving || tracks.by_id.values().any(|(t, _)| !t.done(now));
        let mut shown = Vec::with_capacity(self.places.len());
        let mut kept = HashMap::with_capacity(self.places.len());
        for &(id, y, way) in &self.places {
            let (track, dropped) = next(tracks.by_id.get(&id).copied(), y, way, ease, length, now);
            shown.push(track.shown(now, scale));
            kept.insert(id, (track, dropped));
        }
        let on_the_way = kept.values().any(|(t, _)| !t.done(now));
        tracks.by_id = kept;
        for (i, y) in shown.into_iter().enumerate() {
            cx.place_child(i, Point::new(0.0, y));
        }
        if on_the_way {
            cx.request_tick(FRAME);
        }
        bc.constrain(self.size)
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if *event == Event::Tick {
            cx.relayout();
            return Status::Handled;
        }
        Status::Ignored
    }
}

/// A picture of what's being dragged, lifted off the list: on a floating
/// panel's solid face with its shadow, `inset` points in from the list's sides,
/// and under a veil while letting go would put it back (`away`). It takes
/// the pointer (showing the closed hand), not its rows.
pub fn lifted<Msg>(child: Element<Msg>, inset: f64, away: bool) -> Element<Msg> {
    Element::new(LiftedWidget { inset, away }, vec![child])
}

struct LiftedWidget {
    inset: f64,
    away: bool,
}

impl LiftedWidget {
    /// The panel: the child's rectangle.
    fn face(&self, cx: &PaintCx) -> Rect {
        let b = cx.bounds();
        let s = cx.theme().metrics.shadow;
        Rect::new(self.inset, 0.0, b.x1 - self.inset - s, b.y1 - s)
    }
}

impl Widget for LiftedWidget {
    fn name(&self) -> &'static str {
        "lifted"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let s = cx.theme().metrics.shadow;
        let room = (bc.max.width - 2.0 * self.inset - s).max(0.0);
        let child = cx.layout_child(0, Constraints::loose(Size::new(room, bc.max.height)));
        cx.place_child(0, Point::new(self.inset, 0.0));
        bc.constrain(Size::new(child.width + 2.0 * self.inset + s, child.height + s))
    }

    fn paint(&self, cx: &mut PaintCx) {
        // A floating panel's (`look::panel`), its face solid even where
        // panels are frosted: rows lie under it, and theirs would show
        // through its own.
        let face = self.face(cx);
        let t = cx.theme();
        crate::look::shadow(cx.canvas, t, face);
        cx.canvas.fill_rect(face, t.raised());
        aizome_kit::draw::border(cx.canvas, face, t.bevel_lo(), 1.0);
        aizome_kit::draw::top(cx.canvas, face.inset(-1.0), t.bevel_hi(), 1.0);
    }

    fn paint_over(&self, cx: &mut PaintCx) {
        if self.away {
            let face = self.face(cx);
            let veil = cx.theme().chrome().with_alpha(0.6);
            cx.canvas.fill_rect(face, veil);
        }
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.f64(self.inset).add(&self.away);
    }

    fn hit(&self) -> bool {
        true
    }

    fn hit_children(&self, _pos: Point) -> bool {
        false
    }

    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Grabbing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(120);

    #[test]
    fn the_ease_starts_quick_and_settles() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.25) > 0.5, "most of the way in the first quarter");
        assert_eq!(ease_out(2.0), 1.0);
    }

    #[test]
    fn a_track_goes_from_where_it_showed_to_where_it_belongs() {
        let t0 = Instant::now();
        let t = Track { from: 100.0, to: 40.0, start: t0, length: MS };
        assert_eq!(t.at(t0), 100.0);
        let mid = t.at(t0 + MS / 2);
        assert!(40.0 < mid && mid < 70.0, "{mid}: past half way at half time");
        assert_eq!(t.at(t0 + MS), 40.0);
        assert!(t.done(t0 + MS));
        assert!(Track::at_rest(5.0, t0).done(t0));
    }

    #[test]
    fn fractional_scales_preserve_the_exact_ends_of_a_move() {
        let now = Instant::now();
        let track = Track { from: 26.0, to: 78.0, start: now, length: MS };
        assert_eq!(track.shown(now, 1.25), 26.0);
        assert_eq!(track.shown(now + MS, 1.25), 78.0);
        assert_eq!(track.shown(now + MS / 2, 1.25), 71.2);
        // Disabling motion while the destination is unchanged finishes the track immediately.
        let (still, _) = next(Some((track, None)), 78.0, Way::Ease, true, Duration::ZERO, now + MS / 2);
        assert_eq!(still.shown(now + MS / 2, 1.25), 78.0);
    }

    #[test]
    fn places_change_at_once_unless_things_move() {
        let t0 = Instant::now();
        let rest = Some((Track::at_rest(0.0, t0), None));
        // A window opened above: there at once.
        let (t, _) = next(rest, 22.0, Way::Ease, false, MS, t0);
        assert_eq!(t.at(t0), 22.0);
        // A row parting for a drag: on its way.
        let (t, _) = next(rest, 22.0, Way::Ease, true, MS, t0);
        assert_eq!(t.at(t0), 0.0);
        assert_eq!(t.at(t0 + MS), 22.0);
        // Turned back half way: from where it shows, not from the start.
        let half = t0 + MS / 2;
        let shown = t.at(half);
        let (back, _) = next(Some((t, None)), 0.0, Way::Ease, true, MS, half);
        assert_eq!(back.at(half), shown);
        // Without motion, nothing eases.
        let (t, _) = next(rest, 22.0, Way::Ease, true, Duration::ZERO, t0);
        assert_eq!(t.at(t0), 22.0);
    }

    #[test]
    fn what_follows_the_pointer_never_lags() {
        let t0 = Instant::now();
        let rest = Some((Track::at_rest(0.0, t0), None));
        let (t, _) = next(rest, 37.0, Way::Follow, true, MS, t0);
        assert_eq!(t.at(t0), 37.0);
    }

    #[test]
    fn a_drop_eases_from_where_it_was_let_go_once() {
        let t0 = Instant::now();
        let home = Some((Track::at_rest(0.0, t0), None));
        let drop = Way::Drop { generation: 3, from: 90.0 };
        let (t, seen) = next(home, 52.0, drop, false, MS, t0);
        assert_eq!((t.at(t0), seen), (90.0, Some(3)));
        // Viewed again on the way: it keeps going, not starting over.
        let later = t0 + MS / 2;
        let (again, _) = next(Some((t, seen)), 52.0, drop, false, MS, later);
        assert_eq!(again, t);
        // The next drop starts afresh.
        let (next_drop, seen) = next(Some((t, seen)), 52.0, Way::Drop { generation: 4, from: 0.0 }, false, MS, later);
        assert_eq!((next_drop.at(later), seen), (0.0, Some(4)));
    }
}
