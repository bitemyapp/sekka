//! A transcript's steps: thinking, one line per call (opening to what it
//! printed), runs of looking folded into one line, the approval card, a
//! screenshot's thumbnail, notices and errors. Each is a [`Strand`]: what
//! it says, and the knot that stands for it in the margin.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Cursor;
use aizome_kit::widgets::layout::column as column_of;
use aizome_kit::{column, row};

use crate::agent::{Decision, Kind, Level};
use crate::app::{ConvId, Conversation, Msg, Tasuke};
use crate::approval::Gate;
use crate::diff;
use crate::fold::Run;
use crate::thumb::{self, Thumb};
use crate::transcript::{Body, Reasoning, Tool, ToolState};
use crate::widgets::prose::prose;
use crate::widgets::tap::tap;
use crate::widgets::thread::Knot;

/// A step's line: its height, which is also its target's.
pub const LINE: f64 = 26.0;
/// How far a step of an opened run comes in.
const NESTED: f64 = 14.0;
/// The most lines of output shown: the head and the tail.
const HEAD: usize = 40;
const TAIL: usize = 20;

/// One row of a turn: its knot in the margin, where that knot sits, and
/// what's beside it.
pub struct Strand {
    pub knot: Knot,
    pub at: f64,
    pub body: Element<Msg>,
}

impl Strand {
    /// A row whose first line is a step's.
    fn step(knot: Knot, body: impl Into<Element<Msg>>) -> Strand {
        Strand { knot, at: LINE / 2.0, body: body.into() }
    }

    fn nested(self) -> Strand {
        Strand { body: container(self.body).padding([0.0, 0.0, 0.0, NESTED]).width(Fill).into(), ..self }
    }
}

/// Whether it's open, at a line's end. It points down at what it would
/// show; a chevron to the right is for a page one goes to.
fn fold_sign(open: bool) -> Element<Msg> {
    icon(if open { Icon::ChevronUp } else { Icon::ChevronDown }).size(13.0).role(Role::Text3).into()
}

/// A line that opens and closes.
fn opener(line: impl Into<Element<Msg>>, conv: ConvId, key: u64) -> Element<Msg> {
    Element::from(tap(line, Msg::Toggle(conv, key)).bleed(6.0)).width(Fill)
}

pub fn reasoning(c: &Conversation, key: u64, r: &Reasoning) -> Strand {
    let open = c.open.contains(&key);
    let words = match r.seconds() {
        Some(s) => format!("Thought for {s} s"),
        None => "Thinking…".to_owned(),
    };
    // Its first words, while it's closed: what it was about.
    let gist = r.text.split_whitespace().take(24).collect::<Vec<_>>().join(" ");
    let line = row![
        text(words).size(12.5).role(Role::Text3),
        text(if open { String::new() } else { gist }).size(12.5).italic().role(Role::Faint).width(Fill),
        fold_sign(open),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .height(LINE)
    .width(Fill);
    let head = opener(line, c.id, key);
    if !open {
        return Strand::step(Knot::Small, head);
    }
    let body = container(
        prose([(Span::new(r.text.trim().to_owned()).italic(), None)])
            .font(FontSpec::ui(13.0))
            .role(Role::Text2)
            .line_height(1.5),
    )
    .padding([2.0, 24.0, 8.0, 0.0])
    .width(Fill);
    Strand::step(Knot::Small, column![head, body].width(Fill))
}

/// A policy's reason as the end of a sentence: "It deletes files" reads
/// "it deletes files" after "Why it asks:" (but "SSH keys" stays).
fn clause(reason: &str) -> String {
    let r = reason.trim().trim_end_matches('.');
    let mut chars = r.chars();
    match (chars.next(), chars.next()) {
        (Some(a), Some(b)) if a.is_uppercase() && b.is_lowercase() => {
            a.to_lowercase().chain(r[a.len_utf8()..].chars()).collect()
        }
        _ => r.to_owned(),
    }
}

/// A call's state as its knot; its line says the same in words.
fn state_knot(s: &ToolState) -> Knot {
    match s {
        ToolState::Waiting | ToolState::Running => Knot::Running,
        ToolState::Done { .. } => Knot::Done,
        ToolState::Failed { .. } | ToolState::TimedOut => Knot::Failed,
        ToolState::Denied | ToolState::Stopped => Knot::Unrun,
        ToolState::Refused { .. } => Knot::Warning,
    }
}

/// The line's verb: the tool's own ("Running", "Ran"), unless the call
/// never ran, which the verb says rather than contradicts.
fn verb(s: &ToolState, doing: &'static str, done: &'static str) -> &'static str {
    match s {
        s if s.is_open() => doing,
        ToolState::Refused { .. } => "Refused",
        ToolState::Denied => "Didn't run",
        ToolState::Stopped => "Stopped",
        _ => done,
    }
}

