//! Fullscreen requests through the client's real xdg-shell lifecycle.
mod common;
use aizome_ipc::Rect;
use common::*;

#[test]
fn a_client_can_start_fullscreen_on_its_requested_output() {
    let c = Compositor::start(Options { outputs: &["1280x800@1", "1024x768@1"], ..Default::default() });
    let a = c.client(Spec::new("initial-fullscreen", 0x2255aa).fullscreen(Some(1)));
    let w = c.wait_window("initial-fullscreen");
    a.wait_seen("initial fullscreen configure", |s| s.fullscreen && s.size == (1024, 768));
    c.wait_windows("fullscreen on second display", |ws| ws[0].geometry == Rect::new(1280, 0, 1024, 768));
    let shot = c.screenshot();
    assert_px(&shot, 1280, 0, rgb(0x2255aa), "no decoration above fullscreen");
    a.send(Cmd::Fullscreen(false, None));
    a.wait_seen("leave fullscreen", |s| !s.fullscreen);
    c.wait_windows("normal frame restored", |ws| ws[0].id == w.id && ws[0].geometry.y > 0);
}

#[test]
fn a_fullscreen_window_can_change_outputs_and_restore_its_original_geometry() {
    let c = Compositor::start(Options { outputs: &["1280x800@1", "1024x768@1"], ..Default::default() });
    let a = c.client(Spec::new("move-fullscreen", 0x2255aa));
    let w = c.wait_window("move-fullscreen");
    a.send(Cmd::Fullscreen(true, Some(1)));
    a.wait_seen("fullscreen on second output", |s| s.fullscreen && s.size == (1024, 768));
    c.wait_windows("second output", |ws| ws[0].geometry.x == 1280);
    a.send(Cmd::Fullscreen(true, Some(0)));
    a.wait_seen("fullscreen on first output", |s| s.fullscreen && s.size == (1280, 800));
    c.wait_windows("first output", |ws| ws[0].geometry == Rect::new(0, 0, 1280, 800));
    a.send(Cmd::Fullscreen(false, None));
    a.wait_seen("restored client size", |s| !s.fullscreen && s.size == (w.geometry.w, w.geometry.h));
    c.wait_windows("restored geometry", |ws| ws[0].geometry == w.geometry);
}

#[test]
fn recovery_declines_fullscreen_consistently_before_and_after_mapping() {
    let c = Compositor::start(Options {
        outputs: &["1280x800@1", "1024x768@1"],
        logic: Some(std::path::Path::new("/nonexistent/libaizome_comp_logic.so")),
        ..Default::default()
    });
    let a = c.client(Spec::new("fullscreen-without-logic", 0x2255aa).fullscreen(Some(1)));
    let w = c.wait_window("fullscreen-without-logic");
    let initial = a.seen();
    assert!(!initial.fullscreen, "recovery cannot grant fullscreen: {initial:?}");
    assert_eq!((w.geometry.w, w.geometry.h), (400, 300), "normal client size in recovery");
    let configures = initial.configures;
    a.send(Cmd::Fullscreen(true, Some(1)));
    let after = a.wait_seen("recovery acknowledges the mapped request", |s| s.configures > configures);
    assert!(!after.fullscreen);
    assert_eq!(c.windows()[0].geometry, w.geometry);
}

#[test]
fn redundant_state_requests_still_receive_configure_replies() {
    let c = Compositor::start(Options { outputs: &["1280x800@1"], ..Default::default() });

    // Pre-map unset_maximized after the initial configure must still receive a configure reply.
    let pre = c.client(Spec::new("premap-unmaximize", 0x336699).defer_mapping());
    let before = pre.wait_seen("initial pre-map configure", |s| s.configures > 0).configures;
    pre.send(Cmd::Maximize(false));
    pre.wait_seen("pre-map unset_maximized configure reply", |s| s.configures > before);
    drop(pre);

    // Mapped window: redundant unset_fullscreen and unset_maximized on a free window.
    let a = c.client(Spec::new("redundant-states", 0x2255aa));
    let _w = c.wait_window("redundant-states");
    let before = a.wait_seen("mapped and activated", |s| s.activated).configures;

    a.send(Cmd::Fullscreen(false, None));
    let s = a.wait_seen("redundant unset_fullscreen on free window", |s| s.configures > before);
    assert!(!s.fullscreen && !s.maximized);

    let before = s.configures;
    a.send(Cmd::Fullscreen(false, None));
    let s = a.wait_seen("repeated redundant unset_fullscreen with unchanged size", |s| s.configures > before);
    assert!(!s.fullscreen && !s.maximized);

    let before = s.configures;
    a.send(Cmd::Maximize(false));
    let s = a.wait_seen("redundant unset_maximized on free window", |s| s.configures > before);
    assert!(!s.fullscreen && !s.maximized);

    // Maximized (Fill): redundant set_maximized must still reply.
    a.send(Cmd::Maximize(true));
    let s = a.wait_seen("entered fill", |s| s.maximized && !s.fullscreen);
    let before = s.configures;
    a.send(Cmd::Maximize(true));
    let s = a.wait_seen("redundant set_maximized while filled", |s| s.configures > before);
    assert!(s.maximized && !s.fullscreen);

    // Fullscreen: redundant set_fullscreen on the same output must still reply.
    a.send(Cmd::Fullscreen(true, Some(0)));
    let s = a.wait_seen("entered fullscreen", |s| s.fullscreen && !s.maximized);
    let before = s.configures;
    a.send(Cmd::Fullscreen(true, Some(0)));
    let s = a.wait_seen("redundant set_fullscreen on same output", |s| s.configures > before);
    assert!(s.fullscreen && !s.maximized);
}

