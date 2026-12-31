use super::*;

const INSETS: Insets = Insets::new(25, 1, 1, 1);
const USABLE: Rect = Rect::new(0, 24, 1440, 876);

fn model() -> Model {
    Model::new((1..=4).map(|n| (n.to_string(), None)))
}

fn add(m: &mut Model, app: &str) -> WinId {
    let id = m.insert(app, app, None, Rect::new(100, 100, 400, 300), None);
    m.focus(Some(id));
    id
}

#[test]
fn new_windows_stack_on_top_and_take_focus_when_asked() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    assert_eq!(m.stacking(), &[a, b]);
    assert_eq!(m.focused(), Some(b));
    assert_eq!(m.mru(), &[b, a]);
    m.focus(Some(a));
    assert_eq!(m.stacking(), &[b, a]);
    assert_eq!(m.mru(), &[a, b]);
}

#[test]
fn closing_focuses_the_most_recent_window() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    m.focus(Some(a));
    // MRU is now a, c, b.
    assert_eq!(m.remove(a), Refocus::To(Some(c)));
    m.focus(Some(c));
    assert_eq!(m.remove(b), Refocus::Same);
    assert_eq!(m.remove(c), Refocus::To(None));
    assert_eq!(m.len(), 0);
}

#[test]
fn minimise_and_hide_move_focus_on() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let b2 = add(&mut m, "b");
    assert_eq!(m.minimise(b2), Refocus::To(Some(b)));
    m.focus(Some(b));
    assert!(!m.is_shown(b2));
    assert_eq!(m.hide_app("b"), Refocus::To(Some(a)));
    m.focus(Some(a));
    assert!(!m.is_shown(b));
    m.show_app("b");
    assert!(m.is_shown(b));
    assert!(!m.is_shown(b2), "still minimised");
    assert!(m.reveal(b2).is_empty());
    assert!(m.is_shown(b2));
    assert_eq!(m.hide_others("a"), Refocus::Same);
    assert!(!m.is_shown(b) && m.is_shown(a));
}

#[test]
fn lowering_sends_to_the_back_and_focuses_the_top() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    assert_eq!(m.lower(b), Refocus::To(Some(a)));
    assert_eq!(m.stacking(), &[b, a]);
}

#[test]
fn dialogs_ride_above_their_parent() {
    let mut m = model();
    let p = add(&mut m, "p");
    let d = m.insert("p", "Save?", None, Rect::new(0, 0, 200, 100), Some(p));
    let o = add(&mut m, "o");
    assert_eq!(m.stacking(), &[p, d, o]);
    m.focus(Some(p));
    assert_eq!(m.stacking(), &[o, p, d]);
}

#[test]
fn placement_centres_then_cascades() {
    let mut m = model();
    let r1 = m.place((400, 300), USABLE, &[], INSETS, None);
    // Frame 402 x 326 centred in 1440 x 876 from y 24.
    assert_eq!(r1, Rect::new((1440 - 402) / 2 + 1, 24 + (876 - 326) / 2 + 25, 400, 300));
    let a = m.insert("a", "a", None, r1, None);
    m.focus(Some(a));
    let r2 = m.place((400, 300), USABLE, &[], INSETS, None);
    assert_eq!((r2.x, r2.y), (r1.x + CASCADE_STEP, r1.y + CASCADE_STEP));
}

#[test]
fn placement_avoids_the_deskbar() {
    let m = model();
    let deskbar = Rect::new(1440 - 232, 24, 232, 600);
    let r = m.place((400, 300), USABLE, &[deskbar], INSETS, None);
    assert!(r.right() < deskbar.x, "{r:?} overlaps the Deskbar");
    // Centred in what is left.
    let area_w = 1440 - 232;
    assert_eq!(r.x, (area_w - 402) / 2 + 1);
}

#[test]
fn filling_leaves_the_deskbar_clear() {
    let deskbar = Rect::new(1440 - 232, 24, 232, 600);
    assert_eq!(beside(USABLE, Some(deskbar)), Rect::new(0, 24, 1440 - 232, 876));
    assert_eq!(beside(USABLE, None), USABLE);
    // On another output, or floating in the middle, it takes nothing.
    assert_eq!(beside(USABLE, Some(Rect::new(1440, 24, 232, 600))), USABLE);
    assert_eq!(beside(USABLE, Some(Rect::new(600, 300, 232, 200))), USABLE);
    let mut m = model();
    let a = add(&mut m, "a");
    let filled = m.set_fill(a, None, beside(USABLE, Some(deskbar))).unwrap();
    assert!(filled.right() + INSETS.right <= deskbar.x, "{filled:?} runs under the Deskbar");
}

#[test]
fn placement_keeps_the_tab_on_screen() {
    let m = model();
    let r = m.place((1400, 2000), USABLE, &[], INSETS, None);
    assert!(r.y - INSETS.top >= USABLE.y);
    assert!(r.x - INSETS.left >= USABLE.x);
    assert!(r.right() + INSETS.right <= USABLE.right());
    assert!(r.bottom() + INSETS.bottom <= USABLE.bottom());
}

#[test]
fn crowded_cascades_and_dialogs_stay_inside_the_work_area() {
    for usable in [USABLE, Rect::new(-1280, -300, 1280, 800), Rect::new(1440, 24, 800, 576)] {
        for left in [false, true] {
            let deskbar = Rect::new(if left { usable.x } else { usable.right() - 232 }, usable.y, 232, 360);
            let area = beside(usable, Some(deskbar));
            for size in [(400, 300), (area.w - 2, area.h - 26), (2000, 2000)] {
                let mut m = model();
                for n in 0..70 {
                    let r = m.place(size, usable, &[deskbar], INSETS, None);
                    assert_eq!(r.outset(INSETS).intersection(area), Some(r.outset(INSETS)), "{r:?} in {area:?}");
                    let id = m.insert("a", &n.to_string(), None, r, None);
                    m.focus(Some(id));
                }
                let p = m.insert("parent", "parent", None, deskbar, None);
                let r = m.place(size, usable, &[deskbar], INSETS, Some(p));
                assert_eq!(r.outset(INSETS).intersection(area), Some(r.outset(INSETS)), "dialog {r:?}");
            }
        }
    }
}

#[test]
fn fitting_remembered_geometry_preserves_it_when_it_fits() {
    let r = Rect::new(200, 200, 600, 400);
    assert_eq!(fit_into(r, USABLE, INSETS), r);
    let area = beside(USABLE, Some(Rect::new(1208, 24, 232, 500)));
    assert_eq!(fit_into(Rect::new(1200, 800, 1800, 1200), area, INSETS), area.inset(INSETS));
}

#[test]
fn dialogs_centre_on_their_parent() {
    let mut m = model();
    let p = m.insert("p", "p", None, Rect::new(200, 200, 600, 400), None);
    let r = m.place((200, 100), USABLE, &[], INSETS, Some(p));
    assert_eq!(r.center(), (500, 400));
}

#[test]
fn fill_toggles_and_restores() {
    let mut m = model();
    let a = add(&mut m, "a");
    let before = m.get(a).unwrap().rect;
    let filled = m.set_fill(a, None, USABLE).unwrap();
    assert_eq!(filled, USABLE.inset(INSETS));
    assert!(m.get(a).unwrap().fill());
    let back = m.set_fill(a, None, USABLE).unwrap();
    assert_eq!(back, before);
    assert_eq!(m.get(a).unwrap().placement, Placement::Free);
}

#[test]
fn split_takes_half_and_again_restores() {
    let mut m = model();
    let a = add(&mut m, "a");
    let before = m.get(a).unwrap().rect;
    let left = m.set_split(a, Side::Left, USABLE).unwrap();
    assert_eq!(left, Rect::new(0, 24, 720, 876).inset(INSETS));
    let right = m.set_split(a, Side::Right, USABLE).unwrap();
    assert_eq!(right, Rect::new(720, 24, 720, 876).inset(INSETS));
    // From split to fill and back to free restores the original free rect.
    m.set_fill(a, Some(true), USABLE);
    assert_eq!(m.set_fill(a, Some(false), USABLE).unwrap(), before);
    m.set_split(a, Side::Left, USABLE);
    assert_eq!(m.set_split(a, Side::Left, USABLE).unwrap(), before);
}

