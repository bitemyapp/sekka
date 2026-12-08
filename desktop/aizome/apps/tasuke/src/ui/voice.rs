//! Voice & HUD page: configure push-to-talk or wake-word triggers, Kokoro
//! neural TTS voice and speed, read-only screen vision target, and control the
//! background `tasuke-daemon` and click-through Jarvis HUD directly from the GUI.

use aizome_kit::prelude::*;
use aizome_kit::widgets::layout::{column as column_of, row as row_of};
use aizome_kit::{column, row};

use super::WIDE;
use super::models::tag;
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

pub fn view(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let header = column![
        text("Voice & HUD").size(22.0).weight(700.0),
        text(
            "Talk to Tasuke hands-free. It can glance at your screen and answer aloud, in an overlay that never \
             takes focus."
        )
        .size(13.0)
        .role(Role::Text2)
        .wrap()
        .line_height(1.4),
    ]
    .spacing(4.0);

    let sections: Vec<Element<Msg>> = vec![
        header.into(),
        service_section(app),
        shortcuts_section(v),
        trigger_section(v),
        speech_section(app),
    ];

    let scroller = scroll(
        container(column_of(sections).spacing(22.0).max_width(WIDE))
            .align_x(Align::Center)
            .padding([24.0, 32.0, 32.0, 32.0])
            .width(Fill),
    )
    .key("voice");

    if let Some(msg) = v.notice.as_deref().filter(|_| !v.notice_in_speech) {
        let pinned = container(
            container(notice_banner(msg, v.notice_is_error, Tone::Chrome, "voice-page-notice"))
                .max_width(WIDE)
                .width(Fill),
        )
        .align_x(Align::Center)
        .padding([10.0, 32.0])
        .fill(Tone::Surface)
        .width(Fill);
        column![pinned, divider().edge(Edge::Line), container(scroller).width(Fill).height(Fill)]
            .width(Fill)
            .height(Fill)
            .into()
    } else {
        scroller.into()
    }
}

fn notice_banner(msg: &str, is_error: bool, tone: Tone, id: &'static str) -> Element<Msg> {
    let (glyph, role) = if is_error {
        (Icon::TriangleAlert, Role::Warning)
    } else {
        (Icon::Info, Role::Accent)
    };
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
    .padding([8.0, 10.0])
    .fill(tone)
    .border(Edge::Line)
    .width(Fill)
    .id(id)
    .into()
}

