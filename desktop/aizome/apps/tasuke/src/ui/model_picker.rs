//! Layered inline model & thinking picker: company rail on the left, that
//! provider's models in the center, and static thinking effort on the right.
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::widgets::layout::column as column_of;
use aizome_kit::{column, row};

use super::brand_icons::{Brand, brand_icon};
use super::conversation::compact_name;
use crate::app::{
    ComposerPanel, ModelChoice, ModelPicker, Msg, Page, PickerAction, PickerProvider, Tasuke, strip_effort_label,
};
use tasuke_models::ThinkingEffort;

pub(super) fn trigger(app: &Tasuke) -> Element<Msg> {
    let current = app.models.current_choice();
    let brand = Brand::from_choice(current.as_ref());
    let open = matches!(app.composer_panel, Some(ComposerPanel::Models(_)));
    let caret = if open { "▴" } else { "▾" };

    let raw_name = if app.chip.name.is_empty() { "Choose model" } else { &app.chip.name };
    let effort = current.as_ref().and_then(|c| app.models.effective_effort(c));
    let clean_name = if effort.is_some() { strip_effort_label(raw_name) } else { raw_name };
    let short = compact_name(clean_name, 26);

    let label = match (current.as_ref(), effort) {
        (Some(ModelChoice::Local(_)), Some(ThinkingEffort::Off)) => format!("{short} · Off {caret}"),
        (Some(ModelChoice::Local(_)), _) => format!("{short} {caret}"),
        (Some(ModelChoice::Peer { host, .. }), Some(ThinkingEffort::Off)) => format!("{short} @ {host} · Off {caret}"),
        (Some(ModelChoice::Peer { host, .. }), _) => format!("{short} @ {host} {caret}"),
        (Some(_), Some(e)) => format!("{short} · {} {caret}", e.label()),
        _ => format!("{short} {caret}"),
    };

    let mut detail = match current.as_ref() {
        Some(ModelChoice::Peer { host, .. }) => format!("{clean_name} · on {host}'s GPU"),
        _ => format!("{clean_name} · {}", app.chip.state.words()),
    };
    if let Some(e) = effort {
        let words = match (current.as_ref(), e) {
            (Some(ModelChoice::Local(_) | ModelChoice::Peer { .. }), ThinkingEffort::Off) => "Thinking Off",
            (Some(ModelChoice::Local(_) | ModelChoice::Peer { .. }), _) => "Thinking On",
            _ => e.label(),
        };
        detail.push_str(&format!(" · {words}"));
    }
    if let Some(speed) = app.speed {
        detail.push_str(&format!(" · {speed:.0} tokens/s"));
    }

    let inner = row![
        brand_icon(brand, 15.0, false),
        text(label).size(13.0).weight(600.0).role(if open { Role::Text } else { Role::Text2 }),
    ]
    .spacing(6.0)
    .align(Align::Center);
    let chip = if open {
        container(inner).padding([3.0, 6.0]).fill(Tone::Bar).border(Edge::Line2).bevel()
    } else {
        container(inner).padding([3.0, 6.0])
    };

    mouse_area(chip)
        .on_press(Msg::ModelPickerOpen)
        .cursor(Cursor::Pointer)
        .label(format!("Switch model · {detail}"))
        .tooltip(format!("{detail}\nSwitch model (❖⇧M)"))
        .id("composer-model")
        .into()
}

