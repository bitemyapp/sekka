//! Short, configurable acoustic chimes for hands-free voice listening cues.
//!
//! Synthesizes pleasant, click-free 24 kHz mono PCM tones using overlapping
//! polyphonic voices with natural harmonic decay (upper partials decay faster
//! than the fundamental, like a soft marimba / celesta) and streams them
//! asynchronously to `pw-play --media-role=Assistant`, or plays user-configured
//! custom audio files from `[voice.chime]`.

use std::f32::consts::{PI, TAU};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use serde::{Deserialize, Serialize};

pub const CHIME_SAMPLE_RATE: u32 = 24_000;

/// Style preset for start/stop listening chimes (`[voice.chime]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChimeStyle {
    /// Disable listening chimes completely.
    Off,
    /// Warm, glassy polyphonic chime (pleasant and non-intrusive over games).
    #[default]
    Soft,
    /// Tighter, brighter bell chime (cuts cleanly through loud game audio).
    Crisp,
}

impl ChimeStyle {
    pub fn parse(s: &str) -> Option<ChimeStyle> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" | "muted" => Some(ChimeStyle::Off),
            "soft" | "warm" | "gentle" => Some(ChimeStyle::Soft),
            "crisp" | "bright" | "bell" => Some(ChimeStyle::Crisp),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ChimeStyle::Off => "off",
            ChimeStyle::Soft => "soft",
            ChimeStyle::Crisp => "crisp",
        }
    }
}

/// Which cue to play.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChimeKind {
    /// Mic opened / listening started (bright, rising activation bloom).
    Start,
    /// Listening ended / utterance submitted (warm, descending deactivation settle).
    Stop,
    /// Active listening cancelled / interrupted (soft, muted low drop).
    Cancel,
    /// Gentle neutral double-tap alert (e.g. a voice turn needs approval in Tasuke).
    Attention,
}

impl ChimeKind {
    pub fn parse(s: &str) -> Option<ChimeKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "start" | "open" | "listen" | "activate" => Some(ChimeKind::Start),
            "stop" | "done" | "end" | "submit" | "deactivate" => Some(ChimeKind::Stop),
            "cancel" | "interrupt" | "abort" => Some(ChimeKind::Cancel),
            "attention" | "approval" | "alert" => Some(ChimeKind::Attention),
            _ => None,
        }
    }
}

/// `[voice.chime]` configuration inside `~/.config/tasuke/config.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChimeConfig {
    pub style: ChimeStyle,
    /// Output gain from `0.0` (silent) to `1.0` (full scale).
    pub volume: f32,
    /// Optional custom sound file played when listening starts (`.wav`, `.ogg`, `.flac`).
    pub start_file: Option<PathBuf>,
    /// Optional custom sound file played when listening stops.
    pub stop_file: Option<PathBuf>,
    /// Optional custom sound file played when listening is cancelled.
    pub cancel_file: Option<PathBuf>,
    /// Optional custom sound file played when Tasuke needs attention/approval.
    pub attention_file: Option<PathBuf>,
}

impl Default for ChimeConfig {
    fn default() -> ChimeConfig {
        ChimeConfig {
            style: ChimeStyle::Soft,
            volume: 0.45,
            start_file: None,
            stop_file: None,
            cancel_file: None,
            attention_file: None,
        }
    }
}

impl ChimeConfig {
    pub fn custom_file(&self, kind: ChimeKind) -> Option<&Path> {
        match kind {
            ChimeKind::Start => self.start_file.as_deref(),
            ChimeKind::Stop => self.stop_file.as_deref(),
            ChimeKind::Cancel => self.cancel_file.as_deref(),
            ChimeKind::Attention => self.attention_file.as_deref(),
        }
    }
}

