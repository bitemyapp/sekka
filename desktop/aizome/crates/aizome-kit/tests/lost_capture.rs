//! A pressed widget can leave the window before the button comes up: its
//! document closes, or the row it's in scrolls away.

use aizome_kit::column;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::{Cursor, PointerButton};
use aizome_kit::testing::Harness;

struct App {
    split: bool,
    name: String,
    presses: usize,
}

#[derive(Clone, Debug)]
enum Msg {
    Close,
    Name(String),
    Press,
}

impl Program for App {
    type Msg = Msg;
    fn info(&self) -> AppInfo {
        AppInfo::new("org.aizome.LostCapture", "Lost capture", "Test")
    }
    fn launched(&mut self, cx: &mut Cx<Msg>) {
        cx.open_window(WindowSpec::new("Lost capture").size(300.0, 260.0));
    }
    fn update(&mut self, msg: Msg, _: &mut Cx<Msg>) {
        match msg {
            Msg::Close => self.split = false,
            Msg::Name(name) => self.name = name,
            Msg::Press => self.presses += 1,
        }
    }
    fn view(&self, _: WindowKey) -> Element<Msg> {
        let document: Element<Msg> = if self.split {
            split(text("Left").id("left"), text("Right")).first_size(150.0).height(Length::Fixed(50.0)).into()
        } else {
            container(text("Closed")).height(50.0).into()
        };
        column![
            document,
            virtual_list(100, 50.0, |i| {
                scroll(container(text(format!("Wide row {i}"))).width(900.0).height(50.0))
                    .horizontal()
                    .id(format!("row-{i}"))
            })
            .height(Length::Fixed(100.0)),
            text_field(&self.name).on_change(Msg::Name).id("field"),
            button("Button").on_press(Msg::Press).id("button"),
        ]
        .into()
    }
}

fn open() -> (Harness<App>, WindowKey) {
    let h = Harness::new(App { split: true, name: String::new(), presses: 0 });
    let w = h.window();
    (h, w)
}

fn cursor(h: &Harness<App>) -> Option<Cursor> {
    h.platform.cursors.values().copied().last()
}

/// Let go over the button, which was never pressed, then click it.
fn release_then_click(h: &mut Harness<App>, w: WindowKey) {
    let button = h.find_id(w, "button").unwrap().center();
    h.move_to(w, button);
    h.release(w, button, PointerButton::Left);
    assert_eq!(h.program().presses, 0, "the release of a lost drag clicked the button");
    h.click(w, button);
    assert_eq!(h.program().presses, 1, "the next click is its own");
}

#[test]
fn a_drag_ends_when_its_widget_leaves_the_view() {
    let (mut h, w) = open();
    let divider = Point::new(h.find_id(w, "left").unwrap().x0 + 150.0, 20.0);
    h.move_to(w, divider);
    h.press(w, divider, PointerButton::Left, 1);
    assert_eq!(cursor(&h), Some(Cursor::ColResize));
    h.send(Msg::Close);
    assert_eq!(cursor(&h), Some(Cursor::Default), "nothing is being resized now");
    let field = h.find_id(w, "field").unwrap().center();
    h.move_to(w, field);
    assert_eq!(cursor(&h), Some(Cursor::Text));
    release_then_click(&mut h, w);
}

#[test]
fn a_drag_ends_when_its_row_scrolls_away() {
    let (mut h, w) = open();
    let row = h.find_id(w, "row-0").unwrap();
    // Its own bar, then the wheel takes the row out of the list.
    h.press(w, Point::new(row.x0 + 20.0, row.y1 - 4.0), PointerButton::Left, 1);
    h.scroll(w, row.center(), Vec2::new(0.0, 2000.0));
    assert!(h.find_id(w, "row-0").is_none());
    release_then_click(&mut h, w);
}