#[test]
fn fullscreen_covers_the_output_and_restores() {
    let mut m = model();
    let a = add(&mut m, "a");
    let before = m.get(a).unwrap().rect;
    let out = Rect::new(0, 0, 1440, 900);
    assert_eq!(m.set_fullscreen(a, None, out), Some(out));
    assert!(m.get(a).unwrap().fullscreen());
    assert_eq!(m.set_fullscreen(a, None, out), Some(before));
}

#[test]
fn stacking_shares_geometry_and_shows_one() {
    let mut m = model();
    let a = add(&mut m, "term");
    let b = m.insert("files", "files", None, Rect::new(600, 500, 300, 200), None);
    m.focus(Some(b));
    let changed = m.stack(a, b).unwrap();
    assert_eq!(changed, vec![b]);
    let g = m.group_of(a).unwrap().clone();
    assert_eq!(g.members, vec![a, b]);
    assert_eq!(g.active, b);
    assert_eq!(m.get(b).unwrap().rect, m.get(a).unwrap().rect);
    assert!(m.is_shown(b) && !m.is_shown(a));
    assert_eq!(m.focused(), Some(b));
    // Focusing a member shows it.
    m.focus(Some(a));
    assert!(m.is_shown(a) && !m.is_shown(b));
    // Moving the group moves both.
    m.set_rect(a, Rect::new(10, 40, 500, 400));
    assert_eq!(m.get(b).unwrap().rect, Rect::new(10, 40, 500, 400));
}

#[test]
fn unstacking_leaves_the_rest() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    m.stack(a, b);
    m.stack(a, c);
    assert_eq!(m.group_of(a).unwrap().members, vec![a, b, c]);
    assert_eq!(m.group_of(a).unwrap().active, c);
    assert!(m.unstack(c));
    assert!(m.get(c).unwrap().group.is_none());
    // The neighbour shows.
    assert_eq!(m.group_of(a).unwrap().active, b);
    assert!(m.unstack(b));
    // A group of one dissolves.
    assert!(m.get(a).unwrap().group.is_none());
    assert_eq!(m.groups().count(), 0);
    assert!(!m.unstack(a));
}

#[test]
fn neighbour_tabs_wrap_round_the_group() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    assert_eq!(m.neighbour_tab(a, true), None, "a window on its own has no tabs");
    m.stack(a, b);
    m.stack(a, c);
    assert_eq!(m.neighbour_tab(a, true), Some(b));
    assert_eq!(m.neighbour_tab(c, true), Some(a));
    assert_eq!(m.neighbour_tab(a, false), Some(c));
    assert_eq!(m.neighbour_tab(b, false), Some(a));
    // Tab order, not the order they joined in.
    m.reorder_tab(c, 0);
    assert_eq!(m.neighbour_tab(c, true), Some(a));
    assert_eq!(m.neighbour_tab(c, false), Some(b));
}

#[test]
fn a_moved_tab_stops_at_the_ends_and_keeps_showing() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    assert!(!m.move_tab(a, true), "a window on its own has no tabs");
    m.stack(a, b);
    m.stack(a, c);
    assert!(m.move_tab(c, false));
    assert_eq!(m.group_of(a).unwrap().members, vec![a, c, b]);
    assert!(m.move_tab(c, false));
    assert_eq!(m.group_of(a).unwrap().members, vec![c, a, b]);
    assert!(!m.move_tab(c, false), "the first stays first");
    assert!(m.move_tab(a, true));
    assert_eq!(m.group_of(a).unwrap().members, vec![c, b, a]);
    assert!(!m.move_tab(a, true), "the last stays last");
    assert_eq!(m.group_of(a).unwrap().active, c, "moving a tab doesn't change which shows");
}

#[test]
fn stacking_a_group_into_another_merges_them() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    let d = add(&mut m, "d");
    m.stack(a, b);
    m.stack(c, d);
    m.stack(a, d);
    assert_eq!(m.group_of(a).unwrap().members, vec![a, b, c, d]);
    assert_eq!(m.group_of(a).unwrap().active, d);
    assert_eq!(m.groups().count(), 1);
}

#[test]
fn a_torn_out_tab_goes_back_before_any_other() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    m.stack(a, b);
    m.stack(a, c);
    // The showing tab, torn out (⌥-drag) and dropped before the first.
    assert!(m.unstack(c));
    let shown = m.group_of(a).unwrap().active;
    m.stack_at(shown, c, Some(0));
    assert_eq!(m.group_of(a).unwrap().members, vec![c, a, b]);
    assert_eq!(m.group_of(a).unwrap().active, c);
    // Between the two others.
    assert!(m.unstack(c));
    m.stack_at(a, c, Some(1));
    assert_eq!(m.group_of(a).unwrap().members, vec![a, c, b]);
    // Past the end is the end.
    assert!(m.unstack(c));
    m.stack_at(a, c, Some(9));
    assert_eq!(m.group_of(a).unwrap().members, vec![a, b, c]);
}

#[test]
fn stacking_before_a_tab_brings_the_whole_group() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    let d = add(&mut m, "d");
    // Before a window on its own.
    m.stack_at(a, b, Some(0));
    assert_eq!(m.group_of(a).unwrap().members, vec![b, a]);
    m.stack(c, d);
    m.stack_at(a, d, Some(1));
    assert_eq!(m.group_of(a).unwrap().members, vec![b, c, d, a]);
    assert_eq!(m.group_of(a).unwrap().active, d);
    assert_eq!(m.groups().count(), 1);
}

#[test]
fn closing_a_shown_member_shows_a_neighbour() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    m.stack(a, b);
    m.focus(Some(b));
    assert_eq!(m.remove(b), Refocus::To(Some(a)));
    assert!(m.is_shown(a));
}

fn close_front_group_member(member_count: usize, closing_index: usize) {
    let mut m = model();
    let images: Vec<_> = (0..member_count).map(|_| add(&mut m, "org.aizome.Shashin")).collect();
    for &image in &images[1..] {
        m.stack(images[0], image).unwrap();
    }
    let other_a = add(&mut m, "other-a");
    let other_b = add(&mut m, "other-b");
    m.stack(other_a, other_b).unwrap();
    let closing = images[closing_index];
    let neighbour = images[if closing_index == 0 { 1 } else { closing_index - 1 }];
    m.focus(Some(closing));
    assert_eq!(m.shown_stacking().last(), Some(&closing));

    let refocus = m.remove(closing);
    assert_eq!(refocus, Refocus::To(Some(neighbour)));
    assert!(m.is_shown(neighbour), "the replacement tab is already visible");
    // The compositor applies Model::remove's result through focus_window.
    if let Refocus::To(target) = refocus {
        m.focus(target);
    }
    assert_eq!(m.focused(), Some(neighbour), "closing a foreground tab must keep focus in its group");
    assert_eq!(m.shown_stacking().last(), Some(&neighbour), "the remaining group must stay on top");
}

#[test]
fn closing_front_group_tab_keeps_remaining_group_above_other_group() {
    for closing_index in 0..3 {
        close_front_group_member(3, closing_index);
    }
}

#[test]
fn closing_front_group_tab_keeps_last_window_above_other_group() {
    for closing_index in 0..2 {
        close_front_group_member(2, closing_index);
    }
}

#[test]
fn closing_a_background_group_member_preserves_focus_and_stacking() {
    for close_active in [false, true] {
        let mut m = model();
        let a = add(&mut m, "a");
        let b = add(&mut m, "b");
        m.stack(a, b).unwrap();
        let front = add(&mut m, "front");
        assert_eq!(m.remove(if close_active { b } else { a }), Refocus::Same);
        assert_eq!(m.focused(), Some(front));
        assert_eq!(m.shown_stacking().last(), Some(&front));
    }
}

#[test]
fn closing_a_group_member_does_not_focus_a_hidden_or_minimised_survivor() {
    for hidden in [false, true] {
        let mut m = model();
        let a = add(&mut m, "a");
        let b = add(&mut m, "b");
        m.stack(a, b).unwrap();
        if hidden {
            m.hide_app("a");
        } else {
            m.minimise(a);
        }
        let other = add(&mut m, "other");
        m.focus(Some(b));
        assert_eq!(m.remove(b), Refocus::To(Some(other)));
        assert!(!m.is_shown(a));
    }
}

