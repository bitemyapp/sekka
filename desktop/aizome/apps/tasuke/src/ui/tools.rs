//! Tools & Permissions settings page: configure automatic command approval,
//! generic first-party agent tools, and OpenAI / Anthropic backend-specific
//! built-in tools (web search, web fetch, code execution/interpreter, image
//! generation, file search, native shell/bash/editor/memory/computer use, and
//! remote MCP servers).

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};
use tasuke_models::{
    ANTHROPIC_TOOL_SPECS, CloudProvider, GENERIC_TOOL_SPECS, McpServerConfig, OPENAI_TOOL_SPECS, ToolSpec,
};

use super::WIDE;
use super::models::tag;
use crate::app::{Msg, Tasuke, ToolsField, ToolsPanel};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let p = &app.tools_panel;
    let header = column![
        text("Tools & Permissions").size(22.0).weight(700.0),
        text(
            "Control default permissions and choose which tools Tasuke can use. Toggles save immediately; click Save \
             options after editing text fields."
        )
        .size(13.0)
        .role(Role::Text2)
        .wrap()
        .line_height(1.4),
    ]
    .spacing(4.0);

    let mut sections: Vec<Element<Msg>> = vec![header.into()];

    if let Some(msg) = &p.notice {
        sections.push(
            container(
                row![
                    icon(Icon::Info).size(14.0).role(Role::Accent),
                    text(msg.clone()).size(12.5).wrap().line_height(1.4).width(Fill),
                ]
                .spacing(8.0)
                .width(Fill),
            )
            .padding([8.0, 12.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    }

    sections.push(permissions_section(p));
    sections.push(generic_section(p));
    sections.push(openai_section(p));
    sections.push(anthropic_section(p));

    let reset_row: Element<Msg> = if p.confirm_reset {
        container(
            row![
                icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                text("Reset tool toggles and options to defaults? Your remote MCP servers will be kept.")
                    .size(12.5)
                    .wrap()
                    .width(Fill),
                button("Reset defaults")
                    .primary()
                    .compact()
                    .on_press(Msg::ToolsConfirmReset)
                    .id("tools-reset-confirm"),
                button("Cancel").compact().on_press(Msg::ToolsCancelReset).id("tools-reset-cancel"),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([10.0, 14.0])
        .fill(Tone::Chrome)
        .border(Edge::Line2)
        .width(Fill)
        .into()
    } else {
        row![
            spacer(),
            button("Reset tool defaults")
                .icon(Icon::RotateCw)
                .on_press(Msg::ToolsRequestReset)
                .id("tools-reset"),
        ]
        .width(Fill)
        .into()
    };
    sections.push(reset_row);

    scroll(
        container(column_of(sections).spacing(22.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("tools")
    .into()
}

fn permissions_section(p: &ToolsPanel) -> Element<Msg> {
    let body = column![
        row![
            toggle(p.auto_approve_default)
                .on_toggle(Msg::ToolsSetDefaultAutoApprove)
                .id("tools-auto-approve"),
            column![
                row![
                    text("Auto-run commands").size(13.5).weight(600.0),
                    tag(
                        if p.auto_approve_default { "Active" } else { "Ask first" },
                        if p.auto_approve_default { Role::Warning } else { Role::Text2 }
                    ),
                ]
                .spacing(8.0)
                .align(Align::Center),
                text(
                    "Run safe user commands automatically in new conversations and push-to-talk turns without stopping \
                     for a Run confirmation card. Turning this on also enables Act for new conversations; passive \
                     wake-word turns still ask for approval. Hard safety limits and administrator password prompts \
                     always stay enforced."
                )
                .size(12.0)
                .role(Role::Text3)
                .wrap()
                .line_height(1.35),
            ]
            .spacing(3.0)
            .width(Fill),
        ]
        .spacing(12.0)
        .align(Align::Start)
        .width(Fill),
        divider().edge(Edge::Line),
        row![
            toggle(p.clipboard_default)
                .on_toggle(Msg::ToolsSetDefaultClipboard)
                .id("tools-clipboard-default"),
            column![
                row![
                    text("Clipboard access by default").size(13.5).weight(600.0),
                    tag(
                        if p.clipboard_default { "Reads" } else { "Off" },
                        if p.clipboard_default { Role::Accent } else { Role::Text2 }
                    ),
                ]
                .spacing(8.0)
                .align(Align::Center),
                text(
                    "Let new conversations and voice turns read text on your clipboard (such as game exports or logs). \
                     Read-only; existing chats keep their own Clipboard switch in the composer."
                )
                .size(12.0)
                .role(Role::Text3)
                .wrap()
                .line_height(1.35),
            ]
            .spacing(3.0)
            .width(Fill),
        ]
        .spacing(12.0)
        .align(Align::Start)
        .width(Fill),
    ]
    .spacing(12.0)
    .width(Fill);

    section_card("Default permissions", body.into())
}

fn generic_section(p: &ToolsPanel) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (idx, spec) in GENERIC_TOOL_SPECS.iter().enumerate() {
        if idx > 0 {
            rows.push(divider().edge(Edge::Line).into());
        }
        let on = p.config.generic.get(spec.id).unwrap_or(false);
        rows.push(tool_toggle_row(spec, on, format!("tool-generic-{}", spec.id), move |v| {
            Msg::ToolsToggleGeneric(spec.id, v)
        }));
    }
    let heading = format!(
        "Built-in tools — all models ({}/{})",
        p.config.generic.enabled_count(),
        GENERIC_TOOL_SPECS.len()
    );
    section_card(&heading, column_of(rows).spacing(10.0).width(Fill).into())
}

fn openai_section(p: &ToolsPanel) -> Element<Msg> {
    let cfg = &p.config.openai;
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (idx, spec) in OPENAI_TOOL_SPECS.iter().enumerate() {
        if idx > 0 {
            rows.push(divider().edge(Edge::Line).into());
        }
        let on = cfg.get(spec.id).unwrap_or(false);
        rows.push(tool_toggle_row(spec, on, format!("tool-openai-{}", spec.id), move |v| {
            Msg::ToolsToggleOpenAi(spec.id, v)
        }));
    }

    rows.push(divider().edge(Edge::Line).into());
    rows.push(
        column![
            aizome_kit::caption("OpenAI tool options"),
            row![
                text("Web search depth").size(12.5).role(Role::Text2),
                spacer(),
                choice_btn("Low", cfg.web_search_context_size == "low", Msg::ToolsOpenAiSearchSize("low")),
                choice_btn("Medium", cfg.web_search_context_size == "medium", Msg::ToolsOpenAiSearchSize("medium")),
                choice_btn("High", cfg.web_search_context_size == "high", Msg::ToolsOpenAiSearchSize("high")),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            row![
                text("Code interpreter RAM").size(12.5).role(Role::Text2),
                spacer(),
                choice_btn("1g", cfg.code_interpreter_memory == "1g", Msg::ToolsOpenAiMemory("1g")),
                choice_btn("4g", cfg.code_interpreter_memory == "4g", Msg::ToolsOpenAiMemory("4g")),
                choice_btn("16g", cfg.code_interpreter_memory == "16g", Msg::ToolsOpenAiMemory("16g")),
                choice_btn("64g", cfg.code_interpreter_memory == "64g", Msg::ToolsOpenAiMemory("64g")),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            row![
                text("Image quality").size(12.5).role(Role::Text2),
                spacer(),
                choice_btn("Auto", cfg.image_generation_quality == "auto", Msg::ToolsOpenAiImageQuality("auto")),
                choice_btn("Low", cfg.image_generation_quality == "low", Msg::ToolsOpenAiImageQuality("low")),
                choice_btn("Medium", cfg.image_generation_quality == "medium", Msg::ToolsOpenAiImageQuality("medium")),
                choice_btn("High", cfg.image_generation_quality == "high", Msg::ToolsOpenAiImageQuality("high")),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            row![
                text("Image size").size(12.5).role(Role::Text2),
                spacer(),
                choice_btn("Auto", cfg.image_generation_size == "auto", Msg::ToolsOpenAiImageSize("auto")),
                choice_btn("1024×1024", cfg.image_generation_size == "1024x1024", Msg::ToolsOpenAiImageSize("1024x1024")),
                choice_btn("1024×1536", cfg.image_generation_size == "1024x1536", Msg::ToolsOpenAiImageSize("1024x1536")),
                choice_btn("1536×1024", cfg.image_generation_size == "1536x1024", Msg::ToolsOpenAiImageSize("1536x1024")),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            text_field(&p.openai_allowed_domains)
                .placeholder("Allowed domains for OpenAI web search (comma-separated, optional)")
                .on_change(|s| Msg::ToolsField(ToolsField::OpenAiAllowedDomains, s))
                .on_submit(Msg::ToolsApplyOptions)
                .width(Fill),
            row![
                text_field(&p.openai_vector_stores)
                    .placeholder("OpenAI Vector Store IDs for file search (comma-separated, e.g. vs_abc123)")
                    .on_change(|s| Msg::ToolsField(ToolsField::OpenAiVectorStores, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .width(Fill),
                button("Save options").compact().on_press(Msg::ToolsApplyOptions),
            ]
            .spacing(8.0)
            .width(Fill),
        ]
        .spacing(8.0)
        .width(Fill)
        .into(),
    );

    rows.push(divider().edge(Edge::Line).into());
    rows.push(mcp_block(
        CloudProvider::OpenAi,
        &cfg.mcp_servers,
        &p.openai_mcp_label,
        &p.openai_mcp_url,
        &p.openai_mcp_token,
        &p.openai_mcp_allowed,
        Some(p.openai_mcp_auto_approve),
    ));

    let heading = format!(
        "OpenAI tools — GPT models ({}/{})",
        cfg.enabled_count(),
        OPENAI_TOOL_SPECS.len()
    );
    section_card(&heading, column_of(rows).spacing(10.0).width(Fill).into())
}

fn anthropic_section(p: &ToolsPanel) -> Element<Msg> {
    let cfg = &p.config.anthropic;
    let mut rows: Vec<Element<Msg>> = Vec::new();
    for (idx, spec) in ANTHROPIC_TOOL_SPECS.iter().enumerate() {
        if idx > 0 {
            rows.push(divider().edge(Edge::Line).into());
        }
        let on = cfg.get(spec.id).unwrap_or(false);
        rows.push(tool_toggle_row(spec, on, format!("tool-anthropic-{}", spec.id), move |v| {
            Msg::ToolsToggleAnthropic(spec.id, v)
        }));
    }

    rows.push(divider().edge(Edge::Line).into());
    rows.push(
        column![
            aizome_kit::caption("Anthropic tool options"),
            row![
                text("Tool search mode").size(12.5).role(Role::Text2),
                spacer(),
                choice_btn("BM25", cfg.tool_search_mode != "regex", Msg::ToolsAnthropicToolSearchMode("bm25")),
                choice_btn("Regex", cfg.tool_search_mode == "regex", Msg::ToolsAnthropicToolSearchMode("regex")),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .width(Fill),
            text_field(&p.anthropic_allowed_domains)
                .placeholder("Allowed domains for web search and fetch (comma-separated, optional)")
                .on_change(|s| Msg::ToolsField(ToolsField::AnthropicAllowedDomains, s))
                .on_submit(Msg::ToolsApplyOptions)
                .width(Fill),
            text_field(&p.anthropic_blocked_domains)
                .placeholder("Blocked domains for web search and fetch (comma-separated, optional)")
                .on_change(|s| Msg::ToolsField(ToolsField::AnthropicBlockedDomains, s))
                .on_submit(Msg::ToolsApplyOptions)
                .width(Fill),
            row![
                text_field(&p.anthropic_max_uses)
                    .placeholder("Max web search / fetch uses per turn (blank = default)")
                    .on_change(|s| Msg::ToolsField(ToolsField::AnthropicMaxUses, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .width(Fill),
                button("Save options").compact().on_press(Msg::ToolsApplyOptions),
            ]
            .spacing(8.0)
            .width(Fill),
        ]
        .spacing(8.0)
        .width(Fill)
        .into(),
    );

    rows.push(divider().edge(Edge::Line).into());
    rows.push(mcp_block(
        CloudProvider::Anthropic,
        &cfg.mcp_servers,
        &p.anthropic_mcp_label,
        &p.anthropic_mcp_url,
        &p.anthropic_mcp_token,
        &p.anthropic_mcp_allowed,
        None,
    ));

    let heading = format!(
        "Anthropic tools — Claude models ({}/{})",
        cfg.enabled_count(),
        ANTHROPIC_TOOL_SPECS.len()
    );
    section_card(&heading, column_of(rows).spacing(10.0).width(Fill).into())
}

fn mcp_block(
    provider: CloudProvider,
    servers: &[McpServerConfig],
    label: &str,
    url: &str,
    token: &str,
    allowed: &str,
    openai_auto_approve: Option<bool>,
) -> Element<Msg> {
    let (f_label, f_url, f_token, f_allowed) = match provider {
        CloudProvider::OpenAi => (
            ToolsField::OpenAiMcpLabel,
            ToolsField::OpenAiMcpUrl,
            ToolsField::OpenAiMcpToken,
            ToolsField::OpenAiMcpAllowed,
        ),
        CloudProvider::Anthropic => (
            ToolsField::AnthropicMcpLabel,
            ToolsField::AnthropicMcpUrl,
            ToolsField::AnthropicMcpToken,
            ToolsField::AnthropicMcpAllowed,
        ),
    };
    let mut items: Vec<Element<Msg>> = vec![aizome_kit::caption("Remote MCP servers").into()];
    for srv in servers {
        let srv_label = srv.label.clone();
        let mut meta = vec![
            icon(Icon::Plug).size(13.0).role(Role::Accent).into(),
            text(srv.label.clone()).size(12.5).weight(600.0).into(),
            text(srv.url.clone()).size(12.0).role(Role::Text3).into(),
        ];
        if srv.token_in_keyring {
            meta.push(tag("Token in keyring", Role::Success));
        } else if srv.authorization_token.is_some() {
            meta.push(tag("Token saved", Role::Text2));
        }
        if provider == CloudProvider::OpenAi {
            meta.push(tag(
                if srv.require_approval == "never" { "auto" } else { "asks" },
                if srv.require_approval == "never" { Role::Warning } else { Role::Text2 },
            ));
        }
        meta.push(spacer().into());
        meta.push(
            button("Remove")
                .compact()
                .on_press(Msg::ToolsRemoveMcp(provider, srv_label))
                .into(),
        );
        items.push(row_of(meta).spacing(8.0).align(Align::Center).width(Fill).into());
    }
    let can_add = !label.trim().is_empty() && !url.trim().is_empty();
    items.push(
        row![
            text_field(label)
                .placeholder("Server label (e.g. github)")
                .on_change(move |s| Msg::ToolsField(f_label, s))
                .width(Fill),
            text_field(url)
                .placeholder("https://mcp.example.com/sse")
                .on_change(move |s| Msg::ToolsField(f_url, s))
                .width(Fill),
        ]
        .spacing(8.0)
        .width(Fill)
        .into(),
    );
    items.push(
        row![
            text_field(token)
                .password()
                .placeholder("Bearer token — stored in keyring (optional)")
                .on_change(move |s| Msg::ToolsField(f_token, s))
                .width(Fill),
            text_field(allowed)
                .placeholder("Allowed tools, comma-separated (optional)")
                .on_change(move |s| Msg::ToolsField(f_allowed, s))
                .width(Fill),
        ]
        .spacing(8.0)
        .width(Fill)
        .into(),
    );
    let mut footer_items: Vec<Element<Msg>> = Vec::new();
    if let Some(auto) = openai_auto_approve {
        footer_items.push(
            row![
                toggle(auto).on_toggle(Msg::ToolsOpenAiMcpAutoApprove),
                text("Skip approval prompts for this MCP server").size(12.0).role(Role::Text2),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .into(),
        );
    }
    footer_items.push(spacer().into());
    footer_items.push(
        button("Add MCP server")
            .icon(Icon::Plug)
            .compact()
            .enabled(can_add)
            .on_press(Msg::ToolsAddMcp(provider))
            .into(),
    );
    items.push(row_of(footer_items).spacing(8.0).align(Align::Center).width(Fill).into());
    column_of(items).spacing(8.0).width(Fill).into()
}

fn tool_toggle_row(
    spec: &ToolSpec,
    on: bool,
    widget_id: String,
    on_toggle: impl Fn(bool) -> Msg + 'static,
) -> Element<Msg> {
    let badge_role = match spec.badge {
        "Server" => Role::Accent,
        "Beta" => Role::Warning,
        _ => Role::Text2,
    };
    row![
        toggle(on).on_toggle(on_toggle).id(widget_id),
        column![
            row![
                text(spec.label).size(13.0).weight(600.0),
                tag(spec.badge, badge_role),
                text(spec.id).size(11.0).role(Role::Faint),
            ]
            .spacing(8.0)
            .align(Align::Center),
            text(spec.description).size(12.0).role(Role::Text3).wrap().line_height(1.35),
        ]
        .spacing(2.0)
        .width(Fill),
    ]
    .spacing(12.0)
    .align(Align::Start)
    .width(Fill)
    .into()
}

fn choice_btn(label: &'static str, active: bool, msg: Msg) -> Element<Msg> {
    let mut b = button(label).compact().on_press(msg);
    if active {
        b = b.primary();
    }
    b.into()
}

fn section_card(title: &str, body: Element<Msg>) -> Element<Msg> {
    column![
        aizome_kit::caption(title),
        container(body).padding([14.0, 16.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill),
    ]
    .spacing(6.0)
    .width(Fill)
    .into()
}
