//! Placement against the real layer-shell and xdg-shell protocols. Each
//! compositor has its own sockets and state; no input reaches the live desktop.

mod common;

use aizome_ipc::{Rect, Request, Response, Side, Synthetic};
use common::layer::{Anchor, KeyboardInteractivity, Layer, LayerSpec, ShellClient, ShellCmd};
use common::*;

const BAR: i32 = 24;
const DESKBAR: i32 = 232;

// Also run these regressions against an installed build, without replacing
// either the binary or the live session.
fn start(opts: Options<'_>) -> Compositor {
    let exe = std::env::var_os("AIZOME_LAYOUT_TEST_EXE").map(std::path::PathBuf::from);
    Compositor::start(Options { exe: exe.as_deref(), ..opts })
}

fn deskbar(width: i32) -> LayerSpec {
    LayerSpec::new("aizome-deskbar", Layer::Top, KeyboardInteractivity::OnDemand)
        .anchor(Anchor::Top | Anchor::Right, (width as u32, 360))
        .zone(-1)
        .top_margin(BAR)
}

fn shell(c: &Compositor) -> ShellClient {
    let shell = ShellClient::spawn(c);
    shell.layer(
        LayerSpec::new("aizome-menubar", Layer::Top, KeyboardInteractivity::None)
            .anchor(Anchor::Top | Anchor::Left | Anchor::Right, (0, BAR as u32))
            .zone(BAR),
    );
    shell.layer(deskbar(DESKBAR));
    c.settle();
    shell
}

fn clear_of_chrome(w: &aizome_ipc::WindowInfo, width: i32, height: i32) -> bool {
    let g = w.geometry;
    let (top, edge) = if w.client_side_decorations { (22, 0) } else { (25, 1) };
    g.x >= edge && g.y >= BAR + top && g.x + g.w + edge <= width - DESKBAR && g.y + g.h + edge <= height
}

#[test]
fn closing_the_launcher_preserves_filled_groups_splits_and_restore_geometry() {
    let c = start(Options::default());
    let shell = shell(&c);
    let _a = c.client(Spec::new("group-a", 0x884422));
    let a = c.wait_window("group-a");
    let _b = c.client(Spec::new("group-b", 0x228844));
    let b = c.wait_window("group-b");
    c.ok(Request::Stack { a: a.id, b: b.id });
    c.ok(Request::Fill { id: Some(b.id), state: Some(true) });
    let _left = c.client(Spec::new("left", 0x442288));
    let left = c.wait_window("left");
    c.ok(Request::Split { id: Some(left.id), side: Side::Left });
    let _right = c.client(Spec::new("right", 0x224488));
    let right = c.wait_window("right");
    c.ok(Request::Split { id: Some(right.id), side: Side::Right });
    c.settle();
    let before = c.windows();
    assert!(before.iter().all(|w| clear_of_chrome(w, 1280, 800)));

    shell.layer(LayerSpec::new("aizome-palette", Layer::Overlay, KeyboardInteractivity::Exclusive));
    let _new = c.client(Spec::new("launched", 0xaa8844));
    c.wait_window("launched");
    shell.send(ShellCmd::Destroy("aizome-palette"));
    c.settle();
    for old in before {
        let now = c.window(&old.app_id).unwrap();
        assert_eq!(now.geometry, old.geometry, "launch changed {}", old.app_id);
        assert_eq!(now.group, old.group);
    }
    // Switching to either tab must retain the same frame and saved free rect.
    c.ok(Request::Focus { id: a.id });
    c.ok(Request::Fill { id: Some(a.id), state: Some(false) });
    c.settle();
    assert_eq!(c.window("group-a").unwrap().geometry, a.geometry);
    assert_eq!(c.window("group-b").unwrap().geometry, a.geometry);
    keep(&c.screenshot(), "layout-launch");
}

#[test]
fn an_auto_hidden_deskbar_reveals_without_resizing_apps() {
    let c = start(Options::default());
    let _client = c.client(Spec::new("filled", 0x6688aa));
    let w = c.wait_window("filled");
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    c.settle();
    let before = c.window("filled").unwrap().geometry;
    let shell = ShellClient::spawn(&c);
    shell.layer(
        LayerSpec::new("aizome-deskbar-transient", Layer::Top, KeyboardInteractivity::OnDemand)
            .anchor(Anchor::Top | Anchor::Right, (DESKBAR as u32, 360))
            .zone(-1)
            .top_margin(BAR),
    );
    c.settle();
    assert_eq!(c.window("filled").unwrap().geometry, before, "reveal overlays the app");
    shell.send(ShellCmd::Destroy("aizome-deskbar-transient"));
    c.settle();
    assert_eq!(c.window("filled").unwrap().geometry, before, "hide preserves its geometry");
}

