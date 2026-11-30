//! Pictures of the Deskbar's sizes and its move and resize controls, over
//! a wallpaper, cropped to it: for choosing between designs, not checked.
//!
//! `DESKBAR_DESIGNS=<folder> DESKBAR_WALLPAPER=<image> cargo test -p
//! aizome-shell --test deskbar_designs -- --ignored`

mod common;

use aizome_config::DeskbarSide;
use aizome_kit::prelude::*;
use aizome_shell::deskbar::DeskbarMsg;
use aizome_shell::shell::{Msg, Shell};
use common::*;
use std::path::PathBuf;

type H = aizome_kit::testing::Harness<Shell>;

fn place(h: &mut H, side: DeskbarSide, width: f64) {
    let mut d = h.program().settings.deskbar_settings();
    d.side = side;
    d.width = width;
    d.collapsed = false;
    h.program_mut().settings.set_shell_section("deskbar", &d);
    h.send(Msg::SettingsChanged);
}

fn scene_with(day: bool, side: DeskbarSide, width: f64) -> H {
    let mut h = scene(day);
    with_mail_and_shelf(&mut h);
    {
        let s = h.program_mut();
        if let Some(w) = std::env::var_os("DESKBAR_WALLPAPER") {
            let w = w.to_string_lossy().into_owned();
            s.settings.appearance.wallpaper_day = Some(w.clone());
            s.settings.appearance.wallpaper_night = Some(w);
        }
        s.theme_day = day;
        s.load_wallpapers();
        s.banner = None;
        s.banner_queue.clear();
    }
    place(&mut h, side, width);
    h.send(Msg::Nothing);
    h
}

/// The Deskbar's top left on the screen.
fn deskbar_at(h: &H) -> (WindowKey, Point, Size) {
    let db = window_titled(h, "Deskbar");
    let m = h.program().deskbar_model();
    let size = aizome_shell::deskbar::size(&m);
    let x = match m.side {
        DeskbarSide::Left => 0.0,
        DeskbarSide::Right => W - size.width,
    };
    (db, Point::new(x, 24.0), size)
}

/// The screen: wallpaper, bar, Deskbar, and a popup of the Deskbar's.
fn screen(h: &mut H, popup: Option<(u32, Rect)>) -> (u32, u32, Vec<u8>) {
    let desk = window_titled(h, "Desktop");
    let bar = window_titled(h, "Menu bar");
    let (db, at, size) = deskbar_at(h);
    h.resize(db, size);
    let (w, hh, mut px) = compose(h, &[(desk, Point::ZERO), (bar, Point::ZERO), (db, at)], Size::new(W, H), 2.0);
    if let Some((menu, r)) = popup {
        let img = h.render_popup(menu, 2.0);
        over(&mut px, w, &img, Point::new(at.x + r.x0, at.y + r.y0));
    }
    (w, hh, px)
}

/// Lay a popup's picture (premultiplied) over `px` at `at` (points, 2×).
fn over(px: &mut [u8], width: u32, img: &aizome_kit::Image, at: Point) {
    let (w, hh) = img.pixel_size();
    let src = img.to_premultiplied_rgba8().expect("pixels");
    let (ox, oy) = ((at.x * 2.0) as u32, (at.y * 2.0) as u32);
    for y in 0..hh {
        for x in 0..w {
            let (dx, dy) = (ox + x, oy + y);
            if dx >= width || (dy * width + dx) as usize * 4 >= px.len() {
                continue;
            }
            let s = ((y * w + x) * 4) as usize;
            let d = ((dy * width + dx) * 4) as usize;
            let a = src[s + 3] as u32;
            for c in 0..3 {
                px[d + c] = (src[s + c] as u32 + px[d + c] as u32 * (255 - a) / 255).min(255) as u8;
            }
        }
    }
}

/// Save the part of the screen `r` (points) shows.
fn save(name: &str, (w, _, px): &(u32, u32, Vec<u8>), r: Rect) {
    let dir = PathBuf::from(std::env::var_os("DESKBAR_DESIGNS").unwrap_or_else(|| shots().into_os_string()));
    std::fs::create_dir_all(&dir).unwrap();
    let (x0, y0) = ((r.x0 * 2.0) as u32, (r.y0 * 2.0) as u32);
    let (cw, ch) = (((r.x1 - r.x0) * 2.0) as u32, ((r.y1 - r.y0) * 2.0) as u32);
    let mut out = Vec::with_capacity((cw * ch * 4) as usize);
    for y in y0..y0 + ch {
        let s = ((y * w + x0) * 4) as usize;
        out.extend_from_slice(&px[s..s + (cw * 4) as usize]);
    }
    aizome_kit::testing::write_png(&dir.join(name), cw, ch, &out).unwrap();
}

/// The crop around the Deskbar: `extra` points beside it, and the bar.
fn around(h: &H, extra: f64) -> Rect {
    let (_, at, size) = deskbar_at(h);
    let bottom = (at.y + size.height + 24.0).min(H);
    match h.program().deskbar_model().side {
        DeskbarSide::Left => Rect::new(0.0, 0.0, size.width + extra, bottom),
        DeskbarSide::Right => Rect::new(W - size.width - extra, 0.0, W, bottom),
    }
}