pub(super) fn panel(app: &Tasuke, picker: &ModelPicker) -> Element<Msg> {
    let models = &app.models;
    let current = models.current_choice();
    let searching = !picker.query.trim().is_empty();
    let choices = models.picker_rows_for(picker.provider, &picker.query);
    let height = if picker.error.is_some() { 224.0 } else { 268.0 };

    // Left rail: company / fleet icons.
    let visible = models.visible_picker_providers();
    let mut rail_items: Vec<Element<Msg>> = Vec::with_capacity(visible.len());
    for &pp in &visible {
        let active_tab = !searching && picker.provider == pp;
        let connected = match pp {
            PickerProvider::Local => true,
            PickerProvider::Fleet => !models.peer_models.is_empty(),
            other => other.cloud().is_none_or(|p| models.account(p).connected()),
        };
        let brand = Brand::from_picker(pp);
        let tip = if pp == PickerProvider::Fleet && !connected {
            "Fleet GPUs · No peers sharing".to_owned()
        } else if pp.cloud().is_some() && !connected {
            format!("{} · Not connected", pp.label())
        } else {
            pp.label().to_owned()
        };
        let indicator = container(space(0.0))
            .width(3.0)
            .height(20.0)
            .fill(if active_tab { Tone::Selection } else { Tone::Surface });
        let tile = container(
            row![
                indicator,
                container(brand_icon(brand, 22.0, !connected && !active_tab))
                    .width(Fill)
                    .center(),
            ]
            .spacing(2.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([7.0, 4.0, 7.0, 0.0])
        .fill(if active_tab { Tone::Sunk } else { Tone::Surface })
        .border(if active_tab { Edge::Line } else { Edge::Color(Color::TRANSPARENT) })
        .width(Fill);

        rail_items.push(
            mouse_area(tile)
                .on_press(Msg::ModelPickerProvider(pp))
                .cursor(Cursor::Pointer)
                .label(pp.label())
                .tooltip(tip)
                .id(format!("model-provider-{}", pp.id_slug()))
                .width(Fill)
                .into(),
        );
    }
    let rail = column_of(rail_items).spacing(4.0).width(48.0).height(height);

    // Middle column: models for the selected company (or cross-provider search hits).
    let section_title = if searching { "Search results" } else { picker.provider.label() };
    let mut rows: Vec<Element<Msg>> = Vec::with_capacity(choices.len());
    for (i, item) in choices.into_iter().enumerate() {
        let active = i == picker.highlighted;
        let (checked, detail) = match &item.action {
            PickerAction::Choose(choice) => {
                let selected = models.is_row_selected(current.as_ref(), choice);
                let detail = if let Some(d) = item.detail.as_deref() {
                    d
                } else if matches!(choice, ModelChoice::Local(_)) && selected {
                    app.chip.state.words()
                } else {
                    ""
                };
                (selected, detail)
            }
            PickerAction::Connect(_) | PickerAction::Downloads => (false, ""),
        };
        let ink = |role| if active { Role::OnSelection } else { role };
        let check: Element<Msg> =
            if checked { icon(Icon::Check).size(14.0).role(ink(Role::Accent)).into() } else { space(14.0) };

        let mut line_items: Vec<Element<Msg>> = Vec::new();
        if searching {
            line_items.push(brand_icon(Brand::from_picker(item.provider), 14.0, false));
        } else if matches!(item.action, PickerAction::Downloads) {
            line_items.push(icon(Icon::Download).size(14.0).role(ink(Role::Text2)).into());
        } else if matches!(item.action, PickerAction::Connect(_)) {
            line_items.push(icon(Icon::KeyRound).size(14.0).role(ink(Role::Text2)).into());
        }
        line_items.push(text(item.name.clone()).size(13.0).role(ink(Role::Text)).width(Fill).into());
        if !detail.is_empty() {
            line_items.push(text(detail).size(11.0).role(ink(Role::Text3)).into());
        }
        line_items.push(check);

        let line = aizome_kit::widgets::layout::row(line_items)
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
                .cursor(Cursor::Pointer)
                .tooltip(item.name.clone())
                .label(item.name)
                .width(Fill)
                .height(Fill)
                .into(),
        );
    }
    let list_area: Element<Msg> = if rows.is_empty() {
        container(text("No matching models").size(12.5).role(Role::Text3))
            .height(Fill)
            .padding(12.0)
            .width(Fill)
            .into()
    } else {
        list(rows)
            .reveal(picker.highlighted)
            .height(Fill)
            .width(Fill)
            .key(("model-results", picker.provider, &picker.query))
            .into()
    };
    let models_col = column![
        container(text(section_title).size(11.5).weight(600.0).role(Role::Text3)).padding([0.0, 6.0]),
        list_area,
    ]
    .spacing(5.0)
    .width(Fill)
    .height(height);

    // Static right column: thinking effort options for active model.
    let thinking_col = thinking_panel(app, current.as_ref(), height);

    let columns = row![
        rail,
        divider().vertical().edge(Edge::Line),
        models_col,
        divider().vertical().edge(Edge::Line),
        thinking_col,
    ]
    .spacing(8.0)
    .align(Align::Start)
    .width(Fill)
    .height(height);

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
        columns,
        divider().edge(Edge::Line),
        text("Default for upcoming turns in all chats").size(11.5).role(Role::Text3),
    ]
    .spacing(7.0)
    .width(Fill);

    if let Some(e) = &picker.error {
        body = body.push(
            scroll(text(e.clone()).size(12.0).role(Role::Danger).wrap().width(Fill))
                .height(Shrink)
                .max_height(42.0),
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

fn thinking_panel(app: &Tasuke, current: Option<&ModelChoice>, height: f64) -> Element<Msg> {
    let models = &app.models;
    let model_subtitle = if app.chip.name.is_empty() {
        "No model".to_owned()
    } else {
        compact_name(strip_effort_label(&app.chip.name), 16)
    };
    let mut items: Vec<Element<Msg>> = vec![
        text("Thinking").size(11.5).weight(600.0).role(Role::Text3).into(),
        text(model_subtitle).size(11.0).role(Role::Text3).into(),
    ];

    match current {
        Some(choice) => {
            let options = models.thinking_options(choice);
            let active = models.effective_effort(choice);
            if options.is_empty() {
                items.push(
                    container(text("Fixed by model").size(11.5).role(Role::Text3).wrap().width(Fill))
                        .padding([6.0, 2.0])
                        .width(Fill)
                        .into(),
                );
            } else {
                for (eff, label) in options {
                    let selected = active == Some(eff);
                    let check: Element<Msg> =
                        if selected { icon(Icon::Check).size(13.0).role(Role::Accent).into() } else { space(13.0) };
                    let row_card = container(
                        row![
                            text(label)
                                .size(12.5)
                                .weight(if selected { 600.0 } else { 450.0 })
                                .role(if selected { Role::Text } else { Role::Text2 })
                                .width(Fill),
                            check,
                        ]
                        .spacing(6.0)
                        .align(Align::Center)
                        .width(Fill),
                    )
                    .padding([5.0, 8.0])
                    .fill(if selected { Tone::Sunk } else { Tone::Surface })
                    .border(if selected { Edge::Line } else { Edge::Color(Color::TRANSPARENT) })
                    .width(Fill);
                    items.push(
                        mouse_area(row_card)
                            .on_press(Msg::SetThinkingEffort(eff))
                            .cursor(Cursor::Pointer)
                            .id(format!("thinking-{}", eff.as_str()))
                            .width(Fill)
                            .into(),
                    );
                }
            }
        }
        None => {
            items.push(
                container(text("Pick a model first").size(11.5).role(Role::Text3).wrap().width(Fill))
                    .padding([6.0, 2.0])
                    .width(Fill)
                    .into(),
            );
        }
    }

    container(column_of(items).spacing(4.0).width(Fill))
        .padding([0.0, 2.0])
        .width(118.0)
        .height(height)
        .into()
}
