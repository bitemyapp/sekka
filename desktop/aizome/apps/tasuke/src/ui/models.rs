//! The Models page: this computer, then for each role the recommended
//! model and the others that fit, each with its fit bar, who made it, its
//! licence, how it did in Sekka's evaluations and what to know about it;
//! and the origins a person can hide.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use tasuke_models::{Bytes, CloudModelRef, CloudProvider, ModelId};

use super::{WIDE, bar};
use crate::app::{Account, Msg, Page, Tasuke};
use crate::models::{self, Card, Device, DeviceKind, Install, Section, size};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let header = row![
        column![
            text("Models").size(22.0).weight(700.0),
            text(
                "These run on this computer. Sekka measured each of them doing Tasuke's work, and what fits \
                 is worked out from this computer's memory. Cloud accounts, below, are optional."
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.4),
        ]
        .spacing(4.0)
        .width(Fill),
        button("Compare all").icon(Icon::ChartBar).on_press(Msg::Show(Page::Compare)),
    ]
    .spacing(16.0)
    .align(Align::Start);
    let mut parts: Vec<Element<Msg>> = vec![header.into()];
    if let Some(p) = &app.models.problem {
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
    match &app.models.hardware {
        None => parts.push(
            column![text("Looking at this computer…").role(Role::Text2), progress_indeterminate().width(240.0)]
                .spacing(8.0)
                .into(),
        ),
        Some(hw) => {
            parts.push(machine(app, hw));
            let sections = models::sections(
                hw,
                &app.models.catalog,
                &app.models.prefs,
                &app.models.installs_now(),
                app.models.in_use.as_ref(),
            );
            for s in &sections {
                parts.push(section(app, s));
            }
            parts.push(accounts(app));
            parts.push(origins(app));
        }
    }
    scroll(
        container(column_of(parts).spacing(22.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("models")
    .into()
}

fn device_line(d: &Device) -> Element<Msg> {
    let glyph = match d.kind {
        DeviceKind::Gpu | DeviceKind::UnifiedGpu => Icon::Microchip,
        DeviceKind::Memory => Icon::MemoryStick,
        DeviceKind::Processor => Icon::Cpu,
    };
    let mut line = row![
        icon(glyph).size(16.0).role(Role::Text2),
        text(d.name.clone()).size(13.0).weight(600.0),
        text(d.memory.clone()).size(12.5).role(Role::Text2),
    ]
    .spacing(10.0);
    for t in &d.tags {
        line = line.push(tag(t, Role::Text2));
    }
    line.into()
}

/// A small label in a box: "drives the display", "Recommended".
pub(crate) fn tag(words: &str, role: Role) -> Element<Msg> {
    container(text(words.to_owned()).size(10.5).role(role)).padding([1.0, 6.0]).border(Edge::Line).into()
}

/// This computer: each GPU, memory, processor; what a model may use.
pub(crate) fn machine(app: &Tasuke, hw: &tasuke_models::Hardware) -> Element<Msg> {
    let lines: Vec<Element<Msg>> = models::devices(hw).iter().map(device_line).collect();
    let mut body = column![
        aizome_kit::caption("This computer"),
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
                    text(app.models.server.clone()).size(12.0).role(Role::Text3)
                ]
                .spacing(8.0),
            )
            .padding([8.0, 2.0, 0.0, 2.0]),
        );
    }
    body.width(Fill).into()
}

fn section(app: &Tasuke, s: &Section) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = vec![
        column![
            text(s.title).size(16.0).weight(700.0),
            text(s.about).size(12.5).role(Role::Text2).wrap().line_height(1.4)
        ]
        .spacing(2.0)
        .into(),
    ];
    if s.cards.is_empty() {
        parts.push(text("Nothing in the catalog fits this computer for this.").size(12.5).role(Role::Text3).into());
    } else {
        let lead = s.cards.iter().take_while(|c| c.curated).count().max(1);
        let (recommended, rest) = s.cards.split_at(lead);
        for c in recommended {
            parts.push(card(app, c, true));
        }
        if !rest.is_empty() {
            parts.push(aizome_kit::caption(format!("Also fits · {}", rest.len())));
            for c in rest {
                parts.push(card(app, c, false));
            }
        }
    }
    column_of(parts).spacing(10.0).width(Fill).key(s.title).into()
}

fn fact(glyph: Icon, words: String) -> Element<Msg> {
    row![icon(glyph).size(13.0).role(Role::Text3), text(words).size(12.0).role(Role::Text2)].spacing(6.0).into()
}

/// What can be done with it, by how its download stands.
fn actions(c: &Card) -> Element<Msg> {
    install_actions(&c.id, &c.install, c.in_use, c.download)
}

