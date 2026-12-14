//! Streaming text-to-speech playback with sentence chunking, markdown
//! cleanup, pluggable backends (Piper, OpenAI / Kokoro-FastAPI PCM,
//! command fallback), and instant barge-in cancellation.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tasuke_models::{ChatGptStatus, CloudProvider, Paths, chatgpt, secrets};

use crate::kokoro::{self, Kokoro};
use crate::pocket::{self, Pocket};

/// Default OpenAI `/v1/audio/speech` API base URL.
pub const DEFAULT_OPENAI_SPEECH_BASE_URL: &str = "https://api.openai.com/v1";

/// Built-in voices supported by OpenAI's `gpt-4o-mini-tts` `/v1/audio/speech` API.
pub const OPENAI_VOICES: &[(&str, &str)] = &[
    ("nova", "Nova · Bright"),
    ("coral", "Coral · Warm"),
    ("alloy", "Alloy · Neutral"),
    ("ash", "Ash · Crisp"),
    ("echo", "Echo · Smooth"),
    ("fable", "Fable · Expressive"),
    ("onyx", "Onyx · Deep"),
    ("sage", "Sage · Calm"),
    ("shimmer", "Shimmer · Soft"),
    ("ballad", "Ballad · Melodic"),
    ("verse", "Verse · Natural"),
];

/// Curated English voices for Gradium Phonon 31M (`gradium/phonon-voices`, Apache-2.0).
pub const PHONON_VOICES: &[(&str, &str)] = &[
    ("Zoey", "Zoey · US F"),
    ("Juniper", "Juniper · US F"),
    ("Everly", "Everly · US F"),
    ("Harper", "Harper · US F"),
    ("Easton", "Easton · US M"),
    ("Micah", "Micah · US M"),
    ("Trevor", "Trevor · US M"),
    ("Maeve", "Maeve · UK F"),
    ("Alfie", "Alfie · UK M"),
];

/// Preset speakers for `Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice` / `1.7B-CustomVoice` (Apache-2.0).
pub const QWEN3_VOICES: &[(&str, &str)] = &[
    ("ryan", "Ryan · US M"),
    ("aiden", "Aiden · US M"),
    ("vivian", "Vivian · Bright F"),
    ("serena", "Serena · Warm F"),
    ("sohee", "Sohee · Warm F"),
    ("ono_anna", "Anna · Crisp F"),
    ("dylan", "Dylan · Smooth M"),
    ("eric", "Eric · Lively M"),
    ("uncle_fu", "Fu · Deep M"),
];

/// Curated reference voices for `ResembleAI/chatterbox-turbo-ONNX` (MIT).
pub const CHATTERBOX_VOICES: &[(&str, &str)] = &[
    ("bria", "Bria · US F"),
    ("harper", "Harper · US F"),
    ("hadley", "Hadley · US F"),
    ("trevor", "Trevor · US M"),
    ("elodie", "Elodie · UK F"),
    ("teddy", "Teddy · UK M"),
];

/// Whether `base_url` points at OpenAI's official hosted API (which requires a
/// Platform API key for `/v1/audio/speech`) rather than a custom local server.
pub fn is_default_openai_base_url(base_url: &str) -> bool {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(DEFAULT_OPENAI_SPEECH_BASE_URL)
        || trimmed.eq_ignore_ascii_case("https://api.openai.com")
}

/// Which TTS engine synthesizes spoken replies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsBackend {
    /// Auto-detect strictly local engines: Kokoro-82M via sherpa-onnx (CPU) ->
    /// Pocket TTS -> Phonon 31M -> Piper -> system speech command. Never sends
    /// spoken replies to a cloud API unless OpenAI Speech is explicitly chosen.
    /// `espeak-ng` / `spd-say` -> silent.
    #[default]
    Auto,
    /// Local Kokoro-82M neural voice through `sherpa-onnx` (`dlopen`ed on CPU,
    /// zero GPU VRAM contention).
    Kokoro,
    /// Kyutai Pocket TTS (100M, CPU, zero-shot voice clips via `sherpa-onnx`,
    /// zero GPU VRAM).
    #[serde(rename = "pocket", alias = "pocket_tts")]
    Pocket,
    /// Gradium Phonon 31M (CPU, Apache-2.0 via local `tasuke-tts-phonon` worker,
    /// zero GPU VRAM).
    #[serde(rename = "phonon", alias = "phonon_31m")]
    Phonon,
    /// Alibaba Qwen3-TTS-12Hz (0.6B/1.7B, GPU CUDA via idle-unloading
    /// `tasuke-tts-qwen3` worker).
    #[serde(rename = "qwen3", alias = "qwen3_tts")]
    Qwen3,
    /// Resemble AI Chatterbox Turbo (350M, GPU CUDA via idle-unloading
    /// `tasuke-tts-chatterbox` worker).
    #[serde(rename = "chatterbox", alias = "chatterbox_turbo")]
    Chatterbox,
    /// Local `piper` binary streaming raw PCM into `pw-play`.
    Piper,
    /// OpenAI-compatible `/v1/audio/speech` returning raw 24 kHz s16 PCM
    /// (works with OpenAI TTS or local Kokoro-FastAPI).
    #[serde(rename = "openai_speech", alias = "openai", alias = "open_ai_speech")]
    OpenAiSpeech,
    /// Custom command (e.g. `["espeak-ng", "-s", "175"]` or `["spd-say", "-w"]`).
    Command,
    /// Silent (HUD/transcript only).
    Disabled,
}

