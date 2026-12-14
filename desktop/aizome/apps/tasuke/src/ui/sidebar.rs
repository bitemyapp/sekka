//! Active threads stay visible across projects. Only conversation activity
//! orders the groups. Opening a thread changes the project picker's MRU.
use std::collections::HashMap;
use std::path::Path;

use aizome_kit::element::MsgFn;
use aizome_kit::hash::PaintHasher;
use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::PointerButton;
use aizome_kit::widget::{Event, EventCx, Focusable, PaintCx, SemanticAction, SemanticRole, Semantics, Status, Widget};
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use crate::app::{ConvId, Conversation, MachineEntry, Msg, Page, ProjectItem, Tasuke};

/// Whether a conversation matches every search word (title, project, or user turns).
fn matches(app: &Tasuke, c: &Conversation, words: &str) -> bool {
    use crate::transcript::Body;
    let has = |text: &str, word: &str| text.to_lowercase().contains(word);
    words.to_lowercase().split_whitespace().all(|word| {
        has(&c.title, word)
            || c.project.as_deref().is_some_and(|p| has(&format!("@{p}"), word) || has(app.project_name(p), word))
            || c.transcript.items.iter().any(|i| matches!(&i.body, Body::User { text, .. } if has(text, word)))
    })
}

pub(super) fn conversations(app: &Tasuke, current: Option<ConvId>) -> Element<Msg> {
    let mut waiting = Vec::new();
    let mut working = Vec::new();
    let mut groups: Vec<(String, Vec<&Conversation>)> = Vec::new();
    let mut indices: HashMap<String, usize> = HashMap::new();
    let mut unassigned = Vec::new();
    let searching = !app.conversation_search.trim().is_empty();
    for c in app.recent().into_iter().filter(|c| !searching || matches(app, c, &app.conversation_search)) {
        if c.needs_you() {
            waiting.push(c);
        } else if c.is_busy() {
            working.push(c);
        } else if let Some(r) = &c.remote {
            let key = format!("machine:{}", r.machine);
            let i = *indices.entry(key.clone()).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push(c);
        } else if let Some(key) = c.project.as_deref() {
            let i = *indices.entry(key.to_owned()).or_insert_with(|| {
                groups.push((key.to_owned(), Vec::new()));
                groups.len() - 1
            });
            groups[i].1.push(c);
        } else {
            unassigned.push(c);
        }
    }
    if !unassigned.is_empty() {
        groups.push((String::new(), unassigned));
    }
    let mut list = Vec::new();
    if let Some(error) = &app.sidebar_error {
        list.push(text(error.clone()).size(11.5).role(Role::Warning).wrap().into());
    }
    let projects: HashMap<_, _> = app.projects.iter().map(|p| (p.id.as_str(), p)).collect();
    let add_rows = |list: &mut Vec<Element<Msg>>, threads: Vec<&Conversation>| {
        for c in threads {
            let project = (!c.is_remote()).then(|| c.project.as_deref().and_then(|id| projects.get(id).copied())).flatten();
            list.push(thread(app, c, project, current == Some(c.id)).key(c.id.0));
        }
    };
    for (label, threads) in [("Waiting for you", waiting), ("Working", working)] {
        if !threads.is_empty() {
            list.push(aizome_kit::caption(label).key(label));
            add_rows(&mut list, threads);
        }
    }
    if !groups.is_empty() && !list.is_empty() {
        list.push(container(divider().edge(Edge::Line)).padding([6.0, 4.0]).width(Fill).into());
    }
    for (key, threads) in groups {
        let open = searching || !app.collapsed_projects.contains(&key);
        let project = (!key.starts_with("machine:")).then(|| projects.get(key.as_str()).copied()).flatten();
        list.push(group_header(app, &key, project, open, &threads).key(("group", key.clone())));
        if open {
            add_rows(&mut list, threads);
        }
    }
    if list.is_empty() {
        let words = if app.loading {
            "Reading your conversations…"
        } else if searching {
            "No conversation has those words."
        } else {
            "Your conversations will be listed here."
        };
        list.push(
            container(text(words).size(12.0).role(Role::Text3).wrap().line_height(1.4)).padding([8.0, 6.0]).into(),
        );
    }
    scroll(column_of(list).spacing(1.0).padding([0.0, 6.0, 6.0, 6.0]).width(Fill))
        .height(Fill)
        .key("thread-list")
        .into()
}

