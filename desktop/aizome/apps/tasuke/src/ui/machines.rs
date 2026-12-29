//! Fleet overview and remote conversation entry points across the person's
//! tailnet and `[remote.machines]` entries.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::kurbo::{BezPath, Rect};
use aizome_kit::sidestep_ui::{Cursor, StrokeStyle};
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use tasuke_models::{
    BatteryHealth, DiskSpace, DriveHealth, GpuTelemetry, HealthStatus, MachineTelemetry, ModelId,
    format_power_on_hours, format_ram_bytes, format_storage_bytes, format_uptime,
};

use super::WIDE;
use super::models::tag;
use crate::app::{Conversation, MachineEntry, ModelChoice, Msg, Page, RemoteSessionItem, Tasuke};

const LOCAL_HEALTH_KEY: &str = "__local__";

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
        button("Add machine")
            .icon(Icon::Plus)
            .primary()
            .compact()
            .enabled(!mp.editor_saving)
            .on_press(Msg::MachinesOpenAdd)
            .id("machines-add"),
        button(refresh_label)
            .icon(Icon::RefreshCw)
            .compact()
            .enabled(!mp.loading)
            .on_press(Msg::MachinesRefresh)
            .id("machines-refresh"),
    ]
    .spacing(8.0)
    .align(Align::Start)
    .width(Fill);

    let mut sections: Vec<Element<Msg>> = vec![header.into(), local_banner(app)];

    if let Some(err) = &mp.error {
        sections.push(notice_banner(Icon::CircleAlert, Role::Warning, err));
    } else if let Some(msg) = &mp.notice {
        sections.push(notice_banner(Icon::Info, Role::Accent, msg));
    }

    if mp.editor_open {
        sections.push(machine_editor(mp));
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
        if !mp.editor_open {
            sections.push(empty_hero());
        }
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
        format!("Listening :{}", mp.local_port)
    } else {
        "Outbound only".to_owned()
    };
    let status_role = if mp.local_remote_enabled { Role::Success } else { Role::Text3 };
    let checked = mp
        .last_checked
        .map(|ts| format!("Checked {}", app.clock().brief(ts)))
        .unwrap_or_default();

    let title = match mp.local_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => format!("This computer · {name}"),
        None => "This computer".to_owned(),
    };

    let mut head = row![
        icon(Icon::Laptop).size(15.0).role(Role::Accent),
        text(title).size(14.0).weight(650.0),
        tag(&status, status_role),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill);
    if mp.local_remote_enabled && mp.local_share_models {
        head = head.push(tag(&format!("Sharing models :{}", mp.local_models_port), Role::Accent));
    }
    head = head.push(spacer());
    if !checked.is_empty() {
        head = head.push(text(checked).size(11.5).role(Role::Text3));
    }

    let mut actions = row![
        button(if mp.local_remote_enabled { "Stop listening" } else { "Allow incoming" })
            .icon(if mp.local_remote_enabled { Icon::CircleMinus } else { Icon::Server })
            .compact()
            .tooltip(if mp.local_remote_enabled {
                format!("Stop listening for incoming tailnet connections on :{}", mp.local_port)
            } else {
                format!("Listen on tailnet :{} so your other Sekka machines can reach this one", mp.local_port)
            })
            .on_press(Msg::MachinesSetRemoteEnabled(!mp.local_remote_enabled))
            .id("machines-toggle-remote"),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill);
    if mp.local_remote_enabled {
        let toggle_label = if mp.local_share_models { "Stop sharing" } else { "Share models" };
        let toggle_icon = if mp.local_share_models { Icon::CircleMinus } else { Icon::Server };
        actions = actions.push(
            button(toggle_label)
                .icon(toggle_icon)
                .compact()
                .on_press(Msg::MachinesSetShareModels(!mp.local_share_models))
                .id("machines-share-models"),
        );
    }
    let mut body: Vec<Element<Msg>> = vec![head.into(), actions.into()];
    if let Some(tel) = &mp.local_telemetry {
        body.push(telemetry_section(app, LOCAL_HEALTH_KEY, "local", tel));
    }

    container(column_of(body).spacing(10.0).width(Fill))
        .padding([12.0, 14.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .id("machine-card-local")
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

fn machine_editor(mp: &crate::app::MachinesPanel) -> Element<Msg> {
    let editing = mp.editor_editing.is_some();
    let title = if editing { "Edit machine" } else { "Add machine" };
    let save_label = if mp.editor_saving {
        "Saving…"
    } else if editing {
        "Save machine"
    } else {
        "Add machine"
    };
    let can_save = !mp.editor_saving && !mp.editor_name.trim().is_empty() && !mp.editor_address.trim().is_empty();

    let mut rows: Vec<Element<Msg>> = vec![
        row![
            icon(Icon::Server).size(15.0).role(Role::Accent),
            text(title).size(14.5).weight(650.0),
            spacer(),
            icon_button(Icon::X)
                .compact()
                .on_press(Msg::MachinesEditorCancel)
                .label("Close")
                .id("machines-form-close"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
        row![
            column![
                text("Name").size(12.0).role(Role::Text2),
                text_field(&mp.editor_name)
                    .placeholder("e.g. workstation or mini")
                    .on_change(Msg::MachinesEditorName)
                    .on_submit(Msg::MachinesEditorSave)
                    .enabled(!mp.editor_saving)
                    .width(Fill)
                    .id("machines-form-name"),
            ]
            .spacing(5.0)
            .width(Fill),
            column![
                text("Host or Tailscale IP").size(12.0).role(Role::Text2),
                text_field(&mp.editor_address)
                    .placeholder("100.x.y.z or host.ts.net (optional :port)")
                    .on_change(Msg::MachinesEditorAddress)
                    .on_submit(Msg::MachinesEditorSave)
                    .enabled(!mp.editor_saving)
                    .width(Fill)
                    .id("machines-form-addr"),
            ]
            .spacing(5.0)
            .width(Fill),
        ]
        .spacing(12.0)
        .width(Fill)
        .into(),
        text(
            "Saved under [remote.machines] in ~/.config/tasuke/config.toml (defaults to port 8739). \
             On the peer machine, sign into Tailscale and click Allow incoming."
        )
        .size(11.5)
        .role(Role::Text3)
        .wrap()
        .line_height(1.4)
        .into(),
    ];

    if let Some(err) = &mp.editor_error {
        rows.push(
            row![
                super::lead(icon(Icon::CircleAlert).size(13.0).role(Role::Danger)),
                text(err.clone()).size(12.0).role(Role::Danger).wrap().width(Fill),
            ]
            .spacing(6.0)
            .align(Align::Start)
            .width(Fill)
            .into(),
        );
    }

    rows.push(
        row![
            spacer(),
            button("Cancel")
                .cancel()
                .compact()
                .enabled(!mp.editor_saving)
                .on_press(Msg::MachinesEditorCancel)
                .id("machines-form-cancel"),
            button(save_label)
                .icon(if editing { Icon::Check } else { Icon::Plus })
                .primary()
                .compact()
                .enabled(can_save)
                .on_press(Msg::MachinesEditorSave)
                .id("machines-form-save"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
    );

    container(column_of(rows).spacing(10.0).width(Fill))
        .padding([14.0, 16.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .id("machines-editor")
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
                "Sign in to Tailscale on your Sekka machines for automatic discovery, or add a peer manually below. \
                 On each peer you want to reach, click Allow incoming (or set [remote] enabled = true in \
                 ~/.config/tasuke/config.toml)."
            )
            .size(13.0)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .center(),
            row![
                button("Add machine")
                    .icon(Icon::Plus)
                    .primary()
                    .on_press(Msg::MachinesOpenAdd)
                    .id("machines-empty-add"),
                button("Check again").icon(Icon::RefreshCw).on_press(Msg::MachinesRefresh),
            ]
            .spacing(8.0)
            .align(Align::Center),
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

    let mut head_row = row![left_head].spacing(8.0).align(Align::Center).width(Fill);
    if m.configured {
        head_row = head_row.push(
            icon_button(Icon::Pencil)
                .compact()
                .on_press(Msg::MachinesOpenEdit(m.name.clone()))
                .label(format!("Edit {}", m.name))
                .tooltip(format!("Edit {}", m.name))
                .id(format!("machine-edit-{}", m.name)),
        );
        head_row = head_row.push(
            icon_button(Icon::Trash)
                .compact()
                .on_press(Msg::MachinesRemove(m.name.clone()))
                .label(format!("Remove {}", m.name))
                .tooltip(format!("Remove {} from config.toml", m.name))
                .id(format!("machine-remove-{}", m.name)),
        );
    }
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

    if let Some(tel) = &m.telemetry {
        body.push(telemetry_section(app, &m.name, &m.name, tel));
    } else if m.reachable && m.telemetry_unsupported {
        body.push(
            row![
                icon(Icon::Activity).size(12.5).role(Role::Text3),
                text("Live performance & PC life require a newer tasuke-daemon on this peer.")
                    .size(11.5)
                    .role(Role::Text3)
                    .wrap()
                    .width(Fill),
            ]
            .spacing(7.0)
            .align(Align::Center)
            .width(Fill)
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

// ---------------------------------------------------------------------------
// Live performance & hardware-life telemetry section
// ---------------------------------------------------------------------------

#[derive(Hash)]
struct MeterBarShape {
    /// Fill fraction in permille (0..=1000).
    permille: u16,
    role_code: u8,
}

fn role_to_code(role: Role) -> u8 {
    match role {
        Role::Danger => 3,
        Role::Warning => 2,
        Role::Success => 1,
        _ => 0,
    }
}

fn code_to_role(code: u8) -> Role {
    match code {
        3 => Role::Danger,
        2 => Role::Warning,
        1 => Role::Success,
        _ => Role::Accent,
    }
}

fn meter_role(pct: f32, warn_at: f32, danger_at: f32) -> Role {
    if pct >= danger_at {
        Role::Danger
    } else if pct >= warn_at {
        Role::Warning
    } else {
        Role::Accent
    }
}

fn meter_bar(pct: f32, role: Role) -> Element<Msg> {
    let pm = (pct.clamp(0.0, 100.0) * 10.0).round() as u16;
    canvas(MeterBarShape { permille: pm, role_code: role_to_code(role) }, |c, r, s, theme| {
        c.fill_rect(r, theme.chrome());
        let inner_w = (r.width() - 2.0).max(0.0);
        if s.permille > 0 && inner_w > 0.0 {
            let fill_w = (inner_w * f64::from(s.permille) / 1000.0).max(2.0).min(inner_w);
            c.fill_rect(
                Rect::new(r.x0 + 1.0, r.y0 + 1.0, r.x0 + 1.0 + fill_w, r.y1 - 1.0),
                theme.role(code_to_role(s.role_code)),
            );
        }
        let line = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), line);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), line);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), line);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), line);
    })
    .height(8.0)
    .width(Fill)
    .into()
}

#[derive(Hash)]
struct SparklineShape {
    samples: Vec<u8>,
    role_code: u8,
}

fn sparkline(samples: Vec<u8>, role: Role) -> Element<Msg> {
    canvas(SparklineShape { samples, role_code: role_to_code(role) }, |c, r, s, theme| {
        c.fill_rect(r, theme.chrome());
        let mid_y = ((r.y0 + r.y1) * 0.5).floor();
        c.fill_rect(Rect::new(r.x0 + 1.0, mid_y, r.x1 - 1.0, mid_y + 1.0), theme.line().with_alpha(0.45));

        let stroke_color = theme.role(code_to_role(s.role_code));
        let x0 = r.x0 + 2.0;
        let x1 = r.x1 - 2.0;
        let y0 = r.y0 + 2.0;
        let y1 = r.y1 - 2.0;
        let plot_w = (x1 - x0).max(1.0);
        let plot_h = (y1 - y0).max(1.0);

        if s.samples.len() >= 2 {
            // Right-align early samples in a 12-slot window so the curve scrolls smoothly
            // in from the right edge as 5 s polls accumulate, filling the box once >= 12.
            let slots = s.samples.len().max(12);
            let offset = slots - s.samples.len();
            let denom = (slots - 1) as f64;
            let pt = |idx: usize, val: u8| {
                let x = x0 + ((offset + idx) as f64 / denom) * plot_w;
                let y = y1 - (f64::from(val.min(100)) / 100.0) * plot_h;
                (x, y)
            };

            let mut line = BezPath::new();
            let mut area = BezPath::new();
            let (fx, fy) = pt(0, s.samples[0]);
            line.move_to((fx, fy));
            area.move_to((fx, y1));
            area.line_to((fx, fy));
            let mut last = (fx, fy);
            for (i, &val) in s.samples.iter().enumerate().skip(1) {
                let p = pt(i, val);
                line.line_to(p);
                area.line_to(p);
                last = p;
            }
            area.line_to((last.0, y1));
            area.close_path();

            c.fill(&area, stroke_color.with_alpha(0.18));
            c.stroke(&line, &StrokeStyle::new(1.5), stroke_color);
            c.fill_rect(Rect::new(last.0 - 1.25, last.1 - 1.25, last.0 + 1.25, last.1 + 1.25), stroke_color);
        } else if let Some(&val) = s.samples.last() {
            let y = y1 - (f64::from(val.min(100)) / 100.0) * plot_h;
            c.fill_rect(Rect::new(x1 - 2.0, y - 1.5, x1 + 0.5, y + 1.5), stroke_color);
        }

        let border = theme.line2();
        c.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y0 + 1.0), border);
        c.fill_rect(Rect::new(r.x0, r.y1 - 1.0, r.x1, r.y1), border);
        c.fill_rect(Rect::new(r.x0, r.y0, r.x0 + 1.0, r.y1), border);
        c.fill_rect(Rect::new(r.x1 - 1.0, r.y0, r.x1, r.y1), border);
    })
    .height(16.0)
    .width(64.0)
    .into()
}

