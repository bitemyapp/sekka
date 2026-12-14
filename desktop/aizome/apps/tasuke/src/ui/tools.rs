//! The permissions' page of the settings: what a new conversation may do
//! without asking, what Tasuke may use on this computer, and the tools
//! Claude and GPT models bring from their makers.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};
use tasuke_models::{
    ANTHROPIC_TOOL_SPECS, CloudProvider, GENERIC_TOOL_SPECS, McpServerConfig, OPENAI_TOOL_SPECS, ToolSpec,
};

use super::models::tag;
use super::{fold, heading, note, page, panel};
use crate::app::{Msg, Tasuke, ToolsField, ToolsPanel};

pub fn view(app: &Tasuke) -> Element<Msg> {
    let p = &app.tools_panel;
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(msg) = &p.notice {
        parts.push(panel(note(Icon::Info, Role::Accent, msg.clone())));
    }
    parts.push(new_conversations(p));
    for (title, ids) in GROUPS {
        parts.push(form_section(*title, ids.iter().filter_map(|id| generic(p, id)).collect()));
    }
    parts.push(cloud(app));
    parts.push(reset(p));
    page("tools", parts)
}

/// The tools of Tasuke's own, by what they're for.
static GROUPS: &[(&str, &[&str])] = &[
    ("Commands and files", &["run_command", "run_as_root", "read_file", "write_file", "edit_file"]),
    ("Your desktop", &["screen_vision", "clipboard", "desktop_control"]),
    ("What it knows", &["system_usage", "load_skill", "search_conversations", "memory_notes", "memory_sql"]),
];

/// What a tool is called here and what allowing it means; the rest keep
/// the words the command line has for them.
fn words(spec: &ToolSpec) -> (Option<Icon>, &'static str, &'static str) {
    let (glyph, label, about) = match spec.id {
        "run_command" => (Icon::Terminal, "Run commands", "As you. One that changes something asks first."),
        "run_as_root" => {
            (Icon::ShieldCheck, "Act as administrator", "Always asks, and needs the administrator's password.")
        }
        "read_file" => (Icon::FileText, "Read files", "Private ones, like keys, ask first."),
        "write_file" => (Icon::FilePlus, "Create files", "Asks first, and shows what it would write."),
        "edit_file" => (Icon::Pencil, "Change files", "Asks first, and shows the difference."),
        "screen_vision" => (Icon::Monitor, "See your screen", "In conversations where you turn it on."),
        "clipboard" => (Icon::Clipboard, "Read your clipboard", "In conversations where you turn it on."),
        "desktop_control" => (Icon::MousePointer, "Use the mouse and keys", "In conversations where you turn it on."),
        "system_usage" => {
            (Icon::Activity, "How busy this computer is", "Its processor, memory, disks and what's running.")
        }
        "load_skill" => (Icon::BookOpen, "Sekka's notes", "Guides to Sekka and Aizome, read before it answers."),
        "search_conversations" => {
            (Icon::Search, "Earlier conversations", "Looks up what you asked before, and what was done.")
        }
        "memory_notes" => (Icon::NotebookPen, "Its notes", "Keeps what you tell it to remember, and looks it up."),
        "memory_sql" => (Icon::Table, "Its tables", "Keeps lists and records of its own in its memory."),
        _ => return (None, spec.label, spec.description),
    };
    (Some(glyph), label, about)
}

fn generic(p: &ToolsPanel, id: &str) -> Option<Element<Msg>> {
    let spec = GENERIC_TOOL_SPECS.iter().find(|s| s.id == id)?;
    let on = p.config.generic.get(spec.id).unwrap_or(false);
    let (glyph, label, about) = words(spec);
    let id = spec.id;
    let switch = toggle(on).on_toggle(move |v| Msg::ToolsToggleGeneric(id, v)).id(format!("tool-generic-{id}"));
    let mut row = form_row(label, switch).description(about);
    if let Some(g) = glyph {
        row = row.icon(g);
    }
    Some(row.into())
}

fn new_conversations(p: &ToolsPanel) -> Element<Msg> {
    let auto = toggle(p.auto_approve_default).on_toggle(Msg::ToolsSetDefaultAutoApprove).id("tools-auto-approve");
    let clipboard = toggle(p.clipboard_default).on_toggle(Msg::ToolsSetDefaultClipboard).id("tools-clipboard-default");
    let mut body = column![form_section(
        "New conversations start with",
        vec![
            form_row("Auto-run commands", auto)
                .description(
                    "Safe commands run without asking you. Administrator ones, and anything asked after a wake word, \
                     still ask.",
                )
                .icon(Icon::Zap)
                .into(),
            form_row("Clipboard access", clipboard)
                .description("It can read the text you last copied. A conversation's own switch is in its composer.")
                .icon(Icon::Clipboard)
                .into(),
        ],
    )]
    .width(Fill);
    if p.auto_approve_default {
        body = body.push(
            container(note(
                Icon::TriangleAlert,
                Role::Warning,
                "Commands run as you, without a question. A model that misunderstands can delete your files.",
            ))
            .padding([8.0, 2.0, 0.0, 2.0]),
        );
    }
    body.into()
}

