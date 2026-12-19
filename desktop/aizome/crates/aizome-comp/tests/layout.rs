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

#[test]
fn mixed_ssd_and_csd_tab_group_stays_flush_with_menu_bar_across_switches_deskbar_height_and_dissolve() {
    const BEVEL_LO: u32 = 0x0b0c12;
    const FOCUS: u32 = 0xe0af68;
    const CSD_COLOR: u32 = 0x336699;
    const SSD_COLOR: u32 = 0x996633;

    let c = start(Options::default());
    let shell = shell(&c);
    let ssd_app = c.client(Spec::new("hotaru", SSD_COLOR).title("Hotaru").size(600, 400));
    let hotaru = c.wait_window("hotaru");
    let csd_app = c.client(Spec::new("claude", CSD_COLOR).title("Claude").csd().size(600, 400));
    let claude = c.wait_window("claude");
    assert!(!hotaru.client_side_decorations);
    assert!(claude.client_side_decorations);

    let area_w = 1280 - DESKBAR;
    let want_ssd = Rect::new(1, BAR + 25, area_w - 2, 800 - BAR - 26);
    let want_csd = Rect::new(0, BAR + 22, area_w, 800 - BAR - 22);

    // Maximize SSD, then stack CSD onto it (the exact path that previously
    // copied SSD insets onto the CSD tab and opened a 3pt top / 1pt left gap).
    c.ok(Request::Fill { id: Some(hotaru.id), state: Some(true) });
    c.wait_windows("SSD filled", |ws| ws.iter().any(|w| w.id == hotaru.id && w.geometry == want_ssd));
    c.ok(Request::Stack { a: hotaru.id, b: claude.id });
    c.wait_windows("CSD stacked onto filled SSD", |ws| {
        ws.iter().any(|w| w.id == claude.id && w.group_active && w.geometry == want_csd)
            && ws.iter().any(|w| w.id == hotaru.id && w.geometry == want_ssd)
    });
    csd_app.wait_seen("CSD configured to full CSD fill size", |s| s.maximized && s.size == (want_csd.w, want_csd.h));
    ssd_app.wait_seen("SSD configured to SSD fill size", |s| s.maximized && s.size == (want_ssd.w, want_ssd.h));
    c.settle();

    // Pixel check with CSD active: tab top border sits directly at y = BAR (no 3pt gap),
    // tab left border and CSD content sit directly at x = 0 (no 1pt left gap).
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "CSD tab top border flush with menu bar");
    assert_px(&img, 0, BAR + 10, rgb(BEVEL_LO), "CSD tab left border flush with left edge");
    assert_px(&img, 0, BAR + 22 + 10, rgb(CSD_COLOR), "CSD content flush with left edge");
    assert_px(&img, 20, BAR + 22, rgb(CSD_COLOR), "CSD content starts directly beneath tab");

    // Switch to SSD tab: tab top border stays at y = BAR (not clipped under the
    // menu bar), and SSD draws its frame edge + 2pt focus rail below the tab.
    c.ok(Request::Focus { id: hotaru.id });
    c.wait_windows("SSD active", |ws| ws.iter().any(|w| w.id == hotaru.id && w.group_active && w.focused));
    c.settle();
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "SSD tab top border flush with menu bar");
    assert_px(&img, 0, BAR + 10, rgb(BEVEL_LO), "SSD tab left border flush with left edge");
    assert_px(&img, area_w - 20, BAR + 22, rgb(BEVEL_LO), "SSD frame top edge");
    assert_px(&img, area_w - 20, BAR + 23, rgb(FOCUS), "SSD focus rail");
    assert_px(&img, 1, BAR + 25 + 10, rgb(SSD_COLOR), "SSD content inside 1pt left border");

    // Deskbar height-only resizes (app folding/unfolding) while SSD is active
    // must not shift the group's CSD tab out of alignment.
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 520) });
    c.settle();
    c.ok(Request::Focus { id: claude.id });
    c.wait_windows("CSD active after Deskbar height change", |ws| {
        ws.iter().any(|w| w.id == claude.id && w.group_active && w.focused)
    });
    c.settle();
    assert_eq!(c.window("claude").unwrap().geometry, want_csd);
    assert_eq!(c.window("hotaru").unwrap().geometry, want_ssd);
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "CSD tab still flush after Deskbar height change");
    assert_px(&img, 0, BAR + 10, rgb(BEVEL_LO), "CSD tab left border still flush");

    // Also verify toggling Fill off/on from CSD preserves the shared outer free box.
    c.ok(Request::Fill { id: Some(claude.id), state: Some(false) });
    c.wait_windows("unfilled", |ws| ws.iter().all(|w| !w.fill));
    let hg = c.window("hotaru").unwrap().geometry;
    let cg = c.window("claude").unwrap().geometry;
    assert_eq!((cg.x, cg.y, cg.w, cg.h), (hg.x - 1, hg.y - 3, hg.w + 2, hg.h + 4), "shared free outer box");
    c.ok(Request::Fill { id: Some(claude.id), state: Some(true) });
    c.wait_windows("refilled from CSD", |ws| {
        ws.iter().any(|w| w.id == claude.id && w.geometry == want_csd)
            && ws.iter().any(|w| w.id == hotaru.id && w.geometry == want_ssd)
    });

    // Closing the SSD tab dissolves the group; the standalone maximized CSD
    // window keeps exact CSD geometry with zero top or side gap.
    drop(ssd_app);
    c.wait_windows("SSD closed", |ws| ws.len() == 1 && ws[0].id == claude.id && ws[0].group.is_none());
    c.settle();
    assert_eq!(c.window("claude").unwrap().geometry, want_csd);
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "standalone CSD tab flush after dissolve");
    assert_px(&img, 0, BAR + 22 + 10, rgb(CSD_COLOR), "standalone CSD content flush after dissolve");
}