#[test]
fn window_behind_skips_the_group() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    let c = add(&mut m, "c");
    assert_eq!(m.window_behind(c), Some(b));
    m.stack(c, b);
    assert_eq!(m.window_behind(b), Some(a));
}

#[test]
fn desks_show_their_own_windows() {
    let mut m = model();
    let d1 = m.desks()[0].id;
    let d2 = m.desks()[1].id;
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    assert_eq!(m.move_to_desk(b, d2), Refocus::To(Some(a)));
    m.focus(Some(a));
    assert!(!m.is_shown(b));
    assert_eq!(m.switch_desk(d2).map(|(r, _)| r), Some(Refocus::To(Some(b))));
    m.focus(Some(b));
    assert!(m.is_shown(b) && !m.is_shown(a));
    assert_eq!(m.switch_desk(d2), None);
    // Sticky windows show everywhere.
    m.set_sticky(a, true);
    assert!(m.is_shown(a));
    m.switch_desk(d1);
    assert!(m.is_shown(a));
    assert_eq!(m.desk_window_count(d2), 1);
}

#[test]
fn desks_can_be_added_removed_renamed_and_moved() {
    let mut m = model();
    let d1 = m.desks()[0].id;
    let d2 = m.desks()[1].id;
    let mail = m.add_desk("Mail".into(), Some("~/Mail".into()), Some(1));
    assert_eq!(m.desks()[0].name, "Mail");
    assert_eq!(m.desk_index(mail), Some(1));
    assert_eq!(m.desk_index(d1), Some(2));
    assert!(m.rename_desk(d2, "Build".into()));
    assert_eq!(m.desk_named("Build"), Some(d2));
    assert!(m.move_desk(mail, 5));
    assert_eq!(m.desks().last().unwrap().id, mail);
    // Removing a Desk moves its windows to the one before it.
    m.switch_desk(d2);
    let a = add(&mut m, "a");
    assert_eq!(m.remove_desk(d2), Some(Refocus::To(Some(a))));
    assert_eq!(m.get(a).unwrap().desk, d1);
    assert_eq!(m.current_desk(), d1);
    while m.desks().len() > 1 {
        let id = m.desks()[0].id;
        m.remove_desk(id);
    }
    assert_eq!(m.remove_desk(m.desks()[0].id), None, "the last Desk stays");
}

#[test]
fn neighbour_desks_wrap() {
    let mut m = model();
    let ids: Vec<_> = m.desks().iter().map(|d| d.id).collect();
    assert_eq!(m.neighbour_desk(true), ids[1]);
    assert_eq!(m.neighbour_desk(false), ids[3]);
    m.switch_desk(ids[3]);
    assert_eq!(m.neighbour_desk(true), ids[0]);
}

#[test]
fn moving_a_stacked_window_moves_its_group() {
    let mut m = model();
    let d2 = m.desks()[1].id;
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    m.stack(a, b);
    m.move_to_desk(a, d2);
    assert_eq!(m.get(b).unwrap().desk, d2);
}

#[test]
fn switcher_lists_apps_by_recent_use() {
    let mut m = model();
    let a1 = add(&mut m, "a");
    let b1 = add(&mut m, "b");
    let a2 = add(&mut m, "a");
    let c1 = add(&mut m, "c");
    m.minimise(c1);
    m.focus(Some(b1));
    let apps = m.apps_mru();
    let names: Vec<&str> = apps.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(names, ["b", "c", "a"]);
    assert_eq!(apps[2].1, vec![a2, a1]);
}

#[test]
fn floating_and_fullscreen_windows_stay_on_top() {
    let mut m = model();
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    m.get_mut(a).unwrap().float = true;
    assert_eq!(m.shown_stacking(), vec![b, a]);
    m.set_fullscreen(b, Some(true), Rect::new(0, 0, 100, 100));
    m.focus(Some(b));
    assert_eq!(m.shown_stacking(), vec![a, b]);
}

#[test]
fn desks_sync_from_settings() {
    let mut m = model();
    let a = add(&mut m, "a");
    let d4 = m.desks()[3].id;
    m.move_to_desk(a, d4);
    assert!(m.sync_desks(&[("Mail".into(), None), ("Build".into(), Some("~/work".into()))]));
    assert_eq!(m.desks().len(), 2);
    assert_eq!(m.desks()[1].folder.as_deref(), Some("~/work"));
    assert_eq!(m.get(a).unwrap().desk, m.desks()[1].id);
}

#[test]
fn a_parked_desk_sleeps_until_it_is_visited() {
    let mut m = model();
    let d1 = m.desks()[0].id;
    let d2 = m.desks()[1].id;
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    m.move_to_desk(b, d2);
    // The current Desk isn't parked; another is, once.
    assert!(!m.set_parked(d1, Some(100)));
    assert!(m.set_parked(d2, Some(100)));
    assert!(!m.set_parked(d2, Some(200)), "already parked");
    assert_eq!(m.desk(d2).unwrap().parked, Some(100));
    assert!(m.is_parked_window(b) && !m.is_parked_window(a));
    // A sticky window shows everywhere, so isn't parked with it.
    m.set_sticky(b, true);
    assert!(!m.is_parked_window(b));
    m.set_sticky(b, false);
    m.move_to_desk(b, d2);
    assert!(m.is_parked_window(b));
    assert_eq!(m.desk_windows(d2), vec![b]);
    // Going there wakes it, and the Desk left says when.
    m.switch_desk(d2);
    m.mark_left(d1, 300);
    assert_eq!(m.desk(d2).unwrap().parked, None);
    assert!(!m.is_parked_window(b));
    assert_eq!(m.desk(d1).unwrap().left, Some(300));
    // Unparking what isn't parked changes nothing.
    assert!(!m.set_parked(d1, None));
}

#[test]
fn a_desk_counts_the_windows_asking_for_attention() {
    let mut m = model();
    let d2 = m.desks()[1].id;
    let a = add(&mut m, "a");
    let b = add(&mut m, "b");
    m.move_to_desk(a, d2);
    m.move_to_desk(b, d2);
    m.get_mut(a).unwrap().urgent = true;
    assert_eq!(m.desk_urgent_count(d2), 1);
}

// ---- displays with Desks of their own -----------------------------------

const LAPTOP: Rect = Rect::new(0, 0, 1440, 900);
const MONITOR: Rect = Rect::new(1440, 0, 2560, 1440);

/// A display with a 24pt menu bar.
fn geom(output: &str, rect: Rect) -> ScreenGeom {
    let usable = Rect::new(rect.x, rect.y + 24, rect.w, rect.h - 24);
    ScreenGeom { output: output.into(), rect, usable, area: usable }
}

fn usable(rect: Rect) -> Rect {
    geom("", rect).usable
}

fn both(m: &mut Model, primary: &str) -> Vec<DeskMove> {
    m.sync_screens(&[geom("eDP-1", LAPTOP), geom("DP-1", MONITOR)], Some(primary))
}

/// A window at `rect`, laid out on the display it's on.
fn put(m: &mut Model, app: &str, rect: Rect) -> WinId {
    let id = m.insert(app, app, None, rect, None);
    m.focus(Some(id));
    let frame = m.screen_at(rect).unwrap().usable;
    m.set_frame(id, frame);
    id
}

fn ssd() -> Insets {
    crate::decor::insets(true)
}

#[test]
fn the_main_display_shows_the_current_desk_and_the_others_the_next() {
    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    let moves = both(&mut m, "DP-1");
    assert_eq!(m.desk_on("DP-1"), Some(d1));
    assert_eq!(m.desk_on("eDP-1"), Some(d2));
    assert_eq!(m.current_desk(), d1);
    assert_eq!(m.focused_screen().unwrap().output, "DP-1");
    assert_eq!(moves.len(), 2);
    assert!(moves.iter().all(|mv| mv.from.is_none()));
    // Nothing changed, nothing moves.
    assert!(both(&mut m, "DP-1").is_empty());
}

