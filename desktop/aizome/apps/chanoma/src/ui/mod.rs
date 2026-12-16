//! What Chanoma draws: every screen is a 1920 × 1080 design scaled to fit
//! the television and centred ([`Fit`]), drawn on one canvas from a
//! [`Scene`] the program builds in `view`, in Aizome's look ([`look`]).
//!
//! Most screens wear the same header and foot. The header is the menu
//! bar's, without the bar: Aizome's mark and Chanoma's name at the left
//! (or the screen's title), and at the right what the systray would show
//! here: grown-up mode, each controller with its player and battery, the
//! time left today, and the clock as the menu bar sets it. The foot says
//! what the buttons do, drawn as the controller in hand prints them.
//!
//! **What redraws.** The scene's hash leaves out where the focus is; the
//! tiles and rows that move with it are the canvas's parts. Moving along a
//! row draws two tiles again, not the screen. Scrolling a row, opening a
//! menu or a minute turning over the clock draws it all.

pub mod home;
pub mod menu;
pub mod picker;
pub mod screens;
pub mod settings;
pub mod signin;

// The keyboard, the PIN pad and the look are the login screen's too.
pub use aizome_sofa::{Fit, H, W, keyboard, look, pinpad};

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;

use aizome_kit::Icon;
use aizome_kit::layout::{Point, Rect, Size};
use aizome_kit::sidestep_ui::{Canvas, Color, Image};
use aizome_kit::theme::{FontSpec, Role, Theme};
use aizome_media::{Cue, CueBody};

use crate::pad::{Button, Family};
use look::*;

/// Where screens start under the header.
pub const TOP: f64 = 176.0;
/// The side margin.
pub const MARGIN: f64 = 96.0;
/// The header's middle, and the foot's.
pub const HEAD_Y: f64 = 76.0;
pub const FOOT_Y: f64 = H - 64.0;

/// A controller in the header.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PadBadge {
    pub slot: usize,
    pub family: Family,
    pub battery: Option<(u8, bool)>,
    /// Whether this controller is the one currently in hand (sent the last input).
    pub active: bool,
}

/// The header and footer most screens wear.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Chrome {
    /// Aizome's mark and Chanoma's name at the left (screens with a title
    /// of their own put it there instead).
    pub brand: bool,
    pub clock: String,
    /// "45 min left" and the like.
    pub left: Option<String>,
    /// Little time left: it turns amber.
    pub short: bool,
    pub grownup: bool,
    pub pads: Vec<PadBadge>,
    /// What the buttons do here.
    pub hints: Vec<(Button, String)>,
    /// Whose buttons the hints show.
    pub family: Family,
    /// The button that says yes.
    pub ok: Button,
    /// A line along the foot (no controller, a battery running out).
    pub banner: Option<String>,
    /// Something going on, shown in the header: the folders being read.
    pub activity: Option<Activity>,
}

/// Work going on that the header shows, quietly: what it is, how far it
/// has got (with a bar where that's known) and how it's going, never how
/// long it has left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Activity {
    /// "Reading Extreme Pro".
    pub label: String,
    /// How far through, in words: "12 of 31 folders".
    pub step: String,
    /// How much so far: "4,812 files".
    pub count: String,
    /// How far through, in thousandths.
    pub progress: Option<u16>,
}

/// The header's activity's width: at least this, wider for its words
/// where the header has room.
pub const ACTIVITY_W: f64 = 480.0;

/// A count as it's read aloud: 7,549.
pub fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

impl Chrome {
    /// The hint at a design point: a click there presses its button.
    pub fn hint_at(&self, p: Point) -> Option<Button> {
        if (p.y - FOOT_Y).abs() > 40.0 {
            return None;
        }
        // The fonts are the same in every theme, so any measures them.
        let theme = Theme::night();
        let mut x = MARGIN;
        for (b, what) in &self.hints {
            let w = hint_width(&theme, self.family, *b, what);
            if p.x >= x - 20.0 && p.x < x + w + 20.0 {
                return Some(*b);
            }
            x += w + HINT_GAP;
        }
        None
    }
}

