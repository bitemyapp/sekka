//! A conversation: its first page (a greeting on a piece of cloth, the
//! composer, things to ask) until something is sent, then its transcript
//! with the composer under it.

use std::rc::Rc;

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row, stack};

use super::cards;
use super::projects::selector_trigger;
use super::{READING, cloth};
use crate::app::{ComposerMenu, ConvId, Conversation, ModelState, Msg, Page, ProjectPickerTarget, Tasuke};
use crate::fold::{self, Row};
use crate::markdown::view::{self as md, Look};
use crate::transcript::Body;
use crate::widgets::composer::composer;
use crate::widgets::follow::follow_scroll;
use crate::widgets::prose::prose;
use crate::widgets::tap::tap;

/// Answers' text size.
pub(crate) const ANSWER: f64 = 14.0;
/// The room either side of what's read.
const SIDE: f64 = 32.0;

pub(crate) fn look(role: Role, size: f64) -> Look<Msg> {
    Look { size, open: Rc::new(Msg::OpenLink), copy: Rc::new(Msg::Copy), role }
}

pub fn view(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    if c.is_empty() {
        return home(app, c);
    }
    column![
        container(transcript(app, c)).width(Fill).height(Fill),
        container(composer_bar(app, c, true)).padding([6.0, 0.0, 12.0, 0.0]).width(Fill),
    ]
    .width(Fill)
    .height(Fill)
    .into()
}

// The first page.

/// The cloth's height, and how much of it the composer covers.
const CLOTH: f64 = 196.0;
const OVER: f64 = 34.0;

static SUGGESTIONS: [(Icon, &str); 6] = [
    (Icon::Activity, "Give my computer a check-up"),
    (Icon::HardDrive, "Why is my disk filling up?"),
    (Icon::Volume2, "My sound stopped working"),
    (Icon::ScreenShare, "How do I share my screen?"),
    (Icon::Sun, "Switch to the Day theme"),
    (Icon::CircleQuestionMark, "What's a swap file?"),
];

fn suggestion(id: ConvId, glyph: Icon, words: &'static str) -> Element<Msg> {
    let line = row![icon(glyph).size(15.0).role(Role::Accent), text(words).size(13.5).width(Fill)]
        .spacing(11.0)
        .align(Align::Center)
        .padding([0.0, 12.0])
        .height(34.0)
        .width(Fill);
    Element::from(tap(line, Msg::Suggest(id, words.to_owned())).named(words)).width(Fill).key(words)
}

/// What stands between the person and an answer, and the way past it.
fn model_problem(app: &Tasuke) -> Option<Element<Msg>> {
    let name = &app.chip.name;
    let (words, go) = match app.chip.state {
        ModelState::Missing if name.is_empty() => {
            ("It needs something to think with: your own account, or a model on this computer.".to_owned(), "Choose")
        }
        ModelState::Missing => (format!("{name} isn't downloaded yet."), "Choose a model"),
        ModelState::Failed => (format!("{name} couldn't be loaded last time."), "See why"),
        ModelState::NoAccount(p) => {
            (format!("{name} needs your {} account, which isn't connected.", p.company()), "Connect it")
        }
        _ => return None,
    };
    Some(
        container(
            row![
                icon(Icon::CircleAlert).size(15.0).role(Role::Warning),
                text(words).size(13.0).wrap().line_height(1.4).width(Fill),
                button(go).on_press(Msg::Show(Page::Models)),
            ]
            .spacing(10.0)
            .align(Align::Center)
            .width(Fill),
        )
        .padding([10.0, 12.0])
        .fill(Tone::Chrome)
        .border(Edge::Line2)
        .width(Fill)
        .into(),
    )
}

/// A column as wide as what's read, in the middle of the page.
fn reading(body: impl Into<Element<Msg>>) -> Element<Msg> {
    container(container(body).max_width(READING)).align_x(Align::Center).padding([0.0, SIDE]).width(Fill).into()
}

