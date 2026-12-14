//! The window: a sidebar of conversations beside the page it shows; the
//! settings (the model, the voice, permissions, projects, memory) as one
//! place with a tab each; first run on its own.

mod backup;
mod bar;
mod cards;
mod cloth;
mod compare;
mod connect;
mod conversation;
mod first_run;
mod memory;
mod models;
mod projects;
mod prompt;
mod rows;
mod tools;
pub(crate) mod voice;

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, stack as stack_of};
use aizome_kit::{column, row};

use crate::app::{Connect, Conversation, Msg, Page, Tasuke};

/// The widest a reading column gets.
pub(crate) const READING: f64 = 720.0;

/// The width of a page of settings.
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
        Page::Projects => settings(app, projects::view(app)),
        Page::Models => settings(app, models::view(app)),
        Page::Compare => settings(app, compare::view(app)),
        Page::Memory => settings(app, memory::view(app)),
        Page::Prompt => settings(app, prompt::view(app)),
        Page::Backup => settings(app, backup::view(app)),
        Page::Table => settings(app, rows::view(app)),
        Page::Voice => settings(app, voice::view(app)),
        Page::Tools => settings(app, tools::view(app)),
    };
    let content: Element<Msg> = container(page).fill(Tone::Surface).width(Fill).height(Fill).into();
    let pane: Element<Msg> = if let Some(picker) = &app.project_picker {
        stack_of(vec![content, projects::picker_overlay(app, picker)]).width(Fill).height(Fill).into()
    } else {
        content
    };
    sidebar_layout(sidebar(app), pane).first_size(248.0).into()
}

// Settings.

/// The settings' tabs, in their order.
const TABS: [(Page, &str); 6] = [
    (Page::Models, "Model"),
    (Page::Prompt, "Prompt"),
    (Page::Voice, "Voice"),
    (Page::Tools, "Permissions"),
    (Page::Projects, "Projects"),
    (Page::Memory, "Memory"),
];

