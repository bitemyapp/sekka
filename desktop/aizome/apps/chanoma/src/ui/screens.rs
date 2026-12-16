//! Screens that say one thing (time's up, bedtime, the welcome, a game
//! starting, pairing a controller, setting its buttons up), laid out as
//! Aizome's lock screen is: one picture, a line, a few quieter words under
//! it, and buttons.

use aizome_kit::Icon;
use aizome_kit::layout::{Point, Rect};
use aizome_kit::sidestep_ui::kurbo::{BezPath, Circle};
use aizome_kit::sidestep_ui::{Canvas, LineCap, StrokeStyle};
use aizome_kit::theme::{Role, Theme};

use super::look::*;
use super::{Focus, H, W};
use crate::pad::{Button, Family};

/// The picture at the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Art {
    /// Bedtime.
    Moon,
    /// Time's up.
    Hourglass,
    /// Turn a controller on; pair one.
    Controller,
    /// The welcome: Aizome's mark.
    Mark,
    /// Something is starting.
    Waiting,
    /// Something went wrong.
    Oops,
    /// Updating the system.
    Update,
    /// Update completed.
    Done,
    /// Restart needed to finish updating.
    Restart,
    /// Press this button (setting a controller's buttons up): drawn as
    /// the controller's family prints it.
    Press(Button, Family),
}

/// A horizontal progress bar shown on full-screen status screens (system updates).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProgressBar {
    /// Filled fraction in thousandths (`0..=1000`), or `None` when unknown.
    pub permille: Option<u16>,
    /// Secondary line below the bar (e.g. download/build summary).
    pub summary: String,
}

/// A circular idle countdown shown below the prompt (button remapping's
/// hands-off bail-out timer).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Countdown {
    /// Fraction of time remaining, in thousandths (`0..=1000`).
    pub permille: u16,
    /// Whole seconds remaining (rounded up), drawn inside the circle.
    pub seconds: u8,
    /// Plain-language explanation beside the circle.
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Message {
    pub art: Art,
    pub title: String,
    pub body: String,
    /// A list under the words (controllers found, …).
    pub lines: Vec<String>,
    /// Optional circular countdown ring and explanation.
    pub countdown: Option<Countdown>,
    /// Optional horizontal progress bar and summary line.
    pub progress: Option<ProgressBar>,
    pub actions: Vec<String>,
}

const ART_Y: f64 = 300.0;
const TITLE_Y: f64 = 450.0;
const BODY_TOP: f64 = 494.0;
const BODY_W: f64 = 1080.0;
const LINE_H: f64 = 50.0;
const COUNTDOWN_H: f64 = 104.0;
const COUNTDOWN_R: f64 = 34.0;
const PROGRESS_H: f64 = 96.0;
const PROGRESS_W: f64 = 760.0;

impl Message {
    pub fn new(art: Art, title: impl Into<String>, body: impl Into<String>) -> Message {
        Message {
            art,
            title: title.into(),
            body: body.into(),
            lines: Vec::new(),
            countdown: None,
            progress: None,
            actions: Vec::new(),
        }
    }

    pub fn actions(mut self, a: &[&str]) -> Message {
        self.actions = a.iter().map(|s| (*s).to_owned()).collect();
        self
    }

    /// Where the words, list, progress bar and countdown end: the words' lines
    /// estimated generously (a hit test has no fonts to measure with).
    fn body_bottom(&self) -> f64 {
        let lines = if self.body.is_empty() { 0.0 } else { (self.body.chars().count() as f64 / 64.0).ceil() };
        let cd = if self.countdown.is_some() { COUNTDOWN_H } else { 0.0 };
        let pb = if self.progress.is_some() { PROGRESS_H } else { 0.0 };
        BODY_TOP + 42.0 * lines + LINE_H * self.lines.len().min(6) as f64 + cd + pb
    }

    fn action_rect(&self, i: usize) -> Rect {
        let n = self.actions.len().max(1) as f64;
        let w = 440.0;
        let gap = 32.0;
        let total = n * w + (n - 1.0) * gap;
        let x = (W / 2.0 - total / 2.0 + i as f64 * (w + gap)).round();
        let y = (self.body_bottom() + 64.0).min(H - 230.0).round();
        Rect::new(x, y, x + w, y + 88.0)
    }

    pub fn hit(&self, p: Point) -> Option<usize> {
        (0..self.actions.len()).find(|i| self.action_rect(*i).contains(p))
    }

