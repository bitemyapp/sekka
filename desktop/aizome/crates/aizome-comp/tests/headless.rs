//! The compositor end to end: a headless instance, Wayland test clients,
//! IPC and screenshot pixels, under GLES and pixman.

mod common;

use aizome_ipc::{DeskSel, Request, Synthetic};
use common::*;

// Night palette.
const FOCUS: u32 = 0xe0af68;
const TAB_IDLE: u32 = 0x2f334d;
const BEVEL_LO: u32 = 0x0b0c12;
const DESKTOP: u32 = 0x16161e;
/// `slab` (black at 50%) over the desktop.
const SHADOW_ON_DESKTOP: u32 = 0x0b0b0f;

fn opts(renderer: Option<&'static str>) -> Options<'static> {
    Options { renderer, ..Default::default() }
}

fn check_decorations(renderer: Option<&'static str>) {
    // Lean, the default tier: hard shadows.
    let c = Compositor::start(Options { renderer, settings: "", ..Default::default() });
    let _a = c.client(Spec::new("test.red", 0xcc2222).size(400, 300));
    let w = c.wait_window("test.red");
    assert!(w.focused, "a new window takes focus");
    assert!(!w.client_side_decorations);
    c.settle();
    let img = c.screenshot();
    let g = w.geometry;
    assert_eq!((g.w, g.h), (400, 300));
    // Content.
    assert_px(&img, g.x + 200, g.y + 150, rgb(0xcc2222), "content");
    // The focused tab: amber, 22pt tall, its border on top.
    assert_px(&img, g.x + 2, g.y - 14, rgb(FOCUS), "focused tab");
    assert_px(&img, g.x + 2, g.y - 25, rgb(BEVEL_LO), "tab top border");
    assert_px(&img, g.x - 1, g.y - 14, rgb(BEVEL_LO), "tab left border");
    // The rail: 2pt of focus colour above the content, the frame edge above it.
    let far = g.x + g.w - 10; // beyond the tab
    assert_px(&img, far, g.y - 1, rgb(FOCUS), "rail");
    assert_px(&img, far, g.y - 2, rgb(FOCUS), "rail");
    assert_px(&img, far, g.y - 3, rgb(BEVEL_LO), "frame top edge");
    assert_px(&img, far, g.y - 4, rgb(DESKTOP), "above the frame, beside the tab");
    // The frame's 1pt edge.
    assert_px(&img, g.x - 1, g.y + 100, rgb(BEVEL_LO), "frame left edge");
    assert_px(&img, g.x + g.w, g.y + 100, rgb(BEVEL_LO), "frame right edge");
    assert_px(&img, g.x + 100, g.y + g.h, rgb(BEVEL_LO), "frame bottom edge");
    // The hard shadow: 3pt right and down, not blurred.
    let right = g.x + g.w + 1; // first column past the frame
    assert_px(&img, right, g.y + 100, rgb(SHADOW_ON_DESKTOP), "shadow right");
    assert_px(&img, right + 2, g.y + 100, rgb(SHADOW_ON_DESKTOP), "shadow right, 3rd column");
    assert_px(&img, right + 3, g.y + 100, rgb(DESKTOP), "past the shadow");
    let bottom = g.y + g.h + 1;
    assert_px(&img, g.x + 100, bottom + 2, rgb(SHADOW_ON_DESKTOP), "shadow bottom");
    assert_px(&img, g.x + 100, bottom + 3, rgb(DESKTOP), "past the shadow");
    // Offset 3pt: the frame's left edge casts nothing straight down.
    assert_px(&img, g.x - 1, bottom, rgb(DESKTOP), "no shadow left of the offset");
    assert_px(&img, g.x + 2, bottom, rgb(SHADOW_ON_DESKTOP), "shadow starts 3pt in");
    // The frame's right shadow starts 3pt down.
    assert_px(&img, right, g.y - 3, rgb(DESKTOP), "no shadow beside the frame's top");
}

#[test]
fn decorations_gles() {
    check_decorations(None);
}

#[test]
fn decorations_pixman() {
    check_decorations(Some("pixman"));
}

#[test]
fn unfocused_tabs_are_idle() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc).title("A"));
    let a = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22).title("B"));
    c.wait_windows("b focused", |ws| ws.iter().any(|w| w.app_id == "test.b" && w.focused));
    let ws = c.windows();
    let a2 = ws.iter().find(|w| w.app_id == "test.a").unwrap();
    let b = ws.iter().find(|w| w.app_id == "test.b").unwrap();
    assert_eq!(a.geometry, a2.geometry);
    assert_ne!((a.geometry.x, a.geometry.y), (b.geometry.x, b.geometry.y), "the second window cascades");
    c.settle();
    let img = c.screenshot();
    // B's tab is amber; A's (cascaded up-left of B, so its tab shows) idle.
    assert_px(&img, b.geometry.x + 2, b.geometry.y - 14, rgb(FOCUS), "focused tab");
    assert_px(&img, a.geometry.x + 2, a.geometry.y - 14, rgb(TAB_IDLE), "idle tab");
    // A's rail isn't amber.
    let rail = img.px(a.geometry.x + 5, a.geometry.y - 1);
    assert!(!near(rail, rgb(FOCUS)), "idle rail");
}

#[test]
fn ipc_focus_raises_and_activates() {
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let _wa = c.wait_window("test.a");
    let b = c.client(Spec::new("test.b", 0x22cc22));
    let wb = c.wait_window("test.b");
    b.wait_seen("b activated", |s| s.activated);
    let wa = c.window("test.a").unwrap();
    c.ok(Request::Focus { id: wa.id });
    a.wait_seen("a activated", |s| s.activated);
    b.wait_seen("b deactivated", |s| !s.activated);
    let ws = c.windows();
    assert_eq!(ws.last().unwrap().id, wa.id, "raised to the top");
    assert!(ws.iter().find(|w| w.id == wb.id).is_some_and(|w| !w.focused));
}

#[test]
fn activating_a_hidden_app_announces_every_restored_window() {
    use aizome_ipc::{AppSel, Event};
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.editor", 0x2222cc));
    let a = c.wait_window("test.editor");
    let _b = c.client(Spec::new("test.editor", 0x22cc22));
    let windows = c.wait_windows("two editor windows", |ws| ws.len() == 2);
    let expected: std::collections::BTreeSet<_> = windows.iter().map(|w| w.id).collect();
    c.ok(Request::HideApp { app: AppSel { app_id: Some("test.editor".into()), pid: None } });
    c.wait_windows("both hidden", |ws| ws.iter().all(|w| w.hidden));
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    c.ok(Request::Focus { id: a.id });
    assert!(c.windows().iter().all(|w| !w.hidden), "the app was restored");
    let mut announced = std::collections::BTreeSet::new();
    for event in events {
        let Ok(event) = event else { break };
        if let Event::WindowChanged { window } = event
            && !window.hidden
        {
            announced.insert(window.id);
        }
        if announced == expected {
            break;
        }
    }
    assert_eq!(announced, expected, "the shell must hear that every restored window is visible");
}

#[test]
fn activating_a_stack_tab_announces_the_previous_tabs_state() {
    use aizome_ipc::Event;
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    let a = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22));
    let b = c.wait_window("test.b");
    c.ok(Request::Stack { a: a.id, b: b.id });
    let _cover = c.client(Spec::new("test.cover", 0xcc2222));
    c.wait_window("test.cover");
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    c.ok(Request::Focus { id: a.id });
    assert!(
        events.map_while(Result::ok).any(|event| {
            matches!(event, Event::WindowChanged { window } if window.id == b.id && !window.group_active)
        }),
        "the shell must hear that the previous tab is inactive"
    );
}