#[test]
fn switching_desks_changes_only_the_display_with_the_focus() {
    let mut m = model();
    let (d1, d2, d3) = (m.desks()[0].id, m.desks()[1].id, m.desks()[2].id);
    both(&mut m, "DP-1");
    assert_eq!(m.focus_screen("eDP-1"), Some(Refocus::To(None)));
    let l = put(&mut m, "laptop", Rect::new(100, 100, 400, 300));
    assert_eq!(m.get(l).unwrap().desk, d2);
    assert_eq!(m.focus_screen("DP-1"), Some(Refocus::To(None)), "the monitor's Desk is empty");
    let a = put(&mut m, "monitor", Rect::new(1600, 100, 800, 600));
    assert_eq!(m.get(a).unwrap().desk, d1);
    assert!(m.is_shown(a) && m.is_shown(l), "both displays show their Desks");

    let (r, moves) = m.switch_desk(d3).unwrap();
    assert_eq!(moves, vec![DeskMove { output: "DP-1".into(), from: Some(d1), to: d3 }]);
    assert_eq!(r, Refocus::To(None), "focus stays on its display, which shows an empty Desk");
    assert!(!m.is_shown(a) && m.is_shown(l));
    assert_eq!(m.desk_on("eDP-1"), Some(d2));
    // Focusing the laptop's window takes the focus there.
    m.focus(Some(l));
    assert_eq!(m.current_desk(), d2);
    assert_eq!(m.focused_screen().unwrap().output, "eDP-1");
}

#[test]
fn a_desk_another_display_shows_swaps_and_scales_there_and_back_exactly() {
    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    both(&mut m, "DP-1");
    m.focus_screen("eDP-1");
    let l = put(&mut m, "laptop", Rect::new(100, 100, 400, 300));
    m.set_fill(l, Some(true), usable(LAPTOP));
    m.focus_screen("DP-1");
    let r0 = Rect::new(1440 + 1, 24 + 25, 1280, 700);
    let a = put(&mut m, "monitor", r0);
    m.take_relaid();

    // The laptop's Desk comes to the monitor (where the focus is), and the
    // monitor's goes to the laptop.
    let (_, moves) = m.switch_desk(d2).unwrap();
    assert_eq!(moves.len(), 2);
    assert_eq!((m.desk_on("DP-1"), m.desk_on("eDP-1")), (Some(d2), Some(d1)));
    // The monitor's window, flush with the top left, is flush there on
    // the laptop, at the laptop's proportions (1440/2560 wide, 876/1416
    // tall, frames included).
    let w = m.get(a).unwrap().rect;
    let i = ssd();
    assert_eq!((w.x - i.left, w.y - i.top), (0, 24), "{w:?}");
    let fw = |r: Rect| r.w + i.left + i.right;
    let fh = |r: Rect| r.h + i.top + i.bottom;
    assert_eq!(fw(w), (fw(r0) as f64 * 1440.0 / 2560.0).round() as i32);
    assert_eq!(fh(w), (fh(r0) as f64 * 876.0 / 1416.0).round() as i32);
    // The laptop's filled window fills the monitor.
    assert_eq!(m.get(l).unwrap().rect, usable(MONITOR).inset(i));
    let mut relaid = m.take_relaid();
    relaid.sort();
    assert_eq!(relaid, vec![l, a]);

    // And back: both exactly where they were.
    m.switch_desk(d1).unwrap();
    assert_eq!((m.desk_on("DP-1"), m.desk_on("eDP-1")), (Some(d1), Some(d2)));
    assert_eq!(m.get(a).unwrap().rect, r0);
    assert_eq!(m.get(l).unwrap().rect, usable(LAPTOP).inset(i));
    assert!(m.get(a).unwrap().home.is_none());
    // Unfilled on the laptop it goes back to its own place.
    m.set_fill(l, Some(false), usable(LAPTOP));
    assert_eq!(m.get(l).unwrap().rect, Rect::new(100, 100, 400, 300));
}

#[test]
fn moving_a_window_on_another_display_forgets_where_it_was() {
    let mut m = model();
    let d2 = m.desks()[1].id;
    both(&mut m, "DP-1");
    let r0 = Rect::new(1700, 200, 900, 600);
    let a = put(&mut m, "a", r0);
    m.switch_desk(d2);
    m.focus_screen("eDP-1");
    let on_laptop = m.get(a).unwrap().rect;
    assert!(LAPTOP.contains(on_laptop.x as f64, on_laptop.y as f64));
    m.set_rect(a, Rect::new(50, 60, 500, 400));
    m.focus_screen("DP-1");
    m.switch_desk(m.desk_on("eDP-1").unwrap());
    let back = m.get(a).unwrap().rect;
    assert_ne!(back, r0, "moved since, it scales from its new place");
    assert_eq!(back, scale_frame(Rect::new(50, 60, 500, 400), usable(LAPTOP), usable(MONITOR), ssd()));
}

#[test]
fn a_display_that_goes_takes_its_desk_along_and_brings_it_back() {
    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    both(&mut m, "DP-1");
    m.focus_screen("eDP-1");
    let r1 = Rect::new(100, 100, 400, 300);
    let l = put(&mut m, "laptop", r1);
    m.focus_screen("DP-1");
    let r0 = Rect::new(2000, 300, 1000, 800);
    let a = put(&mut m, "monitor", r0);

    // Unplugged with the focus on it: its Desk comes to the laptop, and
    // the laptop's hides, its window where it was.
    let moves = m.sync_screens(&[geom("eDP-1", LAPTOP)], Some("eDP-1"));
    assert_eq!(moves, vec![DeskMove { output: "eDP-1".into(), from: Some(d2), to: d1 }]);
    assert_eq!(m.current_desk(), d1);
    assert!(m.is_shown(a) && !m.is_shown(l));
    assert!(LAPTOP.contains(m.get(a).unwrap().rect.x as f64, m.get(a).unwrap().rect.y as f64));
    assert_eq!(m.get(l).unwrap().rect, r1);

    // Plugged back in: every Desk where it was, every window exactly.
    let moves = both(&mut m, "DP-1");
    assert_eq!(moves.len(), 2, "{moves:?}");
    assert_eq!((m.desk_on("DP-1"), m.desk_on("eDP-1")), (Some(d1), Some(d2)));
    assert_eq!(m.get(a).unwrap().rect, r0);
    assert_eq!(m.get(l).unwrap().rect, r1);
    assert!(m.is_shown(a) && m.is_shown(l));
}

#[test]
fn a_display_without_the_focus_that_goes_hides_its_desk() {
    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    both(&mut m, "DP-1");
    m.focus_screen("eDP-1");
    let l = put(&mut m, "laptop", Rect::new(100, 100, 400, 300));
    m.focus_screen("DP-1");
    m.sync_screens(&[geom("DP-1", MONITOR)], Some("DP-1"));
    assert_eq!(m.desk_on("DP-1"), Some(d1));
    assert!(!m.is_shown(l));
    assert_eq!(m.get(l).unwrap().rect, Rect::new(100, 100, 400, 300));
    // Going to it brings it to the monitor, scaled.
    m.switch_desk(d2);
    assert!(m.is_shown(l));
    assert!(MONITOR.contains(m.get(l).unwrap().rect.x as f64, m.get(l).unwrap().rect.y as f64));
    // The laptop back: the monitor keeps what it was asked to show, and the
    // laptop takes a hidden Desk.
    both(&mut m, "DP-1");
    assert_eq!((m.desk_on("DP-1"), m.desk_on("eDP-1")), (Some(d2), Some(d1)));
    // Swapped back, the window is on the laptop exactly where it was.
    m.switch_desk(d1);
    assert_eq!(m.desk_on("eDP-1"), Some(d2));
    assert_eq!(m.get(l).unwrap().rect, Rect::new(100, 100, 400, 300), "back on the laptop: {:?}", m.screens());
}

#[test]
fn stepping_through_desks_passes_those_other_displays_show() {
    let mut m = model();
    let ids: Vec<DeskId> = m.desks().iter().map(|d| d.id).collect();
    both(&mut m, "DP-1");
    // The monitor shows 1 and has the focus; the laptop shows 2.
    assert_eq!(m.neighbour_desk(true), ids[2]);
    assert_eq!(m.neighbour_desk(false), ids[3]);
    m.focus_screen("eDP-1");
    assert_eq!(m.neighbour_desk(true), ids[2]);
    assert_eq!(m.neighbour_desk(false), ids[3]);
}

