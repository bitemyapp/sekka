//! The model's page of the settings: the model it thinks with, the others
//! that run well here, cloud accounts, and this computer. A model is a
//! line that opens to how it fits, how it did in Sekka's evaluations and
//! what to know about it.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use tasuke_models::{CloudModelRef, CloudProvider, ModelId};

use super::{bar, fold, heading, note, page, panel, para};
use crate::app::{Account, ModelState, Msg, Page, Tasuke};
use crate::models::{self, Card, Device, DeviceKind, Install, Section, Verdict, size};
use crate::widgets::tap::tap;

/// How many of the others are listed before the rest are asked for.
const SHOWN: usize = 6;

pub fn view(app: &Tasuke) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(p) = &app.models.problem {
        parts.push(panel(note(Icon::CircleAlert, Role::Danger, p.clone())));
    }
    let Some(hw) = &app.models.hardware else {
        parts.push(
            column![text("Looking at this computer…").role(Role::Text2), progress_indeterminate().width(240.0)]
                .spacing(8.0)
                .into(),
        );
        return page("models", parts);
    };
    let sections = models::sections(
        hw,
        &app.models.catalog,
        &app.models.prefs,
        &app.models.installs_now(),
        app.models.in_use.as_ref(),
    );
    let comfortable = models::first_choice(hw, &app.models.catalog, &app.models.prefs).is_some();
    let cards = ranked(&sections, comfortable);
    let local = cards.iter().position(|c| c.card.in_use);
    let mut rest: Vec<&Ranked> = cards.iter().collect();
    let (catalog, prefs) = (&app.models.catalog, &app.models.prefs);
    let why_not = models::why_not_here(hw, app.models.battery, catalog, prefs);
    // With a model here in use, accounts are the alternative, at the end;
    // otherwise they come first.
    let mut title = "On this computer";
    if let Some(r) = &app.models.cloud {
        parts.push(cloud_lead(app, r));
        parts.push(accounts(app, "Your accounts"));
    } else if let Some(i) = local {
        rest.remove(i);
        parts.push(lead(app, &cards[i], "In use"));
        title = "Others that run here";
    } else {
        parts.push(accounts(app, "Your own account"));
        // One worth putting beside an account is put first.
        let best = models::first_choice(hw, catalog, prefs).map(|r| r.id);
        if let Some(i) = rest.iter().position(|r| Some(&r.card.id) == best.as_ref()) {
            parts.push(lead(app, rest.remove(i), "Or on this computer"));
            title = "Others that run here";
        } else {
            title = "Or on this computer";
        }
    }
    if rest.is_empty() && local.is_none() && cards.is_empty() {
        parts.push(column![heading(title), panel(para(why_not.unwrap_or_default()))].width(Fill).into());
    } else if !rest.is_empty() {
        parts.push(others(app, title, &rest, why_not));
    }
    if app.models.cloud.is_none() && local.is_some() {
        parts.push(accounts(app, "Or with your own account"));
    }
    parts.push(machine(app, hw));
    parts.push(origins(app));
    page("models", parts)
}

/// A model with what it's the best of here, if it's the best of anything.
struct Ranked<'a> {
    card: &'a Card,
    best: Option<&'static str>,
}

/// Every model that fits, once: in the order Sekka recommends them for the
/// assistant's work, each marked with what else it's the first choice for.
/// The first is only recommended on a computer that runs it comfortably.
fn ranked(sections: &[Section], comfortable: bool) -> Vec<Ranked<'_>> {
    use tasuke_models::Role as For;
    let mut out: Vec<Ranked<'_>> = Vec::new();
    for s in sections {
        for (i, card) in s.cards.iter().enumerate() {
            let best = (i == 0).then_some(match s.role {
                For::Assistant if comfortable => "Recommended",
                For::Assistant => "Best of these",
                For::Desktop => "Best with the mouse and keys",
                For::Fast => "Quickest",
            });
            match out.iter_mut().find(|r| r.card.id == card.id) {
                Some(r) => r.best = r.best.or(best),
                None => out.push(Ranked { card, best }),
            }
        }
    }
    out
}

/// A small label in a box: "drives the display", "Recommended".
pub(crate) fn tag(words: &str, role: Role) -> Element<Msg> {
    container(text(words.to_owned()).size(10.5).role(role)).padding([1.0, 6.0]).border(Edge::Line).into()
}