#[test]
fn unstacking_one_of_two_tabs_announces_the_window_left_alone() {
    use aizome_ipc::Event;
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    let a = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22));
    let b = c.wait_window("test.b");
    c.ok(Request::Stack { a: a.id, b: b.id });
    c.wait_windows("stacked", |ws| ws.iter().all(|w| w.group.is_some()));
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    c.ok(Request::Unstack { id: Some(b.id) });
    assert!(
        events.map_while(Result::ok).any(|event| {
            matches!(event, Event::WindowChanged { window } if window.id == a.id && window.group.is_none())
        }),
        "the shell must hear that the window left alone is no longer in a stack"
    );
}

#[test]
fn stacking_onto_focused_window_deactivates_host_and_announces_focus() {
    use aizome_ipc::Event;
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    let b = c.client(Spec::new("test.b", 0x22cc22));
    let wb = c.wait_window("test.b");
    c.ok(Request::Focus { id: wa.id });
    a.wait_seen("a focused before stack", |s| s.keyboard_focus && s.activated);
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    c.ok(Request::Stack { a: wa.id, b: wb.id });
    c.wait_windows("b stacked and focused", |ws| {
        ws.iter().any(|w| w.id == wb.id && w.group.is_some() && w.group_active && w.focused)
    });
    b.wait_seen("stacked window activated", |s| s.keyboard_focus && s.activated);
    a.wait_seen("host window deactivated", |s| !s.activated && !s.keyboard_focus);
    assert!(
        events.map_while(Result::ok).any(|event| matches!(event, Event::WindowFocused { id } if id == Some(wb.id))),
        "stacking onto a focused window must emit WindowFocused for the new active tab"
    );
}

#[test]
fn closing_background_tab_announces_group_dissolution() {
    use aizome_ipc::Event;
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22));
    let wb = c.wait_window("test.b");
    c.ok(Request::Stack { a: wa.id, b: wb.id });
    let _cover = c.client(Spec::new("test.cover", 0xcc2222));
    c.wait_window("test.cover");
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    a.send(Cmd::Quit);
    c.wait_windows("a closed", |ws| ws.iter().all(|w| w.id != wa.id));
    assert!(
        events.map_while(Result::ok).any(|event| {
            matches!(event, Event::WindowChanged { window } if window.id == wb.id && window.group.is_none())
        }),
        "closing one of two tabs must announce that the survivor is no longer grouped"
    );
}

#[test]
fn hiding_and_minimising_update_activation_focus_events_and_mixed_groups() {
    use aizome_ipc::{AppSel, Event};
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    let b = c.client(Spec::new("test.b", 0x22cc22));
    let wb = c.wait_window("test.b");
    c.ok(Request::Stack { a: wa.id, b: wb.id });
    c.wait_windows("stacked on b", |ws| ws.iter().any(|w| w.id == wb.id && w.group_active && w.focused));
    b.wait_seen("b active before hide", |s| s.keyboard_focus && s.activated);

    // Hiding `test.b` in mixed-app group `[a, b]` must switch the group to `a`
    // and deactivate `b` rather than vanishing `a`.
    c.ok(Request::HideApp { app: AppSel { app_id: Some("test.b".into()), pid: None } });
    c.wait_windows("a takes over active tab", |ws| {
        ws.iter().any(|w| w.id == wa.id && w.group_active && w.focused && !w.hidden)
            && ws.iter().any(|w| w.id == wb.id && w.hidden && !w.focused && !w.group_active)
    });
    a.wait_seen("a activated when sibling app hidden", |s| s.keyboard_focus && s.activated);
    b.wait_seen("b deactivated when hidden", |s| !s.activated && !s.keyboard_focus);

    // Unhiding `test.b` brings its tab back to the front and focuses it.
    c.ok(Request::ShowApp { app: AppSel { app_id: Some("test.b".into()), pid: None } });
    c.wait_windows("b shown again", |ws| ws.iter().any(|w| w.id == wb.id && !w.hidden && w.group_active && w.focused));
    b.wait_seen("b reactivated on ShowApp", |s| s.keyboard_focus && s.activated);

    // Minimising the last visible window must deactivate it and emit
    // `WindowFocused { id: None }`.
    b.send(Cmd::Quit);
    c.wait_windows("only a remains", |ws| ws.len() == 1 && ws[0].id == wa.id && ws[0].focused);
    a.wait_seen("a active before minimise", |s| s.keyboard_focus && s.activated);
    let events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
    c.ok(Request::Minimise { id: Some(wa.id) });
    c.wait_windows("a minimised", |ws| ws.len() == 1 && ws[0].minimised && !ws[0].focused);
    a.wait_seen("a deactivated on minimise", |s| !s.activated && !s.keyboard_focus);
    assert!(
        events.map_while(Result::ok).any(|event| matches!(event, Event::WindowFocused { id: None })),
        "minimising the last visible window must emit WindowFocused {{ id: None }}"
    );
}

#[test]
fn stacks_share_a_frame_and_switch() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc).title("Alpha"));
    let wa = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22).title("Beta").size(300, 200));
    let wb = c.wait_window("test.b");
    c.ok(Request::Stack { a: wa.id, b: wb.id });
    let ws = c.wait_windows("b resized into a's frame", |ws| {
        let a = ws.iter().find(|w| w.id == wa.id).unwrap();
        let b = ws.iter().find(|w| w.id == wb.id).unwrap();
        a.geometry == b.geometry && a.group.is_some() && a.group == b.group
    });
    let b = ws.iter().find(|w| w.id == wb.id).unwrap();
    assert!(b.group_active && b.focused);
    assert_eq!(b.group_members, vec![wa.id, wb.id]);
    c.settle();
    let g = b.geometry;
    let img = c.screenshot();
    assert_px(&img, g.x + 20, g.y + 20, rgb(0x22cc22), "B shows");
    // Two tabs side by side: Alpha's (background) then Beta's (focused).
    assert_px(&img, g.x + 2, g.y - 14, rgb(0x2a2e45), "Alpha's background tab");
    let row: Vec<[u8; 3]> = (g.x..g.x + g.w).map(|x| img.px(x, g.y - 14)).collect();
    let amber = row.iter().position(|p| near(*p, rgb(FOCUS))).expect("Beta's focused tab");
    assert!(amber > 64, "Beta's tab comes after Alpha's");
    // Showing Alpha (clicking its tab).
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: g.x as f64 + 30.0, y: g.y as f64 - 12.0 },
            Synthetic::Click { button: "left".into() },
        ],
    });
    c.wait_windows("alpha shows", |ws| ws.iter().any(|w| w.id == wa.id && w.group_active && w.focused));
    c.settle();
    let img = c.screenshot();
    assert_px(&img, g.x + 20, g.y + 20, rgb(0x2222cc), "A shows");
}