fn home(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    let clock = app.clock();
    let promise = if c.auto_approve {
        "Ask for something to be done. Safe commands run by themselves; administrator ones still wait for you."
    } else if !c.act {
        "Ask about this computer. It looks around and explains, and changes nothing."
    } else {
        "Ask about this computer, or for something to be done. Nothing changes until you press Run."
    };
    let seal = container(text("助").size(26.0).color(Color::hex(cloth::KAMENOZOKI)))
        .center()
        .width(48.0)
        .height(48.0)
        .fill(Tone::Color(Color::hex(cloth::AI)))
        .border(Edge::Color(Color::hex(cloth::KAMENOZOKI).with_alpha(0.6)));
    let words = row![
        column![
            text(clock.greeting()).size(34.0).weight(720.0).color(Color::hex(cloth::SNOW)),
            text(promise).size(13.5).wrap().line_height(1.45).color(Color::hex(cloth::KAMENOZOKI)).max_width(430.0),
        ]
        .spacing(8.0)
        .width(Fill),
        seal,
    ]
    .spacing(24.0)
    .align(Align::Start)
    .padding([40.0, 0.0, 0.0, 0.0])
    .width(Fill);

    let id = c.id;
    let asks = SUGGESTIONS.chunks(2).map(|pair| {
        row_of(pair.iter().map(|(glyph, words)| suggestion(id, *glyph, words)).collect())
            .spacing(8.0)
            .width(Fill)
            .into()
    });
    let mut below: Vec<Element<Msg>> = Vec::new();
    if let Some(p) = model_problem(app) {
        below.push(container(p).padding([0.0, 0.0, 18.0, 0.0]).width(Fill).into());
    }
    below.push(
        container(text("Things to ask").mono().size(10.5).letter_spacing(1.2).caps().role(Role::Text3))
            .padding([0.0, 12.0, 6.0, 12.0])
            .into(),
    );
    below.extend(asks);
    below.push(container(privacy(app)).padding([22.0, 12.0, 24.0, 12.0]).width(Fill).into());

    let page = stack![
        container(cloth::cloth(clock.weekday())).height(CLOTH).width(Fill),
        column![
            container(reading(words)).height(CLOTH - OVER).width(Fill),
            composer_bar(app, c, false),
            container(reading(column_of(below).width(Fill))).padding([26.0, 0.0, 0.0, 0.0]).width(Fill),
        ]
        .width(Fill),
    ]
    .width(Fill);
    scroll(page).width(Fill).height(Fill).key(("home", id.0)).into()
}

/// Where what's asked goes: nowhere, or to the cloud model's or speech provider's company.
fn privacy(app: &Tasuke) -> Element<Msg> {
    let cloud_tts = app.voice.tts_backend == 6 && !app.voice.openai_custom_url;
    let (glyph, words) = match app.chip.state {
        ModelState::Cloud(p) | ModelState::NoAccount(p) => {
            let company = p.company();
            let mut s = format!("What you ask, and what Tasuke sees while it works, goes to {company}.");
            if cloud_tts && p != tasuke_models::CloudProvider::OpenAi {
                s.push_str(" Spoken replies go to OpenAI.");
            }
            (Icon::Cloud, s)
        }
        _ if cloud_tts => (Icon::Cloud, "It thinks on this computer. Only its spoken replies go to OpenAI.".to_owned()),
        _ => (Icon::Lock, "It runs on this computer. Nothing you ask leaves it.".to_owned()),
    };
    super::note(glyph, Role::Text3, words)
}