#[test]
#[ignore]
fn pictures_of_the_deskbar_designs() {
    for day in [false, true] {
        let t = if day { "day" } else { "night" };
        for (name, width) in
            [("1-full-300", 300.0), ("2-standard-232", 232.0), ("3-slim-150", 150.0), ("4-rail-48", 48.0)]
        {
            let mut h = scene_with(day, DeskbarSide::Left, width);
            let shot = screen(&mut h, None);
            save(&format!("{name}-left-{t}.png"), &shot, around(&h, 260.0));
        }
        let mut h = scene_with(day, DeskbarSide::Right, 48.0);
        let shot = screen(&mut h, None);
        save(&format!("5-rail-48-right-{t}.png"), &shot, around(&h, 260.0));
    }

    // The controls, at night: the grip under the pointer, the edge under it,
    // the grip's menu.
    let mut h = scene_with(false, DeskbarSide::Left, 232.0);
    let (db, _, size) = deskbar_at(&h);
    h.resize(db, size);
    h.move_to(db, Point::new(116.0, 5.0));
    let shot = screen(&mut h, None);
    save("6-control-grip-hover.png", &shot, around(&h, 200.0));
    h.move_to(db, Point::new(232.0 - 2.0, 120.0));
    let shot = screen(&mut h, None);
    save("7-control-edge-hover.png", &shot, around(&h, 200.0));
    h.move_to(db, Point::new(116.0, 5.0));
    h.send(Msg::Deskbar(DeskbarMsg::PlaceMenu(Point::new(116.0, 8.0))));
    let popup = h.popups(db).first().copied();
    assert!(popup.is_some(), "the grip's menu opened");
    let shot = screen(&mut h, popup);
    save("8-control-menu.png", &shot, around(&h, 260.0));

    // Dragging the edge in: Standard, then past Slim to the Rail.
    let mut h = scene_with(false, DeskbarSide::Left, 232.0);
    let (db, _, size) = deskbar_at(&h);
    h.resize(db, size);
    h.send(Msg::Deskbar(DeskbarMsg::Edge(aizome_shell::widgets::drawn::DragPhase::Start(Point::new(230.0, 100.0)))));
    h.send(Msg::Deskbar(DeskbarMsg::Edge(aizome_shell::widgets::drawn::DragPhase::End(Point::new(70.0, 100.0)))));
    assert_eq!(h.program().deskbar_model().width, aizome_shell::deskbar::RAIL_WIDTH, "snapped to the Rail");
    // And the grip let go on the right half moves it there.
    h.send(Msg::Deskbar(DeskbarMsg::Grip(aizome_shell::widgets::drawn::DragPhase::Start(Point::new(24.0, 5.0)))));
    h.send(Msg::Deskbar(DeskbarMsg::Grip(aizome_shell::widgets::drawn::DragPhase::End(Point::new(1000.0, 5.0)))));
    assert_eq!(h.program().deskbar_model().side, DeskbarSide::Right);
}

/// The grip dragged, at night and by day: over the Deskbar's own half
/// (the other edge outlined, dashed), then over the other half (lit, the
/// Deskbar fading); and at the Rail's width.
#[test]
#[ignore]
fn pictures_of_the_grip_drag() {
    use aizome_shell::widgets::drawn::DragPhase::{Move, Start};
    for day in [false, true] {
        let t = if day { "day" } else { "night" };
        for (name, width) in [("standard", 232.0), ("rail", 48.0)] {
            let mut h = scene_with(day, DeskbarSide::Right, width);
            let (db, at, size) = deskbar_at(&h);
            h.resize(db, size);
            h.send(Msg::Deskbar(DeskbarMsg::Grip(Start(Point::new(size.width / 2.0, 5.0)))));
            for (step, x) in [("1-held", -200.0), ("2-leaving", -900.0)] {
                h.send(Msg::Deskbar(DeskbarMsg::Grip(Move(Point::new(x, 5.0)))));
                let landing = window_titled(&h, "Deskbar destination");
                h.resize(
                    landing,
                    h.platform.windows.values().find(|w| w.title == "Deskbar destination").unwrap().spec.size,
                );
                let desk = window_titled(&h, "Desktop");
                let bar = window_titled(&h, "Menu bar");
                let shot = compose(
                    &mut h,
                    &[(desk, Point::ZERO), (bar, Point::ZERO), (db, at), (landing, Point::new(0.0, 24.0))],
                    Size::new(W, H),
                    2.0,
                );
                save(&format!("9-grip-drag-{name}-{step}-{t}.png"), &shot, Rect::new(0.0, 0.0, W, H));
            }
        }
    }
}