fn group_header(
    app: &Tasuke,
    key: &str,
    project: Option<&ProjectItem>,
    open: bool,
    threads: &[&Conversation],
) -> Element<Msg> {
    let mut plus: Option<(Msg, String)> = None;
    let (name, mut tip, subline): (String, String, Option<(Icon, Role, String)>) =
        if let Some(machine) = key.strip_prefix("machine:") {
            let entry = app.machines.by_name(machine);
            let sub = entry.and_then(MachineEntry::model_display).unwrap_or_else(|| {
                if entry.is_some_and(|m| m.reachable) {
                    "Remote machine".into()
                } else if entry.is_some_and(|m| m.online) {
                    "Unreachable".into()
                } else {
                    "Offline".into()
                }
            });
            let role = if entry.is_some_and(MachineEntry::can_host_chat) { Role::Text3 } else { Role::Warning };
            if entry.is_some_and(MachineEntry::can_host_chat) {
                plus = Some((Msg::NewRemoteConversation(machine.to_owned()), format!("New conversation on {machine}")));
            }
            (machine.to_owned(), format!("{machine} · {sub}"), Some((Icon::Server, role, sub)))
        } else {
            let name = match project {
                Some(p) => p.name.clone(),
                None if key.is_empty() => "No project".into(),
                None => format!("@{key} · unavailable"),
            };
            let mut sub = None;
            let tip = name.clone();
            if let Some(p) = project
                && let Some(first) = p.paths.first()
            {
                let repo = Path::new(&first.path).file_name().and_then(|n| n.to_str()).unwrap_or(&first.path);
                let mut detail = repo.to_owned();
                if let Some(branch) = &first.git_branch {
                    detail.push_str(&format!(" · {branch}"));
                }
                if !first.exists {
                    detail.push_str(" · missing");
                }
                if p.paths.len() > 1 {
                    detail.push_str(&format!(" +{}", p.paths.len() - 1));
                }
                let role = if first.exists { Role::Text3 } else { Role::Warning };
                let glyph = if first.git_branch.is_some() { Icon::GitBranch } else { Icon::FolderGit };
                sub = Some((glyph, role, detail));
            }
            if project.is_some() || key.is_empty() {
                let msg = if key.is_empty() { Msg::NewUnassignedConversation } else { Msg::NewProjectConversation(key.into()) };
                let label = if key.is_empty() {
                    "New conversation without a project".to_owned()
                } else {
                    format!("New conversation in {name}")
                };
                plus = Some((msg, label));
            }
            (name, tip, sub)
        };
    if let Some(p) = project {
        super::projects::append_roots(&mut tip, p);
    }
    let mut lines = vec![text(name).size(12.5).weight(650.0).role(Role::Text2).width(Fill).into()];
    if let Some((glyph, role, detail)) = subline {
        lines.push(
            row![icon(glyph).size(11.0).role(role), text(detail).size(11.0).role(role).width(Fill)]
                .align(Align::Center)
                .spacing(4.0)
                .width(Fill)
                .into(),
        );
    }
    let mut content = vec![
        icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }).size(13.0).role(Role::Text3).into(),
        column_of(lines).width(Fill).spacing(1.0).into(),
    ];
    if !open && threads.iter().any(|c| c.unseen_reply) {
        content.push(icon(Icon::Dot).role(Role::Accent).size(16.0).into());
    }
    content.push(text(threads.len().to_string()).size(11.0).role(Role::Text3).into());
    let toggle = action(
        row_of(content).align(Align::Center).padding([5.0, 6.0]).spacing(5.0).width(Fill).into(),
        Msg::ToggleProjectGroup(key.to_owned()),
        tip,
        false,
        Some(open),
    )
    .id(format!("group-{key}"))
    .width(Fill);
    let mut header = vec![toggle];
    if let Some((msg, label)) = plus {
        header.push(
            icon_button(Icon::Plus)
                .compact()
                .on_press(msg)
                .id(format!("new-in-{key}"))
                .label(label.clone())
                .tooltip(label)
                .into(),
        );
    }
    row_of(header).align(Align::Center).padding([5.0, 0.0, 0.0, 0.0]).width(Fill).into()
}