fn meter_row(
    glyph: Icon,
    label: String,
    pct: Option<f32>,
    role: Role,
    spark: Option<Vec<u8>>,
    detail: String,
) -> Element<Msg> {
    let bar: Element<Msg> = match pct {
        Some(p) => meter_bar(p, role),
        None => meter_bar(0.0, Role::Text3),
    };
    let spark_slot: Element<Msg> = match spark {
        Some(samples) if !samples.is_empty() => sparkline(samples, role),
        _ => container(space(0.0)).width(64.0).height(16.0).into(),
    };
    row![
        icon(glyph).size(12.5).role(Role::Text3),
        text(label).size(11.5).weight(600.0).role(Role::Text2).width(52.0),
        container(bar).width(144.0),
        spark_slot,
        text(detail)
            .mono()
            .tabular()
            .size(11.5)
            .role(if matches!(role, Role::Danger | Role::Warning) { role } else { Role::Text2 })
            .width(Fill),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill)
    .into()
}

fn health_role(status: HealthStatus) -> Role {
    match status {
        HealthStatus::Healthy => Role::Success,
        HealthStatus::Warning => Role::Warning,
        HealthStatus::Failing => Role::Danger,
        HealthStatus::Unknown => Role::Text3,
    }
}

fn cpu_detail(tel: &MachineTelemetry) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(pct) = tel.cpu.usage_percent {
        parts.push(format!("{pct:.0}%"));
    } else if tel.cpu.threads > 0 {
        parts.push(format!("{}T", tel.cpu.threads));
    }
    if let Some(c) = tel.cpu.temp_celsius {
        parts.push(format!("{c:.0} °C"));
    }
    if let Some(load) = tel.load_avg {
        parts.push(format!("load {:.2}", load[0]));
    }
    if parts.is_empty() { "—".into() } else { parts.join(" · ") }
}

