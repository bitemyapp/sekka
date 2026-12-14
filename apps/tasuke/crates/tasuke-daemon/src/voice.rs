//! Voice trigger configuration, Koe assistant capture IPC client, wake-word
//! matching, and streaming PipeWire VAD segmentation for Jarvis mode.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tasuke_agent::CaptureTarget;
use tasuke_models::Paths;

use crate::chime::ChimeConfig;
use crate::tts::TtsConfig;

pub const AUDIO_RATE: usize = 16_000;
const CHUNK_SAMPLES: usize = AUDIO_RATE / 50; // 20 ms @ 16 kHz = 320 samples
const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2; // s16 mono = 640 bytes

/// How the person triggers a voice turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTrigger {
    /// Press a global shortcut (e.g. `tasuke voice toggle` or `start`/`stop`).
    #[default]
    PushToTalk,
    /// Continuous low-CPU PipeWire VAD + Koe transcription looking for a wake phrase.
    WakeWord,
    /// Support both push-to-talk shortcuts and hands-free wake phrases.
    Both,
}

impl VoiceTrigger {
    pub fn parse(s: &str) -> Option<VoiceTrigger> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "push_to_talk" | "ptt" => Some(VoiceTrigger::PushToTalk),
            "wake_word" | "wake" | "wakeword" => Some(VoiceTrigger::WakeWord),
            "both" => Some(VoiceTrigger::Both),
            _ => None,
        }
    }

    pub fn uses_wake_word(self) -> bool {
        matches!(self, VoiceTrigger::WakeWord | VoiceTrigger::Both)
    }

    pub fn label(self) -> &'static str {
        match self {
            VoiceTrigger::PushToTalk => "Push-to-talk",
            VoiceTrigger::WakeWord => "Wake word",
            VoiceTrigger::Both => "Both (push-to-talk + wake word)",
        }
    }
}

/// Live state of the hands-free voice pipeline (broadcast to the HUD & CLI).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceState {
    #[default]
    Idle,
    Listening,
    Transcribing,
    Thinking,
    AwaitingApproval,
    Speaking,
}

impl VoiceState {
    pub fn label(self) -> &'static str {
        match self {
            VoiceState::Idle => "Idle",
            VoiceState::Listening => "Listening",
            VoiceState::Transcribing => "Transcribing",
            VoiceState::Thinking => "Thinking",
            VoiceState::AwaitingApproval => "Needs approval",
            VoiceState::Speaking => "Speaking",
        }
    }
}

/// `[voice]` table in `~/.config/tasuke/config.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    pub trigger: VoiceTrigger,
    pub wake_phrases: Vec<String>,
    /// Seconds of trailing silence before a voice-initiated (wake-word)
    /// utterance auto-finishes. Push-to-talk ignores this and records until
    /// stopped manually.
    pub silence_seconds: f32,
    /// Maximum seconds per utterance.
    pub max_seconds: u64,
    /// Minimum RMS speech floor for wake-word VAD (adaptive above ambient noise).
    pub speech_threshold: f32,
    /// Interrupt current TTS playback & running voice turn when PTT starts.
    pub barge_in: bool,
    /// What screen region preflight vision captures on speech start.
    pub capture_target: CaptureTarget,
    /// Deprecated legacy override for clipboard access during voice turns.
    /// The canonical setting is `[agent].clipboard` in `config.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
    /// Override Koe's Unix control socket (`$XDG_RUNTIME_DIR/aizome-koe/control.sock`).
    pub koe_socket: Option<PathBuf>,
    /// PipeWire microphone source target (None = default mic).
    pub audio_target: Option<String>,
    /// Start/stop listening acoustic chime configuration (`[voice.chime]`).
    pub chime: ChimeConfig,
    /// Streaming text-to-speech configuration (`[voice.tts]`).
    pub tts: TtsConfig,
}

impl Default for VoiceConfig {
    fn default() -> VoiceConfig {
        VoiceConfig {
            trigger: VoiceTrigger::PushToTalk,
            wake_phrases: vec![
                "hey tasuke".into(),
                "ok tasuke".into(),
                "okay tasuke".into(),
                "tasuke".into(),
                "hey jarvis".into(),
                "jarvis".into(),
            ],
            silence_seconds: 1.4,
            max_seconds: 45,
            speech_threshold: 0.015,
            barge_in: true,
            capture_target: CaptureTarget::FocusedWindow,
            clipboard: None,
            koe_socket: None,
            audio_target: None,
            chime: ChimeConfig::default(),
            tts: TtsConfig::default(),
        }
    }
}

#[derive(Default, Deserialize)]
struct VoiceConfigEnvelope {
    #[serde(default)]
    voice: VoiceConfig,
}

impl VoiceConfig {
    /// Load `[voice]` from `config.toml`, falling back to defaults when missing.
    pub fn load(paths: &Paths) -> VoiceConfig {
        let Ok(raw) = fs::read_to_string(paths.config_file()) else {
            return VoiceConfig::default();
        };
        match toml::from_str::<VoiceConfigEnvelope>(&raw) {
            Ok(e) => e.voice,
            Err(err) => {
                log::warn!("invalid [voice] config in {}: {err}; using defaults", paths.config_file().display());
                VoiceConfig::default()
            }
        }
    }

    /// Persist `[voice]` to `config.toml` atomically while preserving every
    /// other table (`[model]`, `[server]`, `[agent]`, `[recommend]`, …).
    pub fn save(&self, paths: &Paths) -> io::Result<()> {
        let path = paths.config_file();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut root: toml::Table = match fs::read_to_string(&path) {
            Ok(raw) => toml::from_str(&raw).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("refusing to overwrite malformed {}: {e}", path.display()),
                )
            })?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => toml::Table::new(),
            Err(e) => return Err(e),
        };
        let voice_val = toml::Value::try_from(self).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        root.insert("voice".into(), voice_val);
        let serialized = toml::to_string_pretty(&root).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
        fs::write(&tmp, serialized)?;
        fs::rename(&tmp, &path)
    }

    pub fn resolved_koe_socket(&self) -> PathBuf {
        if let Some(p) = &self.koe_socket {
            return p.clone();
        }
        default_koe_socket()
    }
}

pub fn default_koe_socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("aizome-koe")
        .join("control.sock")
}

/// Reply returned by Koe's `action = "capture"` assistant sink.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KoeCaptureReply {
    #[serde(default)]
    pub done: bool,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Deserialize)]
