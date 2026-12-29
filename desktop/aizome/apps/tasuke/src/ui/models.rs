//! Browse one local role at a time or manage cloud accounts. Keep the
//! model in use and navigation above the scrolling results.

use std::collections::HashSet;

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use tasuke_models::{CloudModelRef, CloudProvider, ModelId, Role as ModelRole, ThinkingEffort};

use super::brand_icons::{Brand, brand_icon, brand_icon_inline};
use super::conversation::compact_name;
use super::{WIDE, bar};
use crate::app::{Account, Msg, Page, Tasuke, split_effort_suffix, strip_effort_label};
use crate::models::{self, Card, Device, DeviceKind, Install, Section, Verdict, size};

fn header(app: &Tasuke) -> Element<Msg> {
    let m = &app.models;
    let current = if m.in_use.is_some() || m.cloud.is_some() {
        format!("Default · {} · {}", app.chip.name, app.chip.state.words())
    } else {
        "Choose a default model for conversations".to_owned()
    };
    let title = row![
        text("Models").size(22.0).weight(700.0),
        text(current).size(12.5).role(Role::Text2).wrap().width(Fill),
        button("Compare all").icon(Icon::ChartBar).compact().on_press(Msg::Show(Page::Compare)),
        button("Back to chat")
            .icon(Icon::MessageSquare)
            .compact()
            .on_press(Msg::PageBack)
            .tooltip("Return to your conversation"),
    ]
    .spacing(10.0)
    .align(Align::Center);

    let tabs = ModelRole::ALL.map(Some).into_iter().chain([None]);
    let selected = tabs.clone().position(|r| r == m.browse_role);
    let labels = tabs.map(|role| role.map_or("Cloud", |r| models::role_title(r).0));
    let picker =
        segmented(labels, selected).on_select(|i| Msg::BrowseModels(ModelRole::ALL.get(i).copied())).id("model-tabs");
    let mut controls = row![picker].spacing(10.0).align(Align::Center).width(Fill);
    if m.browse_role.is_some() {
        let hidden = &m.prefs.exclude_lineage;
        let label = match hidden.len() {
            0 => "Origins".to_owned(),
            n => format!("Origins · {n} hidden"),
        };
        let filter = button(label).compact().selected(!hidden.is_empty()).on_press(Msg::ShowOrigins(!m.show_origins));
        controls = controls.push(popover(filter, origins(app), m.show_origins).on_dismiss(Msg::ShowOrigins(false)));
    }
    container(column![title, controls].spacing(12.0).max_width(WIDE))
        .align_x(Align::Center)
        .padding([18.0, 24.0, 12.0, 24.0])
        .width(Fill)
        .into()
}

