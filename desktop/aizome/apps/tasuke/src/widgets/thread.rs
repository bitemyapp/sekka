//! The thread a turn runs along: a running stitch down the margin beside
//! the steps, with a square knot for each, as the app's icon has its
//! squares. A knot's shape and colour say how its step stands; the words
//! beside it say the same, so nothing is told by colour alone.
//!
//! While a turn runs, the thread's loose end is being sewn: a stitch at a
//! time, drawing only itself, and still where motion is reduced.

use std::time::Duration;

use aizome_kit::Element;
use aizome_kit::hash::PaintHasher;
use aizome_kit::layout::{Constraints, Length, Rect, Size};
use aizome_kit::sidestep_ui::{Canvas, Color};
use aizome_kit::theme::{Role, Theme};
use aizome_kit::widget::{Event, EventCx, LayoutCx, PaintCx, Status, Widget};

/// The margin the thread runs in, left of what's read.
pub const GUTTER: f64 = 28.0;
/// The thread's middle, from the margin's left.
const X: f64 = 9.0;
/// A stitch, the room between two, and their thickness.
const STITCH: f64 = 6.0;
const GAP: f64 = 4.0;
const THICK: f64 = 2.0;
/// The loose end's stitches, and how long each takes.
const TAIL: usize = 4;
const SEW: Duration = Duration::from_millis(180);

/// What's tied into the thread at a row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Knot {
    /// The thread passes by.
    #[default]
    None,
    /// Something said or thought on the way.
    Small,
    /// A step that's done.
    Done,
    /// A step under way.
    Running,
    /// A step that went wrong.
    Failed,
    /// A step that never ran: declined, refused, stopped.
    Unrun,
    /// Something to look at that stops nothing.
    Warning,
    /// The person's move: the only knot in the focus colour.
    You,
    /// The answer the steps led to.
    Answer,
}

/// The margin beside one row.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Margin {
    pub knot: Knot,
    /// The knot's middle, from the row's top.
    pub at: f64,
    /// The thread comes from the row above.
    pub above: bool,
    /// The thread goes on to the row below.
    pub below: bool,
    /// The thread's loose end hangs under the knot, being sewn.
    pub sewing: bool,
}

/// `m` drawn [`GUTTER`] wide and as tall as its row.
pub fn margin<Msg: 'static>(m: Margin) -> Element<Msg> {
    use aizome_kit::Layoutable;
    Element::new(Thread { m }, Vec::new()).width(GUTTER).height(Length::Fill)
}

struct Thread {
    m: Margin,
}

#[derive(Default)]
struct Sewing {
    /// Stitches sewn so far, round and round.
    sewn: usize,
    ticking: bool,
}

/// Stitches from `y0` to `y1`, as many as fit, spread so a row's last one
/// and the next row's first are a gap apart.
fn stitches(canvas: &mut Canvas, y0: f64, y1: f64, color: Color) {
    let length = y1 - y0;
    if length < GAP {
        return;
    }
    let n = (length / (STITCH + GAP)).round().max(1.0);
    let period = length / n;
    for i in 0..n as usize {
        let top = (y0 + i as f64 * period + GAP / 2.0).round();
        let bottom = (y0 + (i + 1) as f64 * period - GAP / 2.0).round();
        if bottom > top {
            canvas.fill_rect(Rect::new(X - THICK / 2.0, top, X + THICK / 2.0, bottom), color);
        }
    }
}

fn square(canvas: &mut Canvas, at: f64, side: f64, color: Color) {
    let h = side / 2.0;
    canvas.fill_rect(Rect::new(X - h, at - h, X + h, at + h), color);
}

fn hollow(canvas: &mut Canvas, at: f64, side: f64, color: Color, theme: &Theme) {
    square(canvas, at, side, color);
    square(canvas, at, side - 4.0, theme.surface());
}

fn knot(canvas: &mut Canvas, k: Knot, at: f64, t: &Theme) {
    match k {
        Knot::None => {}
        Knot::Small => square(canvas, at, 4.0, t.role(Role::Text3)),
        Knot::Done => square(canvas, at, 8.0, t.selection()),
        Knot::Running => hollow(canvas, at, 10.0, t.role(Role::Accent), t),
        Knot::Failed => square(canvas, at, 8.0, t.role(Role::Danger)),
        Knot::Unrun => hollow(canvas, at, 8.0, t.role(Role::Text3), t),
        Knot::Warning => hollow(canvas, at, 8.0, t.role(Role::Warning), t),
        Knot::You => square(canvas, at, 12.0, t.focus()),
        Knot::Answer => square(canvas, at, 8.0, t.role(Role::Accent)),
    }
}

impl Knot {
    /// Half its height, and the room the thread leaves it.
    fn room(self) -> f64 {
        match self {
            Knot::None => 0.0,
            Knot::Small => 3.0,
            Knot::You | Knot::Running => 7.0,
            _ => 5.0,
        }
    }
}

impl Widget for Thread {
    fn name(&self) -> &'static str {
        "thread"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        if self.m.sewing && cx.theme().motion() && !cx.state::<Sewing>().ticking {
            cx.state::<Sewing>().ticking = true;
            cx.request_tick(SEW);
        }
        let height = if bc.max.height.is_finite() { bc.max.height } else { bc.min.height };
        bc.constrain(Size::new(GUTTER, height))
    }

    fn paint(&self, cx: &mut PaintCx) {
        let m = self.m;
        let theme = cx.theme();
        let sewn = if m.sewing && theme.motion() { cx.state::<Sewing>().map_or(0, |s| s.sewn) } else { TAIL };
        let (thread, at, height) = (theme.role(Role::Faint), m.at.round(), cx.size().height);
        if m.knot == Knot::None && m.above && m.below {
            stitches(cx.canvas, 0.0, height, thread);
            return;
        }
        if m.above {
            stitches(cx.canvas, 0.0, at - m.knot.room(), thread);
        }
        if m.below {
            stitches(cx.canvas, at + m.knot.room(), height, thread);
        } else if m.sewing {
            let mut y = at + m.knot.room() + GAP / 2.0;
            for _ in 0..sewn.min(TAIL) {
                cx.canvas.fill_rect(Rect::new(X - THICK / 2.0, y, X + THICK / 2.0, y + STITCH), thread);
                y += STITCH + GAP;
            }
        }
        knot(cx.canvas, m.knot, at, theme);
    }

    fn hash(&self, h: &mut PaintHasher) {
        let m = self.m;
        h.add(&(m.knot, m.above, m.below, m.sewing)).f64(m.at);
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if !matches!(event, Event::Tick) {
            return Status::Ignored;
        }
        let on = self.m.sewing && cx.theme().motion();
        let s = cx.state::<Sewing>();
        s.ticking = on;
        if on {
            s.sewn = (s.sewn + 1) % (TAIL + 1);
            cx.request_tick(SEW);
            cx.invalidate();
        }
        Status::Handled
    }
}