struct KoeWireResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    capture: Option<KoeCaptureReply>,
}

/// Synchronous Unix-socket client speaking Koe's `action = "capture"` protocol
/// without depending on the `aizome-koe` workspace crate.
#[derive(Clone, Debug)]
pub struct KoeClient {
    socket: PathBuf,
    timeout: Duration,
}

impl KoeClient {
    pub fn new(socket: impl Into<PathBuf>) -> KoeClient {
        KoeClient { socket: socket.into(), timeout: Duration::from_secs(5) }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    fn call_capture(&self, capture: serde_json::Value) -> io::Result<KoeCaptureReply> {
        let mut stream = UnixStream::connect(&self.socket).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot connect to Koe at {} (is Koe dictation enabled?): {e}", self.socket.display()),
            )
        })?;
        let _ = stream.set_read_timeout(Some(self.timeout));
        let _ = stream.set_write_timeout(Some(self.timeout));

        let payload = serde_json::json!({
            "action": "capture",
            "version": 1,
            "capture": capture,
        });
        let mut line = serde_json::to_vec(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push(b'\n');
        stream.write_all(&line)?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let mut reply_buf = Vec::new();
        reader.read_until(b'\n', &mut reply_buf)?;
        if reply_buf.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Koe closed connection without a reply"));
        }
        let wire: KoeWireResponse =
            serde_json::from_slice(&reply_buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        if !wire.ok {
            return Err(io::Error::other(wire.error.unwrap_or_else(|| "Koe rejected capture request".into())));
        }
        Ok(wire.capture.unwrap_or_default())
    }

    pub fn start(&self, token: &str, silence_seconds: f32, max_seconds: u64) -> io::Result<KoeCaptureReply> {
        self.call_capture(serde_json::json!({
            "command": "start",
            "token": token,
            "silence_seconds": silence_seconds,
            "max_seconds": max_seconds,
        }))
    }

    pub fn stop(&self, token: &str) -> io::Result<KoeCaptureReply> {
        self.call_capture(serde_json::json!({
            "command": "stop",
            "token": token,
        }))
    }

    pub fn poll(&self, token: &str) -> io::Result<KoeCaptureReply> {
        self.call_capture(serde_json::json!({
            "command": "poll",
            "token": token,
        }))
    }

    pub fn cancel(&self, token: &str) -> io::Result<KoeCaptureReply> {
        self.call_capture(serde_json::json!({
            "command": "cancel",
            "token": token,
        }))
    }

    pub fn transcribe_pcm(&self, token: &str, path: &Path) -> io::Result<KoeCaptureReply> {
        self.transcribe_pcm_with_prompt(token, path, None)
    }

    /// Ask Koe to transcribe `path`, optionally biasing Whisper's initial prompt
    /// with wake-word vocabulary. Falls back cleanly if an older `aizome-koe`
    /// binary rejects the optional `prompt` field.
    pub fn transcribe_pcm_with_prompt(
        &self,
        token: &str,
        path: &Path,
        prompt: Option<&str>,
    ) -> io::Result<KoeCaptureReply> {
        let hint = prompt.map(str::trim).filter(|s| !s.is_empty());
        if let Some(hint) = hint {
            match self.call_capture(serde_json::json!({
                "command": "transcribe-pcm",
                "token": token,
                "path": path,
                "prompt": hint,
            })) {
                Ok(reply) => return Ok(reply),
                Err(err) if err.to_string().contains("unknown field") => {
                    log::debug!("older Koe rejected transcribe-pcm prompt field; retrying without prompt");
                }
                Err(err) => return Err(err),
            }
        }
        self.call_capture(serde_json::json!({
            "command": "transcribe-pcm",
            "token": token,
            "path": path,
        }))
    }

    /// Poll `token` until Koe finishes transcription or `cancel` / `max_wait` fires.
    pub fn wait_for_transcript(
        &self,
        token: &str,
        cancel: &AtomicBool,
        max_wait: Duration,
    ) -> io::Result<KoeCaptureReply> {
        let start = std::time::Instant::now();
        while !cancel.load(Ordering::SeqCst) && start.elapsed() < max_wait {
            let reply = self.poll(token)?;
            if reply.done {
                return Ok(reply);
            }
            thread::sleep(Duration::from_millis(80));
        }
        if cancel.load(Ordering::SeqCst) {
            let _ = self.cancel(token);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "capture cancelled"));
        }
        let _ = self.cancel(token);
        Err(io::Error::new(io::ErrorKind::TimedOut, "timed out waiting for Koe transcript"))
    }
}

