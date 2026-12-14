//! The system prompt's page of the settings: the words to read and change,
//! the way back to the built-in ones, and what Tasuke adds after them.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};
use tasuke_models::prompt::BUILT_IN;

use super::models::tag;
use super::{fold, heading, note, page, panel, para};
use crate::app::{Msg, Page, Tasuke};
use crate::memory::counted;
use crate::prompt::Act;

/// The editor's height: the prompt scrolls inside it.
const TALL: f64 = 400.0;

pub fn view(app: &Tasuke) -> Element<Msg> {
    let p = &app.prompt;
    let unsaved = p.unsaved();
    let mut parts: Vec<Element<Msg>> = vec![para(
        "What Tasuke is told before every conversation: who it is, and how it goes about things. Change it to suit \
         you; the built-in one is always here to go back to.",
    )];
    if let Some(said) = &p.notice {
        let line = match said {
            Ok(words) => note(Icon::Check, Role::Success, words.clone()),
            Err(words) => note(Icon::TriangleAlert, Role::Warning, words.clone()),
        };
        let mut line = row![line].spacing(12.0).align(Align::Center);
        if p.undo.is_some() {
            line = line.push(button("Undo").compact().on_press(Msg::Prompt(Act::Undo)).id("prompt-undo"));
        }
        parts.push(panel(line.width(Fill)));
    }

    let whose = if p.own.is_some() { tag("Yours", Role::Accent) } else { tag("Built in", Role::Text3) };
    let editor = text_editor(&p.text)
        .mono(false)
        .size(13.5)
        .line_height(1.5)
        .current_line(false)
        .padding(12.0)
        .on_action(|a| Msg::Prompt(Act::Write(a)));
    let editor: Element<Msg> = Element::from(editor).id("prompt-text");
    let editor = container(editor).fill(Tone::Sunk).border(Edge::Line2).width(Fill).height(TALL);

    let blank = unsaved.as_ref().is_some_and(String::is_empty);
    let words = unsaved.as_deref().unwrap_or(p.kept()).split_whitespace().count();
    let said = match (&unsaved, blank) {
        (_, true) => "Write something, or use the built-in one".to_owned(),
        (Some(_), _) => format!("{} · not saved yet", counted(words, "word", "words")),
        (None, _) => counted(words, "word", "words"),
    };
    let mut foot: Vec<Element<Msg>> = vec![text(said).size(12.0).role(Role::Text3).width(Fill).into()];
    if p.own.is_some() {
        foot.push(
            button("Use the built-in one")
                .icon(Icon::RotateCcw)
                .on_press(Msg::Prompt(Act::UseBuiltIn))
                .id("prompt-built-in")
                .into(),
        );
    }
    if unsaved.is_some() {
        foot.push(button("Start over").on_press(Msg::Prompt(Act::StartOver)).id("prompt-start-over").into());
    }
    foot.push(
        button("Save")
            .primary()
            .enabled(unsaved.is_some() && !blank)
            .on_press(Msg::Prompt(Act::Save))
            .id("prompt-save")
            .into(),
    );
    parts.push(
        column![
            row![heading("System prompt"), spacer(), container(whose).padding([0.0, 0.0, 6.0, 0.0])]
                .align(Align::Center)
                .width(Fill),
            editor,
            container(row_of(foot).spacing(8.0).align(Align::Center).width(Fill)).padding([10.0, 0.0, 0.0, 2.0]),
        ]
        .width(Fill)
        .into(),
    );

    let mut more: Vec<Element<Msg>> = vec![
        row![
            note(
                Icon::Info,
                Role::Text3,
                "What Tasuke may do without asking you is set in Permissions, and holds whatever is written here.",
            ),
            button("Permissions").compact().on_press(Msg::Show(Page::Tools)),
        ]
        .spacing(12.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
    ];
    if p.own.is_some() {
        more.extend(unfolding(app, "prompt-default", "The built-in one", || {
            panel(prose(BUILT_IN.to_owned()))
        }));
    }
    if !p.added.is_empty() {
        more.extend(unfolding(app, "prompt-added", "What Tasuke adds after it", || {
            let parts = p.added.iter().map(|(about, words)| {
                column![text(about.clone()).size(12.5).weight(600.0), prose(words.clone())]
                    .spacing(3.0)
                    .width(Fill)
                    .into()
            });
            column![
                para("These follow from your settings, your projects and your notes, and are added by themselves."),
                panel(column_of(parts.collect()).spacing(14.0).width(Fill)),
            ]
            .spacing(8.0)
            .width(Fill)
            .into()
        }));
    }
    parts.push(column_of(more).spacing(12.0).width(Fill).into());
    page("prompt", parts)
}

/// Words of a prompt, to read and to copy from.
fn prose(words: String) -> Element<Msg> {
    text(words).size(12.5).role(Role::Text2).wrap().line_height(1.5).selectable().width(Fill).into()
}

/// A fold's line, and what's under it when it's open.
fn unfolding(
    app: &Tasuke,
    key: &'static str,
    words: &str,
    under: impl FnOnce() -> Element<Msg>,
) -> impl Iterator<Item = Element<Msg>> {
    let open = app.folds.contains(key);
    let line = container(fold(words, open, Msg::Fold(key))).padding([0.0, 8.0]).into();
    [Some(line), open.then(under)].into_iter().flatten()
}
