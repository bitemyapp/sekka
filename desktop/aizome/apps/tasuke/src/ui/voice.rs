//! The voice's page of the settings: the background service and its overlay,
//! the shortcuts, how it listens, what it sees and how it speaks.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::column as column_of;
use aizome_kit::{column, row};

use super::{WIDE, note, page};
use crate::app::{Account, Msg, Tasuke, VoicePanel};
use crate::shortcuts::{self, ShortcutAction};
use tasuke_models::CloudProvider;

/// Curated Kokoro-82M voices shown in the GUI picker (matches `tasuke_daemon::KOKORO_VOICES`).
pub const KOKORO_PICKS: &[(&str, &str)] = &[
    ("af_heart", "Heart · US female"),
    ("af_bella", "Bella · US female"),
    ("af_nova", "Nova · US female"),
    ("af_sky", "Sky · US female"),
    ("am_michael", "Michael · US male"),
    ("am_fenrir", "Fenrir · US male"),
    ("bf_emma", "Emma · UK female"),
    ("bm_george", "George · UK male"),
    ("bm_fable", "Fable · UK male"),
];

/// Curated Kyutai Pocket TTS 100M reference voices (matches `tasuke_daemon::POCKET_VOICES`).
pub const POCKET_PICKS: &[(&str, &str)] = &[
    ("bria", "Bria · US female"),
    ("alba", "Alba · UK female"),
    ("azelma", "Azelma · CA female"),
    ("fantine", "Fantine · UK female"),
    ("george", "George · US male"),
    ("charles", "Charles · UK male"),
    ("javert", "Javert · deep male"),
    ("marius", "Marius · warm male"),
    ("loona", "Loona · bright female"),
];

/// Curated Gradium Phonon 31M voices (matches `tasuke_daemon::PHONON_VOICES`).
pub const PHONON_PICKS: &[(&str, &str)] = &[
    ("Zoey", "Zoey · US female"),
    ("Juniper", "Juniper · US female"),
    ("Everly", "Everly · US female"),
    ("Harper", "Harper · US female"),
    ("Easton", "Easton · US male"),
    ("Micah", "Micah · US male"),
    ("Trevor", "Trevor · US male"),
    ("Maeve", "Maeve · UK female"),
    ("Alfie", "Alfie · UK male"),
];

/// Curated Qwen3-TTS-12Hz CustomVoice speakers (matches `tasuke_daemon::QWEN3_VOICES`).
pub const QWEN3_PICKS: &[(&str, &str)] = &[
    ("ryan", "Ryan · US male"),
    ("aiden", "Aiden · US male"),
    ("vivian", "Vivian · bright female"),
    ("serena", "Serena · warm female"),
    ("sohee", "Sohee · warm female"),
    ("ono_anna", "Anna · crisp female"),
    ("dylan", "Dylan · smooth male"),
    ("eric", "Eric · lively male"),
    ("uncle_fu", "Fu · deep male"),
];

/// Curated Chatterbox Turbo reference voices (matches `tasuke_daemon::CHATTERBOX_VOICES`).
pub const CHATTERBOX_PICKS: &[(&str, &str)] = &[
    ("bria", "Bria · US female"),
    ("harper", "Harper · US female"),
    ("hadley", "Hadley · US female"),
    ("trevor", "Trevor · US male"),
    ("elodie", "Elodie · UK female"),
    ("teddy", "Teddy · UK male"),
];

/// Curated OpenAI `gpt-4o-mini-tts` voices shown when Speech engine is OpenAI.
pub const OPENAI_PICKS: &[(&str, &str)] = &[
    ("nova", "Nova · bright"),
    ("coral", "Coral · warm"),
    ("alloy", "Alloy · neutral"),
    ("ash", "Ash · crisp"),
    ("echo", "Echo · smooth"),
    ("fable", "Fable · expressive"),
    ("onyx", "Onyx · deep"),
    ("sage", "Sage · calm"),
    ("shimmer", "Shimmer · soft"),
];