/// What's over a screen.
#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Overlay {
    Pin(pinpad::Pad),
    Menu(menu::Menu),
    /// A note that goes by itself ("5 minutes left").
    Toast(String, Note),
    /// A film's bar: what plays and how far through (thousandths).
    Bar(String, u16),
    /// The bar the pointer brings down over a page, a game or a film:
    /// the way home for a mouse.
    Top(TopBar),
    /// Chanoma's keyboard over a page.
    Keyboard(keyboard::Keyboard),
}

/// A screen.
#[derive(Clone, Debug, PartialEq, Hash)]
pub enum View {
    Home(home::Home),
    Grid(home::Grid),
    Settings(settings::Page),
    /// Choosing a folder.
    Picker(picker::Picker),
    /// Signing in with the computer's account (the keyboard an overlay).
    SignIn(signin::SignIn),
    Message(screens::Message),
    /// Nothing but the overlay, over a picture (a game, a film, a page).
    Clear,
    /// The screensaver (`app::saver`).
    Saver(Saver),
}

/// The screensaver: the time and Chanoma's mark, small and quiet on
/// black, in another place each minute.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Saver {
    pub clock: String,
    /// Which place it's in (the minutes it has shown).
    pub place: u32,
}

impl Saver {
    /// The middle of its place: anywhere on the screen but its edges.
    pub fn at(&self) -> Point {
        let h = u64::from(self.place).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let (fx, fy) = (((h >> 16) % 1000) as f64 / 999.0, ((h >> 40) % 1000) as f64 / 999.0);
        let (mx, my) = (300.0, 200.0);
        Point::new(mx + fx * (W - 2.0 * mx), my + fy * (H - 2.0 * my))
    }

    fn paint(&self, c: &mut Canvas, theme: &Theme) {
        let at = self.at();
        mark(c, theme, Point::new(at.x - 24.0, at.y - 70.0), 12.0);
        text_centred(c, theme, &self.clock, Point::new(at.x, at.y + 40.0), font(HEADLINE, MEDIUM), theme.text3());
    }
}

/// Where the controller is on the screen: left out of the scene's hash.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Focus {
    pub row: usize,
    pub col: usize,
}

/// What the canvas draws.
#[derive(Clone)]
pub struct Scene {
    pub view: View,
    pub chrome: Option<Chrome>,
    pub overlay: Option<Overlay>,
    pub focus: Focus,
    /// The focus in the overlay (a menu, the PIN pad).
    pub modal_focus: usize,
    pub art: Rc<HashMap<PathBuf, Image>>,
    /// Counts pictures arriving, for the hash.
    pub art_rev: u64,
    /// A film's subtitles showing.
    pub subtitles: Option<Subtitles>,
    content: u64,
}

impl Scene {
    pub fn new(
        view: View,
        chrome: Option<Chrome>,
        overlay: Option<Overlay>,
        focus: Focus,
        modal_focus: usize,
        art: Rc<HashMap<PathBuf, Image>>,
        art_rev: u64,
    ) -> Scene {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        view.hash(&mut h);
        chrome.hash(&mut h);
        overlay.hash(&mut h);
        art_rev.hash(&mut h);
        if overlay.is_some() {
            modal_focus.hash(&mut h);
        }
        // Screens whose focus isn't drawn as parts redraw with it.
        if !matches!(view, View::Home(_) | View::Grid(_) | View::Settings(_) | View::Picker(_)) {
            focus.hash(&mut h);
        }
        if let View::Settings(p) = &view {
            // The side list and the rows: which one has the focus decides
            // how both look.
            p.in_list(focus).hash(&mut h);
        }
        if let View::Picker(p) = &view {
            // The places scroll with the focus.
            p.side_first(focus).hash(&mut h);
        }
        Scene { view, chrome, overlay, focus, modal_focus, art, art_rev, subtitles: None, content: h.finish() }
    }

    /// With a film's subtitles drawn over it.
    pub fn with_subtitles(mut self, subtitles: Option<Subtitles>) -> Scene {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.content.hash(&mut h);
        subtitles.hash(&mut h);
        self.content = h.finish();
        self.subtitles = subtitles;
        self
    }