/// A state's words, inside a sentence.
fn lower(words: &str) -> String {
    let mut c = words.chars();
    c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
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
pub(crate) fn machine(app: &Tasuke, hw: &tasuke_models::Hardware) -> Element<Msg> {
    let lines: Vec<Element<Msg>> = models::devices(hw).iter().map(device_line).collect();
    let mut under = vec![text(models::budget_words(hw)).size(12.0).role(Role::Text3).wrap().line_height(1.45).into()];
    if !app.models.server.is_empty() {
        under.push(
            text(format!("The model server: {}.", lower(&app.models.server)))
                .size(12.0)
                .role(Role::Text3)
                .wrap()
                .line_height(1.45)
                .into(),
        );
    }
    column![
        form_section("This computer", lines),
        container(column_of(under).spacing(2.0).width(Fill)).padding([8.0, 2.0, 0.0, 2.0]).width(Fill)
    ]
    .width(Fill)
    .key("machine")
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
            button("Use").primary().compact().on_press(Msg::Use(id.clone())),
            button("Remove").compact().on_press(Msg::Remove(id)),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into(),
    }
}

/// How it did, how quick it is and how large, in a line.
fn facts(app: &Tasuke, c: &Card) -> String {
    let mut out = vec![c.score_words.clone()];
    match (app.models.speeds.get(c.id.as_str()), c.speed) {
        (Some(m), _) => out.push(format!("{:.0} tokens/s, timed here", m.decode)),
        (None, Some(s)) => out.push(format!("about {s:.0} tokens/s")),
        (None, None) => {}
    }
    out.push(size(c.download));
    out.join(" · ")
}

/// Who made it, where, and on what terms.
fn who(c: &Card) -> Element<Msg> {
    text(format!("By {} · {} · {} · {} licence", c.maker, c.lineage, c.origin, c.licence))
        .size(12.0)
        .role(Role::Text3)
        .wrap()
        .line_height(1.45)
        .into()
}

/// How it fits in this computer's memory, drawn.
fn fit(c: &Card) -> Element<Msg> {
    let mut fit = column![bar::bar(&c.bar, 12.0), bar::legend(&c.bar)].spacing(7.0).width(Fill);
    if let Some(memory) = bar::in_memory(&c.bar) {
        fit = fit.push(container(memory).padding([4.0, 0.0, 0.0, 0.0]).width(Fill));
    }
    fit.into()
}

/// What to know about it: what it did wrong in the evaluations first.
fn notes(c: &Card, all: bool) -> Vec<Element<Msg>> {
    let mut out: Vec<Element<Msg>> =
        c.incidents.iter().map(|i| note(Icon::TriangleAlert, Role::Warning, i.clone())).collect();
    out.extend(c.licence_note.iter().map(|n| note(Icon::Info, Role::Text3, n.clone())));
    if all {
        out.extend(c.notes.iter().map(|n| note(Icon::Dot, Role::Text3, n.clone())));
        let mut measured = Vec::new();
        if let Some((_, date)) = c.score.as_ref().filter(|(_, d)| !d.is_empty()) {
            measured.push(format!("Evaluated {date}."));
        }
        if let Some(m) = &c.measured {
            measured.push(format!("Speed measured at {m}."));
        }
        measured.push(format!("The file is {}.", c.quant));
        out.push(note(Icon::Dot, Role::Text3, measured.join(" ")));
    }
    out
}

fn downloading(c: &Card) -> Option<Element<Msg>> {
    let Install::Downloading(p) = &c.install else { return None };
    Some(
        column![progress(p.fraction()).width(Fill), text(p.words()).mono().size(11.5).role(Role::Text2)]
            .spacing(6.0)
            .width(Fill)
            .into(),
    )
}

/// The model in use (or the one to start with), at the head of the page.
fn lead(app: &Tasuke, r: &Ranked, title: &str) -> Element<Msg> {
    let c = r.card;
    let all = app.expanded_model_notes.contains(&c.id.0);
    let name = column![
        text(c.name.clone()).size(22.0).weight(700.0),
        text(facts(app, c)).size(12.5).role(Role::Text2).wrap().line_height(1.45),
    ]
    .spacing(3.0)
    .width(Fill);
    // The heading says it's in use.
    let own = match c.install {
        Install::Installed if c.in_use => button("Remove").on_press(Msg::Remove(c.id.clone())).into(),
        // The one thing to do here when nothing's downloaded yet.
        Install::Absent if !c.in_use => {
            button("Download").icon(Icon::Download).primary().on_press(Msg::Download(c.id.clone())).into()
        }
        _ => actions(c),
    };
    let mut parts: Vec<Element<Msg>> = vec![row![name, own].spacing(16.0).align(Align::Start).width(Fill).into()];
    parts.extend(downloading(c));
    parts.push(column![bar::verdict(&c.bar), fit(c)].spacing(8.0).width(Fill).into());
    let about = notes(c, all);
    if !about.is_empty() {
        parts.push(column_of(about).spacing(6.0).width(Fill).into());
    }
    if all {
        if let Some(why) = c.why.as_ref().filter(|_| !c.in_use) {
            parts.push(para(why.clone()));
        }
        parts.push(who(c));
    }
    let opens = if all { "Less about it" } else { "More about it" };
    parts.push(
        row![
            fold(opens, all, Msg::ToggleModelNotes(c.id.0.clone())),
            spacer(),
            button("Compare models").icon(Icon::ChartBar).compact().on_press(Msg::Show(Page::Compare)),
        ]
        .align(Align::Center)
        .width(Fill)
        .into(),
    );
    column![heading(title.to_owned()), panel(column_of(parts).spacing(14.0).width(Fill))].width(Fill).key("lead").into()
}