fn ram_detail(tel: &MachineTelemetry) -> Option<(f32, String)> {
    let m = tel.memory.as_ref()?;
    let pct = m.used_percent();
    let mut s = format!("{} / {}", format_ram_bytes(m.used_bytes), format_ram_bytes(m.total_bytes));
    if m.swap_used_bytes > 0 {
        s.push_str(&format!(" · swap {}", format_ram_bytes(m.swap_used_bytes)));
    }
    Some((pct, s))
}

fn gpu_row(g: &GpuTelemetry, spark: Option<Vec<u8>>) -> Element<Msg> {
    let pct = g.vram_used_percent().or(g.busy_percent);
    let role = pct.map_or(Role::Accent, |p| meter_role(p, 85.0, 95.0));
    let mut parts: Vec<String> = vec![g.name.clone()];
    if let Some(busy) = g.busy_percent {
        parts.push(format!("{busy:.0}%"));
    }
    if let (Some(used), Some(total)) = (g.vram_used_bytes, g.vram_total_bytes) {
        parts.push(format!("{} / {}", format_ram_bytes(used), format_ram_bytes(total)));
    }
    if let Some(c) = g.temp_celsius {
        parts.push(format!("{c:.0} °C"));
    }
    if let Some(w) = g.power_watts {
        parts.push(format!("{w:.0} W"));
    }
    meter_row(Icon::Gauge, "GPU".into(), pct, role, spark, parts.join(" · "))
}