    /// The parts that move with the focus, in the window's points.
    pub fn parts(&self, size: Size) -> Vec<(Rect, u64)> {
        if self.overlay.is_some() {
            return Vec::new();
        }
        let fit = Fit::of_size(size);
        match &self.view {
            View::Home(h) => h.parts(self.focus, &fit),
            View::Grid(g) => g.parts(self.focus, &fit),
            View::Settings(p) => p.parts(self.focus, &fit),
            View::Picker(p) => p.parts(self.focus, &fit),
            _ => Vec::new(),
        }
    }

    /// What's at a window point.
    pub fn hit(&self, size: Size, p: Point) -> Option<Target> {
        let fit = Fit::of_size(size);
        let d = fit.to_design(p);
        // A click beside a menu or the pad puts it away.
        let outside = |frame: Rect| (!frame.contains(d)).then_some(Target::Outside);
        match &self.overlay {
            Some(Overlay::Pin(p)) => {
                return pinpad::hit(d, p.done, p.forgot).map(Target::Key).or_else(|| outside(pinpad::frame()));
            }
            Some(Overlay::Menu(m)) => {
                return m.hit(d, self.modal_focus).map(Target::Item).or_else(|| outside(m.frame()));
            }
            Some(Overlay::Keyboard(k)) => {
                return k.hit(d).map(Target::Key).or_else(|| outside(keyboard::Keyboard::frame()));
            }
            Some(Overlay::Top(_)) => {
                let top = fit.visible(Rect::from_origin_size(Point::ZERO, size)).y0;
                if d.y < top + TOP_BAR_H {
                    return top_home(top).contains(d).then_some(Target::Hint(Button::Guide));
                }
            }
            _ => {}
        }
        if let Some(b) = self.chrome.as_ref().and_then(|c| c.hint_at(d)) {
            return Some(Target::Hint(b));
        }
        match &self.view {
            View::Home(h) => h.hit(self.focus, d).map(|(row, col)| Target::Tile(row, col)),
            View::Grid(g) => g.tab_hit(d).map(Target::Section).or_else(|| g.hit(self.focus, d).map(Target::Item)),
            View::Settings(p) => p.hit(self.focus, d),
            View::Picker(p) => p.hit(self.focus, d),
            View::Message(m) => m.hit(d).map(Target::Item),
            View::SignIn(_) => None,
            View::Clear | View::Saver(_) => Some(Target::Picture),
        }
    }

    pub fn paint(&self, c: &mut Canvas, b: Rect, theme: &Theme) {
        let fit = Fit::new(b);
        let clear = matches!(self.view, View::Clear);
        if matches!(self.view, View::Saver(_)) {
            c.fill_rect(b, Color::BLACK);
        } else if !clear {
            backdrop(c, theme, b);
        }
        c.saved(|c| {
            fit.apply(c);
            match &self.view {
                View::Home(h) => h.paint(c, theme, self.focus, &self.art),
                View::Grid(g) => g.paint(c, theme, self.focus, &self.art),
                View::Settings(p) => p.paint(c, theme, self.focus),
                View::Picker(p) => p.paint(c, theme, self.focus),
                View::Message(m) => m.paint(c, theme, self.focus),
                View::SignIn(s) => s.paint(c, theme),
                View::Saver(s) => s.paint(c, theme),
                View::Clear => {}
            }
            if let Some(ch) = &self.chrome {
                paint_chrome(c, theme, ch);
            }
            if let Some(s) = &self.subtitles {
                // The picture's place in the design: where the window's
                // video puts it.
                let at = aizome_kit::video::fit(b.size(), Some(Size::new(s.picture.0, s.picture.1)));
                let picture = fit.visible(at + b.origin().to_vec2());
                let bar = matches!(self.overlay, Some(Overlay::Bar(..)));
                subtitles(c, theme, s, picture, fit.visible(b), bar);
            }
        });
        match &self.overlay {
            Some(o @ (Overlay::Pin(_) | Overlay::Menu(_))) => {
                // What's under it stays in sight, quietened.
                c.fill_rect(b, theme.surface().with_alpha(0.82));
                c.saved(|c| {
                    fit.apply(c);
                    match o {
                        Overlay::Pin(p) => p.paint(c, theme),
                        Overlay::Menu(m) => {
                            let (family, ok) =
                                self.chrome.as_ref().map_or((Family::Generic, Button::South), |c| (c.family, c.ok));
                            m.paint(c, theme, Focus { row: self.modal_focus, col: 0 }, family, ok)
                        }
                        Overlay::Toast(..) | Overlay::Bar(..) | Overlay::Top(_) | Overlay::Keyboard(_) => {}
                    }
                });
            }
            // The page above stays as it is: what's typed shows there too.
            Some(Overlay::Keyboard(k)) => c.saved(|c| {
                fit.apply(c);
                k.paint(c, theme);
            }),
            Some(Overlay::Toast(t, note)) => c.saved(|c| {
                fit.apply(c);
                toast(c, theme, t, *note);
            }),
            Some(Overlay::Bar(label, progress)) => c.saved(|c| {
                fit.apply(c);
                film_bar(c, theme, label, *progress);
            }),
            Some(Overlay::Top(t)) => c.saved(|c| {
                let v = fit.visible(b);
                fit.apply(c);
                top_bar(c, theme, t, v);
            }),
            None => {}
        }
    }
}