#[test]
fn oversized_defaults_and_remembered_windows_fit_at_each_scale() {
    for output in ["1280x800@1", "2880x1800@2", "1920x1200@1.5"] {
        let c = start(Options { outputs: &[output], ..Default::default() });
        let _shell = shell(&c);
        let Response::Outputs { outputs } = c.request(Request::Outputs) else { panic!("outputs") };
        let (width, height) = (outputs[0].logical.w, outputs[0].logical.h);
        for csd in [false, true] {
            let spec = Spec::new(if csd { "large-csd" } else { "large-ssd" }, 0x338866).size(1800, 1200);
            let spec = if csd { spec.csd() } else { spec };
            let client = c.client(spec.clone());
            let w = c.wait_window(&spec.app_id);
            c.wait_windows("default fits", |ws| {
                ws.iter().any(|w| w.app_id == spec.app_id && clear_of_chrome(w, width, height))
            });
            client.wait_seen("client resized to fit", |s| s.size.0 <= width - DESKBAR && s.size.1 <= height - BAR - 22);
            let bounds = client.seen().bounds.expect("configure bounds");
            assert!(bounds.0 <= width - DESKBAR && bounds.1 <= height - BAR);
            // A deliberately moved free window is remembered, but reopening
            // must not restore it beneath the Deskbar.
            c.ok(Request::Resize { id: Some(w.id), rect: Rect::new(width - 100, height - 100, 1800, 1200) });
            client.wait_seen("oversized by user", |s| s.size == (1800, 1200));
            c.wait_windows("oversized committed", |ws| {
                ws.iter().any(|w| w.app_id == spec.app_id && w.geometry.w == 1800)
            });
            drop(client);
            c.wait_windows("closed", |ws| ws.iter().all(|other| other.id != w.id));
            let reopened = c.client(spec.clone());
            c.wait_windows("remembered fits", |ws| {
                ws.iter().any(|w| w.app_id == spec.app_id && clear_of_chrome(w, width, height))
            });
            reopened
                .wait_seen("restored client fits", |s| s.size.0 <= width - DESKBAR && s.size.1 <= height - BAR - 22);
        }
        keep(&c.screenshot(), &format!("layout-defaults-{output}"));
    }
}

#[test]
fn deskbar_arrival_width_changes_and_removal_refit_without_losing_restore() {
    let c = start(Options::default());
    let _app = c.client(Spec::new("filled", 0x886644));
    let original = c.wait_window("filled");
    let tab_client = c.client(Spec::new("tab", 0x448866).configure_delay(std::time::Duration::from_millis(80)));
    let tab = c.wait_window("tab");
    c.ok(Request::Stack { a: original.id, b: tab.id });
    c.ok(Request::Fill { id: Some(original.id), state: Some(true) });
    c.settle();
    let shell = shell(&c);
    c.wait_windows("Deskbar arrived", |ws| ws[0].geometry.w == 1280 - DESKBAR - 2);
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (300, 440) });
    c.wait_windows("Deskbar widened", |ws| ws[0].geometry.w == 978);
    shell.send(ShellCmd::Destroy("aizome-deskbar"));
    c.wait_windows("Deskbar removed", |ws| ws[0].geometry.w == 1278);
    tab_client.wait_seen("latest resize committed", |s| s.maximized && s.size == (1278, 750));
    c.settle();
    assert_eq!(c.window("filled").unwrap().geometry.w, 1278, "an old commit replaced the latest layout");
    c.ok(Request::Fill { id: Some(original.id), state: Some(false) });
    c.settle();
    assert_eq!(c.window("filled").unwrap().geometry, original.geometry);
    assert_eq!(c.window("tab").unwrap().geometry, original.geometry);
}