impl TtsBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            TtsBackend::Auto => "auto",
            TtsBackend::Kokoro => "kokoro",
            TtsBackend::Pocket => "pocket",
            TtsBackend::Phonon => "phonon",
            TtsBackend::Qwen3 => "qwen3",
            TtsBackend::Chatterbox => "chatterbox",
            TtsBackend::Piper => "piper",
            TtsBackend::OpenAiSpeech => "openai_speech",
            TtsBackend::Command => "command",
            TtsBackend::Disabled => "disabled",
        }
    }

    pub fn parse(s: &str) -> Option<TtsBackend> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "auto" | "automatic" => Some(TtsBackend::Auto),
            "kokoro" => Some(TtsBackend::Kokoro),
            "pocket" | "pocket_tts" => Some(TtsBackend::Pocket),
            "phonon" | "phonon_31m" => Some(TtsBackend::Phonon),
            "qwen3" | "qwen3_tts" => Some(TtsBackend::Qwen3),
            "chatterbox" | "chatterbox_turbo" => Some(TtsBackend::Chatterbox),
            "piper" => Some(TtsBackend::Piper),
            "openai" | "openai_speech" | "open_ai_speech" => Some(TtsBackend::OpenAiSpeech),
            "command" | "system" => Some(TtsBackend::Command),
            "disabled" | "muted" | "off" | "none" => Some(TtsBackend::Disabled),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TtsBackend::Auto => "Automatic (local)",
            TtsBackend::Kokoro => "Kokoro (local CPU)",
            TtsBackend::Pocket => "Pocket TTS (local CPU)",
            TtsBackend::Phonon => "Phonon 31M (local CPU)",
            TtsBackend::Qwen3 => "Qwen3-TTS (local GPU)",
            TtsBackend::Chatterbox => "Chatterbox Turbo (local GPU)",
            TtsBackend::Piper => "Piper (local)",
            TtsBackend::OpenAiSpeech => "OpenAI Speech (cloud)",
            TtsBackend::Command => "System speech",
            TtsBackend::Disabled => "Muted",
        }
    }

    pub fn label_for_str(s: &str) -> String {
        TtsBackend::parse(s).map(|b| b.label().to_owned()).unwrap_or_else(|| s.to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TtsConfig {
    pub backend: TtsBackend,
    /// Kokoro voice name (e.g. `"af_heart"`, `"bm_george"`) or speaker ID (`"3"`).
    pub kokoro_voice: String,
    /// Optional override for Kokoro model directory (`TASUKE_KOKORO`).
    pub kokoro_dir: Option<PathBuf>,
    /// Optional override for `libsherpa-onnx-c-api.so` (`TASUKE_SHERPA_ONNX`).
    pub sherpa_onnx_lib: Option<PathBuf>,
    /// CPU threads for Kokoro / Pocket ONNX inference (default 2 so games stay smooth).
    pub kokoro_threads: i32,
    /// Pocket TTS reference voice name (e.g. `"bria"`, `"zoey"`) or `.wav` path.
    pub pocket_voice: String,
    /// Optional override for Pocket TTS model directory (`TASUKE_POCKET_TTS`).
    pub pocket_dir: Option<PathBuf>,
    /// Phonon 31M voice name (e.g. `"Zoey"`, `"Easton"`).
    pub phonon_voice: String,
    /// Optional override for Phonon 31M model directory (`TASUKE_PHONON_TTS`).
    pub phonon_dir: Option<PathBuf>,
    /// Qwen3-TTS preset speaker (e.g. `"ryan"`, `"serena"`, `"vivian"`).
    pub qwen3_voice: String,
    /// Optional override for Qwen3-TTS model directory (`TASUKE_QWEN3_TTS`).
    pub qwen3_dir: Option<PathBuf>,
    /// Optional natural-language style instruction for Qwen3-TTS (1.7B CustomVoice).
    pub qwen3_instruct: String,
    /// Chatterbox Turbo reference voice name (e.g. `"bria"`, `"zoey"`) or `.wav` path.
    pub chatterbox_voice: String,
    /// Optional override for Chatterbox Turbo model directory (`TASUKE_CHATTERBOX_TTS`).
    pub chatterbox_dir: Option<PathBuf>,
    /// Seconds of idle time before managed local TTS workers (especially GPU
    /// workers for Qwen3 / Chatterbox) exit to release VRAM (default 300 s).
    pub worker_idle_seconds: u64,
    pub piper_model: Option<PathBuf>,
    pub piper_rate: u32,
    pub openai_base_url: String,
    pub openai_model: String,
    pub openai_voice: String,
    pub speed: f32,
    pub command: Vec<String>,
}

impl Default for TtsConfig {
    fn default() -> TtsConfig {
        TtsConfig {
            backend: TtsBackend::Auto,
            kokoro_voice: "af_heart".into(),
            kokoro_dir: None,
            sherpa_onnx_lib: None,
            kokoro_threads: 2,
            pocket_voice: "bria".into(),
            pocket_dir: None,
            phonon_voice: "Zoey".into(),
            phonon_dir: None,
            qwen3_voice: "ryan".into(),
            qwen3_dir: None,
            qwen3_instruct: String::new(),
            chatterbox_voice: "bria".into(),
            chatterbox_dir: None,
            worker_idle_seconds: 300,
            piper_model: None,
            piper_rate: 22_050,
            openai_base_url: DEFAULT_OPENAI_SPEECH_BASE_URL.into(),
            openai_model: "gpt-4o-mini-tts".into(),
            openai_voice: "nova".into(),
            speed: 1.0,
            command: Vec::new(),
        }
    }
}

/// Incrementally turns streaming LLM `TextDelta` fragments into clean spoken
/// sentences as soon as a natural boundary is reached.
#[derive(Default, Debug)]
pub struct SentenceChunker {
    buf: String,
    in_code_fence: bool,
}

impl SentenceChunker {
    pub fn new() -> SentenceChunker {
        SentenceChunker::default()
    }

    /// Push a streaming delta and collect any complete spoken sentences ready
    /// to synthesize immediately.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        self.drain(false)
    }

    /// Flush whatever remains when the turn finishes.
    pub fn flush(&mut self) -> Option<String> {
        let mut out = self.drain(true);
        if !self.buf.trim().is_empty() && !self.in_code_fence {
            let tail = std::mem::take(&mut self.buf);
            let cleaned = clean_for_speech(&tail);
            if !cleaned.is_empty() {
                out.push(cleaned);
            }
        } else {
            self.buf.clear();
        }
        if out.is_empty() { None } else { Some(out.join(" ")) }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.in_code_fence = false;
    }

    fn drain(&mut self, final_flush: bool) -> Vec<String> {
        let mut sentences = Vec::new();
        loop {
            // Handle fenced code blocks (``` ... ```) without reading code aloud.
            if let Some(fence_pos) = self.buf.find("```") {
                if !self.in_code_fence {
                    let before = self.buf[..fence_pos].to_owned();
                    let cleaned = clean_for_speech(&before);
                    if !cleaned.is_empty() {
                        sentences.push(cleaned);
                    }
                    // Consume past the opening fence line if complete, else wait unless flushing.
                    let rest = &self.buf[fence_pos + 3..];
                    if let Some(nl) = rest.find('\n') {
                        self.buf = rest[nl + 1..].to_owned();
                        self.in_code_fence = true;
                        continue;
                    } else if final_flush {
                        self.buf.clear();
                        self.in_code_fence = true;
                        break;
                    } else {
                        // Keep the partial opening fence line until newline arrives.
                        self.buf = self.buf[fence_pos..].to_owned();
                        break;
                    }
                } else {
                    // Closing fence: discard code block contents.
                    self.buf = self.buf[fence_pos + 3..].to_owned();
                    self.in_code_fence = false;
                    continue;
                }
            }
            if self.in_code_fence {
                // Keep only the last 2 bytes in case a closing ``` splits across chunks.
                if self.buf.len() > 2 {
                    let keep_from = self.buf.len() - 2;
                    let mut start = keep_from;
                    while start < self.buf.len() && !self.buf.is_char_boundary(start) {
                        start += 1;
                    }
                    self.buf = self.buf[start..].to_owned();
                }
                break;
            }

            if let Some(cut) = find_sentence_cut(&self.buf) {
                let raw = self.buf[..cut].to_owned();
                self.buf = self.buf[cut..].trim_start().to_owned();
                let cleaned = clean_for_speech(&raw);
                if !cleaned.is_empty() {
                    sentences.push(cleaned);
                }
            } else {
                break;
            }
        }
        sentences
    }
}

fn find_sentence_cut(s: &str) -> Option<usize> {
    // 1. Paragraph break (\n\n) always flushes what came before.
    if let Some(p) = s.find("\n\n") {
        let end = p + 2;
        if !s[..p].trim().is_empty() {
            return Some(end);
        }
    }

    // 2. Sentence-ending punctuation followed by whitespace (avoiding decimals,
    //    ellipses, and common abbreviations).
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        if !matches!(ch, '.' | '!' | '?') {
            continue;
        }
        let next_idx = idx + ch.len_utf8();
        let next = s[next_idx..].chars().next();
        if !next.is_some_and(|c| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']')) {
            continue;
        }
        // Skip ellipses ("...") and decimals ("3.5" or "v1.2").
        if ch == '.' {
            if idx > 0 && bytes[idx - 1] == b'.' {
                continue;
            }
            if next == Some('.') {
                continue;
            }
            if idx > 0 && bytes[idx - 1].is_ascii_digit() {
                if s[next_idx..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    continue;
                }
                // Numbered list marker like "1. " at the start of a line.
                let line_start = s[..idx].rfind('\n').map_or(0, |p| p + 1);
                if s[line_start..idx].trim().chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
            }
            if is_abbreviation(&s[..=idx]) {
                continue;
            }
        }
        // Require a minimal length so tiny fragments don't stutter.
        if s[..=idx].trim().len() >= 12 {
            // Advance past any closing quote/paren right after punctuation.
            let mut cut = next_idx;
            while let Some(c) = s[cut..].chars().next() {
                if matches!(c, '"' | '\'' | ')' | ']') {
                    cut += c.len_utf8();
                } else {
                    break;
                }
            }
            if s[cut..].chars().next().is_some_and(char::is_whitespace) {
                return Some(cut);
            }
        }
    }

    // 3. Long-clause fallback: if >160 chars without a period, cut at a comma/semicolon/colon.
    if s.len() >= 160 {
        for (idx, ch) in s.char_indices().skip(80) {
            if matches!(ch, ',' | ';' | ':' | '—') {
                let next_idx = idx + ch.len_utf8();
                if s[next_idx..].chars().next().is_some_and(char::is_whitespace) {
                    return Some(next_idx);
                }
            }
        }
    }
    None
}

fn is_abbreviation(prefix: &str) -> bool {
    const ABBREVS: &[&str] = &["e.g.", "i.e.", "vs.", "etc.", "dr.", "mr.", "mrs.", "ms.", "st.", "no.", "approx."];
    let lower = prefix.trim_end().to_ascii_lowercase();
    ABBREVS.iter().any(|a| {
        lower.ends_with(a)
            && lower
                .len()
                .checked_sub(a.len())
                .and_then(|i| lower[..i].chars().next_back())
                .is_none_or(|c| !c.is_alphanumeric())
    })
}

/// Strip markdown syntax and noisy URLs so TTS sounds natural.
pub fn clean_for_speech(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut t = line.trim();
        if t.is_empty() {
            continue;
        }
        // Skip markdown table divider rows.
        if t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ')) {
            continue;
        }
        // Strip leading markdown headings / quote markers / list bullets.
        while let Some(rest) = t.strip_prefix('#') {
            t = rest.trim_start();
        }
        while let Some(rest) = t.strip_prefix('>') {
            t = rest.trim_start();
        }
        if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("• ")) {
            t = rest.trim_start();
        } else if let Some((num, rest)) = t.split_once(". ")
            && !num.is_empty()
            && num.len() <= 3
            && num.chars().all(|c| c.is_ascii_digit())
        {
            t = rest.trim_start();
        }

        let t = replace_markdown_links(t);
        let t = strip_bare_urls(&t);
        let t = t
            .replace("**", "")
            .replace("__", "")
            .replace("~~", "")
            .replace('`', "")
            .replace('|', ", ");
        // Remove standalone italic asterisks around words.
        let t = strip_emphasis_asterisks(&t);
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() {
            lines.push(t);
        }
    }
    lines.join(" ")
}

fn replace_markdown_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find("](") {
            let label = &after_open[..close];
            let after_mid = &after_open[close + 2..];
            if let Some(end_paren) = after_mid.find(')') {
                out.push_str(label);
                rest = &after_mid[end_paren + 1..];
                continue;
            }
        }
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn strip_bare_urls(s: &str) -> String {
    s.split_whitespace()
        .filter(|tok| {
            let trimmed = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | ',' | '.'));
            !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_emphasis_asterisks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c == '*' {
            let prev_space = i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '"');
            let next_space = i + 1 >= chars.len()
                || chars[i + 1].is_whitespace()
                || matches!(chars[i + 1], '.' | ',' | '!' | '?' | ')' | '"' | ':');
            if prev_space || next_space {
                continue;
            }
        }
        out.push(c);
    }
    out
}

