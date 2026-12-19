//! Conversations grouped by activity, project, and remote peer beside the
//! current page; first run has the whole window to itself.

mod backup;
mod bar;
mod brand_icons;
mod cards;
mod cloth;
mod compare;
mod connect;
mod context;
mod conversation;
mod first_run;
mod git_activity;
mod git_rail;
mod issues;
mod machines;
mod memory;
mod model_picker;
mod models;
mod permissions;
mod projects;
mod prompt;
mod rows;
mod sidebar;
mod tools;
mod usage;
pub(crate) mod voice;

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of, stack as stack_of};
use aizome_kit::{column, row};

use crate::app::{ComposerPanel, Connect, Msg, Page, Tasuke};

/// The widest a reading column gets.
pub(crate) const READING: f64 = 720.0;

/// The width of a settings/tool page.
pub(crate) const WIDE: f64 = 760.0;

/// The sheet connecting a cloud account.
pub fn connect_sheet(app: &Tasuke, c: &Connect) -> Element<Msg> {
    connect::view(app, c)
}

pub fn view(app: &Tasuke) -> Element<Msg> {
    if let Some(step) = &app.first_run {
        return first_run::view(app, step);
    }
    let page: Element<Msg> = match app.page {
        Page::Conversation(id) => match app.conversation(id) {
            Some(c) => conversation::view(app, c),
            None => space(0.0),
        },
        Page::Projects => projects::view(app),
        Page::Machines => machines::view(app),
        Page::Models => models::view(app),
        Page::Usage => usage::view(app),
        Page::Compare => compare::view(app),
        Page::Memory => memory::view(app),
        Page::Prompt => prompt::view(app),
        Page::Backup => backup::view(app),
        Page::Table => rows::view(app),
        Page::Voice => voice::view(app),
        Page::Tools => tools::view(app),
        Page::Issues => issues::view(app),
        Page::GitActivity => git_activity::view(app),
    };
    let content: Element<Msg> = container(page).fill(Tone::Surface).width(Fill).height(Fill).into();
    // Keep the conversation at the same tree position while a panel is open.
    // Its editor, transcript scroll and drag state must survive dismissal.
    let mut layers = vec![content];
    if let Some(picker) = &app.project_picker {
        layers.push(projects::picker_overlay(app, picker));
    } else if let Some(panel) = &app.composer_panel {
        let (body, align_end, max_w, fixed_w) = match panel {
            ComposerPanel::Models(picker) => (Some(model_picker::panel(app, picker)), false, Some(540.0), None),
            ComposerPanel::Machines(id) => (app.conversation(*id).map(|c| machines::picker_panel(app, c)), false, None, Some(360.0)),
            ComposerPanel::Permissions(id) => (app.conversation(*id).map(|c| permissions::panel(app, c)), true, None, Some(350.0)),
            ComposerPanel::Context(id) => (app.conversation(*id).map(|c| context::panel(app, c)), true, None, Some(350.0)),
        };
        if let Some(body) = body {
            layers.push(composer_overlay(body, align_end, max_w, fixed_w));
        }
    } else if app.settings_menu_open && matches!(app.page, Page::Conversation(_)) {
        // Clicking anywhere in the main pane dismisses the sidebar gear menu.
        layers.push(
            mouse_area(container(space(0.0)).width(Fill).height(Fill))
                .on_press(Msg::SettingsMenuClose)
                .width(Fill)
                .height(Fill)
                .into(),
        );
    }
    let center = stack_of(layers).width(Fill).height(Fill);
    let rail = app.git_rail.open.then(|| git_rail::view(app));
    let main = crate::widgets::right_rail::right_rail(
        center.into(),
        rail,
        app.git_rail.width,
        Msg::GitRailWidth,
        Msg::GitRailClose,
    );
    sidebar_layout(sidebar(app), main)
        .first_size(284.0)
        .min_sizes(200.0, 460.0)
        .into()
}

fn close_panel() -> Element<Msg> {
    icon_button(Icon::X).cancel().on_press(Msg::ComposerPanelClose).label("Close").tooltip("Close (Esc)").into()
}

fn composer_overlay(body: Element<Msg>, align_end: bool, max_w: Option<f64>, fixed_w: Option<f64>) -> Element<Msg> {
    let backdrop = mouse_area(container(space(0.0)).width(Fill).height(Fill))
        .on_press(Msg::ComposerPanelClose)
        .width(Fill)
        .height(Fill);
    // Anchor to the control strip, whose baseline stays fixed as the draft grows.
    let inner = container(body).padding(12.0).width(Fill);
    let panel = match (max_w, fixed_w) {
        (Some(max), _) => container(inner).floating().width(Fill).max_width(max),
        (_, Some(w)) => container(inner).floating().width(w),
        _ => container(inner).floating().width(394.0),
    };
    let anchor = container(panel).width(Fill).max_width(READING).align_x(if align_end { Align::End } else { Align::Start });
    let positioned = container(anchor)
        .padding([8.0, 32.0, 58.0, 32.0])
        .align_x(Align::Center)
        .align_y(Align::End)
        .width(Fill)
        .height(Fill);
    stack_of(vec![backdrop.into(), positioned.into()]).width(Fill).height(Fill).into()
}