pub(crate) fn state_glyph(s: ModelState) -> (Icon, Role) {
    match s {
        ModelState::Ready => (Icon::CircleCheck, Role::Success),
        ModelState::Asleep => (Icon::Moon, Role::Text3),
        ModelState::Loading => (Icon::Hourglass, Role::Accent),
        ModelState::Missing => (Icon::CircleAlert, Role::Warning),
        ModelState::Off => (Icon::CircleMinus, Role::Text3),
        ModelState::Failed => (Icon::CircleX, Role::Danger),
        ModelState::Cloud(_) => (Icon::Cloud, Role::Accent),
        ModelState::NoAccount(_) => (Icon::CircleAlert, Role::Warning),
    }
}

// The transcript.

/// Room above a row: messages apart, steps together.
fn gap(prev: Option<&Body>, this: &Body) -> f64 {
    // A card (a call that asked) and a picture stand apart; steps don't.
    let step = |b: &Body| match b {
        Body::Tool(t) => t.gate.is_none() && t.call.name != "screenshot",
        Body::Reasoning(_) | Body::Notice { .. } => true,
        _ => false,
    };
    match (prev, this) {
        (None, _) => 0.0,
        (_, Body::User { .. }) => 28.0,
        (Some(Body::User { .. }), _) => 18.0,
        (Some(p), t) if step(p) && step(t) => 4.0,
        _ => 14.0,
    }
}

fn transcript(app: &Tasuke, c: &Conversation) -> Element<Msg> {
    let items = &c.transcript.items;
    let rows = fold::rows(items);
    let answer = look(Role::Text, ANSWER);
    let mut children: Vec<Element<Msg>> = Vec::with_capacity(rows.len() + 1);
    let mut prev: Option<&Body> = None;
    for r in &rows {
        let (first, el, key) = match r {
            Row::Item(i) => {
                let item = &items[*i];
                (&item.body, item_view(app, c, *i, &answer), item.id)
            }
            Row::Looked(run) => {
                let first = &items[run.items[0]].body;
                (first, cards::looked(c, run), run.key)
            }
        };
        let g = gap(prev, first);
        prev = Some(match r {
            Row::Item(i) => &items[*i].body,
            Row::Looked(run) => &items[*run.items.last().expect("a run has items")].body,
        });
        children.push(container(el).padding([g, 0.0, 0.0, 0.0]).width(Fill).key(key).into());
    }
    if let Some(w) = working(app, c) {
        children.push(container(w).padding([12.0, 0.0, 0.0, 0.0]).key("working").into());
    }
    let id = c.id;
    let content = container(column_of(children).max_width(READING))
        .align_x(Align::Center)
        .padding([24.0, 32.0, 28.0, 32.0])
        .width(Fill);
    let scroller: Element<Msg> =
        follow_scroll(content).scroll_to_end(c.sent).restore(c.reading).on_read(move |r| Msg::Read(id, r)).into();
    scroller.key(("transcript", id.0))
}

/// While a turn runs with nothing showing it yet: what it's doing.
fn working(app: &Tasuke, c: &Conversation) -> Option<Element<Msg>> {
    c.turn.as_ref()?;
    if c.needs_you() {
        return None;
    }
    let last = c.transcript.items.last().map(|i| &i.body);
    let streaming = match last {
        Some(Body::Answer(a)) => a.open,
        Some(Body::Reasoning(r)) => r.ended.is_none(),
        Some(Body::Tool(t)) => t.state.is_open(),
        // A notice of something under way says it itself.
        Some(Body::Notice { text, .. }) => text.ends_with('…'),
        _ => false,
    };
    if streaming {
        return None;
    }
    let words = if app.chip.state == ModelState::Loading { "Waking the model…" } else { "Working…" };
    Some(
        row![icon(Icon::Hourglass).size(14.0).role(Role::Accent), text(words).size(12.5).role(Role::Text3)]
            .spacing(8.0)
            .into(),
    )
}