fn thread(app: &Tasuke, c: &Conversation, project: Option<&ProjectItem>, selected: bool) -> Element<Msg> {
    if app.renaming == Some(c.id) {
        let mut editor = column![
            text_field(&app.rename_draft)
                .id("rename-session")
                .on_change(Msg::RenameDraft)
                .on_submit(Msg::RenameSave)
                .width(Fill),
            row![button("Save").on_press(Msg::RenameSave), button("Cancel").on_press(Msg::RenameCancel)].spacing(4.0),
        ]
        .spacing(4.0)
        .width(Fill);
        if let Some(error) = &app.rename_error {
            editor = editor.push(text(error.clone()).size(12.0).wrap());
        }
        return editor.into();
    }
    let normal = if selected { Role::OnSelection } else { Role::Text };
    let quiet = if selected { Role::OnSelection } else { Role::Text3 };
    let accent = if selected { Role::OnSelection } else { Role::Accent };
    let mut tip = c.title.clone();
    let mut title = vec![];
    if c.unseen_reply {
        tip.push_str(" · New reply");
    }
    if let Some(r) = &c.remote {
        title.push(icon(Icon::Server).size(12.0).role(accent).into());
        tip.push_str(&format!(" · On {}", r.machine));
    } else if app.is_voice_target(c) {
        title.push(icon(Icon::Mic).size(12.0).role(accent).into());
        tip.push_str(" · Pinned for voice");
    }
    let waits = c.needs_you();
    let working = c.is_busy() && !waits;
    if waits || working {
        let mark_role = if selected {
            Role::OnSelection
        } else if waits {
            Role::Focus
        } else {
            Role::Accent
        };
        title.insert(
            0,
            container(
                canvas(mark_role, |canvas, rect, &role, theme| {
                    canvas.fill_rect(rect, theme.role(role));
                })
                .width(6.0)
                .height(6.0),
            )
            .padding([0.0, 4.0, 0.0, 0.0])
            .into(),
        );
    }
    if waits {
        tip.push_str(" · Waiting for your approval");
    }
    title.push(
        text(c.title.clone())
            .size(13.0)
            .weight(if selected || c.unseen_reply { 600.0 } else { 450.0 })
            .role(normal)
            .width(Fill)
            .into(),
    );
    if c.unseen_reply {
        title.push(icon(Icon::Dot).size(14.0).role(accent).into());
    }
    let mut details = Vec::new();
    if let Some(r) = &c.remote {
        details.push(r.machine.clone());
    }
    if c.is_busy() || c.needs_you() {
        if let Some(p) = project {
            details.push(p.name.clone());
        } else if let Some(key) = &c.project {
            details.push(format!("@{key}"));
        }
    }
    if let Some(choice) = c.latest_model() {
        details.push(app.models.choice_label(choice));
    } else if let Some(model) = c.remote.as_ref().and_then(|r| r.model_label.as_ref()) {
        details.push(model.clone());
    }
    let detail = details.join(" · ");
    let time = app.clock().brief(c.updated);
    if !detail.is_empty() {
        tip.push_str(&format!("\n{detail}"));
    }
    let body = column![
        row_of(title).align(Align::Center).spacing(3.0).width(Fill),
        row![text(detail).size(11.0).role(quiet).width(Fill), text(time).size(11.0).role(quiet)]
            .spacing(6.0)
            .width(Fill)
    ]
    .padding([5.0, 10.0, 5.0, if c.is_busy() || c.needs_you() { 10.0 } else { 24.0 }])
    .spacing(2.0)
    .width(Fill);
    let item =
        action(body.into(), Msg::Show(Page::Conversation(c.id)), tip, selected, None).id(format!("thread-{}", c.id.0));
    if c.is_remote() {
        item.into()
    } else {
        let menu = Menu::new("Conversation")
            .item(MenuItem::new("Rename…", Msg::Rename(c.id)))
            .item(MenuItem::new("Regenerate title", Msg::RegenerateTitle(c.id)));
        context_menu(item, menu).width(Fill).into()
    }
}

// Like the kit's sidebar_item, with a composed two-line child and disclosure semantics.
struct Action {
    message: MsgFn,
    label: String,
    selected: bool,
    expanded: Option<bool>,
}

fn action(body: Element<Msg>, msg: Msg, label: String, selected: bool, expanded: Option<bool>) -> Element<Msg> {
    let widget = Action { message: MsgFn::new(msg), label: label.clone(), selected, expanded };
    tooltip(Element::new(widget, vec![body]).width(Fill), label).width(Fill)
}

impl Widget for Action {
    fn name(&self) -> &'static str {
        "thread-action"
    }
    fn hit(&self) -> bool {
        true
    }
    fn focusable(&self) -> Focusable {
        Focusable::Tab
    }
    fn paint(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        if self.selected {
            cx.canvas.fill_rect(cx.bounds(), t.selection());
        } else if cx.is_hovered() {
            cx.canvas.fill_rect(cx.bounds(), t.hover(t.sunk()));
        }
    }
    fn hash(&self, h: &mut PaintHasher) {
        h.add(&(self.selected, self.expanded));
    }
    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        if matches!(event, Event::PointerDown { button: PointerButton::Left, .. }) {
            cx.emit(&self.message);
            Status::Handled
        } else {
            Status::Ignored
        }
    }
    fn activate(&mut self, cx: &mut EventCx) -> bool {
        cx.emit(&self.message);
        true
    }
    fn semantics(&self) -> Option<Semantics> {
        Some(Semantics {
            role: if self.expanded.is_some() { SemanticRole::Button } else { SemanticRole::Tab },
            label: Some(self.label.clone()),
            selected: self.expanded.is_none().then_some(self.selected),
            expanded: self.expanded,
            actions: vec![SemanticAction::Click],
            ..Default::default()
        })
    }
}