impl Hash for Scene {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.content.hash(h);
    }
}

/// What a click landed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Tile(usize, usize),
    Item(usize),
    Section(usize),
    Key(usize),
    /// A hint at the foot, as pressing its button would; the bar's Home
    /// is [`Button::Guide`]'s.
    Hint(Button),
    /// Beside a menu or the PIN pad.
    Outside,
    /// A game's or a film's picture (or a page's, under the bar).
    Picture,
}

/// A film's bar along the foot: its name and how far through, on a
/// floating panel.
pub fn film_bar(c: &mut Canvas, theme: &Theme, label: &str, progress: u16) {
    let r = Rect::new(MARGIN, H - 200.0, W - MARGIN, H - 64.0);
    floating(c, theme, r);
    let spec = font(TITLE, SEMIBOLD);
    let l = fit_text(theme, label, r.width() - 80.0, spec);
    text_mid(c, theme, &l, r.x0 + 40.0, r.y0 + 46.0, spec, theme.text());
    let track = Rect::new(r.x0 + 40.0, r.y1 - 48.0, r.x1 - 40.0, r.y1 - 36.0);
    well(c, theme, track);
    let inner = track.inset(-EDGE);
    let done =
        Rect::new(inner.x0, inner.y0, inner.x0 + inner.width() * f64::from(progress.min(1000)) / 1000.0, inner.y1);
    if done.width() >= 1.0 {
        c.fill_rect(done, theme.selection());
    }
}

/// A film's subtitles showing, and the shape of its picture, which they're
/// placed by.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitles {
    pub picture: (f64, f64),
    pub cues: Vec<Cue>,
}

impl Hash for Subtitles {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.picture.0.to_bits().hash(h);
        self.picture.1.to_bits().hash(h);
        for c in &self.cues {
            c.id.hash(h);
        }
    }
}