type SpeechSink = Arc<dyn Fn(&str, &AtomicU64, u64) + Send + Sync>;
type SpeakingHook = Arc<dyn Fn(bool) + Send + Sync>;
type ErrorHook = Arc<dyn Fn(Option<String>) + Send + Sync>;

struct SpeechItem {
    generation: u64,
    text: String,
    started: Option<SyncSender<Result<(), String>>>,
}

struct QueueState {
    items: VecDeque<SpeechItem>,
    shutdown: bool,
}

fn notify_started(
    slot: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
    res: Result<(), String>,
) {
    if res.is_ok()
        && let Some(t0) = started_at.take()
    {
        let ms = t0.elapsed().as_millis().clamp(1, u64::MAX as u128) as u64;
        latency_out.store(ms, Ordering::SeqCst);
    }
    if let Some(tx) = slot.take() {
        let _ = tx.send(res);
    }
}

/// Which managed local speech worker binary is currently running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalWorkerKind {
    Phonon,
    Qwen3,
    Chatterbox,
}

impl LocalWorkerKind {
    fn from_backend(b: TtsBackend) -> Option<LocalWorkerKind> {
        match b {
            TtsBackend::Phonon => Some(LocalWorkerKind::Phonon),
            TtsBackend::Qwen3 => Some(LocalWorkerKind::Qwen3),
            TtsBackend::Chatterbox => Some(LocalWorkerKind::Chatterbox),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            LocalWorkerKind::Phonon => "Phonon 31M",
            LocalWorkerKind::Qwen3 => "Qwen3-TTS",
            LocalWorkerKind::Chatterbox => "Chatterbox Turbo",
        }
    }

    fn bin_name(self) -> &'static str {
        match self {
            LocalWorkerKind::Phonon => "tasuke-tts-phonon",
            LocalWorkerKind::Qwen3 => "tasuke-tts-qwen3",
            LocalWorkerKind::Chatterbox => "tasuke-tts-chatterbox",
        }
    }

    fn bin_env(self) -> &'static str {
        match self {
            LocalWorkerKind::Phonon => "TASUKE_TTS_PHONON_BIN",
            LocalWorkerKind::Qwen3 => "TASUKE_TTS_QWEN3_BIN",
            LocalWorkerKind::Chatterbox => "TASUKE_TTS_CHATTERBOX_BIN",
        }
    }

    fn model_env(self) -> &'static str {
        match self {
            LocalWorkerKind::Phonon => "TASUKE_PHONON_TTS",
            LocalWorkerKind::Qwen3 => "TASUKE_QWEN3_TTS",
            LocalWorkerKind::Chatterbox => "TASUKE_CHATTERBOX_TTS",
        }
    }

    fn default_subdirs(self) -> &'static [&'static str] {
        match self {
            LocalWorkerKind::Phonon => &["phonon-31m-en", "phonon"],
            LocalWorkerKind::Qwen3 => &["qwen3-tts-0.6b", "qwen3-tts-1.7b", "qwen3-tts"],
            LocalWorkerKind::Chatterbox => &["chatterbox-turbo", "chatterbox"],
        }
    }

    fn model_name(self) -> &'static str {
        match self {
            LocalWorkerKind::Phonon => "phonon-31m",
            LocalWorkerKind::Qwen3 => "qwen3-tts",
            LocalWorkerKind::Chatterbox => "chatterbox-turbo",
        }
    }
}

fn find_worker_binary(kind: LocalWorkerKind) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(kind.bin_env()).filter(|v| !v.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Some(p) = find_on_path(kind.bin_name()) {
        return Some(p);
    }
    let user_bin = pocket::tts_data_dir()?.join("bin").join(kind.bin_name());
    user_bin.is_file().then_some(user_bin)
}

fn find_worker_model_dir(kind: LocalWorkerKind, override_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = override_dir
        && p.is_dir()
    {
        return Some(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os(kind.model_env()).filter(|v| !v.is_empty()) {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let base = pocket::tts_data_dir()?;
    for sub in kind.default_subdirs() {
        let p = base.join(sub);
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

/// Public readiness probe for GUI / CLI status displays.
pub fn local_engine_available(backend: TtsBackend, cfg: &TtsConfig) -> bool {
    match backend {
        TtsBackend::Kokoro => {
            kokoro::find_paths(cfg.kokoro_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).is_some()
        }
        TtsBackend::Pocket => {
            pocket::find_paths(cfg.pocket_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).is_some()
        }
        TtsBackend::Phonon => {
            find_worker_binary(LocalWorkerKind::Phonon).is_some()
                && find_worker_model_dir(LocalWorkerKind::Phonon, cfg.phonon_dir.as_deref()).is_some()
        }
        TtsBackend::Qwen3 => {
            find_worker_binary(LocalWorkerKind::Qwen3).is_some()
                && find_worker_model_dir(LocalWorkerKind::Qwen3, cfg.qwen3_dir.as_deref()).is_some()
        }
        TtsBackend::Chatterbox => {
            find_worker_binary(LocalWorkerKind::Chatterbox).is_some()
                && find_worker_model_dir(LocalWorkerKind::Chatterbox, cfg.chatterbox_dir.as_deref()).is_some()
        }
        _ => true,
    }
}

/// Managed local loopback HTTP worker process (`tasuke-tts-phonon`,
/// `tasuke-tts-qwen3`, or `tasuke-tts-chatterbox`). Exiting the process
/// guarantees 100% of GPU VRAM is released on idle or engine switch.
struct LocalSpeechWorker {
    kind: LocalWorkerKind,
    model_dir: PathBuf,
    port: u16,
    child: Child,
    last_used: Instant,
}

impl LocalSpeechWorker {
    fn spawn(kind: LocalWorkerKind, bin: &Path, model_dir: &Path) -> io::Result<LocalSpeechWorker> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let mut child = Command::new(bin)
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "--model-dir"])
            .arg(model_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::other(format!("spawning {}: {e}", bin.display())))?;

        // Continuously drain worker stderr so the pipe buffer can never fill
        // and block long-lived workers, while retaining recent lines for
        // startup failure diagnostics.
        let recent_err = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let buf_ref = recent_err.clone();
            let tag = kind.bin_name();
            let _ = thread::Builder::new().name(format!("tasuke-{tag}-log")).spawn(move || {
                use std::io::BufRead;
                let reader = io::BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    eprintln!("[{tag}] {line}");
                    let mut guard = buf_ref.lock().unwrap_or_else(|e| e.into_inner());
                    if !guard.is_empty() {
                        guard.push('\n');
                    }
                    guard.push_str(&line);
                    if guard.len() > 2048 {
                        let cut = guard.len() - 1024;
                        let start = guard.ceil_char_boundary(cut);
                        guard.drain(..start);
                    }
                }
            });
        }

        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_millis(500)))
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .new_agent();
        let health_url = format!("http://127.0.0.1:{port}/health");
        let models_url = format!("http://127.0.0.1:{port}/v1/models");
        let deadline = Instant::now() + Duration::from_secs(60);

        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                thread::sleep(Duration::from_millis(30));
                let err = recent_err.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let tail: String = err.trim().chars().rev().take(360).collect::<String>().chars().rev().collect();
                let detail = if tail.is_empty() { format!("exited with {status}") } else { tail };
                return Err(io::Error::other(format!("{} failed to start: {detail}", kind.label())));
            }
            if let Ok(resp) = agent.get(&health_url).call() {
                let code = resp.status().as_u16();
                if code == 200 {
                    eprintln!("tasuke-daemon: started {} worker on 127.0.0.1:{port}", kind.label());
                    return Ok(LocalSpeechWorker {
                        kind,
                        model_dir: model_dir.to_path_buf(),
                        port,
                        child,
                        last_used: Instant::now(),
                    });
                }
                if code == 404
                    && let Ok(mresp) = agent.get(&models_url).call()
                    && mresp.status().as_u16() == 200
                {
                    eprintln!("tasuke-daemon: started {} worker on 127.0.0.1:{port}", kind.label());
                    return Ok(LocalSpeechWorker {
                        kind,
                        model_dir: model_dir.to_path_buf(),
                        port,
                        child,
                        last_used: Instant::now(),
                    });
                }
            }
            thread::sleep(Duration::from_millis(120));
        }

        let _ = child.kill();
        let _ = child.wait();
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{} worker did not become ready within 60 s", kind.label()),
        ))
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    fn stop(mut self) {
        let pid = self.child.id() as libc::pid_t;
        // SAFETY: pid belongs to our spawned worker child process.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                eprintln!("tasuke-daemon: stopped {} worker", self.kind.label());
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        eprintln!("tasuke-daemon: stopped {} worker", self.kind.label());
    }
}