#[test]
fn a_window_dragged_to_another_display_joins_its_desk() {
    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    both(&mut m, "DP-1");
    let a = put(&mut m, "a", Rect::new(1600, 100, 400, 300));
    let d = m.insert("a", "Save?", None, Rect::new(1700, 150, 200, 100), Some(a));
    assert_eq!(m.get(a).unwrap().desk, d1);
    assert!(!m.adopt_into_screen(a), "still on its own display");
    m.set_rect(a, Rect::new(200, 100, 400, 300));
    assert!(m.adopt_into_screen(a));
    assert_eq!(m.get(a).unwrap().desk, d2);
    assert_eq!(m.get(d).unwrap().desk, d2, "its dialog goes along");
    assert_eq!(m.get(a).unwrap().frame, Some(usable(LAPTOP)));
    assert_eq!(m.current_desk(), d2, "the focus goes with it");
}

#[test]
fn moving_a_window_to_a_desk_another_display_shows_puts_it_there() {
    let mut m = model();
    let d2 = m.desks()[1].id;
    both(&mut m, "DP-1");
    let a = put(&mut m, "a", Rect::new(1600, 100, 800, 600));
    assert_eq!(m.move_to_desk(a, d2), Refocus::To(None));
    assert!(m.is_shown(a));
    let r = m.get(a).unwrap().rect;
    assert!(LAPTOP.contains(r.x as f64, r.y as f64), "{r:?}");
    assert_eq!(m.take_relaid(), vec![a]);
}

#[test]
fn sticky_windows_show_on_their_own_display() {
    let mut m = model();
    let (d1, d2, d3) = (m.desks()[0].id, m.desks()[1].id, m.desks()[2].id);
    both(&mut m, "DP-1");
    let s = put(&mut m, "s", Rect::new(100, 100, 400, 300));
    m.set_sticky(s, true);
    m.focus_screen("eDP-1");
    m.switch_desk(d3);
    assert!(m.is_shown(s));
    assert_eq!(m.desk_shown_with(s), Some(d3));
    m.focus_screen("DP-1");
    assert_eq!(m.current_desk(), d1);
    assert_eq!(m.next_focus(None), None, "the laptop's sticky window isn't the monitor's to focus");
    m.focus(Some(s));
    assert_eq!(m.current_desk(), d3);
    // Unstuck, it stays on the laptop's Desk.
    m.set_sticky(s, false);
    assert_eq!(m.get(s).unwrap().desk, d3);
    assert_ne!(d2, d3);
}

#[test]
fn removing_a_desk_a_display_shows_gives_it_another() {
    let mut m = Model::new((1..=3).map(|n| (n.to_string(), None)));
    let ids: Vec<DeskId> = m.desks().iter().map(|d| d.id).collect();
    both(&mut m, "DP-1");
    // DP-1 shows 1 and eDP-1 2; removing 2 sends its windows to 1, which
    // the monitor shows, so the laptop gets 3.
    m.focus_screen("eDP-1");
    let l = put(&mut m, "laptop", Rect::new(100, 100, 400, 300));
    m.remove_desk(ids[1]).unwrap();
    assert_eq!(m.desk_on("eDP-1"), Some(ids[2]));
    assert_eq!(m.get(l).unwrap().desk, ids[0]);
    assert!(MONITOR.contains(m.get(l).unwrap().rect.x as f64, 200.0));
    // Two displays keep two Desks.
    assert_eq!(m.remove_desk(ids[2]), None);
    assert!(!m.sync_desks(&[("1".into(), None)]) || m.desks().len() == 2);
    assert_eq!(m.desks().len(), 2);
}

#[test]
fn more_displays_than_desks_get_a_desk_each() {
    let mut m = Model::new([("1".to_string(), None)]);
    both(&mut m, "eDP-1");
    assert_eq!(m.desks().len(), 2);
    assert_ne!(m.desk_on("eDP-1"), m.desk_on("DP-1"));
}

#[test]
fn a_model_from_before_brings_the_current_desks_windows_onto_the_main_display() {
    let mut m = model();
    // Desks used to span the displays: the current Desk had windows on both.
    let a = m.insert("a", "a", None, Rect::new(100, 100, 400, 300), None);
    let b = m.insert("b", "b", None, Rect::new(1600, 100, 400, 300), None);
    both(&mut m, "DP-1");
    assert!(m.is_shown(a) && m.is_shown(b));
    let r = m.get(a).unwrap().rect;
    assert!(MONITOR.contains(r.x as f64, r.y as f64), "from the laptop to the main display: {r:?}");
    assert_eq!(m.get(b).unwrap().rect, Rect::new(1600, 100, 400, 300));
}

#[test]
fn a_full_screen_window_on_another_display_stays_in_front_there() {
    let mut m = model();
    both(&mut m, "DP-1");
    let v = put(&mut m, "video", Rect::new(1600, 100, 400, 300));
    m.set_fullscreen(v, Some(true), MONITOR);
    let o = put(&mut m, "other", Rect::new(1700, 200, 400, 300));
    m.focus_screen("eDP-1");
    put(&mut m, "laptop", Rect::new(100, 100, 400, 300));
    // The monitor's last focus was "other", over the video.
    let s = m.shown_stacking();
    assert!(s.iter().position(|w| *w == o) > s.iter().position(|w| *w == v), "{s:?}");
    m.focus(Some(v));
    m.focus_screen("eDP-1");
    let s = m.shown_stacking();
    assert_eq!(s.last(), Some(&v), "focused last on its display, it covers it: {s:?}");
}

#[test]
fn scaling_keeps_edges_and_the_same_area_gives_the_same_rect() {
    let i = ssd();
    let (from, to) = (usable(LAPTOP), usable(MONITOR));
    for r in [Rect::new(1, 49, 1203, 850), Rect::new(333, 77, 640, 480), Rect::new(-50, 500, 300, 200)] {
        assert_eq!(scale_frame(r, from, from, i), r);
        assert_eq!(scale_frame(scale_frame(r, from, to, i), to, to, i), scale_frame(r, from, to, i));
    }
    // Flush with the right and bottom edges, it stays flush.
    let r = Rect::new(800 + i.left, 400 + i.top, 640 - i.left - i.right, 500 - i.top - i.bottom);
    let s = scale_frame(r, from, to, i).outset(i);
    assert_eq!((s.right(), s.bottom()), (to.right(), to.bottom()));
}

#[test]
fn a_bar_coming_to_a_display_fits_windows_rather_than_scaling_them() {
    let mut m = model();
    let bare = |output: &str, rect: Rect| ScreenGeom { output: output.into(), rect, usable: rect, area: rect };
    m.sync_screens(&[bare("eDP-1", LAPTOP)], Some("eDP-1"));
    let r = Rect::new(440, 262, 400, 300);
    let a = put(&mut m, "a", r);
    m.set_fill(a, Some(true), LAPTOP);
    m.take_relaid();
    // The shell's bar takes 24pt: the same display, its windows unscaled
    // (the logic fits them to it), the free place to go back to as it was.
    m.sync_screens(&[geom("eDP-1", LAPTOP)], Some("eDP-1"));
    assert!(m.take_relaid().is_empty());
    assert_eq!(m.get(a).unwrap().restore, Some(r));
    assert_eq!(m.get(a).unwrap().frame, Some(usable(LAPTOP)));
}

/// A window that has just opened: not focused yet, as when the logic asks
/// where it goes.
fn open(m: &mut Model, app: &str, role: Role, parent: Option<WinId>) -> WinId {
    let id = m.insert(app, app, None, Rect::new(100, 100, 400, 300), parent);
    m.get_mut(id).unwrap().role = role;
    id
}

#[test]
fn a_window_is_a_utility_window_by_its_tag() {
    assert_eq!(Role::from_tag(Some("utility")), Role::Utility);
    assert_eq!(Role::from_tag(Some("main window")), Role::Ordinary);
    assert_eq!(Role::from_tag(Some("")), Role::Ordinary);
    assert_eq!(Role::from_tag(None), Role::Ordinary);
}