fn close_tabs_over_another_group(titlebar: bool) {
    let c = Compositor::start(opts(Some("pixman")));
    let mut images = Vec::new();
    for (i, color) in [0xcc2222, 0x22cc22, 0x2222cc].into_iter().enumerate() {
        let app = format!("test.image-{i}");
        let client = c.client(Spec::new(&app, color).title("Image"));
        images.push((client, c.wait_window(&app), color));
    }
    for (_, window, _) in &images[1..] {
        c.ok(Request::Stack { a: images[0].1.id, b: window.id });
    }
    let _other_a = c.client(Spec::new("test.other-a", 0x888888));
    let other_a = c.wait_window("test.other-a");
    let _other_b = c.client(Spec::new("test.other-b", 0x888888));
    let other_b = c.wait_window("test.other-b");
    c.ok(Request::Stack { a: other_a.id, b: other_b.id });
    let g = images[0].1.geometry;
    c.ok(Request::Move { id: Some(other_b.id), x: g.x, y: g.y });

    // Three tabs become two, then a single window. Before each close,
    // the other group is more recent than the tab that will survive.
    for i in 0..2 {
        let (closing, window, color) = &images[i];
        let (survivor, next, next_color) = &images[i + 1];
        c.ok(Request::Focus { id: other_b.id });
        c.ok(Request::Focus { id: window.id });
        c.settle();
        assert_px(&c.screenshot(), g.x + 200, g.y + 150, rgb(*color), "image group starts on top");
        if titlebar {
            c.ok(Request::Synthesize {
                events: vec![
                    Synthetic::PointerMotion { x: g.x as f64 + 10.0, y: g.y as f64 - 14.0 },
                    Synthetic::Click { button: "left".into() },
                ],
            });
            closing.wait_seen("titlebar requested close", |s| s.close_requested);
        } else {
            closing.send(Cmd::Quit);
        }
        let ws = c.wait_windows("tab closed", |ws| ws.iter().all(|w| w.id != window.id));
        assert!(ws.iter().any(|w| w.id == next.id && w.focused), "focus must stay with the image group: {ws:?}");
        survivor.wait_seen("remaining image takes keyboard focus", |s| s.keyboard_focus && s.activated);
        c.settle();
        assert_px(&c.screenshot(), g.x + 200, g.y + 150, rgb(*next_color), "remaining image stays on top");
    }
    images[2].0.send(Cmd::Quit);
    c.wait_windows("last image closed, other group focused", |ws| {
        ws.len() == 2 && ws.iter().any(|w| w.id == other_b.id && w.focused)
    });
}

#[test]
fn closing_group_tabs_from_the_client_keeps_the_group_on_top() {
    close_tabs_over_another_group(false);
}

#[test]
fn closing_group_tabs_with_the_titlebar_keeps_the_group_on_top() {
    close_tabs_over_another_group(true);
}

#[test]
fn desks_hide_and_show_windows() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0xcc2222));
    let wa = c.wait_window("test.a");
    c.settle();
    let g = wa.geometry;
    let img = c.screenshot();
    assert_px(&img, g.x + 10, g.y + 10, rgb(0xcc2222), "on desk 1");
    c.ok(Request::SetDesk { desk: DeskSel::Index(2), output: None });
    c.settle();
    let img = c.screenshot();
    assert_px(&img, g.x + 10, g.y + 10, rgb(DESKTOP), "gone on desk 2");
    assert_px(&img, g.x + 2, g.y - 14, rgb(DESKTOP), "its tab too");
    c.ok(Request::MoveToDesk { id: Some(wa.id), desk: DeskSel::Index(2), follow: false });
    c.settle();
    let img = c.screenshot();
    assert_px(&img, g.x + 10, g.y + 10, rgb(0xcc2222), "moved to desk 2");
    let w = c.window("test.a").unwrap();
    assert_eq!(w.desk, Some(2));
}

#[test]
fn clicking_focuses_and_dragging_the_tab_moves() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22));
    c.wait_windows("b focused", |ws| ws.iter().any(|w| w.app_id == "test.b" && w.focused));
    // Click A's content where B doesn't cover it.
    let p = (wa.geometry.x as f64 + 5.0, wa.geometry.y as f64 + 5.0);
    c.ok(Request::Synthesize {
        events: vec![Synthetic::PointerMotion { x: p.0, y: p.1 }, Synthetic::Click { button: "left".into() }],
    });
    c.wait_windows("a focused by a click", |ws| ws.iter().any(|w| w.id == wa.id && w.focused));
    // Drag A by its tab, on the title just past the close box: the tab is
    // only as wide as the title, so further along, in Archivo, is the
    // zoom box.
    let tab = (wa.geometry.x as f64 + 30.0, wa.geometry.y as f64 - 12.0);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: tab.0, y: tab.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: tab.0 + 20.0, y: tab.1 + 10.0 },
            Synthetic::PointerMotion { x: tab.0 + 100.0, y: tab.1 + 50.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    let w = c.window("test.a").unwrap();
    assert_eq!((w.geometry.x, w.geometry.y), (wa.geometry.x + 100, wa.geometry.y + 50));
}

#[test]
fn the_close_box_closes() {
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    let close = (wa.geometry.x as f64 + 10.0, wa.geometry.y as f64 - 14.0);
    c.ok(Request::Synthesize {
        events: vec![Synthetic::PointerMotion { x: close.0, y: close.1 }, Synthetic::Click { button: "left".into() }],
    });
    a.wait_seen("close", |s| s.close_requested);
    c.wait_windows("closed", |ws| ws.is_empty());
}

#[test]
fn client_side_decorations_get_the_tab_only() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.csd", 0x22cccc).csd());
    let w = c.wait_window("test.csd");
    assert!(w.client_side_decorations);
    c.settle();
    let g = w.geometry;
    let img = c.screenshot();
    assert_px(&img, g.x + 2, g.y - 10, rgb(FOCUS), "the tab sits right on the content");
    assert_px(&img, g.x + 2, g.y + 2, rgb(0x22cccc), "no rail over the content");
    assert_px(&img, g.x - 1, g.y + 100, rgb(DESKTOP), "no frame");
}

#[test]
fn ipc_resize_keeps_to_the_clients_minimum() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.min", 0x2222cc).min_size(320, 240));
    let w = c.wait_window("test.min");
    c.ok(Request::Resize { id: Some(w.id), rect: aizome_ipc::Rect::new(100, 100, 200, 100) });
    let ws = c.wait_windows("resized", |ws| ws[0].geometry.x == 100);
    assert_eq!(ws[0].geometry, aizome_ipc::Rect::new(100, 100, 320, 240), "no smaller than the client allows");
}

#[test]
fn fill_takes_the_usable_area() {
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc));
    let wa = c.wait_window("test.a");
    c.ok(Request::Fill { id: Some(wa.id), state: Some(true) });
    a.wait_seen("maximized", |s| s.maximized && s.size == (1280 - 2, 800 - 26));
    let w = c.wait_windows("filled", |ws| ws[0].fill && ws[0].geometry.w == 1278);
    assert_eq!(w[0].geometry, aizome_ipc::Rect::new(1, 25, 1278, 774));
    c.ok(Request::Fill { id: Some(wa.id), state: Some(false) });
    a.wait_seen("restored", |s| !s.maximized && s.size == (400, 300));
}

#[test]
fn idle_means_no_frames() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    c.wait_window("test.a");
    c.settle();
    let before = frames(&c);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let after = frames(&c);
    assert_eq!(before, after, "nothing changed, nothing drawn");
    // Moving a window draws, without the client redrawing.
    let w = c.window("test.a").unwrap();
    c.ok(Request::Move { id: Some(w.id), x: w.geometry.x + 30, y: w.geometry.y });
    c.settle();
    assert!(frames(&c) > after);
}

fn frames(c: &Compositor) -> u64 {
    match c.request(Request::Stats { reset: false }) {
        aizome_ipc::Response::Stats { stats } => stats.outputs[0].frames_rendered,
        r => panic!("{r:?}"),
    }
}

#[test]
fn austere_has_no_shadow() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0xcc2222));
    let w = c.wait_window("test.a");
    c.settle();
    let g = w.geometry;
    let img = c.screenshot();
    assert_px(&img, g.x + g.w + 1, g.y + 100, rgb(DESKTOP), "no shadow right");
    assert_px(&img, g.x + 100, g.y + g.h + 2, rgb(DESKTOP), "no shadow below");
    assert_px(&img, g.x + 2, g.y - 14, rgb(FOCUS), "the tab is still there");
}