/// Build a concise Whisper vocabulary hint from configured wake phrases
/// (e.g. `["hey tasuke", "ok tasuke", "hey jarvis"]` → `Some("Tasuke, Jarvis")`).
///
/// Only distinct non-greeting words are included so Whisper learns uncommon
/// proper nouns like "Tasuke" without hallucinating an entire multi-word
/// wake phrase on ambient noise.
pub fn wake_prompt_hint(phrases: &[String]) -> Option<String> {
    const GENERIC_OPENERS: &[&str] = &["hey", "hi", "hello", "yo", "ok", "okay", "computer", "assistant"];
    let mut seen: Vec<String> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for phrase in phrases {
        let toks: Vec<&str> = phrase
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        if toks.is_empty() {
            continue;
        }
        let non_generic: Vec<&str> = toks
            .iter()
            .copied()
            .filter(|w| !GENERIC_OPENERS.contains(&w.to_ascii_lowercase().as_str()))
            .collect();
        let chosen = if non_generic.is_empty() { toks } else { non_generic };
        for w in chosen {
            let lower = w.to_ascii_lowercase();
            if lower.len() < 3 || seen.contains(&lower) {
                continue;
            }
            seen.push(lower.clone());
            let mut cs = lower.chars();
            let titled = match cs.next() {
                Some(first) => first.to_uppercase().collect::<String>() + cs.as_str(),
                None => continue,
            };
            words.push(titled);
        }
    }
    if words.is_empty() {
        return None;
    }
    let joined = words.join(", ");
    Some(joined.chars().take(160).collect())
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// Consonant skeleton for ASR phonetic matching (deduplicates adjacent repeated
/// letters first so `"tassuke"` -> `"tsk"`, while preserving distinct consonant
/// syllables like `"sasuke"` -> `"ssk"` and `"tasks"` -> `"tsks"`).
fn consonant_skeleton(word: &str) -> String {
    let mut dedup: Vec<u8> = Vec::with_capacity(word.len());
    for b in word.bytes().filter(|b| b.is_ascii_alphabetic()).map(|b| b.to_ascii_lowercase()) {
        if dedup.last().copied() != Some(b) {
            dedup.push(b);
        }
    }
    let mut out = String::with_capacity(dedup.len());
    let mut i = 0;
    while i < dedup.len() {
        let b = dedup[i];
        let next = dedup.get(i + 1).copied();
        let mapped: Option<char> = match b {
            b'a' | b'e' | b'i' | b'o' | b'u' | b'y' => None,
            b'h' => (i == 0).then_some('h'),
            b'p' if next == Some(b'h') => {
                i += 1;
                Some('f')
            }
            b'c' if next == Some(b'k') => {
                i += 1;
                Some('k')
            }
            b'c' if matches!(next, Some(b'e' | b'i' | b'y')) => Some('s'),
            b'c' | b'q' => Some('k'),
            b'g' if matches!(next, Some(b'e' | b'i' | b'y')) => Some('j'),
            b'z' => Some('s'),
            b'x' => {
                out.push('k');
                Some('s')
            }
            other => Some(other as char),
        };
        if let Some(ch) = mapped {
            out.push(ch);
        }
        i += 1;
    }
    out
}

/// Decide whether a single ASR token `heard` matches wake-phrase token `expected`.
///
/// Guards short words (`< 5` chars) strictly so everyday speech never false-triggers,
/// while tolerating Whisper's common vowel/consonant/double-letter misspellings of
/// uncommon names like `"tasuke"` (`"tassuke"`, `"taseke"`, `"tasuki"`, `"tosuke"`,
/// `"tsuki"`, `"sasuke"`, `"dasuke"`, `"tasooki"`).
fn wake_token_matches(heard: &str, expected: &str, single_word_phrase: bool) -> bool {
    if heard == expected {
        return true;
    }
    if !single_word_phrase {
        if expected == "hey" && matches!(heard, "hey" | "hay") {
            return true;
        }
        if matches!(expected, "ok" | "okay") && matches!(heard, "ok" | "okay") {
            return true;
        }
    }
    let exp_len = expected.chars().count();
    let heard_len = heard.chars().count();
    if exp_len < 5 || heard_len < 5 {
        return false;
    }
    // Never let a bare 1-word phrase like "computer" match its simple plural "computers".
    if single_word_phrase && heard.strip_suffix('s') == Some(expected) {
        return false;
    }
    let len_diff = exp_len.abs_diff(heard_len);
    if len_diff > 3 {
        return false;
    }
    let dist = levenshtein(heard, expected);
    if dist == 1 {
        return true;
    }
    let exp_skel = consonant_skeleton(expected);
    let heard_skel = consonant_skeleton(heard);
    if exp_skel.len() >= 3 && heard_skel == exp_skel {
        let max_dist = if single_word_phrase { 2 } else { 4 };
        return dist <= max_dist;
    }
    // For multi-word phrases ("hey tasuke"), allow a 1-consonant onset drift
    // with edit distance 2 (e.g. "hey dasuki", "hey sasuki", "hey kazuke"),
    // while keeping trailing consonants strict so "hey taste" / "hey tasks" fail.
    if !single_word_phrase
        && exp_len >= 6
        && dist <= 2
        && exp_skel.len() >= 3
        && heard_skel.len() == exp_skel.len()
        && heard_skel.as_bytes()[1..] == exp_skel.as_bytes()[1..]
    {
        return true;
    }
    false
}

/// Match `phrase` tokens against `words` starting at `start_idx`, supporting
/// Whisper splitting an unfamiliar name across two adjacent tokens (e.g. `"Tasu Ki"`
/// or `"Ta Suke"` for `"tasuke"`). Returns the exclusive word index on match.
fn match_phrase_at(words: &[(String, usize, usize)], start_idx: usize, phrase: &[String]) -> Option<usize> {
    let single_word_phrase = phrase.len() == 1;
    let mut wi = start_idx;
    for expected in phrase {
        if wi >= words.len() {
            return None;
        }
        if wake_token_matches(&words[wi].0, expected, single_word_phrase) {
            wi += 1;
            continue;
        }
        // Try joining two consecutive short ASR tokens for >= 5-char target names
        // (e.g. "Tasu Ki" -> "tasuki", "Ta Suke" -> "tasuke", "Jar Vis" -> "jarvis").
        if expected.len() >= 5 && wi + 1 < words.len() {
            let joined_len = words[wi].0.len() + words[wi + 1].0.len();
            if joined_len <= expected.len() + 3 {
                let mut joined = String::with_capacity(joined_len);
                joined.push_str(&words[wi].0);
                joined.push_str(&words[wi + 1].0);
                if wake_token_matches(&joined, expected, single_word_phrase) {
                    wi += 2;
                    continue;
                }
            }
        }
        return None;
    }
    Some(wi)
}

/// Match a configured wake phrase at the start of `transcript` (case-insensitive,
/// ignoring leading/internal punctuation and tolerating common ASR spellings and
/// a single leading filler like `"um"` / `"uh"`) and return the remaining spoken request.
pub fn strip_wake_phrase(transcript: &str, phrases: &[String]) -> Option<String> {
    const LEADING_FILLERS: &[&str] = &["uh", "um", "erm", "ah", "oh", "well", "so"];
    // Tokenize into lowercase alphanumeric words while remembering byte ranges
    // in the original transcript so we preserve original casing/punctuation in the rest.
    let mut words: Vec<(String, usize, usize)> = Vec::new();
    let mut cur_start: Option<usize> = None;
    for (idx, ch) in transcript.char_indices() {
        if ch.is_alphanumeric() {
            if cur_start.is_none() {
                cur_start = Some(idx);
            }
        } else if let Some(s) = cur_start.take() {
            words.push((transcript[s..idx].to_ascii_lowercase(), s, idx));
        }
    }
    if let Some(s) = cur_start {
        words.push((transcript[s..].to_ascii_lowercase(), s, transcript.len()));
    }
    if words.is_empty() {
        return None;
    }

    // Prefer longest matching phrase (e.g. "hey tasuke" over "tasuke").
    let mut sorted_phrases: Vec<Vec<String>> = phrases
        .iter()
        .map(|p| {
            p.split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(|w| w.to_ascii_lowercase())
                .collect::<Vec<_>>()
        })
        .filter(|toks| !toks.is_empty())
        .collect();
    sorted_phrases.sort_by(|a, b| b.len().cmp(&a.len()));

    // Check index 0 first; if no phrase matches at 0, allow skipping a single
    // leading filler ("um, hey tasuke") or stuttered greeting ("hey, hey tasuke").
    let mut offsets = vec![0usize];
    if words.len() > 1 && LEADING_FILLERS.contains(&words[0].0.as_str()) {
        offsets.push(1);
    }

    for phrase in &sorted_phrases {
        let mut phrase_offsets = offsets.clone();
        if words.len() > phrase.len()
            && !phrase_offsets.contains(&1)
            && wake_token_matches(&words[0].0, &phrase[0], phrase.len() == 1)
        {
            phrase_offsets.push(1);
        }
        for start in phrase_offsets {
            if let Some(end_word_idx) = match_phrase_at(&words, start, phrase) {
                let end_byte = words[end_word_idx - 1].2;
                let rest = transcript[end_byte..]
                    .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | '!' | '?' | ':' | ';'))
                    .trim();
                return Some(rest.to_owned());
            }
        }
    }
    None
}