fn disk_row(d: &DiskSpace) -> Element<Msg> {
    let pct = d.used_percent();
    let role = meter_role(pct, 85.0, 95.0);
    let label = if d.mount.len() <= 10 {
        d.mount.clone()
    } else {
        d.mount.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&d.mount).to_owned()
    };
    let detail = format!(
        "{} / {} · {} free",
        format_storage_bytes(d.used_bytes),
        format_storage_bytes(d.total_bytes),
        format_storage_bytes(d.available_bytes),
    );
    meter_row(Icon::HardDrive, label, Some(pct), role, None, detail)
}

fn drive_summary_pill(d: &DriveHealth) -> Element<Msg> {
    let mut bits: Vec<String> = vec![d.kind.label().to_owned()];
    if let Some(left) = d.life_remaining_percent() {
        bits.push(format!("{left}% life"));
    } else {
        bits.push(d.status.label().to_owned());
    }
    if let Some(tbw) = d.data_written_bytes.filter(|&b| b > 0) {
        bits.push(format!("{} TBW", format_storage_bytes(tbw)));
    }
    if let Some(h) = d.power_on_hours {
        bits.push(format_power_on_hours(h));
    }
    if let Some(c) = d.temp_celsius {
        bits.push(format!("{c:.0} °C"));
    }
    if let Some(bad) = d.bad_sectors.filter(|&b| b > 0) {
        bits.push(format!("{bad} bad sectors"));
    }
    tag(&bits.join(" · "), health_role(d.status))
}

