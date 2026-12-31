//! The persistent pending-changes bar and the Review & Apply sheet.
//!
//! Any staged declarative system edit across Discover, Installed, or Desktops
//! raises a single bottom bar showing how many changes are waiting, with
//! **Discard** and **Review & Apply…**. Opening the sheet lets the user inspect
//! a plain-language summary (with per-item **Undo**) and the exact lossless
//! Nix configuration diff before requesting administrator authentication once.
use aizome_kit::prelude::*;
use aizome_kit::{column, row};

use super::widgets::adapt;
use super::{banner, empty, group, item_row, pending, tag};
use crate::app::{Msg, ReviewSheet, Yukimi};
use crate::draft::{DiffLineKind, FileDiff, ReviewEntry, ReviewGroup};

/// Persistent bottom bar rendered above the status line whenever the draft is
/// non-empty.
pub fn draft_bar(app: &Yukimi) -> Option<Element<Msg>> {
    if !app.has_draft() {
        return None;
    }
    let count = app.draft.count(&app.model);
    let problems = app.blocking_choice_problems();
    let cannot = app.model.cannot_change_system();
    let blocking = cannot.or_else(|| problems.into_iter().next().map(|p| format!("{p}.")));

    let (lead_icon, icon_role, detail_text, detail_role) = match blocking {
        Some(why) => (Icon::TriangleAlert, Role::Warning, why, Role::Warning),
        None => (Icon::Layers, Role::Accent, app.draft.bar_summary(&app.model), Role::Text2),
    };
    let headline = format!("{count} pending {}", if count == 1 { "change" } else { "changes" });
    let left = row![
        icon(lead_icon).size(16.0).role(icon_role),
        column![text(headline).size(13.0).weight(650.0), text(detail_text).size(12.0).role(detail_role).wrap(),]
            .spacing(1.0)
            .width(Fill),
    ]
    .spacing(10.0)
    .width(Fill);

    let actions: Vec<Element<Msg>> = vec![
        button("Discard").icon(Icon::Undo2).on_press(Msg::DiscardDraft).tooltip("Discard all pending changes").into(),
        button("Review & Apply…")
            .primary()
            .icon(Icon::FileCode)
            .on_press(Msg::OpenReview)
            .tooltip("Review pending changes and preview the Nix configuration diff before applying")
            .into(),
    ];

    Some(
        container(adapt(left.into(), actions, 8.0, 240.0))
            .fill(Tone::Raised)
            .edges(Edge::Line, Sides::TOP)
            .padding([10.0, 16.0])
            .width(Fill)
            .into(),
    )
}

fn summary_section(title: &str, entries: &[&ReviewEntry]) -> Option<Element<Msg>> {
    if entries.is_empty() {
        return None;
    }
    let rows = entries
        .iter()
        .map(|entry| {
            item_row(
                None,
                text(entry.title.clone()).weight(600.0).into(),
                Some(text(entry.detail.clone()).size(12.0).role(Role::Text3).wrap().into()),
                vec![
                    tag(entry.tag_label, entry.tag_role),
                    button("Undo")
                        .plain()
                        .compact()
                        .icon(Icon::Undo2)
                        .on_press(Msg::UndoDraft(entry.undo.clone()))
                        .tooltip(format!("Undo {}", entry.title))
                        .into(),
                ],
            )
        })
        .collect();
    Some(group(title, None, None, rows))
}

fn summary_view(entries: &[ReviewEntry]) -> Element<Msg> {
    let mut content = column(Vec::new()).spacing(16.0).width(Fill);
    let installing: Vec<&ReviewEntry> = entries.iter().filter(|e| e.group == ReviewGroup::Installing).collect();
    let removing: Vec<&ReviewEntry> = entries.iter().filter(|e| e.group == ReviewGroup::Removing).collect();
    let desktops: Vec<&ReviewEntry> = entries.iter().filter(|e| e.group == ReviewGroup::Desktops).collect();
    if let Some(section) = summary_section("Installing", &installing) {
        content = content.push(section);
    }
    if let Some(section) = summary_section("Removing", &removing) {
        content = content.push(section);
    }
    if let Some(section) = summary_section("Desktops and login", &desktops) {
        content = content.push(section);
    }
    let note = if !desktops.is_empty() {
        "Yukimi writes these changes and builds your system once, after an administrator password. A change the \
         running system can't take now, such as another login screen, waits for a restart. The version you have now \
         stays in History."
    } else {
        "Yukimi writes these changes and builds your system once, after an administrator password. If the build \
         fails, every file it touched is put back. The version you have now stays in History."
    };
    content.push(text(note).size(12.0).role(Role::Text3).wrap()).into()
}

