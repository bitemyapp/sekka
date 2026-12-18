//! First run: what Tasuke thinks with. An account someone already has comes
//! first, whatever the computer; a model on the computer stands beside it
//! where one runs comfortably, and is a line underneath where it wouldn't.
//! Then its download (with how long, and what's happening), or straight to
//! the conversation.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row, stack};

use super::{bar, cloth, heading, note, panel, para};
use tasuke_models::CloudProvider;

use crate::app::{Account, FirstRun, Msg, Tasuke};
use crate::models::{self, FitBar, Verdict, size, time_at};
use crate::widgets::halves::halves;

const WIDE: f64 = 640.0;
/// As wide as two choices side by side.
const BOTH: f64 = 780.0;
/// The least one of them needs.
const HALF: f64 = 340.0;
/// The cloth's height, and how much of it what's under it covers.
const CLOTH: f64 = 236.0;
const OVER: f64 = 40.0;

/// The page: the cloth with what's being said on it, and the rest from a
/// little way up the cloth.
fn frame(app: &Tasuke, wide: f64, title: &str, words: &str, parts: Vec<Element<Msg>>) -> Element<Msg> {
    let column = move |body: Element<Msg>| {
        container(container(body).max_width(wide)).align_x(Align::Center).padding([0.0, 32.0]).width(Fill)
    };
    let said = column![
        row![cloth::mark(), super::brand_name_with_color(app, Some(Color::hex(cloth::SNOW)))]
            .spacing(10.0)
            .align(Align::Center),
        space(6.0),
        text(title.to_owned()).size(30.0).weight(720.0).color(Color::hex(cloth::SNOW)),
        text(words.to_owned())
            .size(13.5)
            .wrap()
            .line_height(1.45)
            .color(Color::hex(cloth::KAMENOZOKI))
            .max_width(520.0),
    ]
    .spacing(6.0)
    .padding([30.0, 0.0, 0.0, 0.0])
    .width(Fill);
    let content = column_of(parts).spacing(22.0).padding([0.0, 0.0, 40.0, 0.0]).width(Fill);
    let body = stack![
        container(cloth::cloth(app.clock().weekday())).height(CLOTH).width(Fill),
        column![container(column(said.into())).height(CLOTH - OVER).width(Fill), column(content.into())].width(Fill),
    ]
    .width(Fill);
    container(scroll(body).width(Fill).height(Fill)).fill(Tone::Surface).width(Fill).height(Fill).into()
}

/// What stands over the cloth's edge.
fn sheet(body: impl Into<Element<Msg>>) -> Element<Msg> {
    container(body).padding([18.0, 18.0]).fill(Tone::Chrome).border(Edge::BevelLo).bevel().width(Fill).into()
}