/// Subtitles' words, white on a dark band behind each line, whatever the
/// theme (as a television's are): in the letterbox under the picture
/// where they fit, so nothing covers it, else over its foot (its head,
/// for a cue placed there); above the film's bar while it shows. Picture
/// subtitles (a disc's) go where they were placed on the picture. `picture`
/// and `window` are in the design's points.
fn subtitles(c: &mut Canvas, theme: &Theme, s: &Subtitles, picture: Rect, window: Rect, bar: bool) {
    let size = (picture.height() * 0.045).clamp(30.0, 52.0).round();
    let line_h = (size * 1.35).round();
    let pad = (size * 0.35).round();
    let mut foot: Vec<(String, FontSpec)> = Vec::new();
    let mut head: Vec<(String, FontSpec)> = Vec::new();
    for cue in &s.cues {
        match &cue.body {
            CueBody::Text { text, italic, top } => {
                let spec = FontSpec { italic: *italic, ..font(size, MEDIUM) };
                let lines = text.lines().flat_map(|l| wrap(theme, l, picture.width() * 0.84, spec));
                let to = if *top { &mut head } else { &mut foot };
                to.extend(lines.map(|l| (l, spec)));
            }
            CueBody::Picture { rgba, w, h, x, y, frame } => {
                let Some(img) = Image::from_rgba(*w, *h, rgba) else { continue };
                if frame.0 == 0 || frame.1 == 0 {
                    continue;
                }
                let k = picture.width() / f64::from(frame.0);
                let at = Point::new(picture.x0 + f64::from(*x) * k, picture.y0 + f64::from(*y) * k);
                c.draw_image(&img, Rect::from_origin_size(at, Size::new(f64::from(*w) * k, f64::from(*h) * k)));
            }
            CueBody::Clear => {}
        }
    }
    let block = |n: usize| n as f64 * line_h;
    let lines = |c: &mut Canvas, lines: &[(String, FontSpec)], top: f64| {
        for (i, (l, spec)) in lines.iter().enumerate() {
            let w = measure(theme, l, *spec).width;
            let y = top + i as f64 * line_h;
            let x = picture.center().x;
            let band = Rect::new((x - w / 2.0 - pad).round(), y, (x + w / 2.0 + pad).round(), y + line_h);
            c.fill_rect(band, Color::BLACK.with_alpha(0.62));
            text_mid(c, theme, l, x - w / 2.0, y + line_h / 2.0, *spec, Color::WHITE);
        }
    };
    if !foot.is_empty() {
        let h = block(foot.len());
        let room = window.y1 - picture.y1;
        let mut top =
            if room >= h + size { picture.y1 + (room - h) / 2.0 } else { picture.y1 - picture.height() * 0.06 - h };
        if bar {
            // The film's bar starts 200 points from the foot.
            top = top.min(H - 220.0 - h);
        }
        lines(c, &foot, top.round());
    }
    if !head.is_empty() {
        let h = block(head.len());
        let room = picture.y0 - window.y0;
        let top = if room >= h + size { window.y0 + (room - h) / 2.0 } else { picture.y0 + picture.height() * 0.06 };
        lines(c, &head, top.round());
    }
}

/// The bar the pointer brings down: Home, what shows, and the clock.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TopBar {
    pub title: String,
    pub clock: String,
}

/// The bar's height.
pub const TOP_BAR_H: f64 = 152.0;

/// Whether a window point is in the bar's band along the top.
pub fn in_top_bar(size: Size, p: Point) -> bool {
    let fit = Fit::of_size(size);
    fit.to_design(p).y < fit.visible(Rect::from_origin_size(Point::ZERO, size)).y0 + TOP_BAR_H
}

/// The bar's Home button, the bar's top at `top`.
pub fn top_home(top: f64) -> Rect {
    Rect::new(MARGIN, top + 36.0, MARGIN + 240.0, top + 116.0)
}

/// The bar along the top of `v` (the window, in the design's points): a
/// floating panel, Home lit at its left as a default button is.
pub fn top_bar(c: &mut Canvas, theme: &Theme, t: &TopBar, v: Rect) {
    floating(c, theme, Rect::new(v.x0, v.y0, v.x1, v.y0 + TOP_BAR_H));
    let home = top_home(v.y0);
    let y = home.center().y;
    lit(c, theme, home);
    icon(c, Icon::House, Point::new(home.x0 + 52.0, y), 40.0, theme.on_selection());
    text_mid(c, theme, "Home", home.x0 + 92.0, y, font(TITLE, SEMIBOLD), theme.on_selection());
    let mut right = W - MARGIN;
    if !t.clock.is_empty() {
        right -= text_right(c, theme, &t.clock, right, y, mono(TITLE, MEDIUM), theme.text()) + 48.0;
    }
    let spec = font(TITLE, SEMIBOLD);
    let title = fit_text(theme, &t.title, right - home.x1 - 48.0, spec);
    text_mid(c, theme, &title, home.x1 + 48.0, y, spec, theme.text2());
}