#[test]
fn an_ordinary_window_opens_as_a_tab_on_its_apps_focused_window() {
    let mut m = model();
    let a = add(&mut m, "files");
    let b = open(&mut m, "files", Role::Ordinary, None);
    assert_eq!(m.tab_host(b), Some(a));
    // Another app's window has the focus: on its own.
    add(&mut m, "term");
    let c = open(&mut m, "files", Role::Ordinary, None);
    assert_eq!(m.tab_host(c), None);
    // Nothing has it.
    m.focus(None);
    assert_eq!(m.tab_host(c), None);
    // A window isn't a tab on itself.
    m.focus(Some(c));
    assert_eq!(m.tab_host(c), None);
}

#[test]
fn a_utility_window_or_a_dialog_opens_by_itself() {
    let mut m = model();
    let a = add(&mut m, "files");
    let operations = open(&mut m, "files", Role::Utility, None);
    assert_eq!(m.tab_host(operations), None);
    let dialog = open(&mut m, "files", Role::Ordinary, Some(a));
    assert_eq!(m.tab_host(dialog), None);
}

#[test]
fn nothing_opens_as_a_tab_on_a_utility_window() {
    let mut m = model();
    let sticky = open(&mut m, "notes", Role::Utility, None);
    m.focus(Some(sticky));
    let main = open(&mut m, "notes", Role::Ordinary, None);
    assert_eq!(m.tab_host(main), None);
    let another = open(&mut m, "notes", Role::Utility, None);
    assert_eq!(m.tab_host(another), None);
    // By hand it stacks as any window does.
    assert!(m.stack(sticky, main).is_some());
    assert_eq!(m.group_of(sticky).unwrap().members, vec![sticky, main]);
}

#[test]
fn a_fullscreen_window_opens_by_itself_and_takes_no_auto_tabs() {
    let mut m = model();
    let chat = add(&mut m, "chat");
    let browser = add(&mut m, "browser");
    m.stack(chat, browser);
    m.focus(Some(chat));

    // A window that is already full-screen at map time is refused a tab host.
    let viewer = open(&mut m, "chat", Role::Ordinary, None);
    assert_eq!(m.tab_host(viewer), Some(chat));
    let out = Rect::new(0, 0, 1920, 1080);
    m.set_fullscreen(viewer, Some(true), out);
    assert_eq!(m.tab_host(viewer), None);

    // Nothing auto-stacks onto a focused full-screen window either.
    m.focus(Some(viewer));
    let next = open(&mut m, "chat", Role::Ordinary, None);
    assert_eq!(m.tab_host(next), None);

    // Out of full screen, it hosts tabs again.
    m.set_fullscreen(viewer, Some(false), out);
    assert_eq!(m.tab_host(next), Some(viewer));
}

#[test]
fn only_an_apps_ordinary_windows_share_its_place() {
    let mut m = model();
    let a = add(&mut m, "files");
    assert!(m.get(a).unwrap().shares_app_place());
    let operations = open(&mut m, "files", Role::Utility, None);
    assert!(!m.get(operations).unwrap().shares_app_place());
    let dialog = open(&mut m, "files", Role::Ordinary, Some(a));
    assert!(!m.get(dialog).unwrap().shares_app_place());
    // Before a window is in the model, from what its toplevel says.
    assert!(shares_app_place(None, Role::Ordinary, "files"));
    assert!(!shares_app_place(None, Role::Utility, "files"));
    assert!(!shares_app_place(Some(a), Role::Ordinary, "files"));
    assert!(!shares_app_place(None, Role::Ordinary, "gcr-prompter"));
}

#[test]
fn external_auth_prompts_float_and_keep_focus_against_startup_windows() {
    for prompt in [
        "gcr-prompter",
        "org.gnome.gcr.Prompter",
        "gcr-prompter.desktop",
        "GCR-PROMPTER.DESKTOP",
        "pinentry",
        "pinentry-gtk-2",
        "pinentry-gnome3",
        "pinentry-qt",
        "org.gnupg.pinentry-qt",
        "ssh-askpass",
        "SshAskpass",
        "gcr4-ssh-askpass",
        "ksshaskpass",
        "org.kde.ksshaskpass",
    ] {
        assert!(is_auth_prompt_app_id(prompt), "{prompt} should be recognised as an auth prompt");
    }
    for normal in ["", "brave-browser", "org.aizome.Hotaru", "seahorse", "gcr-viewer", "evil.gcr-prompter"] {
        assert!(!is_auth_prompt_app_id(normal), "{normal} must not be treated as an auth prompt");
    }

    let mut m = model();
    // Unidentified windows (empty app_id) never auto-tab together.
    let anon1 = add(&mut m, "");
    let anon2 = m.insert("", "Anon 2", None, Rect::new(100, 100, 400, 300), None);
    assert_eq!(m.tab_host(anon2), None);
    m.remove(anon2);
    m.remove(anon1);

    let prompt = add(&mut m, "gcr-prompter");
    assert!(m.get(prompt).unwrap().float, "gcr-prompter floats by default");
    assert!(!m.get(prompt).unwrap().shares_app_place());

    // Startup apps opening after the prompt must neither steal focus nor bury it.
    let browser = m.insert("brave-browser", "Brave", None, Rect::new(100, 100, 900, 600), None);
    assert!(!m.get(browser).unwrap().float);
    assert!(!m.should_auto_focus(browser));
    assert_eq!(m.shown_stacking().last(), Some(&prompt));

    // A transient child dialog of the prompt floats, ranks above its parent,
    // may take focus, and keeps protecting focus against subsequent startup apps.
    let child = m.insert("gcr-dialog", "Details", None, Rect::new(120, 120, 300, 200), Some(prompt));
    assert!(m.get(child).unwrap().float, "prompt child must float alongside its parent");
    assert!(m.should_auto_focus(child));
    assert_eq!(m.shown_stacking().last(), Some(&child), "prompt child must stack above its floating parent");
    m.focus(Some(child));
    let later = m.insert("org.aizome.Hotaru", "Hotaru", None, Rect::new(100, 100, 700, 500), None);
    assert!(!m.should_auto_focus(later), "focused prompt child must still block startup focus theft");
    // A new top-level window sharing a focused prompt child's ordinary app_id
    // must never auto-tab onto the prompt child and steal focus.
    let same_as_child = m.insert("gcr-dialog", "Unrelated Dialog", None, Rect::new(140, 140, 300, 200), None);
    assert_eq!(m.tab_host(same_as_child), None, "focused prompt child must never host auto-tabs");
    assert!(!m.should_auto_focus(same_as_child));

    // A transient child dialog using the same recognized auth app_id as its
    // parent resolves to the parent prompt root (even beyond 16 links deep) and
    // may take focus.
    m.focus(Some(prompt));
    let mut chain = Vec::new();
    let mut parent = prompt;
    for depth in 0..18 {
        let next =
            m.insert("gcr-prompter", &format!("Depth {depth}"), None, Rect::new(130, 130, 280, 160), Some(parent));
        chain.push(next);
        parent = next;
    }
    assert_eq!(m.auth_prompt_root(parent), Some(prompt));
    assert!(m.should_auto_focus(parent), "deep same-app_id transient child of focused prompt must auto-focus");
    for w in chain.into_iter().rev() {
        m.remove(w);
    }

    // An unrelated client claiming a prompt app_id cannot automatically
    // preempt an already-focused prompt family, never auto-tabs onto it, and
    // stacks below the focused prompt family so it cannot cover keystrokes.
    m.focus(Some(prompt));
    let other_prompt = m.insert("gcr-prompter", "Prompt 2", None, Rect::new(120, 120, 300, 200), None);
    assert_eq!(m.tab_host(other_prompt), None);
    assert!(!m.should_auto_focus(other_prompt), "unrelated prompt must not preempt focused prompt");
    let stacking = m.shown_stacking();
    let pos_prompt = stacking.iter().position(|w| *w == prompt).unwrap();
    let pos_other = stacking.iter().position(|w| *w == other_prompt).unwrap();
    assert!(pos_prompt > pos_other, "focused auth prompt must stack above competing overlapping prompts");

    // Unfloating, minimising, hiding, or leaving the prompt restores normal auto-focus.
    m.get_mut(prompt).unwrap().float = false;
    assert!(m.should_auto_focus(later));
    m.get_mut(prompt).unwrap().float = true;
    m.get_mut(prompt).unwrap().minimised = true;
    assert!(m.should_auto_focus(later));
    m.get_mut(prompt).unwrap().minimised = false;
    m.get_mut(prompt).unwrap().hidden = true;
    assert!(m.should_auto_focus(later));
    m.get_mut(prompt).unwrap().hidden = false;

    // Cross-display fullscreen targeting the prompt's focused display must not
    // rank above the prompt.
    let _ = m.sync_screens(
        &[
            ScreenGeom {
                output: "A".into(),
                rect: Rect::new(0, 0, 1280, 800),
                usable: Rect::new(0, 0, 1280, 800),
                area: Rect::new(0, 0, 1280, 800),
            },
            ScreenGeom {
                output: "B".into(),
                rect: Rect::new(1280, 0, 1280, 800),
                usable: Rect::new(1280, 0, 1280, 800),
                area: Rect::new(1280, 0, 1280, 800),
            },
        ],
        Some("A"),
    );
    let d2 = m.screens()[1].desk;
    let on_b = m.insert("video", "Video", None, Rect::new(1380, 100, 600, 400), None);
    m.move_to_desk(on_b, d2);
    m.focus(Some(on_b));
    m.focus(Some(prompt));
    // Fullscreen on B stays front on B.
    m.set_fullscreen(on_b, Some(true), Rect::new(1280, 0, 1280, 800));
    assert!(m.fullscreen_front(on_b));
    // Fullscreen targeting A while prompt is focused on A must NOT outrank prompt.
    m.set_fullscreen(on_b, Some(false), Rect::new(1280, 0, 1280, 800));
    m.set_fullscreen(on_b, Some(true), Rect::new(0, 0, 1280, 800));
    assert!(!m.fullscreen_front(on_b));
    let stacking = m.shown_stacking();
    let pos_prompt = stacking.iter().position(|w| *w == prompt).unwrap();
    let pos_b = stacking.iter().position(|w| *w == on_b).unwrap();
    assert!(pos_prompt > pos_b, "focused prompt must stack above cross-display fullscreen targeting its output");

    // Explicit user focus to another window resumes normal auto-focus while
    // keeping prompts floating on top.
    m.focus(Some(browser));
    assert!(m.should_auto_focus(later));
}

