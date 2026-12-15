//! Inline model selection uses the same cached accounts and catalog as Models.
use aizome_kit::column;
use aizome_kit::prelude::*;
use tasuke_models::CloudProvider;

use super::conversation::compact_name;
use crate::app::{ModelPicker, Msg, Page, PickerAction, Tasuke};

fn mark(provider: CloudProvider) -> &'static str {
    match provider {
        CloudProvider::Anthropic => "A",
        CloudProvider::OpenAi => "O",
        CloudProvider::Google => "G",
    }
}

pub(super) fn trigger(app: &Tasuke) -> Element<Msg> {
    let provider = app.models.cloud.as_ref().map(|r| r.provider);
    let name = if app.chip.name.is_empty() { "Choose model" } else { &app.chip.name };
    let short = compact_name(name, 32);
    let (glyph, label) = match provider {
        Some(p) => (Icon::Cloud, format!("{} · {short} ▾", mark(p))),
        None => (Icon::Cpu, format!("{short} ▾")),
    };
    let mut detail = format!("{name} · {}", app.chip.state.words());
    if let Some(speed) = app.speed {
        detail.push_str(&format!(" · {speed:.0} tokens/s"));
    }
    button(label)
        .icon(glyph)
        .toolbar()
        .weight(600.0)
        .on_press(Msg::ModelPickerOpen)
        .label(format!("Switch model · {detail}"))
        .tooltip(format!("{detail}\nSwitch model (❖⇧M)"))
        .id("composer-model")
        .into()
}

pub(super) fn panel(app: &Tasuke, picker: &ModelPicker) -> Element<Msg> {
    let models = &app.models;
    let current = models.current_choice();
    let choices = models.picker_rows(&picker.query);
    // Keep search under the pointer as matches narrow. Rebuild the scroll
    // state for each query, including after a manual scroll with no key move.
    let height = if picker.error.is_some() { 216.0 } else { 264.0 };
    let mut rows: Vec<Element<Msg>> = Vec::new();
    let mut group = "";
    let mut reveal = 0;
    for (i, item) in choices.into_iter().enumerate() {
        if group != item.group {
            group = item.group;
            rows.push(
                container(text(group).size(11.5).weight(600.0).role(Role::Text3))
                    .align_y(Align::Center)
                    .padding([0.0, 8.0])
                    .into(),
            );
        }
        let active = i == picker.highlighted;
        if active {
            reveal = rows.len();
        }
        let (provider, checked, detail) = match &item.action {
            PickerAction::Choose(choice) => {
                let selected = current.as_ref() == Some(choice);
                let provider = choice.provider();
                let detail = if provider.is_none() && selected {
                    app.chip.state.words()
                } else if group == "Recently used" {
                    provider.map_or("Local", |p| p.company())
                } else {
                    ""
                };
                (provider, selected, detail)
            }
            PickerAction::Connect(p) => (Some(*p), false, ""),
            PickerAction::Downloads => (None, false, ""),
        };
        let ink = |role| if active { Role::OnSelection } else { role };
        let glyph: Element<Msg> = match provider {
            Some(p) => text(mark(p)).weight(700.0).size(12.0).role(ink(Role::Text2)).into(),
            None => icon(Icon::Cpu).size(14.0).role(ink(Role::Text2)).into(),
        };
        let check: Element<Msg> =
            if checked { icon(Icon::Check).size(14.0).role(ink(Role::Accent)).into() } else { space(14.0) };
        let line = row![
            container(glyph).width(16.0).align_x(Align::Center),
            text(item.name.clone()).size(13.0).role(ink(Role::Text)).width(Fill),
            text(detail).size(11.5).role(ink(Role::Text3)),
            check,
        ]
        .align(Align::Center)
        .spacing(7.0)
        .padding([0.0, 8.0])
        .width(Fill);
        let fill = if active {
            Tone::Selection
        } else if picker.hovered == Some(i) {
            Tone::Sunk
        } else {
            Tone::Surface
        };
        rows.push(
            mouse_area(container(line).align_y(Align::Center).width(Fill).height(Fill).fill(fill))
                .on_press(Msg::ModelPickerSelect(item.action))
                .on_hover(move |on| Msg::ModelPickerHover(on.then_some(i)))
                .cursor(aizome_kit::sidestep_ui::Cursor::Pointer)
                .tooltip(item.name.clone())
                .label(item.name)
                .width(Fill)
                .height(Fill)
                .into(),
        );
    }
    let results: Element<Msg> = if rows.is_empty() {
        container(text("No matching models").role(Role::Text3)).height(height).padding(12.0).into()
    } else {
        list(rows).reveal(reveal).height(height).width(Fill).key(("model-results", &picker.query)).into()
    };
    let mut body = column![
        row![
            // search_field consumes the first Escape to clear its text. Here Escape always dismisses.
            text_field(&picker.query)
                .placeholder("Search models or providers…")
                .on_change(Msg::ModelPickerQuery)
                .on_arrow(Msg::ModelPickerMove)
                .on_submit(Msg::ModelPickerSubmit)
                .width(Fill)
                .id("model-picker-search"),
            super::close_panel(),
        ]
        .align(Align::Center)
        .spacing(6.0)
        .width(Fill),
        results,
        divider().edge(Edge::Line),
        text("Default for upcoming turns in all chats").size(11.5).role(Role::Text3),
    ]
    .spacing(7.0)
    .width(Fill);
    if let Some(e) = &picker.error {
        body = body.push(
            scroll(text(e.clone()).size(12.0).role(Role::Danger).wrap().width(Fill)).height(Shrink).max_height(42.0),
        );
    }
    body.push(
        row![
            button("Manage models…").toolbar().icon(Icon::Settings).on_press(Msg::Show(Page::Models)),
            spacer(),
            button("Compare…").toolbar().icon(Icon::ChartBar).on_press(Msg::Show(Page::Compare)),
        ]
        .width(Fill),
    )
    .into()
}