/// What a note is about, for its icon and rail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Note {
    #[default]
    Time,
    GrownUp,
    Kids,
    Controller,
    /// The way back.
    Home,
    /// A page kept to its service.
    Outside,
    /// A drive that couldn't be opened.
    Drive,
    /// Television status (LG webOS LAN or HDMI-CEC).
    Tv,
}

/// A note at the top, over whatever shows: a floating panel with a rail
/// in its kind's colour, as Aizome's notifications are.
pub fn toast(c: &mut Canvas, theme: &Theme, t: &str, note: Note) {
    let spec = font(BODY, MEDIUM);
    let size = measure(theme, t, spec);
    let (glyph, color) = match note {
        Note::Time => (Icon::Hourglass, theme.role(Role::Warning)),
        Note::GrownUp => (Icon::LockOpen, theme.focus()),
        Note::Kids => (Icon::Lock, theme.role(Role::Success)),
        Note::Controller => (Icon::Gamepad2, theme.text2()),
        Note::Home => (Icon::House, theme.text2()),
        Note::Outside => (Icon::Shield, theme.text2()),
        Note::Drive => (Icon::HardDrive, theme.role(Role::Warning)),
        Note::Tv => (Icon::Tv, theme.role(Role::Accent)),
    };
    // As wide as it says, but never past the margins: a long one is cut.
    let chrome_w = RAIL + 32.0 + 36.0 + 20.0 + 40.0;
    let room = W - 2.0 * MARGIN - chrome_w;
    let t = if size.width > room { fit_text(theme, t, room, spec) } else { t.to_owned() };
    let w = (chrome_w + size.width.min(room)).ceil();
    let r = Rect::new((W / 2.0 - w / 2.0).round(), 36.0, (W / 2.0 + w / 2.0).round(), 116.0);
    floating(c, theme, r);
    c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + RAIL, r.y1), color);
    icon(c, glyph, Point::new(r.x0 + RAIL + 32.0 + 18.0, r.center().y), 36.0, color);
    text_mid(c, theme, &t, r.x0 + RAIL + 32.0 + 36.0 + 20.0, r.center().y, spec, theme.text());
}

/// A screen's title where Home has its name, and a note after it (how
/// many, or what's going on), both kept short of the header's right side.
pub fn head_title(c: &mut Canvas, theme: &Theme, title: &str, note: &str) {
    let room = W - MARGIN - HEAD_RIGHT - MARGIN;
    let spec = font(HEADLINE - 4.0, BOLD);
    let title = fit_text(theme, title, room, spec);
    let w = text_mid(c, theme, &title, MARGIN, HEAD_Y, spec, theme.text());
    let left = room - w - 24.0;
    if !note.is_empty() && left > 80.0 {
        let spec = font(SMALL + 2.0, REGULAR);
        text_mid(c, theme, &fit_text(theme, note, left, spec), MARGIN + w + 24.0, HEAD_Y + 3.0, spec, theme.text3());
    }
}

/// What the header's right side may take: the clock, four controllers,
/// the time left and grown-up mode.
pub const HEAD_RIGHT: f64 = 760.0;

/// The width the header's activity takes for its icon, its label and
/// its step whole.
fn activity_width(theme: &Theme, a: &Activity) -> f64 {
    let step = if a.step.is_empty() { 0.0 } else { measure(theme, &a.step, mono(CAPTION, REGULAR)).width + 16.0 };
    52.0 + measure(theme, &a.label, font(SMALL, MEDIUM)).width.ceil() + step.ceil()
}