#[test]
fn deskbar_height_only_resize_does_not_refit_windows_while_width_resize_does() {
    let c = start(Options::default());
    let shell = shell(&c);
    let app = c.client(Spec::new("filled", 0x6688aa).size(600, 400));
    let w = c.wait_window("filled");
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    let initial = Rect::new(1, BAR + 25, 1280 - DESKBAR - 2, 800 - BAR - 26);
    c.wait_windows("filled beside Deskbar", |ws| ws[0].geometry == initial);
    app.wait_seen("initial fill configured", |s| s.maximized && s.size == (initial.w, initial.h));
    c.settle();
    let configures_before = app.seen().configures;

    // Height-only Deskbar resizes (same x and width, different height) must not
    // send spurious configures or disturb the window.
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 520) });
    c.settle();
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 240) });
    c.settle();
    assert_eq!(
        app.seen().configures,
        configures_before,
        "height-only Deskbar resize must not trigger usable_area_changed / configure"
    );
    assert_eq!(c.window("filled").unwrap().geometry, initial);

    // A Deskbar width change must still refit immediately.
    shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (300, 240) });
    c.wait_windows("widened Deskbar refits window", |ws| ws[0].geometry.w == 1280 - 300 - 2);
}

#[test]
fn post_map_decoration_mode_change_keeps_maximized_window_flush_with_menu_bar() {
    const BEVEL_LO: u32 = 0x0b0c12;
    const WIN_COLOR: u32 = 0x448855;

    let c = start(Options::default());
    let _shell = shell(&c);
    let app = c.client(Spec::new("morph", WIN_COLOR).size(600, 400));
    let w = c.wait_window("morph");
    let _other = c.client(Spec::new("other", 0x555555).size(300, 200));
    let other = c.wait_window("other");

    let area_w = 1280 - DESKBAR;
    let want_ssd = Rect::new(1, BAR + 25, area_w - 2, 800 - BAR - 26);
    let want_csd = Rect::new(0, BAR + 22, area_w, 800 - BAR - 22);

    c.ok(Request::Focus { id: w.id });
    c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
    c.wait_windows("maximized SSD", |ws| ws.iter().any(|x| x.id == w.id && x.geometry == want_ssd));
    app.wait_seen("SSD maximized", |s| s.maximized && s.size == (want_ssd.w, want_ssd.h));

    // Hold configures while switching to CSD and changing focus in flight,
    // verifying `configure_serial` does not clobber the pending ClientSide mode.
    app.send(Cmd::HoldConfigures(true));
    app.wait_seen("holding configures", |s| s.holding_configures);
    app.send(Cmd::DecorationMode(false));
    app.wait_seen("decoration configure queued", |s| s.held_configures >= 1);
    c.ok(Request::Focus { id: other.id });
    c.ok(Request::Focus { id: w.id });
    app.send(Cmd::HoldConfigures(false));

    c.wait_windows("refitted after switching to CSD", |ws| {
        ws.iter().any(|x| x.id == w.id && x.client_side_decorations && x.geometry == want_csd)
    });
    app.wait_seen("CSD fill size committed", |s| {
        s.decoration_server_side == Some(false) && s.size == (want_csd.w, want_csd.h)
    });
    c.settle();
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "tab top flush after SSD->CSD switch");
    assert_px(&img, 0, BAR + 22 + 10, rgb(WIN_COLOR), "content left flush after SSD->CSD switch");

    // Switching back to SSD refits cleanly to SSD insets with tab still at y = BAR.
    app.send(Cmd::DecorationMode(true));
    c.wait_windows("refitted after switching back to SSD", |ws| {
        ws.iter().any(|x| x.id == w.id && !x.client_side_decorations && x.geometry == want_ssd)
    });
    app.wait_seen("SSD fill size committed", |s| {
        s.decoration_server_side == Some(true) && s.size == (want_ssd.w, want_ssd.h)
    });
    c.settle();
    let img = c.screenshot();
    assert_px(&img, 10, BAR, rgb(BEVEL_LO), "tab top flush after CSD->SSD switch");
}