#[test]
fn long_titles_keep_the_tab_short() {
    let c = Compositor::start(opts(None));
    let long = "callen@ganymede: ~/work/a/very/long/path/that/goes/on/and/on/for/ever/and/ever/sidestep";
    let _a = c.client(Spec::new("test.a", 0xcc2222).size(900, 300).title(long));
    let w = c.wait_window("test.a");
    c.settle();
    let g = w.geometry;
    let img = c.screenshot();
    // A lone tab is at most 360pt wide: past that, the frame's top edge.
    assert_px(&img, g.x - 1 + 359, g.y - 14, rgb(BEVEL_LO), "the tab's right border");
    assert_px(&img, g.x - 1 + 365, g.y - 14, rgb(DESKTOP), "beside the tab");
}

#[test]
fn dragging_a_tab_onto_another_stacks_them() {
    let c = Compositor::start(Options { settings: "", ..Default::default() });
    let _a = c.client(Spec::new("test.a", 0x2222cc).title("cargo test"));
    let wa = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22).title("sidestep").size(500, 350));
    let wb = c.wait_window("test.b");
    // Move B well away so the windows don't overlap.
    c.ok(Request::Move { id: Some(wb.id), x: 700, y: 400 });
    c.ok(Request::Move { id: Some(wa.id), x: 100, y: 100 });
    c.ok(Request::Focus { id: wa.id });
    c.settle();
    // Grab A's tab and carry it just past the end of B's tab.
    let start = (130.0, 100.0 - 12.0);
    let over = (700.0 + 140.0, 400.0 - 12.0);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: start.0, y: start.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: start.0 + 30.0, y: start.1 + 30.0 },
            Synthetic::PointerMotion { x: over.0, y: over.1 },
        ],
    });
    c.settle();
    let img = c.screenshot();
    keep(&img, "drag-to-stack");
    // The dashed amber slot after B's tab.
    let row: Vec<[u8; 3]> = (700..1200).map(|x| img.px(x, 400 - 25)).collect();
    assert!(row.iter().any(|p| near(*p, rgb(FOCUS))), "a dashed amber slot along the tab row");
    c.ok(Request::Synthesize { events: vec![Synthetic::PointerButton { button: "left".into(), pressed: false }] });
    let ws = c.wait_windows("stacked", |ws| ws.iter().all(|w| w.group.is_some()));
    let a = ws.iter().find(|w| w.id == wa.id).unwrap();
    let b = ws.iter().find(|w| w.id == wb.id).unwrap();
    assert_eq!(a.group, b.group);
    assert!(a.group_active && a.focused, "the dragged window shows");
    assert_eq!(a.group_members, vec![wb.id, wa.id]);
    c.wait_windows("a takes b's frame", |ws| ws.iter().all(|w| w.geometry == b.geometry));
    c.settle();
    keep(&c.screenshot(), "stacked");
    // Dragging the background tab (B) away tears it out.
    let tab_b = (701.0 + 20.0, 400.0 - 12.0);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: tab_b.0, y: tab_b.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: tab_b.0 + 20.0, y: tab_b.1 + 60.0 },
            Synthetic::PointerMotion { x: tab_b.0 - 400.0, y: tab_b.1 + 100.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    let ws = c.wait_windows("unstacked", |ws| ws.iter().all(|w| w.group.is_none()));
    let b = ws.iter().find(|w| w.id == wb.id).unwrap();
    assert_eq!((b.geometry.x, b.geometry.y), (300, 500));
}

#[test]
fn alt_dragging_the_showing_tab_left_puts_it_between_or_first() {
    let c = Compositor::start(Options { settings: "", ..Default::default() });
    let _a = c.client(Spec::new("test.a", 0x2222cc).title("A"));
    let wa = c.wait_window("test.a");
    let _b = c.client(Spec::new("test.b", 0x22cc22).title("B"));
    let wb = c.wait_window("test.b");
    let _c = c.client(Spec::new("test.c", 0xcc2222).title("C"));
    let wc = c.wait_window("test.c");
    c.ok(Request::Move { id: Some(wa.id), x: 200, y: 200 });
    c.ok(Request::Stack { a: wa.id, b: wb.id });
    c.ok(Request::Stack { a: wa.id, b: wc.id });
    let ws = c.wait_windows("three stacked", |ws| {
        ws.iter().all(|w| w.group_members == vec![wa.id, wb.id, wc.id] && w.geometry == ws[0].geometry)
    });
    let g = ws[0].geometry;
    c.settle();
    // Three tabs as wide as each other along the frame's top, C's last.
    let (fx, ty) = (g.x as f64 - 1.0, g.y - 14);
    let img = c.screenshot();
    let row: Vec<[u8; 3]> = (g.x..g.x + g.w).map(|x| img.px(x, ty)).collect();
    let tab = row.iter().position(|p| near(*p, rgb(FOCUS))).expect("C's focused tab") as f64 / 2.0;
    assert!(tab >= 48.0, "C's tab comes after two others");
    let at = |i: f64| fx + tab * i;
    // A tab's own colour: past its left border, before its glyph.
    let inside = |i: f64| (at(i) + 3.0) as i32;
    let order = |what: &str, members: Vec<u64>| {
        let ws = c.wait_windows(what, |ws| ws.iter().all(|w| w.group_members == members));
        let shown = ws.iter().find(|w| w.id == wc.id).unwrap();
        assert!(shown.group_active && shown.focused, "the dropped tab shows");
        assert!(ws.iter().all(|w| w.geometry == g), "in the group's frame");
    };
    // ⌥-drag C to B's left half: it'll go between A and B, and B makes room.
    let ty_f = ty as f64;
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: at(2.5), y: ty_f },
            Synthetic::Key { key: "alt".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: at(2.0), y: ty_f + 20.0 },
            Synthetic::PointerMotion { x: at(1.25), y: ty_f },
        ],
    });
    c.settle();
    let img = c.screenshot();
    keep(&img, "drag-between-tabs");
    assert_px(&img, inside(0.0), ty, rgb(0x2a2e45), "A's tab stays first");
    assert_px(&img, inside(2.0), ty, rgb(TAB_IDLE), "B's tab moves along for it");
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerButton { button: "left".into(), pressed: false },
            Synthetic::Key { key: "alt".into(), pressed: false },
        ],
    });
    order("C between A and B", vec![wa.id, wc.id, wb.id]);
    // A separate gesture, outside the tab's double-click interval.
    std::thread::sleep(std::time::Duration::from_millis(450));
    c.settle();
    // ⌥-drag C to A's left half: it'll go first, and both make room.
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: at(1.5), y: ty_f },
            Synthetic::Key { key: "alt".into(), pressed: true },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: at(1.0), y: ty_f + 20.0 },
            Synthetic::PointerMotion { x: at(0.1), y: ty_f },
        ],
    });
    c.settle();
    let img = c.screenshot();
    keep(&img, "drag-before-tabs");
    assert_px(&img, inside(1.0), ty, rgb(TAB_IDLE), "A's tab moves along for it");
    assert_px(&img, inside(2.0), ty, rgb(0x2a2e45), "so does B's");
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerButton { button: "left".into(), pressed: false },
            Synthetic::Key { key: "alt".into(), pressed: false },
        ],
    });
    order("C first", vec![wc.id, wa.id, wb.id]);
    c.settle();
    keep(&c.screenshot(), "dropped-before-tabs");
}