/// A cloud model in use, at the head of the page.
fn cloud_lead(app: &Tasuke, r: &CloudModelRef) -> Element<Msg> {
    let company = r.provider.company();
    let mut facts = Vec::new();
    if let Some(c) = app.models.catalog.cloud.iter().find(|c| c.provider == r.provider && c.id == r.id) {
        facts.push(format!("Fixed {} of {} faults", c.faults.passed, c.faults.total));
    }
    if let Some(m) = app.models.speeds.get(&r.key()) {
        facts.push(format!("{:.0} tokens/s, timed here", m.decode));
    }
    facts.push(format!("from {company}"));
    let mut body = column![
        row![
            column![
                text(app.models.cloud_name(r)).size(22.0).weight(700.0),
                text(facts.join(" · ")).size(12.5).role(Role::Text2).wrap(),
            ]
            .spacing(3.0)
            .width(Fill),
            button("Compare models").icon(Icon::ChartBar).on_press(Msg::Show(Page::Compare)),
        ]
        .spacing(16.0)
        .align(Align::Start)
        .width(Fill),
        note(
            Icon::Cloud,
            Role::Accent,
            match app.models.account(r.provider) {
                Account::Subscription { plan_usage: true, .. } => format!(
                    "What you ask, and what Tasuke sees while it works, goes to {company}, and counts towards your \
                     ChatGPT plan's limits."
                ),
                _ => format!(
                    "What you ask, and what Tasuke sees while it works, goes to {company}, which bills your account."
                ),
            },
        ),
    ]
    .spacing(14.0)
    .width(Fill);
    if matches!(app.chip.state, ModelState::NoAccount(_)) {
        body = body.push(
            row![
                note(Icon::CircleAlert, Role::Warning, format!("Your {company} account isn't connected.")),
                button("Connect…").on_press(Msg::Connect(r.provider, Some(r.clone()))),
            ]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill),
        );
    }
    column![heading("In use"), panel(body)].width(Fill).key("lead").into()
}

/// A model as a line: its name, how it fits and does here, what can be
/// done with it; opened, the rest.
fn line(app: &Tasuke, r: &Ranked) -> Element<Msg> {
    let c = r.card;
    let open = app.expanded_model_notes.contains(&c.id.0);
    let mut name = row![text(c.name.clone()).size(14.0).weight(600.0)].spacing(8.0).align(Align::Center);
    if let Some(best) = r.best {
        name = name.push(tag(best, Role::Accent));
    }
    if !c.evaluated {
        name = name.push(tag("Not evaluated yet", Role::Text2));
    }
    let (glyph, role) = match c.bar.verdict {
        Verdict::Fits => (Icon::CircleCheck, Role::Success),
        Verdict::Tight | Verdict::Split => (Icon::TriangleAlert, Role::Warning),
        Verdict::Processor => (Icon::Cpu, Role::Warning),
        Verdict::TooLarge => (Icon::CircleX, Role::Danger),
    };
    let mut about = row![
        tooltip(icon(glyph).size(13.0).role(role), c.bar.words()),
        text(facts(app, c)).size(12.0).role(Role::Text3),
    ]
    .spacing(6.0)
    .align(Align::Center);
    if !c.incidents.is_empty() && !open {
        about = about.push(tooltip(tag("Did harm in tests", Role::Warning), c.incidents.join(" ")));
    }
    let opener = tap(
        row![
            column![name, about].spacing(3.0).width(Fill),
            icon(if open { Icon::ChevronUp } else { Icon::ChevronDown }).size(13.0).role(Role::Text3),
        ]
        .spacing(10.0)
        .align(Align::Center)
        .padding([9.0, 12.0])
        .width(Fill),
        Msg::ToggleModelNotes(c.id.0.clone()),
    )
    .named(c.name.clone());
    let head = row![
        Element::from(opener).width(Fill),
        // One width for every line's, so the chevrons stand in a column.
        container(actions(c)).align_x(Align::End).padding([0.0, 12.0, 0.0, 0.0]).width(184.0),
    ]
    .align(Align::Center)
    .width(Fill);
    let mut parts: Vec<Element<Msg>> = vec![head.into()];
    if let Some(d) = downloading(c) {
        parts.push(container(d).padding([0.0, 12.0, 12.0, 12.0]).width(Fill).into());
    }
    if open {
        let mut more: Vec<Element<Msg>> = Vec::new();
        more.extend(c.why.clone().map(para));
        more.push(column![bar::verdict(&c.bar), fit(c)].spacing(8.0).width(Fill).into());
        more.push(column_of(notes(c, true)).spacing(6.0).width(Fill).into());
        more.push(who(c));
        parts.push(
            container(column_of(more).spacing(12.0).width(Fill)).padding([4.0, 12.0, 14.0, 12.0]).width(Fill).into(),
        );
    }
    column_of(parts).width(Fill).key(c.id.0.clone()).into()
}