/// What a company's tool is called here and what it does, in the page's
/// own words (the command line has the companies' names for them).
fn cloud_words(who: CloudProvider, spec: &ToolSpec) -> (&'static str, &'static str) {
    match (who, spec.id) {
        (_, "web_search") => ("Web search", "It searches the web, and says where each thing came from."),
        (CloudProvider::OpenAi, "code_interpreter") => {
            ("Python in the cloud", "It runs Python on OpenAI's computers, for sums and data.")
        }
        (CloudProvider::OpenAi, "image_generation") => {
            ("Pictures", "It makes and changes pictures, kept in the conversation.")
        }
        (CloudProvider::OpenAi, "file_search") => {
            ("Files in your OpenAI account", "It searches the vector stores whose IDs are under Options.")
        }
        (CloudProvider::OpenAi, "hosted_shell") => {
            ("Commands in the cloud", "It runs commands on OpenAI's computers, not on this one.")
        }
        (CloudProvider::OpenAi, "local_shell") => {
            ("OpenAI's own way to run commands", "They run on this computer, under the same rules as Tasuke's.")
        }
        (CloudProvider::OpenAi, "apply_patch") => {
            ("OpenAI's own way to change files", "It changes files here as patches, each once you approve it.")
        }
        (CloudProvider::OpenAi, "computer_use") => {
            ("OpenAI's own mouse and keys", "Only in conversations that may use the mouse and keys.")
        }
        (CloudProvider::Anthropic, "web_fetch") => {
            ("Reading web pages", "It reads whole pages and PDFs on Anthropic's computers.")
        }
        (CloudProvider::Anthropic, "dynamic_web_filtering") => {
            ("Trimming web pages (beta)", "It cuts pages down in the cloud before reading them, which costs less.")
        }
        (CloudProvider::Anthropic, "code_execution") => {
            ("Python and commands in the cloud", "They run on Anthropic's computers, not on this one.")
        }
        (CloudProvider::Anthropic, "tool_search") => {
            ("Looking tools up", "With many MCP tools, it finds the ones it needs rather than reading them all.")
        }
        (CloudProvider::Anthropic, "bash") => {
            ("Claude's own way to run commands", "They run on this computer, under the same rules as Tasuke's.")
        }
        (CloudProvider::Anthropic, "text_editor") => {
            ("Claude's own editor", "It reads, makes and changes text files on this computer.")
        }
        (CloudProvider::Anthropic, "memory") => {
            ("Claude's own notes", "A folder of notes it keeps among Tasuke's files on this computer.")
        }
        (CloudProvider::Anthropic, "computer") => {
            ("Claude's own mouse and keys", "Only in conversations that may use the mouse and keys.")
        }
        (CloudProvider::OpenAi, "mcp") => ("MCP servers", "OpenAI connects to the ones listed below."),
        (CloudProvider::Anthropic, "mcp") => ("MCP servers", "Anthropic connects to the ones listed below."),
        _ => (spec.label, spec.description),
    }
}