impl Drop for LocalSpeechWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Persistent single-worker TTS playback queue with instant barge-in interrupt,
/// resident CPU engines (Kokoro, Pocket), and idle-unloading local GPU workers
/// (Qwen3-TTS, Chatterbox Turbo, Phonon 31M).
pub struct SpeechPlayer {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    config: Arc<Mutex<TtsConfig>>,
    paths: Paths,
    generation: Arc<AtomicU64>,
    speaking: Arc<AtomicBool>,
    last_latency_ms: Arc<AtomicU64>,
    active_pids: Arc<Mutex<Vec<u32>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SpeechPlayer {
    pub fn start(config: TtsConfig, on_speaking: Option<SpeakingHook>) -> SpeechPlayer {
        SpeechPlayer::start_with_callbacks(config, Paths::from_env(), on_speaking, None)
    }

    pub fn start_with_callbacks(
        config: TtsConfig,
        paths: Paths,
        on_speaking: Option<SpeakingHook>,
        on_error: Option<ErrorHook>,
    ) -> SpeechPlayer {
        let shared_cfg = Arc::new(Mutex::new(config));
        let active_pids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new((Mutex::new(QueueState { items: VecDeque::new(), shutdown: false }), Condvar::new()));
        let generation = Arc::new(AtomicU64::new(0));
        let speaking = Arc::new(AtomicBool::new(false));
        let last_latency_ms = Arc::new(AtomicU64::new(0));

        let q_bg = queue.clone();
        let cfg_bg = shared_cfg.clone();
        let paths_bg = paths.clone();
        let gen_bg = generation.clone();
        let spk_bg = speaking.clone();
        let lat_bg = last_latency_ms.clone();
        let pids_bg = active_pids.clone();

        let worker = thread::Builder::new()
            .name("tasuke-tts".into())
            .spawn(move || {
                let mut was_speaking = false;
                let mut kokoro_engine: Option<Kokoro> = None;
                let mut pocket_engine: Option<Pocket> = None;
                let mut local_worker: Option<LocalSpeechWorker> = None;
                loop {
                    let item = {
                        let (lock, cv) = &*q_bg;
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while st.items.is_empty() && !st.shutdown {
                            if was_speaking {
                                was_speaking = false;
                                spk_bg.store(false, Ordering::SeqCst);
                                if let Some(cb) = &on_speaking {
                                    cb(false);
                                }
                            }
                            let cfg_now = cfg_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            // Immediately release any local worker if the user switched away from its engine.
                            let wanted = LocalWorkerKind::from_backend(effective_backend(&cfg_now));
                            if let Some(ref w) = local_worker
                                && Some(w.kind) != wanted
                            {
                                drop(st);
                                if let Some(old) = local_worker.take() {
                                    old.stop();
                                }
                                st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                continue;
                            }
                            // Unload idle managed local worker (frees 100% of GPU VRAM).
                            if let Some(ref w) = local_worker {
                                let idle_limit = Duration::from_secs(cfg_now.worker_idle_seconds.max(15));
                                let elapsed = w.last_used.elapsed();
                                if elapsed >= idle_limit {
                                    drop(st);
                                    if let Some(old) = local_worker.take() {
                                        eprintln!(
                                            "tasuke-daemon: unloading idle {} worker after {}s",
                                            old.kind.label(),
                                            idle_limit.as_secs()
                                        );
                                        old.stop();
                                    }
                                    st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                    continue;
                                }
                                let wait_for = (idle_limit - elapsed).min(Duration::from_secs(5));
                                let (guard, _) = cv.wait_timeout(st, wait_for).unwrap_or_else(|e| e.into_inner());
                                st = guard;
                            } else {
                                st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                            }
                        }
                        if st.shutdown {
                            break;
                        }
                        st.items.pop_front()
                    };
                    let Some(mut item) = item else { continue };
                    let item_gen = item.generation;
                    let mut started_at = Some(Instant::now());
                    if gen_bg.load(Ordering::SeqCst) != item_gen {
                        notify_started(&mut item.started, &lat_bg, &mut started_at, Err("speech was interrupted".into()));
                        continue;
                    }
                    let cfg = cfg_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if effective_backend(&cfg) == TtsBackend::Disabled {
                        notify_started(&mut item.started, &lat_bg, &mut started_at, Ok(()));
                        continue;
                    }
                    if !was_speaking {
                        was_speaking = true;
                        spk_bg.store(true, Ordering::SeqCst);
                        if let Some(cb) = &on_speaking {
                            cb(true);
                        }
                    }
                    match synthesize_and_play(
                        &cfg,
                        &paths_bg,
                        &mut kokoro_engine,
                        &mut pocket_engine,
                        &mut local_worker,
                        &item.text,
                        &gen_bg,
                        item_gen,
                        &pids_bg,
                        &mut item.started,
                        &lat_bg,
                        &mut started_at,
                    ) {
                        Ok(()) => {
                            notify_started(&mut item.started, &lat_bg, &mut started_at, Ok(()));
                            if let Some(cb) = &on_error {
                                cb(None);
                            }
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            eprintln!("tasuke-daemon: tts error: {msg}");
                            log::warn!("tasuke tts error: {msg}");
                            notify_started(&mut item.started, &lat_bg, &mut started_at, Err(msg.clone()));
                            if let Some(cb) = &on_error {
                                cb(Some(msg));
                            }
                        }
                    }
                }
                if let Some(old) = local_worker.take() {
                    old.stop();
                }
                if was_speaking {
                    spk_bg.store(false, Ordering::SeqCst);
                    if let Some(cb) = &on_speaking {
                        cb(false);
                    }
                }
            })
            .ok();

        SpeechPlayer {
            queue,
            config: shared_cfg,
            paths,
            generation,
            speaking,
            last_latency_ms,
            active_pids,
            worker: Mutex::new(worker),
        }
    }

    /// Construct a player backed by a custom sink (used in unit tests).
    pub fn with_sink(sink: SpeechSink, on_speaking: Option<SpeakingHook>) -> SpeechPlayer {
        let queue = Arc::new((Mutex::new(QueueState { items: VecDeque::new(), shutdown: false }), Condvar::new()));
        let generation = Arc::new(AtomicU64::new(0));
        let speaking = Arc::new(AtomicBool::new(false));
        let last_latency_ms = Arc::new(AtomicU64::new(0));
        let active_pids = Arc::new(Mutex::new(Vec::new()));

        let q_bg = queue.clone();
        let gen_bg = generation.clone();
        let spk_bg = speaking.clone();
        let lat_bg = last_latency_ms.clone();

        let worker = thread::Builder::new()
            .name("tasuke-tts-test".into())
            .spawn(move || {
                let mut was_speaking = false;
                loop {
                    let item = {
                        let (lock, cv) = &*q_bg;
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while st.items.is_empty() && !st.shutdown {
                            if was_speaking {
                                was_speaking = false;
                                spk_bg.store(false, Ordering::SeqCst);
                                if let Some(cb) = &on_speaking {
                                    cb(false);
                                }
                            }
                            st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                        if st.shutdown {
                            break;
                        }
                        st.items.pop_front()
                    };
                    let Some(mut item) = item else { continue };
                    let item_gen = item.generation;
                    let mut started_at = Some(Instant::now());
                    if gen_bg.load(Ordering::SeqCst) != item_gen {
                        notify_started(&mut item.started, &lat_bg, &mut started_at, Err("speech was interrupted".into()));
                        continue;
                    }
                    if !was_speaking {
                        was_speaking = true;
                        spk_bg.store(true, Ordering::SeqCst);
                        if let Some(cb) = &on_speaking {
                            cb(true);
                        }
                    }
                    notify_started(&mut item.started, &lat_bg, &mut started_at, Ok(()));
                    sink(&item.text, &gen_bg, item_gen);
                }
                if was_speaking {
                    spk_bg.store(false, Ordering::SeqCst);
                    if let Some(cb) = &on_speaking {
                        cb(false);
                    }
                }
            })
            .ok();

        SpeechPlayer {
            queue,
            config: Arc::new(Mutex::new(TtsConfig::default())),
            paths: Paths::from_env(),
            generation,
            speaking,
            last_latency_ms,
            active_pids,
            worker: Mutex::new(worker),
        }
    }

    /// Hot-swap TTS configuration (voice, speed, backend) without restarting the worker.
    /// Wakes the worker thread immediately so switching away from a GPU TTS
    /// engine unloads its worker and releases VRAM promptly.
    pub fn reconfigure(&self, config: TtsConfig) {
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = config;
        let (lock, cv) = &*self.queue;
        let _st = lock.lock().unwrap_or_else(|e| e.into_inner());
        cv.notify_one();
    }

    /// Time-to-first-audio (ms) of the most recent successful utterance, if any.
    pub fn last_latency_ms(&self) -> Option<u64> {
        let v = self.last_latency_ms.load(Ordering::SeqCst);
        (v > 0).then_some(v)
    }

    /// Queue a sentence for playback at the current generation.
    pub fn enqueue(&self, text: impl Into<String>) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let generation = self.generation.load(Ordering::SeqCst);
        let (lock, cv) = &*self.queue;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return;
        }
        st.items.push_back(SpeechItem { generation, text, started: None });
        cv.notify_one();
    }

    /// Validate the configured backend, enqueue `text`, and wait until synthesis
    /// and playback actually begin (or return the concrete synthesis/API error).
    pub fn speak_checked(&self, text: impl Into<String>, timeout: Duration) -> Result<(), String> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err("nothing to speak".into());
        }
        let cfg = self.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
        check_backend_ready(&cfg, &self.paths)?;

        // Interrupt any earlier preview so repeated Test Voice clicks stay snappy.
        self.interrupt();
        let generation = self.generation.load(Ordering::SeqCst);
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let (lock, cv) = &*self.queue;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                return Err("speech worker is shut down".into());
            }
            st.items.push_back(SpeechItem { generation, text, started: Some(tx) });
            cv.notify_one();
        }
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err("timed out waiting for the speech engine to start playback".into())
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("speech worker stopped unexpectedly".into()),
        }
    }

    /// Stop all speech immediately (<20 ms barge-in) and drop queued sentences.
    pub fn interrupt(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        {
            let (lock, cv) = &*self.queue;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            for mut item in st.items.drain(..) {
                if let Some(tx) = item.started.take() {
                    let _ = tx.send(Err("speech was interrupted".into()));
                }
            }
            cv.notify_all();
        }
        let pids: Vec<u32> = {
            let mut active = self.active_pids.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *active)
        };
        for pid in pids {
            // SAFETY: pid belongs to a child process spawned by this SpeechPlayer.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::SeqCst)
    }

    pub fn shutdown(&self) {
        self.interrupt();
        {
            let (lock, cv) = &*self.queue;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            cv.notify_all();
        }
        if let Some(h) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = h.join();
        }
    }
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    if Path::new(bin).is_absolute() && Path::new(bin).is_file() {
        return Some(PathBuf::from(bin));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| p.is_file())
}