/// Map an engine id + raw voice identifier (e.g. `"af_heart"`) to its friendly
/// display name (e.g. `"Heart"`), falling back to the raw identifier for custom voices.
pub fn voice_display_name(engine_id: &str, voice_id: &str) -> String {
    let picks: &[(&str, &str)] = match engine_id {
        "kokoro" => KOKORO_PICKS,
        "pocket" => POCKET_PICKS,
        "phonon" => PHONON_PICKS,
        "qwen3" => QWEN3_PICKS,
        "chatterbox" => CHATTERBOX_PICKS,
        "openai_speech" | "openai" => OPENAI_PICKS,
        _ => &[],
    };
    if let Some((_, label)) = picks.iter().find(|(id, _)| id.eq_ignore_ascii_case(voice_id)) {
        label.split(" · ").next().unwrap_or(label).to_owned()
    } else {
        voice_id.to_owned()
    }
}

/// The page: whether it listens at all, the keys, how it listens, what it
/// sees, how it speaks.
pub fn view(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let body = page(
        "voice",
        vec![service_section(app), shortcuts_section(v), listening_section(v), sight_section(v), speech_section(app)],
    );
    let Some(msg) = v.notice.as_deref().filter(|_| !v.notice_in_speech) else { return body };
    let pinned =
        container(container(notice_banner(msg, v.notice_is_error, Tone::Chrome, "voice-page-notice")).max_width(WIDE))
            .align_x(Align::Center)
            .padding([10.0, 32.0])
            .fill(Tone::Surface)
            .edges(Edge::Line, Sides::BOTTOM)
            .width(Fill);
    column![pinned, container(body).width(Fill).height(Fill)].width(Fill).height(Fill).into()
}

