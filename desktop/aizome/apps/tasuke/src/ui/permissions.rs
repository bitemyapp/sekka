//! The compact trigger always names the mode. Grants are edited together.
use crate::app::{Conversation, Msg, Page, Tasuke};
use aizome_kit::column;
use aizome_kit::prelude::*;
use tasuke_models::PermissionMode;

const MODES: [&str; 4] = ["Look only", "Manual", "Auto", "Bypass"];
const REMOTE_MODES: [&str; 3] = ["Look only", "Manual", "Auto"];

fn mode(c: &Conversation) -> usize {
    match (c.act, c.permission_mode) {
        (false, _) => 0,
        (_, PermissionMode::Manual) => 1,
        (_, PermissionMode::Auto) => 2,
        (_, PermissionMode::Bypass) => {
            if c.is_remote() { 2 } else { 3 }
        }
    }
}

pub(super) fn trigger(c: &Conversation) -> Element<Msg> {
    let remote = c.is_remote();
    let index = mode(c);
    let label = if remote { REMOTE_MODES[index.min(2)] } else { MODES[index] };
    let mut control = button(format!("{label} ▾"))
        .toolbar()
        .icon(if index == 3 { Icon::TriangleAlert } else { Icon::Shield })
        .on_press(Msg::PermissionsOpen(c.id))
        .tooltip(if index == 3 {
            "Bypass skips approval prompts. Change permissions…"
        } else {
            "Change permissions…"
        })
        .id("composer-permissions");
    if index == 3 {
        control = control.destructive();
    }
    control.into()
}

pub(super) fn panel(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    let id = c.id;
    if let Some(r) = &c.remote {
        let index = mode(c).min(2);
        let (description, role) = match index {
            0 => ("Inspect on this peer without making changes.", Role::Text2),
            1 => ("Ask here before running mutating commands or editing files.", Role::Text2),
            _ => ("Run safe actions on the peer automatically (Bypass is capped to Auto remotely).", Role::Warning),
        };
        let mut body = column![
            row![text(format!("Permissions · {}", r.machine)).size(14.0).weight(600.0), spacer(), super::close_panel()]
                .width(Fill)
                .align(Align::Center),
            segmented(REMOTE_MODES, Some(index)).on_select(move |i| Msg::CommandMode(id, i as u8)).id("composer-mode"),
            text(description).role(role).size(12.0).wrap().width(Fill),
            divider().edge(Edge::Line),
            text("Remote turns cannot become root, capture the screen, read the clipboard, or control the desktop.")
                .size(12.0)
                .role(Role::Text2)
                .wrap()
                .width(Fill),
        ]
        .spacing(9.0)
        .width(Fill);
        if c.is_busy() {
            body = body.push(text("Access changes apply on your next turn.").size(11.5).role(Role::Text3));
        }
        return body.into();
    }
    let index = mode(c);
    let (description, role) = match index {
        0 => ("Inspect without making changes.", Role::Text2),
        1 => ("Ask before making changes.", Role::Text2),
        2 => ("Run safe actions automatically.", Role::Warning),
        _ => ("Bypass skips approval prompts.", Role::Danger),
    };
    let mut body = column![
        row![text("Permissions").size(14.0).weight(600.0), spacer(), super::close_panel()]
            .width(Fill)
            .align(Align::Center),
        segmented(MODES, Some(index)).on_select(move |i| Msg::CommandMode(id, i as u8)).id("composer-mode"),
        text(description).role(role).size(12.0),
        divider().edge(Edge::Line),
        checkbox("Screen", c.screen_vision)
            .on_toggle(move |on| Msg::ScreenVision(id, on))
            .tooltip("See the active window")
            .id("permission-screen"),
        checkbox("Clipboard", c.clipboard)
            .on_toggle(move |on| Msg::Clipboard(id, on))
            .tooltip("Read clipboard text and images")
            .id("permission-clipboard"),
        checkbox("Desktop control", c.desktop)
            .on_toggle(move |on| Msg::Desktop(id, on))
            .tooltip("Use the mouse and keyboard")
            .id("permission-desktop"),
    ]
    .spacing(9.0)
    .width(Fill);
    if c.is_busy() {
        body = body.push(text("Access changes apply on your next turn.").size(11.5).role(Role::Text3));
    }
    if let Some(error) = &app.tools_panel.chat_default_error {
        body = body.push(
            scroll(text(error.clone()).size(12.0).role(Role::Warning).wrap().width(Fill))
                .height(Shrink)
                .max_height(60.0),
        );
    }
    let summary = if app.tools_panel.chat_default_error.is_some() {
        "Could not save new chat defaults. Voice settings are unchanged."
    } else if app.tools_panel.chat_defaults.is_none() {
        "New chats follow agent defaults until you change a setting here. Voice settings stay unchanged."
    } else {
        "Changes carry over to new window chats. Voice settings stay unchanged."
    };
    body.push(divider().edge(Edge::Line))
        .push(text(summary).size(12.0).role(Role::Text2).wrap().width(Fill))
        .push(
            row![
                button("Reset chat defaults")
                    .toolbar()
                    .enabled(app.tools_panel.chat_defaults.is_some())
                    .tooltip("Use agent defaults for future window chats. Leave this chat unchanged.")
                    .on_press(Msg::ToolsResetChatDefaults),
                spacer(),
                button("More tools…").toolbar().on_press(Msg::Show(Page::Tools)),
            ]
            .width(Fill),
        )
        .into()
}