#[test]
fn a_late_deskbar_and_output_shrink_fit_free_windows_and_fullscreen_restores() {
    let c = start(Options::default());
    let app = c.client(Spec::new("free", 0x886644).size(1200, 740));
    let free = c.wait_window("free");
    let _shell = shell(&c);
    c.wait_windows("free window clears arriving Deskbar", |ws| clear_of_chrome(&ws[0], 1280, 800));
    app.wait_seen("free client fits", |s| s.size.0 <= 1046);
    c.ok(Request::Fullscreen { id: Some(free.id), state: Some(true) });
    app.wait_seen("fullscreen", |s| s.fullscreen && s.size == (1280, 800));
    // A scale change makes the same physical output smaller in points.
    let Response::Outputs { outputs } = c.request(Request::Outputs) else { panic!("outputs") };
    c.ok(Request::OutputConfig {
        name: outputs[0].name.clone(),
        mode: None,
        scale: Some(1.25),
        position: None,
        transform: None,
        enabled: None,
        hdr: None,
        sdr_brightness: None,
    });
    app.wait_seen("fullscreen refits changed output", |s| s.size == (1024, 640));
    c.ok(Request::Fullscreen { id: Some(free.id), state: Some(false) });
    c.wait_windows("restore fits smaller work area", |ws| clear_of_chrome(&ws[0], 1024, 640));
    app.wait_seen("restored client fits smaller work area", |s| !s.fullscreen && s.size.0 <= 790 && s.size.1 <= 590);
}

#[test]
fn refitting_one_output_does_not_claim_a_window_on_its_neighbour() {
    let c = start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    let shell = shell(&c);
    // Overlapping output rectangles are legal. A window belongs to the
    // display showing most of it, not every display its edge intersects.
    c.ok(Request::OutputConfig {
        name: "HEADLESS-2".into(),
        mode: None,
        scale: None,
        position: Some([1200, 0]),
        transform: None,
        enabled: None,
        hdr: None,
        sdr_brightness: None,
    });
    let _app = c.client(Spec::new("neighbour", 0x886644));
    let w = c.wait_window("neighbour");
    c.ok(Request::Move { id: Some(w.id), x: 1400, y: 100 });
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    c.settle();
    let before = c.window("neighbour").unwrap().geometry;
    // An unrelated overlay on the first output comes and goes.
    c.ok(Request::Synthesize { events: vec![Synthetic::PointerMotion { x: 100.0, y: 100.0 }] });
    shell.layer(LayerSpec::new("menu", Layer::Overlay, KeyboardInteractivity::None));
    shell.send(ShellCmd::Destroy("menu"));
    c.settle();
    assert_eq!(c.window("neighbour").unwrap().geometry, before);
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (300, 440) });
    c.settle();
    assert_eq!(c.window("neighbour").unwrap().geometry, before);
    assert_eq!(before, Rect::new(1201, 25, 1278, 774));
}