fn item_view(app: &Tasuke, c: &Conversation, index: usize, answer: &Look<Msg>) -> Element<Msg> {
    let items = &c.transcript.items;
    let item = &items[index];
    match &item.body {
        Body::User { text, .. } => container(
            prose([(Span::new(text.clone()).weight(600.0), None)]).font(FontSpec::ui(ANSWER)).line_height(1.4),
        )
        .edges(Edge::Line2, Sides::LEFT)
        .padding([2.0, 0.0, 2.0, 12.0])
        .width(Fill)
        .into(),
        // Copy is offered on a turn's last answer, once the turn is over:
        // what the model says between steps is narration.
        Body::Answer(a)
            if a.open
                || c.is_busy() && index + 1 == items.len()
                || items.get(index + 1).is_some_and(|n| !matches!(n.body, Body::User { .. })) =>
        {
            md::doc(&a.doc, answer)
        }
        Body::Answer(a) => {
            let copy =
                icon_button(Icon::Copy).on_press(Msg::Copy(a.text.clone())).tooltip("Copy the answer as Markdown");
            column![md::doc(&a.doc, answer), row![spacer(), copy]].spacing(2.0).width(Fill).into()
        }
        Body::Reasoning(r) => cards::reasoning(c, item.id, r),
        Body::Tool(t) => cards::tool(app, c, item.id, t),
        Body::Notice { level, text } => {
            let now = match items.get(index + 1).map(|i| &i.body) {
                Some(Body::Error { .. }) => cards::NoticeNow::Failed,
                None if c.is_busy() => cards::NoticeNow::Going,
                _ => cards::NoticeNow::Over,
            };
            cards::notice(*level, text, now)
        }
        // Retry is offered on the last thing said, while nothing runs.
        Body::Error { text, retryable } => {
            cards::error(c.id, text, *retryable && index + 1 == items.len() && !c.is_busy())
        }
    }
}

// The composer.

/// The model it thinks with: its name, and how it is when that matters.
fn model_line(app: &Tasuke) -> Element<Msg> {
    let (glyph, role) = state_glyph(app.chip.state);
    let name = if app.chip.name.is_empty() { "No model".to_owned() } else { app.chip.name.clone() };
    let mut state = match app.chip.state {
        ModelState::Asleep => "wakes when you send".to_owned(),
        ModelState::Off => "starts when you send".to_owned(),
        ModelState::Cloud(p) | ModelState::NoAccount(p) => format!("from {}", p.company()),
        s => s.words().to_owned(),
    };
    if let (Some(tps), ModelState::Ready | ModelState::Cloud(_)) = (app.speed, app.chip.state) {
        state.push_str(&format!(" · {tps:.0} tokens/s"));
    }
    let line = row![
        icon(glyph).size(13.0).role(role),
        rich_text([Span::new(name).weight(550.0).role(Role::Text2), Span::new(format!("  {state}")).role(Role::Text3)])
            .font(FontSpec::ui(12.0)),
    ]
    .spacing(6.0)
    .align(Align::Center)
    .padding([0.0, 6.0])
    .height(24.0);
    tooltip(tap(line, Msg::Show(Page::Models)).named("The model"), "Choose another model")
}

/// The conversation's project, where there are projects.
fn project_line(app: &Tasuke, c: &Conversation) -> Option<Element<Msg>> {
    if app.projects.is_empty() {
        return None;
    }
    let target = ProjectPickerTarget::Conversation(c.id);
    let open = app.project_picker.as_ref().is_some_and(|p| p.target == target);
    let label = match &c.project {
        Some(id) => app.projects.iter().find(|p| &p.id == id).map_or_else(|| format!("@{id}"), |p| p.name.clone()),
        None => "No project".to_owned(),
    };
    Some(selector_trigger(
        &label,
        c.project.is_some(),
        open,
        Msg::ProjectPickerOpen(target),
        "project-selector-trigger",
    ))
}