#[test]
fn redundant_fullscreen_does_not_steal_focus() {
    let c = Compositor::start(Options { outputs: &["1280x800@1"], ..Default::default() });
    let a = c.client(Spec::new("fs.player", 0x2255aa));
    let wa = c.wait_window("fs.player");
    let _b = c.client(Spec::new("fs.other", 0xaa5522));
    let wb = c.wait_window("fs.other");

    a.send(Cmd::Fullscreen(true, Some(0)));
    let s = a.wait_seen("entered fullscreen", |s| s.fullscreen && s.size == (1280, 800));
    c.ok(aizome_ipc::Request::Focus { id: wb.id });
    c.wait_windows("other focused", |ws| ws.iter().any(|w| w.id == wb.id && w.focused));

    let before = a.seen().configures.max(s.configures);
    a.send(Cmd::Fullscreen(true, None));
    let s = a.wait_seen("redundant fullscreen reply", |s| s.configures > before);
    assert!(s.fullscreen);
    c.settle();
    assert!(c.window("fs.other").unwrap().focused, "redundant set_fullscreen must not steal focus");
    assert!(!c.window("fs.player").unwrap().focused);
    assert_eq!(c.window("fs.player").unwrap().id, wa.id);
}

#[test]
fn hidden_window_fullscreen_does_not_steal_focus() {
    let c = Compositor::start(Options { outputs: &["1280x800@1"], ..Default::default() });
    let a = c.client(Spec::new("hidden.fs", 0x2255aa));
    let wa = c.wait_window("hidden.fs");
    let _b = c.client(Spec::new("visible.win", 0xaa5522));
    let wb = c.wait_window("visible.win");

    c.ok(aizome_ipc::Request::Minimise { id: Some(wa.id) });
    c.wait_windows("minimised and visible focused", |ws| {
        ws.iter().any(|w| w.id == wa.id && w.minimised) && ws.iter().any(|w| w.id == wb.id && w.focused)
    });

    let before = a.seen().configures;
    a.send(Cmd::Fullscreen(true, Some(0)));
    a.wait_seen("minimised window received fullscreen configure", |s| s.configures > before && s.fullscreen);
    c.settle();
    assert!(c.window("visible.win").unwrap().focused, "minimised window fullscreen must not steal focus");
    assert!(!c.window("hidden.fs").unwrap().focused);
}

#[test]
fn sticky_window_restores_tiled_placement_on_origin_output_after_cross_output_fullscreen() {
    let c = Compositor::start(Options { outputs: &["1280x800@1", "1024x768@1"], ..Default::default() });
    let a = c.client(Spec::new("sticky.video", 0x2255aa));
    let wa = c.wait_window("sticky.video");
    let filled_on_0 = Rect::new(1, 25, 1278, 774);

    c.ok(aizome_ipc::Request::Sticky { id: Some(wa.id), state: Some(true) });
    c.ok(aizome_ipc::Request::Fill { id: Some(wa.id), state: Some(true) });
    a.wait_seen("filled on output 0", |s| s.maximized && s.size == (filled_on_0.w, filled_on_0.h));

    a.send(Cmd::Fullscreen(true, Some(1)));
    a.wait_seen("fullscreen on output 1", |s| s.fullscreen && s.size == (1024, 768));
    c.wait_windows("on output 1", |ws| ws[0].geometry == Rect::new(1280, 0, 1024, 768));

    a.send(Cmd::Fullscreen(false, None));
    a.wait_seen("restored fill on output 0", |s| {
        s.maximized && !s.fullscreen && s.size == (filled_on_0.w, filled_on_0.h)
    });
    let ws = c.wait_windows("ipc filled on output 0", |ws| ws[0].fill && !ws[0].fullscreen);
    assert_eq!(ws[0].geometry, filled_on_0);
}

#[test]
fn fill_from_fullscreen_keeps_decoration_insets_and_ignores_unset_maximized() {
    let c = Compositor::start(Options { outputs: &["1280x800@1"], ..Default::default() });
    let a = c.client(Spec::new("fs.fill", 0x2255aa));
    let wa = c.wait_window("fs.fill");
    let filled = Rect::new(1, 25, 1278, 774);

    c.ok(aizome_ipc::Request::Fill { id: Some(wa.id), state: Some(true) });
    a.wait_seen("filled", |s| s.maximized && s.size == (filled.w, filled.h));
    a.send(Cmd::Fullscreen(true, None));
    let s = a.wait_seen("fullscreen", |s| s.fullscreen && !s.maximized && s.size == (1280, 800));

    // Client unset_maximized while fullscreen must receive a reply and stay fullscreen.
    let before = s.configures;
    a.send(Cmd::Maximize(false));
    let s = a.wait_seen("unset_maximized reply while fullscreen", |s| s.configures > before);
    assert!(s.fullscreen && !s.maximized);

    // Direct transition from Fullscreen to Fill must use non-fullscreen decoration insets.
    c.ok(aizome_ipc::Request::Fill { id: Some(wa.id), state: Some(true) });
    a.wait_seen("filled from fullscreen", |s| s.maximized && !s.fullscreen && s.size == (filled.w, filled.h));
    let ws = c.wait_windows("ipc filled with insets", |ws| ws[0].fill && !ws[0].fullscreen);
    assert_eq!(ws[0].geometry, filled);
}
