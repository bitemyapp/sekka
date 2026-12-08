//! The window: a sidebar (New Conversation, the conversations by recency,
//! Models, Memory) beside the page it shows; first run on its own.

mod bar;
mod cards;
mod compare;
mod connect;
mod conversation;
mod first_run;
mod memory;
mod models;
mod projects;
mod tools;
pub(crate) mod voice;

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, stack as stack_of};
use aizome_kit::{column, row};

use crate::app::{Connect, ConvId, Msg, Page, Tasuke};

/// The widest a reading column gets.
pub(crate) const READING: f64 = 720.0;

/// Shared page width for settings, Projects, Voice & HUD, Tools, and Memory.
pub(crate) const WIDE: f64 = 780.0;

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
        Page::Models => models::view(app),
        Page::Compare => compare::view(app),
        Page::Memory => memory::view(app),
        Page::Voice => voice::view(app),
        Page::Tools => tools::view(app),
    };
    let content: Element<Msg> = container(page).fill(Tone::Surface).width(Fill).height(Fill).into();
    let pane: Element<Msg> = if let Some(picker) = &app.project_picker {
        stack_of(vec![content, projects::picker_overlay(app, picker)])
            .width(Fill)
            .height(Fill)
            .into()
    } else {
        content
    };
    sidebar_layout(sidebar(app), pane).first_size(248.0).into()
}

fn brand(app: &Tasuke) -> Element<Msg> {
    let place = match app.chip.state {
        crate::app::ModelState::Cloud(p) | crate::app::ModelState::NoAccount(p) => {
            format!("助 Assistant · with {}", p.company())
        }
        _ => "助 Assistant · on this computer".to_owned(),
    };
    row![
        container(icon(Icon::MessageSquare).size(18.0).role(Role::Accent))
            .padding(5.0)
            .fill(Tone::Chrome)
            .border(Edge::Line),
        column![text("Tasuke").size(15.0).weight(700.0), text(place).size(11.0).role(Role::Text3),].spacing(1.0),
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
    let on_new = current.and_then(|id| app.conversation(id)).is_some_and(|c| c.is_empty());
    let new = sidebar_item(Icon::SquarePen, "New conversation", on_new).on_press(Msg::NewConversation);
    let clock = app.clock();
    let recent = app.recent();
    let make_row = |c: &crate::app::Conversation| {
        let time = clock.brief(c.updated);
        let voice_pinned = app.is_voice_target(c);
        let detail = if voice_pinned {
            if c.is_busy() { "voice · working".to_owned() } else { format!("voice · {time}") }
        } else if c.is_busy() && !c.needs_you() {
            "working".to_owned()
        } else if let Some(p) = &c.project {
            format!("@{p}")
        } else {
            time
        };
        let selected = current == Some(c.id);
        conversation_item(c.id, &c.title, &detail, selected, c.needs_you(), voice_pinned)
    };
    let (waiting, rest): (Vec<&crate::app::Conversation>, Vec<&crate::app::Conversation>) =
        recent.into_iter().partition(|c| c.needs_you());
    let list: Element<Msg> = if waiting.is_empty() && rest.is_empty() {
        let words =
            if app.loading { "Reading your conversations…" } else { "Your conversations will be listed here." };
        column![
            aizome_kit::caption("Recent"),
            container(text(words).size(12.0).role(Role::Text3).wrap().line_height(1.4)).padding([4.0, 12.0]),
        ]
        .width(Fill)
        .height(Fill)
        .into()
    } else {
        let mut sections: Vec<Element<Msg>> = Vec::new();
        if !waiting.is_empty() {
            sections.push(aizome_kit::caption("Waiting for you"));
            sections.push(
                column_of(waiting.into_iter().map(make_row).collect()).spacing(1.0).padding([0.0, 6.0]).width(Fill).into(),
            );
        }
        if !rest.is_empty() {
            sections.push(aizome_kit::caption("Recent"));
            sections.push(
                column_of(rest.into_iter().map(make_row).collect()).spacing(1.0).padding([0.0, 6.0]).width(Fill).into(),
            );
        }
        scroll(column_of(sections).spacing(2.0).width(Fill)).height(Fill).into()
    };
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
    let mut models = sidebar_item(Icon::Cpu, "Models", app.page == Page::Models).on_press(Msg::Show(Page::Models));
    if !models_detail.is_empty() {
        models = models.detail(models_detail);
    }
    let memory = sidebar_item(Icon::NotebookPen, "Memory", app.page == Page::Memory)
        .on_press(Msg::Show(Page::Memory))
        .detail(app.notes.len().to_string());
    let mut voice = sidebar_item(Icon::Mic, "Voice & HUD", app.page == Page::Voice).on_press(Msg::Show(Page::Voice));
    if app.voice.daemon_running {
        let detail = if app.voice.voice_state != "Idle" {
            app.voice.voice_state.to_ascii_lowercase()
        } else {
            "on".to_owned()
        };
        voice = voice.detail(detail);
    }
    let mut tools_nav =
        sidebar_item(Icon::SlidersHorizontal, "Tools", app.page == Page::Tools).on_press(Msg::Show(Page::Tools));
    if app.tools_panel.auto_approve_default {
        tools_nav = tools_nav.detail("auto");
    }
    column![
        brand(app),
        divider().edge(Edge::Line),
        container(new).padding([8.0, 6.0, 4.0, 6.0]).width(Fill),
        list,
        divider().edge(Edge::Line),
        container(column![projects_nav, models, tools_nav, voice, memory].spacing(1.0).width(Fill))
            .padding([6.0, 6.0, 8.0, 6.0])
            .width(Fill),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

/// A conversation in the list: its title, and when, or that it waits.
fn conversation_item(
    id: ConvId,
    title: &str,
    detail: &str,
    selected: bool,
    waits: bool,
    voice_pinned: bool,
) -> Element<Msg> {
    let item = sidebar_item(None::<Icon>, title.to_owned(), selected)
        .detail(detail.to_owned())
        .on_press(Msg::Show(Page::Conversation(id)));
    let el: Element<Msg> = if waits {
        tooltip(item, "A command is waiting for your answer")
    } else if voice_pinned {
        tooltip(item, "Pinned for Jarvis voice turns")
    } else {
        item.into()
    };
    el.key(id.0)
}

/// How far an icon beside wrapped text comes down to sit on its first
/// line (text set at a reading line height has room above it).
const LEAD: f64 = 4.0;

/// An icon (or a small element) put level with the first line of wrapped
/// text beside it, in a row aligned to the top.
pub(crate) fn lead(e: impl Into<Element<Msg>>) -> Element<Msg> {
    container(e).padding([LEAD, 0.0, 0.0, 0.0]).into()
}