#[test]
fn interactive_resize_of_mixed_ssd_csd_tab_group_keeps_outer_frame_aligned() {
    const BEVEL_LO: u32 = 0x0b0c12;

    let c = start(Options::default());
    let _shell = shell(&c);
    let ssd_app = c.client(Spec::new("resize-ssd", 0xaa6633).size(500, 400));
    let ssd = c.wait_window("resize-ssd");
    let csd_app = c.client(Spec::new("resize-csd", 0x3366aa).csd().size(500, 400));
    let csd = c.wait_window("resize-csd");

    c.ok(Request::Stack { a: ssd.id, b: csd.id });
    c.ok(Request::Focus { id: ssd.id });
    c.ok(Request::Split { id: Some(ssd.id), side: Side::Right });
    c.settle();
    let g = c.window("resize-ssd").unwrap().geometry;
    let left_edge = ((g.x - 2) as f64, (g.y + g.h / 2) as f64);

    // Drag the SSD left frame edge 100pt left.
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: left_edge.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left_edge.0 - 100.0, y: left_edge.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    c.wait_windows("mixed group resized", |ws| {
        ws.iter().any(|w| w.id == ssd.id && w.geometry.w == g.w + 100)
            && ws.iter().any(|w| w.id == csd.id && w.geometry.w == g.w + 102)
    });
    let sg = c.window("resize-ssd").unwrap().geometry;
    let cg = c.window("resize-csd").unwrap().geometry;
    assert_eq!((cg.x, cg.y, cg.w, cg.h), (sg.x - 1, sg.y - 3, sg.w + 2, sg.h + 4));
    ssd_app.wait_seen("SSD resized", |s| s.size == (sg.w, sg.h));
    csd_app.wait_seen("CSD peer resized to matching outer frame", |s| s.size == (cg.w, cg.h));

    // Switching to CSD keeps the tab top flush at y = BAR with zero gap.
    c.ok(Request::Focus { id: csd.id });
    c.wait_windows("CSD focused after resize", |ws| ws.iter().any(|w| w.id == csd.id && w.group_active && w.focused));
    c.settle();
    let img = c.screenshot();
    assert_px(&img, cg.x + 10, BAR, rgb(BEVEL_LO), "CSD tab top still flush after mixed-group resize");
}