#[test]
fn resizing_a_split_right_window_never_bleeds_onto_adjacent_display() {
    let c = start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    let client_rgb = [0x33, 0x66, 0x99];
    let app = c.client(Spec::new("split-slow", 0x336699));
    let w = c.wait_window("split-slow");
    c.ok(Request::Split { id: Some(w.id), side: Side::Right });
    let split = c.wait_windows("split right on left output", |ws| {
        ws.iter().any(|win| win.id == w.id && win.geometry.x + win.geometry.w == 1279)
    });
    let g = split.into_iter().find(|win| win.id == w.id).unwrap().geometry;
    app.wait_seen("client acked split right", |s| s.size == (g.w, g.h));
    assert!(g.x >= 640 && g.x + g.w <= 1279, "unexpected split rect: {g:?}");

    // Baseline desktop pixel just inside the second display.
    let desktop_px = c.screenshot().px(1290, 400);
    assert_ne!(desktop_px, client_rgb, "second display should start as desktop colour");

    // 1. Drag the right edge rightward onto the second display: bounds must stop
    //    at the left display's right edge.
    let right_edge = ((g.x + g.w + 2) as f64, (g.y + g.h / 2) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: right_edge.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: right_edge.0 + 300.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    c.settle();
    let after_right = c.window("split-slow").unwrap().geometry;
    assert!(after_right.x + after_right.w <= 1279, "right drag bled onto adjacent display: {after_right:?}");
    assert_px(&c.screenshot(), 1290, 400, desktop_px, "right drag left display 2 clean");

    // 2. Deterministic intermediate-commit regression (fails on main, and also
    //    verifies > 64 held motion configures never evict the oldest anchor):
    //    re-split right, hold configures, send 66 distinct left-edge motions,
    //    then ack ONLY the oldest configure while the rest stay pending. Both
    //    IPC geometry and rendered pixels on display 2 must stay inside display 1.
    c.ok(Request::Split { id: Some(w.id), side: Side::Right });
    c.settle();
    let g = c.window("split-slow").unwrap().geometry;
    app.send(Cmd::HoldConfigures(true));
    app.wait_seen("client holding configures", |s| s.holding_configures);
    let left_edge = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);
    let mut events = vec![
        Synthetic::PointerMotion { x: left_edge.0, y: left_edge.1 },
        Synthetic::PointerButton { button: "left".into(), pressed: true },
        Synthetic::PointerMotion { x: left_edge.0 - 200.0, y: left_edge.1 },
    ];
    for step in 1..=65 {
        events.push(Synthetic::PointerMotion { x: left_edge.0 - 200.0 - (step as f64 * 3.0), y: left_edge.1 });
    }
    c.ok(Request::Synthesize { events });
    app.wait_seen("66 motion configures queued", |s| s.held_configures >= 66);
    // Commit ONLY the oldest configure while 65 newer ones remain pending.
    app.send(Cmd::AckOne);
    let mid = c
        .wait_windows("intermediate left-edge commit accepted", |ws| {
            ws.iter().any(|win| win.id == w.id && win.geometry.w == g.w + 200)
        })
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(mid.x + mid.w, 1279, "intermediate commit kept right edge anchored: {mid:?}");
    let shot = c.screenshot();
    assert_px(&shot, mid.x + 10, 400, client_rgb, "widened client rendered on display 1");
    assert_px(&shot, 1290, 400, desktop_px, "intermediate commit never bled onto display 2");

    // Finish drag to the left edge, release, and drain configures.
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: 0.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    app.send(Cmd::HoldConfigures(false));
    let final_geo = c
        .wait_windows("final left resize settled", |ws| ws.iter().any(|win| win.id == w.id && win.geometry.w >= 1276))
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(final_geo.x + final_geo.w, 1279, "right edge stayed anchored: {final_geo:?}");
    assert!(final_geo.x >= 1, "left edge stayed inside display: {final_geo:?}");
    assert_px(&c.screenshot(), 1290, 400, desktop_px, "settled left resize never bled onto display 2");

    // 3. Two overlapping grabs: start a left-edge grab (w += 240), release
    //    before the client commits, then start a right-edge grab. When the
    //    client commits grab 1's wider buffer, it must still use grab 1's left
    //    anchor instead of growing rightward onto display 2.
    c.ok(Request::Split { id: Some(w.id), side: Side::Right });
    c.settle();
    let g = c.window("split-slow").unwrap().geometry;
    app.wait_seen("client back at split right", |s| s.size == (g.w, g.h));
    app.send(Cmd::HoldConfigures(true));
    app.wait_seen("client holding configures", |s| s.holding_configures);
    let left_edge = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);
    let right_edge = ((g.x + g.w + 2) as f64, (g.y + g.h / 2) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: left_edge.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left_edge.0 - 240.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    app.wait_seen("grab 1 configures queued", |s| s.held_configures >= 2);
    // Start grab 2 on the right edge before grab 1 commits.
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: right_edge.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: right_edge.0 + 40.0, y: right_edge.1 },
        ],
    });
    app.wait_seen("grab 2 configure queued", |s| s.held_configures >= 3);
    // Commit grab 1's first configure (width = g.w + 240).
    app.send(Cmd::AckOne);
    let overlap = c
        .wait_windows("grab 1 buffer committed during grab 2", |ws| {
            ws.iter().any(|win| win.id == w.id && win.geometry.w == g.w + 240)
        })
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(overlap.x + overlap.w, 1279, "grab 1 commit kept grab 1's right anchor: {overlap:?}");
    assert_px(&c.screenshot(), 1290, 400, desktop_px, "overlapping grabs never bled onto display 2");
    c.ok(Request::Synthesize { events: vec![Synthetic::PointerButton { button: "left".into(), pressed: false }] });
    app.send(Cmd::HoldConfigures(false));
    let grab2_final = c
        .wait_windows("grab 2 settled at grab 2's starting origin", |ws| {
            ws.iter().any(|win| win.id == w.id && win.geometry.w == g.w + 40)
        })
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(grab2_final.x, g.x, "grab 2 kept its starting x after grab 1's late commit: {grab2_final:?}");
    c.settle();

    // 4. Release configure after last motion already committed: if the client
    //    snaps to a different width when State::Resizing clears, the right edge
    //    must still remain anchored.
    c.ok(Request::Split { id: Some(w.id), side: Side::Right });
    c.settle();
    let g = c.window("split-slow").unwrap().geometry;
    app.wait_seen("ready for release-snap test", |s| s.size == (g.w, g.h));
    let left_edge = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: left_edge.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left_edge.0 - 100.0, y: left_edge.1 },
        ],
    });
    c.wait_windows("last motion committed before button-up", |ws| {
        ws.iter().any(|win| win.id == w.id && win.geometry.w == g.w + 100)
    });
    app.send(Cmd::HoldConfigures(true));
    app.wait_seen("client holding configures", |s| s.holding_configures);
    c.ok(Request::Synthesize { events: vec![Synthetic::PointerButton { button: "left".into(), pressed: false }] });
    app.wait_seen("release configure queued", |s| s.held_configures >= 1);
    app.send(Cmd::AckOneWithSize(g.w + 140, g.h));
    app.send(Cmd::HoldConfigures(false));
    let snapped = c
        .wait_windows("release snap committed", |ws| ws.iter().any(|win| win.id == w.id && win.geometry.w == g.w + 140))
        .into_iter()
        .find(|win| win.id == w.id)
        .unwrap()
        .geometry;
    assert_eq!(snapped.x + snapped.w, 1279, "release configure kept right edge anchored: {snapped:?}");
}