/// What the line says after the target, when it's worth saying.
fn state_note(s: &ToolState) -> String {
    match s {
        ToolState::Done { .. } | ToolState::Refused { .. } | ToolState::Denied | ToolState::Stopped => String::new(),
        ToolState::Failed { exit: Some(code) } => format!("exit {code}"),
        other => other.words(),
    }
}

/// A call's output, its middle left out when long.
fn output_text(t: &Tool) -> String {
    let Some(o) = &t.output else { return String::new() };
    let lines: Vec<&str> = o.text.lines().collect();
    let mut s = if lines.len() > HEAD + TAIL {
        let left = lines.len() - HEAD - TAIL;
        format!("{}\n… {left} more lines …\n{}", lines[..HEAD].join("\n"), lines[lines.len() - TAIL..].join("\n"))
    } else {
        o.text.trim_end().to_owned()
    };
    if o.truncated {
        s.push_str("\n… (the agent kept only the start and end of this output)");
    }
    s
}

/// A quiet sentence under a step.
fn aside(words: String, role: Role) -> Element<Msg> {
    text(words).size(12.5).role(role).wrap().line_height(1.45).into()
}

/// What a call printed, and why it was run, under its line.
fn details(t: &Tool) -> Element<Msg> {
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(p) = &t.described.purpose {
        parts.push(aside(p.clone(), Role::Text2));
    }
    if t.call.name == "invalid"
        && let Some(e) = t.call.args.get("error").and_then(serde_json::Value::as_str)
    {
        parts.push(aside(format!("The model asked for this in a way Tasuke couldn't read: {e}"), Role::Text3));
    }
    match &t.described.kind {
        Kind::FileChange { path, diff } if t.gate.is_some() => {
            parts.push(text(path.clone()).mono().size(12.0).role(Role::Text2).into());
            parts.push(diff_box(diff));
        }
        _ if t.gate.is_some() || t.described.code && t.described.target.contains('\n') => {
            parts.push(code_box(&t.described.target));
        }
        _ => {}
    }
    if let ToolState::Refused { reason } = &t.state {
        parts.push(aside(format!("Tasuke never runs this: {reason}."), Role::Warning));
    }
    let out = output_text(t);
    if !out.is_empty() {
        parts.push(output_box(&out));
    } else if matches!(t.state, ToolState::Done { .. }) {
        parts.push(aside("It printed nothing.".to_owned(), Role::Text3));
    }
    container(column_of(parts).spacing(8.0).width(Fill)).padding([2.0, 0.0, 10.0, 0.0]).width(Fill).into()
}

fn code_box(s: &str) -> Element<Msg> {
    container(prose([(Span::new(s.to_owned()), None)]).font(FontSpec::mono(12.5)).role(Role::Text).line_height(1.5))
        .padding([9.0, 12.0])
        .fill(Tone::Sunk)
        .border(Edge::Line)
        .width(Fill)
        .into()
}