mod placement_regressions {
    use super::*;

    #[test]
    fn changing_decoration_before_the_first_buffer_updates_bounds() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let app = c.client(Spec::new("deferred", 0x6688aa).defer_mapping());
        let first = app.wait_seen("initial SSD configure", |s| s.configures > 0);
        assert_eq!(first.bounds, Some((1046, 750)));
        app.send(Cmd::DecorationMode(false));
        let second = app.wait_seen("CSD configure", |s| s.configures > first.configures);
        assert_eq!(second.bounds, Some((1048, 754)));
        app.send(Cmd::Map);
        assert!(c.wait_window("deferred").client_side_decorations);
    }

    #[test]
    fn moving_a_fullscreen_group_restores_each_tabs_decorations() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let ssd = c.client(Spec::new("ssd", 0x6688aa));
        let a = c.wait_window("ssd");
        let csd = c.client(Spec::new("csd", 0xaa8866).csd());
        let b = c.wait_window("csd");
        c.ok(Request::Stack { a: a.id, b: b.id });
        c.ok(Request::Fullscreen { id: Some(b.id), state: Some(true) });
        for client in [&ssd, &csd] {
            client.wait_seen("entered fullscreen", |s| s.fullscreen && s.size == (1280, 800));
        }
        // A move preserves the initiating tab's content size.
        c.ok(Request::Move { id: Some(b.id), x: 0, y: BAR + 22 });
        csd.wait_seen("CSD left fullscreen", |s| !s.fullscreen && s.size == (1280, 800));
        ssd.wait_seen("SSD left fullscreen", |s| !s.fullscreen && s.size == (1278, 796));
        c.settle();
        assert_eq!(c.window("csd").unwrap().geometry, Rect::new(0, BAR + 22, 1280, 800));
        assert_eq!(c.window("ssd").unwrap().geometry, Rect::new(1, BAR + 25, 1278, 796));
    }

    #[test]
    fn resizing_out_of_fullscreen_uses_each_tabs_free_insets() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let ssd = c.client(Spec::new("ssd", 0x6688aa));
        let a = c.wait_window("ssd");
        let csd = c.client(Spec::new("csd", 0xaa8866).csd());
        let b = c.wait_window("csd");
        c.ok(Request::Stack { a: a.id, b: b.id });
        c.ok(Request::Fullscreen { id: Some(a.id), state: Some(true) });
        for client in [&ssd, &csd] {
            client.wait_seen("entered fullscreen", |s| s.fullscreen);
        }
        c.settle();
        c.ok(Request::Resize { id: Some(a.id), rect: Rect::new(1, BAR + 25, 798, 574) });
        ssd.wait_seen("resized SSD", |s| !s.fullscreen && s.size == (798, 574));
        csd.wait_seen("CSD left fullscreen", |s| !s.fullscreen);
        c.ok(Request::Focus { id: b.id });
        c.settle();
        assert_eq!(c.window("csd").unwrap().geometry, Rect::new(0, BAR + 22, 800, 578));
        assert_eq!(csd.seen().size, (800, 578));
    }

    fn fill_wide(c: &Compositor) -> (TestClient, aizome_ipc::WindowInfo) {
        let app = c.client(Spec::new("wide", 0x6688aa).size(1120, 400).min_size(1100, 300));
        let w = c.wait_window("wide");
        c.settle();
        c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
        app.wait_seen("accepted minimum width", |s| s.maximized && s.size == (1100, 750));
        c.wait_windows("compositor accepted client size", |ws| {
            ws.iter().any(|win| win.id == w.id && win.geometry.w == 1100 && win.geometry.h == 750)
        });
        c.settle();
        (app, c.window("wide").unwrap())
    }

    #[test]
    fn requesting_fill_twice_keeps_the_committed_minimum_width() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let (app, w) = fill_wide(&c);
        c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
        c.settle();
        assert_eq!(app.seen().size, (1100, 750));
        assert_eq!(c.window("wide").unwrap().geometry, w.geometry);
    }

    #[test]
    fn stacking_on_a_constrained_host_keeps_its_committed_frame() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let peer = c.client(Spec::new("small", 0xaa8866));
        let tab = c.wait_window("small");
        let (_app, host) = fill_wide(&c);
        c.ok(Request::Stack { a: host.id, b: tab.id });
        peer.wait_seen("tab joined filled window", |s| s.maximized);
        c.settle();
        let stacked = c.window("small").unwrap().geometry;
        c.ok(Request::Focus { id: host.id });
        c.settle();
        assert_eq!(stacked, host.geometry);
        assert_eq!(c.window("wide").unwrap().geometry, stacked);
    }

    #[test]
    fn reload_preserves_an_accepted_group_size_when_returning_to_the_same_desk() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let peer = c.client(Spec::new("peer", 0xaa8866));
        let tab = c.wait_window("peer");
        let host = c.client(Spec::new("host", 0x6688aa));
        let w = c.wait_window("host");
        c.settle();
        // A client can commit a larger size without advertising a minimum.
        // The group's accepted size cannot be reconstructed from hints.
        host.send(Cmd::HoldConfigures(true));
        host.wait_seen("holding", |s| s.holding_configures);
        c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
        host.wait_seen("fill requested", |s| s.held_configures == 1);
        host.send(Cmd::AckOneWithSize(1100, 750));
        c.wait_windows("accepted size", |ws| ws.iter().any(|v| v.id == w.id && v.geometry.w == 1100));
        host.send(Cmd::HoldConfigures(false));
        c.ok(Request::Stack { a: w.id, b: tab.id });
        peer.wait_seen("peer filled", |s| s.activated && s.size == (1100, 750));
        c.settle();
        let before = c.window("peer").unwrap().geometry;
        match c.request(Request::Reload { logic: true, shell: false, from: None, shell_from: None, check: false }) {
            Response::Reload { report } => assert_eq!(report.logic.action, "reloaded", "{report:?}"),
            r => panic!("{r:?}"),
        }
        for index in [2, 1] {
            c.ok(Request::SetDesk { desk: aizome_ipc::DeskSel::Index(index), output: None });
            peer.wait_seen("Desk focus changed", |s| s.activated == (index == 1));
        }
        c.settle();
        for (name, client) in [("host", &host), ("peer", &peer)] {
            assert_eq!(c.window(name).unwrap().geometry, before);
            assert_eq!(client.seen().size, (1100, 750));
        }
    }

    #[test]
    fn delayed_decoration_commit_keeps_a_later_left_edge_drag() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let a = c.client(Spec::new("drag", 0x6688aa).size(500, 400));
        c.wait_window("drag");
        c.settle();
        let before = c.window("drag").unwrap().geometry;
        a.send(Cmd::HoldConfigures(true));
        a.wait_seen("hold", |x| x.holding_configures);
        a.send(Cmd::DecorationMode(false));
        a.wait_seen("mode pending", |x| x.held_configures >= 1);
        let x = (before.x - 2) as f64;
        let y = (before.y + 200) as f64;
        c.ok(Request::Synthesize {
            events: vec![
                Synthetic::PointerMotion { x, y },
                Synthetic::PointerButton { button: "left".into(), pressed: true },
                Synthetic::PointerMotion { x: x - 100.0, y },
                Synthetic::PointerButton { button: "left".into(), pressed: false },
            ],
        });
        a.wait_seen("mode and drag pending", |x| x.held_configures >= 3);
        // The first response must already describe the original outer
        // frame in CSD coordinates, without superseding the later drag.
        a.send(Cmd::AckOne);
        a.wait_seen("first CSD size", |s| s.size == (502, 404));
        a.send(Cmd::HoldConfigures(false));
        a.wait_seen("settle mode", |x| !x.holding_configures && x.held_configures == 0);
        c.settle();
        let after = c.window("drag").unwrap();
        assert!(after.client_side_decorations);
        assert_eq!(after.geometry, Rect::new(before.x - 101, before.y - 3, 602, 404));
    }

    #[test]
    fn changing_decoration_during_a_live_drag_preserves_the_grab_origin() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let app = c.client(Spec::new("live-drag", 0x6688aa).size(500, 400));
        let before = c.wait_window("live-drag").geometry;
        let x = (before.x - 2) as f64;
        let y = (before.y + 200) as f64;
        c.ok(Request::Synthesize {
            events: vec![
                Synthetic::PointerMotion { x, y },
                Synthetic::PointerButton { button: "left".into(), pressed: true },
                Synthetic::PointerMotion { x: x - 40.0, y },
            ],
        });
        c.wait_windows("first drag committed", |ws| ws[0].geometry.w == 540);
        app.send(Cmd::DecorationMode(false));
        c.wait_windows("mode committed during drag", |ws| {
            ws[0].client_side_decorations && ws[0].geometry == Rect::new(before.x - 41, before.y - 3, 542, 404)
        });
        c.ok(Request::Synthesize {
            events: vec![
                Synthetic::PointerMotion { x: x - 100.0, y },
                Synthetic::PointerButton { button: "left".into(), pressed: false },
            ],
        });
        app.wait_seen("drag released in CSD", |s| s.size == (602, 404));
        c.settle();
        assert_eq!(c.window("live-drag").unwrap().geometry, Rect::new(before.x - 101, before.y - 3, 602, 404));
    }

    #[test]
    fn consecutive_decoration_requests_restore_the_maximized_size() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let app = c.client(Spec::new("change", 0x6688aa).size(500, 400));
        let w = c.wait_window("change");
        c.ok(Request::Fill { id: Some(w.id), state: Some(true) });
        app.wait_seen("fill", |s| s.maximized && s.size == (1046, 750));
        c.settle();
        let initial = c.window("change").unwrap().geometry;
        app.send(Cmd::HoldConfigures(true));
        app.wait_seen("hold", |s| s.holding_configures);
        app.send(Cmd::DecorationMode(false));
        app.wait_seen("first mode pending", |s| s.held_configures >= 1);
        app.send(Cmd::DecorationMode(true));
        app.wait_seen("second mode pending", |s| s.held_configures >= 2);
        app.send(Cmd::HoldConfigures(false));
        app.wait_seen("released", |s| !s.holding_configures && s.held_configures == 0);
        c.settle();
        let out = c.window("change").unwrap();
        assert!(!out.client_side_decorations);
        assert_eq!(out.geometry, initial);
        assert_eq!(app.seen().size, (1046, 750));
    }

    #[test]
    fn closing_the_grabbed_csd_tab_keeps_the_survivors_right_edge_fixed() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let survivor = c.client(Spec::new("survivor", 0x6688aa).csd());
        let first = c.wait_window("survivor");
        let active = c.client(Spec::new("active", 0xaa8866).csd());
        let second = c.wait_window("active");
        c.ok(Request::Stack { a: first.id, b: second.id });
        c.ok(Request::Split { id: Some(second.id), side: Side::Right });
        c.settle();
        let g = c.window("active").unwrap().geometry;
        for client in [&survivor, &active] {
            client.send(Cmd::HoldConfigures(true));
            client.wait_seen("hold", |s| s.holding_configures);
        }
        let key = |key: &str, pressed| Synthetic::Key { key: key.into(), pressed };
        let x = (g.x + 35) as f64;
        let y = (g.y + 60) as f64;
        c.ok(Request::Synthesize {
            events: vec![
                key("ctrl", true),
                key("super", true),
                Synthetic::PointerMotion { x, y },
                Synthetic::PointerButton { button: "right".into(), pressed: true },
                Synthetic::PointerMotion { x: x - 100.0, y },
            ],
        });
        survivor.wait_seen("resizing", |s| s.held_configures >= 1);
        active.wait_seen("resizing", |s| s.held_configures >= 1);
        drop(active);
        c.wait_windows("closed", |ws| ws.len() == 1 && ws[0].id == first.id);
        c.ok(Request::Synthesize {
            events: vec![
                Synthetic::PointerButton { button: "right".into(), pressed: false },
                key("super", false),
                key("ctrl", false),
            ],
        });
        c.settle();
        // Keep the old buffer until the final configure, then apply the new size.
        while survivor.seen().held_configures > 1 {
            let n = survivor.seen().held_configures;
            survivor.send(Cmd::AckOneWithSize(g.w, g.h));
            survivor.wait_seen("intermediate configure committed", |s| s.held_configures < n);
        }
        survivor.send(Cmd::HoldConfigures(false));
        survivor.wait_seen("release", |s| s.size.0 == g.w + 100);
        c.settle();
        let after = c.window("survivor").unwrap().geometry;
        assert_eq!(after.x + after.w, g.x + g.w);
    }

    fn check_constrained_group_refit(right_split: bool) {
        // Both placements start narrower than the host's minimum but have
        // room to grow beyond it when the Deskbar narrows to 100pt.
        let (display, min_width) = if right_split { (1680, 760) } else { (1280, 1100) };
        let output = format!("{display}x800@1");
        let c = start(Options { outputs: &[&output], ..Default::default() });
        let shell = shell(&c);
        let peer = c.client(Spec::new("flexible", 0xaa8866).csd());
        let tab = c.wait_window("flexible");
        let app = c.client(Spec::new("wide", 0x6688aa).size(min_width, 400).min_size(min_width, 300));
        let host = c.wait_window("wide");
        if right_split {
            c.ok(Request::Split { id: Some(host.id), side: Side::Right });
        } else {
            c.ok(Request::Fill { id: Some(host.id), state: Some(true) });
        }
        c.wait_windows("host accepted minimum", |ws| {
            ws.iter().any(|w| w.id == host.id && w.geometry.w == min_width && w.geometry.h == 750)
        });
        c.ok(Request::Stack { a: host.id, b: tab.id });
        peer.wait_seen("peer joined host", |s| s.size == (min_width + 2, 754));

        let check = |deskbar_width: i32, active| {
            let area = display - deskbar_width;
            let width = (if right_split { area / 2 } else { area }).max(min_width + 2);
            let x = if right_split { area - width } else { 0 };
            app.wait_seen("SSD work area", |s| s.bounds == Some((area - 2, 750)));
            peer.wait_seen("CSD work area", |s| s.bounds == Some((area, 754)));
            c.wait_windows("active tab", |ws| ws.iter().any(|w| w.id == active && w.group_active && w.focused));
            c.settle();
            // Check both clients before switching. Activating a background
            // tab can otherwise mask a wrong configure by resizing it again.
            assert_eq!(app.seen().size, (width - 2, 750));
            assert_eq!(peer.seen().size, (width, 754));
            assert_eq!(c.window("wide").unwrap().geometry, Rect::new(x + 1, BAR + 25, width - 2, 750));
            assert_eq!(c.window("flexible").unwrap().geometry, Rect::new(x, BAR + 22, width, 754));
        };
        for (active, other) in [(tab.id, host.id), (host.id, tab.id)] {
            c.ok(Request::Focus { id: active });
            shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 360) });
            check(DESKBAR, active);
            let before = (app.seen().configures, peer.seen().configures);
            let shown = shell.seen().shown.len();
            shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 520) });
            shell.wait("Deskbar grew taller", |s| s.shown.len() > shown);
            check(DESKBAR, active);
            assert_eq!((app.seen().configures, peer.seen().configures), before);

            shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (300, 520) });
            check(300, active);
            c.ok(Request::Focus { id: other });
            check(300, other);
            shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (100, 520) });
            check(100, other);
        }
    }

    #[test]
    fn filled_group_respects_both_tabs_minimums_across_deskbar_changes() {
        check_constrained_group_refit(false);
    }

    #[test]
    fn right_split_group_keeps_its_right_edge_and_minimum_across_deskbar_changes() {
        check_constrained_group_refit(true);
    }

    #[test]
    fn merging_tabs_into_a_split_respects_the_incoming_background_minimum() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let host = c.client(Spec::new("host", 0x6688aa));
        let a = c.wait_window("host");
        c.ok(Request::Split { id: Some(a.id), side: Side::Right });
        host.wait_seen("split host", |s| s.size == (522, 750));
        let wide = c.client(Spec::new("wide", 0xaa8866).size(760, 400).min_size(760, 300));
        let b = c.wait_window("wide");
        let peer = c.client(Spec::new("peer", 0x8866aa).csd());
        let d = c.wait_window("peer");
        c.ok(Request::Stack { a: b.id, b: d.id });
        peer.wait_seen("joined wide tab", |s| s.size == (762, 404));
        c.ok(Request::Stack { a: a.id, b: d.id });
        peer.wait_seen("joined split", |s| s.size.1 == 754);
        c.settle();
        assert_eq!(host.seen().size, (760, 750));
        assert_eq!(wide.seen().size, (760, 750));
        assert_eq!(peer.seen().size, (762, 754));
        assert_eq!(c.window("host").unwrap().geometry, Rect::new(287, BAR + 25, 760, 750));
        assert_eq!(c.window("peer").unwrap().geometry, Rect::new(286, BAR + 22, 762, 754));
    }

    #[test]
    fn placing_an_existing_group_respects_the_background_csd_tabs_minimum() {
        let c = start(Options::default());
        let _shell = shell(&c);
        let host = c.client(Spec::new("host", 0x6688aa).size(500, 400));
        let a = c.wait_window("host");
        let guest = c.client(Spec::new("guest", 0xaa8866).csd().size(760, 400).min_size(760, 300));
        let b = c.wait_window("guest");
        c.ok(Request::Stack { a: a.id, b: b.id });
        host.wait_seen("host grew to fit guest", |s| s.size == (758, 400));
        c.ok(Request::Focus { id: a.id });
        c.ok(Request::Split { id: Some(a.id), side: Side::Left });
        host.wait_seen("host split", |s| s.size.1 == 750);
        guest.wait_seen("guest split", |s| s.size.1 == 754);
        c.settle();
        assert_eq!(host.seen().size, (758, 750));
        assert_eq!(guest.seen().size, (760, 754));
        assert_eq!(c.window("host").unwrap().geometry, Rect::new(1, BAR + 25, 758, 750));
        assert_eq!(c.window("guest").unwrap().geometry, Rect::new(0, BAR + 22, 760, 754));

        // A display relayout also sends sizes, before the normal work-area
        // refit. Keep the width constraint while fitting the new height.
        c.ok(Request::OutputConfig {
            name: "HEADLESS-1".into(),
            mode: None,
            scale: Some(1.25),
            position: None,
            transform: None,
            enabled: None,
        });
        host.wait_seen("host on scaled display", |s| s.size.1 == 590);
        guest.wait_seen("guest on scaled display", |s| s.size.1 == 594);
        c.settle();
        assert_eq!(host.seen().size, (758, 590));
        assert_eq!(guest.seen().size, (760, 594));
        assert_eq!(c.window("host").unwrap().geometry, Rect::new(1, BAR + 25, 758, 590));
        assert_eq!(c.window("guest").unwrap().geometry, Rect::new(0, BAR + 22, 760, 594));
    }

    #[test]
    fn folding_the_deskbar_preserves_a_deliberately_moved_free_window() {
        let c = start(Options::default());
        let shell = shell(&c);
        let _a = c.client(Spec::new("overlap", 0x6688aa).size(500, 400));
        let w = c.wait_window("overlap");
        c.ok(Request::Move { id: Some(w.id), x: 700, y: 300 });
        c.settle();
        let before = c.window("overlap").unwrap().geometry;
        shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (DESKBAR as u32, 520) });
        c.settle();
        let after = c.window("overlap").unwrap().geometry;
        assert_eq!(after, before);
        shell.send(ShellCmd::Resize { name: "aizome-deskbar", size: (300, 520) });
        c.wait_windows("wider Deskbar refits", |ws| ws[0].geometry.x == 1280 - 300 - before.w - 1);
    }
}