fn service_section(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let (status_glyph, status_role, status_text) = if v.daemon_running {
        (Icon::CircleCheck, Role::Success, "Background service running")
    } else {
        (Icon::CircleMinus, Role::Warning, "Background service stopped")
    };

    let status_label: Element<Msg> = if let Some(pid) = v.daemon_pid.filter(|_| v.daemon_running) {
        tooltip(text(status_text).size(13.0).weight(600.0), format!("tasuke-daemon · PID {pid}"))
    } else {
        text(status_text).size(13.0).weight(600.0).into()
    };

    let mut badges: Vec<Element<Msg>> = vec![
        icon(status_glyph).size(15.0).role(status_role).into(),
        status_label,
    ];
    if v.daemon_running {
        let state_role = match v.voice_state.as_str() {
            "Idle" => Role::Text2,
            "Needs approval" => Role::Warning,
            _ => Role::Accent,
        };
        badges.push(tag(&v.voice_state, state_role));
    }
    if v.hud_running {
        badges.push(tag("HUD active", Role::Accent));
    }
    if v.daemon_running && v.wake_active {
        badges.push(tag("Wake word armed", Role::Accent));
    }
    if v.daemon_running && !v.active_tts.is_empty() {
        badges.push(tag(&v.active_tts, Role::Text2));
    }
    if v.daemon_running && let Some(ms) = v.last_tts_latency_ms {
        badges.push(tag(&format!("{ms} ms first audio"), Role::Text2));
    }

    let service_toggle = toggle(v.daemon_running)
        .on_toggle(|on| if on { Msg::VoiceStartDaemon } else { Msg::VoiceStopDaemon })
        .id("voice-daemon-toggle");
    badges.push(spacer().into());
    badges.push(service_toggle.into());

    let hud_btn: Element<Msg> = if v.hud_running {
        button("Close Jarvis HUD")
            .icon(Icon::X)
            .compact()
            .on_press(Msg::VoiceCloseHud)
            .id("voice-hud-toggle")
            .into()
    } else {
        button("Open Jarvis HUD")
            .icon(Icon::AppWindow)
            .compact()
            .on_press(Msg::VoiceLaunchHud)
            .id("voice-hud-toggle")
            .into()
    };

    let ptt_label = if v.voice_state == "Listening" { "Stop listening" } else { "Push to talk" };
    let silence_btn = if v.daemon_running {
        button("Silence").icon(Icon::VolumeX).compact().on_press(Msg::VoiceInterrupt).into()
    } else {
        tooltip(
            button("Silence").icon(Icon::VolumeX).compact().enabled(false).on_press(Msg::VoiceInterrupt),
            "Start the background service first",
        )
    };
    let actions = row![
        hud_btn,
        button(ptt_label).icon(Icon::Mic).compact().on_press(Msg::VoicePushToTalk),
        silence_btn,
    ]
    .spacing(8.0)
    .align(Align::Center);

    let mut rows: Vec<Element<Msg>> = vec![row_of(badges).spacing(8.0).align(Align::Center).width(Fill).into(), actions.into()];
    if let Some(pinned_id) = &v.voice_session {
        let pinned_conv = app.voice_target_conversation();
        let label = pinned_conv
            .map(|c| if c.title.is_empty() { pinned_id.clone() } else { c.title.clone() })
            .unwrap_or_else(|| pinned_id.clone());
        let mut target_row = row![
            icon(Icon::Mic).size(13.0).role(Role::Accent),
            text(format!("Voice target: {label}")).size(12.5).role(Role::Text2),
            spacer(),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .width(Fill);
        if let Some(conv) = pinned_conv {
            target_row = target_row.push(
                button("Open").compact().on_press(Msg::Show(crate::app::Page::Conversation(conv.id))),
            );
        }
        target_row = target_row.push(
            button("New voice conversation")
                .compact()
                .on_press(Msg::VoiceNewSession)
                .id("voice-page-new-session"),
        );
        rows.push(divider().edge(Edge::Line).into());
        rows.push(target_row.into());
    }

    column![
        aizome_kit::caption("Background service & overlay"),
        container(column_of(rows).spacing(12.0).width(Fill))
            .padding([14.0, 16.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill),
    ]
    .spacing(6.0)
    .width(Fill)
    .into()
}

fn shortcuts_section(v: &VoicePanel) -> Element<Msg> {
    let mut rows: Vec<Element<Msg>> = vec![
        shortcut_row(
            v,
            ShortcutAction::PushToTalk,
            "Push-to-talk",
            "Start or stop voice capture via Koe (works in games and across apps).",
            "voice-shortcut-ptt",
        ),
        divider().edge(Edge::Line).into(),
        shortcut_row(
            v,
            ShortcutAction::Interrupt,
            "Silence / barge-in",
            "Immediately stop spoken output and cancel an active voice turn.",
            "voice-shortcut-interrupt",
        ),
    ];

    if let Some(conflict) = &v.shortcut_conflict {
        let glyphs = shortcuts::keycaps(&conflict.chord).concat();
        rows.push(divider().edge(Edge::Line).into());
        rows.push(
            container(
                row![
                    icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                    text(format!(
                        "{glyphs} is already bound to “{}”. Replace it for {}?",
                        conflict.existing_label,
                        conflict.action.label()
                    ))
                    .size(12.0)
                    .wrap()
                    .width(Fill),
                    button("Replace").primary().compact().on_press(Msg::VoiceShortcutConfirmReplace),
                    button("Cancel").compact().on_press(Msg::VoiceShortcutRecordCancel),
                ]
                .spacing(8.0)
                .align(Align::Center)
                .width(Fill),
            )
            .padding([8.0, 10.0])
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .width(Fill)
            .into(),
        );
    }

    rows.push(divider().edge(Edge::Line).into());
    rows.push(
        row![
            icon(Icon::Keyboard).size(13.0).role(Role::Text3),
            text("Synced with Settings ▸ Keyboard ▸ Shortcuts. Accepts chords (⌥❖T) or standalone keys (Pause, Scroll Lock, F13–F24).")
                .size(11.5)
                .role(Role::Text3)
                .wrap()
                .width(Fill),
            button("Keyboard settings…").icon(Icon::Settings).compact().on_press(Msg::VoiceOpenKeyboardSettings),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill)
        .into(),
    );

    column![
        aizome_kit::caption("Keyboard shortcuts"),
        container(column_of(rows).spacing(12.0).width(Fill))
            .padding([14.0, 16.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill),
    ]
    .spacing(6.0)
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
    let current = v.shortcuts.for_action(action);
    let recording = v.recording_shortcut == Some(action);

    let control: Element<Msg> = if recording {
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
    } else if let Some(chord) = current {
        let mut caps = row![].spacing(3.0).align(Align::Center);
        for g in shortcuts::keycaps(chord) {
            caps = caps.push(keycap(g));
        }
        row![
            caps,
            button("Change").compact().on_press(Msg::VoiceRecordShortcut(action)).id(btn_id),
            button("Clear").compact().on_press(Msg::VoiceShortcutClear(action)),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into()
    } else {
        let default_glyphs = shortcuts::keycaps(action.default_chord()).concat();
        row![
            text("Not set").size(12.0).role(Role::Text3),
            button("Set shortcut…").compact().primary().on_press(Msg::VoiceRecordShortcut(action)).id(btn_id),
            button(format!("Use {default_glyphs}")).compact().on_press(Msg::VoiceShortcutUseDefault(action)),
        ]
        .spacing(6.0)
        .align(Align::Center)
        .into()
    };

    setting_row(title, desc, control)
}

fn trigger_section(v: &VoicePanel) -> Element<Msg> {
    let trigger_picker = segmented(["Push-to-talk", "Wake word", "Both"], Some(v.trigger as usize))
        .on_select(|i| Msg::VoiceTrigger(i as u8));

    let silence_picker = segmented(["0.8 s", "1.4 s", "2.2 s"], Some(v.silence_index as usize))
        .on_select(|i| Msg::VoiceSilence(i as u8));

    let target_picker = segmented(["Active window", "Full screen"], Some(usize::from(v.capture_screen)))
        .on_select(|i| Msg::VoiceCaptureScreen(i != 0));

    let chime_style_picker =
        segmented(["Off", "Soft", "Crisp"], Some(v.chime_style as usize)).on_select(|i| Msg::VoiceChimeStyle(i as u8));

    let can_preview_chime = v.chime_style > 0 && v.daemon_running;
    let chime_tip = if !v.daemon_running {
        Some("Start the background service to preview")
    } else if v.chime_style == 0 {
        Some("Choose Soft or Crisp chimes to preview")
    } else {
        None
    };
    let start_cue_btn = button("Preview start cue")
        .icon(Icon::Volume2)
        .compact()
        .enabled(can_preview_chime)
        .on_press(Msg::VoiceTestChime(true));
    let stop_cue_btn = button("Preview stop cue")
        .icon(Icon::Volume2)
        .compact()
        .enabled(can_preview_chime)
        .on_press(Msg::VoiceTestChime(false));
    let start_cue_el: Element<Msg> = match chime_tip {
        Some(tip) => tooltip(start_cue_btn, tip),
        None => start_cue_btn.into(),
    };
    let stop_cue_el: Element<Msg> = match chime_tip {
        Some(tip) => tooltip(stop_cue_btn, tip),
        None => stop_cue_btn.into(),
    };
    let chime_vol_row = row![
        segmented(["Quiet", "Medium", "Loud"], Some(v.chime_volume_index as usize))
            .on_select(|i| Msg::VoiceChimeVolume(i as u8)),
        start_cue_el,
        stop_cue_el,
    ]
    .spacing(6.0)
    .align(Align::Center);

    let wake_enabled = v.trigger != 0;
    let wake_controls: Element<Msg> = {
        let controls = row![
            container(
                text_field(&v.wake_phrases)
                    .placeholder("hey tasuke, jarvis")
                    .enabled(wake_enabled)
                    .on_change(Msg::VoiceWakePhrases)
                    .on_submit(Msg::VoiceSaveConfig)
                    .id("voice-wake-phrases"),
            )
            .width(220.0),
            button("Apply").compact().enabled(wake_enabled).on_press(Msg::VoiceSaveConfig),
        ]
        .spacing(6.0)
        .align(Align::Center);
        if wake_enabled {
            controls.into()
        } else {
            tooltip(controls, "Switch Trigger mode to Wake word or Both to use wake phrases")
        }
    };
    let wake_row = row![
        column![
            text("Wake phrases").size(13.0).weight(600.0),
            text("Comma-separated phrases recognized continuously when Wake word or Both is selected.")
                .size(11.5)
                .role(Role::Text3)
                .wrap(),
        ]
        .spacing(2.0)
        .width(Fill),
        wake_controls,
    ]
    .spacing(16.0)
    .align(Align::Center)
    .width(Fill);

    let barge_row = row![
        column![
            text("Barge-in interruption").size(13.0).weight(600.0),
            text("Immediately silence speech and cancel the active reply when you press push-to-talk.")
                .size(11.5)
                .role(Role::Text3)
                .wrap(),
        ]
        .spacing(2.0)
        .width(Fill),
        toggle(v.barge_in).on_toggle(Msg::VoiceBargeIn),
    ]
    .spacing(16.0)
    .width(Fill);

    let screen_controls = row![
        target_picker,
        button("Test screen sight").icon(Icon::Camera).compact().on_press(Msg::VoiceTestVision),
    ]
    .spacing(8.0)
    .align(Align::Center);
    let mut screen_block: Vec<Element<Msg>> = vec![setting_row(
        "Screen sight target",
        "Read-only frame captured at speech start (agent can also request fresh screenshots or zoom in any time).",
        screen_controls,
    )];
    if let Some(vis) = &v.last_vision {
        screen_block.push(
            row![
                icon(Icon::Camera).size(13.0).role(Role::Text3),
                text(format!("Last vision capture: {vis}")).size(12.0).role(Role::Text3).wrap(),
            ]
            .spacing(6.0)
            .align(Align::Center)
            .into(),
        );
    }

    let rows = column![
        setting_row("Trigger mode", "How hands-free voice turns start (push-to-talk uses Koe; wake word listens continuously).", trigger_picker),
        divider().edge(Edge::Line),
        wake_row,
        divider().edge(Edge::Line),
        setting_row(
            "Silence pause",
            "Trailing silence before a wake-word prompt finishes automatically (push-to-talk stops only when you press it again).",
            silence_picker,
        ),
        divider().edge(Edge::Line),
        setting_row(
            "Listening chimes",
            "Play distinct rising/falling audio cues when listening starts and stops.",
            chime_style_picker,
        ),
        divider().edge(Edge::Line),
        setting_row(
            "Chime volume & preview",
            "Test how start and stop cues sound over your game or desktop audio.",
            chime_vol_row,
        ),
        divider().edge(Edge::Line),
        barge_row,
        divider().edge(Edge::Line),
        column_of(screen_block).spacing(8.0).width(Fill),
    ]
    .spacing(12.0)
    .width(Fill);

    column![
        aizome_kit::caption("Trigger & screen sight"),
        container(rows).padding([14.0, 16.0]).fill(Tone::Chrome).border(Edge::Line).width(Fill),
    ]
    .spacing(6.0)
    .width(Fill)
    .into()
}

fn speech_section(app: &Tasuke) -> Element<Msg> {
    let v = &app.voice;
    let engine_picker = dropdown(
        [
            "Automatic",
            "Kokoro — processor",
            "Pocket — processor",
            "Phonon — processor",
            "Qwen3 — graphics card",
            "Chatterbox — graphics card",
            "OpenAI — cloud",
            "System voice",
            "Muted",
        ],
        Some(v.tts_backend as usize),
    )
    .on_select(|i| Msg::VoiceTtsBackend(i as u8))
    .id("voice-tts-engine");

    let (backend_desc, backend_spec): (String, Option<&'static str>) = match v.tts_backend {
        0 => {
            let desc = if v.daemon_running && !v.active_tts.is_empty() {
                format!(
                    "Currently {}. Picks the best local voice on this computer without using the cloud.",
                    v.active_tts
                )
            } else {
                "Picks the best local voice on this computer and never sends replies to the cloud.".to_owned()
            };
            (desc, None)
        }
        1 => (
            "Fast, clear voice on your processor without touching the graphics card.".to_owned(),
            Some("Kokoro-82M · Apache-2.0 · local CPU · 0 GPU VRAM"),
        ),
        2 => (
            "Natural voice on your processor without touching the graphics card.".to_owned(),
            Some("Kyutai Pocket TTS · 100M · MIT · local CPU · 0 GPU VRAM"),
        ),
        3 => (
            "Lightweight voice on your processor without touching the graphics card.".to_owned(),
            Some("Gradium Phonon · 31M · Apache-2.0 · local CPU · 0 GPU VRAM"),
        ),
        4 => (
            "Richer voice on your graphics card; unloads automatically when idle.".to_owned(),
            Some("Qwen3-TTS-12Hz · 0.6B · Apache-2.0 · local GPU · unloads to 0 VRAM"),
        ),
        5 => (
            "Expressive voice on your graphics card; unloads automatically when idle.".to_owned(),
            Some("Resemble AI Chatterbox Turbo · 350M · MIT · local GPU · unloads to 0 VRAM"),
        ),
        6 => (
            "Cloud voice through OpenAI; requires an OpenAI Platform API key or custom endpoint.".to_owned(),
            Some("OpenAI Speech · gpt-4o-mini-tts · 24 kHz PCM"),
        ),
        7 => (
            "Uses espeak-ng, spd-say, or a custom command from config.toml.".to_owned(),
            None,
        ),
        _ => (
            "Spoken replies are muted; answers appear only in the transcript and Jarvis HUD.".to_owned(),
            None,
        ),
    };

    let desc_el: Element<Msg> = match backend_spec {
        Some(spec) => tooltip(text(backend_desc).size(11.5).role(Role::Text3).wrap().line_height(1.35), spec),
        None => text(backend_desc).size(11.5).role(Role::Text3).wrap().line_height(1.35).into(),
    };
    let engine_block: Element<Msg> = row![
        column![text("Speech engine").size(13.0).weight(600.0), desc_el].spacing(2.0).width(Fill),
        engine_picker,
    ]
    .spacing(16.0)
    .align(Align::Center)
    .width(Fill)
    .into();

    let speed_picker = segmented(["0.9×", "1.0×", "1.15×", "1.3×"], Some(v.speed_index as usize))
        .on_select(|i| Msg::VoiceSpeed(i as u8));

    let openai_acct = app.models.account(CloudProvider::OpenAi);
    let openai_ready = v.openai_api_key_ready || openai_acct.has_api_key() || v.openai_custom_url;
    let selected_engine_ready = match v.tts_backend {
        1 => v.kokoro_ready,
        2 => v.pocket_ready,
        3 => v.phonon_ready,
        4 => v.qwen3_ready,
        5 => v.chatterbox_ready,
        6 => openai_ready,
        _ => true,
    };

    let test_label = if v.tts_testing {
        if matches!(v.tts_backend, 4 | 5) { "Loading…" } else { "Speaking…" }
    } else {
        "Test voice"
    };
    let can_test_voice = v.daemon_running
        && v.tts_backend != 8
        && selected_engine_ready
        && !v.tts_testing
        && !v.test_text.trim().is_empty();
    let test_tip = if !v.daemon_running {
        Some("Start the background service to preview")
    } else if v.tts_backend == 8 {
        Some("Unmute speech to preview")
    } else if !selected_engine_ready {
        Some(if v.tts_backend == 6 {
            "Add an OpenAI Platform API key to preview"
        } else {
            "Install this voice engine on your computer to preview"
        })
    } else {
        None
    };
    let test_btn = button(test_label)
        .icon(Icon::Volume2)
        .primary()
        .enabled(can_test_voice)
        .on_press(Msg::VoiceSpeakTest)
        .id("voice-test-btn");
    let test_btn_el: Element<Msg> = match test_tip {
        Some(tip) => tooltip(test_btn, tip),
        None => test_btn.into(),
    };
    let test_row = row![
        text_field(&v.test_text)
            .placeholder("Sample phrase to test the voice…")
            .on_change(Msg::VoiceTestText)
            .on_submit(Msg::VoiceSpeakTest)
            .width(Fill)
            .id("voice-test-text"),
        test_btn_el,
    ]
    .spacing(8.0)
    .width(Fill);

    let mut rows: Vec<Element<Msg>> = vec![engine_block];

    let effective_picker = if v.tts_backend == 0 {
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

    match effective_picker {
        1 => {
            if v.tts_backend == 1 && !v.kokoro_ready {
                rows.push(divider().edge(Edge::Line).into());
                rows.push(missing_local_callout("Kokoro", v.engine_reasons.get("kokoro").map(String::as_str)));
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "Kokoro voice",
                KOKORO_PICKS,
                &v.kokoro_voice,
                v.tts_backend == 0 || v.kokoro_ready,
                |id| Msg::VoiceKokoroSpeaker(id.to_owned()),
            ));
        }
        2 => {
            if v.tts_backend == 2 && !v.pocket_ready {
                rows.push(divider().edge(Edge::Line).into());
                rows.push(missing_local_callout("Pocket TTS", v.engine_reasons.get("pocket").map(String::as_str)));
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "Pocket voice",
                POCKET_PICKS,
                &v.pocket_voice,
                v.tts_backend == 0 || v.pocket_ready,
                |id| Msg::VoicePocketSpeaker(id.to_owned()),
            ));
        }
        3 => {
            if v.tts_backend == 3 && !v.phonon_ready {
                rows.push(divider().edge(Edge::Line).into());
                rows.push(missing_local_callout("Phonon 31M", v.engine_reasons.get("phonon").map(String::as_str)));
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "Phonon voice",
                PHONON_PICKS,
                &v.phonon_voice,
                v.tts_backend == 0 || v.phonon_ready,
                |id| Msg::VoicePhononSpeaker(id.to_owned()),
            ));
        }
        4 => {
            if !v.qwen3_ready {
                rows.push(divider().edge(Edge::Line).into());
                rows.push(missing_local_callout("Qwen3-TTS GPU", v.engine_reasons.get("qwen3").map(String::as_str)));
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "Qwen3 voice",
                QWEN3_PICKS,
                &v.qwen3_voice,
                v.qwen3_ready,
                |id| Msg::VoiceQwen3Speaker(id.to_owned()),
            ));
        }
        5 => {
            if !v.chatterbox_ready {
                rows.push(divider().edge(Edge::Line).into());
                rows.push(missing_local_callout(
                    "Chatterbox Turbo GPU",
                    v.engine_reasons.get("chatterbox").map(String::as_str),
                ));
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "Chatterbox voice",
                CHATTERBOX_PICKS,
                &v.chatterbox_voice,
                v.chatterbox_ready,
                |id| Msg::VoiceChatterboxSpeaker(id.to_owned()),
            ));
        }
        6 => {
            if !openai_ready {
                let copy = if matches!(openai_acct, Account::Subscription { .. }) {
                    "ChatGPT subscription sign-in covers GPT chat models only — OpenAI Speech \
                     requires an OpenAI Platform API key. Your ChatGPT subscription stays active for chat."
                } else {
                    "OpenAI Speech requires an OpenAI Platform API key stored in your keyring or OPENAI_API_KEY."
                };
                rows.push(divider().edge(Edge::Line).into());
                rows.push(
                    container(
                        row![
                            icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
                            text(copy).size(12.0).wrap().line_height(1.4).width(Fill),
                            button("Add OpenAI API key…")
                                .primary()
                                .compact()
                                .on_press(Msg::VoiceConnectOpenAiKey)
                                .id("voice-add-openai-key"),
                        ]
                        .spacing(8.0)
                        .align(Align::Center)
                        .width(Fill),
                    )
                    .padding([8.0, 10.0])
                    .fill(Tone::Sunk)
                    .border(Edge::Line)
                    .width(Fill)
                    .into(),
                );
            }
            rows.push(divider().edge(Edge::Line).into());
            rows.push(voice_picker_block(
                "OpenAI voice",
                OPENAI_PICKS,
                &v.openai_voice,
                true,
                |id| Msg::VoiceOpenAiSpeaker(id.to_owned()),
            ));
        }
        _ => {}
    }

    if v.tts_backend != 8 {
        rows.push(divider().edge(Edge::Line).into());
        rows.push(setting_row("Speaking pace", "Adjust voice playback speed.", speed_picker));
    }
    rows.push(divider().edge(Edge::Line).into());
    let mut preview_col: Vec<Element<Msg>> = vec![
        text("Voice preview").size(13.0).weight(600.0).into(),
        test_row.into(),
    ];
    if let Some(err) = &v.tts_error {
        preview_col.push(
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
            .padding([8.0, 10.0])
            .fill(Tone::Sunk)
            .border(Edge::Line)
            .width(Fill)
            .id("voice-tts-error")
            .into(),
        );
    }
    if let Some(msg) = v.notice.as_deref().filter(|_| v.notice_in_speech) {
        preview_col.push(notice_banner(msg, v.notice_is_error, Tone::Sunk, "voice-speech-notice"));
    }
    rows.push(column_of(preview_col).spacing(8.0).width(Fill).into());

    column![
        aizome_kit::caption("Spoken replies (TTS)"),
        container(column_of(rows).spacing(12.0).width(Fill))
            .padding([14.0, 16.0])
            .fill(Tone::Chrome)
            .border(Edge::Line)
            .width(Fill),
    ]
    .spacing(6.0)
    .width(Fill)
    .into()
}