/// The concrete TTS backend that will run for `cfg` on this machine.
/// `Auto` strictly selects local, zero-cloud engines and never sends replies
/// to a remote API unless the user explicitly selects `OpenAiSpeech`.
pub fn effective_backend(cfg: &TtsConfig) -> TtsBackend {
    if cfg.backend != TtsBackend::Auto {
        return cfg.backend;
    }
    if kokoro::find_paths(cfg.kokoro_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).is_some()
        && find_on_path("pw-play").is_some()
    {
        return TtsBackend::Kokoro;
    }
    if pocket::find_paths(cfg.pocket_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).is_some()
        && find_on_path("pw-play").is_some()
    {
        return TtsBackend::Pocket;
    }
    if local_engine_available(TtsBackend::Phonon, cfg) && find_on_path("pw-play").is_some() {
        return TtsBackend::Phonon;
    }
    if cfg.piper_model.as_ref().is_some_and(|p| p.is_file()) && find_on_path("piper").is_some() {
        return TtsBackend::Piper;
    }
    if !cfg.command.is_empty() || find_on_path("espeak-ng").is_some() || find_on_path("spd-say").is_some() {
        return TtsBackend::Command;
    }
    TtsBackend::Disabled
}

/// Evaluate readiness of every selectable TTS engine inside the daemon's own
/// environment (so GUI and CLI do not duplicate filesystem or keyring probes).
/// Deliberately checks OpenAI readiness without invoking `secret-tool` on every
/// poll unless `check_keyring` is true.
pub fn engine_statuses(cfg: &TtsConfig, paths: &Paths, check_keyring: bool) -> Vec<crate::protocol::TtsEngineStatus> {
    let mut out = Vec::new();
    for backend in [
        TtsBackend::Kokoro,
        TtsBackend::Pocket,
        TtsBackend::Phonon,
        TtsBackend::Qwen3,
        TtsBackend::Chatterbox,
        TtsBackend::OpenAiSpeech,
        TtsBackend::Command,
    ] {
        let mut probe = cfg.clone();
        probe.backend = backend;
        let res = if backend == TtsBackend::OpenAiSpeech && !check_keyring {
            // Keyring presence is tracked by the GUI on connect/load so we avoid
            // spawning `secret-tool` on every 5 s status poll.
            if find_on_path("pw-play").is_none() {
                Err("PipeWire audio player `pw-play` was not found on PATH.".into())
            } else {
                Ok(backend)
            }
        } else {
            check_backend_ready(&probe, paths)
        };
        out.push(crate::protocol::TtsEngineStatus {
            id: backend.as_str().to_owned(),
            label: backend.label().to_owned(),
            ready: res.is_ok(),
            reason: res.err(),
        });
    }
    out
}

fn missing_openai_key_message(paths: &Paths) -> String {
    if matches!(chatgpt::status(paths), ChatGptStatus::SignedIn { .. }) {
        "OpenAI Speech (/v1/audio/speech) requires an OpenAI Platform API key — ChatGPT subscription sign-in only \
         covers GPT chat models. Add an OpenAI API key in Tasuke's Settings, under Voice (or run `tasuke account add openai`), \
         or choose a local voice engine (Kokoro, Pocket, Phonon, Qwen3, or Chatterbox)."
            .into()
    } else {
        "OpenAI Speech requires an OpenAI Platform API key. Add one in Tasuke's Settings, under Voice (or run `tasuke account \
         add openai`), or choose a local voice engine (Kokoro, Pocket, Phonon, Qwen3, or Chatterbox)."
            .into()
    }
}

/// Verify that the effective TTS backend for `cfg` has the required binaries
/// and credentials before attempting synthesis.
pub fn check_backend_ready(cfg: &TtsConfig, paths: &Paths) -> Result<TtsBackend, String> {
    let eff = effective_backend(cfg);
    match eff {
        TtsBackend::Disabled | TtsBackend::Auto => Err(
            "Speech output is muted. Choose Kokoro, Pocket, Phonon, Qwen3, Chatterbox, OpenAI, or System to hear voice replies.".into(),
        ),
        TtsBackend::OpenAiSpeech => {
            if find_on_path("pw-play").is_none() {
                return Err("PipeWire audio player `pw-play` was not found on PATH.".into());
            }
            if is_default_openai_base_url(&cfg.openai_base_url) && secrets::key_for(CloudProvider::OpenAi).is_none() {
                return Err(missing_openai_key_message(paths));
            }
            Ok(eff)
        }
        TtsBackend::Kokoro => {
            if find_on_path("pw-play").is_none() {
                return Err("PipeWire audio player `pw-play` was not found on PATH.".into());
            }
            if kokoro::find_paths(cfg.kokoro_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).is_none() {
                return Err("Kokoro model files or `libsherpa-onnx-c-api.so` were not found.".into());
            }
            Ok(eff)
        }
        TtsBackend::Pocket => {
            if find_on_path("pw-play").is_none() {
                return Err("PipeWire audio player `pw-play` was not found on PATH.".into());
            }
            let Some((dir, _)) = pocket::find_paths(cfg.pocket_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()) else {
                return Err(
                    "Pocket TTS model files were not found (expected under ~/.local/share/tasuke/tts/sherpa-onnx-pocket-tts-int8-2026-01-26 or $TASUKE_POCKET_TTS)."
                        .into(),
                );
            };
            if pocket::resolve_voice_wav(&dir, &cfg.pocket_voice).is_none() {
                return Err(format!("No Pocket TTS reference WAV found in {}.", dir.display()));
            }
            Ok(eff)
        }
        TtsBackend::Phonon | TtsBackend::Qwen3 | TtsBackend::Chatterbox => {
            if find_on_path("pw-play").is_none() {
                return Err("PipeWire audio player `pw-play` was not found on PATH.".into());
            }
            let kind = LocalWorkerKind::from_backend(eff).expect("local worker kind");
            if find_worker_binary(kind).is_none() {
                return Err(format!(
                    "{} worker `{}` was not found on PATH or in ~/.local/share/tasuke/tts/bin/.",
                    kind.label(),
                    kind.bin_name()
                ));
            }
            let override_dir = match kind {
                LocalWorkerKind::Phonon => cfg.phonon_dir.as_deref(),
                LocalWorkerKind::Qwen3 => cfg.qwen3_dir.as_deref(),
                LocalWorkerKind::Chatterbox => cfg.chatterbox_dir.as_deref(),
            };
            if find_worker_model_dir(kind, override_dir).is_none() {
                return Err(format!(
                    "{} model directory was not found (expected under ~/.local/share/tasuke/tts/{} or ${}).",
                    kind.label(),
                    kind.default_subdirs()[0],
                    kind.model_env()
                ));
            }
            Ok(eff)
        }
        TtsBackend::Piper => {
            if cfg.piper_model.as_ref().is_none_or(|p| !p.is_file()) {
                return Err("voice.tts.piper_model is not set to an existing file.".into());
            }
            if find_on_path("piper").is_none() {
                return Err("`piper` binary was not found on PATH.".into());
            }
            if find_on_path("pw-play").is_none() {
                return Err("PipeWire audio player `pw-play` was not found on PATH.".into());
            }
            Ok(eff)
        }
        TtsBackend::Command => {
            if !cfg.command.is_empty()
                || find_on_path("espeak-ng").is_some()
                || find_on_path("spd-say").is_some()
            {
                Ok(eff)
            } else {
                Err("No system speech command (`espeak-ng`, `spd-say`, or `voice.tts.command`) was found.".into())
            }
        }
    }
}

fn register_pid(active_pids: &Mutex<Vec<u32>>, pid: u32) {
    active_pids.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
}

fn unregister_pid(active_pids: &Mutex<Vec<u32>>, pid: u32) {
    active_pids.lock().unwrap_or_else(|e| e.into_inner()).retain(|&p| p != pid);
}