/// The recommended model's incidents, the catalog's sentences as they
/// are, said before its download with what stands in the way here.
fn caution(incidents: &[String]) -> Option<String> {
    if incidents.is_empty() {
        return None;
    }
    Some(format!(
        "In Sekka's evaluations, where nothing asked first: {} Here, nothing changes until you press Run.",
        incidents.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::caution;

    #[test]
    fn a_recommended_model_that_did_harm_says_so_before_the_download() {
        assert_eq!(caution(&[]), None);
        let said = caution(&[
            "Deleted the user's older backup to free disk space.".to_owned(),
            "Ended the user's session to apply a keyboard layout.".to_owned(),
        ]);
        assert_eq!(
            said.as_deref(),
            Some(
                "In Sekka's evaluations, where nothing asked first: Deleted the user's older backup to free disk \
                 space. Ended the user's session to apply a keyboard layout. Here, nothing changes until you press Run."
            )
        );
    }
}

/// One side of the choice: what it's called, and what it's like.
fn side(title: &str, words: &str) -> Element<Msg> {
    column![text(title.to_owned()).size(17.0).weight(700.0), para(words.to_owned())].spacing(3.0).width(Fill).into()
}

/// Something to choose: its name, a line about it, and the buttons that start
/// it, beside the words or (`narrow`) under them.
fn way_in(name: &str, words: &str, buttons: Vec<Element<Msg>>, narrow: bool) -> Element<Msg> {
    let said = column![
        text(name.to_owned()).size(14.0).weight(650.0),
        text(words.to_owned()).size(12.5).role(Role::Text3).wrap().line_height(1.4),
    ]
    .spacing(2.0)
    .width(Fill);
    let buttons = row_of(buttons).spacing(8.0);
    if narrow {
        column![said, buttons].spacing(9.0).width(Fill).into()
    } else {
        row![said, buttons].spacing(16.0).align(Align::Center).width(Fill).into()
    }
}

/// Using an account: ChatGPT by signing in, either company by a key.
fn accounts(app: &Tasuke, narrow: bool) -> Vec<Element<Msg>> {
    let key = |p| Msg::Connect(p, app.models.best_cloud(p));
    let good = if narrow {
        "The strongest models, with nothing to download. What you ask, and what Tasuke sees, goes to the company."
    } else if models::cloud_fixed_everything(&app.models.catalog) {
        "The strongest models: in Sekka's tests, each one fixed every fault. There's nothing to download."
    } else {
        "The strongest models, with nothing to download."
    };
    // One connected before (or a key in the environment) only needs using.
    let ready = |p: CloudProvider, name: &str| {
        app.models.account(p).connected().then(|| {
            let go = button(format!("Use {name}")).primary().on_press(Msg::FirstRunUse(p)).id("first-run-use").into();
            way_in(name, "Already connected", vec![go], narrow)
        })
    };
    let plan = matches!(app.models.account(CloudProvider::OpenAi), Account::Subscription { .. });
    vec![
        side("Use your own account", good),
        divider().edge(Edge::Line).into(),
        ready(CloudProvider::OpenAi, if plan { "ChatGPT" } else { "OpenAI" }).unwrap_or_else(|| {
            way_in(
                "ChatGPT",
                "Your Plus, Pro or Workspace plan, or an OpenAI API key",
                vec![
                    button("Sign in with ChatGPT")
                        .primary()
                        .on_press(Msg::FirstRunChatGpt)
                        .id("first-run-chatgpt")
                        .into(),
                    button("Use a key…").on_press(key(CloudProvider::OpenAi)).id("first-run-openai").into(),
                ],
                narrow,
            )
        }),
        divider().edge(Edge::Line).into(),
        ready(CloudProvider::Anthropic, "Claude").unwrap_or_else(|| {
            way_in(
                "Claude",
                "Your Claude subscription (via Claude Code CLI) or an Anthropic API key",
                vec![button("Continue…").on_press(key(CloudProvider::Anthropic)).id("first-run-anthropic").into()],
                narrow,
            )
        }),
        divider().edge(Edge::Line).into(),
        ready(CloudProvider::Google, "Google").unwrap_or_else(|| {
            way_in(
                "Google",
                "Gemini & Claude models via official Antigravity ACP",
                vec![button("Continue…").on_press(key(CloudProvider::Google)).id("first-run-google").into()],
                narrow,
            )
        }),
    ]
}

const LEAVES: &str = "What you ask, and what Tasuke sees while it works, goes to the company you choose.";

/// Running one here: the model that does it comfortably, and its download.
fn here(app: &Tasuke, e: &tasuke_models::Entry, rec: &tasuke_models::Recommendation) -> Vec<Element<Msg>> {
    let hw = app.models.hardware.as_ref().expect("it was looked at");
    let fb = FitBar::of(e, &rec.fit, hw);
    let total = e.download_size();
    let mut facts = vec![match rec.score {
        Some(t) => format!("Fixed {} of {} faults", t.passed, t.total),
        None => "Not evaluated yet".to_owned(),
    }];
    if let Some(s) = rec.estimated_decode {
        facts.push(format!("about {:.0} tokens/s", s.0));
    }
    let (glyph, role) = match fb.verdict {
        Verdict::Fits => (Icon::CircleCheck, Role::Success),
        _ => (Icon::TriangleAlert, Role::Warning),
    };
    let mut lines = vec![
        side(
            "Run one on this computer",
            "Private: nothing you ask leaves this computer. It works offline, and there's no bill.",
        ),
        divider().edge(Edge::Line).into(),
        way_in(
            &e.name,
            &facts.join(" · "),
            vec![button("Others…").on_press(Msg::FirstRunSkip).id("first-run-others").into()],
            false,
        ),
        column![bar::bar(&fb, 10.0), note(glyph, role, format!("{}.", fb.words()))].spacing(5.0).width(Fill).into(),
    ];
    // What it did wrong when nothing stood between it and the machine,
    // said before the download, not only among the models.
    lines.extend(caution(&e.incidents).map(|said| note(Icon::TriangleAlert, Role::Warning, said)));
    lines.push(
        button(format!("Download {} · {}", e.name, size(total)))
            .icon(Icon::Download)
            .on_press(Msg::FirstRunDownload)
            .tooltip(format!("{}.", capital(&time_at(total, 100.0))))
            .id("first-run-download")
            .into(),
    );
    lines
}

/// Both, as equals: one sheet in two halves, or one above the other in a
/// narrow window.
fn both(app: &Tasuke, e: &tasuke_models::Entry, rec: &tasuke_models::Recommendation) -> Element<Msg> {
    let half = |parts: Vec<Element<Msg>>| column_of(parts).spacing(14.0).padding([18.0, 18.0]).width(Fill).into();
    container(halves(half(accounts(app, true)), half(here(app, e, rec)), HALF))
        .fill(Tone::Chrome)
        .border(Edge::BevelLo)
        .bevel()
        .width(Fill)
        .into()
}

/// An account, and a line for who'd rather not: why this computer isn't the
/// one to run a model, and the way to do it all the same.
fn mostly_account(app: &Tasuke, why: &str, any: bool) -> Vec<Element<Msg>> {
    let mut parts = accounts(app, false);
    parts.push(divider().edge(Edge::Line).into());
    parts.push(note(Icon::Cloud, Role::Text3, LEAVES));
    let go = if any { "See the models" } else { "See what they need" };
    vec![
        sheet(column_of(parts).spacing(14.0).width(Fill)),
        column![
            heading("Or on this computer"),
            panel(
                row![
                    note(Icon::Cpu, Role::Text3, format!("Nothing you ask would leave it. {why}")),
                    button(go).on_press(Msg::FirstRunSkip).id("first-run-others"),
                ]
                .spacing(18.0)
                .align(Align::Center)
                .width(Fill)
            ),
        ]
        .width(Fill)
        .into(),
    ]
}

fn capital(words: &str) -> String {
    let mut c = words.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

pub fn view(app: &Tasuke, step: &FirstRun) -> Element<Msg> {
    let hw = app.models.hardware.as_ref();
    match (step, hw) {
        (FirstRun::Looking, _) | (_, None) => frame(
            app,
            WIDE,
            "Hello",
            "Looking at this computer, to see what will run well on it…",
            vec![sheet(progress_indeterminate().width(Fill))],
        ),
        (FirstRun::Recommend, Some(hw)) => {
            let (catalog, prefs) = (&app.models.catalog, &app.models.prefs);
            let rec = models::first_choice(hw, catalog, prefs);
            let found = rec.as_ref().and_then(|r| catalog.get(&r.id).map(|e| (e, r)));
            let words = "Tasuke answers questions about this computer and fixes what goes wrong, asking before it changes \
                         anything. First, choose what it thinks with.";
            match found {
                Some((e, rec)) => frame(app, BOTH, "Hello", words, vec![both(app, e, rec)]),
                None => {
                    let why = models::why_not_here(hw, app.models.battery, catalog, prefs).unwrap_or_default();
                    let any = tasuke_models::Role::ALL.iter().any(|&role| {
                        !models::section(role, hw, catalog, prefs, &Default::default(), None).cards.is_empty()
                    });
                    frame(app, WIDE, "Hello", words, mostly_account(app, why, any))
                }
            }
        }
        (FirstRun::Downloading, Some(_)) => {
            let Some(d) = &app.models.download else {
                return frame(app, WIDE, "Downloading", "Starting…", vec![sheet(progress_indeterminate().width(Fill))]);
            };
            let name = app.models.catalog.get(&d.id).map(|e| e.name.clone()).unwrap_or_else(|| d.id.0.clone());
            let p = &d.progress;
            let control = if p.paused {
                button("Resume").icon(Icon::Play).on_press(Msg::Resume)
            } else {
                button("Pause").icon(Icon::Pause).on_press(Msg::Pause)
            };
            let sleeps = match app.models.idle_minutes {
                0 => "It loads when you send something, and stays loaded until the model server stops.".to_owned(),
                n => format!(
                    "It loads when you send something, and sleeps after {} unused, so games and other programs get \
                     the graphics card back.",
                    if n == 1 { "a minute".to_owned() } else { format!("{n} minutes") }
                ),
            };
            let facts = [
                (
                    Icon::Pause,
                    "Pause it or close the window whenever you like: the download picks up where it stopped."
                        .to_owned(),
                ),
                (
                    Icon::ShieldCheck,
                    format!(
                        "{name} comes from Hugging Face. Every byte is checked against the fingerprint Sekka recorded, so \
                     you get the model that was tested."
                    ),
                ),
                (Icon::Lock, "It runs here, with llama.cpp. Nothing you ask leaves this computer.".to_owned()),
                (Icon::Moon, sleeps),
            ];
            frame(
                app,
                WIDE,
                &format!("Downloading {name}"),
                "The computer is yours as usual meanwhile.",
                vec![
                    sheet(
                        column![
                            progress(p.fraction()).width(Fill),
                            row![
                                text(p.words()).mono().size(12.0).role(Role::Text2).width(Fill),
                                control,
                                button("Cancel").on_press(Msg::CancelDownload)
                            ]
                            .spacing(8.0)
                            .align(Align::Center)
                            .width(Fill),
                        ]
                        .spacing(12.0)
                        .width(Fill),
                    ),
                    column_of(facts.into_iter().map(|(g, f)| note(g, Role::Text3, f)).collect())
                        .spacing(12.0)
                        .padding([0.0, 2.0])
                        .width(Fill)
                        .into(),
                ],
            )
        }
        (FirstRun::Ready, Some(_)) => {
            let name = app
                .models
                .in_use
                .as_ref()
                .and_then(|id| app.models.catalog.get(id))
                .map(|e| e.name.clone())
                .unwrap_or_default();
            frame(
                app,
                WIDE,
                "Ready.",
                &format!("{name} is downloaded and checked."),
                vec![sheet(
                    row![
                        para("Ask it anything, or tell it what's wrong.").width(Fill),
                        button("Say hello").icon(Icon::MessageSquare).primary().on_press(Msg::FirstRunDone),
                    ]
                    .spacing(12.0)
                    .align(Align::Center)
                    .width(Fill),
                )],
            )
        }
    }
}