#[test]
fn mixed_ssd_csd_group_shares_outer_frame_across_stack_fill_split_restore_and_move() {
    let ssd_i = crate::decor::insets(true);
    let csd_i = crate::decor::insets(false);
    let outer_of = |m: &Model, id: WinId| {
        let w = m.get(id).unwrap();
        w.rect.outset(crate::decor::insets(w.ssd))
    };

    let mut m = model();
    let hotaru = add(&mut m, "org.aizome.Hotaru");
    let claude = add(&mut m, "claude");
    m.get_mut(claude).unwrap().ssd = false;

    // Maximize SSD, then stack CSD onto it: both keep USABLE as their outer
    // frame, with SSD inset by (25, 1, 1, 1) and CSD by (22, 0, 0, 0).
    let hotaru_free = m.get(hotaru).unwrap().rect;
    let free_outer = hotaru_free.outset(ssd_i);
    m.set_fill(hotaru, Some(true), USABLE);
    m.stack(hotaru, claude).unwrap();
    assert_eq!(m.get(hotaru).unwrap().rect, USABLE.inset(ssd_i));
    assert_eq!(m.get(claude).unwrap().rect, USABLE.inset(csd_i));
    assert_eq!(outer_of(&m, hotaru), USABLE);
    assert_eq!(outer_of(&m, claude), USABLE);
    // Decor layouts for both members place tabs at the exact same (x, y) and width.
    let lh = crate::decor::layout(
        m.get(hotaru).unwrap().rect,
        true,
        true,
        &[(hotaru, 60.0), (claude, 60.0)],
        hotaru,
        0,
        None,
    );
    let lc = crate::decor::layout(
        m.get(claude).unwrap().rect,
        false,
        true,
        &[(hotaru, 60.0), (claude, 60.0)],
        claude,
        0,
        None,
    );
    assert_eq!(lh.tabs[0].rect, lc.tabs[0].rect);
    assert_eq!(lh.tabs[1].rect, lc.tabs[1].rect);
    assert_eq!(lh.tabs[0].rect.y, USABLE.y);

    // Split Left / Right and Fullscreen -> Fill directly keep exact per-member insets.
    let left_half = Rect::new(USABLE.x, USABLE.y, USABLE.w / 2, USABLE.h);
    let right_half = Rect::new(USABLE.x + USABLE.w / 2, USABLE.y, USABLE.w - USABLE.w / 2, USABLE.h);
    m.set_split(claude, Side::Left, USABLE);
    assert_eq!(m.get(hotaru).unwrap().rect, left_half.inset(ssd_i));
    assert_eq!(m.get(claude).unwrap().rect, left_half.inset(csd_i));
    m.set_split(hotaru, Side::Right, USABLE);
    assert_eq!(m.get(hotaru).unwrap().rect, right_half.inset(ssd_i));
    assert_eq!(m.get(claude).unwrap().rect, right_half.inset(csd_i));
    let out = Rect::new(0, 0, 1440, 900);
    m.set_fullscreen(claude, Some(true), out);
    assert_eq!(m.get(hotaru).unwrap().rect, out);
    assert_eq!(m.get(claude).unwrap().rect, out);
    m.set_fill(claude, Some(true), USABLE);
    assert_eq!(m.get(hotaru).unwrap().rect, USABLE.inset(ssd_i));
    assert_eq!(m.get(claude).unwrap().rect, USABLE.inset(csd_i));

    // Unmaximizing restores both members to the same free outer frame.
    m.set_fill(claude, Some(false), USABLE);
    assert_eq!(m.get(hotaru).unwrap().rect, hotaru_free);
    assert_eq!(m.get(claude).unwrap().rect, free_outer.inset(csd_i));
    assert_eq!(outer_of(&m, hotaru), outer_of(&m, claude));

    // Moving/resizing either member moves/resizes the other preserving the outer frame.
    let moved_outer = Rect::new(40, 60, 700, 500);
    m.set_rect(claude, moved_outer.inset(csd_i));
    assert_eq!(m.get(hotaru).unwrap().rect, moved_outer.inset(ssd_i));

    // Re-maximize and close SSD tab: standalone CSD survivor keeps exact CSD insets.
    m.set_fill(hotaru, Some(true), USABLE);
    m.remove(hotaru);
    assert!(m.get(claude).unwrap().group.is_none());
    assert_eq!(m.get(claude).unwrap().placement, Placement::Fill);
    assert_eq!(m.get(claude).unwrap().rect, USABLE.inset(csd_i));
}

