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