pub fn view(app: &Tasuke) -> Element<Msg> {
    let m = &app.models;
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(p) = &m.problem {
        parts.push(
            container(
                row![icon(Icon::CircleAlert).size(15.0).role(Role::Danger), text(p.clone()).wrap().line_height(1.4)]
                    .spacing(8.0),
            )
            .padding([8.0, 12.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    }
    let section = m
        .browse_role
        .zip(m.hardware.as_ref())
        .map(|(role, hw)| models::section(role, hw, &m.catalog, &m.prefs, &m.installs_now(), m.in_use.as_ref()));
    // Keep the controls reachable even when a filter or a tab hides the download's card.
    if let Some(d) = &m.download
        && !section.as_ref().is_some_and(|s| s.cards.iter().any(|c| c.id == d.id))
    {
        let name = m.catalog.get(&d.id).map_or(d.id.as_str(), |e| e.name.as_str());
        parts.push(
            column![
                row![
                    text(format!("Downloading {name}")).width(Fill).wrap(),
                    install_actions(&d.id, &m.install(&d.id), false)
                ]
                .align(Align::Center),
                download_progress(&d.progress),
            ]
            .spacing(6.0)
            .width(Fill)
            .into(),
        );
    }
    parts.push(fast_model_bar(app));
    match (m.browse_role, &m.hardware, &section) {
        (None, _, _) => parts.push(accounts(app)),
        (_, Some(hw), Some(s)) => {
            let toggle = button("This computer")
                .icon(if m.show_hardware { Icon::ChevronDown } else { Icon::ChevronRight })
                .plain()
                .compact()
                .on_press(Msg::ShowHardware(!m.show_hardware));
            let mut summary = models::machine_summary(hw);
            if let Some(state) = m.server.split(" · ").next().filter(|s| !s.is_empty()) {
                summary.push_str(&format!(" · Server {}", state.to_lowercase()));
            }
            parts.push(
                container(
                    row![toggle, text(summary).size(12.5).role(Role::Text2).wrap().width(Fill)]
                        .spacing(8.0)
                        .align(Align::Center),
                )
                .padding([5.0, 8.0])
                .fill(Tone::Chrome)
                .border(Edge::Line)
                .width(Fill)
                .into(),
            );
            if m.show_hardware {
                parts.push(machine_details(app, hw));
            }
            parts.push(local_models(app, s));
        }
        _ => parts.push(
            column![text("Looking at this computer…").role(Role::Text2), progress_indeterminate().width(240.0)]
                .spacing(8.0)
                .into(),
        ),
    }
    let results = scroll(
        container(column_of(parts).spacing(10.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([0.0, 24.0, 24.0, 24.0])
            .width(Fill),
    )
    .key(section.as_ref().map_or("cloud", |s| s.title))
    .height(Fill);
    column![header(app), results].width(Fill).height(Fill).into()
}

fn device_line(d: &Device) -> Element<Msg> {
    let glyph = match d.kind {
        DeviceKind::Gpu | DeviceKind::UnifiedGpu => Icon::Microchip,
        DeviceKind::Memory => Icon::MemoryStick,
        DeviceKind::Processor => Icon::Cpu,
    };
    let mut what = d.memory.clone();
    for t in &d.tags {
        what.push_str(&format!(" · {t}"));
    }
    row![
        icon(glyph).size(16.0).role(Role::Text2),
        text(d.name.clone()).size(13.0).width(Fill),
        text(what).mono().size(11.5).role(Role::Text3),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .padding([0.0, 12.0])
    .height(34.0)
    .width(Fill)
    .into()
}

/// This computer: each GPU, memory, processor; what a model may use.
/// A small label in a box: "drives the display", "Recommended".
pub(crate) fn tag(words: &str, role: Role) -> Element<Msg> {
    container(text(words.to_owned()).size(10.5).role(role)).padding([1.0, 6.0]).border(Edge::Line).into()
}

fn machine_details(app: &Tasuke, hw: &tasuke_models::Hardware) -> Element<Msg> {
    let lines: Vec<Element<Msg>> = models::devices(hw).iter().map(device_line).collect();
    let mut body = column![
        container(
            column![
                column_of(lines).spacing(8.0),
                divider().edge(Edge::Line),
                row![
                    super::lead(icon(Icon::Info).size(13.0).role(Role::Text3)),
                    text(models::budget_words(hw)).size(12.5).role(Role::Text2).wrap().line_height(1.4)
                ]
                .spacing(8.0)
                .align(Align::Start),
            ]
            .spacing(10.0)
            .width(Fill)
        )
        .padding([12.0, 14.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill),
    ]
    .spacing(0.0);
    if !app.models.server.is_empty() {
        body = body.push(
            container(
                row![
                    icon(Icon::Server).size(13.0).role(Role::Text3),
                    text(app.models.server.clone()).size(12.0).role(Role::Text3).wrap()
                ]
                .spacing(8.0),
            )
            .padding([8.0, 2.0, 0.0, 2.0]),
        );
    }
    body.width(Fill).into()
}

fn local_models(app: &Tasuke, s: &Section) -> Element<Msg> {
    let comfortable = app
        .models
        .hardware
        .as_ref()
        .is_some_and(|hw| models::first_choice(hw, &app.models.catalog, &app.models.prefs).is_some());
    let mut parts: Vec<Element<Msg>> = vec![text(s.about).size(12.5).role(Role::Text2).wrap().into()];
    if !comfortable
        && let Some(why) = app
            .models
            .hardware
            .as_ref()
            .and_then(|hw| models::why_not_here(hw, app.models.battery, &app.models.catalog, &app.models.prefs))
    {
        parts.push(super::note(Icon::Cpu, Role::Text3, why));
    }
    if s.cards.is_empty() {
        let message = if app.models.prefs.exclude_lineage.is_empty() {
            "No model fits this computer for this role."
        } else {
            "No models match. Try showing more origins."
        };
        parts.push(text(message).size(13.0).role(Role::Text2).into());
    } else {
        let lead = s.cards.iter().take_while(|c| c.curated).count().max(1);
        let (recommended, rest) = s.cards.split_at(lead);
        for c in recommended {
            parts.push(card(app, c, true, comfortable));
        }
        let mut alternatives = Vec::new();
        for c in rest {
            if c.in_use || matches!(c.install, Install::Downloading(_)) {
                parts.push(card(app, c, false, comfortable));
            } else {
                alternatives.push(alternative(app, c));
            }
        }
        if !alternatives.is_empty() {
            parts.push(
                column![
                    aizome_kit::caption(format!("Also fits · {}", alternatives.len())),
                    column_of(alternatives).spacing(4.0).width(Fill),
                ]
                .width(Fill)
                .into(),
            );
        }
    }
    column_of(parts).spacing(10.0).width(Fill).into()
}

fn download_progress(p: &models::Progress) -> Element<Msg> {
    column![progress(p.fraction()).width(Fill), text(p.words()).size(12.0).role(Role::Text2)]
        .spacing(5.0)
        .width(Fill)
        .into()
}

fn fact(glyph: Icon, words: String, width: Length) -> Element<Msg> {
    row![icon(glyph).size(13.0).role(Role::Text3), text(words).size(12.0).role(Role::Text2).wrap().width(Fill)]
        .spacing(6.0)
        .width(width)
        .into()
}

/// What can be done with it, by how its download stands.
fn actions(c: &Card) -> Element<Msg> {
    install_actions(&c.id, &c.install, c.in_use)
}

/// Download, resume, pause, use or remove a model, by how it stands.
pub(crate) fn install_actions(id: &ModelId, install: &Install, in_use: bool) -> Element<Msg> {
    let id = id.clone();
    match install {
        Install::Absent => button("Download").icon(Icon::Download).on_press(Msg::Download(id)).into(),
        Install::Partial { have, total } => column![
            button("Resume download").icon(Icon::Download).on_press(Msg::Download(id.clone())),
            text(format!("{} of {} here", size(*have), size(*total))).size(11.0).role(Role::Text3),
        ]
        .spacing(3.0)
        .align(Align::End)
        .into(),
        Install::Downloading(p) => {
            let toggle: Element<Msg> = if p.paused {
                button("Resume").icon(Icon::Play).on_press(Msg::Resume).into()
            } else {
                button("Pause").icon(Icon::Pause).on_press(Msg::Pause).into()
            };
            row![toggle, button("Cancel").on_press(Msg::CancelDownload)].spacing(6.0).into()
        }
        Install::Installed if in_use => row![
            button("In use").compact().selected(true).enabled(false),
            button("Remove").compact().on_press(Msg::Remove(id)),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into(),
        Install::Installed => row![
            button("Use")
                .primary()
                .compact()
                .on_press(Msg::Use(id.clone()))
                .tooltip("Set as default model for conversations"),
            button("Remove").compact().on_press(Msg::Remove(id)),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into(),
    }
}

fn speed(app: &Tasuke, c: &Card) -> Option<String> {
    match app.models.speeds.get(c.id.as_str()) {
        Some(m) => Some(format!("{:.0} tokens/s, timed here", m.decode)),
        None => c.speed.map(|s| format!("about {s:.0} tokens/s here")),
    }
}

/// Keep the action separate from the disclosure so downloading never toggles the row.
fn alternative(app: &Tasuke, c: &Card) -> Element<Msg> {
    let open = app.models.expanded_model.as_ref() == Some(&c.id);
    let toggle = Msg::ToggleModel(c.id.clone());
    let mut line = row![text(c.name.clone()).size(13.0).weight(650.0).wrap()].spacing(8.0).align(Align::Center);
    if c.vision {
        line = line.push(tag("Sees images", Role::Text2));
    }
    if !c.incidents.is_empty() {
        line = line.push(tooltip(icon(Icon::TriangleAlert).size(14.0).role(Role::Warning), c.incidents.join("\n")));
    }
    if let Some(note) = &c.licence_note {
        line = line.push(tooltip(icon(Icon::Info).size(14.0).role(Role::Text2), note.clone()));
    }
    let subline = if open { provenance(c) } else { summary_facts(app, c) };
    let summary = mouse_area(column![line, text(subline).size(12.0).role(Role::Text2).wrap()].spacing(2.0).width(Fill))
        .width(Fill)
        .on_press(toggle.clone())
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer);
    let arrow = icon_button(if open { Icon::ChevronDown } else { Icon::ChevronRight })
        .compact()
        .plain()
        .on_press(toggle)
        .tooltip(format!("Details for {}", c.name));
    let mut body = column![row![arrow, summary, actions(c)].spacing(8.0).align(Align::Center).width(Fill)]
        .spacing(10.0)
        .width(Fill);
    if open {
        body = body.push(details(app, c));
    }
    container(body).padding([6.0, 12.0, 6.0, 6.0]).border(Edge::Line).width(Fill).key(c.id.0.clone()).into()
}

fn summary_facts(app: &Tasuke, c: &Card) -> String {
    let fit = match c.bar.verdict {
        Verdict::Fits => format!("Fits in {}", size(c.bar.used())),
        Verdict::Tight => format!("Tight fit · {}", size(c.bar.used())),
        Verdict::Split => format!("{} on GPU + {} RAM", size(c.bar.used()), size(c.bar.in_ram.unwrap_or_default())),
        Verdict::Processor => format!("CPU · {}", size(c.bar.used())),
        Verdict::TooLarge => "Too large".into(),
    };
    let mut facts = format!("{fit} · {}", c.score_words);
    if let Some(rate) = speed(app, c) {
        facts.push_str(&format!(" · {rate}"));
    }
    facts
}

fn provenance(c: &Card) -> String {
    let licence = if c.licence_note.is_some() { "licence (see notes)" } else { "licence" };
    format!("By {} · {} · {} · {} {licence}", c.maker, c.lineage, c.origin, c.licence)
}

/// A model: name and tags, maker, lineage and licence; the fit bar;
/// score, speed and size; why it's recommended; what to know.
fn card(app: &Tasuke, c: &Card, recommended: bool, comfortable: bool) -> Element<Msg> {
    let mut tags = row![text(c.name.clone()).size(16.0).weight(700.0).wrap().width(Fill)].spacing(8.0);
    if recommended {
        tags = tags.push(tag(if comfortable { "Recommended" } else { "Best of these" }, Role::Accent));
    }
    if !c.evaluated {
        tags = tags.push(tag("Not evaluated yet", Role::Warning));
    }
    if c.vision {
        tags = tags.push(tag("Sees images", Role::Text2));
    }
    let head = row![
        column![tags, text(provenance(c)).size(12.0).role(Role::Text3).wrap().line_height(1.4)]
            .spacing(4.0)
            .width(Fill),
        actions(c),
    ]
    .spacing(12.0)
    .align(Align::Start);
    let mut parts: Vec<Element<Msg>> = vec![head.into()];
    if let Install::Downloading(p) = &c.install {
        parts.push(download_progress(p));
    }
    parts.push(details(app, c));
    container(column_of(parts).spacing(10.0).width(Fill))
        .padding([12.0, 16.0])
        .fill(Tone::Chrome)
        .border(if recommended { Edge::Line2 } else { Edge::Line })
        .width(Fill)
        .key(c.id.0.clone())
        .into()
}

fn details(app: &Tasuke, c: &Card) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = Vec::new();
    let mut fit =
        column![bar::verdict(&c.bar), bar::bar(&c.bar, 12.0), bar::legend(&c.bar, Fill)].spacing(7.0).width(Fill);
    if let Some(memory) = bar::in_memory(&c.bar) {
        fit = fit.push(container(memory).padding([4.0, 0.0, 0.0, 0.0]).width(Fill));
    }
    parts.push(fit.into());
    let score = match &c.score {
        Some((_, date)) if !date.is_empty() => format!("{} · measured {date}", c.score_words),
        _ => c.score_words.clone(),
    };
    let mut facts = row![fact(Icon::ListChecks, score, Length::fill_portion::<4>())].spacing(18.0);
    if let Some(rate) = speed(app, c) {
        facts = facts.push(fact(Icon::Gauge, rate, Length::fill_portion::<3>()));
    }
    facts = facts.push(fact(
        Icon::HardDriveDownload,
        format!("{} · {}", size(c.download), c.quant),
        Length::fill_portion::<3>(),
    ));
    parts.push(facts.into());
    if let Some(why) = &c.why {
        parts.push(text(why.clone()).size(12.5).role(Role::Text2).wrap().line_height(1.4).into());
    }
    let always_notes: Vec<Element<Msg>> = c
        .incidents
        .iter()
        .map(|i| (Icon::TriangleAlert, Role::Warning, i.clone()))
        .chain(c.licence_note.iter().map(|n| (Icon::Info, Role::Text3, n.clone())))
        .map(|(g, r, n)| {
            row![super::lead(icon(g).size(13.0).role(r)), text(n).size(12.0).role(Role::Text2).wrap().line_height(1.4)]
                .spacing(6.0)
                .align(Align::Start)
                .into()
        })
        .collect();
    if !always_notes.is_empty() {
        parts.push(column_of(always_notes).spacing(4.0).width(Fill).into());
    }
    if !c.notes.is_empty() {
        let open = app.expanded_model_notes.contains(&c.id.0);
        let toggle_id = c.id.0.clone();
        let opener = mouse_area(
            row![
                icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }).size(13.0).role(Role::Faint),
                text("More about this model").size(12.0).role(Role::Text3),
            ]
            .spacing(5.0)
            .align(Align::Center),
        )
        .on_press(Msg::ToggleModelNotes(toggle_id))
        .cursor(aizome_kit::sidestep_ui::Cursor::Pointer);
        parts.push(opener.into());
        if open {
            let extra: Vec<Element<Msg>> = c
                .notes
                .iter()
                .map(|n| {
                    row![
                        super::lead(icon(Icon::Dot).size(13.0).role(Role::Text3)),
                        text(n.clone()).size(12.0).role(Role::Text2).wrap().line_height(1.4),
                    ]
                    .spacing(6.0)
                    .align(Align::Start)
                    .into()
                })
                .collect();
            parts.push(
                container(column_of(extra).spacing(4.0).width(Fill)).padding([0.0, 0.0, 0.0, 12.0]).width(Fill).into(),
            );
        }
    }
    if let Some(m) = &c.measured {
        parts.push(text(format!("Measured at {m}.")).size(11.0).role(Role::Text3).wrap().into());
    }
    column_of(parts).spacing(8.0).width(Fill).into()
}

/// Compact row for configuring the Fast / title-generation model (T3 Code TextGeneration pattern).
fn fast_model_bar(app: &Tasuke) -> Element<Msg> {
    let m = &app.models;
    let trigger_label = match &m.title_model {
        Some(choice) => format!("{} ▾", compact_name(&m.choice_name(choice), 26)),
        None => match m.auto_title_model() {
            Some(auto) => format!("Auto · {} ▾", compact_name(&m.choice_name(&auto), 22)),
            None => "Auto ▾".to_owned(),
        },
    };
    let trigger = button(trigger_label)
        .compact()
        .selected(m.show_title_model_picker)
        .on_press(Msg::ShowTitleModelPicker(!m.show_title_model_picker))
        .tooltip("Choose the fast model used for instant conversation titles")
        .id("fast-model-picker");
    let picker = popover(trigger, fast_model_popover(app), m.show_title_model_picker)
        .on_dismiss(Msg::ShowTitleModelPicker(false));
    container(
        row![
            icon(Icon::Zap).size(14.0).role(Role::Text2),
            text("Fast model").size(12.5).weight(600.0),
            text("Used for instant conversation titles").size(12.0).role(Role::Text3).wrap().width(Fill),
            picker,
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([6.0, 10.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn fast_model_popover(app: &Tasuke) -> Element<Msg> {
    let m = &app.models;
    let auto_selected = m.title_model.is_none();
    let auto_sub = match m.auto_title_model() {
        Some(auto) => format!("Now using {}", compact_name(&m.choice_name(&auto), 28)),
        None => "Uses the fastest connected or active model".to_owned(),
    };
    let auto_row = mouse_area(
        container(
            row![
                icon(Icon::Zap).size(13.0).role(Role::Accent),
                column![
                    text("Auto (fastest available)").size(12.5).weight(600.0),
                    text(auto_sub).size(11.0).role(Role::Text3),
                ]
                .spacing(1.0)
                .width(Fill),
                if auto_selected { icon(Icon::Check).size(13.0).role(Role::Accent).into() } else { space(13.0) },
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([6.0, 8.0])
        .fill(if auto_selected { Tone::Sunk } else { Tone::Surface })
        .width(Fill),
    )
    .on_press(Msg::SetTitleModel(None))
    .cursor(Cursor::Pointer)
    .id("fast-model-auto");

    let choices = m.title_model_choices();
    let mut rows: Vec<Element<Msg>> = Vec::with_capacity(choices.len());
    for (idx, (pp, choice, name)) in choices.into_iter().enumerate() {
        let selected = m.title_model.as_ref() == Some(&choice);
        let brand = Brand::from_picker(pp);
        let line = container(
            row![
                brand_icon_inline(brand, 13.0, false),
                text(compact_name(&name, 30)).size(12.5).width(Fill),
                if selected { icon(Icon::Check).size(13.0).role(Role::Accent).into() } else { space(13.0) },
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([5.0, 8.0])
        .fill(if selected { Tone::Sunk } else { Tone::Surface })
        .width(Fill);
        rows.push(
            mouse_area(line)
                .on_press(Msg::SetTitleModel(Some(choice)))
                .cursor(Cursor::Pointer)
                .id(format!("fast-model-option-{idx}"))
                .into(),
        );
    }

    let list_body: Element<Msg> = if rows.is_empty() {
        container(text("Connect a cloud account or download a model first.").size(12.0).role(Role::Text3).wrap())
            .padding([6.0, 8.0])
            .width(Fill)
            .into()
    } else if rows.len() > 7 {
        scroll(column_of(rows).spacing(2.0).width(Fill)).height(230.0).width(Fill).into()
    } else {
        column_of(rows).spacing(2.0).width(Fill).into()
    };

    column![auto_row, divider().edge(Edge::Line), list_body]
        .spacing(4.0)
        .padding(6.0)
        .width(320.0)
        .into()
}

/// Format a concise connected ACP status without repeating "ACP" when the
/// agent name already includes it (e.g. "Antigravity ACP Server" -> "Connected · official Antigravity ACP").
fn acp_connected_status(agent_name: &str) -> String {
    let trimmed = agent_name.trim();
    let base = trimmed
        .strip_suffix(" Server")
        .or_else(|| trimmed.strip_suffix(" server"))
        .unwrap_or(trimmed)
        .trim();
    if base.is_empty() {
        "Connected · official Antigravity ACP".to_owned()
    } else if base.to_ascii_lowercase().contains("acp") {
        format!("Connected · official {base}")
    } else {
        format!("Connected · official {base} ACP")
    }
}

fn short_effort_label(effort: ThinkingEffort) -> &'static str {
    match effort {
        ThinkingEffort::Off => "Off",
        ThinkingEffort::Low => "Low",
        ThinkingEffort::Medium => "Med",
        ThinkingEffort::High => "High",
        ThinkingEffort::XHigh => "XHigh",
    }
}

fn active_model_pill(name: &str) -> Element<Msg> {
    container(
        row![
            text("In use").size(10.5).weight(600.0).role(Role::Accent),
            text("·").size(10.5).role(Role::Text3),
            text(name.to_owned()).size(11.0).weight(600.0).role(Role::Text),
        ]
        .spacing(4.0)
        .align(Align::Center),
    )
    .padding([1.0, 7.0])
    .fill(Tone::Sunk)
    .border(Edge::Line)
    .into()
}

fn cloud_model_facts(
    models: &crate::app::Models,
    r: &CloudModelRef,
    faults: Option<(u32, u32)>,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some((passed, total)) = faults {
        parts.push(format!("Fixed {passed} of {total} faults"));
    }
    if let Some(m) = models.speeds.get(&r.key()) {
        parts.push(format!("{:.0} tok/s", m.decode));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

enum CloudRow {
    Single {
        model: CloudModelRef,
        name: String,
        facts: Option<String>,
    },
    Variants {
        base_name: String,
        facts: Option<String>,
        variants: Vec<(ThinkingEffort, CloudModelRef)>,
    },
}

fn cloud_rows(models: &crate::app::Models, p: CloudProvider) -> Vec<CloudRow> {
    let mut rows: Vec<CloudRow> = Vec::new();
    let mut measured_ids: Vec<&str> = Vec::new();
    for c in models.catalog.cloud.iter().filter(|c| c.provider == p) {
        measured_ids.push(c.id.as_str());
        let r = CloudModelRef { provider: p, id: c.id.clone() };
        let facts = cloud_model_facts(models, &r, Some((c.faults.passed, c.faults.total)));
        rows.push(CloudRow::Single { model: r, name: c.name.clone(), facts });
    }
    match p {
        CloudProvider::Anthropic => {
            for m in models.anthropic_models.iter().filter(|m| !measured_ids.contains(&m.id.as_str())) {
                let r = CloudModelRef { provider: p, id: m.id.clone() };
                let facts = cloud_model_facts(models, &r, None);
                rows.push(CloudRow::Single { model: r, name: m.name.clone(), facts });
            }
        }
        CloudProvider::OpenAi => {
            for m in models.openai_models.iter().filter(|m| !measured_ids.contains(&m.id.as_str())) {
                let r = CloudModelRef { provider: p, id: m.id.clone() };
                let facts = cloud_model_facts(models, &r, None);
                rows.push(CloudRow::Single { model: r, name: m.name.clone(), facts });
            }
        }
        CloudProvider::Google => {
            if models.google_models.is_empty() && rows.is_empty() {
                let r = CloudModelRef { provider: p, id: tasuke_models::acp::DEFAULT_MODEL_ID.into() };
                let facts = cloud_model_facts(models, &r, None);
                rows.push(CloudRow::Single { model: r, name: "Antigravity Default".into(), facts });
            } else {
                let mut seen_bases: HashSet<String> = HashSet::new();
                for m in models.google_models.iter().filter(|m| !measured_ids.contains(&m.id.as_str())) {
                    let (base, eff) = split_effort_suffix(&m.id);
                    let variants = models.google_variants_for(base);
                    if eff.is_some() && variants.len() >= 2 {
                        if !seen_bases.insert(base.to_owned()) {
                            continue;
                        }
                        let base_name = strip_effort_label(&m.name).to_owned();
                        let variant_refs: Vec<(ThinkingEffort, CloudModelRef)> = variants
                            .into_iter()
                            .map(|(e, id)| (e, CloudModelRef { provider: p, id }))
                            .collect();
                        let speed_ref = models
                            .cloud
                            .as_ref()
                            .filter(|active| variant_refs.iter().any(|(_, vr)| vr == *active))
                            .or_else(|| {
                                variant_refs
                                    .iter()
                                    .find(|(_, vr)| models.speeds.get(&vr.key()).is_some())
                                    .map(|(_, vr)| vr)
                            });
                        let facts = speed_ref.and_then(|r| cloud_model_facts(models, r, None));
                        rows.push(CloudRow::Variants { base_name, facts, variants: variant_refs });
                    } else {
                        let r = CloudModelRef { provider: p, id: m.id.clone() };
                        let facts = cloud_model_facts(models, &r, None);
                        rows.push(CloudRow::Single { model: r, name: m.name.clone(), facts });
                    }
                }
            }
        }
    }
    rows
}

/// Accounts for cloud models (OpenAI, Anthropic, and Google Antigravity ACP).
fn accounts(app: &Tasuke) -> Element<Msg> {
    let models = &app.models;
    let mut blocks: Vec<Element<Msg>> = Vec::new();
    for (i, &p) in CloudProvider::ALL.iter().enumerate() {
        if i > 0 {
            blocks.push(divider().edge(Edge::Line).into());
        }
        let account = models.account(p);
        let (status, role) = match account {
            Account::Unknown => ("Looking in the keyring…".to_owned(), Role::Text3),
            Account::Absent => ("Not connected".to_owned(), Role::Text3),
            Account::Connected { hint, from_env: false } => (format!("Connected · key {hint}"), Role::Text2),
            Account::Connected { hint, from_env: true } => {
                (format!("Connected · key {hint}, from {}", p.env_var()), Role::Text2)
            }
            Account::Subscription { label, plan_usage: true, api_key_hint: Some(hint) } => {
                (format!("Connected · ChatGPT subscription ({label}) · API key {hint}"), Role::Text2)
            }
            Account::Subscription { label, plan_usage: true, api_key_hint: None } => {
                (format!("Connected · ChatGPT subscription ({label})"), Role::Text2)
            }
            Account::Subscription { label, plan_usage: false, .. } => {
                (format!("Signed in ({label}) · ChatGPT plan usage not enabled"), Role::Warning)
            }
            Account::Acp { agent_name, connected: true, .. } => (acp_connected_status(agent_name), Role::Text2),
            Account::Acp { binary_missing: true, .. } => {
                ("Antigravity CLI not installed".to_owned(), Role::Text3)
            }
            Account::Acp { error: Some(e), .. } => (format!("ACP error · {e}"), Role::Warning),
            Account::Acp { .. } => ("Not signed in (official ACP)".to_owned(), Role::Text3),
            Account::ClaudeCli { label, connected: true, api_key_hint: Some(hint), .. } => {
                let sub = if label.starts_with("Claude") {
                    label.clone()
                } else {
                    format!("Claude subscription ({label})")
                };
                (format!("Connected · {sub} · API key {hint}"), Role::Text2)
            }
            Account::ClaudeCli { label, connected: true, api_key_hint: None, .. } => {
                let sub = if label.starts_with("Claude") {
                    label.clone()
                } else {
                    format!("Claude subscription ({label})")
                };
                (format!("Connected · {sub}"), Role::Text2)
            }
            Account::ClaudeCli { binary_missing: true, .. } => {
                ("Claude Code CLI not installed".to_owned(), Role::Text3)
            }
            Account::ClaudeCli { error: Some(e), .. } => (format!("Claude CLI error · {e}"), Role::Warning),
            Account::ClaudeCli { .. } => ("Not signed in (Claude Code CLI)".to_owned(), Role::Text3),
        };
        let control: Option<Element<Msg>> = match account {
            Account::Acp { connected: true, .. } => Some(
                button("Sign out")
                    .compact()
                    .on_press(Msg::Disconnect(p))
                    .tooltip("Sign out of Antigravity ACP (also signs out Antigravity's shared desktop keyring login)")
                    .into(),
            ),
            Account::Connected { from_env: false, .. } => {
                Some(button("Disconnect").compact().on_press(Msg::Disconnect(p)).into())
            }
            Account::Connected { from_env: true, .. } => None,
            Account::Subscription { plan_usage: true, api_key_hint, .. } => Some(subscription_controls(
                p,
                api_key_hint.as_deref(),
                "Remove only the stored Platform API key; keeps your ChatGPT sign-in",
                tasuke_models::chatgpt::CHATGPT_USAGE_SETTINGS_URL,
                "Sign out of your ChatGPT subscription (keeps any stored API key)",
            )),
            Account::ClaudeCli { connected: true, api_key_hint, .. } => Some(subscription_controls(
                p,
                api_key_hint.as_deref(),
                "Remove only the stored Anthropic API key; keeps your Claude subscription linked",
                tasuke_models::claude_cli::CLAUDE_USAGE_SETTINGS_URL,
                "Unlink Claude Code CLI from Tasuke (keeps your terminal `claude` login and any stored API key)",
            )),
            Account::ClaudeCli { connected: false, api_key_hint, .. } => {
                let mut btns: Vec<Element<Msg>> =
                    vec![button("Connect…").icon(Icon::Cloud).compact().on_press(Msg::Connect(p, None)).into()];
                if api_key_hint.is_some() {
                    btns.push(button("Remove API key").compact().on_press(Msg::RemoveApiKey(p)).into());
                }
                btns.push(
                    button("Unlink")
                        .compact()
                        .on_press(Msg::Disconnect(p))
                        .tooltip("Stop using Claude Code CLI in Tasuke")
                        .into(),
                );
                Some(row_of(btns).spacing(6.0).into())
            }
            Account::Subscription { plan_usage: false, api_key_hint, .. } => {
                let mut btns: Vec<Element<Msg>> =
                    vec![button("Enable plan usage").primary().compact().on_press(Msg::ConnectChatGpt(true)).into()];
                if api_key_hint.is_some() {
                    btns.push(button("Remove API key").compact().on_press(Msg::RemoveApiKey(p)).into());
                }
                btns.push(button("Sign out").compact().on_press(Msg::Disconnect(p)).into());
                Some(row_of(btns).spacing(6.0).into())
            }
            _ => Some(button("Connect…").icon(Icon::Cloud).compact().on_press(Msg::Connect(p, None)).into()),
        };

        let connected = account.connected();
        let rows = if connected { cloud_rows(models, p) } else { Vec::new() };
        let expanded = connected && models.expanded_cloud_providers.contains(&p);
        let active_name = models.cloud.as_ref().filter(|r| r.provider == p).map(|r| models.cloud_name(r));
        let subtitle_layout =
            connected || matches!(account, Account::Subscription { .. } | Account::ClaudeCli { .. });

        let mut provider_parts: Vec<Element<Msg>> = Vec::new();
        if subtitle_layout {
            let mut right_controls: Vec<Element<Msg>> = Vec::new();
            if connected && !rows.is_empty() {
                let count = rows.len();
                let label = if expanded {
                    "Hide models ▾".to_owned()
                } else if count == 1 {
                    "1 model ▸".to_owned()
                } else {
                    format!("{count} models ▸")
                };
                right_controls.push(
                    button(label)
                        .compact()
                        .selected(expanded)
                        .on_press(Msg::ToggleCloudProvider(p))
                        .tooltip(if expanded { "Hide models for this provider" } else { "Show models for this provider" })
                        .id(format!("cloud-models-toggle-{}", p.as_str()))
                        .into(),
                );
            }
            if let Some(ctrl) = control {
                right_controls.push(ctrl);
            }
            let mut head_items: Vec<Element<Msg>> = vec![
                brand_icon(Brand::from_provider(Some(p)), 16.0, false),
                text(format!("{} · {}", p.family(), p.company())).size(13.0).weight(600.0).into(),
                spacer().into(),
            ];
            if !right_controls.is_empty() {
                head_items.push(row_of(right_controls).spacing(6.0).align(Align::Center).into());
            }
            provider_parts.push(row_of(head_items).spacing(10.0).align(Align::Center).width(Fill).into());

            let mut sub_items: Vec<Element<Msg>> = vec![
                // Align under provider title (16pt brand icon + 10pt gap = 26pt; minus this row's 8pt spacing = 18pt).
                space(18.0),
                text(status).size(12.0).role(role).wrap().line_height(1.35).width(Fill).into(),
            ];
            if let Some(active) = active_name {
                sub_items.push(active_model_pill(&active));
            }
            provider_parts.push(row_of(sub_items).spacing(8.0).align(Align::Center).width(Fill).into());
        } else {
            let mut line: Vec<Element<Msg>> = vec![
                brand_icon(Brand::from_provider(Some(p)), 16.0, false),
                text(format!("{} · {}", p.family(), p.company())).size(13.0).weight(600.0).into(),
                text(status).size(12.0).role(role).wrap().width(Fill).into(),
            ];
            if let Some(ctrl) = control {
                line.push(ctrl);
            }
            provider_parts.push(row_of(line).spacing(10.0).align(Align::Center).width(Fill).into());
        }

        if expanded && !rows.is_empty() {
            let mut model_rows: Vec<Element<Msg>> = Vec::with_capacity(rows.len());
            for row_item in rows {
                match row_item {
                    CloudRow::Single { model, name, facts } => {
                        let active = models.cloud.as_ref() == Some(&model);
                        let mut items: Vec<Element<Msg>> = vec![
                            text(name).size(12.5).weight(if active { 600.0 } else { 450.0 }).into(),
                        ];
                        if let Some(f) = facts {
                            items.push(text(f).size(11.5).role(Role::Text3).into());
                        }
                        items.push(spacer().into());
                        let use_it: Element<Msg> = if active {
                            button("In use").compact().selected(true).enabled(false).into()
                        } else {
                            button("Use")
                                .compact()
                                .on_press(Msg::UseCloud(model))
                                .tooltip("Set as default model for conversations")
                                .into()
                        };
                        items.push(use_it);
                        model_rows.push(
                            container(row_of(items).spacing(8.0).align(Align::Center).width(Fill))
                                .padding([2.0, 6.0])
                                .fill(if active { Tone::Sunk } else { Tone::Chrome })
                                .width(Fill)
                                .into(),
                        );
                    }
                    CloudRow::Variants { base_name, facts, variants } => {
                        let family_active = variants.iter().any(|(_, r)| models.cloud.as_ref() == Some(r));
                        let mut items: Vec<Element<Msg>> = vec![
                            text(base_name.clone())
                                .size(12.5)
                                .weight(if family_active { 600.0 } else { 450.0 })
                                .into(),
                        ];
                        if let Some(f) = facts {
                            items.push(text(f).size(11.5).role(Role::Text3).into());
                        }
                        items.push(spacer().into());
                        let pills: Vec<Element<Msg>> = variants
                            .into_iter()
                            .map(|(effort, r)| {
                                let selected = models.cloud.as_ref() == Some(&r);
                                let label = short_effort_label(effort);
                                if selected {
                                    button(label)
                                        .compact()
                                        .selected(true)
                                        .enabled(false)
                                        .tooltip("Currently default model for conversations")
                                        .id(format!("cloud-variant-{}", r.id))
                                        .into()
                                } else {
                                    button(label)
                                        .compact()
                                        .on_press(Msg::UseCloud(r.clone()))
                                        .tooltip(format!(
                                            "Use {} ({}) as default model for conversations",
                                            base_name,
                                            effort.label()
                                        ))
                                        .id(format!("cloud-variant-{}", r.id))
                                        .into()
                                }
                            })
                            .collect();
                        items.push(row_of(pills).spacing(4.0).align(Align::Center).into());
                        model_rows.push(
                            container(row_of(items).spacing(8.0).align(Align::Center).width(Fill))
                                .padding([2.0, 6.0])
                                .fill(if family_active { Tone::Sunk } else { Tone::Chrome })
                                .width(Fill)
                                .into(),
                        );
                    }
                }
            }
            provider_parts.push(
                container(column_of(model_rows).spacing(2.0).width(Fill))
                    .padding([4.0, 0.0, 2.0, 20.0])
                    .width(Fill)
                    .into(),
            );
        }

        blocks.push(column_of(provider_parts).spacing(4.0).width(Fill).into());
    }
    blocks.push(
        text(
            "Optional. With your own account, Tasuke can use Claude (Claude Code CLI or API key), GPT (ChatGPT \
             or API key), or Google Gemini via the unmodified official Antigravity ACP CLI. While one is in use, \
             what you ask and what Tasuke sees while it works is sent to that provider."
        )
        .size(12.0)
        .role(Role::Text3)
        .wrap()
        .line_height(1.4)
        .into(),
    );
    container(column_of(blocks).spacing(9.0).width(Fill))
        .padding([12.0, 14.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .key("accounts")
        .into()
}

fn subscription_controls(
    p: CloudProvider,
    api_key_hint: Option<&str>,
    remove_tip: &'static str,
    usage_url: &'static str,
    sign_out_tip: &'static str,
) -> Element<Msg> {
    let mut btns: Vec<Element<Msg>> = Vec::new();
    if api_key_hint.is_none() {
        btns.push(button("API key…").icon(Icon::KeyRound).compact().on_press(Msg::Connect(p, None)).into());
    } else {
        btns.push(
            button("Remove API key")
                .compact()
                .on_press(Msg::RemoveApiKey(p))
                .tooltip(remove_tip)
                .into(),
        );
    }
    btns.push(
        button("Usage & limits")
            .icon(Icon::ExternalLink)
            .compact()
            .on_press(Msg::OpenLink(usage_url.into()))
            .into(),
    );
    btns.push(button("Sign out").compact().on_press(Msg::Disconnect(p)).tooltip(sign_out_tip).into());
    row_of(btns).spacing(6.0).into()
}

/// Hide models by where their makers are.
fn origins(app: &Tasuke) -> Element<Msg> {
    let boxes: Vec<Element<Msg>> = models::origins(&app.models.catalog)
        .into_iter()
        .map(|o| {
            let hidden = app.models.prefs.exclude_lineage.iter().any(|x| x.eq_ignore_ascii_case(&o));
            let origin = o.clone();
            checkbox(o, hidden).on_toggle(move |on| Msg::HideOrigin(origin.clone(), on)).into()
        })
        .collect();
    column![
        aizome_kit::caption("Hide models made in"),
        column_of(boxes).spacing(8.0),
        text("Includes the origins of any models they were built from.")
            .size(12.0)
            .role(Role::Text3)
            .wrap()
            .line_height(1.4)
    ]
    .spacing(8.0)
    .width(192.0)
    .padding([4.0, 12.0, 12.0, 12.0])
    .into()
}
