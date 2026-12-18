//! Fleet overview and remote conversation entry points across the person's
//! tailnet and `[remote.machines]` entries.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use tasuke_models::ModelId;

use super::WIDE;
use super::models::tag;
use crate::app::{Conversation, MachineEntry, ModelChoice, Msg, Page, RemoteSessionItem, Tasuke};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let mp = &app.machines;
    let refresh_label = if mp.loading { "Refreshing…" } else { "Refresh" };
    let header = row![
        column![
            text("Machines").size(22.0).weight(700.0),
            text("Start a conversation directly on a peer machine, or inspect tools-only nodes from this computer.")
                .size(13.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4),
        ]
        .spacing(4.0)
        .width(Fill),
        button(refresh_label)
            .icon(Icon::RefreshCw)
            .compact()
            .enabled(!mp.loading)
            .on_press(Msg::MachinesRefresh)
            .id("machines-refresh"),
    ]
    .spacing(12.0)
    .align(Align::Start)
    .width(Fill);

    let mut sections: Vec<Element<Msg>> = vec![header.into(), local_banner(app)];

    if let Some(err) = &mp.error {
        sections.push(notice_banner(Icon::CircleAlert, Role::Warning, err));
    } else if let Some(msg) = &mp.notice {
        sections.push(notice_banner(Icon::Info, Role::Accent, msg));
    }

    if mp.loading && mp.machines.is_empty() {
        sections.push(
            container(
                column![
                    text("Looking for machines on your tailnet…").size(13.0).role(Role::Text2),
                    progress_indeterminate().width(240.0),
                ]
                .spacing(10.0)
                .align(Align::Center),
            )
            .center()
            .padding([36.0, 24.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    } else if mp.machines.is_empty() {
        sections.push(empty_hero());
    } else {
        let cards: Vec<Element<Msg>> = mp.machines.iter().map(|m| machine_card(app, m)).collect();
        sections.push(column_of(cards).spacing(14.0).width(Fill).into());
    }

    scroll(
        container(column_of(sections).spacing(18.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("machines")
    .into()
}

fn local_banner(app: &Tasuke) -> Element<Msg> {
    let mp = &app.machines;
    let status = if mp.local_remote_enabled {
        format!("Listening on tailnet :{}", mp.local_port)
    } else {
        "Outbound only · peers cannot initiate turns here".to_owned()
    };
    let status_role = if mp.local_remote_enabled { Role::Success } else { Role::Text3 };
    let checked = mp
        .last_checked
        .map(|ts| format!("Checked {}", app.clock().brief(ts)))
        .unwrap_or_default();

    let mut bar = row![
        icon(Icon::Laptop).size(14.0).role(Role::Text2),
        text("This computer").size(12.5).weight(600.0),
        tag(&status, status_role),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill);
    if mp.local_remote_enabled && mp.local_share_models {
        bar = bar.push(tag(&format!("Sharing models :{}", mp.local_models_port), Role::Accent));
    }
    bar = bar.push(spacer());
    if mp.local_remote_enabled {
        let toggle_label = if mp.local_share_models { "Stop sharing" } else { "Share models" };
        let toggle_icon = if mp.local_share_models { Icon::CircleMinus } else { Icon::Server };
        bar = bar.push(
            button(toggle_label)
                .icon(toggle_icon)
                .compact()
                .on_press(Msg::MachinesSetShareModels(!mp.local_share_models))
                .id("machines-share-models"),
        );
    }
    if !checked.is_empty() {
        bar = bar.push(text(checked).size(11.5).role(Role::Text3));
    }

    container(bar)
        .padding([8.0, 12.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .into()
}

fn notice_banner(glyph: Icon, role: Role, words: &str) -> Element<Msg> {
    container(
        row![
            super::lead(icon(glyph).size(14.0).role(role)),
            text(words.to_owned()).size(12.5).wrap().line_height(1.4).width(Fill),
        ]
        .spacing(8.0)
        .align(Align::Start)
        .width(Fill),
    )
    .padding([9.0, 12.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn empty_hero() -> Element<Msg> {
    container(
        column![
            container(icon(Icon::Server).size(24.0).role(Role::Accent))
                .padding(12.0)
                .fill(Tone::Raised)
                .border(Edge::Line),
            text("No peer machines found yet").size(16.0).weight(700.0),
            text(
                "Sign in to Tailscale on your Sekka machines, or list peers under [remote.machines] in \
                 ~/.config/tasuke/config.toml. On each peer you want to reach, set:"
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .center(),
            container(text("[remote]\nenabled = true").mono().size(12.0).role(Role::Text2))
                .padding([8.0, 14.0])
                .fill(Tone::Sunk)
                .border(Edge::Line),
            button("Check again").icon(Icon::RefreshCw).on_press(Msg::MachinesRefresh),
        ]
        .spacing(10.0)
        .align(Align::Center)
        .max_width(480.0),
    )
    .center()
    .padding([34.0, 28.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn machine_card(app: &Tasuke, m: &MachineEntry) -> Element<Msg> {
    let (status_label, status_role, server_role) = if m.can_host_chat() {
        ("Ready", Role::Success, Role::Success)
    } else if m.reachable {
        ("Tools only", Role::Accent, Role::Accent)
    } else if m.online {
        ("Unreachable", Role::Warning, Role::Warning)
    } else {
        ("Offline", Role::Text3, Role::Text3)
    };

    let mut title_row: Vec<Element<Msg>> = vec![
        icon(Icon::Server).size(16.0).role(server_role).into(),
        text(m.name.clone()).size(15.0).weight(650.0).into(),
        tag(status_label, status_role),
    ];
    if m.reachable && m.subscribed {
        title_row.push(tag("Live", Role::Accent));
    }
    if m.active_turns > 0 {
        let turns = if m.active_turns == 1 { "1 active turn".to_owned() } else { format!("{} active turns", m.active_turns) };
        title_row.push(tag(&turns, Role::Warning));
    }

    let action: Option<Element<Msg>> = if m.can_host_chat() {
        Some(
            button("New chat")
                .icon(Icon::SquarePen)
                .primary()
                .compact()
                .on_press(Msg::NewRemoteConversation(m.name.clone()))
                .id(format!("machine-chat-{}", m.name))
                .into(),
        )
    } else if m.reachable {
        Some(
            button("Use from local chat")
                .icon(Icon::Terminal)
                .compact()
                .on_press(Msg::AskLocalAboutMachine(m.name.clone()))
                .tooltip(format!("Open a local conversation with fleet tools targeting {}", m.name))
                .id(format!("machine-tools-{}", m.name))
                .into(),
        )
    } else {
        None
    };

    let mut addr_line = m.address.clone();
    if let Some(dns) = &m.dns_name {
        addr_line.push_str(&format!(" · {dns}"));
    }
    if m.configured {
        addr_line.push_str(" · configured");
    }

    let left_head = column![
        row_of(title_row).spacing(8.0).align(Align::Center),
        text(addr_line).mono().size(11.5).role(Role::Text3),
    ]
    .spacing(3.0)
    .width(Fill);

    let mut head_row = row![left_head].spacing(12.0).align(Align::Center).width(Fill);
    if let Some(btn) = action {
        head_row = head_row.push(btn);
    }

    let mut body: Vec<Element<Msg>> = vec![head_row.into()];

    if let Some(hw) = &m.hardware {
        body.push(
            row![icon(Icon::Cpu).size(13.0).role(Role::Text3), text(hw.clone()).size(12.5).role(Role::Text2)]
                .spacing(7.0)
                .align(Align::Center)
                .into(),
        );
    }

    if m.has_model {
        let model_text = m.model_display().unwrap_or_else(|| "Model configured".into());
        let glyph = if m.provider.is_some() { Icon::Cloud } else { Icon::Cpu };
        body.push(
            row![
                icon(glyph).size(13.0).role(Role::Accent),
                text(format!("Model: {model_text}")).size(12.5).role(Role::Text2),
            ]
            .spacing(7.0)
            .align(Align::Center)
            .into(),
        );
    } else if m.reachable {
        body.push(
            row![
                super::lead(icon(Icon::Terminal).size(13.0).role(Role::Accent)),
                text(
                    "No model configured on this node. Your local Tasuke can still inspect files and run approved \
                     commands here."
                )
                .size(12.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4)
                .width(Fill),
            ]
            .spacing(7.0)
            .align(Align::Start)
            .width(Fill)
            .into(),
        );
    }

    if m.reachable && m.shared_models_port.is_some() && !m.shared_models.is_empty() {
        let cur = app.models.current_choice();
        let mut chips: Vec<Element<Msg>> = Vec::with_capacity(m.shared_models.len());
        for sm in &m.shared_models {
            let choice = ModelChoice::Peer { host: m.name.clone(), id: ModelId::new(sm.id.clone()) };
            let active = cur.as_ref() == Some(&choice);
            let label = if sm.loaded {
                format!("{} · loaded", sm.name)
            } else {
                sm.name.clone()
            };
            let btn = button(label)
                .compact()
                .icon(if active { Icon::Check } else { Icon::Server })
                .on_press(Msg::UsePeerModel(m.name.clone(), ModelId::new(sm.id.clone())))
                .id(format!("machine-model-{}-{}", m.name, sm.id));
            chips.push(if active { btn.primary().into() } else { btn.into() });
        }
        let mut chip_rows: Vec<Element<Msg>> = Vec::new();
        let mut iter = chips.into_iter();
        loop {
            let mut row_items: Vec<Element<Msg>> = Vec::with_capacity(3);
            for _ in 0..3 {
                if let Some(item) = iter.next() {
                    row_items.push(item);
                } else {
                    break;
                }
            }
            if row_items.is_empty() {
                break;
            }
            chip_rows.push(row_of(row_items).spacing(6.0).align(Align::Center).into());
        }
        body.push(
            column![
                text("Shared models (use GPU from this computer)").size(11.5).weight(600.0).role(Role::Text3),
                column_of(chip_rows).spacing(6.0).width(Fill),
            ]
            .spacing(5.0)
            .width(Fill)
            .into(),
        );
    }

    if !m.projects.is_empty() {
        let joined = m.projects.iter().map(|p| format!("@{p}")).collect::<Vec<_>>().join(", ");
        body.push(
            row![
                icon(Icon::FolderGit).size(13.0).role(Role::Text3),
                text(format!("Projects: {joined}")).size(12.0).role(Role::Text3).wrap().width(Fill),
            ]
            .spacing(7.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    }

    if m.online && !m.reachable {
        let reason = m.error.as_deref().unwrap_or("tasuke-daemon is not listening on the tailnet");
        body.push(
            column![
                row![
                    super::lead(icon(Icon::CircleAlert).size(13.0).role(Role::Warning)),
                    text(reason.to_owned()).size(12.0).role(Role::Text2).wrap().line_height(1.4).width(Fill),
                ]
                .spacing(7.0)
                .align(Align::Start)
                .width(Fill),
                text("Check that tasuke-daemon is running there with [remote] enabled = true in config.toml.")
                    .size(11.5)
                    .role(Role::Text3)
                    .wrap()
                    .line_height(1.35),
            ]
            .spacing(3.0)
            .width(Fill)
            .into(),
        );
    }

    if m.reachable && !m.sessions.is_empty() {
        body.push(divider().edge(Edge::Line).into());
        body.push(text("Recent conversations").size(11.5).weight(600.0).role(Role::Text3).into());
        let rows: Vec<Element<Msg>> = m
            .sessions
            .iter()
            .take(5)
            .map(|s| session_row(app, &m.name, s))
            .collect();
        body.push(column_of(rows).spacing(4.0).width(Fill).into());
    }

    container(column_of(body).spacing(8.0).width(Fill))
        .padding([14.0, 16.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .key(("machine", &m.name))
        .into()
}

fn session_row(app: &Tasuke, machine: &str, s: &RemoteSessionItem) -> Element<Msg> {
    let title = if s.title.trim().is_empty() { "Untitled conversation" } else { s.title.trim() };
    let (glyph, role) = if s.running {
        (Icon::CircleDot, Role::Accent)
    } else {
        (Icon::MessageSquare, Role::Text3)
    };
    let mut row_items: Vec<Element<Msg>> = vec![
        icon(glyph).size(13.0).role(role).into(),
        text(title.to_owned()).size(12.5).weight(if s.running { 600.0 } else { 450.0 }).width(Fill).into(),
    ];
    if let Some(proj) = &s.project {
        row_items.push(text(format!("@{proj}")).size(11.5).role(Role::Text3).into());
    }
    if s.running {
        row_items.push(tag("Running", Role::Accent));
    }
    row_items.push(text(app.clock().brief(s.updated)).size(11.5).role(Role::Text3).into());

    mouse_area(
        container(row_of(row_items).spacing(7.0).align(Align::Center).width(Fill))
            .padding([5.0, 8.0])
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .width(Fill),
    )
    .on_press(Msg::OpenRemoteSession { machine: machine.to_owned(), session_id: s.id.clone() })
    .cursor(Cursor::Pointer)
    .tooltip(format!("Open \"{title}\" from {machine}"))
    .id(format!("machine-session-{}", s.id))
    .width(Fill)
    .into()
}

pub(super) fn picker_panel(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    let refresh = icon_button(Icon::RefreshCw)
        .compact()
        .enabled(!app.machines.loading)
        .on_press(Msg::MachinesRefresh)
        .label("Refresh machines")
        .tooltip("Refresh machines")
        .id("composer-machines-refresh");
    let header = row![
        text("Machines").size(14.0).weight(600.0),
        spacer(),
        refresh,
        super::close_panel(),
    ]
    .spacing(4.0)
    .width(Fill)
    .align(Align::Center);

    let summary = if c.is_empty() && !c.is_busy() {
        "Choose where this conversation runs.".to_owned()
    } else if let Some(r) = &c.remote {
        format!("This thread runs on {}. Pick another machine to start a new chat.", r.machine)
    } else {
        "This thread runs on this computer. Pick a peer to start a new chat.".to_owned()
    };

    let empty = c.is_empty() && !c.is_busy();
    let local_selected = !c.is_remote();
    let local_detail = if app.chip.name.is_empty() { "No local model".to_owned() } else { app.chip.name.clone() };
    let local_action = if local_selected {
        Msg::ComposerPanelClose
    } else if empty {
        Msg::SetConversationMachine(c.id, None)
    } else {
        Msg::NewConversation
    };
    let mut rows: Vec<Element<Msg>> = vec![picker_row(PickerRowSpec {
        id: "composer-machine-local".into(),
        glyph: Icon::Laptop,
        icon_role: if local_selected { Role::Accent } else { Role::Text2 },
        name: "This computer",
        title_role: Role::Text,
        badge: None,
        detail: &local_detail,
        selected: local_selected,
        on_press: Some(local_action),
    })];

    for m in &app.machines.machines {
        let row_id = format!("composer-machine-{}", m.name);
        if m.can_host_chat() {
            let selected = c.remote_machine().is_some_and(|cur| cur.eq_ignore_ascii_case(&m.name));
            let detail = m.model_display().unwrap_or_else(|| "Model ready".into());
            let action = if selected {
                Msg::ComposerPanelClose
            } else if empty {
                Msg::SetConversationMachine(c.id, Some(m.name.clone()))
            } else {
                Msg::NewRemoteConversation(m.name.clone())
            };
            rows.push(picker_row(PickerRowSpec {
                id: row_id,
                glyph: Icon::Server,
                icon_role: if selected { Role::Accent } else { Role::Text2 },
                name: &m.name,
                title_role: Role::Text,
                badge: Some(("Ready", Role::Success)),
                detail: &detail,
                selected,
                on_press: Some(action),
            }));
        } else if m.reachable {
            rows.push(picker_row(PickerRowSpec {
                id: row_id,
                glyph: Icon::Server,
                icon_role: Role::Accent,
                name: &m.name,
                title_role: Role::Text,
                badge: Some(("Tools only", Role::Accent)),
                detail: "Use from local chat",
                selected: false,
                on_press: Some(Msg::AskLocalAboutMachine(m.name.clone())),
            }));
        } else {
            let (badge, detail) = if m.online {
                (("Unreachable", Role::Warning), "Daemon unreachable")
            } else {
                (("Offline", Role::Text3), "Offline on tailnet")
            };
            rows.push(picker_row(PickerRowSpec {
                id: row_id,
                glyph: Icon::Server,
                icon_role: Role::Text3,
                name: &m.name,
                title_role: Role::Text3,
                badge: Some(badge),
                detail,
                selected: false,
                on_press: None,
            }));
        }
    }

    if app.machines.machines.is_empty() {
        rows.push(
            container(
                text(
                    "No peer machines found yet. Enable [remote] enabled = true on another Sekka machine on your \
                     tailnet.",
                )
                .size(11.5)
                .role(Role::Text3)
                .wrap()
                .width(Fill),
            )
            .padding([6.0, 4.0])
            .width(Fill)
            .into(),
        );
    }

    let list = scroll(column_of(rows).spacing(4.0).width(Fill)).height(Shrink).max_height(280.0);
    let footer = button("Manage machines…")
        .icon(Icon::Server)
        .toolbar()
        .on_press(Msg::Show(Page::Machines))
        .width(Fill)
        .id("composer-machines-manage");

    column![
        header,
        text(summary).size(12.0).role(Role::Text2).wrap().width(Fill),
        divider().edge(Edge::Line),
        list,
        divider().edge(Edge::Line),
        footer,
    ]
    .spacing(8.0)
    .width(Fill)
    .into()
}

struct PickerRowSpec<'a> {
    id: String,
    glyph: Icon,
    icon_role: Role,
    name: &'a str,
    title_role: Role,
    badge: Option<(&'a str, Role)>,
    detail: &'a str,
    selected: bool,
    on_press: Option<Msg>,
}

fn picker_row(spec: PickerRowSpec<'_>) -> Element<Msg> {
    let check: Element<Msg> =
        if spec.selected { icon(Icon::Check).size(13.5).role(Role::Accent).into() } else { space(13.5) };
    let mut title_items: Vec<Element<Msg>> = vec![
        text(spec.name.to_owned())
            .size(12.5)
            .weight(if spec.selected { 600.0 } else { 500.0 })
            .role(spec.title_role)
            .into(),
    ];
    if let Some((badge_text, badge_role)) = spec.badge {
        title_items.push(tag(badge_text, badge_role));
    }
    let card = container(
        row![
            icon(spec.glyph).size(14.0).role(spec.icon_role),
            column![
                row_of(title_items).spacing(6.0).align(Align::Center),
                text(spec.detail.to_owned()).size(11.0).role(Role::Text3).wrap().width(Fill),
            ]
            .spacing(2.0)
            .width(Fill),
            check,
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([6.0, 8.0])
    .fill(if spec.selected { Tone::Sunk } else { Tone::Surface })
    .border(if spec.selected { Edge::Line } else { Edge::Color(Color::TRANSPARENT) })
    .width(Fill);

    match spec.on_press {
        Some(msg) => mouse_area(card).on_press(msg).cursor(Cursor::Pointer).id(spec.id).width(Fill).into(),
        None => card.id(spec.id).into(),
    }
}