/// Runs a tool against the compositor if it's installed.
fn tool(c: &Compositor, cmd: &str, args: &[&str]) -> Option<std::process::Output> {
    let found =
        std::process::Command::new("sh").arg("-c").arg(format!("command -v {cmd}")).output().ok()?.status.success();
    if !found {
        eprintln!("{cmd} isn't installed; skipping");
        return None;
    }
    std::process::Command::new(cmd)
        .args(args)
        .env("WAYLAND_DISPLAY", &c.socket)
        .env("XDG_RUNTIME_DIR", &c.dir)
        .output()
        .ok()
}

#[test]
fn grim_wlr_randr_and_lswt_work() {
    let c = Compositor::start(Options { outputs: &["1280x800@1", "1024x768@1"], ..Default::default() });
    let _a = c.client(Spec::new("test.a", 0xcc2222).title("Screencopy"));
    let w = c.wait_window("test.a");
    c.settle();
    // wlr-screencopy.
    let shot = c.dir.join("grim.png");
    if let Some(out) = tool(&c, "grim", &["-o", "HEADLESS-1", shot.to_str().unwrap()]) {
        assert!(out.status.success(), "grim: {}", String::from_utf8_lossy(&out.stderr));
        let img = Image::load(&shot);
        assert_eq!((img.width, img.height), (1280, 800));
        assert_px(&img, w.geometry.x + 50, w.geometry.y + 50, rgb(0xcc2222), "grim sees the window");
    }
    // wlr-output-management.
    if let Some(out) = tool(&c, "wlr-randr", &["--output", "HEADLESS-2", "--pos", "1280,100", "--scale", "2"]) {
        assert!(out.status.success(), "wlr-randr: {}", String::from_utf8_lossy(&out.stderr));
        let aizome_ipc::Response::Outputs { outputs } = c.request(Request::Outputs) else { panic!() };
        let o = outputs.iter().find(|o| o.name == "HEADLESS-2").unwrap();
        assert_eq!((o.logical.x, o.logical.y, o.scale), (1280, 100, 2.0));
        assert_eq!((o.logical.w, o.logical.h), (512, 384));
    }
    // wlr-foreign-toplevel-management.
    if let Some(out) = tool(&c, "lswt", &[]) {
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("test.a") && text.contains("Screencopy"), "lswt: {text}");
    }
}

#[test]
fn dragging_the_frame_edge_resizes() {
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.a", 0x2222cc).size(400, 300));
    let w = c.wait_window("test.a");
    let g = w.geometry;
    // The bottom-right corner, just outside the frame.
    let corner = ((g.x + g.w + 3) as f64, (g.y + g.h + 3) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: corner.0, y: corner.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: corner.0 + 60.0, y: corner.1 + 40.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    a.wait_seen("resized", |s| s.size == (460, 340));
    let w2 = c.wait_windows("the model follows", |ws| ws[0].geometry.w == 460);
    assert_eq!((w2[0].geometry.x, w2[0].geometry.y), (g.x, g.y), "the top-left stays");
    // From the left edge the right edge stays put.
    let left = ((g.x - 3) as f64, (g.y + 150) as f64);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion { x: left.0, y: left.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: left.0 + 50.0, y: left.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
        ],
    });
    let ws = c.wait_windows("narrower", |ws| ws[0].geometry.w == 410);
    assert_eq!(ws[0].geometry.x + ws[0].geometry.w, g.x + 460, "anchored on the right");
}

#[test]
fn shift_dragging_a_tab_slides_it_along_the_top() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc).size(600, 300).title("Slide"));
    let w = c.wait_window("test.a");
    let g = w.geometry;
    let tab = (g.x as f64 + 40.0, g.y as f64 - 12.0);
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::Key { key: "shift".into(), pressed: true },
            Synthetic::PointerMotion { x: tab.0, y: tab.1 },
            Synthetic::PointerButton { button: "left".into(), pressed: true },
            Synthetic::PointerMotion { x: tab.0 + 200.0, y: tab.1 + 30.0 },
            Synthetic::PointerButton { button: "left".into(), pressed: false },
            Synthetic::Key { key: "shift".into(), pressed: false },
        ],
    });
    c.settle();
    let img = c.screenshot();
    // The window didn't move; its tab now starts 200pt in.
    let w2 = c.window("test.a").unwrap();
    assert_eq!(w2.geometry, g);
    assert_px(&img, g.x + 5, g.y - 14, rgb(DESKTOP), "the tab left its corner");
    assert_px(&img, g.x + 200 + 2, g.y - 14, rgb(FOCUS), "and sits 200pt along");
}

#[test]
fn settings_apply_live() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    let w = c.wait_window("test.a");
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 2, w.geometry.y - 14, rgb(FOCUS), "Night's amber");
    std::fs::write(
        c.dir.join("config/aizome/settings.toml"),
        "[appearance]\ntheme = \"day\"\nfocus = \"cyan\"\neffects = \"austere\"\n",
    )
    .unwrap();
    c.ok(Request::ReloadConfig);
    c.settle();
    let img = c.screenshot();
    assert_px(&img, w.geometry.x + 2, w.geometry.y - 14, rgb(0x8fd8f7), "Day's cyan");
    assert_px(&img, 3, 3, rgb(0xc9cde0), "Day's desktop");
}

#[test]
fn windows_reopen_where_their_app_left_them() {
    let c = Compositor::start(opts(None));
    let a = c.client(Spec::new("test.remember", 0x2222cc).size(500, 320));
    let w = c.wait_window("test.remember");
    c.ok(Request::Move { id: Some(w.id), x: 77, y: 99 });
    c.wait_windows("moved", |ws| ws[0].geometry.x == 77);
    drop(a);
    c.wait_windows("closed", |ws| ws.is_empty());
    let _b = c.client(Spec::new("test.remember", 0x2222cc).size(500, 320));
    let w = c.wait_window("test.remember");
    assert_eq!((w.geometry.x, w.geometry.y), (77, 99));
}

/// The windows once one titled `title` has opened and everything has settled.
fn opened(c: &Compositor, title: &str) -> Vec<aizome_ipc::WindowInfo> {
    c.wait_windows(title, |ws| ws.iter().any(|w| w.title == title));
    c.settle();
    c.windows()
}

fn titled(ws: &[aizome_ipc::WindowInfo], title: &str) -> aizome_ipc::WindowInfo {
    ws.iter().find(|w| w.title == title).unwrap_or_else(|| panic!("no window titled {title}: {ws:?}")).clone()
}