fn file_diff_card(file: &FileDiff) -> Element<Msg> {
    let mut head = row![
        icon(Icon::FileCode).size(14.0).role(Role::Text3),
        text(file.path.clone()).mono().size(12.0).weight(650.0),
        spacer(),
    ]
    .spacing(8.0)
    .width(Fill);
    if file.is_new {
        head = head.push(tag("new file", Role::Accent));
    }
    if file.added > 0 {
        head = head.push(tag(&format!("+{}", file.added), Role::Success));
    }
    if file.removed > 0 {
        head = head.push(tag(&format!("−{}", file.removed), Role::Danger));
    }

    let mut lines = column(Vec::new()).spacing(2.0).width(Fill);
    for (hunk_idx, hunk) in file.hunks.iter().enumerate() {
        if hunk_idx > 0 {
            lines = lines.push(divider().edge(Edge::Line));
        }
        lines = lines.push(text(hunk.header.clone()).mono().size(10.5).role(Role::Text3));
        for line in &hunk.lines {
            let (prefix, role) = match line.kind {
                DiffLineKind::Context => (' ', Role::Text2),
                DiffLineKind::Added => ('+', Role::Success),
                DiffLineKind::Removed => ('-', Role::Danger),
            };
            lines = lines.push(text(format!("{prefix}{}", line.text)).mono().size(11.0).role(role).wrap().selectable());
        }
    }
    let well = container(lines).fill(Tone::Sunk).border(Edge::Line).padding([8.0, 10.0]).width(Fill);
    column![head, well].spacing(6.0).width(Fill).into()
}

fn diff_view(review: &ReviewSheet) -> Element<Msg> {
    match &review.diff {
        None => super::list(vec![pending("Preparing configuration diff…")]),
        Some(Err(why)) => super::list(vec![empty(&format!("Could not prepare configuration diff: {why}"))]),
        Some(Ok(files)) if files.is_empty() => super::list(vec![empty("No configuration file changes.")]),
        Some(Ok(files)) => column(files.iter().map(file_diff_card).collect()).spacing(14.0).width(Fill).into(),
    }
}

/// The Review & Apply modal sheet.
pub fn sheet(app: &Yukimi, review: &ReviewSheet) -> Element<Msg> {
    let entries = app.draft.entries(&app.model);
    let count = entries.len();
    let problems = app.blocking_choice_problems();
    let already: Vec<String> = app.choice_problems().into_iter().filter(|p| !problems.contains(p)).collect();
    let cannot = app.model.cannot_change_system();
    let diff_error = review.diff.as_ref().and_then(|r| r.as_ref().err()).cloned();
    let has_diff_files = matches!(&review.diff, Some(Ok(files)) if !files.is_empty());

    let mut summary_tab = button("Summary").on_press(Msg::ReviewTab(false));
    let mut diff_tab = button("Configuration diff").on_press(Msg::ReviewTab(true));
    if review.diff_tab {
        diff_tab = diff_tab.primary();
    } else {
        summary_tab = summary_tab.primary();
    }
    let mut tabs = row![summary_tab, diff_tab, spacer()].spacing(8.0).width(Fill);
    if review.diff_tab && has_diff_files {
        tabs = tabs.push(button("Copy Diff").compact().icon(Icon::Copy).on_press(Msg::CopyDiff));
    }

    let subtitle = format!(
        "{count} pending {} · 1 system rebuild, after an administrator password.",
        if count == 1 { "change" } else { "changes" }
    );
    let mut content = column![
        text("Review changes").size(18.0).weight(700.0),
        text(subtitle).size(12.0).role(Role::Text2).wrap(),
        tabs,
    ]
    .spacing(12.0)
    .width(Fill);

    if let Some(why) = &cannot {
        content = content.push(banner(Icon::TriangleAlert, Role::Warning, why.clone()));
    }
    for problem in &problems {
        content = content.push(banner(Icon::TriangleAlert, Role::Warning, format!("{problem}.")));
    }
    for problem in &already {
        content = content.push(banner(
            Icon::TriangleAlert,
            Role::Warning,
            format!("{problem}, in the configuration already. If that stops the build, every file is put back."),
        ));
    }
    // What can't be changed says why first; a diff of it would only fail.
    if let Some(why) = diff_error.as_ref().filter(|_| cannot.is_none()) {
        content = content.push(banner(
            Icon::TriangleAlert,
            Role::Danger,
            format!("Yukimi cannot edit this configuration automatically: {why}"),
        ));
    }

    let body = if review.diff_tab { diff_view(review) } else { summary_view(&entries) };
    content = content.push(scroll(body).key((review.diff_tab, review.revision)).width(Fill).height(Fill));

    let can_apply = count > 0 && cannot.is_none() && problems.is_empty() && matches!(&review.diff, Some(Ok(_)));
    content = content.push(divider().edge(Edge::Line));
    content = content.push(
        row![
            button("Discard All").icon(Icon::Undo2).on_press(Msg::DiscardDraft),
            spacer(),
            button("Cancel").cancel().on_press(Msg::CloseSheet(review.sheet)),
            button("Apply").primary().default().icon(Icon::Check).on_press_maybe(can_apply.then_some(Msg::ApplyDraft)),
        ]
        .spacing(8.0)
        .width(Fill),
    );
    container(content).padding(20.0).width(700.0).height(540.0).into()
}