    pub fn paint(&self, c: &mut Canvas, theme: &Theme, focus: Focus) {
        let at = Point::new(W / 2.0, ART_Y);
        match self.art {
            Art::Moon => icon(c, Icon::Moon, at, 120.0, theme.text2()),
            Art::Hourglass => icon(c, Icon::Hourglass, at, 120.0, theme.role(Role::Warning)),
            Art::Controller => icon(c, Icon::Gamepad2, at, 136.0, theme.text2()),
            Art::Mark => mark(c, theme, Point::new(at.x - 48.0, at.y - 48.0), 24.0),
            Art::Waiting => {
                // Three squares, still: Aizome doesn't spin.
                for i in 0..3 {
                    let x = at.x + (f64::from(i) - 1.0) * 40.0;
                    c.fill_rect(Rect::from_center_size(Point::new(x, at.y), (14.0, 14.0)), theme.text3());
                }
            }
            Art::Oops => icon(c, Icon::TriangleAlert, at, 120.0, theme.role(Role::Danger)),
            Art::Update => icon(c, Icon::Download, at, 120.0, theme.focus()),
            Art::Done => icon(c, Icon::CircleCheck, at, 120.0, theme.role(Role::Success)),
            Art::Restart => icon(c, Icon::RotateCw, at, 120.0, theme.role(Role::Warning)),
            Art::Press(b, family) => button_glyph(c, theme, family, b, at, 80.0),
        }
        let title = fit_text(theme, &self.title, W - 2.0 * 160.0, font(HEADLINE + 8.0, BOLD));
        text_centred(c, theme, &title, Point::new(W / 2.0, TITLE_Y), font(HEADLINE + 8.0, BOLD), theme.text());
        let mut y =
            paragraph(c, theme, &self.body, W / 2.0, BODY_TOP, BODY_W, font(BODY + 2.0, REGULAR), theme.text2());
        if let Some(pb) = &self.progress {
            let bar_y = y + 20.0;
            let bar_x = (W - PROGRESS_W) / 2.0;
            let track = Rect::new(bar_x, bar_y, bar_x + PROGRESS_W, bar_y + 18.0);
            well(c, theme, track);
            if let Some(permille) = pb.permille {
                let frac = (f64::from(permille.min(1000)) / 1000.0).clamp(0.0, 1.0);
                let fill_w = (PROGRESS_W * frac).round();
                if fill_w > 0.0 {
                    c.fill_rect(Rect::new(track.x0, track.y0, track.x0 + fill_w, track.y1), theme.focus());
                }
            } else {
                // Indeterminate: a calm centred accent bar (Aizome doesn't spin).
                let seg_w = (PROGRESS_W * 0.28).round();
                let seg_x = (W - seg_w) / 2.0;
                c.fill_rect(Rect::new(seg_x, track.y0, seg_x + seg_w, track.y1), theme.selection());
            }
            if !pb.summary.is_empty() {
                let summary = fit_text(theme, &pb.summary, BODY_W, font(SMALL + 2.0, REGULAR));
                text_centred(
                    c,
                    theme,
                    &summary,
                    Point::new(W / 2.0, bar_y + 52.0),
                    font(SMALL + 2.0, REGULAR),
                    theme.text3(),
                );
            }
            y += PROGRESS_H;
        }
        for l in self.lines.iter().take(6) {
            let line = fit_text(theme, l, BODY_W, font(BODY, MEDIUM));
            text_centred(
                c,
                theme,
                &line,
                Point::new(W / 2.0, y + LINE_H / 2.0 + 8.0),
                font(BODY, MEDIUM),
                theme.text(),
            );
            y += LINE_H;
        }
        if let Some(cd) = &self.countdown {
            let cy = y + COUNTDOWN_H / 2.0 + 8.0;
            let label_font = font(SMALL + 2.0, REGULAR);
            let label_w = measure(theme, &cd.label, label_font).width;
            let gap = 24.0;
            let total = COUNTDOWN_R * 2.0 + gap + label_w;
            let cx = W / 2.0 - total / 2.0 + COUNTDOWN_R;
            let center = Point::new(cx, cy);
            let stroke = 6.0;
            c.stroke(&Circle::new(center, COUNTDOWN_R), &StrokeStyle::new(stroke), theme.line2());
            let frac = (f64::from(cd.permille.min(1000)) / 1000.0).clamp(0.0, 1.0);
            if frac > 0.0 {
                let ink = if cd.seconds <= 2 { theme.role(Role::Warning) } else { theme.focus() };
                let steps = ((frac * 64.0).ceil() as usize).max(2);
                let sweep = frac * std::f64::consts::TAU;
                let mut arc = BezPath::new();
                for i in 0..=steps {
                    let a = -std::f64::consts::FRAC_PI_2 + sweep * (i as f64 / steps as f64);
                    let pt = Point::new(cx + COUNTDOWN_R * a.cos(), cy + COUNTDOWN_R * a.sin());
                    if i == 0 {
                        arc.move_to(pt);
                    } else {
                        arc.line_to(pt);
                    }
                }
                c.stroke(&arc, &StrokeStyle::new(stroke).with_cap(LineCap::Round), ink);
            }
            text_centred(c, theme, &cd.seconds.to_string(), center, mono(BODY, BOLD), theme.text());
            let lx = cx + COUNTDOWN_R + gap;
            text_mid(c, theme, &cd.label, lx, cy, label_font, theme.text2());
        }
        for (i, a) in self.actions.iter().enumerate() {
            button(c, theme, self.action_rect(i), a, focus.row == i);
        }
    }
}