#[test]
fn a_utility_window_stays_out_of_its_apps_tabs() {
    // New windows of the focused app open as tabs on it (the default).
    let c = Compositor::start(opts(None));
    let _main = c.client(Spec::new("test.notes", 0x2222cc).title("Notes").size(500, 320));
    let main = c.wait_window("test.notes");
    assert!(main.focused, "{main:?}");
    // A utility window of that app (its tag says so) opens by itself, at
    // its own size, and takes the focus as any new window does.
    let _sticky = c.client(Spec::new("test.notes", 0xcccc22).title("Sticky").size(260, 240).tag("utility"));
    let ws = opened(&c, "Sticky");
    let sticky = titled(&ws, "Sticky");
    assert!(ws.iter().all(|w| w.group.is_none()), "the sticky is no tab on the main window: {ws:?}");
    assert_eq!((sticky.geometry.w, sticky.geometry.h), (260, 240), "{sticky:?}");
    assert!(sticky.focused, "{sticky:?}");
    assert_eq!(titled(&ws, "Notes").geometry, main.geometry, "the main window is as it was");
    // An ordinary window of the app opening while the sticky has the focus
    // is no tab on the sticky.
    let _second = c.client(Spec::new("test.notes", 0x22cc22).title("Second").size(500, 320));
    let ws = opened(&c, "Second");
    assert!(ws.iter().all(|w| w.group.is_none()), "nothing opens as a tab on a utility window: {ws:?}");
    // With an ordinary window focused, the app's next ordinary window is
    // its tab as before, and another utility window is not.
    c.ok(Request::Focus { id: main.id });
    c.wait_windows("the main window focused", |ws| titled(ws, "Notes").focused);
    let _third = c.client(Spec::new("test.notes", 0xcc2222).title("Third").size(500, 320));
    let ws = opened(&c, "Third");
    let (main, third) = (titled(&ws, "Notes"), titled(&ws, "Third"));
    assert!(third.group.is_some() && third.group == main.group, "an ordinary second window still joins: {ws:?}");
    assert!(third.group_active && third.focused, "{third:?}");
    let _palette = c.client(Spec::new("test.notes", 0xcc22cc).title("Palette").size(200, 120).tag("utility"));
    let ws = opened(&c, "Palette");
    assert_eq!(titled(&ws, "Notes").group_members, vec![main.id, third.id], "{ws:?}");
    for alone in ["Sticky", "Second", "Palette"] {
        assert!(titled(&ws, alone).group.is_none(), "{alone}: {ws:?}");
    }
    // By hand a utility window stacks as any window does.
    c.ok(Request::Stack { a: sticky.id, b: titled(&ws, "Palette").id });
    c.wait_windows("stacked by hand", |ws| {
        let (s, p) = (titled(ws, "Sticky"), titled(ws, "Palette"));
        s.group.is_some() && s.group == p.group
    });
}

#[test]
fn a_tag_that_is_not_utility_changes_nothing() {
    let c = Compositor::start(opts(None));
    let _main = c.client(Spec::new("test.notes", 0x2222cc).title("Notes").tag("main window"));
    let main = c.wait_window("test.notes");
    let _second = c.client(Spec::new("test.notes", 0x22cc22).title("Second").tag("settings"));
    let ws = opened(&c, "Second");
    let second = titled(&ws, "Second");
    assert!(second.group.is_some() && second.group == titled(&ws, "Notes").group, "{ws:?}");
    assert_eq!(titled(&ws, "Notes").group_members, vec![main.id, second.id]);
}

#[test]
fn a_utility_window_neither_takes_nor_leaves_its_apps_place() {
    let c = Compositor::start(opts(None));
    let place = aizome_ipc::Rect::new(77, 99, 640, 420);
    // The app's window is left at a place and size of the user's choosing.
    let a = c.client(Spec::new("test.meters", 0x2222cc).size(400, 300));
    let w = c.wait_window("test.meters");
    c.ok(Request::Resize { id: Some(w.id), rect: place });
    c.wait_windows("resized", |ws| ws[0].geometry == place);
    drop(a);
    c.wait_windows("closed", |ws| ws.is_empty());
    // A utility window of the app opens at its own size, placed as a new
    // window is, not where and as large as the app's window was.
    let u = c.client(Spec::new("test.meters", 0xcccc22).title("Meters").size(260, 240).tag("utility"));
    let ws = opened(&c, "Meters");
    let g = ws[0].geometry;
    assert_eq!((g.w, g.h), (260, 240), "{ws:?}");
    assert_ne!((g.x, g.y), (place.x, place.y), "{ws:?}");
    // Moved and closed, it leaves the app's place alone: the app's next
    // window opens where its last ordinary one was.
    c.ok(Request::Move { id: Some(ws[0].id), x: 900, y: 500 });
    c.wait_windows("moved", |ws| ws[0].geometry.x == 900);
    drop(u);
    c.wait_windows("closed", |ws| ws.is_empty());
    let _b = c.client(Spec::new("test.meters", 0x2222cc).size(400, 300));
    let w = c.wait_window("test.meters");
    assert_eq!(w.geometry, place, "{w:?}");
}

#[test]
fn an_unmapped_toplevel_forgets_its_tag() {
    let c = Compositor::start(opts(None));
    let _main = c.client(Spec::new("test.notes", 0x2222cc).title("Notes").size(500, 320));
    let main = c.wait_window("test.notes");
    let palette = c.client(Spec::new("test.notes", 0xcc22cc).title("Palette").size(200, 120).tag("utility"));
    let ws = opened(&c, "Palette");
    assert!(ws.iter().all(|w| w.group.is_none()), "a palette by itself: {ws:?}");
    let unmap = || {
        palette.send(Cmd::Unmap);
        c.wait_windows("the palette unmapped", |ws| ws.iter().all(|w| w.title != "Palette"));
        c.ok(Request::Focus { id: main.id });
        c.wait_windows("the main window focused", |ws| titled(ws, "Notes").focused);
    };
    // Unmapped, a toplevel is as it was when made: the tag was that
    // mapping's. Mapped again with none, it is an ordinary window of the
    // app, and opens as a tab on the app's focused window.
    unmap();
    palette.send(Cmd::Remap { tag: None, size: (500, 320) });
    let ws = opened(&c, "Palette");
    let again = titled(&ws, "Palette");
    assert!(again.group.is_some() && again.group == titled(&ws, "Notes").group, "untagged now, it joins: {ws:?}");
    // Tagged as it maps once more, it is by itself again, at its own size
    // (not the size it had as a tab).
    unmap();
    palette.send(Cmd::Remap { tag: Some("utility".into()), size: (200, 120) });
    let ws = opened(&c, "Palette");
    let again = titled(&ws, "Palette");
    assert!(ws.iter().all(|w| w.group.is_none()), "tagged again, it is by itself: {ws:?}");
    assert_eq!((again.geometry.w, again.geometry.h), (200, 120), "{again:?}");
}

#[test]
fn a_new_toplevel_on_a_surface_starts_untagged() {
    let c = Compositor::start(opts(None));
    let _main = c.client(Spec::new("test.notes", 0x2222cc).title("Notes").size(500, 320));
    c.wait_window("test.notes");
    // A palette's toplevel, tagged, goes before it draws, and its surface
    // gets a document's toplevel with no tag. (Nothing is unmapped here:
    // the tag has to go with the toplevel.)
    let reused =
        c.client(Spec::new("test.notes", 0xcc22cc).title("Palette").size(200, 120).tag("utility").defer_mapping());
    reused.wait_seen("the palette's first configure", |s| s.configures >= 1);
    reused.send(Cmd::Renew { title: "Document".into(), tag: None, size: (500, 320) });
    reused.send(Cmd::Map);
    let ws = opened(&c, "Document");
    let document = titled(&ws, "Document");
    assert!(
        document.group.is_some() && document.group == titled(&ws, "Notes").group,
        "the document is an ordinary window, a tab on the app's focused one: {ws:?}"
    );
}

#[test]
fn a_toplevel_mapped_again_as_a_utility_window_takes_its_own_size() {
    let c = Compositor::start(opts(None));
    // A document, left at a size of the user's choosing, then unmapped.
    let a = c.client(Spec::new("test.meters", 0x2222cc).title("Meters").size(400, 300));
    let w = c.wait_window("test.meters");
    c.ok(Request::Resize { id: Some(w.id), rect: aizome_ipc::Rect::new(77, 99, 650, 475) });
    c.wait_windows("resized", |ws| (ws[0].geometry.w, ws[0].geometry.h) == (650, 475));
    a.send(Cmd::Unmap);
    c.wait_windows("unmapped", |ws| ws.is_empty());
    // The same toplevel maps again as a utility window: at the size it
    // draws, not the size its last configure as a document named.
    a.send(Cmd::Remap { tag: Some("utility".into()), size: (211, 177) });
    let ws = opened(&c, "Meters");
    let g = ws[0].geometry;
    assert_eq!((g.w, g.h), (211, 177), "{ws:?}");
}