fn settings(app: &Tasuke, body: Element<Msg>) -> Element<Msg> {
    // The pages that open from a tab's are under it.
    let at = match app.page {
        Page::Compare => Page::Models,
        Page::Backup | Page::Table => Page::Memory,
        p => p,
    };
    let tabs = segmented(TABS.map(|(_, name)| name), TABS.iter().position(|(p, _)| *p == at))
        .on_select(|i| Msg::Show(TABS[i.min(TABS.len() - 1)].0))
        .id("settings-tabs");
    column![
        container(container(tabs).max_width(WIDE))
            .align_x(Align::Center)
            .padding([12.0, 32.0])
            .fill(Tone::Chrome)
            .edges(Edge::Line, Sides::BOTTOM)
            .width(Fill),
        container(body).width(Fill).height(Fill),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

/// A page of settings: its parts down a column, scrolling under the tabs.
pub(crate) fn page(key: &'static str, parts: Vec<Element<Msg>>) -> Element<Msg> {
    scroll(
        container(column_of(parts).spacing(26.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([26.0, 32.0, 36.0, 32.0])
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

// The sidebar.

fn brand(app: &Tasuke) -> Element<Msg> {
    let place = match app.chip.state {
        crate::app::ModelState::Cloud(p) | crate::app::ModelState::NoAccount(p) => format!("with {}", p.company()),
        crate::app::ModelState::Missing => "no model yet".to_owned(),
        _ => "on this computer".to_owned(),
    };
    row![
        cloth::mark(),
        column![text("Tasuke").size(15.0).weight(700.0), text(place).size(11.5).role(Role::Text3)]
            .spacing(0.0)
            .width(Fill),
        button("New")
            .icon(Icon::SquarePen)
            .compact()
            .on_press(Msg::NewConversation)
            .tooltip("New conversation (❖N)")
            .id("new-conversation"),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .padding([12.0, 10.0, 10.0, 12.0])
    .width(Fill)
    .into()
}

/// Whether a conversation has every word searched for, in its title, its
/// project or what was asked in it.
fn matches(app: &Tasuke, c: &Conversation, words: &str) -> bool {
    use crate::transcript::Body;
    let has = |text: &str, word: &str| text.to_lowercase().contains(word);
    words.to_lowercase().split_whitespace().all(|word| {
        has(&c.title, word)
            || c.project.as_deref().is_some_and(|p| has(&format!("@{p}"), word) || has(app.project_name(p), word))
            || c.transcript.items.iter().any(|i| matches!(&i.body, Body::User { text, .. } if has(text, word)))
    })
}

/// The group a conversation of `days` ago is listed in.
fn era(days: i64) -> &'static str {
    match days {
        ..=0 => "Today",
        1 => "Yesterday",
        2..7 => "This week",
        7..31 => "This month",
        _ => "Earlier",
    }
}

fn conversation_item(app: &Tasuke, c: &Conversation, dated: bool) -> Element<Msg> {
    let clock = app.clock();
    let (waits, voice) = (c.needs_you(), app.is_voice_target(c));
    let selected = app.page == Page::Conversation(c.id);
    let mut item = sidebar_item(None::<Icon>, c.title.clone(), selected).on_press(Msg::Show(Page::Conversation(c.id)));
    let working = c.is_busy() && !waits;
    if waits {
        item = item.mark(Role::Focus);
    } else if working {
        item = item.mark(Role::Accent);
    }
    if working {
        item = item.detail("working");
    } else if voice {
        item = item.detail("voice");
    } else if dated {
        item = item.detail(clock.brief(c.updated));
    }
    let mut about: Vec<String> = Vec::new();
    if waits {
        about.push("Waiting for your answer".to_owned());
    } else if voice {
        about.push("Continues when you speak".to_owned());
    }
    if let Some(p) = &c.project {
        about.push(app.project_name(p).to_owned());
    }
    let el: Element<Msg> = if about.is_empty() { item.into() } else { tooltip(item, about.join(" · ")) };
    el.key(c.id.0)
}

fn sidebar(app: &Tasuke) -> Element<Msg> {
    let clock = app.clock();
    let recent = app.recent();
    let searching = !app.conversation_search.trim().is_empty();
    let mut groups: Vec<(&str, Vec<Element<Msg>>)> = Vec::new();
    let mut put = |name: &'static str, e: Element<Msg>| match groups.iter_mut().find(|(n, _)| *n == name) {
        Some((_, g)) => g.push(e),
        None => groups.push((name, vec![e])),
    };
    let found: Vec<&Conversation> =
        recent.iter().copied().filter(|c| !searching || matches(app, c, &app.conversation_search)).collect();
    for c in found.iter().filter(|c| c.needs_you()) {
        put("Waiting for you", conversation_item(app, c, true));
    }
    for c in found.iter().filter(|c| !c.needs_you()) {
        let days = clock.days_ago(c.updated);
        put(era(days), conversation_item(app, c, days != 1));
    }
    let list: Element<Msg> = if groups.is_empty() {
        let words = if app.loading {
            "Reading your conversations…"
        } else if searching {
            "No conversation has those words."
        } else {
            "What you ask is kept here."
        };
        container(text(words).size(12.5).role(Role::Text3).wrap().line_height(1.4))
            .padding([10.0, 12.0])
            .width(Fill)
            .height(Fill)
            .into()
    } else {
        let sections = groups
            .into_iter()
            .map(|(name, items)| {
                column![
                    container(text(name).mono().size(10.5).letter_spacing(1.2).caps().role(Role::Text3))
                        .padding([10.0, 10.0, 4.0, 10.0]),
                    column_of(items).spacing(1.0).width(Fill)
                ]
                .width(Fill)
                .key(name)
                .into()
            })
            .collect();
        scroll(column_of(sections).padding([0.0, 6.0, 10.0, 6.0]).width(Fill)).height(Fill).into()
    };
    let mut parts: Vec<Element<Msg>> = vec![brand(app)];
    if !recent.is_empty() {
        parts.push(
            container(
                search_field(&app.conversation_search)
                    .placeholder("Search")
                    .on_change(Msg::ConversationSearch)
                    .width(Fill)
                    .id("conversation-search"),
            )
            .padding([0.0, 10.0, 4.0, 10.0])
            .width(Fill)
            .into(),
        );
    }
    parts.push(list);
    parts.push(divider().edge(Edge::Line).into());
    parts.push(foot(app));
    column_of(parts).width(Fill).height(Fill).into()
}

/// The sidebar's foot: a download while there is one, and the settings.
fn foot(app: &Tasuke) -> Element<Msg> {
    let on = !matches!(app.page, Page::Conversation(_));
    let mut settings = sidebar_item(Icon::SlidersHorizontal, "Settings", on).on_press(Msg::Show(Page::Models));
    if app.voice.daemon_running && app.voice.voice_state != "Idle" {
        settings = settings.detail(app.voice.voice_state.to_lowercase());
    }
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(d) = &app.models.download {
        let name = app.models.catalog.get(&d.id).map_or_else(|| d.id.0.clone(), |e| e.name.clone());
        let words = if d.progress.paused { "Paused" } else { "Downloading" };
        parts.push(
            Element::from(crate::widgets::tap::tap(
                column![
                    text(format!("{words} {name}")).size(12.0).role(Role::Text2),
                    progress(d.progress.fraction()).width(Fill)
                ]
                .spacing(6.0)
                .padding([8.0, 10.0])
                .width(Fill),
                Msg::Show(Page::Models),
            ))
            .width(Fill),
        );
    }
    parts.push(settings.into());
    container(column_of(parts).spacing(2.0).width(Fill)).padding(6.0).width(Fill).into()
}

/// How far an icon beside wrapped text comes down to sit on its first
/// line (text set at a reading line height has room above it).
const LEAD: f64 = 3.0;

/// An icon (or a small element) put level with the first line of wrapped
/// text beside it, in a row aligned to the top.
pub(crate) fn lead(e: impl Into<Element<Msg>>) -> Element<Msg> {
    container(e).padding([LEAD, 0.0, 0.0, 0.0]).into()
}