/// Whether what's said aloud comes to this conversation, and the way to
/// have it so or not. Nothing while the voice service isn't running.
fn voice_line(app: &Tasuke, c: &Conversation) -> Option<Element<Msg>> {
    if !app.voice.daemon_running && app.voice.voice_session.is_none() {
        return None;
    }
    if app.is_voice_target(c) {
        return Some(
            row![
                icon(Icon::Mic).size(13.0).role(Role::Accent),
                text("Voice continues here").size(12.0).role(Role::Text2),
                button("Unpin")
                    .plain()
                    .compact()
                    .on_press(Msg::VoiceNewSession)
                    .tooltip("Start a new conversation the next time you speak")
                    .id("voice-new-session"),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .into(),
        );
    }
    app.can_pin_for_voice(c).then(|| {
        button("Use for voice")
            .icon(Icon::Mic)
            .plain()
            .compact()
            .on_press(Msg::VoicePinConversation(c.id))
            .tooltip("Continue this conversation when you speak")
            .id("voice-pin-conversation")
            .into()
    })
}

struct Mode {
    icon: Icon,
    name: &'static str,
    words: &'static str,
}

/// By `Msg::CommandMode`'s numbers.
static MODES: [Mode; 3] = [
    Mode { icon: Icon::Eye, name: "Look only", words: "It looks around and explains. It changes nothing." },
    Mode { icon: Icon::ShieldCheck, name: "Ask first", words: "Every change waits for you to press Run." },
    Mode {
        icon: Icon::Zap,
        name: "Auto-run",
        words: "Safe commands run by themselves. Administrator ones still wait for you.",
    },
];

/// A popover's heading.
fn heading(words: &str) -> Element<Msg> {
    container(text(words.to_owned()).mono().size(10.5).letter_spacing(1.2).caps().role(Role::Text3))
        .padding([10.0, 14.0, 6.0, 14.0])
        .into()
}

/// How far it may go on its own: one control, its three answers explained.
fn mode_control(app: &Tasuke, c: &Conversation, above: bool) -> Element<Msg> {
    let id = c.id;
    let now = if !c.act { 0 } else { 1 + usize::from(c.auto_approve) };
    let open = app.composer_menu == Some(ComposerMenu::Mode);
    let mut choices = vec![heading("When it wants to change something")];
    for (i, m) in MODES.iter().enumerate() {
        let role = if i == 2 { Role::Warning } else { Role::Accent };
        let line = row![
            super::lead(icon(m.icon).size(16.0).role(role)),
            column![
                text(m.name).size(13.5).weight(600.0),
                text(m.words).size(12.5).role(Role::Text2).wrap().line_height(1.4),
            ]
            .spacing(2.0)
            .width(Fill),
            super::lead(if i == now { icon(Icon::Check).size(15.0).into() } else { space::<Msg>(15.0) }),
        ]
        .spacing(12.0)
        .align(Align::Start)
        .padding([8.0, 14.0])
        .width(Fill);
        choices.push(
            Element::from(tap(line, Msg::CommandMode(id, i as u8)).chosen(i == now).named(m.name)).width(Fill).key(i),
        );
    }
    choices.push(space(8.0));
    let mode = &MODES[now];
    let mut trigger =
        button(mode.name).icon(mode.icon).compact().selected(open).on_press(menu(ComposerMenu::Mode, open));
    if now == 2 {
        trigger = trigger.destructive();
    }
    let p =
        popover(trigger.id("composer-mode"), column_of(choices).width(330.0), open).on_dismiss(Msg::ComposerMenu(None));
    if above { p.above().into() } else { p.into() }
}

fn menu(which: ComposerMenu, open: bool) -> Msg {
    Msg::ComposerMenu((!open).then_some(which))
}

/// What it may use besides commands: the screen, the clipboard, the mouse
/// and keys, each with what turning it on means.
fn reach_control(app: &Tasuke, c: &Conversation, above: bool) -> Element<Msg> {
    let id = c.id;
    let open = app.composer_menu == Some(ComposerMenu::Reach);
    let on: Vec<&str> = [(c.screen_vision, "Screen"), (c.clipboard, "Clipboard"), (c.desktop, "Mouse and keys")]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect();
    let label = if on.is_empty() { "Commands only".to_owned() } else { on.join(", ") };
    let content = column![
        heading("Besides commands, it can use"),
        form_row("Your screen", toggle(c.screen_vision).on_toggle(move |on| Msg::ScreenVision(id, on)))
            .description("It sees the window you're in when you send.")
            .icon(Icon::Monitor),
        form_row("Your clipboard", toggle(c.clipboard).on_toggle(move |on| Msg::Clipboard(id, on)))
            .description("It can read the text you last copied.")
            .icon(Icon::Clipboard),
        form_row("Mouse and keys", toggle(c.desktop).on_toggle(move |on| Msg::Desktop(id, on)))
            .description("It can click and type in your windows.")
            .icon(Icon::MousePointer),
        space(8.0),
    ]
    .width(340.0);
    let trigger = button(label)
        .icon(if on.is_empty() { Icon::Terminal } else { Icon::Monitor })
        .compact()
        .selected(open)
        .on_press(menu(ComposerMenu::Reach, open))
        .id("composer-reach");
    let p = popover(trigger, content, open).on_dismiss(Msg::ComposerMenu(None));
    if above { p.above().into() } else { p.into() }
}

/// The composer: what to say, how far it may go, what it may use, and
/// Send; under it, the project and the model. `low` when it's at the
/// window's foot, where what it opens goes up.
fn composer_bar(app: &Tasuke, c: &Conversation, low: bool) -> Element<Msg> {
    let id = c.id;
    let busy = c.is_busy();
    let has_text = !c.draft.text().trim().is_empty();
    let placeholder = if c.is_empty() { "Ask anything, or say what's wrong…" } else { "Reply…" };
    let field = composer(&c.draft)
        .placeholder(placeholder)
        .font(FontSpec::ui(ANSWER))
        .lines(2, 10)
        .padding(14.0, 12.0)
        .on_action(move |a| Msg::Edit(id, a))
        .on_send((!busy && has_text).then_some(Msg::Send(id)))
        .accessible_label("Message");
    let action: Element<Msg> = if busy {
        button("Stop").icon(Icon::Square).on_press(Msg::Stop(id)).tooltip("Stop this turn (❖.)").into()
    } else {
        button("Send").icon(Icon::ArrowUp).primary().enabled(has_text).on_press(Msg::Send(id)).into()
    };
    let mut controls: Vec<Element<Msg>> = vec![mode_control(app, c, low), reach_control(app, c, low), spacer().into()];
    if app.voice.daemon_running {
        let listening = app.voice.voice_state == "Listening";
        controls.push(
            icon_button(Icon::Mic)
                .selected(listening)
                .on_press(Msg::VoiceTalk(id))
                .tooltip(if listening { "Stop listening" } else { "Say it instead" })
                .id("composer-talk")
                .into(),
        );
    }
    controls.push(action);
    let controls = row_of(controls).spacing(6.0).align(Align::Center).padding([2.0, 10.0, 10.0, 10.0]).width(Fill);
    let field: Element<Msg> = Element::from(field).id("composer");
    let boxed = container(column![field, controls].width(Fill))
        .fill(Tone::Chrome)
        .border(if low { Edge::Line2 } else { Edge::BevelLo })
        .bevel()
        .width(Fill);
    let mut under: Vec<Element<Msg>> = Vec::new();
    under.extend(project_line(app, c));
    under.push(model_line(app));
    under.push(spacer().into());
    match voice_line(app, c) {
        Some(v) => under.push(v),
        None if c.is_empty() => {
            under.push(text("⇧Return starts a new line").size(12.0).role(Role::Text3).into());
        }
        None => {}
    }
    let under = row_of(under).spacing(8.0).align(Align::Center).width(Fill);
    reading(column![boxed, under].spacing(6.0).width(Fill))
}