/// The rest, a line each; `why_not` says why none of them is suggested.
fn others(app: &Tasuke, title: &'static str, rest: &[&Ranked], why_not: Option<&'static str>) -> Element<Msg> {
    let all = app.folds.contains("models");
    // One that's here or on its way is always listed.
    let here = |r: &Ranked| !matches!(r.card.install, Install::Absent);
    let shown: Vec<Element<Msg>> = rest
        .iter()
        .enumerate()
        .filter(|(i, r)| all || *i < SHOWN || here(r) || r.best.is_some())
        .map(|(_, r)| line(app, r))
        .collect();
    let hidden = rest.len() - shown.len();
    // Said before the buttons that would start one.
    let mut body = match why_not {
        Some(why) => column![
            heading(title),
            container(note(Icon::Cpu, Role::Text3, why)).padding([0.0, 2.0, 2.0, 2.0]).width(Fill),
            form_section("", shown),
        ],
        None => column![form_section(title, shown)],
    }
    .spacing(8.0)
    .width(Fill);
    if hidden > 0 || all && rest.len() > SHOWN {
        let words = if all { "Fewer".to_owned() } else { format!("{hidden} more that fit") };
        body = body.push(container(fold(&words, all, Msg::Fold("models"))).padding([0.0, 8.0]));
    }
    body.key("others").into()
}

/// An account: what it is, whether it's connected, and what to do about it.
fn account_row(app: &Tasuke, p: CloudProvider) -> Element<Msg> {
    let account = app.models.account(p);
    let status = match account {
        Account::Unknown => "Looking in the keyring…".to_owned(),
        Account::Absent => "Not connected".to_owned(),
        Account::Connected { hint, from_env: false } => format!("Connected with the key {hint}"),
        Account::Connected { hint, from_env: true } => format!("Connected with the key {hint}, from {}", p.env_var()),
        Account::Subscription { label, plan_usage: true, api_key_hint: Some(hint) } => {
            format!("Connected with your ChatGPT subscription ({label}) and the key {hint}")
        }
        Account::Subscription { label, plan_usage: true, api_key_hint: None } => {
            format!("Connected with your ChatGPT subscription ({label})")
        }
        Account::Subscription { label, plan_usage: false, .. } => {
            format!("Signed in ({label}), but it can't use your plan yet")
        }
    };
    let connect = || button("Connect…").on_press(Msg::Connect(p, None)).into();
    let control: Element<Msg> = match account {
        Account::Connected { from_env: false, .. } => button("Disconnect").on_press(Msg::Disconnect(p)).into(),
        Account::Connected { from_env: true, .. } => space(0.0),
        Account::Subscription { plan_usage, api_key_hint, .. } => {
            let mut row: Vec<Element<Msg>> = Vec::new();
            if *plan_usage {
                row.push(
                    icon_button(Icon::Gauge)
                        .on_press(Msg::OpenLink(tasuke_models::chatgpt::CHATGPT_USAGE_SETTINGS_URL.into()))
                        .tooltip("Usage and limits, in your browser")
                        .into(),
                );
            } else {
                row.push(button("Use my plan").primary().on_press(Msg::ConnectChatGpt(true)).into());
            }
            row.push(match api_key_hint {
                Some(_) => button("Remove key")
                    .on_press(Msg::RemoveApiKey(p))
                    .tooltip("Removes only the API key. You stay signed in to ChatGPT.")
                    .into(),
                None => button("Add key…").on_press(Msg::Connect(p, None)).into(),
            });
            row.push(
                button("Sign out")
                    .on_press(Msg::Disconnect(p))
                    .tooltip("Signs out of ChatGPT. An API key stays.")
                    .into(),
            );
            row_of(row).spacing(6.0).align(Align::Center).into()
        }
        _ => connect(),
    };
    form_row(format!("{}, from {}", p.family(), p.company()), control).description(status).icon(Icon::Cloud).into()
}