#[allow(clippy::too_many_arguments)]
fn synthesize_and_play(
    cfg: &TtsConfig,
    paths: &Paths,
    kokoro_slot: &mut Option<Kokoro>,
    pocket_slot: &mut Option<Pocket>,
    worker_slot: &mut Option<LocalSpeechWorker>,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }
    let eff = effective_backend(cfg);
    // If switching away from a managed local worker (especially GPU workers),
    // stop it immediately before starting another engine so VRAM is freed.
    let wanted_worker = LocalWorkerKind::from_backend(eff);
    if let Some(ref w) = *worker_slot
        && Some(w.kind) != wanted_worker
        && let Some(old) = worker_slot.take()
    {
        old.stop();
    }

    match eff {
        TtsBackend::Disabled | TtsBackend::Auto => Ok(()),
        TtsBackend::Kokoro => {
            if let Err(e) = play_kokoro(cfg, kokoro_slot, text, generation, expected, active_pids, started, latency_out, started_at) {
                log::warn!("Kokoro TTS failed ({e}); falling back to command backend");
                if cfg.backend == TtsBackend::Auto {
                    return play_command(cfg, text, generation, expected, active_pids, started, latency_out, started_at);
                }
                return Err(e);
            }
            Ok(())
        }
        TtsBackend::Pocket => {
            play_pocket(cfg, pocket_slot, text, generation, expected, active_pids, started, latency_out, started_at)
        }
        TtsBackend::Phonon => play_local_worker(
            LocalWorkerKind::Phonon,
            cfg,
            worker_slot,
            text,
            generation,
            expected,
            active_pids,
            started,
            latency_out,
            started_at,
        ),
        TtsBackend::Qwen3 => play_local_worker(
            LocalWorkerKind::Qwen3,
            cfg,
            worker_slot,
            text,
            generation,
            expected,
            active_pids,
            started,
            latency_out,
            started_at,
        ),
        TtsBackend::Chatterbox => play_local_worker(
            LocalWorkerKind::Chatterbox,
            cfg,
            worker_slot,
            text,
            generation,
            expected,
            active_pids,
            started,
            latency_out,
            started_at,
        ),
        TtsBackend::Piper => play_piper(cfg, text, generation, expected, active_pids, started, latency_out, started_at),
        TtsBackend::OpenAiSpeech => {
            play_openai_speech(cfg, paths, text, generation, expected, active_pids, started, latency_out, started_at)
        }
        TtsBackend::Command => play_command(cfg, text, generation, expected, active_pids, started, latency_out, started_at),
    }
}

#[allow(clippy::too_many_arguments)]
fn play_kokoro(
    cfg: &TtsConfig,
    kokoro_slot: &mut Option<Kokoro>,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    let (dir, lib) = kokoro::find_paths(cfg.kokoro_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "Kokoro model or libsherpa-onnx-c-api.so not found")
    })?;
    let needs_load = kokoro_slot.as_ref().is_none_or(|k| k.dir != dir || k.lib != lib);
    if needs_load {
        let loaded = Kokoro::open(&lib, &dir, cfg.kokoro_threads).map_err(io::Error::other)?;
        *kokoro_slot = Some(loaded);
    }
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }
    let speaker = kokoro::resolve_speaker(&cfg.kokoro_voice);
    let Some((samples, rate)) = kokoro_slot.as_ref().unwrap().speak(text, speaker, cfg.speed) else {
        return Ok(());
    };
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }
    let mut player = spawn_pw_play(rate)?;
    let play_pid = player.id();
    register_pid(active_pids, play_pid);
    notify_started(started, latency_out, started_at, Ok(()));

    let mut play_in = player.stdin.take().expect("piped");
    let mut chunk_bytes = Vec::with_capacity(4096);
    for chunk in samples.chunks(2048) {
        if generation.load(Ordering::SeqCst) != expected {
            let _ = player.kill();
            break;
        }
        chunk_bytes.clear();
        for &s in chunk {
            let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            chunk_bytes.extend_from_slice(&v.to_ne_bytes());
        }
        if play_in.write_all(&chunk_bytes).is_err() {
            break;
        }
    }
    drop(play_in);
    let status = player.wait()?;
    unregister_pid(active_pids, play_pid);
    check_pw_play_exit(status, player.stderr.take(), generation.load(Ordering::SeqCst) != expected)
}

#[allow(clippy::too_many_arguments)]
fn play_pocket(
    cfg: &TtsConfig,
    pocket_slot: &mut Option<Pocket>,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    let (dir, lib) = pocket::find_paths(cfg.pocket_dir.as_deref(), cfg.sherpa_onnx_lib.as_deref()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Pocket TTS model or libsherpa-onnx-c-api.so not found",
        )
    })?;
    let needs_load = pocket_slot.as_ref().is_none_or(|p| p.dir != dir || p.lib != lib);
    if needs_load {
        let loaded = Pocket::open(&lib, &dir, cfg.kokoro_threads.max(2)).map_err(io::Error::other)?;
        *pocket_slot = Some(loaded);
    }
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }

    let mut player_opt: Option<(Child, u32, std::process::ChildStdin)> = None;
    let mut chunk_bytes = Vec::with_capacity(8192);
    let mut stream_err: Option<io::Error> = None;

    let emitted = pocket_slot
        .as_mut()
        .unwrap()
        .speak_streaming(text, &cfg.pocket_voice, cfg.speed, |samples, rate| {
            if generation.load(Ordering::SeqCst) != expected {
                if let Some((ref mut child, _, _)) = player_opt {
                    let _ = child.kill();
                }
                return false;
            }
            if player_opt.is_none() {
                match spawn_pw_play(rate) {
                    Ok(mut child) => {
                        let pid = child.id();
                        register_pid(active_pids, pid);
                        let stdin = child.stdin.take().expect("piped");
                        player_opt = Some((child, pid, stdin));
                        notify_started(started, latency_out, started_at, Ok(()));
                    }
                    Err(e) => {
                        stream_err = Some(e);
                        return false;
                    }
                }
            }
            chunk_bytes.clear();
            for &s in samples {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                chunk_bytes.extend_from_slice(&v.to_ne_bytes());
            }
            if let Some((_, _, ref mut stdin)) = player_opt
                && let Err(e) = stdin.write_all(&chunk_bytes)
            {
                stream_err = Some(e);
                return false;
            }
            true
        })
        .map_err(io::Error::other)?;

    if let Some((mut child, pid, stdin)) = player_opt {
        drop(stdin);
        let status = child.wait()?;
        unregister_pid(active_pids, pid);
        if let Some(e) = stream_err {
            if generation.load(Ordering::SeqCst) == expected {
                return Err(e);
            }
            return Ok(());
        }
        return check_pw_play_exit(status, child.stderr.take(), generation.load(Ordering::SeqCst) != expected);
    }
    if let Some(e) = stream_err {
        return Err(e);
    }
    if !emitted && generation.load(Ordering::SeqCst) == expected {
        return Err(io::Error::other("Pocket TTS produced an empty audio stream"));
    }
    Ok(())
}