#[test]
fn free_window_can_still_resize_across_display_seam() {
    let c = start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    let _app = c.client(Spec::new("free-span", 0x664488).size(400, 300));
    let w = c.wait_window("free-span");
    c.ok(Request::Move { id: Some(w.id), x: 800, y: 120 });
    c.settle();
    let g = c.window("free-span").unwrap().geometry;
    let right_edge = ((g.x + g.w + 2) as f64, (g.y + g.h / 2) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: right_edge.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: right_edge.0 + 300.0, y: right_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    let spanned =
        c.wait_windows("free window resized past seam", |ws| ws[0].geometry.x + ws[0].geometry.w > 1280)[0].geometry;
    assert!(spanned.x + spanned.w > 1280, "ordinary free resize should still cross display seam: {spanned:?}");
}

#[test]
fn split_right_with_wide_min_size_stays_inside_its_display() {
    let c = start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    let app = c.client(Spec::new("wide-min", 0x557733).size(800, 400).min_size(760, 300));
    let w = c.wait_window("wide-min");
    c.ok(Request::Split { id: Some(w.id), side: Side::Right });
    app.wait_seen("client kept min width for split right", |s| s.size.0 == 760 && s.size.1 > 700);
    c.settle();
    let g = c.window("wide-min").unwrap().geometry;
    assert_eq!(g.w, 760, "client kept its min width: {g:?}");
    assert_eq!(g.x + g.w, 1279, "split-right min_size stayed pinned to display's right edge: {g:?}");
    assert!(g.x >= 1, "split-right min_size stayed inside display: {g:?}");
}

#[test]
fn stale_resize_anchor_does_not_reposition_window_after_move() {
    let c = start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    let app = c.client(Spec::new("reanchor", 0x4466aa).size(400, 300));
    let w = c.wait_window("reanchor");
    let g = w.geometry;
    let left = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: left.0, y: left.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left.0 - 40.0, y: left.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    let resized = c.wait_windows("widened from left", |ws| ws[0].geometry.w == 440)[0].geometry;
    assert_eq!(resized.x + resized.w, g.x + g.w);
    // Moving and then resizing via IPC with a client committing a different
    // actual size exercises window_committed and must keep the moved origin.
    app.send(Cmd::HoldConfigures(true));
    app.wait_seen("client holding configures", |s| s.holding_configures);
    c.ok(Request::Move { id: Some(w.id), x: 100, y: 120 });
    c.ok(Request::Resize { id: Some(w.id), rect: Rect::new(100, 120, 500, 320) });
    app.wait_seen("IPC resize configure queued", |s| s.held_configures >= 1);
    app.send(Cmd::AckOneWithSize(520, 340));
    app.send(Cmd::HoldConfigures(false));
    let after =
        c.wait_windows("client committed distinct size at moved origin", |ws| ws[0].geometry.w == 520)[0].geometry;
    assert_eq!(after, Rect::new(100, 120, 520, 340));
}