#[test]
fn the_screenshot_chord_saves_and_announces() {
    let c = Compositor::start(opts(None));
    let _a = c.client(Spec::new("test.a", 0x2222cc));
    c.wait_window("test.a");
    let mut events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    c.ok(Request::Synthesize { events: vec![Synthetic::Chord { keys: "super+shift+3".into() }] });
    let path = events.by_ref().find_map(|e| match e {
        Ok(aizome_ipc::Event::ScreenshotTaken { path }) => Some(path),
        _ => None,
    });
    let path = std::path::PathBuf::from(path.expect("a screenshot event"));
    assert!(path.starts_with(c.dir.join("home/Pictures/Screenshots")), "{}", path.display());
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("Screenshot ") && name.contains(" at ") && name.ends_with(".png"), "{name}");
    let img = Image::load(&path);
    assert_eq!((img.width, img.height), (1280, 800));
}

#[test]
fn the_settings_file_is_watched() {
    let c = Compositor::start(opts(None));
    let mut events = aizome_ipc::Client::connect_to(&c.ipc).unwrap().events().unwrap();
    events.stream().set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(
        c.dir.join("config/aizome/settings.toml"),
        "[appearance]\neffects = \"austere\"\n[[desks]]\nname = \"Mail\"\n[[desks]]\nname = \"Build\"\nfolder = \"~/work\"\n",
    )
    .unwrap();
    let changed = events.by_ref().any(|e| matches!(e, Ok(aizome_ipc::Event::ConfigChanged)));
    assert!(changed, "config-changed without a reload request");
    let aizome_ipc::Response::Desks { desks, .. } = c.request(Request::Desks) else { panic!() };
    let names: Vec<&str> = desks.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["Mail", "Build"]);
    assert_eq!(desks[1].folder.as_deref(), Some("~/work"));
}

#[test]
fn programs_started_here_know_the_session_isnt_real() {
    // So the shell doesn't take over the machine's polkit agent, sleep or
    // locking from a test.
    let c = Compositor::start(opts(None));
    let out = c.dir.join("env");
    let script = format!(
        "printf '%s %s' \"$XDG_CURRENT_DESKTOP\" \"$AIZOME_SESSION\" > {}.tmp && mv {0}.tmp {0}",
        out.display()
    );
    c.ok(Request::Spawn { argv: vec!["sh".into(), "-c".into(), script], cwd: None, in_desk_folder: false });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !out.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(&out).unwrap_or_default(), "Aizome 0");
}

#[test]
fn keyring_prompt_floats_and_keeps_focus_as_startup_windows_open() {
    let c = Compositor::start(opts(None));
    let prompt = c.client(Spec::new("gcr-prompter", 0xcc4444).size(380, 220).csd());
    let pw = c.wait_window("gcr-prompter");
    assert!(pw.float, "gcr-prompter must float by default");
    assert!(pw.focused, "gcr-prompter must start focused");
    prompt.wait_seen("prompt holds Wayland keyboard focus", |s| s.keyboard_focus);

    // Ordinary, pre-map fullscreen, and post-map client fullscreen startup apps
    // must not steal Wayland keyboard focus from or visually bury the prompt.
    let browser = c.client(Spec::new("brave-browser", 0x2244aa).size(900, 650));
    let bw = c.wait_window("brave-browser");
    assert!(!bw.float);
    assert!(!bw.focused, "startup window must not steal focus from gcr-prompter");
    assert!(!browser.seen().keyboard_focus);

    let fullscreen_app = c.client(Spec::new("startup-full", 0x22aa44).fullscreen(None));
    let fw = c.wait_window("startup-full");
    assert!(fw.fullscreen);
    assert!(!fw.focused, "pre-map fullscreen startup app must not bury gcr-prompter");

    // Post-map client fullscreen request from browser also must not steal focus.
    browser.send(Cmd::Fullscreen(true, None));
    c.wait_windows("browser entered fullscreen unfocused", |ws| {
        ws.iter().any(|w| w.id == bw.id && w.fullscreen && !w.focused)
    });
    let cur_prompt = c.window("gcr-prompter").unwrap();
    assert!(cur_prompt.focused && cur_prompt.float, "prompt stayed focused and floating: {cur_prompt:?}");
    assert!(prompt.seen().keyboard_focus, "prompt kept Wayland keyboard focus");
    let g = cur_prompt.geometry;
    let img = c.screenshot();
    assert_px(&img, g.x + g.w / 2, g.y + g.h / 2, rgb(0xcc4444), "gcr-prompter stays visible on top");
    browser.send(Cmd::Fullscreen(false, None));
    c.wait_windows("browser exited fullscreen", |ws| ws.iter().any(|w| w.id == bw.id && !w.fullscreen));

    // A second overlapping auth prompt must neither steal focus nor visually
    // cover the already-focused prompt.
    let competing = c.client(Spec::new("gcr-prompter", 0x44cc44).title("Second Prompt").size(500, 360).csd());
    let cw = c
        .wait_windows("competing prompt mapped unfocused", |ws| {
            ws.iter().any(|w| w.title == "Second Prompt" && w.float && !w.focused)
        })
        .into_iter()
        .find(|w| w.title == "Second Prompt")
        .unwrap();
    c.ok(Request::Move { id: Some(cw.id), x: g.x - 40, y: g.y - 40 });
    assert!(prompt.seen().keyboard_focus, "first prompt kept Wayland keyboard focus over competing prompt");
    let img_comp = c.screenshot();
    assert_px(
        &img_comp,
        g.x + g.w / 2,
        g.y + g.h / 2,
        rgb(0xcc4444),
        "focused gcr-prompter stays rendered above competing overlapping prompt",
    );
    drop(competing);
    c.wait_windows("competing prompt closed", |ws| ws.iter().all(|w| w.id != cw.id));

    // Explicit IPC Request::Fullscreen still focuses the requested window.
    c.ok(Request::Fullscreen { id: Some(bw.id), state: Some(true) });
    c.wait_windows("explicit IPC fullscreen focused browser", |ws| {
        ws.iter().any(|w| w.id == bw.id && w.fullscreen && w.focused)
    });
    c.ok(Request::Fullscreen { id: Some(bw.id), state: Some(false) });
    c.wait_windows("browser left fullscreen", |ws| ws.iter().any(|w| w.id == bw.id && !w.fullscreen));

    // Explicit focus still reaches another window (e.g. a password manager),
    // while gcr-prompter remains floating on top.
    c.ok(Request::Focus { id: pw.id });
    prompt.wait_seen("prompt refocused", |s| s.keyboard_focus);
    c.ok(Request::Focus { id: bw.id });
    c.wait_windows("user focused browser", |ws| ws.iter().any(|w| w.id == bw.id && w.focused));
    browser.wait_seen("browser got Wayland keyboard focus", |s| s.keyboard_focus);
    let img2 = c.screenshot();
    assert_px(&img2, g.x + g.w / 2, g.y + g.h / 2, rgb(0xcc4444), "gcr-prompter stays floating above browser");

    // Closing a *focused* prompt restores Wayland keyboard focus to the previous
    // window.
    c.ok(Request::Focus { id: pw.id });
    prompt.wait_seen("prompt focused before close", |s| s.keyboard_focus);
    drop(prompt);
    c.wait_windows("prompt closed and browser refocused", |ws| {
        ws.iter().all(|w| w.app_id != "gcr-prompter") && ws.iter().any(|w| w.id == bw.id && w.focused)
    });
    browser.wait_seen("browser regained Wayland keyboard focus after prompt closed", |s| s.keyboard_focus);
    drop(browser);
    drop(fullscreen_app);
}