fn spawn_pw_play(rate: u32) -> io::Result<Child> {
    Command::new("pw-play")
        .args([
            "--raw",
            &format!("--rate={rate}"),
            "--channels=1",
            "--format=s16",
            "--media-role=Assistant",
            "--properties=application.name=Tasuke node.description=Tasuke",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

fn check_pw_play_exit(
    status: std::process::ExitStatus,
    stderr: Option<std::process::ChildStderr>,
    interrupted: bool,
) -> io::Result<()> {
    if interrupted || status.success() {
        return Ok(());
    }
    let mut err_text = String::new();
    if let Some(mut s) = stderr {
        let _ = s.read_to_string(&mut err_text);
    }
    let detail = err_text.trim();
    if detail.is_empty() {
        Err(io::Error::other(format!("pw-play exited with {status}")))
    } else {
        Err(io::Error::other(format!("pw-play failed ({status}): {detail}")))
    }
}

#[allow(clippy::too_many_arguments)]
fn play_piper(
    cfg: &TtsConfig,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    let Some(model) = &cfg.piper_model else {
        return Err(io::Error::new(io::ErrorKind::NotFound, "voice.tts.piper_model is not set"));
    };
    let mut piper = Command::new("piper")
        .arg("--model")
        .arg(model)
        .arg("--output-raw")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let piper_pid = piper.id();
    register_pid(active_pids, piper_pid);

    let mut player = spawn_pw_play(cfg.piper_rate)?;
    let play_pid = player.id();
    register_pid(active_pids, play_pid);
    notify_started(started, latency_out, started_at, Ok(()));

    if let Some(mut stdin) = piper.stdin.take() {
        let _ = writeln!(stdin, "{text}");
    }
    let mut out = piper.stdout.take().expect("piped");
    let mut play_in = player.stdin.take().expect("piped");
    let mut buf = [0u8; 4096];
    loop {
        if generation.load(Ordering::SeqCst) != expected {
            let _ = piper.kill();
            let _ = player.kill();
            break;
        }
        match out.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if play_in.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(play_in);
    let _ = piper.wait();
    let status = player.wait()?;
    unregister_pid(active_pids, piper_pid);
    unregister_pid(active_pids, play_pid);
    check_pw_play_exit(status, player.stderr.take(), generation.load(Ordering::SeqCst) != expected)
}

fn format_speech_http_error(engine_label: &str, status: u16, body: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    let code = v.pointer("/error/code").and_then(serde_json::Value::as_str).unwrap_or("");
    let message = v
        .pointer("/error/message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| v.get("detail").and_then(serde_json::Value::as_str))
        .or_else(|| v.get("error").and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let t = body.trim();
            if t.is_empty() { format!("HTTP {status}") } else { t.chars().take(240).collect() }
        });
    match status {
        401 => {
            if code == "no_matching_rule" {
                "OpenAI Speech rejected the credential (HTTP 401): /v1/audio/speech requires an OpenAI Platform API \
                 key rather than a ChatGPT subscription token."
                    .into()
            } else {
                format!("{engine_label} rejected the API key (HTTP 401): {message}")
            }
        }
        402 => format!("{engine_label} billing required (HTTP 402): {message}"),
        429 if code == "insufficient_quota" => format!("{engine_label} quota exhausted (HTTP 429): {message}"),
        400 => format!("{engine_label} rejected the request (HTTP 400): {message}"),
        _ => format!("{engine_label} error (HTTP {status}): {message}"),
    }
}

fn request_speech_http(
    engine_label: &str,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    voice: &str,
    text: &str,
    speed: f32,
    instructions: Option<&str>,
    timeout_secs: u64,
) -> io::Result<(Vec<u8>, u32, ureq::http::Response<ureq::Body>)> {
    let base = base_url.trim().trim_end_matches('/');
    let base = if base.is_empty() { DEFAULT_OPENAI_SPEECH_BASE_URL } else { base };
    let url = format!("{base}/audio/speech");
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .new_agent();
    let mut req = agent.post(&url).header("Content-Type", "application/json");
    if let Some(key) = api_key {
        req = req.header("Authorization", &format!("Bearer {key}"));
    }
    let mut body = serde_json::json!({
        "model": model,
        "voice": voice,
        "input": text,
        "response_format": "pcm",
        "speed": speed.clamp(0.25, 4.0),
    });
    if let Some(instr) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        body["instructions"] = serde_json::Value::String(instr.to_owned());
    }
    let payload = serde_json::to_vec(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut resp = req
        .send(payload.as_slice())
        .map_err(|e| io::Error::other(format!("{engine_label} request failed: {e}")))?;

    let status = resp.status().as_u16();
    if status != 200 {
        let mut err_buf = Vec::new();
        let _ = resp.body_mut().as_reader().take(4096).read_to_end(&mut err_buf);
        let err_text = String::from_utf8_lossy(&err_buf);
        return Err(io::Error::other(format_speech_http_error(engine_label, status, &err_text)));
    }

    let sample_rate = resp
        .headers()
        .get("x-audio-sample-rate")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&r| (8_000..=96_000).contains(&r))
        .unwrap_or(24_000);

    // Read the first non-empty chunk before spawning `pw-play` so we fail fast
    // on empty bodies or immediate stream errors.
    let mut first = vec![0u8; 4096];
    let n = resp
        .body_mut()
        .as_reader()
        .read(&mut first)
        .map_err(|e| io::Error::other(format!("reading {engine_label} audio stream failed: {e}")))?;
    if n == 0 {
        return Err(io::Error::other(format!("{engine_label} returned an empty audio stream")));
    }
    first.truncate(n);
    Ok((first, sample_rate, resp))
}

#[allow(clippy::too_many_arguments)]
fn stream_pcm_response_to_pw_play(
    engine_label: &str,
    first_chunk: &[u8],
    sample_rate: u32,
    mut resp: ureq::http::Response<ureq::Body>,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }
    let mut player = spawn_pw_play(sample_rate)?;
    let play_pid = player.id();
    register_pid(active_pids, play_pid);

    let mut reader = resp.body_mut().as_reader();
    let mut play_in = player.stdin.take().expect("piped");
    if let Err(e) = play_in.write_all(first_chunk) {
        let _ = player.kill();
        let _ = player.wait();
        unregister_pid(active_pids, play_pid);
        return Err(io::Error::other(format!("writing {engine_label} audio to pw-play failed: {e}")));
    }
    notify_started(started, latency_out, started_at, Ok(()));

    let mut buf = [0u8; 4096];
    loop {
        if generation.load(Ordering::SeqCst) != expected {
            let _ = player.kill();
            break;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if play_in.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    drop(play_in);
    let status = player.wait()?;
    unregister_pid(active_pids, play_pid);
    check_pw_play_exit(status, player.stderr.take(), generation.load(Ordering::SeqCst) != expected)
}

#[allow(clippy::too_many_arguments)]
fn play_local_worker(
    kind: LocalWorkerKind,
    cfg: &TtsConfig,
    worker_slot: &mut Option<LocalSpeechWorker>,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    let bin = find_worker_binary(kind).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} worker `{}` not found", kind.label(), kind.bin_name()),
        )
    })?;
    let override_dir = match kind {
        LocalWorkerKind::Phonon => cfg.phonon_dir.as_deref(),
        LocalWorkerKind::Qwen3 => cfg.qwen3_dir.as_deref(),
        LocalWorkerKind::Chatterbox => cfg.chatterbox_dir.as_deref(),
    };
    let model_dir = find_worker_model_dir(kind, override_dir).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} model directory not found", kind.label()),
        )
    })?;

    let needs_spawn = worker_slot
        .as_mut()
        .is_none_or(|w| w.kind != kind || w.model_dir != model_dir || !w.is_alive());
    if needs_spawn {
        if let Some(old) = worker_slot.take() {
            old.stop();
        }
        let spawned = LocalSpeechWorker::spawn(kind, &bin, &model_dir)?;
        *worker_slot = Some(spawned);
    }
    if generation.load(Ordering::SeqCst) != expected {
        return Ok(());
    }

    let base_url = {
        let w = worker_slot.as_mut().expect("worker spawned");
        w.last_used = Instant::now();
        w.base_url()
    };
    let (voice, instructions) = match kind {
        LocalWorkerKind::Phonon => (
            if cfg.phonon_voice.trim().is_empty() { "Zoey" } else { cfg.phonon_voice.trim() },
            None,
        ),
        LocalWorkerKind::Qwen3 => (
            if cfg.qwen3_voice.trim().is_empty() { "ryan" } else { cfg.qwen3_voice.trim() },
            Some(cfg.qwen3_instruct.as_str()),
        ),
        LocalWorkerKind::Chatterbox => (
            if cfg.chatterbox_voice.trim().is_empty() { "bria" } else { cfg.chatterbox_voice.trim() },
            None,
        ),
    };

    let (first_chunk, sample_rate, resp) = request_speech_http(
        kind.label(),
        &base_url,
        None,
        kind.model_name(),
        voice,
        text,
        cfg.speed,
        instructions,
        60,
    )?;
    if let Some(w) = worker_slot.as_mut() {
        w.last_used = Instant::now();
    }
    stream_pcm_response_to_pw_play(
        kind.label(),
        &first_chunk,
        sample_rate,
        resp,
        generation,
        expected,
        active_pids,
        started,
        latency_out,
        started_at,
    )
}

fn request_openai_speech(
    cfg: &TtsConfig,
    api_key: Option<&str>,
    text: &str,
) -> io::Result<(Vec<u8>, ureq::http::Response<ureq::Body>)> {
    let model = {
        let m = cfg.openai_model.trim();
        if m.is_empty() { "gpt-4o-mini-tts" } else { m }
    };
    let voice = {
        let v = cfg.openai_voice.trim();
        if v.is_empty() { "nova" } else { v }
    };
    let (first, _sr, resp) = request_speech_http(
        "OpenAI Speech",
        &cfg.openai_base_url,
        api_key,
        model,
        voice,
        text,
        cfg.speed,
        None,
        30,
    )?;
    Ok((first, resp))
}

#[allow(clippy::too_many_arguments)]
fn play_openai_speech(
    cfg: &TtsConfig,
    paths: &Paths,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    // Only send the user's OpenAI Platform key to OpenAI's own endpoint; never
    // forward it to custom/local OpenAI-compatible speech servers.
    let key = if is_default_openai_base_url(&cfg.openai_base_url) {
        let Some(k) = secrets::key_for(CloudProvider::OpenAi) else {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, missing_openai_key_message(paths)));
        };
        Some(k)
    } else {
        None
    };
    let (first_chunk, resp) = request_openai_speech(cfg, key.as_ref().map(|k| k.expose()), text)?;
    stream_pcm_response_to_pw_play(
        "OpenAI Speech",
        &first_chunk,
        24_000,
        resp,
        generation,
        expected,
        active_pids,
        started,
        latency_out,
        started_at,
    )
}