/// An app dragged along the Deskbar, at night and by day: lifted where it
/// was (the gap dashed under it), half over the next groups (they've
/// parted, the gap lit), and off the Deskbar's side (the gap back where it
/// came from, the picture veiled); and lifted on the Rail.
#[test]
#[ignore]
fn pictures_of_the_app_drag() {
    use aizome_kit::sidestep_ui::PointerButton;
    for day in [false, true] {
        let t = if day { "day" } else { "night" };
        for (name, width) in [("standard", 232.0), ("rail", 48.0)] {
            let mut h = scene_with(day, DeskbarSide::Right, width);
            let still = aizome_kit::Appearance { reduced_motion: true, ..appearance(day) };
            h.set_appearance(still);
            let (db, _, size) = deskbar_at(&h);
            h.resize(db, size);
            let from = h.find(db, "Foot").expect("Foot's row").center();
            h.enter(db, from);
            h.press(db, from, PointerButton::Left, 1);
            for (step, at) in [
                ("1-lifted", from + Vec2::new(0.0, 8.0)),
                ("2-parted", from + Vec2::new(0.0, 62.0)),
                ("3-off-the-side", Point::new(-120.0, from.y + 62.0)),
            ] {
                h.move_to(db, at);
                let shot = screen(&mut h, None);
                save(&format!("10-app-drag-{name}-{step}-{t}.png"), &shot, around(&h, 140.0));
            }
            h.release(db, Point::new(-120.0, from.y + 62.0), PointerButton::Left);
        }
    }
}

/// A drag of Editor down past Foot and Hako and let go, with the effects
/// at Full (120 ms eases): a frame every few milliseconds of real time,
/// each named by its time from the press, for an animation.
/// `DESKBAR_FRAMES=<folder>` says where.
#[test]
#[ignore]
fn frames_of_the_app_drag() {
    use aizome_kit::sidestep_ui::PointerButton;
    use std::time::{Duration, Instant};
    let Some(dir) = std::env::var_os("DESKBAR_FRAMES").map(PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let mut h = scene_with(false, DeskbarSide::Right, 232.0);
    let full = aizome_kit::Appearance { effects: aizome_theme::Effects::Full, ..appearance(false) };
    h.set_appearance(full);
    let (db, at, size) = deskbar_at(&h);
    h.resize(db, size);
    // What's behind the Deskbar, drawn once, and the part of the screen the
    // frames show (2×).
    let desk = window_titled(&h, "Desktop");
    let bar = window_titled(&h, "Menu bar");
    let (sw, _, screen) = compose(&mut h, &[(desk, Point::ZERO), (bar, Point::ZERO)], Size::new(W, H), 2.0);
    let (x0, cw, ch) = (((at.x - 40.0) * 2.0) as u32, ((W - at.x + 40.0) * 2.0) as u32, ((at.y + 330.0) * 2.0) as u32);
    let behind: Vec<u8> = (0..ch)
        .flat_map(|y| {
            screen[((y * sw + x0) * 4) as usize..][..(cw * 4) as usize].chunks(4).flat_map(|p| [p[0], p[1], p[2]])
        })
        .collect();
    let start = Instant::now();
    let frame = |h: &mut H| {
        // The ticks come; the glide eases by real time, so each frame is
        // named by its time.
        h.advance(Duration::from_millis(8));
        let ms = start.elapsed().as_millis();
        let (dw, dh, px) = h.render_rgba(db, 2.0);
        let mut out = behind.clone();
        let ox = (at.x * 2.0) as u32 - x0;
        for y in 0..dh.min(ch.saturating_sub((at.y * 2.0) as u32)) {
            for x in 0..dw.min(cw - ox) {
                let s = &px[((y * dw + x) * 4) as usize..][..4];
                let d = &mut out[(((y + (at.y * 2.0) as u32) * cw + ox + x) * 3) as usize..][..3];
                let a = u32::from(s[3]);
                for i in 0..3 {
                    d[i] = ((u32::from(s[i]) * a + u32::from(d[i]) * (255 - a)) / 255) as u8;
                }
            }
        }
        // Uncompressed (PPM), to keep up with the eases.
        let mut file = format!("P6\n{cw} {ch}\n255\n").into_bytes();
        file.extend_from_slice(&out);
        std::fs::write(dir.join(format!("{ms:05}.ppm")), file).unwrap();
    };
    let from = h.find(db, "Editor").expect("Editor's row").center();
    h.enter(db, from);
    frame(&mut h);
    h.press(db, from, PointerButton::Left, 1);
    // Down past Foot and Hako, 2pt every 16 ms, then a moment held.
    for dy in (0..=150).step_by(2) {
        let step = Instant::now();
        h.move_to(db, from + Vec2::new(0.0, dy as f64));
        while step.elapsed() < Duration::from_millis(16) {
            frame(&mut h);
        }
    }
    let held = Instant::now();
    while held.elapsed() < Duration::from_millis(250) {
        frame(&mut h);
    }
    h.release(db, from + Vec2::new(0.0, 150.0), PointerButton::Left);
    let settled = Instant::now();
    while settled.elapsed() < Duration::from_millis(400) {
        frame(&mut h);
    }
}