fn battery_summary_pill(b: &BatteryHealth) -> Element<Msg> {
    let mut bits: Vec<String> = Vec::new();
    if let Some(h) = b.health_percent {
        bits.push(format!("Battery {h:.0}% health"));
    } else {
        bits.push("Battery".into());
    }
    if let Some(cycles) = b.cycle_count {
        bits.push(format!("{cycles} cycles"));
    }
    if let Some(chg) = b.charge_percent {
        bits.push(format!("{chg}%"));
    }
    let role = if b.degraded() { Role::Warning } else { Role::Success };
    tag(&bits.join(" · "), role)
}

fn drive_detail_row(d: &DriveHealth) -> Element<Msg> {
    let mut head_bits = vec![d.model.clone()];
    if let Some(dev) = &d.device {
        head_bits.push(format!("/dev/{dev}"));
    }
    if d.size_bytes > 0 {
        head_bits.push(format_storage_bytes(d.size_bytes));
    }
    let head = row![
        icon(Icon::HardDrive).size(12.5).role(health_role(d.status)),
        text(head_bits.join(" · ")).size(11.5).weight(600.0).width(Fill),
        tag(d.status.label(), health_role(d.status)),
    ]
    .spacing(6.0)
    .align(Align::Center)
    .width(Fill);

    let mut facts: Vec<String> = Vec::new();
    if let (Some(used), Some(left)) = (d.life_used_percent, d.life_remaining_percent()) {
        facts.push(format!("{left}% life remaining ({used}% used)"));
    }
    if let Some(spare) = d.available_spare_percent {
        facts.push(format!("{spare}% spare blocks"));
    }
    if let Some(w) = d.data_written_bytes {
        facts.push(format!("{} written", format_storage_bytes(w)));
    }
    if let Some(r) = d.data_read_bytes {
        facts.push(format!("{} read", format_storage_bytes(r)));
    }
    if let Some(h) = d.power_on_hours {
        facts.push(format!("{h} h ({})", format_power_on_hours(h)));
    }
    if let Some(cycles) = d.power_cycles {
        facts.push(format!("{cycles} power cycles"));
    }
    if let Some(unsafe_off) = d.unsafe_shutdowns {
        facts.push(format!("{unsafe_off} unsafe shutdowns"));
    }
    if let Some(errs) = d.media_errors {
        facts.push(format!("{errs} media errors"));
    }
    if let Some(bad) = d.bad_sectors {
        facts.push(format!("{bad} bad sectors"));
    }
    if let Some(c) = d.temp_celsius {
        facts.push(format!("{c:.0} °C"));
    }
    if let Some(st) = &d.selftest_status {
        facts.push(format!("self-test: {st}"));
    }

    let mut lines: Vec<Element<Msg>> = vec![head.into()];
    if !facts.is_empty() {
        lines.push(text(facts.join(" · ")).mono().size(11.0).role(Role::Text2).wrap().line_height(1.4).into());
    }
    for w in &d.warnings {
        lines.push(
            row![
                icon(Icon::TriangleAlert).size(12.0).role(Role::Danger),
                text(format!("SMART warning: {w}")).size(11.0).role(Role::Danger).wrap().width(Fill),
            ]
            .spacing(5.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    }

    container(column_of(lines).spacing(4.0).width(Fill))
        .padding([7.0, 9.0])
        .fill(Tone::Chrome)
        .border(Edge::Line)
        .width(Fill)
        .into()
}

fn battery_detail_row(b: &BatteryHealth) -> Element<Msg> {
    let title = match &b.model {
        Some(m) => format!("Battery ({}) · {m}", b.name),
        None => format!("Battery ({})", b.name),
    };
    let mut facts: Vec<String> = Vec::new();
    if let Some(h) = b.health_percent {
        facts.push(format!("max capacity {h:.0}%"));
    }
    if let Some(c) = b.cycle_count {
        facts.push(format!("{c} charge cycles"));
    }
    if let Some(chg) = b.charge_percent {
        facts.push(format!("{chg}% ({})", b.status));
    } else if !b.status.is_empty() {
        facts.push(b.status.clone());
    }
    if let Some(w) = b.power_watts {
        facts.push(format!("{w:.1} W"));
    }
    let role = if b.degraded() { Role::Warning } else { Role::Success };
    let badge = if b.degraded() { "Worth replacing (<80%)" } else { "Healthy" };

    let head = row![
        icon(Icon::Zap).size(12.5).role(role),
        text(title).size(11.5).weight(600.0).width(Fill),
        tag(badge, role),
    ]
    .spacing(6.0)
    .align(Align::Center)
    .width(Fill);

    container(
        column![
            head,
            text(facts.join(" · ")).mono().size(11.0).role(Role::Text2).wrap().line_height(1.4),
        ]
        .spacing(4.0)
        .width(Fill),
    )
    .padding([7.0, 9.0])
    .fill(Tone::Chrome)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn telemetry_section(app: &Tasuke, key: &str, slug: &str, tel: &MachineTelemetry) -> Element<Msg> {
    let hist = app.machines.history_for(key);
    let cpu_spark = hist
        .map(|h| h.cpu.iter().copied().collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
        .or_else(|| tel.cpu.usage_percent.map(|p| vec![p.clamp(0.0, 100.0).round() as u8]));
    let ram_spark = hist
        .map(|h| h.ram.iter().copied().collect::<Vec<_>>())
        .filter(|v| !v.is_empty())
        .or_else(|| tel.memory.as_ref().map(|m| vec![m.used_percent().clamp(0.0, 100.0).round() as u8]));
    let gpu_spark = hist
        .map(|h| h.gpu.iter().copied().collect::<Vec<_>>())
        .filter(|v| !v.is_empty());

    let mut rows: Vec<Element<Msg>> = Vec::new();

    let cpu_role = tel.cpu.usage_percent.map_or(Role::Accent, |p| meter_role(p, 80.0, 95.0));
    rows.push(meter_row(Icon::Cpu, "CPU".into(), tel.cpu.usage_percent, cpu_role, cpu_spark, cpu_detail(tel)));

    if let Some((pct, detail)) = ram_detail(tel) {
        rows.push(meter_row(
            Icon::MemoryStick,
            "RAM".into(),
            Some(pct),
            meter_role(pct, 85.0, 95.0),
            ram_spark,
            detail,
        ));
    }

    for (idx, g) in tel.gpus.iter().take(2).enumerate() {
        let spark = if idx == 0 {
            gpu_spark
                .clone()
                .or_else(|| g.vram_used_percent().or(g.busy_percent).map(|p| vec![p.clamp(0.0, 100.0).round() as u8]))
        } else {
            None
        };
        rows.push(gpu_row(g, spark));
    }

    for d in tel.disks.iter().take(3) {
        rows.push(disk_row(d));
    }

    let has_health_details = !tel.drives.is_empty() || tel.battery.is_some();
    if has_health_details || tel.uptime_secs.is_some() {
        rows.push(divider().edge(Edge::Line).into());
        let mut pills: Vec<Element<Msg>> = Vec::new();
        for d in &tel.drives {
            pills.push(drive_summary_pill(d));
        }
        if let Some(b) = &tel.battery {
            pills.push(battery_summary_pill(b));
        }
        pills.push(spacer().into());
        if let Some(up) = tel.uptime_secs {
            pills.push(
                row![
                    icon(Icon::Clock).size(11.5).role(Role::Text3),
                    text(format!("up {}", format_uptime(up))).mono().size(11.0).role(Role::Text3),
                ]
                .spacing(4.0)
                .align(Align::Center)
                .into(),
            );
        }
        let expanded = app.machines.expanded_health.contains(&key.to_ascii_lowercase());
        if has_health_details {
            let toggle_btn = button(if expanded { "Hide life" } else { "PC life" })
                .icon(if expanded { Icon::ChevronDown } else { Icon::ChevronRight })
                .plain()
                .compact()
                .on_press(Msg::MachinesToggleHealth(key.to_owned()))
                .id(format!("machine-health-toggle-{slug}"));
            pills.push(toggle_btn.into());
        }
        rows.push(row_of(pills).spacing(6.0).align(Align::Center).width(Fill).into());

        if expanded {
            let mut details: Vec<Element<Msg>> = Vec::new();
            for d in &tel.drives {
                details.push(drive_detail_row(d));
            }
            if let Some(b) = &tel.battery {
                details.push(battery_detail_row(b));
            }
            rows.push(column_of(details).spacing(6.0).width(Fill).into());
        }
    }

    container(column_of(rows).spacing(7.0).width(Fill))
        .padding([10.0, 12.0])
        .fill(Tone::Sunk)
        .border(Edge::Line)
        .width(Fill)
        .into()
}