pub(crate) fn brand_name(app: &Tasuke) -> Element<Msg> {
    brand_name_with_color(app, None)
}

pub(crate) fn brand_name_with_color(app: &Tasuke, ink: Option<Color>) -> Element<Msg> {
    let mut name = text("Tasuke").size(15.0).weight(700.0);
    if let Some(c) = ink {
        name = name.color(c);
    }
    let Some(build) = app.build.as_ref().filter(|b| b.development()) else { return name.into() };
    let badge = tooltip(models::tag("DEV", Role::Warning), build.version.clone());
    let heading = row![name, badge].align(Align::Center).spacing(6.0);
    if build.replaced {
        column![heading, text("New build ready. Reopen Tasuke.").size(11.0).role(Role::Warning).wrap()]
            .spacing(2.0)
            .into()
    } else {
        heading.into()
    }
}

// Page helpers used across Memory, Prompt, Backup, Tables, Voice, Projects, Models, Tools.

/// A scrollable page of settings/sections centered at [`WIDE`].
pub(crate) fn page(key: &'static str, parts: Vec<Element<Msg>>) -> Element<Msg> {
    scroll(
        container(column_of(parts).spacing(24.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 36.0, 32.0])
            .width(Fill),
    )
    .key(key)
    .into()
}

/// A sentence about a page or a group, set to be read.
pub(crate) fn para(words: impl Into<std::sync::Arc<str>>) -> Element<Msg> {
    text(words).size(13.0).role(Role::Text2).wrap().line_height(1.45).into()
}

/// Something to know, in a line of its own: `glyph` in `role`'s colour,
/// then the words.
pub(crate) fn note(glyph: Icon, role: Role, words: impl Into<std::sync::Arc<str>>) -> Element<Msg> {
    row![
        container(icon(glyph).size(13.0).role(role)).padding([5.5, 0.0, 0.0, 0.0]),
        text(words).size(12.5).role(Role::Text2).wrap().line_height(1.45).width(Fill)
    ]
    .spacing(9.0)
    .align(Align::Start)
    .width(Fill)
    .into()
}

/// A box of settings that aren't rows of a form.
pub(crate) fn panel(body: impl Into<Element<Msg>>) -> Element<Msg> {
    container(body).padding([14.0, 14.0]).fill(Tone::Chrome).border(Edge::Line).bevel().width(Fill).into()
}

/// A group's name, over its box.
pub(crate) fn heading(words: impl Into<std::sync::Arc<str>>) -> Element<Msg> {
    container(text(words).mono().size(10.5).letter_spacing(1.2).caps().role(Role::Text3))
        .padding([0.0, 2.0, 6.0, 2.0])
        .into()
}

/// What a fold's line says is under it, and whether it's open.
pub(crate) fn fold(words: &str, open: bool, msg: Msg) -> Element<Msg> {
    let line = row![
        text(words.to_owned()).size(12.5).role(Role::Text2),
        icon(if open { Icon::ChevronUp } else { Icon::ChevronDown }).size(13.0).role(Role::Text3),
    ]
    .spacing(6.0)
    .align(Align::Center)
    .height(24.0);
    Element::from(crate::widgets::tap::tap(line, msg).bleed(6.0).named(words))
}

/// How far an icon beside wrapped text comes down to sit on its first
/// line (text set at a reading line height has room above it).
const LEAD: f64 = 3.0;

/// An icon (or a small element) put level with the first line of wrapped
/// text beside it, in a row aligned to the top.
pub(crate) fn lead(e: impl Into<Element<Msg>>) -> Element<Msg> {
    container(e).padding([LEAD, 0.0, 0.0, 0.0]).into()
}

// The sidebar.

fn brand(app: &Tasuke) -> Element<Msg> {
    row![
        container(icon(Icon::MessageSquare).size(18.0).role(Role::Accent))
            .padding(5.0)
            .fill(Tone::Chrome)
            .border(Edge::Line),
        brand_name(app),
    ]
    .spacing(10.0)
    .padding([14.0, 12.0, 12.0, 12.0])
    .into()
}