/// One overlapping voice in a polyphonic acoustic chime.
struct Voice {
    start_ms: u32,
    duration_ms: u32,
    freq_hz: f32,
    gain: f32,
    /// Relative level of the 2nd harmonic (decays faster than fundamental for warmth).
    h2: f32,
    /// Relative level of the 3rd harmonic (gives subtle crystalline sparkle on activation).
    h3: f32,
    /// Exponential amplitude decay constant (higher = shorter pluck, lower = longer ring).
    decay: f32,
}

/// Synthesize a click-free 24 kHz mono signed-16-bit PCM chime buffer.
///
/// Activation (`Start`) uses a bright, open rising harmonic bloom; deactivation
/// (`Stop`) uses a calmer, darker descending cadence so the two cues are
/// immediately distinguishable even over game audio.
pub fn synthesize_pcm(style: ChimeStyle, kind: ChimeKind, volume: f32) -> Vec<u8> {
    let vol = volume.clamp(0.0, 1.0);
    if style == ChimeStyle::Off || vol <= 0.001 {
        return Vec::new();
    }

    let voices: &[Voice] = match (style, kind) {
        // Soft activation: warm rising G-major bloom (G4 -> D5 -> gentle G5 shimmer)
        // overlapping smoothly like a soft celesta / Rhodes chord.
        (ChimeStyle::Soft, ChimeKind::Start) => &[
            Voice { start_ms: 0, duration_ms: 210, freq_hz: 392.00, gain: 0.65, h2: 0.24, h3: 0.05, decay: 11.0 },
            Voice { start_ms: 52, duration_ms: 230, freq_hz: 587.33, gain: 0.80, h2: 0.22, h3: 0.06, decay: 10.5 },
            Voice { start_ms: 102, duration_ms: 240, freq_hz: 783.99, gain: 0.55, h2: 0.14, h3: 0.04, decay: 12.0 },
        ],
        // Soft deactivation: calmer, warmer descending resolution (E5 -> B4 -> soft G4 settle)
        // with gentler upper harmonics so it feels distinctly "closed / received".
        (ChimeStyle::Soft, ChimeKind::Stop) => &[
            Voice { start_ms: 0, duration_ms: 175, freq_hz: 659.25, gain: 0.68, h2: 0.14, h3: 0.0, decay: 13.5 },
            Voice { start_ms: 58, duration_ms: 215, freq_hz: 493.88, gain: 0.72, h2: 0.10, h3: 0.0, decay: 12.0 },
            Voice { start_ms: 108, duration_ms: 220, freq_hz: 392.00, gain: 0.42, h2: 0.06, h3: 0.0, decay: 13.0 },
        ],
        // Soft cancel: muted low two-note step down (D4 -> A3).
        (ChimeStyle::Soft, ChimeKind::Cancel) => &[
            Voice { start_ms: 0, duration_ms: 130, freq_hz: 293.66, gain: 0.62, h2: 0.10, h3: 0.0, decay: 16.0 },
            Voice { start_ms: 55, duration_ms: 160, freq_hz: 220.00, gain: 0.55, h2: 0.06, h3: 0.0, decay: 15.0 },
        ],
        // Crisp activation: brighter, tighter overlapping bell fifth (A4 -> E5 -> A5 sparkle).
        (ChimeStyle::Crisp, ChimeKind::Start) => &[
            Voice { start_ms: 0, duration_ms: 165, freq_hz: 440.00, gain: 0.70, h2: 0.30, h3: 0.10, decay: 14.0 },
            Voice { start_ms: 44, duration_ms: 190, freq_hz: 659.25, gain: 0.85, h2: 0.28, h3: 0.10, decay: 13.0 },
            Voice { start_ms: 86, duration_ms: 195, freq_hz: 880.00, gain: 0.55, h2: 0.18, h3: 0.06, decay: 15.0 },
        ],
        // Crisp deactivation: clean descending bell cadence (F#5 -> D5 -> A4).
        (ChimeStyle::Crisp, ChimeKind::Stop) => &[
            Voice { start_ms: 0, duration_ms: 145, freq_hz: 739.99, gain: 0.72, h2: 0.20, h3: 0.04, decay: 16.0 },
            Voice { start_ms: 48, duration_ms: 175, freq_hz: 587.33, gain: 0.75, h2: 0.14, h3: 0.02, decay: 15.0 },
            Voice { start_ms: 92, duration_ms: 185, freq_hz: 440.00, gain: 0.45, h2: 0.08, h3: 0.0, decay: 15.5 },
        ],
        // Soft attention: distinct gentle neutral double-tap (E5 -> E5) so it
        // never sounds like mic activation ("Start").
        (ChimeStyle::Soft, ChimeKind::Attention) => &[
            Voice { start_ms: 0, duration_ms: 140, freq_hz: 659.25, gain: 0.65, h2: 0.16, h3: 0.03, decay: 16.0 },
            Voice { start_ms: 145, duration_ms: 170, freq_hz: 659.25, gain: 0.72, h2: 0.18, h3: 0.04, decay: 14.0 },
        ],
        // Crisp cancel: concise low step down (E4 -> B3).
        (ChimeStyle::Crisp, ChimeKind::Cancel) => &[
            Voice { start_ms: 0, duration_ms: 115, freq_hz: 329.63, gain: 0.65, h2: 0.15, h3: 0.0, decay: 18.0 },
            Voice { start_ms: 48, duration_ms: 140, freq_hz: 246.94, gain: 0.58, h2: 0.10, h3: 0.0, decay: 17.0 },
        ],
        // Crisp attention: concise neutral double-tap (F#5 -> F#5).
        (ChimeStyle::Crisp, ChimeKind::Attention) => &[
            Voice { start_ms: 0, duration_ms: 120, freq_hz: 739.99, gain: 0.70, h2: 0.22, h3: 0.05, decay: 18.0 },
            Voice { start_ms: 130, duration_ms: 150, freq_hz: 739.99, gain: 0.78, h2: 0.24, h3: 0.06, decay: 16.0 },
        ],
        (ChimeStyle::Off, _) => return Vec::new(),
    };

    let rate = CHIME_SAMPLE_RATE as f32;
    let total_ms = voices.iter().map(|v| v.start_ms + v.duration_ms).max().unwrap_or(0);
    let tail_silence = (rate * 0.018) as usize; // 18 ms zero tail for clean PipeWire drain
    let active_samples = ((rate * total_ms as f32) / 1000.0).ceil() as usize;
    let mut mix = vec![0.0f32; active_samples + tail_silence];

    let attack_samples = (rate * 0.006) as usize; // 6 ms raised-cosine attack (no click)
    let release_samples = (rate * 0.020) as usize; // 20 ms smooth release into silence

    for v in voices {
        let start_idx = ((rate * v.start_ms as f32) / 1000.0).round() as usize;
        let n_samples = ((rate * v.duration_ms as f32) / 1000.0).round() as usize;
        let norm = 1.0 / (1.0 + v.h2 + v.h3);

        for i in 0..n_samples {
            let dst = start_idx + i;
            if dst >= active_samples {
                break;
            }
            let t = i as f32 / rate;
            let attack = if i < attack_samples {
                0.5 - 0.5 * (PI * i as f32 / attack_samples.max(1) as f32).cos()
            } else {
                1.0
            };
            let release = if i + release_samples >= n_samples {
                let rem = n_samples - 1 - i;
                0.5 - 0.5 * (PI * rem as f32 / release_samples.max(1) as f32).cos()
            } else {
                1.0
            };

            // Upper partials decay faster than the fundamental (natural acoustic timbre).
            let env1 = (-v.decay * t).exp();
            let env2 = (-v.decay * 2.4 * t).exp();
            let env3 = (-v.decay * 4.2 * t).exp();
            let wave = (TAU * v.freq_hz * t).sin() * env1
                + v.h2 * (TAU * v.freq_hz * 2.0 * t).sin() * env2
                + v.h3 * (TAU * v.freq_hz * 3.0 * t).sin() * env3;

            mix[dst] += wave * attack * release * v.gain * norm;
        }
    }

    // Normalize peak gently so polyphonic overlap never clips and volume scales predictably.
    let peak = mix.iter().copied().fold(0.0f32, |m, x| m.max(x.abs()));
    let scale = if peak > 1e-6 { (vol * 0.42) / peak.max(1.0) } else { 0.0 };

    let mut out = Vec::with_capacity(mix.len() * 2);
    for sample in mix {
        // Gentle tanh soft-limiter just in case; linear for normal amplitudes.
        let shaped = (sample * scale).clamp(-0.98, 0.98);
        let s16 = (shaped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&s16.to_ne_bytes());
    }
    out
}