/// The header's activity, `width` wide, its right edge at `right`.
fn paint_activity(c: &mut Canvas, theme: &Theme, a: &Activity, right: f64, width: f64) {
    let r = Rect::new(right - width, HEAD_Y - 30.0, right, HEAD_Y + 30.0);
    let accent = theme.role(Role::Accent);
    icon(c, Icon::FolderSearch, Point::new(r.x0 + 18.0, HEAD_Y), 32.0, theme.text2());
    let x = r.x0 + 52.0;
    let small = mono(CAPTION, REGULAR);
    // What it is, and how far through (at the right, the same line).
    let (top, below) = (HEAD_Y - 13.0, HEAD_Y + 17.0);
    let step = if a.step.is_empty() { 0.0 } else { text_right(c, theme, &a.step, r.x1, top, small, theme.text3()) };
    let spec = font(SMALL, MEDIUM);
    let label = fit_text(theme, &a.label, r.x1 - x - step - 16.0, spec);
    text_mid(c, theme, &label, x, top, spec, theme.text2());
    // The bar, then how much so far: its growing says how fast it goes.
    let count =
        if a.count.is_empty() { 0.0 } else { text_right(c, theme, &a.count, r.x1, below, small, theme.text3()) };
    let track = Rect::new(x, below - 4.0, r.x1 - count - if count > 0.0 { 16.0 } else { 0.0 }, below + 4.0);
    c.fill_rect(track, theme.sunk());
    if let Some(p) = a.progress {
        let done = Rect::new(track.x0, track.y0, track.x0 + track.width() * f64::from(p.min(1000)) / 1000.0, track.y1);
        if done.width() >= 1.0 {
            c.fill_rect(done, accent);
        }
    }
}