fn sidebar(app: &Tasuke) -> Element<Msg> {
    let current = match app.page {
        Page::Conversation(id) => Some(id),
        _ => None,
    };
    let on_new = current.and_then(|id| app.conversation(id)).is_some_and(|c| c.is_empty() && !c.is_remote());
    let new = sidebar_item(Icon::SquarePen, "New conversation", on_new).on_press(Msg::NewConversation);
    let list = sidebar::conversations(app, current);
    let now_secs = (app.now() / 1000).max(0) as u64;
    let usage_detail = if let Some((_, w)) = app.models.rate_limits.worst_active(now_secs)
        && w.is_tight(now_secs)
    {
        if w.effective_status(now_secs) == tasuke_models::LimitStatus::Rejected {
            "limit hit".to_owned()
        } else if w.is_using_overage {
            "overage".to_owned()
        } else {
            format!("{}% limit", (w.effective_utilization(now_secs) * 100.0).round() as u64)
        }
    } else {
        String::new()
    };

    let mut upper: Vec<Element<Msg>> = vec![
        brand(app),
        divider().edge(Edge::Line).into(),
        container(new).padding([8.0, 6.0, 4.0, 6.0]).width(Fill).into(),
    ];
    if !app.recent().is_empty() {
        upper.push(
            container(
                search_field(&app.conversation_search)
                    .placeholder("Search")
                    .on_change(Msg::ConversationSearch)
                    .width(Fill)
                    .id("conversation-search"),
            )
            .padding([0.0, 10.0, 6.0, 10.0])
            .width(Fill)
            .into(),
        );
    }
    upper.push(list);
    if let Some(d) = &app.models.download {
        let name = app.models.catalog.get(&d.id).map_or_else(|| d.id.0.clone(), |e| e.name.clone());
        let words = if d.progress.paused { "Paused" } else { "Downloading" };
        upper.push(divider().edge(Edge::Line).into());
        upper.push(
            Element::from(crate::widgets::tap::tap(
                column![
                    text(format!("{words} {name}")).size(12.0).role(Role::Text2),
                    progress(d.progress.fraction()).width(Fill)
                ]
                .spacing(6.0)
                .padding([8.0, 12.0])
                .width(Fill),
                Msg::Show(Page::Models),
            ))
            .width(Fill),
        );
    }

    let upper_base: Element<Msg> = column_of(upper).width(Fill).height(Fill).into();
    let upper_area: Element<Msg> = if app.settings_menu_open && matches!(app.page, Page::Conversation(_)) {
        let backdrop = mouse_area(container(space(0.0)).width(Fill).height(Fill))
            .on_press(Msg::SettingsMenuClose)
            .width(Fill)
            .height(Fill);
        let popup = container(settings_menu_popup(app))
            .padding([8.0, 6.0, 6.0, 6.0])
            .align_y(Align::End)
            .width(Fill)
            .height(Fill);
        stack_of(vec![upper_base, backdrop.into(), popup.into()]).width(Fill).height(Fill).into()
    } else {
        upper_base
    };

    column![upper_area, divider().edge(Edge::Line), bottom_strip(app, &usage_detail)]
        .width(Fill)
        .height(Fill)
        .into()
}

/// Floating popup menu raised above the bottom strip when the Gear button is clicked.
fn settings_menu_popup(app: &Tasuke) -> Element<Msg> {
    let models_detail = if app.models.download.is_some() {
        "downloading".to_owned()
    } else if app.chip.name.is_empty() {
        "choose one".to_owned()
    } else {
        String::new()
    };
    let mut projects_nav =
        sidebar_item(Icon::FolderGit, "Projects", app.page == Page::Projects).on_press(Msg::Show(Page::Projects));
    if !app.projects.is_empty() {
        projects_nav = projects_nav.detail(app.projects.len().to_string());
    }
    let mut machines_nav =
        sidebar_item(Icon::Server, "Machines", app.page == Page::Machines).on_press(Msg::Show(Page::Machines));
    let reachable_machines = app.machines.reachable_count();
    if reachable_machines > 0 {
        machines_nav = machines_nav.detail(reachable_machines.to_string());
    }
    let mut models = sidebar_item(Icon::Cpu, "Models", app.page == Page::Models).on_press(Msg::Show(Page::Models));
    if !models_detail.is_empty() {
        models = models.detail(models_detail);
    }
    let mut tools_nav =
        sidebar_item(Icon::SlidersHorizontal, "Tools", app.page == Page::Tools).on_press(Msg::Show(Page::Tools));
    match app.tools_panel.permission_mode_default {
        tasuke_models::PermissionMode::Manual => {}
        tasuke_models::PermissionMode::Auto => {
            tools_nav = tools_nav.detail("auto");
        }
        tasuke_models::PermissionMode::Bypass => {
            tools_nav = tools_nav.detail("bypass");
        }
    }
    let mut prompt_nav =
        sidebar_item(Icon::FileText, "Prompt", app.page == Page::Prompt).on_press(Msg::Show(Page::Prompt));
    if app.prompt.own.is_some() {
        prompt_nav = prompt_nav.detail("yours");
    }
    let mut voice = sidebar_item(Icon::Mic, "Voice & HUD", app.page == Page::Voice).on_press(Msg::Show(Page::Voice));
    if app.voice.daemon_running {
        let detail = if app.voice.voice_state != "Idle" {
            app.voice.voice_state.to_ascii_lowercase()
        } else {
            "on".to_owned()
        };
        voice = voice.detail(detail);
    }
    let mut memory = sidebar_item(
        Icon::NotebookPen,
        "Memory",
        matches!(app.page, Page::Memory | Page::Backup | Page::Table),
    )
    .on_press(Msg::Show(Page::Memory));
    memory = memory.detail(app.notes.len().to_string());

    let nav_items: Vec<Element<Msg>> = vec![
        projects_nav.into(),
        machines_nav.into(),
        models.into(),
        tools_nav.into(),
        prompt_nav.into(),
        voice.into(),
        memory.into(),
    ];
    container(column_of(nav_items).spacing(1.0).width(Fill))
        .padding([6.0, 6.0])
        .floating()
        .width(Fill)
        .id("sidebar-settings-menu")
        .into()
}