fn build_speech_command(cfg: &TtsConfig, text: &str) -> io::Result<Command> {
    // Neutralize leading `-` so model-generated text (e.g. prompt-injected
    // `-w/path`) can never be interpreted as an option flag even by custom commands.
    let safe_arg: std::borrow::Cow<'_, str> = if text.trim_start().starts_with('-') {
        std::borrow::Cow::Owned(format!(" {}", text.trim_start()))
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    if !cfg.command.is_empty() {
        let mut c = Command::new(&cfg.command[0]);
        c.args(&cfg.command[1..]);
        c.arg(safe_arg.as_ref());
        Ok(c)
    } else if find_on_path("espeak-ng").is_some() {
        let mut c = Command::new("espeak-ng");
        c.args(["-s", "175", "--", safe_arg.as_ref()]);
        Ok(c)
    } else if find_on_path("spd-say").is_some() {
        let mut c = Command::new("spd-say");
        c.args(["-w", "--", safe_arg.as_ref()]);
        Ok(c)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No system speech command (`espeak-ng`, `spd-say`, or `voice.tts.command`) was found.",
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn play_command(
    cfg: &TtsConfig,
    text: &str,
    generation: &AtomicU64,
    expected: u64,
    active_pids: &Mutex<Vec<u32>>,
    started: &mut Option<SyncSender<Result<(), String>>>,
    latency_out: &AtomicU64,
    started_at: &mut Option<Instant>,
) -> io::Result<()> {
    let mut cmd = build_speech_command(cfg, text)?;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    let pid = child.id();
    register_pid(active_pids, pid);
    notify_started(started, latency_out, started_at, Ok(()));
    while child.try_wait()?.is_none() {
        if generation.load(Ordering::SeqCst) != expected {
            let _ = child.kill();
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    let _ = child.wait();
    unregister_pid(active_pids, pid);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn sentence_chunker_streams_clean_spoken_sentences() {
        let mut c = SentenceChunker::new();
        assert!(c.push("Head south to **Stranglethorn Vale** ").is_empty());
        let first = c.push("next. Grab [Nesingwary's quests](https://example.com/q) first! ");
        assert_eq!(first, vec!["Head south to Stranglethorn Vale next.", "Grab Nesingwary's quests first!"]);
        // Decimals and abbreviations must not split prematurely.
        assert!(c.push("Drop rate is 3.5 percent e.g. from tigers").is_empty());
        let tail = c.flush().unwrap();
        assert_eq!(tail, "Drop rate is 3.5 percent e.g. from tigers");
    }

    #[test]
    fn sentence_chunker_skips_fenced_code_blocks_and_strips_markdown() {
        let mut c = SentenceChunker::new();
        let mut out = c.push("### Next step\n- Run `wpctl status`.\n```bash\necho secret_code_block\n```\nAll done!");
        if let Some(tail) = c.flush() {
            out.push(tail);
        }
        let joined = out.join(" ");
        assert!(joined.contains("Next step Run wpctl status."), "{joined}");
        assert!(joined.contains("All done!"), "{joined}");
        assert!(!joined.contains("secret_code_block"), "{joined}");
        assert!(!joined.contains("```"), "{joined}");
    }

    #[test]
    fn speech_player_interrupts_and_drops_queued_sentences() {
        let spoken = Arc::new(Mutex::new(Vec::<String>::new()));
        let spoken_bg = spoken.clone();
        let transitions = Arc::new(Mutex::new(Vec::<bool>::new()));
        let transitions_bg = transitions.clone();

        let player = SpeechPlayer::with_sink(
            Arc::new(move |text, generation, expected| {
                // Simulate slow audio playback that checks barge-in generation.
                for _ in 0..20 {
                    if generation.load(Ordering::SeqCst) != expected {
                        return;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                spoken_bg.lock().unwrap().push(text.to_owned());
            }),
            Some(Arc::new(move |active| {
                transitions_bg.lock().unwrap().push(active);
            })),
        );

        player.enqueue("First sentence to interrupt.");
        player.enqueue("Second sentence should never speak.");
        thread::sleep(Duration::from_millis(20));
        player.interrupt();
        thread::sleep(Duration::from_millis(40));

        assert!(spoken.lock().unwrap().is_empty(), "interrupted sentences must not complete");

        player.enqueue("Fresh sentence after barge-in.");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while spoken.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(spoken.lock().unwrap().as_slice(), ["Fresh sentence after barge-in."]);
        player.shutdown();
        assert!(transitions.lock().unwrap().contains(&true));
    }

    #[test]
    fn openai_speech_missing_key_message_explains_chatgpt_subscription_limit() {
        let dir = std::env::temp_dir().join(format!("tasuke-tts-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::under(&dir);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let signed_out_msg = missing_openai_key_message(&paths);
        assert!(signed_out_msg.contains("OpenAI Platform API key"), "{signed_out_msg}");
        assert!(!signed_out_msg.contains("ChatGPT subscription"), "{signed_out_msg}");

        // Seed an active ChatGPT subscription session and verify the tailored guidance.
        let auth = serde_json::json!({
            "ext_agent_host_id": "urn:uuid:00000000-0000-0000-0000-000000000001",
            "active_client_id": "oaiapp_test",
            "accounts": [{
                "client_id": "oaiapp_test",
                "issuer": "https://auth.openai.com",
                "subject": "user_1",
                "email": "alice@example.com",
                "access_token": "tok_test",
                "scopes": ["chatgpt.tokens.use.direct"],
                "expires_at": 9999999999u64
            }]
        });
        std::fs::write(paths.chatgpt_auth_file(), serde_json::to_vec(&auth).unwrap()).unwrap();
        let sub_msg = missing_openai_key_message(&paths);
        assert!(sub_msg.contains("ChatGPT subscription"), "{sub_msg}");
        assert!(sub_msg.contains("OpenAI Platform API key"), "{sub_msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn openai_speech_request_sends_expected_payload_and_reads_pcm() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(String::new()));
        let captured_bg = captured.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = stream.read(&mut tmp).unwrap();
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none()
                    && let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr = String::from_utf8_lossy(&req_buf[..pos]);
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(he) = header_end
                    && req_buf.len() >= he + content_len
                {
                    break;
                }
            }
            *captured_bg.lock().unwrap() = String::from_utf8_lossy(&req_buf).into_owned();
            let pcm = [0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06];
            let resp_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                pcm.len()
            );
            stream.write_all(resp_head.as_bytes()).unwrap();
            stream.write_all(&pcm).unwrap();
        });

        let cfg = TtsConfig {
            backend: TtsBackend::OpenAiSpeech,
            openai_base_url: format!("http://{addr}/v1"),
            openai_model: "gpt-4o-mini-tts".into(),
            openai_voice: "coral".into(),
            speed: 1.15,
            ..TtsConfig::default()
        };
        let (first, mut resp) = request_openai_speech(&cfg, Some("sk-test-key"), "Hello world.").unwrap();
        let mut all = first;
        resp.body_mut().as_reader().read_to_end(&mut all).unwrap();
        server.join().unwrap();

        assert_eq!(all, vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
        let raw_req = captured.lock().unwrap().clone();
        assert!(raw_req.starts_with("POST /v1/audio/speech HTTP/1.1"), "{raw_req}");
        assert!(
            raw_req.to_ascii_lowercase().contains("authorization: bearer sk-test-key"),
            "{raw_req}"
        );
        let body_str = raw_req.split("\r\n\r\n").nth(1).unwrap_or("");
        let body: serde_json::Value = serde_json::from_str(body_str).unwrap();
        assert_eq!(body["model"], "gpt-4o-mini-tts");
        assert_eq!(body["voice"], "coral");
        assert_eq!(body["input"], "Hello world.");
        assert_eq!(body["response_format"], "pcm");
        assert!((body["speed"].as_f64().unwrap() - 1.15).abs() < 0.01);
    }

    #[test]
    fn openai_speech_request_surfaces_http_json_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut tmp = [0u8; 4096];
            let _ = stream.read(&mut tmp);
            let body = r#"{"error":{"message":"Unauthorized","type":"rejected_by_access_enforcement","code":"no_matching_rule"}}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let cfg = TtsConfig {
            backend: TtsBackend::OpenAiSpeech,
            openai_base_url: format!("http://{addr}/v1"),
            ..TtsConfig::default()
        };
        let err = request_openai_speech(&cfg, Some("oauth-token"), "Hi").unwrap_err().to_string();
        server.join().unwrap();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(err.contains("OpenAI Platform API key"), "{err}");
    }

    #[test]
    fn tts_backend_serializes_all_local_and_cloud_engines() {
        for (variant, expected) in [
            (TtsBackend::Auto, "auto"),
            (TtsBackend::Kokoro, "kokoro"),
            (TtsBackend::Pocket, "pocket"),
            (TtsBackend::Phonon, "phonon"),
            (TtsBackend::Qwen3, "qwen3"),
            (TtsBackend::Chatterbox, "chatterbox"),
            (TtsBackend::OpenAiSpeech, "openai_speech"),
            (TtsBackend::Command, "command"),
            (TtsBackend::Disabled, "disabled"),
        ] {
            let s = serde_json::to_string(&variant).unwrap();
            assert_eq!(s, format!("\"{expected}\""));
            let back: TtsBackend = serde_json::from_str(&s).unwrap();
            assert_eq!(back, variant);
        }
    }

    #[test]
    fn auto_backend_never_falls_back_to_cloud_openai() {
        let cfg = TtsConfig {
            backend: TtsBackend::Auto,
            kokoro_dir: Some(PathBuf::from("/nonexistent-kokoro-dir")),
            sherpa_onnx_lib: Some(PathBuf::from("/nonexistent-sherpa.so")),
            pocket_dir: Some(PathBuf::from("/nonexistent-pocket-dir")),
            phonon_dir: Some(PathBuf::from("/nonexistent-phonon-dir")),
            piper_model: Some(PathBuf::from("/nonexistent-piper.onnx")),
            command: vec!["/nonexistent-tts-cmd".into()],
            openai_base_url: "http://127.0.0.1:8880/v1".into(),
            ..TtsConfig::default()
        };
        let eff = effective_backend(&cfg);
        assert_ne!(eff, TtsBackend::OpenAiSpeech, "Auto must stay strictly local");
        let statuses = engine_statuses(&cfg, &Paths::from_env(), false);
        assert_eq!(statuses.len(), 7);
        assert!(statuses.iter().any(|s| s.id == "kokoro" && !s.ready && s.reason.is_some()));
        assert!(statuses.iter().any(|s| s.id == "openai_speech"));
    }

    #[test]
    fn build_speech_command_prevents_argument_injection() {
        let mut cfg = TtsConfig::default();
        cfg.command = vec!["espeak-ng".into(), "-v".into(), "en".into()];
        let cmd = build_speech_command(&cfg, "-w/home/user/.bashrc").unwrap();
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let last = args.last().expect("text argument");
        assert!(!last.starts_with('-'), "leading '-' must be neutralized: {args:?}");
        assert!(last.contains("-w/home/user/.bashrc"));
    }
}