/// The header (Chanoma's name; grown-up mode, the controllers, the time
/// left and the clock) and the hints along the foot.
pub fn paint_chrome(c: &mut Canvas, theme: &Theme, ch: &Chrome) {
    // Where the left side ends: the name, or a screen's own title.
    let mut left_end = MARGIN + W - 2.0 * MARGIN - HEAD_RIGHT;
    if ch.brand {
        mark(c, theme, Point::new(MARGIN, HEAD_Y - 18.0), 9.0);
        left_end =
            MARGIN + 54.0 + text_mid(c, theme, "Chanoma", MARGIN + 54.0, HEAD_Y, font(TITLE, BOLD), theme.text());
    }
    let mut right = W - MARGIN;
    if !ch.clock.is_empty() {
        right -= text_right(c, theme, &ch.clock, right, HEAD_Y, mono(TITLE, MEDIUM), theme.text()) + 48.0;
    }
    if let Some(left) = &ch.left {
        let color = if ch.short { theme.role(Role::Warning) } else { theme.text2() };
        let w = text_right(c, theme, left, right, HEAD_Y, font(SMALL + 2.0, MEDIUM), color);
        icon(c, Icon::Hourglass, Point::new(right - w - 26.0, HEAD_Y), 30.0, color);
        right -= w + 44.0 + 48.0;
    }
    for p in ch.pads.iter().rev() {
        let bat_w = if p.battery.is_some() { 32.0 + 10.0 } else { 0.0 };
        let num = format!("{}", p.slot + 1);
        let num_spec = mono(SMALL, if p.active { BOLD } else { MEDIUM });
        let num_w = measure(theme, &num, num_spec).width;
        let pad_w = 36.0 + 8.0 + num_w + bat_w;
        let pad_x = if p.active { 12.0 } else { 0.0 };
        let inner_right = right - pad_x;
        let left_edge = (inner_right - pad_w - pad_x).round();
        if p.active {
            let r = Rect::new(left_edge, HEAD_Y - 26.0, right.round(), HEAD_Y + 26.0);
            face(c, theme, r, theme.raised(), theme.focus());
        }
        let mut x = inner_right;
        if let Some((pct, charging)) = p.battery {
            let (glyph, color) = battery(theme, pct, charging);
            icon(c, glyph, Point::new(x - 16.0, HEAD_Y), 32.0, color);
            x -= 32.0 + 10.0;
        }
        let ink = if p.active { theme.text() } else { theme.text2() };
        x -= text_right(c, theme, &num, x, HEAD_Y, num_spec, ink) + 8.0;
        icon(
            c,
            Icon::Gamepad2,
            Point::new(x - 18.0, HEAD_Y),
            36.0,
            if p.active { theme.focus() } else { theme.text2() },
        );
        right = left_edge - 28.0;
    }
    if ch.grownup {
        right = chip(c, theme, "Grown-up", right - 16.0, HEAD_Y, 18.0).x0;
    }
    // Before the right side, where it leaves room after the left's.
    let room = right - 40.0 - (left_end + 48.0);
    if let Some(a) = &ch.activity
        && room >= ACTIVITY_W
    {
        paint_activity(c, theme, a, right - 40.0, activity_width(theme, a).clamp(ACTIVITY_W, room));
    }
    let mut x = MARGIN;
    for (b, what) in &ch.hints {
        x = hint(c, theme, ch.family, *b, what, x, FOOT_Y);
    }
    // At the right of the foot, cut short of the hints.
    if let Some(b) = &ch.banner {
        let spec = font(SMALL + 2.0, MEDIUM);
        let b = fit_text(theme, b, W - MARGIN - x - HINT_GAP - 48.0, spec);
        if !b.is_empty() {
            let w = text_right(c, theme, &b, W - MARGIN, FOOT_Y, spec, theme.text());
            icon(c, Icon::Gamepad2, Point::new(W - MARGIN - w - 30.0, FOOT_Y), 36.0, theme.role(Role::Warning));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_by_thousands() {
        let said: Vec<String> = [0, 999, 1000, 7549, 1_234_567].into_iter().map(grouped).collect();
        assert_eq!(said, ["0", "999", "1,000", "7,549", "1,234,567"]);
    }

    fn scene(overlay: Option<Overlay>, hints: Vec<(Button, String)>) -> Scene {
        let chrome = Chrome { hints, family: Family::Xbox, ..Chrome::default() };
        Scene::new(View::Clear, Some(chrome), overlay, Focus::default(), 0, Rc::new(HashMap::new()), 0)
    }

    #[test]
    fn a_click_finds_the_way_home_whatever_shows() {
        let size = Size::new(W, H);
        // The hints along the foot are buttons.
        let s = scene(None, vec![(Button::South, "Choose".into()), (Button::East, "Back".into())]);
        assert_eq!(s.hit(size, Point::new(MARGIN + 10.0, FOOT_Y)), Some(Target::Hint(Button::South)));
        let back = MARGIN + hint_width(&Theme::night(), Family::Xbox, Button::South, "Choose") + HINT_GAP + 10.0;
        assert_eq!(s.hit(size, Point::new(back, FOOT_Y)), Some(Target::Hint(Button::East)));
        assert_eq!(s.hit(size, Point::new(back, FOOT_Y - 120.0)), Some(Target::Picture), "over a picture");
        // The bar's Home, at the window's top however the design sits in it.
        let top = TopBar { title: "Netflix".into(), clock: "17:00".into() };
        let bar = scene(Some(Overlay::Top(top)), Vec::new());
        assert_eq!(bar.hit(size, Point::new(200.0, 76.0)), Some(Target::Hint(Button::Guide)));
        assert_eq!(bar.hit(size, Point::new(1200.0, 76.0)), None, "the rest of the bar");
        assert_eq!(bar.hit(size, Point::new(1200.0, 600.0)), Some(Target::Picture), "under it");
        // A 16:10 window: the design sits 60 points down, the bar doesn't.
        let tall = Size::new(1920.0, 1200.0);
        assert_eq!(bar.hit(tall, Point::new(200.0, 76.0)), Some(Target::Hint(Button::Guide)));
        assert!(in_top_bar(tall, Point::new(500.0, 140.0)) && !in_top_bar(tall, Point::new(500.0, 400.0)));
        // Beside a menu puts it away; on it, not.
        let menu = menu::Menu::new("Netflix", &["Keep watching", "Go home"]);
        let frame = menu.frame();
        let m = scene(Some(Overlay::Menu(menu)), Vec::new());
        assert_eq!(m.hit(size, Point::new(40.0, 540.0)), Some(Target::Outside));
        assert_ne!(m.hit(size, Point::new(frame.center().x, frame.y0 + 10.0)), Some(Target::Outside));
    }
}