/// Output from [`VadSegmenter::push_chunk`].
#[derive(Debug, PartialEq, Eq)]
pub enum VadEvent {
    /// Speech just crossed the adaptive onset threshold (ideal instant for
    /// preflight vision capture!).
    SpeechStarted,
    /// A full utterance ended (raw 16 kHz mono signed-16-bit native-endian PCM).
    Utterance(Vec<u8>),
}

/// Stateful streaming 16 kHz mono s16 Voice Activity Detector with adaptive
/// ambient noise tracking and 300 ms pre-roll ring buffer.
pub struct VadSegmenter {
    min_threshold: f32,
    noise_floor: f32,
    silence_chunks: usize,
    min_utterance_chunks: usize,
    max_utterance_chunks: usize,
    pre_roll: VecDeque<Vec<u8>>,
    pre_roll_cap: usize,
    in_speech: bool,
    onset_streak: usize,
    quiet_streak: usize,
    utterance_chunks: usize,
    /// Number of active speech chunks (excluding pre-roll and trailing silence)
    /// so brief coughs, clicks, and chimes never pass `min_utterance_chunks`.
    speech_chunks: usize,
    /// Minimum chunk RMS observed during the current active segment; used to
    /// adapt `noise_floor` upward under steady loud background noise (fans, games).
    segment_min_rms: f32,
    buffer: Vec<u8>,
}