/// Download, resume, pause, use or remove a model, by how it stands.
pub(crate) fn install_actions(id: &ModelId, install: &Install, in_use: bool, download: Bytes) -> Element<Msg> {
    let id = id.clone();
    match install {
        Install::Absent => {
            button(format!("Download · {}", size(download))).icon(Icon::Download).on_press(Msg::Download(id)).into()
        }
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
        Install::Installed if in_use => {
            row![
                button("In use").compact().selected(true).enabled(false),
                button("Remove").compact().on_press(Msg::Remove(id)),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .into()
        }
        Install::Installed => {
            row![
                button("Use").primary().compact().on_press(Msg::Use(id.clone())),
                button("Remove").compact().on_press(Msg::Remove(id)),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .into()
        }
    }
}

/// A model: name and tags, maker, lineage and licence; the fit bar;
/// score, speed and size; why it's recommended; what to know.
fn card(app: &Tasuke, c: &Card, first: bool) -> Element<Msg> {
    let mut tags = row![text(c.name.clone()).size(16.0).weight(700.0)].spacing(8.0);
    if first {
        tags = tags.push(tag("Recommended", Role::Accent));
    }
    if c.curated && !first {
        tags = tags.push(tag("Sekka's pick", Role::Text2));
    }
    if !c.evaluated {
        tags = tags.push(tag("Not evaluated yet", Role::Warning));
    }
    if c.vision {
        tags = tags.push(tag("Sees images", Role::Text2));
    }
    let licence = match &c.licence_note {
        Some(_) => format!("{} licence (see notes)", c.licence),
        None => format!("{} licence", c.licence),
    };
    let who = format!("By {} · {} · {} · {}", c.maker, c.lineage, c.origin, licence);
    let head = row![
        column![tags, text(who).size(12.0).role(Role::Text3).wrap().line_height(1.4)].spacing(4.0).width(Fill),
        actions(c),
    ]
    .spacing(12.0)
    .align(Align::Start);
    let mut parts: Vec<Element<Msg>> = vec![head.into()];
    if let Install::Downloading(p) = &c.install {
        parts.push(
            column![progress(p.fraction()).width(Fill), text(p.words()).size(12.0).role(Role::Text2)]
                .spacing(5.0)
                .into(),
        );
    }
    let mut fit = column![bar::verdict(&c.bar), bar::bar(&c.bar, 12.0), bar::legend(&c.bar)].spacing(7.0).width(Fill);
    if let Some(memory) = bar::in_memory(&c.bar) {
        fit = fit.push(container(memory).padding([4.0, 0.0, 0.0, 0.0]).width(Fill));
    }
    parts.push(fit.into());
    let score = match &c.score {
        Some((_, date)) if !date.is_empty() => format!("{} · measured {date}", c.score_words),
        _ => c.score_words.clone(),
    };
    let mut facts = row![fact(Icon::ListChecks, score)].spacing(18.0);
    match (app.models.speeds.get(c.id.as_str()), c.speed) {
        (Some(m), _) => facts = facts.push(fact(Icon::Gauge, format!("{:.0} tokens/s, timed here", m.decode))),
        (None, Some(s)) => facts = facts.push(fact(Icon::Gauge, format!("about {s:.0} tokens/s here"))),
        (None, None) => {}
    }
    facts = facts.push(fact(Icon::HardDriveDownload, format!("{} · {}", size(c.download), c.quant)));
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
            parts.push(container(column_of(extra).spacing(4.0).width(Fill)).padding([0.0, 0.0, 0.0, 12.0]).width(Fill).into());
        }
    }
    if let Some(m) = &c.measured {
        parts.push(text(format!("Measured at {m}.")).size(11.0).role(Role::Text3).into());
    }
    container(column_of(parts).spacing(10.0).width(Fill))
        .padding([14.0, 16.0])
        .fill(Tone::Chrome)
        .border(if first { Edge::Line2 } else { Edge::Line })
        .width(Fill)
        .key(c.id.0.clone())
        .into()
}