fn voice_picker_block(
    title: &'static str,
    picks: &[(&'static str, &'static str)],
    current: &str,
    enabled: bool,
    on_pick: impl Fn(&'static str) -> Msg,
) -> Element<Msg> {
    let voice_rows: Vec<Element<Msg>> = picks
        .chunks(3)
        .map(|chunk| {
            let btns: Vec<Element<Msg>> = chunk
                .iter()
                .map(|&(id, label)| {
                    let selected = current.eq_ignore_ascii_case(id);
                    let mut btn =
                        button(label).enabled(enabled).selected(selected).on_press(on_pick(id)).width(Fill);
                    if selected {
                        btn = btn.icon(Icon::Check);
                    }
                    btn.into()
                })
                .collect();
            row_of(btns).spacing(8.0).width(Fill).into()
        })
        .collect();
    column![text(title).size(13.0).weight(600.0), column_of(voice_rows).spacing(6.0).width(Fill)]
        .spacing(8.0)
        .width(Fill)
        .into()
}

fn missing_local_callout(engine: &str, technical_detail: Option<&str>) -> Element<Msg> {
    let summary = format!("{engine} isn't installed yet. Install its voice files or choose another engine.");
    let label: Element<Msg> = match technical_detail {
        Some(detail) if !detail.trim().is_empty() => {
            tooltip(text(summary).size(12.0).wrap().line_height(1.4).width(Fill), detail.to_owned())
        }
        _ => text(summary).size(12.0).wrap().line_height(1.4).width(Fill).into(),
    };
    container(
        row![
            icon(Icon::TriangleAlert).size(14.0).role(Role::Warning),
            label,
            button("Check again").icon(Icon::RotateCw).compact().on_press(Msg::VoicePollNow),
        ]
        .spacing(8.0)
        .align(Align::Center)
        .width(Fill),
    )
    .padding([8.0, 10.0])
    .fill(Tone::Sunk)
    .border(Edge::Line)
    .width(Fill)
    .into()
}

fn setting_row(title: &'static str, desc: &'static str, control: impl Into<Element<Msg>>) -> Element<Msg> {
    row![
        column![
            text(title).size(13.0).weight(600.0),
            text(desc).size(11.5).role(Role::Text3).wrap().line_height(1.35),
        ]
        .spacing(2.0)
        .width(Fill),
        control.into(),
    ]
    .spacing(16.0)
    .align(Align::Center)
    .width(Fill)
    .into()
}