fn notice_banner(msg: &str, is_error: bool, tone: Tone, id: &'static str) -> Element<Msg> {
    let (glyph, role) = if is_error { (Icon::TriangleAlert, Role::Warning) } else { (Icon::Info, Role::Accent) };
    container(
        row![
            icon(glyph).size(14.0).role(role),
            text(msg.to_owned()).size(12.5).wrap().line_height(1.4).width(Fill),
            icon_button(Icon::X).on_press(Msg::VoiceDismissNotice).tooltip("Dismiss").id("voice-notice-dismiss"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([6.0, 8.0, 6.0, 12.0])
    .fill(tone)
    .border(Edge::Line)
    .width(Fill)
    .id(id)
    .into()
}

/// A row of a form that fills its width.
fn wide(body: impl Into<Element<Msg>>) -> Element<Msg> {
    container(body).padding([10.0, 12.0]).width(Fill).into()
}

/// A control, with why it's off when it is.
fn why(control: impl Into<Element<Msg>>, off: Option<&'static str>) -> Element<Msg> {
    match off {
        Some(words) => tooltip(control, words),
        None => control.into(),
    }
}

fn service_section(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let now = if !v.daemon_running {
        "Off. Turn it on to talk to Tasuke from anywhere.".to_owned()
    } else {
        let mut s = match v.voice_state.as_str() {
            "Idle" => "On, and waiting for you.".to_owned(),
            "Needs approval" => "On. It's waiting for your answer in a conversation.".to_owned(),
            other => format!("On. {other}…"),
        };
        if v.wake_active {
            s.push_str(" It hears its wake words.");
        }
        s
    };
    let service = toggle(v.daemon_running)
        .on_toggle(|on| if on { Msg::VoiceStartDaemon } else { Msg::VoiceStopDaemon })
        .id("voice-daemon-toggle");
    let overlay = toggle(v.hud_running)
        .on_toggle(|on| if on { Msg::VoiceLaunchHud } else { Msg::VoiceCloseHud })
        .id("voice-hud-toggle");
    let listening = v.voice_state == "Listening";
    let off = (!v.daemon_running).then_some("Turn voice on first");
    let talk = row![
        why(
            button(if listening { "Stop listening" } else { "Talk" })
                .icon(Icon::Mic)
                .enabled(v.daemon_running)
                .on_press(Msg::VoicePushToTalk),
            off
        ),
        why(button("Silence").icon(Icon::VolumeX).enabled(v.daemon_running).on_press(Msg::VoiceInterrupt), off),
    ]
    .spacing(6.0);
    let mut rows: Vec<Element<Msg>> = vec![
        form_row("Talk to Tasuke", service).description(now).icon(Icon::Mic).into(),
        form_row("Overlay", overlay)
            .description("Shows what it heard and what it says over your other windows, without taking the keyboard.")
            .icon(Icon::AppWindow)
            .into(),
        form_row("Try it", talk).description("The same as pressing the shortcuts below.").icon(Icon::Volume2).into(),
    ];
    if let Some(pinned_id) = &v.voice_session {
        let pinned = app.voice_target_conversation();
        let label = pinned.filter(|c| !c.title.is_empty()).map_or_else(|| pinned_id.clone(), |c| c.title.clone());
        let mut line = row![
            icon(Icon::MessageSquare).size(16.0).role(Role::Text2),
            text(format!("Voice target: {label}")).size(13.0).role(Role::Text2).width(Fill),
        ]
        .spacing(10.0)
        .align(Align::Center)
        .width(Fill);
        if let Some(c) = pinned {
            line = line.push(button("Open").compact().on_press(Msg::Show(crate::app::Page::Conversation(c.id))));
        }
        line = line.push(
            button("Start a new one")
                .compact()
                .on_press(Msg::VoiceNewSession)
                .tooltip("Start a new conversation the next time you speak")
                .id("voice-page-new-session"),
        );
        rows.push(wide(line));
    }
    form_section("Voice", rows)
}

fn shortcuts_section(v: &VoicePanel) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = vec![
        shortcut_row(
            v,
            ShortcutAction::PushToTalk,
            "Start and stop talking",
            "Works in any app, games too.",
            "voice-shortcut-ptt",
        ),
        shortcut_row(
            v,
            ShortcutAction::Interrupt,
            "Silence it",
            "Stops what it's saying and gives up on the answer.",
            "voice-shortcut-interrupt",
        ),
    ];
    if let Some(conflict) = &v.shortcut_conflict {
        let glyphs = shortcuts::keycaps(&conflict.chord).concat();
        rows.push(wide(
            row![
                icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                text(format!(
                    "{glyphs} is already “{}”. Use it for {} instead?",
                    conflict.existing_label,
                    conflict.action.label()
                ))
                .size(12.5)
                .wrap()
                .width(Fill),
                button("Replace").primary().compact().on_press(Msg::VoiceShortcutConfirmReplace),
                button("Cancel").compact().on_press(Msg::VoiceShortcutRecordCancel),
            ]
            .spacing(8.0)
            .align(Align::Center)
            .width(Fill),
        ));
    }
    column![
        form_section("Keyboard shortcuts", rows),
        row![
            text("A chord like ⌥❖T, or one key like Pause or F13. They are in the Keyboard settings too.")
                .size(12.0)
                .role(Role::Text3)
                .wrap()
                .line_height(1.45)
                .width(Fill),
            button("Keyboard settings…").plain().compact().on_press(Msg::VoiceOpenKeyboardSettings),
        ]
        .spacing(12.0)
        .align(Align::Center)
        .padding([6.0, 2.0, 0.0, 2.0])
        .width(Fill)
    ]
    .width(Fill)
    .into()
}

fn shortcut_row(
    v: &VoicePanel,
    action: ShortcutAction,
    title: &'static str,
    desc: &'static str,
    btn_id: &'static str,
) -> Element<Msg> {
    let control: Element<Msg> = if v.recording_shortcut == Some(action) {
        row![
            shortcuts::recorder(
                Msg::VoiceShortcutRecorded,
                Msg::VoiceShortcutRecordCancel,
                Msg::VoiceShortcutClear(action),
            )
            .id("voice-shortcut-recorder"),
            button("Cancel").compact().on_press(Msg::VoiceShortcutRecordCancel),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into()
    } else if let Some(chord) = v.shortcuts.for_action(action) {
        let mut caps = row![].spacing(3.0).align(Align::Center);
        for g in shortcuts::keycaps(chord) {
            caps = caps.push(keycap(g));
        }
        row![
            caps,
            button("Change").compact().on_press(Msg::VoiceRecordShortcut(action)).id(btn_id),
            icon_button(Icon::X).on_press(Msg::VoiceShortcutClear(action)).tooltip("No shortcut"),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .into()
    } else {
        let default_glyphs = shortcuts::keycaps(action.default_chord()).concat();
        row![
            button(format!("Use {default_glyphs}")).compact().on_press(Msg::VoiceShortcutUseDefault(action)),
            button("Choose…").compact().on_press(Msg::VoiceRecordShortcut(action)).id(btn_id),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into()
    };
    form_row(title, control).description(desc).into()
}

fn listening_section(v: &VoicePanel) -> Element<Msg> {
    let trigger = segmented(["The shortcut", "Its wake words", "Either"], Some(v.trigger as usize))
        .on_select(|i| Msg::VoiceTrigger(i as u8));
    let mut rows: Vec<Element<Msg>> = vec![
        form_row("Starts listening on", trigger)
            .description(if v.trigger == 0 {
                "The microphone is off until you press the shortcut."
            } else {
                "The microphone stays on, and this computer listens for the wake words."
            })
            .into(),
    ];
    if v.trigger != 0 {
        let applied = v.wake_phrases == v.wake_phrases_saved;
        rows.push(
            form_row(
                "Wake words",
                row![
                    text_field(&v.wake_phrases)
                        .placeholder("hey tasuke, jarvis")
                        .on_change(Msg::VoiceWakePhrases)
                        .on_submit(Msg::VoiceSaveConfig)
                        .width(220.0)
                        .id("voice-wake-phrases"),
                    button("Apply").enabled(!applied).on_press(Msg::VoiceSaveConfig),
                ]
                .spacing(6.0)
                .align(Align::Center),
            )
            .description("With a comma between them.")
            .into(),
        );
        rows.push(
            form_row(
                "Done speaking after",
                segmented(["0.8 s", "1.4 s", "2.2 s"], Some(v.silence_index as usize))
                    .on_select(|i| Msg::VoiceSilence(i as u8)),
            )
            .description("How long a silence ends what you said after a wake word.")
            .into(),
        );
    }
    rows.push(
        form_row("Talking cuts it off", toggle(v.barge_in).on_toggle(Msg::VoiceBargeIn))
            .description("The shortcut stops what it's saying and listens to you.")
            .into(),
    );
    let chimes =
        segmented(["None", "Soft", "Crisp"], Some(v.chime_style as usize)).on_select(|i| Msg::VoiceChimeStyle(i as u8));
    rows.push(form_row("Chimes", chimes).description("One when it starts listening, another when it stops.").into());
    if v.chime_style > 0 {
        let off = (!v.daemon_running).then_some("Turn voice on to hear them");
        rows.push(
            form_row(
                "Chimes' volume",
                row![
                    segmented(["Quiet", "Medium", "Loud"], Some(v.chime_volume_index as usize))
                        .on_select(|i| Msg::VoiceChimeVolume(i as u8)),
                    why(
                        button("Start")
                            .icon(Icon::Volume2)
                            .enabled(v.daemon_running)
                            .on_press(Msg::VoiceTestChime(true))
                            .tooltip("Hear the one for starting"),
                        off
                    ),
                    why(
                        button("Stop")
                            .icon(Icon::Volume2)
                            .enabled(v.daemon_running)
                            .on_press(Msg::VoiceTestChime(false))
                            .tooltip("Hear the one for stopping"),
                        off
                    ),
                ]
                .spacing(6.0)
                .align(Align::Center),
            )
            .into(),
        );
    }
    form_section("Listening", rows)
}

fn sight_section(v: &VoicePanel) -> Element<Msg> {
    let what = segmented(["The window in front", "The whole screen"], Some(usize::from(v.capture_screen)))
        .on_select(|i| Msg::VoiceCaptureScreen(i != 0));
    let seen = match &v.last_vision {
        Some(vis) => format!("Last time: {vis}"),
        None => "It hasn't looked yet.".to_owned(),
    };
    form_section(
        "Sight",
        vec![
            form_row("When you speak, it sees", what).description("One picture, taken as you start.").into(),
            form_row("Check what it sees", button("Look now").icon(Icon::Camera).on_press(Msg::VoiceTestVision))
                .description(seen)
                .into(),
        ],
    )
}

/// A voice that can be chosen, and what's said about where it comes from.
fn engine_words(v: &VoicePanel) -> (String, Option<&'static str>) {
    match v.tts_backend {
        0 if v.daemon_running && !v.active_tts.is_empty() => {
            (format!("The best one this computer has: now {}. Never the cloud.", v.active_tts), None)
        }
        0 => ("The best one this computer has. Never the cloud.".to_owned(), None),
        1 => ("Quick and clear. Runs on the processor.".to_owned(), Some("Kokoro-82M · Apache-2.0")),
        2 => ("Natural. Runs on the processor.".to_owned(), Some("Kyutai Pocket TTS · 100M · MIT")),
        3 => ("The lightest. Runs on the processor.".to_owned(), Some("Gradium Phonon · 31M · Apache-2.0")),
        4 => (
            "Richer. Runs on the graphics card, and leaves it when idle.".to_owned(),
            Some("Qwen3-TTS-12Hz · 0.6B · Apache-2.0"),
        ),
        5 => (
            "The most expressive. Runs on the graphics card, and leaves it when idle.".to_owned(),
            Some("Resemble AI Chatterbox Turbo · 350M · MIT"),
        ),
        6 => (
            "What it says is sent to OpenAI to be spoken, and billed to your API key.".to_owned(),
            Some("gpt-4o-mini-tts · 24 kHz"),
        ),
        7 => ("espeak-ng, spd-say, or a command of your own from config.toml.".to_owned(), None),
        _ => ("It answers in writing only, in the conversation and the overlay.".to_owned(), None),
    }
}

fn speech_section(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let engine = dropdown(
        ["Automatic", "Kokoro", "Pocket", "Phonon", "Qwen3", "Chatterbox", "OpenAI (cloud)", "System voice", "Silent"],
        Some(v.tts_backend as usize),
    )
    .on_select(|i| Msg::VoiceTtsBackend(i as u8))
    .id("voice-tts-engine");
    let (words, spec) = engine_words(v);
    let engine: Element<Msg> = match spec {
        Some(spec) => tooltip(engine, spec),
        None => engine.into(),
    };
    let mut rows: Vec<Element<Msg>> = vec![form_row("Speaks with", engine).description(words).into()];

    let openai_acct = app.models.account(CloudProvider::OpenAi);
    let openai_ready = v.openai_api_key_ready || openai_acct.has_api_key() || v.openai_custom_url;
    let chosen_ready = match v.tts_backend {
        1 => v.kokoro_ready,
        2 => v.pocket_ready,
        3 => v.phonon_ready,
        4 => v.qwen3_ready,
        5 => v.chatterbox_ready,
        6 => openai_ready,
        _ => true,
    };
    // Automatic has the voice of whichever it settled on.
    let shown = if v.tts_backend == 0 {
        let lower = v.active_tts.to_ascii_lowercase();
        if lower.contains("pocket") {
            2
        } else if lower.contains("phonon") {
            3
        } else {
            1
        }
    } else {
        v.tts_backend
    };
    let auto = v.tts_backend == 0;
    type Pick = fn(&'static str) -> Msg;
    let voices: Option<(&'static str, &'static [(&'static str, &'static str)], &str, &str, bool, Pick)> = match shown {
        1 => Some(("Kokoro voice", KOKORO_PICKS, &v.kokoro_voice, "kokoro", auto || v.kokoro_ready, |id| {
            Msg::VoiceKokoroSpeaker(id.to_owned())
        })),
        2 => Some(("Pocket voice", POCKET_PICKS, &v.pocket_voice, "pocket", auto || v.pocket_ready, |id| {
            Msg::VoicePocketSpeaker(id.to_owned())
        })),
        3 => Some(("Phonon voice", PHONON_PICKS, &v.phonon_voice, "phonon", auto || v.phonon_ready, |id| {
            Msg::VoicePhononSpeaker(id.to_owned())
        })),
        4 => Some(("Qwen3 voice", QWEN3_PICKS, &v.qwen3_voice, "qwen3", v.qwen3_ready, |id| {
            Msg::VoiceQwen3Speaker(id.to_owned())
        })),
        5 => {
            Some(("Chatterbox voice", CHATTERBOX_PICKS, &v.chatterbox_voice, "chatterbox", v.chatterbox_ready, |id| {
                Msg::VoiceChatterboxSpeaker(id.to_owned())
            }))
        }
        6 => Some(("OpenAI voice", OPENAI_PICKS, &v.openai_voice, "openai", true, |id| {
            Msg::VoiceOpenAiSpeaker(id.to_owned())
        })),
        _ => None,
    };
    if !chosen_ready && v.tts_backend != 6 {
        let name = voices.map_or("It", |(title, ..)| title.trim_end_matches(" voice"));
        let reason = voices.and_then(|(_, _, _, key, ..)| v.engine_reasons.get(key)).map(String::as_str);
        rows.push(missing(name, reason));
    }
    if v.tts_backend == 6 && !openai_ready {
        let copy = if matches!(openai_acct, Account::Subscription { .. }) {
            "ChatGPT subscription sign-in covers GPT chat models only. To speak with OpenAI's voices, add an OpenAI \
             API key as well: your subscription stays in use for conversations."
        } else {
            "OpenAI's voices need an OpenAI API key, kept in this computer's keyring."
        };
        rows.push(wide(
            row![
                note(Icon::TriangleAlert, Role::Warning, copy),
                button("Add a key…").primary().on_press(Msg::VoiceConnectOpenAiKey).id("voice-add-openai-key"),
            ]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill),
        ));
    }
    if let Some((title, picks, current, _, enabled, on_pick)) = voices {
        rows.push(voice_row(title, picks, current, enabled, on_pick));
    }
    if v.tts_backend != 8 {
        let pace = segmented(["0.9×", "1.0×", "1.15×", "1.3×"], Some(v.speed_index as usize))
            .on_select(|i| Msg::VoiceSpeed(i as u8));
        rows.push(form_row("Speaking pace", pace).into());
        rows.push(preview(v, chosen_ready));
    }
    form_section("Speaking", rows)
}

/// Something to say, and hearing it said.
fn preview(v: &VoicePanel, ready: bool) -> Element<Msg> {
    let can = v.daemon_running && ready && !v.tts_testing && !v.test_text.trim().is_empty();
    let off = if !v.daemon_running {
        Some("Turn voice on to hear it")
    } else if !ready {
        Some(if v.tts_backend == 6 { "Add an OpenAI API key to hear it" } else { "This voice isn't installed yet" })
    } else {
        None
    };
    let label = match (v.tts_testing, v.tts_backend) {
        (true, 4 | 5) => "Loading…",
        (true, _) => "Speaking…",
        _ => "Hear it",
    };
    let hear = button(label).icon(Icon::Volume2).enabled(can).on_press(Msg::VoiceSpeakTest).id("voice-test-btn");
    let line = row![
        text_field(&v.test_text)
            .placeholder("Something for it to say…")
            .on_change(Msg::VoiceTestText)
            .on_submit(Msg::VoiceSpeakTest)
            .width(Fill)
            .id("voice-test-text"),
        why(hear, off),
    ]
    .spacing(8.0)
    .align(Align::Center)
    .width(Fill);
    let mut parts: Vec<Element<Msg>> = vec![line.into()];
    if let Some(err) = &v.tts_error {
        parts.push(
            container(
                row![
                    icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                    text(err.clone()).size(12.5).wrap().line_height(1.4).width(Fill),
                    icon_button(Icon::X)
                        .on_press(Msg::VoiceDismissTtsError)
                        .tooltip("Dismiss")
                        .id("voice-tts-error-dismiss"),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([6.0, 8.0, 6.0, 12.0])
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .width(Fill)
            .id("voice-tts-error")
            .into(),
        );
    }
    if let Some(msg) = v.notice.as_deref().filter(|_| v.notice_in_speech) {
        parts.push(notice_banner(msg, v.notice_is_error, Tone::Sunk, "voice-speech-notice"));
    }
    wide(column_of(parts).spacing(8.0).width(Fill))
}

/// A choice of voices, by name.
fn voice_row(
    title: &'static str,
    picks: &'static [(&'static str, &'static str)],
    current: &str,
    enabled: bool,
    on_pick: fn(&'static str) -> Msg,
) -> Element<Msg> {
    let at = picks.iter().position(|(id, _)| id.eq_ignore_ascii_case(current));
    let choice = dropdown(picks.iter().map(|(_, label)| label.to_string()).collect::<Vec<_>>(), at)
        .on_select(move |i| on_pick(picks[i.min(picks.len() - 1)].0))
        .enabled(enabled);
    let row = form_row(title, choice);
    // One set in config.toml that isn't in the list.
    if at.is_none() && !current.is_empty() {
        row.description(format!("Now “{current}”")).into()
    } else {
        row.into()
    }
}

fn missing(engine: &str, detail: Option<&str>) -> Element<Msg> {
    let summary = note(
        Icon::TriangleAlert,
        Role::Warning,
        format!("{engine} isn't installed yet. Install its voice files, or choose another."),
    );
    let summary = match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => tooltip(summary, d.to_owned()),
        None => summary,
    };
    wide(
        row![summary.width(Fill), button("Look again").icon(Icon::RotateCw).compact().on_press(Msg::VoicePollNow)]
            .spacing(12.0)
            .align(Align::Center)
            .width(Fill),
    )
}