/// What a step did it to, in one line.
fn target(t: &Tool) -> Element<Msg> {
    let line = t.described.target.lines().next().unwrap_or("").to_owned();
    if t.described.code {
        text(line).mono().size(12.0).role(Role::Text3).width(Fill).into()
    } else {
        text(line).size(12.5).role(Role::Text3).width(Fill).into()
    }
}

/// A line that opens to its details.
fn step(c: &Conversation, key: u64, t: &Tool) -> Strand {
    let open = c.open.contains(&key);
    // A look that exited non-zero still answered: quietly, not in red.
    let answered = t.looks && matches!(t.state, ToolState::Failed { exit: Some(_) });
    let knot = if answered { Knot::Done } else { state_knot(&t.state) };
    let d = &t.described;
    let line = row![
        text(verb(&t.state, d.doing, d.done)).size(12.5).weight(550.0).role(Role::Text2),
        target(t),
        text(state_note(&t.state)).mono().size(11.5).role(if t.state.is_failure() && !answered {
            Role::Danger
        } else {
            Role::Text3
        }),
        fold_sign(open),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .height(LINE)
    .width(Fill);
    let head = opener(line, c.id, key);
    if open { Strand::step(knot, column![head, details(t)].width(Fill)) } else { Strand::step(knot, head) }
}

pub fn tool(app: &Tasuke, c: &Conversation, key: u64, t: &Tool) -> Strand {
    match &t.gate {
        Some(Gate::Pending { reason, root }) => ask(c, t, reason, *root),
        Some(g) => answered(c, key, t, g),
        None if t.call.name == "screenshot" => screenshot(app, c, key, t),
        None => step(c, key, t),
    }
}

/// A run of looking, "Looked at 6 things": its line, and when it's open,
/// each thing it looked at, tied into the same thread.
pub fn looked(c: &Conversation, run: &Run) -> Vec<(u64, Strand)> {
    let items = &c.transcript.items;
    let h = run.headline(items);
    // Its own key: its first item has one too, and opens by itself.
    let key = run.key | 1 << 63;
    let open = c.open.contains(&key);
    let knot = if h.open {
        Knot::Running
    } else if h.failed > 0 {
        Knot::Warning
    } else {
        Knot::Done
    };
    let mut words = h.words();
    if h.failed > 0 && !h.open {
        words.push_str(&format!(" · {} didn't finish", h.failed));
    }
    let line = row![
        text(words).size(12.5).weight(550.0).role(Role::Text2),
        text(if open { String::new() } else { h.summary() }).mono().size(12.0).role(Role::Text3).width(Fill),
        fold_sign(open),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .height(LINE)
    .width(Fill);
    let mut strands = vec![(key, Strand::step(knot, opener(line, c.id, key)))];
    if open {
        strands.extend(run.items.iter().filter_map(|&i| {
            let item = &items[i];
            let strand = match &item.body {
                Body::Tool(t) => step(c, item.id, t),
                Body::Reasoning(r) => reasoning(c, item.id, r),
                _ => return None,
            };
            Some((item.id, strand.nested()))
        }));
    }
    strands
}

/// A diff, its lines coloured by what they do.
fn diff_box(d: &str) -> Element<Msg> {
    let mut spans = Vec::new();
    for (i, l) in d.lines().enumerate() {
        if i > 0 {
            spans.push((Span::new("\n"), None));
        }
        let role = match diff::kind(l) {
            diff::Line::Added => Role::Success,
            diff::Line::Removed => Role::Danger,
            diff::Line::Note => Role::Cyan,
            diff::Line::Same => Role::Text2,
        };
        spans.push((Span::new(l.to_owned()).role(role), None));
    }
    container(prose(spans).font(FontSpec::mono(12.5)).line_height(1.45))
        .padding([9.0, 12.0])
        .fill(Tone::Sunk)
        .border(Edge::Line)
        .width(Fill)
        .into()
}

/// A question for the person, as a small window of its own: its tab in the
/// focus colour says what it asks, then why the model wants it, the exact
/// command (or change), why it has to ask, and Run or Don't run. Neither
/// is the default, so no key answers it by accident.
fn ask(c: &Conversation, t: &Tool, reason: &str, root: bool) -> Strand {
    let d = &t.described;
    let root = root || matches!(d.kind, Kind::RootCommand);
    let (glyph, question) = match (&d.kind, root) {
        (Kind::FileChange { .. }, _) => (Icon::Pencil, "Change this file?"),
        (_, true) => (Icon::Lock, "Run this as administrator?"),
        (Kind::Desktop, _) => (Icon::MousePointer, "Use the desktop?"),
        _ => (Icon::Terminal, "Run this command?"),
    };
    let tab = container(
        row![
            icon(glyph).size(13.0).role(Role::OnFocus),
            text(question).size(12.5).weight(650.0).condensed().role(Role::OnFocus)
        ]
        .spacing(7.0)
        .align(Align::Center),
    )
    .padding([4.0, 12.0, 4.0, 10.0])
    .fill(Tone::Focus);
    let mut parts: Vec<Element<Msg>> = Vec::new();
    if let Some(p) = &d.purpose {
        parts.push(
            prose([(Span::new(p.clone()).weight(550.0), None)]).font(FontSpec::ui(14.5)).line_height(1.45).into(),
        );
    }
    match &d.kind {
        Kind::FileChange { path, diff } => {
            parts.push(text(path.clone()).mono().size(12.0).role(Role::Text2).into());
            parts.push(diff_box(diff));
        }
        _ => parts.push(code_box(&d.target)),
    }
    let mut why = format!("It asks because {}.", clause(reason));
    if root {
        why.push_str(" You'll be asked for your password.");
    }
    parts.push(aside(why, Role::Text2));
    let run = if root { "Run as administrator" } else { "Run" };
    let (id, call) = (c.id, t.call_id.clone());
    parts.push(
        row![
            button(run).icon(Icon::Play).on_press(Msg::Decide(id, call.clone(), Decision::Allow)),
            button("Don't run").icon(Icon::X).on_press(Msg::Decide(id, call, Decision::Deny { note: None })),
        ]
        .spacing(8.0)
        .padding([4.0, 0.0, 0.0, 0.0])
        .into(),
    );
    let window = container(column_of(parts).spacing(12.0).width(Fill))
        .padding([16.0, 16.0, 16.0, 16.0])
        .fill(Tone::Raised)
        .border(Edge::Focus)
        .width(Fill);
    Strand { knot: Knot::You, at: 12.0, body: column![row![tab, spacer()].width(Fill), window].width(Fill).into() }
}

/// A question once it's answered: one step among the others that says what
/// was decided and what came of it, and opens to the command itself.
fn answered(c: &Conversation, key: u64, t: &Tool, g: &Gate) -> Strand {
    let root = matches!(t.described.kind, Kind::RootCommand) || matches!(g, Gate::Sent { root: true });
    let open = c.open.contains(&key);
    let (knot, words) = decision_words(g, &t.state, root);
    let role = if knot == Knot::Failed { Role::Danger } else { Role::Text2 };
    let line = row![
        text(words).size(12.5).weight(550.0).role(role),
        if open { space(0.0).width(Fill) } else { target(t) },
        fold_sign(open),
    ]
    .spacing(10.0)
    .align(Align::Center)
    .height(LINE)
    .width(Fill);
    let head = opener(line, c.id, key);
    if open { Strand::step(knot, column![head, details(t)].width(Fill)) } else { Strand::step(knot, head) }
}

/// What was decided, and what came of it.
fn decision_words(g: &Gate, s: &ToolState, root: bool) -> (Knot, String) {
    match (g, s) {
        (Gate::Sent { root: true }, _) => {
            (Knot::Running, "You chose Run as administrator · waiting for your password…".into())
        }
        (Gate::Sent { .. }, _) => (Knot::Running, "You chose Run · starting…".into()),
        (Gate::Allowed, ToolState::Running) => (Knot::Running, "You chose Run · running…".into()),
        (Gate::Allowed, ToolState::Done { .. }) => {
            (Knot::Done, format!("You chose {} · done", if root { "Run as administrator" } else { "Run" }))
        }
        (Gate::Allowed, ToolState::Failed { exit: Some(code) }) => {
            (Knot::Failed, format!("You chose Run · it failed (exit {code})"))
        }
        (Gate::Allowed, ToolState::TimedOut) => {
            (Knot::Failed, "You chose Run · it took too long and was stopped".into())
        }
        (Gate::Allowed, _) => (Knot::Done, "You chose Run".into()),
        (Gate::Denied { .. }, _) => (Knot::Unrun, "You chose Don't run · nothing was changed".into()),
        (Gate::Withdrawn, _) => (Knot::Unrun, "The turn ended before you answered · not run".into()),
        (Gate::Pending { .. }, _) => (Knot::You, "Waiting for you".into()),
    }
}

/// A screenshot the agent took: its line, and the picture small.
fn screenshot(app: &Tasuke, c: &Conversation, key: u64, t: &Tool) -> Strand {
    let head = step(c, key, t);
    let Some(path) = t.output.as_ref().and_then(|o| o.image.clone()) else { return head };
    let w = f64::from(thumb::WIDTH);
    let picture: Element<Msg> = match app.thumb(&path) {
        Some(Thumb::Ready(img)) => {
            let size = img.size();
            let framed =
                container(image(img.clone()).width(size.width).height(size.height)).border(Edge::Line2).padding(1.0);
            mouse_area(framed)
                .on_press(Msg::OpenLink(format!("file://{}", path.display())))
                .cursor(Cursor::Pointer)
                .tooltip("Open the screenshot")
                .into()
        }
        Some(Thumb::Missing(why)) => text(why.clone()).size(12.0).role(Role::Text3).into(),
        _ => container(text("Loading the picture…").size(12.0).role(Role::Text3))
            .center()
            .width(w)
            .height(w * 9.0 / 16.0)
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .into(),
    };
    Strand { body: column![head.body, container(picture).padding([4.0, 0.0, 8.0, 0.0])].width(Fill).into(), ..head }
}

/// How a notice stands: still going on (the turn waits on it), over, or
/// over and followed by an error (what it was doing didn't work).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeNow {
    Going,
    Over,
    Failed,
}

/// "Starting the model server…" while it's going on, and "Started the
/// model server" once the turn has moved on; the agent says the first.
pub fn progress_words(words: &str, now: NoticeNow) -> Option<String> {
    let doing = words.strip_suffix('…')?;
    match now {
        NoticeNow::Over => doing.strip_prefix("Starting ").map(|rest| format!("Started {rest}")),
        _ => Some(words.to_owned()),
    }
}

pub fn notice(level: Level, words: &str, now: NoticeNow) -> Strand {
    let (mut knot, mut role) = match level {
        Level::Info => (Knot::Small, Role::Text3),
        Level::Warning => (Knot::Warning, Role::Text2),
        Level::Error => (Knot::Failed, Role::Text2),
    };
    let mut shown = words.to_owned();
    // Something under way the turn waits on (the server starting): it says
    // so as it happens, and that it happened.
    if let Some(p) = progress_words(words, now) {
        shown = p;
        (knot, role) = match now {
            NoticeNow::Going => (Knot::Running, Role::Text2),
            NoticeNow::Over => (Knot::Done, Role::Text3),
            NoticeNow::Failed => (knot, role),
        };
    }
    Strand::step(
        knot,
        container(text(shown).size(12.5).role(role).wrap().line_height(1.45)).padding([1.0, 0.0, 4.0, 0.0]).width(Fill),
    )
}

/// An error as a headline and its detail: the agent's "the model server
/// can't be reached: connection refused" reads "The model server can't be
/// reached", then "Connection refused" quietly under it.
pub fn error_parts(words: &str) -> (String, Option<String>) {
    let cap = |s: &str| {
        let mut c = s.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    };
    match words.split_once(": ") {
        Some((head, detail)) if head.chars().count() <= 70 && !detail.trim().is_empty() => {
            (cap(head.trim()), Some(cap(detail.trim())))
        }
        _ => (cap(words.trim()), None),
    }
}

pub fn error(conv: ConvId, words: &str, retryable: bool) -> Strand {
    let (head, detail) = error_parts(words);
    let server = head.to_lowercase().contains("model server");
    let mut lines = column![text(head).size(14.5).weight(600.0).role(Role::Danger).wrap().line_height(1.45)]
        .spacing(4.0)
        .width(Fill);
    if let Some(d) = detail {
        lines = lines.push(text(d).mono().size(12.0).role(Role::Text2).wrap().line_height(1.45));
    }
    if server || retryable {
        let mut buttons = aizome_kit::widgets::layout::row(Vec::new()).spacing(8.0).padding([8.0, 0.0, 0.0, 0.0]);
        if retryable {
            buttons = buttons.push(
                button("Retry").icon(Icon::RotateCw).on_press(Msg::Retry(conv)).tooltip("Send your message again"),
            );
        }
        if server {
            buttons = buttons.push(button("Look at the model").on_press(Msg::Show(crate::app::Page::Models)));
        }
        lines = lines.push(buttons);
    }
    Strand { knot: Knot::Failed, at: 15.0, body: lines.into() }
}

/// A command's output in a sunken box, with a button to copy it.
fn output_box(s: &str) -> Element<Msg> {
    let copy = icon_button(Icon::Copy).on_press(Msg::Copy(s.to_owned())).tooltip("Copy the output");
    container(
        row![
            prose([(Span::new(s.to_owned()), None)]).font(FontSpec::mono(12.0)).role(Role::Text2).line_height(1.45),
            copy
        ]
        .spacing(8.0)
        .align(Align::Start)
        .width(Fill),
    )
    .padding([7.0, 4.0, 7.0, 12.0])
    .fill(Tone::Sunk)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_as_a_headline_and_a_detail() {
        assert_eq!(
            error_parts("the model server can't be reached: Connection refused (os error 111)"),
            ("The model server can't be reached".to_owned(), Some("Connection refused (os error 111)".to_owned()))
        );
        assert_eq!(
            error_parts("The model gave an empty answer."),
            ("The model gave an empty answer.".to_owned(), None)
        );
    }

    #[test]
    fn a_notice_of_something_under_way_says_when_it_happened() {
        let w = "Starting the model server…";
        assert_eq!(progress_words(w, NoticeNow::Going).as_deref(), Some(w));
        assert_eq!(progress_words(w, NoticeNow::Over).as_deref(), Some("Started the model server"));
        assert_eq!(progress_words(w, NoticeNow::Failed).as_deref(), Some(w));
        assert_eq!(progress_words("Trimmed older command output to make room.", NoticeNow::Over), None);
    }

    #[test]
    fn a_call_that_never_ran_doesnt_say_it_ran() {
        let line = |s: &ToolState| (verb(s, "Running", "Ran"), state_note(s));
        assert_eq!(line(&ToolState::Running), ("Running", "running".to_owned()));
        assert_eq!(line(&ToolState::Done { exit: Some(0) }), ("Ran", String::new()));
        assert_eq!(line(&ToolState::Refused { reason: "it wipes the home folder".into() }), ("Refused", String::new()));
        assert_eq!(line(&ToolState::Failed { exit: Some(2) }), ("Ran", "exit 2".to_owned()));
        assert_eq!(line(&ToolState::Denied), ("Didn't run", String::new()));
        assert_eq!(line(&ToolState::Stopped), ("Stopped", String::new()));
    }
}