#[test]
fn late_auth_prompt_app_id_and_cross_display_fullscreen() {
    let c = Compositor::start(Options { outputs: &["1280x800@1", "1280x800@1"], ..Default::default() });
    // Two initially-unidentified windows (empty app_id) must not auto-tab
    // together; when the second sets SshAskpass (x11-ssh-askpass via
    // xwayland-satellite), it floats and keeps focus on display 1.
    let other_anon = c.client(Spec::new("", 0x334455).title("Anon One").size(500, 400));
    let _a1 = c.wait_windows("first anon mapped", |ws| ws.iter().any(|w| w.title == "Anon One"));
    let askpass = c.client(Spec::new("", 0xdd5533).title("SSH Passphrase").size(360, 200));
    let ap = c
        .wait_windows("second anon mapped", |ws| ws.iter().any(|w| w.title == "SSH Passphrase"))
        .into_iter()
        .find(|w| w.title == "SSH Passphrase")
        .unwrap();
    assert!(ap.group.is_none(), "empty app_id windows must not auto-tab: {ap:?}");
    askpass.send(Cmd::AppId("SshAskpass".into()));
    let ap = c
        .wait_windows("askpass promoted on late AppIdChanged", |ws| {
            ws.iter().any(|w| w.id == ap.id && w.app_id == "SshAskpass" && w.float && w.focused)
        })
        .into_iter()
        .find(|w| w.id == ap.id)
        .unwrap();
    askpass.wait_seen("askpass holds keyboard focus", |s| s.keyboard_focus);

    // Put a window on display 2 (front of display 2's Desk), refocus askpass on
    // display 1, then have the display-2 window request fullscreen onto display 1.
    // Display 1's prompt must stay focused and visually on top.
    let on_b = c.client(Spec::new("video-player", 0x228866).size(500, 400));
    let bw = c.wait_window("video-player");
    c.ok(Request::Move { id: Some(bw.id), x: 1400, y: 120 });
    c.ok(Request::Focus { id: bw.id });
    c.ok(Request::Focus { id: ap.id });
    askpass.wait_seen("askpass refocused on display 1", |s| s.keyboard_focus);
    on_b.send(Cmd::Fullscreen(true, Some(0)));
    c.wait_windows("display-2 client fullscreened onto display 1 unfocused", |ws| {
        ws.iter().any(|w| w.id == bw.id && w.fullscreen && !w.focused)
    });
    assert!(askpass.seen().keyboard_focus, "askpass kept keyboard focus against cross-display fullscreen");
    let g = c.window("SshAskpass").unwrap().geometry;
    let img = c.screenshot();
    assert_px(
        &img,
        g.x + g.w / 2,
        g.y + g.h / 2,
        rgb(0xdd5533),
        "askpass stays visible above cross-display fullscreen",
    );

    drop(askpass);
    c.wait_windows("askpass closed", |ws| ws.iter().all(|w| w.id != ap.id));
    drop(other_anon);
    drop(on_b);

    // Clicking the content of an already-focused startup window (with no
    // intervening window close) cancels pending late prompt focus.
    let late = c.client(Spec::new("", 0xaa33cc).title("Late Prompt").size(320, 180));
    let lw = c
        .wait_windows("late anon mapped", |ws| ws.iter().any(|w| w.title == "Late Prompt"))
        .into_iter()
        .find(|w| w.title == "Late Prompt")
        .unwrap();
    let auto_app = c.client(Spec::new("startup-click", 0x339966).size(500, 360));
    let aw = c.wait_window("startup-click");
    assert!(aw.focused, "startup-click should auto-focus");
    c.ok(Request::Synthesize {
        events: vec![
            Synthetic::PointerMotion {
                x: (aw.geometry.x + aw.geometry.w / 2) as f64,
                y: (aw.geometry.y + aw.geometry.h / 2) as f64,
            },
            Synthetic::Click { button: "left".into() },
        ],
    });
    auto_app.wait_seen("user clicked already-focused window content", |s| s.keyboard_focus);
    late.send(Cmd::AppId("gcr-prompter".into()));
    c.wait_windows("late prompt floated without stealing clicked focus", |ws| {
        ws.iter().any(|w| w.id == lw.id && w.app_id == "gcr-prompter" && w.float && !w.focused)
            && ws.iter().any(|w| w.id == aw.id && w.focused)
    });
    assert!(auto_app.seen().keyboard_focus, "pointer-clicked focus must not be stolen by late AppIdChanged");
    drop(late);
    drop(auto_app);

    // Two same-app startup windows auto-tabbing during an unidentified prompt's
    // grace period must NOT cancel pending late prompt focus.
    let late_tab = c.client(Spec::new("", 0xcc44aa).title("Late Over Tabs").size(320, 180));
    let lt = c
        .wait_windows("late-tab anon mapped", |ws| ws.iter().any(|w| w.title == "Late Over Tabs"))
        .into_iter()
        .find(|w| w.title == "Late Over Tabs")
        .unwrap();
    let tab1 = c.client(Spec::new("startup-tabs", 0x225588).title("Tab 1").size(500, 360));
    let _t1 = c.wait_windows("tab1 mapped", |ws| ws.iter().any(|w| w.title == "Tab 1" && w.focused));
    let tab2 = c.client(Spec::new("startup-tabs", 0x227788).title("Tab 2").size(500, 360));
    let _t2 = c.wait_windows("tab2 auto-tabbed and focused", |ws| {
        ws.iter().any(|w| w.title == "Tab 2" && w.group.is_some() && w.focused)
    });
    late_tab.send(Cmd::AppId("SshAskpass".into()));
    c.wait_windows("late prompt still takes focus after automatic startup tabbing", |ws| {
        ws.iter().any(|w| w.id == lt.id && w.app_id == "SshAskpass" && w.float && w.focused)
    });
    late_tab.wait_seen("late prompt received keyboard focus over auto-tabbed startup", |s| s.keyboard_focus);
    drop(late_tab);
    drop(tab1);
    drop(tab2);

    // Late promotion of a fullscreen unidentified window restores its free
    // geometry and sends a non-fullscreen configure to the client.
    let late_full = c.client(Spec::new("", 0xee8822).title("Late Full").size(360, 220).fullscreen(None));
    let lf = c
        .wait_windows("late fullscreen anon mapped", |ws| ws.iter().any(|w| w.title == "Late Full" && w.fullscreen))
        .into_iter()
        .find(|w| w.title == "Late Full")
        .unwrap();
    late_full.wait_seen("client entered fullscreen", |s| s.fullscreen);
    late_full.send(Cmd::AppId("SshAskpass".into()));
    let lf_after = c
        .wait_windows("late fullscreen prompt restored to free floating geometry", |ws| {
            ws.iter()
                .any(|w| w.id == lf.id && w.app_id == "SshAskpass" && w.float && !w.fullscreen && w.geometry.w < 1280)
        })
        .into_iter()
        .find(|w| w.id == lf.id)
        .unwrap();
    assert!(lf_after.geometry.w < 1280 && lf_after.geometry.h < 800, "restored geometry: {:?}", lf_after.geometry);
    late_full.wait_seen("client received non-fullscreen configure on late promotion", |s| !s.fullscreen);
}