/// The tools a cloud company runs for its models: one company at a time.
fn cloud(app: &Tasuke) -> Element<Msg> {
    let p = &app.tools_panel;
    let who = app.tools_cloud;
    let tabs = segmented(CloudProvider::ALL.map(|c| c.company()), CloudProvider::ALL.iter().position(|c| *c == who))
        .on_select(|i| Msg::ToolsCloud(CloudProvider::ALL[i.min(CloudProvider::ALL.len() - 1)]))
        .id("tools-cloud");
    let (specs, get): (&[ToolSpec], &dyn Fn(&str) -> bool) = match who {
        CloudProvider::OpenAi => (OPENAI_TOOL_SPECS, &|id| p.config.openai.get(id).unwrap_or(false)),
        CloudProvider::Anthropic => (ANTHROPIC_TOOL_SPECS, &|id| p.config.anthropic.get(id).unwrap_or(false)),
    };
    let rows = specs
        .iter()
        .map(|spec| {
            let id = spec.id;
            let (kind, message): (&str, fn(&'static str, bool) -> Msg) = match who {
                CloudProvider::OpenAi => ("openai", |id, v| Msg::ToolsToggleOpenAi(id, v)),
                CloudProvider::Anthropic => ("anthropic", |id, v| Msg::ToolsToggleAnthropic(id, v)),
            };
            let switch = toggle(get(id)).on_toggle(move |v| message(id, v)).id(format!("tool-{kind}-{id}"));
            let (label, about) = cloud_words(who, spec);
            form_row(label, switch).description(about).into()
        })
        .collect();
    let open = app.folds.contains("tools-options");
    let mut parts: Vec<Element<Msg>> = vec![
        row![heading("Tools from the cloud"), spacer(), tabs].align(Align::End).width(Fill).into(),
        note(
            Icon::Cloud,
            Role::Text3,
            format!(
                "{} models bring these. They're used only while one is in use, and most run on {}'s computers.",
                who.family(),
                who.company()
            ),
        ),
        form_section("", rows),
        container(fold("Options", open, Msg::Fold("tools-options"))).padding([0.0, 8.0]).into(),
    ];
    if open {
        parts.push(match who {
            CloudProvider::OpenAi => openai_options(p),
            CloudProvider::Anthropic => anthropic_options(p),
        });
    }
    parts.push(servers(app, who));
    column_of(parts).spacing(8.0).width(Fill).key(who.company()).into()
}

fn field_row(label: &'static str, about: &'static str, field: Element<Msg>) -> Element<Msg> {
    form_row(label, field.width(300.0)).description(about).into()
}

fn save_row() -> Element<Msg> {
    container(row![spacer(), button("Save").on_press(Msg::ToolsApplyOptions)].width(Fill))
        .padding([8.0, 12.0])
        .width(Fill)
        .into()
}

fn openai_options(p: &ToolsPanel) -> Element<Msg> {
    let cfg = &p.config.openai;
    let at = |now: &str, all: &[&str], otherwise: usize| all.iter().position(|v| *v == now).or(Some(otherwise));
    const DEPTH: [&str; 3] = ["low", "medium", "high"];
    const RAM: [&str; 4] = ["1g", "4g", "16g", "64g"];
    const QUALITY: [&str; 4] = ["auto", "low", "medium", "high"];
    const SIZE: [&str; 4] = ["auto", "1024x1024", "1024x1536", "1536x1024"];
    form_section(
        "",
        vec![
            form_row(
                "Web search reads",
                segmented(["A little", "Some", "A lot"], at(&cfg.web_search_context_size, &DEPTH, 1))
                    .on_select(|i| Msg::ToolsOpenAiSearchSize(DEPTH[i.min(2)])),
            )
            .into(),
            field_row(
                "Only these sites",
                "For web search, with a comma between them.",
                text_field(&p.openai_allowed_domains)
                    .placeholder("Any site")
                    .on_change(|s| Msg::ToolsField(ToolsField::OpenAiAllowedDomains, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .into(),
            ),
            form_row(
                "Code interpreter's memory",
                segmented(["1 GB", "4 GB", "16 GB", "64 GB"], at(&cfg.code_interpreter_memory, &RAM, 1))
                    .on_select(|i| Msg::ToolsOpenAiMemory(RAM[i.min(3)])),
            )
            .into(),
            form_row(
                "Images' quality",
                segmented(["Automatic", "Low", "Medium", "High"], at(&cfg.image_generation_quality, &QUALITY, 0))
                    .on_select(|i| Msg::ToolsOpenAiImageQuality(QUALITY[i.min(3)])),
            )
            .into(),
            form_row(
                "Images' shape",
                segmented(["Automatic", "Square", "Tall", "Wide"], at(&cfg.image_generation_size, &SIZE, 0))
                    .on_select(|i| Msg::ToolsOpenAiImageSize(SIZE[i.min(3)])),
            )
            .into(),
            field_row(
                "Vector stores to search",
                "Their ids, with a comma between them.",
                text_field(&p.openai_vector_stores)
                    .placeholder("vs_…")
                    .on_change(|s| Msg::ToolsField(ToolsField::OpenAiVectorStores, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .into(),
            ),
            save_row(),
        ],
    )
}

fn anthropic_options(p: &ToolsPanel) -> Element<Msg> {
    let cfg = &p.config.anthropic;
    form_section(
        "",
        vec![
            field_row(
                "Only these sites",
                "For searching and fetching, with a comma between them.",
                text_field(&p.anthropic_allowed_domains)
                    .placeholder("Any site")
                    .on_change(|s| Msg::ToolsField(ToolsField::AnthropicAllowedDomains, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .into(),
            ),
            field_row(
                "Never these sites",
                "With a comma between them.",
                text_field(&p.anthropic_blocked_domains)
                    .placeholder("None")
                    .on_change(|s| Msg::ToolsField(ToolsField::AnthropicBlockedDomains, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .into(),
            ),
            field_row(
                "Searches for one answer",
                "The most it may do.",
                text_field(&p.anthropic_max_uses)
                    .placeholder("Its own choice")
                    .on_change(|s| Msg::ToolsField(ToolsField::AnthropicMaxUses, s))
                    .on_submit(Msg::ToolsApplyOptions)
                    .into(),
            ),
            form_row(
                "Finds tools by",
                segmented(["Words (BM25)", "Pattern (regex)"], Some(usize::from(cfg.tool_search_mode == "regex")))
                    .on_select(|i| Msg::ToolsAnthropicToolSearchMode(if i == 1 { "regex" } else { "bm25" })),
            )
            .into(),
            save_row(),
        ],
    )
}

fn server_row(who: CloudProvider, srv: &McpServerConfig) -> Element<Msg> {
    let mut about = srv.url.clone();
    if srv.token_in_keyring {
        about.push_str(" · token in the keyring");
    } else if srv.authorization_token.is_some() {
        about.push_str(" · token saved");
    }
    let mut controls: Vec<Element<Msg>> = Vec::new();
    if who == CloudProvider::OpenAi {
        let auto = srv.require_approval == "never";
        controls.push(if auto { tag("Never asks", Role::Warning) } else { tag("Asks first", Role::Text2) });
    }
    controls.push(button("Remove").on_press(Msg::ToolsRemoveMcp(who, srv.label.clone())).into());
    form_row(srv.label.clone(), row_of(controls).spacing(8.0).align(Align::Center))
        .description(about)
        .icon(Icon::Plug)
        .into()
}

/// The MCP servers a company's models reach, and adding one.
fn servers(app: &Tasuke, who: CloudProvider) -> Element<Msg> {
    let p = &app.tools_panel;
    let open = app.folds.contains("tools-mcp");
    let (list, label, url, token, allowed) = match who {
        CloudProvider::OpenAi => (
            &p.config.openai.mcp_servers,
            (&p.openai_mcp_label, ToolsField::OpenAiMcpLabel),
            (&p.openai_mcp_url, ToolsField::OpenAiMcpUrl),
            (&p.openai_mcp_token, ToolsField::OpenAiMcpToken),
            (&p.openai_mcp_allowed, ToolsField::OpenAiMcpAllowed),
        ),
        CloudProvider::Anthropic => (
            &p.config.anthropic.mcp_servers,
            (&p.anthropic_mcp_label, ToolsField::AnthropicMcpLabel),
            (&p.anthropic_mcp_url, ToolsField::AnthropicMcpUrl),
            (&p.anthropic_mcp_token, ToolsField::AnthropicMcpToken),
            (&p.anthropic_mcp_allowed, ToolsField::AnthropicMcpAllowed),
        ),
    };
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if !list.is_empty() {
        parts.push(form_section("MCP servers", list.iter().map(|s| server_row(who, s)).collect()));
    }
    parts.push(container(fold("Add an MCP server", open, Msg::Fold("tools-mcp"))).padding([0.0, 8.0]).into());
    if open {
        let field = |(value, which): (&String, ToolsField), hint: &'static str| {
            text_field(value).placeholder(hint).on_change(move |s| Msg::ToolsField(which, s))
        };
        let can_add = !label.0.trim().is_empty() && !url.0.trim().is_empty();
        let mut rows = vec![
            field_row("Name", "What to call it here.", field(label, "github").into()),
            field_row("Address", "", field(url, "https://mcp.example.com/sse").into()),
            field_row("Token", "Kept in the keyring.", field(token, "None").password().into()),
            field_row("Only these tools", "With a comma between them.", field(allowed, "All of them").into()),
        ];
        if who == CloudProvider::OpenAi {
            rows.push(
                form_row(
                    "Never ask before using it",
                    toggle(p.openai_mcp_auto_approve).on_toggle(Msg::ToolsOpenAiMcpAutoApprove),
                )
                .into(),
            );
        }
        rows.push(
            container(
                row![spacer(), button("Add").icon(Icon::Plus).enabled(can_add).on_press(Msg::ToolsAddMcp(who))]
                    .width(Fill),
            )
            .padding([8.0, 12.0])
            .width(Fill)
            .into(),
        );
        parts.push(form_section("", rows));
    }
    column_of(parts).spacing(8.0).width(Fill).into()
}

fn reset(p: &ToolsPanel) -> Element<Msg> {
    if !p.confirm_reset {
        return row![
            spacer(),
            button("Put everything back as it came…").on_press(Msg::ToolsRequestReset).id("tools-reset")
        ]
        .width(Fill)
        .into();
    }
    panel(
        row![
            note(
                Icon::TriangleAlert,
                Role::Warning,
                "Put every switch and option here back as it came? MCP servers stay."
            ),
            button("Put back").destructive().on_press(Msg::ToolsConfirmReset).id("tools-reset-confirm"),
            button("Cancel").on_press(Msg::ToolsCancelReset).id("tools-reset-cancel"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
}