/// Play a chime without blocking the caller.
pub fn play_async(cfg: &ChimeConfig, kind: ChimeKind) {
    if cfg.style == ChimeStyle::Off || cfg.volume <= 0.001 {
        return;
    }
    let custom = cfg.custom_file(kind).filter(|p| p.is_file()).map(Path::to_path_buf);
    let style = cfg.style;
    let volume = cfg.volume.clamp(0.0, 1.0);
    let _ = thread::Builder::new().name("tasuke-chime".into()).spawn(move || {
        if let Some(path) = custom {
            let _ = Command::new("pw-play")
                .args([
                    "--media-role=Assistant",
                    "--properties=application.name=Tasuke node.description=TasukeChime",
                    &format!("--volume={volume:.2}"),
                ])
                .arg(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            return;
        }
        let pcm = synthesize_pcm(style, kind, volume);
        if pcm.is_empty() {
            return;
        }
        let Ok(mut child) = Command::new("pw-play")
            .args([
                "--raw",
                &format!("--rate={CHIME_SAMPLE_RATE}"),
                "--channels=1",
                "--format=s16",
                "--media-role=Assistant",
                "--properties=application.name=Tasuke node.description=TasukeChime",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&pcm);
            let _ = stdin.flush();
        }
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_and_zero_volume_produce_empty_pcm() {
        assert!(synthesize_pcm(ChimeStyle::Off, ChimeKind::Start, 0.5).is_empty());
        assert!(synthesize_pcm(ChimeStyle::Soft, ChimeKind::Start, 0.0).is_empty());
    }

    #[test]
    fn activation_and_deactivation_chimes_are_distinct_polyphonic_and_click_free() {
        let start = synthesize_pcm(ChimeStyle::Soft, ChimeKind::Start, 0.5);
        let stop = synthesize_pcm(ChimeStyle::Soft, ChimeKind::Stop, 0.5);
        let cancel = synthesize_pcm(ChimeStyle::Soft, ChimeKind::Cancel, 0.5);
        let crisp = synthesize_pcm(ChimeStyle::Crisp, ChimeKind::Start, 0.8);
        assert!(start.len() > 8_000 && start.len() % 2 == 0);
        assert_ne!(start, stop, "activation and deactivation cues must sound distinct");
        assert_ne!(stop, cancel, "deactivation and cancel cues must sound distinct");
        assert!(crisp.len() < start.len(), "crisp chime should be tighter than soft");

        // Edges start and end at exact silence to prevent PipeWire pops.
        for buf in [&start, &stop, &cancel, &crisp] {
            let first = i16::from_ne_bytes([buf[0], buf[1]]);
            let last = i16::from_ne_bytes([buf[buf.len() - 2], buf[buf.len() - 1]]);
            assert_eq!(first, 0);
            assert_eq!(last, 0);
        }

        // Higher volume produces proportionally higher peak amplitude.
        let peak = |buf: &[u8]| {
            buf.chunks_exact(2)
                .map(|c| i16::from_ne_bytes([c[0], c[1]]).unsigned_abs())
                .max()
                .unwrap_or(0)
        };
        let quiet = synthesize_pcm(ChimeStyle::Soft, ChimeKind::Start, 0.25);
        let loud = synthesize_pcm(ChimeStyle::Soft, ChimeKind::Start, 0.85);
        assert!(peak(&loud) > peak(&quiet) * 2);
    }
}