impl VadSegmenter {
    pub fn new(speech_threshold: f32, silence_seconds: f32, max_seconds: u64) -> VadSegmenter {
        let silence_chunks = ((silence_seconds.clamp(0.4, 10.0) * 50.0).round() as usize).max(15);
        let max_utterance_chunks = (max_seconds.clamp(2, 60) as usize) * 50;
        VadSegmenter {
            min_threshold: speech_threshold.clamp(0.003, 0.25),
            noise_floor: speech_threshold * 0.5,
            silence_chunks,
            min_utterance_chunks: 18, // 360 ms minimum active speech
            max_utterance_chunks,
            pre_roll: VecDeque::with_capacity(16),
            pre_roll_cap: 15, // 300 ms pre-roll so wake-word onset isn't clipped
            in_speech: false,
            onset_streak: 0,
            quiet_streak: 0,
            utterance_chunks: 0,
            speech_chunks: 0,
            segment_min_rms: f32::MAX,
            buffer: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.in_speech = false;
        self.onset_streak = 0;
        self.quiet_streak = 0;
        self.utterance_chunks = 0;
        self.speech_chunks = 0;
        self.segment_min_rms = f32::MAX;
        self.buffer.clear();
        self.pre_roll.clear();
    }

    /// Feed one 20 ms chunk (`640` bytes of 16 kHz mono s16 PCM).
    pub fn push_chunk(&mut self, pcm_chunk: &[u8]) -> Option<VadEvent> {
        let rms = pcm_s16_rms(pcm_chunk);
        let threshold = self.min_threshold.max(self.noise_floor * 2.6);
        let active = rms >= threshold;

        if !self.in_speech {
            // Update ambient noise estimate slowly during silence.
            if !active {
                self.noise_floor = self.noise_floor * 0.96 + rms * 0.04;
                self.onset_streak = 0;
            } else {
                self.onset_streak += 1;
            }
            if self.pre_roll.len() >= self.pre_roll_cap {
                self.pre_roll.pop_front();
            }
            self.pre_roll.push_back(pcm_chunk.to_vec());

            // Require 3 consecutive speech chunks (60 ms) to ignore clicks/key taps.
            if self.onset_streak >= 3 {
                self.in_speech = true;
                self.onset_streak = 0;
                self.quiet_streak = 0;
                self.utterance_chunks = 0;
                self.speech_chunks = 3;
                self.segment_min_rms = rms;
                self.buffer.clear();
                for prev in self.pre_roll.drain(..) {
                    self.buffer.extend_from_slice(&prev);
                    self.utterance_chunks += 1;
                }
                return Some(VadEvent::SpeechStarted);
            }
            return None;
        }

        self.buffer.extend_from_slice(pcm_chunk);
        self.utterance_chunks += 1;
        self.segment_min_rms = self.segment_min_rms.min(rms);
        if active {
            self.quiet_streak = 0;
            self.speech_chunks += 1;
            // Under steady loud background noise (game audio, fans), the minimum
            // RMS across a long unbroken stretch stays elevated. Slowly pull the
            // noise floor toward that steady floor so VAD never wedges forever.
            if self.utterance_chunks > 100 && self.segment_min_rms > self.noise_floor {
                self.noise_floor = (self.noise_floor * 0.985 + self.segment_min_rms * 0.015).min(0.25);
            }
        } else {
            self.quiet_streak += 1;
            self.noise_floor = self.noise_floor * 0.98 + rms * 0.02;
        }

        if self.quiet_streak >= self.silence_chunks || self.utterance_chunks >= self.max_utterance_chunks {
            let hit_max = self.utterance_chunks >= self.max_utterance_chunks && self.quiet_streak < self.silence_chunks;
            if hit_max && self.segment_min_rms.is_finite() {
                self.noise_floor = self.noise_floor.max(self.segment_min_rms).min(0.25);
            }
            let speech = self.speech_chunks;
            let pcm = std::mem::take(&mut self.buffer);
            self.in_speech = false;
            self.quiet_streak = 0;
            self.utterance_chunks = 0;
            self.speech_chunks = 0;
            self.segment_min_rms = f32::MAX;
            if speech >= self.min_utterance_chunks {
                return Some(VadEvent::Utterance(pcm));
            }
        }
        None
    }
}

fn pcm_s16_rms(bytes: &[u8]) -> f32 {
    let n = bytes.len() / 2;
    if n == 0 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for pair in bytes.chunks_exact(2) {
        let sample = i16::from_ne_bytes([pair[0], pair[1]]) as f64 / 32768.0;
        sum += sample * sample;
    }
    (sum / n as f64).sqrt() as f32
}

/// Core streaming wake-word loop reading 16 kHz mono s16 PCM from `reader`
/// (in production: `pw-record` stdout; in integration tests: an in-memory/pipe
/// stream), segmenting utterances via [`VadSegmenter`], sending them to Koe
/// with a wake-phrase vocabulary prompt hint, and firing callbacks on matches.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_wake_monitor_stream<R, FStart, FUtter, FPause, FPhrases>(
    mut reader: R,
    config: &VoiceConfig,
    koe: &KoeClient,
    voice_dir: &Path,
    seq: &AtomicU64,
    stop: &Arc<AtomicBool>,
    healthy: &Arc<AtomicBool>,
    shutdown: &Arc<AtomicBool>,
    is_paused: &FPause,
    get_wake_phrases: &FPhrases,
    on_wake_matched_capture: &FStart,
    on_wake_utterance: &FUtter,
) where
    R: Read,
    FPause: Fn() -> bool,
    FPhrases: Fn() -> Vec<String>,
    FStart: Fn() -> Option<u64>,
    FUtter: Fn(String, Option<u64>),
{
    let should_stop = || stop.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst);
    let mut vad = VadSegmenter::new(config.speech_threshold, config.silence_seconds, config.max_seconds);
    let mut buf = [0u8; CHUNK_BYTES];
    let mut saw_audio = false;
    let mut koe_ok = true;
    let mut chunk_count: u64 = 0;

    while !should_stop() {
        if reader.read_exact(&mut buf).is_err() {
            break;
        }
        chunk_count = chunk_count.wrapping_add(1);
        if !saw_audio {
            saw_audio = true;
            koe_ok = koe.socket.exists();
            healthy.store(koe_ok, Ordering::SeqCst);
            log::info!("tasuke wake monitor streaming audio (koe_ready={koe_ok})");
        } else if chunk_count.is_multiple_of(50) {
            let exists = koe.socket.exists();
            if !exists {
                koe_ok = false;
                healthy.store(false, Ordering::SeqCst);
            } else if !koe_ok {
                // Socket reappeared (e.g. Koe restarted); optimistically mark ready
                // until the next transcription result confirms it.
                koe_ok = true;
                healthy.store(true, Ordering::SeqCst);
            }
        }
        if should_stop() {
            break;
        }
        if is_paused() {
            vad.reset();
            continue;
        }
        if let Some(VadEvent::Utterance(pcm)) = vad.push_chunk(&buf) {
            let id = seq.fetch_add(1, Ordering::Relaxed);
            let pcm_path = voice_dir.join(format!("wake-{}-{id}.pcm", std::process::id()));
            if write_private_file(&pcm_path, &pcm).is_err() {
                continue;
            }
            let phrases = get_wake_phrases();
            let prompt_hint = wake_prompt_hint(&phrases);
            let token = format!("tasuke-wake-{}-{id}", std::process::id());
            let mut koe_busy = false;
            let transcript = match koe.transcribe_pcm_with_prompt(&token, &pcm_path, prompt_hint.as_deref()) {
                Ok(_) => match koe.wait_for_transcript(&token, stop, Duration::from_secs(20)) {
                    Ok(r) if r.error.is_none() => {
                        if !koe_ok {
                            koe_ok = true;
                            healthy.store(true, Ordering::SeqCst);
                        }
                        r.text
                    }
                    Ok(r) => {
                        let msg = r.error.as_deref().unwrap_or("unknown");
                        let lower = msg.to_ascii_lowercase();
                        if lower.contains("busy") || lower.contains("active") {
                            koe_busy = true;
                        } else if lower.contains("no speech") {
                            // Ambient non-speech triggered VAD; Koe itself is healthy.
                            if !koe_ok {
                                koe_ok = true;
                                healthy.store(true, Ordering::SeqCst);
                            }
                            log::debug!("tasuke wake monitor: Koe reported no speech in VAD segment");
                        } else {
                            log::warn!("tasuke wake monitor Koe returned error: {msg}");
                            koe_ok = false;
                            healthy.store(false, Ordering::SeqCst);
                        }
                        None
                    }
                    Err(e) => {
                        let lower = e.to_string().to_ascii_lowercase();
                        if lower.contains("busy") || lower.contains("active") {
                            koe_busy = true;
                        } else {
                            log::warn!("tasuke wake monitor Koe transcription failed: {e}");
                            koe_ok = false;
                            healthy.store(false, Ordering::SeqCst);
                        }
                        None
                    }
                },
                Err(e) => {
                    let lower = e.to_string().to_ascii_lowercase();
                    if lower.contains("busy") || lower.contains("active") {
                        koe_busy = true;
                    } else {
                        log::warn!("tasuke wake monitor could not reach Koe: {e}");
                        koe_ok = false;
                        healthy.store(false, Ordering::SeqCst);
                    }
                    None
                }
            };
            let _ = fs::remove_file(&pcm_path);
            if koe_busy {
                // Koe is currently handling dictation or push-to-talk — back off
                // briefly instead of hammering Koe's control socket.
                vad.reset();
                thread::sleep(Duration::from_millis(1500));
                continue;
            }
            if !should_stop()
                && let Some(text) = transcript
            {
                if let Some(command) = strip_wake_phrase(&text, &phrases) {
                    let kind = if command.trim().is_empty() { "follow-up" } else { "one-shot" };
                    log::info!("tasuke wake phrase matched ({kind})");
                    log::debug!("tasuke wake transcript={text:?} -> command={command:?}");
                    // Only capture a preflight frame for one-shot wake commands; bare
                    // two-step wake ("Hey Tasuke" + pause) opens active listening which
                    // captures a fresh frame when the user asks their question.
                    let frame_id = if command.trim().is_empty() { None } else { on_wake_matched_capture() };
                    on_wake_utterance(command, frame_id);
                } else {
                    log::debug!("tasuke wake ignored non-matching transcript={text:?}");
                }
            }
        }
    }
}