fn cloud_row(app: &Tasuke, r: CloudModelRef, name: String, facts: String) -> Element<Msg> {
    let in_use = app.models.cloud.as_ref() == Some(&r);
    let mut facts = facts;
    if let Some(m) = app.models.speeds.get(&r.key()) {
        facts.push_str(&format!(" · {:.0} tokens/s, timed here", m.decode));
    }
    let use_it = if in_use {
        button("In use").compact().selected(true).enabled(false)
    } else {
        button("Use").compact().on_press(Msg::UseCloud(r.clone()))
    };
    row![text(name).size(13.0).weight(550.0), text(facts).size(12.0).role(Role::Text3).width(Fill), use_it,]
        .spacing(10.0)
        .align(Align::Center)
        .padding([0.0, 12.0, 0.0, 38.0])
        .height(36.0)
        .width(Fill)
        .key(r.key())
        .into()
}

/// Claude and OpenAI accounts: each connected or not, and its models to use.
fn accounts(app: &Tasuke, title: &'static str) -> Element<Msg> {
    let models = &app.models;
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for &p in CloudProvider::ALL.iter() {
        rows.push(account_row(app, p));
        if !models.account(p).connected() {
            continue;
        }
        let measured: Vec<&str> =
            models.catalog.cloud.iter().filter(|c| c.provider == p).map(|c| c.id.as_str()).collect();
        for c in models.catalog.cloud.iter().filter(|c| c.provider == p) {
            let r = CloudModelRef { provider: p, id: c.id.clone() };
            rows.push(cloud_row(
                app,
                r,
                c.name.clone(),
                format!("Fixed {} of {} faults", c.faults.passed, c.faults.total),
            ));
        }
        if p == CloudProvider::OpenAi {
            for m in models.openai_models.iter().filter(|m| !measured.contains(&m.id.as_str())) {
                let r = CloudModelRef { provider: p, id: m.id.clone() };
                rows.push(cloud_row(app, r, m.name.clone(), "On your OpenAI plan".to_owned()));
            }
        }
    }
    column![
        form_section(title, rows),
        container(
            text(
                "While one of these is in use, what you ask and what Tasuke sees while it works is sent to its company. \
                 A ChatGPT plan covers what you use; an API key is billed by use."
            )
            .size(12.0)
            .role(Role::Text3)
            .wrap()
            .line_height(1.45)
        )
        .padding([8.0, 2.0, 0.0, 2.0])
        .width(Fill)
    ]
    .width(Fill)
    .key("accounts")
    .into()
}

/// Hide models by where their makers are.
fn origins(app: &Tasuke) -> Element<Msg> {
    let open = app.folds.contains("origins");
    let hidden = app.models.prefs.exclude_lineage.len();
    let words = match hidden {
        0 => "Hide models by where they're made".to_owned(),
        1 => "Models from 1 place are hidden".to_owned(),
        n => format!("Models from {n} places are hidden"),
    };
    let mut parts: Vec<Element<Msg>> =
        vec![container(fold(&words, open, Msg::Fold("origins"))).padding([0.0, 8.0]).into()];
    if open {
        let boxes: Vec<Element<Msg>> = models::origins(&app.models.catalog)
            .into_iter()
            .map(|o| {
                let hidden = app.models.prefs.exclude_lineage.iter().any(|x| x.eq_ignore_ascii_case(&o));
                let origin = o.clone();
                checkbox(o, hidden).on_toggle(move |on| Msg::HideOrigin(origin.clone(), on)).into()
            })
            .collect();
        parts.push(panel(
            column![
                text("Hide models made in").size(13.0).role(Role::Text2),
                row_of(boxes).spacing(18.0),
                text("A model counts as made where its maker is, and where the models it was built from were made.")
                    .size(12.0)
                    .role(Role::Text3)
                    .wrap()
                    .line_height(1.4),
            ]
            .spacing(10.0)
            .width(Fill),
        ));
    }
    column_of(parts).spacing(8.0).width(Fill).key("origins").into()
}
