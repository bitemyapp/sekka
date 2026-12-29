//! The sheet that connects a Claude or OpenAI account: which company, what
//! using it means, where to make a key, the key pasted and checked; then
//! what the account can use.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::column as column_of;
use aizome_kit::{column, row};
use tasuke_models::CloudProvider;

use crate::app::{Account, Connect, ConnectStep, Msg, Tasuke};
use crate::models::Install;

const WIDTH: f64 = 500.0;

/// "console.anthropic.com/settings/keys", as a link's words.
fn bare(url: &str) -> &str {
    url.trim_start_matches("https://")
}

/// A numbered step: its number in a circle, and what to do.
fn step(n: u32, body: Element<Msg>) -> Element<Msg> {
    row![
        container(text(n.to_string()).size(11.0).weight(700.0).role(Role::Text2))
            .padding([1.0, 6.0])
            .border(Edge::Line),
        body,
    ]
    .spacing(10.0)
    .align(Align::Start)
    .width(Fill)
    .into()
}

pub fn view(app: &Tasuke, c: &Connect) -> Element<Msg> {
    let p = c.provider;
    let company = p.company();
    let busy = matches!(c.step, ConnectStep::Checking | ConnectStep::WaitingBrowser);
    let picker = segmented(
        ["Claude · Anthropic", "GPT · OpenAI", "Gemini · Google"],
        CloudProvider::ALL.iter().position(|q| *q == p),
    )
    .on_select(|i| Msg::ConnectProvider(CloudProvider::ALL[i.min(CloudProvider::ALL.len() - 1)]))
    .enabled(!busy);
    let mut parts: Vec<Element<Msg>> =
        vec![text("Connect a cloud account").size(15.0).weight(700.0).into(), picker.into()];
    if let ConnectStep::Connected { models } = &c.step {
        let names = match models.as_slice() {
            [] => "its models".to_owned(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        };
        parts.push(
            row![
                icon(Icon::CircleCheck).size(16.0).role(Role::Success),
                text(format!("Connected. The account can use {names}.")).size(13.0).wrap().line_height(1.4)
            ]
            .spacing(8.0)
            .align(Align::Start)
            .into(),
        );
        if let Some(r) = &c.then_use {
            let back = if app.models.installs.values().any(|i| *i == Install::Installed) {
                "Settings has the others, and the models on this computer are still there to go back to."
            } else {
                "Settings has the others."
            };
            parts.push(
                text(format!(
                    "Tasuke now uses {}. What you ask, and what Tasuke sees while it works, goes to {company}. \
                     {back}",
                    app.models.cloud_name(r)
                ))
                .size(12.5)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4)
                .into(),
            );
        }
        parts.push(
            row![spacer(), button("Done").default().on_press(Msg::ConnectClose).id("connect-done")].width(Fill).into(),
        );
        return sheet(parts);
    }
    let command_note = match app.tools_panel.permission_mode_default {
        tasuke_models::PermissionMode::Manual => "Commands still run here, and still wait for your Run.",
        tasuke_models::PermissionMode::Auto => {
            "Commands still run on this computer (Auto is on in Tools; irreversible actions, administrator actions, and safety limits still ask)."
        }
        tasuke_models::PermissionMode::Bypass => {
            "Commands still run on this computer (Bypass permissions is on in Tools; administrator actions and hard safety limits still apply)."
        }
    };
    if p == CloudProvider::Google {
        parts.push(
            text(format!(
                "Use Google Gemini models via the unmodified official Antigravity CLI over ACP \
                 (clientInfo.name = \"tasuke\"). Tasuke never reads Google OAuth tokens; Antigravity \
                 handles sign-in and its own session directly. {command_note}"
            ))
            .size(12.5)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .into(),
        );
        let acp_card = if c.step == ConnectStep::WaitingBrowser {
            let mut waiting_rows: Vec<Element<Msg>> = vec![
                text("Google Antigravity (ACP)").size(13.0).weight(600.0).into(),
                row![
                    progress_indeterminate().width(90.0),
                    text("Finish signing in with Google in your browser…").size(12.5).role(Role::Text2),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .into(),
            ];
            if let Some(url) = &c.auth_url {
                waiting_rows.push(
                    row![
                        button("Open in browser")
                            .icon(Icon::ExternalLink)
                            .compact()
                            .on_press(Msg::OpenLink(url.clone()))
                            .id("connect-google-open"),
                        button("Copy sign-in link")
                            .icon(Icon::Copy)
                            .compact()
                            .on_press(Msg::Copy(url.clone()))
                            .id("connect-google-copy"),
                    ]
                    .spacing(8.0)
                    .align(Align::Center)
                    .into(),
                );
            }
            column_of(waiting_rows).spacing(8.0).width(Fill)
        } else {
            let mut rows: Vec<Element<Msg>> = vec![
                text("Official Antigravity ACP sign-in").size(13.0).weight(600.0).into(),
                text(
                    "Opens your browser via the official `antigravity` / `agy` ACP server. Shares your \
                     desktop keyring's Antigravity sign-in while keeping Tasuke's session data separate."
                )
                .size(12.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4)
                .into(),
            ];
            if let ConnectStep::Editing { error: Some(err) } = &c.step {
                rows.push(
                    text(err.clone()).size(12.0).role(Role::Danger).wrap().line_height(1.4).into(),
                );
            }
            rows.push(
                row![
                    button("Continue with Google (ACP)")
                        .icon(Icon::ExternalLink)
                        .primary()
                        .enabled(!busy)
                        .on_press(Msg::ConnectGoogleAcp)
                        .id("connect-google-acp"),
                    spacer(),
                ]
                .width(Fill)
                .into(),
            );
            column_of(rows).spacing(8.0).width(Fill)
        };
        parts.push(
            container(acp_card).padding([12.0, 14.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill).into(),
        );
        parts.push(
            row![spacer(), button("Cancel").cancel().on_press(Msg::ConnectClose)].width(Fill).into(),
        );
        return sheet(parts);
    }
    if p == CloudProvider::OpenAi {
        parts.push(
            text(format!(
                "Use GPT models through your ChatGPT Plus, Pro, or Workspace subscription, or with an OpenAI API key. \
                 While a cloud model is in use, what you ask and what Tasuke sees while it works, screenshots included, \
                 is sent to OpenAI. {command_note}"
            ))
            .size(12.5)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .into(),
        );
        let sub_connected =
            matches!(app.models.account(CloudProvider::OpenAi), Account::Subscription { plan_usage: true, .. });
        let sub_card = if c.step == ConnectStep::WaitingBrowser {
            let mut waiting_rows: Vec<Element<Msg>> = vec![
                text("ChatGPT subscription").size(13.0).weight(600.0).into(),
                row![
                    progress_indeterminate().width(90.0),
                    text("Finish signing in with ChatGPT in your browser…").size(12.5).role(Role::Text2),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .into(),
            ];
            if let Some(url) = &c.auth_url {
                waiting_rows.push(
                    text("If your browser didn't open automatically, open or copy the sign-in link below.")
                        .size(11.5)
                        .role(Role::Text3)
                        .wrap()
                        .into(),
                );
                waiting_rows.push(
                    row![
                        button("Open in browser")
                            .icon(Icon::ExternalLink)
                            .compact()
                            .on_press(Msg::OpenLink(url.clone()))
                            .id("connect-chatgpt-open"),
                        button("Copy sign-in link")
                            .icon(Icon::Copy)
                            .compact()
                            .on_press(Msg::Copy(url.clone()))
                            .id("connect-chatgpt-copy"),
                    ]
                    .spacing(8.0)
                    .align(Align::Center)
                    .into(),
                );
            }
            column_of(waiting_rows).spacing(8.0).width(Fill)
        } else if sub_connected {
            column![
                row![
                    icon(Icon::CircleCheck).size(15.0).role(Role::Success),
                    text("ChatGPT subscription connected").size(13.0).weight(600.0),
                ]
                .spacing(6.0)
                .align(Align::Center),
                text(
                    "Adding an OpenAI Platform API key below keeps your ChatGPT subscription active for GPT chat \
                     models while enabling OpenAI Speech (/v1/audio/speech)."
                )
                .size(12.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4),
            ]
            .spacing(8.0)
            .width(Fill)
        } else {
            column![
                text("ChatGPT subscription").size(13.0).weight(600.0),
                text(
                    "Sign in in your browser to use your ChatGPT plan limits directly. Your ChatGPT conversations and \
                     memories stay private."
                )
                .size(12.0)
                .role(Role::Text2)
                .wrap()
                .line_height(1.4),
                row![
                    button("Sign in with ChatGPT")
                        .icon(Icon::ExternalLink)
                        .primary()
                        .enabled(!busy)
                        .on_press(Msg::ConnectChatGpt(false))
                        .id("connect-chatgpt"),
                    spacer(),
                ]
                .width(Fill),
            ]
            .spacing(8.0)
            .width(Fill)
        };
        parts.push(container(sub_card).padding([12.0, 14.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill).into());
        // One thing at a time: a key is the other way, once this one is
        // given up.
        if c.step == ConnectStep::WaitingBrowser {
            parts.push(row![spacer(), button("Cancel").cancel().on_press(Msg::ConnectClose)].width(Fill).into());
            return sheet(parts);
        }
        parts.push(
            row![
                divider().edge(Edge::Line),
                text("Or use an OpenAI API key").size(11.5).role(Role::Text3),
                divider().edge(Edge::Line),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill)
            .into(),
        );
    } else {
        parts.push(
            text(format!(
                "Tasuke can use {} models through your own {company} account, which {company} bills by use. While one \
                 is in use, what you ask and what Tasuke sees while it works, screenshots included, is sent to \
                 {company}. {command_note}",
                p.family()
            ))
            .size(12.5)
            .role(Role::Text2)
            .wrap()
            .line_height(1.45)
            .into(),
        );
    }
    let keys = p.keys_page().to_owned();
    parts.push(step(
        1,
        column![
            text(format!("Make an API key in {company}'s console.")).size(13.0),
            button(bare(p.keys_page()).to_owned()).icon(Icon::ExternalLink).compact().on_press(Msg::OpenLink(keys)),
        ]
        .spacing(6.0)
        .width(Fill)
        .into(),
    ));
    let error = match &c.step {
        ConnectStep::Editing { error } => error.clone(),
        _ => None,
    };
    let field = text_field(&c.key)
        .password()
        .placeholder(format!("{}…", p.key_prefix()))
        .on_change(Msg::ConnectKey)
        .on_submit(Msg::ConnectCheck)
        .error(error)
        .enabled(!busy)
        .id("connect-key");
    parts.push(step(
        2,
        column![
            text("Paste it here.").size(13.0),
            field,
            text("It's checked with the company, then kept in this computer's keyring, never in Tasuke's files.")
                .size(11.5)
                .role(Role::Text3)
                .wrap()
                .line_height(1.4),
        ]
        .spacing(6.0)
        .width(Fill)
        .into(),
    ));
    let status: Element<Msg> = if c.step == ConnectStep::Checking {
        row![
            progress_indeterminate().width(80.0),
            text(format!("Checking with {company}…")).size(12.0).role(Role::Text2)
        ]
        .spacing(8.0)
        .align(Align::Center)
        .into()
    } else {
        space(0.0)
    };
    parts.push(
        row![
            status,
            spacer(),
            button("Cancel").cancel().on_press(Msg::ConnectClose),
            button("Connect")
                .default()
                .enabled(!busy && !c.key.trim().is_empty())
                .on_press(Msg::ConnectCheck)
                .id("connect-ok"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
    );
    sheet(parts)
}

fn sheet(parts: Vec<Element<Msg>>) -> Element<Msg> {
    column_of(parts).spacing(14.0).padding(20.0).width(WIDTH).into()
}