/// Spawn the background PipeWire wake-word listener thread when `config.trigger`
/// enables wake-word detection. Exits cleanly whenever `stop` or `shutdown` is
/// signaled, reads wake phrases dynamically via `get_wake_phrases`, and delivers
/// both one-shot commands (`Some("...")`) and wake-word-only attention calls
/// (`Some("")`) to `on_wake_utterance`.
pub fn spawn_wake_monitor<FStart, FUtter, FPause, FPhrases>(
    config: VoiceConfig,
    runtime_dir: PathBuf,
    stop: Arc<AtomicBool>,
    healthy: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    is_paused: FPause,
    get_wake_phrases: FPhrases,
    on_wake_matched_capture: FStart,
    on_wake_utterance: FUtter,
) where
    FPause: Fn() -> bool + Send + 'static,
    FPhrases: Fn() -> Vec<String> + Send + 'static,
    FStart: Fn() -> Option<u64> + Send + 'static,
    FUtter: Fn(String, Option<u64>) + Send + 'static,
{
    let _ = thread::Builder::new().name("tasuke-wake-monitor".into()).spawn(move || {
        let koe = KoeClient::new(config.resolved_koe_socket());
        let voice_dir = runtime_dir.join("voice");
        let _ = fs::create_dir_all(&voice_dir);
        let _ = fs::set_permissions(&voice_dir, fs::Permissions::from_mode(0o700));
        let seq = AtomicU64::new(1);
        let should_stop = || stop.load(Ordering::SeqCst) || shutdown.load(Ordering::SeqCst);

        while !should_stop() {
            let mut cmd = Command::new("pw-record");
            cmd.args([
                "--raw",
                "--rate=16000",
                "--channels=1",
                "--format=s16",
                "--media-role=Communication",
                "--properties=application.name=Tasuke node.description=TasukeWake",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
            if let Some(target) = &config.audio_target {
                cmd.arg(format!("--target={target}"));
            }
            cmd.arg("-");

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    healthy.store(false, Ordering::SeqCst);
                    log::warn!("tasuke wake monitor could not start pw-record: {e}");
                    thread::sleep(Duration::from_secs(5));
                    continue;
                }
            };
            let Some(stdout) = child.stdout.take() else {
                healthy.store(false, Ordering::SeqCst);
                let _ = child.kill();
                let _ = child.wait();
                thread::sleep(Duration::from_secs(2));
                continue;
            };

            run_wake_monitor_stream(
                stdout,
                &config,
                &koe,
                &voice_dir,
                &seq,
                &stop,
                &healthy,
                &shutdown,
                &is_paused,
                &get_wake_phrases,
                &on_wake_matched_capture,
                &on_wake_utterance,
            );
            healthy.store(false, Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
            if !should_stop() {
                thread::sleep(Duration::from_secs(2));
            }
        }
    });
}

fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(bytes)?;
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_wake_phrase_matches_case_and_punctuation() {
        let phrases = VoiceConfig::default().wake_phrases;
        assert_eq!(
            strip_wake_phrase("Hey, Tasuke! Where should I farm gold next?", &phrases).as_deref(),
            Some("Where should I farm gold next?")
        );
        assert_eq!(
            strip_wake_phrase("Jarvis, look at my quest log.", &phrases).as_deref(),
            Some("look at my quest log.")
        );
        assert_eq!(strip_wake_phrase("Okay Tasuke: check CPU temp", &phrases).as_deref(), Some("check CPU temp"));
        assert_eq!(strip_wake_phrase("Hey Tasuke.", &phrases).as_deref(), Some(""));
        assert_eq!(strip_wake_phrase("Pull the boss on three", &phrases), None);
    }

    #[test]
    fn vad_segmenter_detects_speech_onset_preroll_and_trailing_silence() {
        let mut vad = VadSegmenter::new(0.02, 0.5, 10);
        let quiet: Vec<u8> = (0..CHUNK_SAMPLES).flat_map(|_| 40_i16.to_ne_bytes()).collect();
        let loud: Vec<u8> =
            (0..CHUNK_SAMPLES).flat_map(|i| if i % 2 == 0 { 6000_i16 } else { -6000_i16 }.to_ne_bytes()).collect();

        // Ambient silence populates pre-roll without triggering.
        for _ in 0..20 {
            assert_eq!(vad.push_chunk(&quiet), None);
        }
        // Single transient click (1 chunk) should NOT trigger.
        assert_eq!(vad.push_chunk(&loud), None);
        assert_eq!(vad.push_chunk(&quiet), None);

        // Sustained speech triggers SpeechStarted on chunk 3.
        assert_eq!(vad.push_chunk(&loud), None);
        assert_eq!(vad.push_chunk(&loud), None);
        assert_eq!(vad.push_chunk(&loud), Some(VadEvent::SpeechStarted));

        for _ in 0..20 {
            assert_eq!(vad.push_chunk(&loud), None);
        }

        // Trailing silence emits Utterance once hangover threshold is reached.
        let mut emitted = None;
        for _ in 0..35 {
            if let Some(ev) = vad.push_chunk(&quiet) {
                emitted = Some(ev);
                break;
            }
        }
        let Some(VadEvent::Utterance(pcm)) = emitted else {
            panic!("expected VadEvent::Utterance after trailing silence");
        };
        // Includes pre-roll + speech + trailing silence.
        assert!(pcm.len() > 25 * CHUNK_BYTES, "pcm too short: {}", pcm.len());
    }

    #[test]
    fn voice_config_loads_from_tasuke_config_toml_without_breaking_other_sections() {
        let dir = std::env::temp_dir().join(format!("tasuke-voice-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(
            paths.config_file(),
            r#"
[model]
id = "claude-haiku-4-5"
provider = "anthropic"

[voice]
trigger = "both"
silence_seconds = 1.2
wake_phrases = ["hey jarvis", "tasuke"]
barge_in = true

[voice.tts]
backend = "openai_speech"
openai_voice = "alloy"
"#,
        )
        .unwrap();

        let cfg = VoiceConfig::load(&paths);
        assert_eq!(cfg.trigger, VoiceTrigger::Both);
        assert!((cfg.silence_seconds - 1.2).abs() < 1e-4);
        assert_eq!(cfg.wake_phrases, vec!["hey jarvis", "tasuke"]);
        assert_eq!(cfg.tts.backend, crate::tts::TtsBackend::OpenAiSpeech);
        assert_eq!(cfg.tts.openai_voice, "alloy");
        // Verify tasuke_models::Config still loads cleanly and preserves [voice]!
        let mcfg = tasuke_models::Config::load(&paths).unwrap();
        assert!(mcfg.other.contains_key("voice"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_refuses_to_overwrite_malformed_config_toml() {
        let dir = std::env::temp_dir().join(format!("tasuke-voice-malformed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::under(&dir);
        fs::create_dir_all(&paths.config_dir).unwrap();
        let broken = "[model]\nid = \"gemma-4-31b\"\n[voice\nbroken syntax";
        fs::write(paths.config_file(), broken).unwrap();

        let err = VoiceConfig::default().save(&paths).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("refusing to overwrite malformed"), "{err}");
        // Original file contents remain untouched.
        assert_eq!(fs::read_to_string(paths.config_file()).unwrap(), broken);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vad_segmenter_drops_short_coughs_and_clicks_below_min_speech() {
        let mut vad = VadSegmenter::new(0.02, 0.5, 10);
        let quiet: Vec<u8> = (0..CHUNK_SAMPLES).flat_map(|_| 40_i16.to_ne_bytes()).collect();
        let loud: Vec<u8> =
            (0..CHUNK_SAMPLES).flat_map(|i| if i % 2 == 0 { 6000_i16 } else { -6000_i16 }.to_ne_bytes()).collect();

        // Fill pre-roll (15 chunks = 300 ms).
        for _ in 0..20 {
            assert_eq!(vad.push_chunk(&quiet), None);
        }
        // Short cough: 6 active chunks (120 ms < 360 ms minimum).
        assert_eq!(vad.push_chunk(&loud), None);
        assert_eq!(vad.push_chunk(&loud), None);
        assert_eq!(vad.push_chunk(&loud), Some(VadEvent::SpeechStarted));
        for _ in 0..3 {
            assert_eq!(vad.push_chunk(&loud), None);
        }
        // Trailing silence closes the segment, but total active speech (6 chunks)
        // is below `min_utterance_chunks` (18), so NO Utterance may be emitted!
        for _ in 0..40 {
            assert_eq!(vad.push_chunk(&quiet), None);
        }
    }

    #[test]
    fn vad_segmenter_adapts_to_steady_background_noise_instead_of_sticking_in_speech() {
        let mut vad = VadSegmenter::new(0.02, 0.5, 4);
        // Steady 0.04 RMS background noise (above initial 0.02 threshold).
        let steady_noise: Vec<u8> = (0..CHUNK_SAMPLES)
            .flat_map(|i| if i % 2 == 0 { 1310_i16 } else { -1310_i16 }.to_ne_bytes())
            .collect();
        // Feed ~6 seconds of constant ambient noise; noise floor must adapt upward
        // so VAD exits speech and stops triggering on the same steady floor.
        for _ in 0..300 {
            let _ = vad.push_chunk(&steady_noise);
        }
        assert!(
            !vad.in_speech,
            "VAD must adapt its noise floor upward under steady ambient noise instead of wedging in speech"
        );
        // Further chunks of the exact same steady ambient noise must not re-trigger SpeechStarted.
        for _ in 0..50 {
            assert_eq!(vad.push_chunk(&steady_noise), None);
        }
    }

    #[test]
    fn strip_wake_phrase_matches_whisper_misspellings_split_tokens_and_rejects_false_positives() {
        let tasuke_only = vec!["hey tasuke".to_owned()];
        // Real Whisper ggml-base.bin outputs captured on "Hey Tasuke..." audio.
        assert_eq!(strip_wake_phrase("Hey Taseke.", &tasuke_only).as_deref(), Some(""));
        assert_eq!(
            strip_wake_phrase("Hey Tassuke, what time is it?", &tasuke_only).as_deref(),
            Some("what time is it?")
        );
        assert_eq!(
            strip_wake_phrase("Hey Tassuke, check my CPU.", &tasuke_only).as_deref(),
            Some("check my CPU.")
        );
        assert_eq!(strip_wake_phrase("Hey, Tasu Ki.", &tasuke_only).as_deref(), Some(""));
        assert_eq!(
            strip_wake_phrase("Hey Ta Suke, open my logs", &tasuke_only).as_deref(),
            Some("open my logs")
        );
        assert_eq!(
            strip_wake_phrase("Hey Tasuki, how is VRAM?", &tasuke_only).as_deref(),
            Some("how is VRAM?")
        );
        assert_eq!(
            strip_wake_phrase("Hey Sasuke, check disk space", &tasuke_only).as_deref(),
            Some("check disk space")
        );
        assert_eq!(
            strip_wake_phrase("Hey Dasuke, what's running?", &tasuke_only).as_deref(),
            Some("what's running?")
        );
        assert_eq!(
            strip_wake_phrase("Hey Dasuki, status", &tasuke_only).as_deref(),
            Some("status")
        );
        assert_eq!(
            strip_wake_phrase("Um, hey Tasuke, build the project", &tasuke_only).as_deref(),
            Some("build the project")
        );
        assert_eq!(
            strip_wake_phrase("Hey, hey Tasuke, check logs", &tasuke_only).as_deref(),
            Some("check logs")
        );
        assert_eq!(strip_wake_phrase("Hay Tasuke, status", &tasuke_only).as_deref(), Some("status"));

        // OK / Okay equivalence and Jarvis variants.
        assert_eq!(
            strip_wake_phrase("OK Tasuki, run checks", &["okay tasuke".to_owned()]).as_deref(),
            Some("run checks")
        );
        assert_eq!(
            strip_wake_phrase("Hey Jarvus, check my mail", &["hey jarvis".to_owned()]).as_deref(),
            Some("check my mail")
        );
        assert_eq!(
            strip_wake_phrase("Hey Jar Vis, status", &["hey jarvis".to_owned()]).as_deref(),
            Some("status")
        );

        // Strict negative cases: everyday speech must NOT false-trigger.
        for non_wake in [
            "Hey take a look at this",
            "Hey thanks for helping",
            "Hey talk to me",
            "Hey task manager is frozen",
            "Hey tasks are piling up",
            "Hey taste this soup",
            "Hey Tuscany is nice",
            "Hey there, how are you?",
            "Pull the boss on three",
            "I told him hey tasuke earlier",
            "Tasuke",
        ] {
            assert_eq!(
                strip_wake_phrase(non_wake, &tasuke_only),
                None,
                "must not false-trigger on {non_wake:?}"
            );
        }
        assert_eq!(
            strip_wake_phrase("Computers are getting faster", &["computer".to_owned()]),
            None,
            "single-word phrase must not match simple plural"
        );
    }

    #[test]
    fn wake_prompt_hint_extracts_distinct_names_without_greetings() {
        assert_eq!(wake_prompt_hint(&["hey tasuke".into()]).as_deref(), Some("Tasuke"));
        assert_eq!(
            wake_prompt_hint(&["hey tasuke".into(), "ok tasuke".into(), "hey jarvis".into()]).as_deref(),
            Some("Tasuke, Jarvis")
        );
        assert_eq!(wake_prompt_hint(&[]), None);
    }

    #[test]
    fn koe_client_retries_transcribe_pcm_without_prompt_on_older_koe() {
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("tasuke-koe-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("koe.sock");
        let pcm = dir.join("clip.pcm");
        fs::write(&pcm, [0u8; 640]).unwrap();

        let listener = UnixListener::bind(&sock).unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let seen_bg = seen.clone();
        let srv = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                seen_bg.lock().unwrap().push(req.clone());
                let resp = if attempt == 0 && req["capture"].get("prompt").is_some() {
                    serde_json::json!({
                        "version": 1,
                        "ok": false,
                        "error": "unknown field `prompt`, expected `token` or `path`"
                    })
                } else {
                    serde_json::json!({ "version": 1, "ok": true, "capture": { "done": false } })
                };
                writeln!(stream, "{resp}").unwrap();
            }
        });

        let client = KoeClient::new(&sock);
        client.transcribe_pcm_with_prompt("tok-1", &pcm, Some("Tasuke")).unwrap();
        srv.join().unwrap();

        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["capture"]["prompt"].as_str(), Some("Tasuke"));
        assert!(calls[1]["capture"].get("prompt").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wake_monitor_stream_handles_no_speech_health_fuzzy_one_shot_and_bare_wake() {
        use std::os::unix::net::UnixListener;

        let dir = std::env::temp_dir().join(format!("tasuke-wake-stream-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let voice_dir = dir.join("voice");
        fs::create_dir_all(&voice_dir).unwrap();
        let sock = dir.join("koe.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let prompts_seen = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
        let prompts_bg = prompts_seen.clone();
        let responses = std::collections::VecDeque::from([
            (None, Some("no speech recognized".to_owned())),
            (Some("Hey Tassuke, check my GPU".to_owned()), None),
            (Some("Hey Taseke.".to_owned()), None),
        ]);
        let srv = thread::spawn(move || {
            let mut queue = responses;
            let mut active: Option<(String, Option<String>, Option<String>)> = None;
            while !queue.is_empty() || active.is_some() {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let cmd = req["capture"]["command"].as_str().unwrap_or("");
                let resp = match cmd {
                    "transcribe-pcm" => {
                        let tok = req["capture"]["token"].as_str().unwrap().to_owned();
                        prompts_bg
                            .lock()
                            .unwrap()
                            .push(req["capture"].get("prompt").and_then(|v| v.as_str()).map(str::to_owned));
                        let (text, err) = queue.pop_front().unwrap();
                        active = Some((tok, text, err));
                        serde_json::json!({ "version": 1, "ok": true, "capture": { "done": false } })
                    }
                    "poll" => {
                        let (_, text, err) = active.take().unwrap();
                        serde_json::json!({
                            "version": 1,
                            "ok": true,
                            "capture": { "done": true, "text": text, "error": err }
                        })
                    }
                    _ => serde_json::json!({ "version": 1, "ok": true, "capture": { "done": true } }),
                };
                writeln!(stream, "{resp}").unwrap();
            }
        });

        let quiet: Vec<u8> = (0..CHUNK_SAMPLES).flat_map(|_| 40_i16.to_ne_bytes()).collect();
        let loud: Vec<u8> =
            (0..CHUNK_SAMPLES).flat_map(|i| if i % 2 == 0 { 6000_i16 } else { -6000_i16 }.to_ne_bytes()).collect();
        let mut pcm_stream = Vec::new();
        for _ in 0..3 {
            for _ in 0..20 {
                pcm_stream.extend_from_slice(&quiet);
            }
            for _ in 0..25 {
                pcm_stream.extend_from_slice(&loud);
            }
            for _ in 0..35 {
                pcm_stream.extend_from_slice(&quiet);
            }
        }

        let mut cfg = VoiceConfig::default();
        cfg.speech_threshold = 0.02;
        cfg.silence_seconds = 0.5;
        cfg.wake_phrases = vec!["hey tasuke".into()];
        cfg.koe_socket = Some(sock.clone());

        let koe = KoeClient::new(&sock);
        let seq = AtomicU64::new(1);
        let stop = Arc::new(AtomicBool::new(false));
        let healthy = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::new(AtomicBool::new(false));
        let capture_count = Arc::new(AtomicU64::new(0));
        let utterances = Arc::new(std::sync::Mutex::new(Vec::<(String, Option<u64>)>::new()));

        let cap_cb = capture_count.clone();
        let utt_cb = utterances.clone();
        let phrases = cfg.wake_phrases.clone();
        run_wake_monitor_stream(
            io::Cursor::new(pcm_stream),
            &cfg,
            &koe,
            &voice_dir,
            &seq,
            &stop,
            &healthy,
            &shutdown,
            &|| false,
            &move || phrases.clone(),
            &move || Some(cap_cb.fetch_add(1, Ordering::SeqCst) + 1),
            &move |cmd, frame| {
                utt_cb.lock().unwrap().push((cmd, frame));
            },
        );
        srv.join().unwrap();

        assert!(healthy.load(Ordering::SeqCst), "'no speech recognized' must not mark wake monitor unhealthy");
        assert_eq!(
            *prompts_seen.lock().unwrap(),
            vec![Some("Tasuke".into()), Some("Tasuke".into()), Some("Tasuke".into())]
        );
        // Only the one-shot wake command triggers preflight capture; bare wake skips it.
        assert_eq!(capture_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            *utterances.lock().unwrap(),
            vec![("check my GPU".to_owned(), Some(1)), (String::new(), None)]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