/// Bottom 5-icon strip in the sidebar (Settings menu, Git Activity, Issues,
/// Usage & Limits, and Git Visualizer rail). Whenever any non-conversation page
/// is open, the entire strip turns into a full-width `‹ Back` button.
fn bottom_strip(app: &Tasuke, usage_detail: &str) -> Element<Msg> {
    let usage_label = if usage_detail.is_empty() {
        "Usage & Limits".to_owned()
    } else {
        format!("Usage & Limits · {usage_detail}")
    };
    let usage_tip = if usage_detail.is_empty() {
        "Usage & Limits (❖U)".to_owned()
    } else {
        format!("Usage & Limits (❖U) · {usage_detail}")
    };
    let inner: Element<Msg> = if !matches!(app.page, Page::Conversation(_)) {
        let mut back = button("Back")
            .icon(Icon::ChevronLeft)
            .compact()
            .width(Fill)
            .on_press(Msg::PageBack)
            .id("sidebar-back")
            .tooltip("Return to conversation (Esc)");
        if app.sidebar_back_answers_escape() {
            back = back.cancel();
        }
        back.into()
    } else {
        let mut gear = icon_button(Icon::Settings)
            .compact()
            .selected(app.settings_menu_open)
            .on_press(Msg::SettingsMenuToggle)
            .id("sidebar-bar-settings")
            .label("Settings & Navigation")
            .tooltip("Settings & Navigation");
        if app.settings_menu_open && app.composer_panel.is_none() && app.project_picker.is_none() {
            gear = gear.cancel();
        }
        let icons = container(
            row![
                gear,
                divider().vertical().edge(Edge::Line),
                icon_button(Icon::GitPullRequest)
                    .compact()
                    .selected(app.page == Page::GitActivity)
                    .on_press(Msg::GitActivityOpen { project: None })
                    .id("sidebar-bar-git-activity")
                    .label("Git Activity")
                    .tooltip("Git Activity (❖⇧G)"),
                divider().vertical().edge(Edge::Line),
                icon_button(Icon::CircleDot)
                    .compact()
                    .selected(app.page == Page::Issues)
                    .on_press(Msg::IssuesOpen { project: None, number: None })
                    .id("sidebar-bar-issues")
                    .label("Issues")
                    .tooltip("Issues (❖⇧I)"),
                divider().vertical().edge(Edge::Line),
                icon_button(Icon::ChartBar)
                    .compact()
                    .selected(app.page == Page::Usage)
                    .on_press(Msg::Show(Page::Usage))
                    .id("sidebar-bar-usage")
                    .label(usage_label)
                    .tooltip(usage_tip),
                divider().vertical().edge(Edge::Line),
                icon_button(Icon::GitBranch)
                    .compact()
                    .selected(app.git_rail.open)
                    .on_press(Msg::GitRailToggle)
                    .id("sidebar-bar-git-rail")
                    .label("Git visualizer")
                    .tooltip("Git visualizer · branches & worktrees (❖])"),
            ]
            .spacing(0.0)
            .align(Align::Center),
        )
        .fill(Tone::Sunk)
        .border(Edge::Line);

        let open = app.issues.total_open_count();
        let mut bar_items: Vec<Element<Msg>> = vec![icons.into(), spacer().into()];
        if open > 0 {
            bar_items.push(text(format!("{open} iss")).mono().tabular().size(9.5).role(Role::Text3).into());
        }
        row_of(bar_items).spacing(6.0).align(Align::Center).width(Fill).into()
    };

    container(inner)
        .fill(Tone::Chrome)
        .padding([4.0, 8.0])
        .height(34.0)
        .width(Fill)
        .into()
}