#[test]
fn mixed_ssd_csd_group_stays_aligned_across_relayout_set_ssd_and_reload_normalization() {
    let ssd_i = crate::decor::insets(true);
    let csd_i = crate::decor::insets(false);

    let mut m = model();
    let (d1, d2) = (m.desks()[0].id, m.desks()[1].id);
    both(&mut m, "DP-1");
    m.focus_screen("eDP-1");
    let a = put(&mut m, "ssd-app", Rect::new(100, 100, 400, 300));
    let b = put(&mut m, "csd-app", Rect::new(200, 140, 400, 300));
    m.get_mut(b).unwrap().ssd = false;
    m.stack(a, b).unwrap();
    let free_outer = m.get(a).unwrap().rect.outset(ssd_i);
    assert_eq!(m.get(b).unwrap().rect, free_outer.inset(csd_i));
    m.set_fill(a, Some(true), usable(LAPTOP));
    m.take_relaid();

    // Move Desk 2 from LAPTOP to MONITOR and back: both tabs stay aligned to the
    // exact same outer box on each display and keep matching restore rects.
    m.focus_screen("DP-1");
    m.switch_desk(d2).unwrap();
    assert_eq!(m.get(a).unwrap().rect, usable(MONITOR).inset(ssd_i));
    assert_eq!(m.get(b).unwrap().rect, usable(MONITOR).inset(csd_i));
    let a_res = m.get(a).unwrap().restore.unwrap().outset(ssd_i);
    let b_res = m.get(b).unwrap().restore.unwrap().outset(csd_i);
    assert_eq!(a_res, b_res);
    m.switch_desk(d1).unwrap();
    assert_eq!(m.get(a).unwrap().rect, usable(LAPTOP).inset(ssd_i));
    assert_eq!(m.get(b).unwrap().rect, usable(LAPTOP).inset(csd_i));
    m.set_fill(b, Some(false), usable(LAPTOP));
    assert_eq!(m.get(a).unwrap().rect, free_outer.inset(ssd_i));
    assert_eq!(m.get(b).unwrap().rect, free_outer.inset(csd_i));

    // set_ssd preserves outer rect, restore rect, and home rect.
    m.set_fill(a, Some(true), usable(LAPTOP));
    let (old_r, new_r) = m.set_ssd(a, false).unwrap();
    assert_eq!(old_r, usable(LAPTOP).inset(ssd_i));
    assert_eq!(new_r, usable(LAPTOP).inset(csd_i));
    assert_eq!(m.get(a).unwrap().restore, Some(free_outer.inset(csd_i)));
    assert_eq!(m.set_ssd(a, true), Some((usable(LAPTOP).inset(csd_i), usable(LAPTOP).inset(ssd_i))));

    // Simulate a pre-fix saved model where inactive CSD peer had SSD's content rect:
    // normalize_groups heals it and queues it in relaid.
    m.take_relaid();
    m.focus(Some(a));
    m.get_mut(b).unwrap().rect = usable(LAPTOP).inset(ssd_i);
    m.get_mut(b).unwrap().restore = Some(free_outer.inset(ssd_i));
    m.normalize_groups(|_| false);
    assert_eq!(m.get(b).unwrap().rect, usable(LAPTOP).inset(csd_i));
    assert_eq!(m.get(b).unwrap().restore, Some(free_outer.inset(csd_i)));
    assert_eq!(m.take_relaid(), vec![b]);
}

#[test]
fn reload_repairs_the_active_tab_when_legacy_groups_copied_the_hosts_content() {
    // An odd width beside a left Deskbar gives the right split the extra point.
    let area = Rect::new(231, 24, 1209, 876);
    let free = Rect::new(300, 100, 500, 350);
    let home_free = Rect::new(1600, 120, 800, 480);
    for (placement, outer) in [
        (Placement::Fill, area),
        (Placement::SplitLeft, Rect::new(231, 24, 604, 876)),
        (Placement::SplitRight, Rect::new(835, 24, 605, 876)),
        // A client wider than its nominal half is still pinned to the right.
        (Placement::SplitRight, Rect::new(680, 24, 760, 876)),
    ] {
        for host_ssd in [true, false] {
            let mut m = model();
            m.sync_screens(&[ScreenGeom { area, ..geom("eDP-1", LAPTOP) }], Some("eDP-1"));
            let i = crate::decor::insets(host_ssd);
            let host = put(&mut m, "host", free.inset(i));
            let active = add(&mut m, "active");
            m.get_mut(host).unwrap().ssd = host_ssd;
            m.get_mut(active).unwrap().ssd = !host_ssd;
            m.set_placement(host, placement, outer.inset(i));
            m.get_mut(host).unwrap().home = Some(Home {
                frame: usable(MONITOR),
                rect: usable(MONITOR).inset(i),
                restore: Some(home_free.inset(i)),
            });
            m.stack(host, active).unwrap();
            // The old stack operation copied the host's content into the new,
            // active tab, including the saved free and other-display rectangles.
            let home = m.get(host).unwrap().home;
            let w = m.get_mut(active).unwrap();
            w.rect = outer.inset(i);
            w.restore = Some(free.inset(i));
            w.home = home;
            let mut m: Model = serde_json::from_slice(&serde_json::to_vec(&m).unwrap()).unwrap();
            m.normalize_groups(|_| false);
            assert!(m.is_group_active(active));
            assert_eq!(m.take_relaid(), vec![active]);
            for id in [host, active] {
                let w = m.get(id).unwrap();
                let di = crate::decor::insets(w.ssd);
                assert_eq!(w.rect, outer.inset(di));
                assert_eq!(w.restore, Some(free.inset(di)));
                let h = w.home.unwrap();
                assert_eq!(h.frame, usable(MONITOR));
                assert_eq!(h.rect, h.frame.inset(di));
                assert_eq!(h.restore, Some(home_free.inset(di)));
            }
            let generation = m.generation();
            m.normalize_groups(|_| false);
            assert_eq!(m.generation(), generation);
            assert!(m.take_relaid().is_empty());
            m.set_fill(active, Some(false), area);
            assert_eq!(m.get(host).unwrap().rect, free.inset(i));
            assert_eq!(m.get(active).unwrap().rect, free.inset(crate::decor::insets(!host_ssd)));
        }
    }
}

#[test]
fn reload_repairs_both_misaligned_tabs_but_preserves_an_aligned_constrained_group() {
    let mut m = model();
    m.sync_screens(&[geom("eDP-1", LAPTOP)], Some("eDP-1"));
    let a = add(&mut m, "ssd");
    let b = add(&mut m, "csd");
    m.get_mut(b).unwrap().ssd = false;
    m.stack(a, b).unwrap();
    m.set_fill(b, Some(true), USABLE);
    let csd = crate::decor::insets(false);
    // Neither tab was saved at the top of its placement.
    m.get_mut(a).unwrap().rect = USABLE.inset(ssd()).translate(0, 4);
    m.get_mut(b).unwrap().rect = USABLE.inset(csd).translate(0, 7);
    m.normalize_groups(|_| false);
    let mut changed = m.take_relaid();
    changed.sort();
    assert_eq!(changed, vec![a, b]);
    assert_eq!(m.get(a).unwrap().rect, USABLE.inset(ssd()));
    assert_eq!(m.get(b).unwrap().rect, USABLE.inset(csd));

    // A previous reload could have aligned both tabs to the same wrong
    // frame, leaving the gap in place even after a tab switch.
    m.fit_rect(b, USABLE.inset(ssd()));
    m.normalize_groups(|_| false);
    assert_eq!(m.get(a).unwrap().rect, USABLE.inset(ssd()));
    assert_eq!(m.get(b).unwrap().rect, USABLE.inset(csd));
    m.take_relaid();

    let wider = Rect::new(0, 24, 1600, 876);
    m.fit_rect(a, wider.inset(ssd()));
    m.normalize_groups(|_| false);
    assert!(m.take_relaid().is_empty());
    assert_eq!(m.get(a).unwrap().rect, wider.inset(ssd()));
    assert_eq!(m.get(b).unwrap().rect, wider.inset(csd));
}

#[test]
fn reload_recognizes_a_csd_hosts_size_after_the_ssd_tab_moved_both_contents() {
    let mut m = model();
    m.sync_screens(&[geom("eDP-1", LAPTOP)], Some("eDP-1"));
    let a = add(&mut m, "csd");
    let b = add(&mut m, "ssd");
    m.get_mut(a).unwrap().ssd = false;
    m.set_fill(a, Some(true), USABLE);
    m.stack(a, b).unwrap();
    // The legacy client commit clamped the copied content to the SSD
    // origin, leaving both tabs with the CSD size at the SSD position.
    let csd = USABLE.inset(crate::decor::insets(false));
    let ssd = USABLE.inset(ssd());
    for id in [a, b] {
        m.get_mut(id).unwrap().rect = Rect::new(ssd.x, ssd.y, csd.w, csd.h);
    }
    m.normalize_groups(|_| false);
    assert_eq!(m.get(a).unwrap().rect, csd);
    assert_eq!(m.get(b).unwrap().rect, ssd);

    // An intermediate version could already have aligned the other tab
    // around the SSD tab's frame, which still has the CSD content size.
    m.fit_rect(b, Rect::new(ssd.x, ssd.y, csd.w, csd.h));
    // That size is also a valid negotiated result in a current snapshot.
    m.normalize_groups(|_| true);
    assert_eq!(m.get(b).unwrap().rect.w, csd.w);
    m.normalize_groups(|_| false);
    assert_eq!(m.get(a).unwrap().rect, csd);
    assert_eq!(m.get(b).unwrap().rect, ssd);
}