/// Claude and OpenAI accounts: each connected or not, and its models to use.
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
        };
        let control: Element<Msg> = match account {
            Account::Connected { from_env: false, .. } => button("Disconnect").on_press(Msg::Disconnect(p)).into(),
            Account::Connected { from_env: true, .. } => space(0.0),
            Account::Subscription { plan_usage: true, api_key_hint, .. } => {
                let mut btns: Vec<Element<Msg>> = Vec::new();
                if api_key_hint.is_none() {
                    btns.push(
                        button("API key…").icon(Icon::KeyRound).compact().on_press(Msg::Connect(p, None)).into(),
                    );
                } else {
                    btns.push(
                        button("Remove API key")
                            .compact()
                            .on_press(Msg::RemoveApiKey(p))
                            .tooltip("Remove only the stored Platform API key; keeps your ChatGPT sign-in")
                            .into(),
                    );
                }
                btns.push(
                    button("Usage & limits")
                        .icon(Icon::ExternalLink)
                        .compact()
                        .on_press(Msg::OpenLink(tasuke_models::chatgpt::CHATGPT_USAGE_SETTINGS_URL.into()))
                        .into(),
                );
                btns.push(
                    button("Sign out")
                        .on_press(Msg::Disconnect(p))
                        .tooltip("Sign out of your ChatGPT subscription (keeps any stored API key)")
                        .into(),
                );
                row_of(btns).spacing(6.0).into()
            }
            Account::Subscription { plan_usage: false, api_key_hint, .. } => {
                let mut btns: Vec<Element<Msg>> = vec![
                    button("Enable plan usage").primary().compact().on_press(Msg::ConnectChatGpt(true)).into(),
                ];
                if api_key_hint.is_some() {
                    btns.push(button("Remove API key").compact().on_press(Msg::RemoveApiKey(p)).into());
                }
                btns.push(button("Sign out").on_press(Msg::Disconnect(p)).into());
                row_of(btns).spacing(6.0).into()
            }
            _ => button("Connect…").icon(Icon::Cloud).on_press(Msg::Connect(p, None)).into(),
        };
        blocks.push(
            row![
                icon(Icon::Cloud).size(16.0).role(Role::Text2),
                text(format!("{} · {}", p.family(), p.company())).size(13.0).weight(600.0),
                text(status).size(12.5).role(role),
                spacer(),
                control,
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
        if !account.connected() {
            continue;
        }
        let mut shown_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for c in models.catalog.cloud.iter().filter(|c| c.provider == p) {
            shown_ids.insert(c.id.as_str());
            let r = CloudModelRef { provider: p, id: c.id.clone() };
            let use_it: Element<Msg> = if models.cloud.as_ref() == Some(&r) {
                button("In use").compact().selected(true).enabled(false).into()
            } else {
                button("Use").compact().on_press(Msg::UseCloud(r.clone())).into()
            };
            let mut facts = format!("Fixed {} of {} faults", c.faults.passed, c.faults.total);
            if let Some(m) = models.speeds.get(&r.key()) {
                facts.push_str(&format!(" · {:.0} tokens/s, timed here", m.decode));
            }
            blocks.push(
                row![
                    space(26.0),
                    text(c.name.clone()).size(12.5),
                    text(facts).size(12.0).role(Role::Text3),
                    spacer(),
                    use_it,
                ]
                .spacing(10.0)
                .align(Align::Center)
                .width(Fill)
                .into(),
            );
        }
        if p == CloudProvider::OpenAi {
            for m in &models.openai_models {
                if shown_ids.contains(m.id.as_str()) {
                    continue;
                }
                let r = CloudModelRef { provider: p, id: m.id.clone() };
                let use_it: Element<Msg> = if models.cloud.as_ref() == Some(&r) {
                    button("In use").compact().selected(true).enabled(false).into()
                } else {
                    button("Use").compact().on_press(Msg::UseCloud(r.clone())).into()
                };
                let mut facts = String::from("Available on your OpenAI plan");
                if let Some(s) = models.speeds.get(&r.key()) {
                    facts.push_str(&format!(" · {:.0} tokens/s, timed here", s.decode));
                }
                blocks.push(
                    row![
                        space(26.0),
                        text(m.name.clone()).size(12.5),
                        text(facts).size(12.0).role(Role::Text3),
                        spacer(),
                        use_it,
                    ]
                    .spacing(10.0)
                    .align(Align::Center)
                    .width(Fill)
                    .into(),
                );
            }
        }
    }
    blocks.push(
        row![
            super::lead(icon(Icon::Info).size(13.0).role(Role::Text3)),
            text(
                "Optional. With your own account, Tasuke can use a Claude or GPT model instead of one on this \
                 computer: worth it when this computer is too small for a good one. While one is in use, what you \
                 ask and what Tasuke sees while it works is sent to its company, which bills your account. Compare \
                 all shows how each did, and times any of them here."
            )
            .size(12.0)
            .role(Role::Text3)
            .wrap()
            .line_height(1.4)
        ]
        .spacing(8.0)
        .align(Align::Start)
        .into(),
    );
    column![
        aizome_kit::caption("Cloud accounts"),
        container(column_of(blocks).spacing(10.0).width(Fill))
            .padding([12.0, 14.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill),
    ]
    .width(Fill)
    .key("accounts")
    .into()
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
        container(
            column![
                aizome_kit::widgets::layout::row(boxes).spacing(18.0),
                text("A model counts as made where its maker is, and where the models it was built from were made.")
                    .size(12.0)
                    .role(Role::Text3)
                    .wrap()
                    .line_height(1.4),
            ]
            .spacing(8.0)
            .width(Fill)
        )
        .padding([12.0, 14.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill),
    ]
    .width(Fill)
    .into()
}
