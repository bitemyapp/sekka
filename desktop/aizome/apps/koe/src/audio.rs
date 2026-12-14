use crate::config::Audio;
use anyhow::{Context, Result, bail, ensure};
use std::{io::Cursor, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{mpsc, oneshot},
};

pub const RATE: usize = 16_000;
#[derive(Debug)]
pub struct Meter {
    pub samples: usize,
    pub level: f32,
}

/// Retains a split sample across pipe reads; PipeWire's `s16` is native-endian.
#[derive(Default)]
pub struct PcmDecoder {
    pending: Option<u8>,
}
impl PcmDecoder {
    pub fn decode(&mut self, bytes: &[u8]) -> Vec<f32> {
        let mut samples = Vec::with_capacity(bytes.len() / 2 + 1);
        let mut bytes = bytes;
        if let Some(first) = self.pending.take() {
            if let Some((&second, rest)) = bytes.split_first() {
                samples.push(i16::from_ne_bytes([first, second]) as f32 / 32768.0);
                bytes = rest;
            } else {
                self.pending = Some(first);
                return samples;
            }
        }
        let (chunks, remainder) = bytes.as_chunks::<2>();
        samples.extend(chunks.iter().map(|b| i16::from_ne_bytes(*b) as f32 / 32768.0));
        self.pending = remainder.first().copied();
        samples
    }
}
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt() as f32
}

/// Convert a 16 kHz mono sample count to whole milliseconds without 32-bit overflow.
pub const fn duration_ms(samples: usize) -> u64 {
    (samples as u64).saturating_mul(1000) / RATE as u64
}

/// Require 100 ms of audible input, measured in 20 ms windows. Averaging
/// the entire recording lets quiet lead-in/trailing pauses erase real speech.
/// This is an amplitude gate, not a speech classifier.
pub fn has_signal(samples: &[f32], threshold: f32) -> bool {
    samples
        .chunks(RATE / 50)
        .filter(|chunk| {
            let level = rms(chunk);
            level > 0.0 && level >= threshold
        })
        .map(<[f32]>::len)
        .sum::<usize>()
        >= RATE / 10
}

/// What Whisper hears at a time.
const WINDOW: usize = 30 * RATE;

/// Cut a recording into pieces Whisper can hear whole, at pauses: in the
/// middle of the quietest 300 ms of each window's second half. One that fits
/// is one piece, as it was recorded. Pieces with nothing audible in them (a
/// long pause to think) are left out, since Whisper makes up words for silence.
pub fn pieces(samples: &[f32]) -> Vec<&[f32]> {
    if samples.len() <= WINDOW {
        return vec![samples];
    }
    let mut pieces = vec![];
    let mut rest = samples;
    while rest.len() > WINDOW {
        let (piece, after) = rest.split_at(WINDOW / 2 + quietest(&rest[WINDOW / 2..WINDOW]));
        pieces.push(piece);
        rest = after;
    }
    pieces.push(rest);
    // Audible for this recording: the microphone may be a quiet one.
    let audible = rms(samples) / 20.0;
    pieces.retain(|piece| has_signal(piece, audible));
    pieces
}

/// The middle of the quietest 300 ms, the last of them if several tie.
fn quietest(samples: &[f32]) -> usize {
    const STEP: usize = RATE / 50;
    const PAUSE: usize = 15;
    let energy: Vec<f32> = samples.as_chunks::<STEP>().0.iter().map(|step| step.iter().map(|s| s * s).sum()).collect();
    let pauses = energy.windows(PAUSE).map(|pause| pause.iter().sum::<f32>()).enumerate().rev();
    let (first, _) = pauses.min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default();
    first * STEP + PAUSE * STEP / 2
}

pub struct Capture {
    pub stop: oneshot::Sender<()>,
    pub task: tokio::task::JoinHandle<Result<Vec<f32>>>,
}
impl Capture {
    pub fn start(config: Audio, remaining: usize, meter: mpsc::Sender<Meter>) -> Result<Self> {
        let mut command = Command::new("pw-record");
        command
            .args(["--raw", "--rate=16000", "--channels=1", "--format=s16", "--media-role=Communication"])
            .arg("--properties=application.name=Koe node.description=Koe")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(target) = &config.target {
            command.arg(format!("--target={target}"));
        }
        let mut child = command.arg("-").spawn().context("cannot start pw-record; install PipeWire's tools")?;
        let mut stdout = child.stdout.take().context("pw-record has no stdout")?;
        let (stop, mut stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut samples = Vec::new();
            let mut decoder = PcmDecoder::default();
            let mut buffer = [0_u8; 3200];
            let mut quiet_samples = 0;
            let mut heard_speech = false;
            let mut meter_tick = tokio::time::interval(Duration::from_millis(100));
            let mut current_level = 0.0;
            let mut last_audio = tokio::time::Instant::now();
            let mut watchdog = tokio::time::interval(Duration::from_secs(1));
            let result = loop {
                tokio::select! {
                    _ = &mut stopped => break Ok(samples),
                    _ = meter_tick.tick() => {
                        let level = if last_audio.elapsed() < Duration::from_millis(200) { current_level } else { 0.0 };
                        let _ = meter.try_send(Meter { samples: samples.len(), level });
                    }
                    _ = watchdog.tick() => {
                        if last_audio.elapsed() > Duration::from_secs(10) { break Err(anyhow::anyhow!("microphone produced no audio for 10 seconds; check PipeWire and the selected source")); }
                    }
                    n = stdout.read(&mut buffer) => {
                        let n = match n { Ok(n) => n, Err(e) => break Err(e.into()) };
                        if n == 0 { break Err(anyhow::anyhow!("pw-record stopped unexpectedly; check PipeWire and audio.target")); }
                        last_audio = tokio::time::Instant::now();
                        let chunk = decoder.decode(&buffer[..n]);
                        let level = rms(&chunk);
                        current_level = level;
                        if level > 0.0 && level >= config.silence_threshold { heard_speech = true; quiet_samples = 0; }
                        else { quiet_samples += chunk.len(); }
                        let count = chunk.len().min(remaining.saturating_sub(samples.len()));
                        samples.extend_from_slice(&chunk[..count]);
                        if samples.len() >= remaining || (heard_speech && config.silence_seconds > 0.0 && quiet_samples as f32 >= config.silence_seconds * RATE as f32) { break Ok(samples); }
                    }
                }
            };
            // Reap the capture process on every exit, including EOF, error and cancellation.
            let _ = child.kill().await;
            let _ = child.wait().await;
            result
        });
        Ok(Self { stop, task })
    }
    pub async fn finish(self) -> Result<Vec<f32>> {
        let _ = self.stop.send(());
        self.task.await.context("capture task failed")?
    }
}

pub fn read_wav(path: &Path, max_seconds: u64) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(path).context("cannot read WAV file")?;
    let spec = reader.spec();
    ensure!(
        spec.channels == 1 && spec.sample_rate == RATE as u32,
        "input must be mono 16 kHz WAV; convert with ffmpeg -i INPUT -ar 16000 -ac 1 OUTPUT.wav"
    );
    ensure!(u64::from(reader.duration()) <= max_seconds * RATE as u64, "WAV exceeds audio.max_seconds");
    let samples = match (spec.sample_format, spec.bits_per_sample) {
        (hound::SampleFormat::Int, 16) => reader
            .samples::<i16>()
            .map(|s| s.map(|v| v as f32 / 32768.0))
            .collect::<std::result::Result<Vec<_>, _>>()?,
        (hound::SampleFormat::Float, 32) => reader.samples::<f32>().collect::<std::result::Result<Vec<_>, _>>()?,
        _ => bail!("input must contain signed 16-bit PCM or 32-bit float samples"),
    };
    ensure!(
        !samples.is_empty() && samples.iter().all(|s| s.is_finite() && s.abs() <= 1.0),
        "WAV contains empty, non-finite or out-of-range audio"
    );
    Ok(samples)
}
pub fn wav_bytes(samples: &[f32]) -> Result<Vec<u8>> {
    let mut output = Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(
        &mut output,
        hound::WavSpec {
            channels: 1,
            sample_rate: RATE as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    for sample in samples {
        writer.write_sample((sample.clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
    }
    writer.finalize()?;
    Ok(output.into_inner())
}

/// Play only a user-requested teaching preview; no audio file is created.
pub async fn play(samples: &[f32]) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut child = Command::new("pw-play")
        .args(["--raw", "--rate=16000", "--channels=1", "--format=s16", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("cannot start pw-play")?;
    let bytes: Vec<u8> =
        samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_ne_bytes()).collect();
    tokio::time::timeout(Duration::from_secs(35), async {
        let mut stdin = child.stdin.take().context("pw-play has no stdin")?;
        stdin.write_all(&bytes).await?;
        drop(stdin);
        ensure!(child.wait().await?.success(), "audio playback failed");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("audio playback timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_signal_rejects_digital_silence_at_zero_threshold_and_accepts_exact_threshold() {
        let silent = vec![0.0_f32; RATE / 2];
        assert!(!has_signal(&silent, 0.0), "all-zero PCM must not pass threshold 0.0");
        assert!(!has_signal(&silent, 0.008));

        let at_threshold = vec![0.02_f32; RATE / 10];
        assert!(has_signal(&at_threshold, 0.02), "100 ms at exact positive threshold must pass");
        assert!(!has_signal(&vec![0.02_f32; RATE / 20], 0.02), "50 ms is below the 100 ms gate");
    }

    #[test]
    fn duration_ms_boundaries_do_not_overflow_32_bit_arithmetic() {
        assert_eq!(duration_ms(0), 0);
        assert_eq!(duration_ms(3_999), 249);
        assert_eq!(duration_ms(4_000), 250);
        assert_eq!(duration_ms(4_296_000), 268_500);
    }

    /// A tone that stands in for speech, loud enough to be heard.
    fn speech(seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize).map(|i| 0.2 * (i as f32 * 0.1).sin()).collect()
    }
    fn lengths(samples: &[f32]) -> Vec<f32> {
        pieces(samples).iter().map(|piece| piece.len() as f32 / RATE as f32).collect()
    }

    #[test]
    fn what_whisper_hears_whole_is_one_piece() {
        // Silence too: warming up recognises a second of it.
        for samples in [vec![], vec![0.0; RATE], speech(12.0), speech(30.0)] {
            assert_eq!(pieces(&samples), [&samples[..]]);
        }
    }

    #[test]
    fn longer_recordings_are_cut_at_pauses_and_lose_nothing() {
        let pause = vec![0.001; RATE / 2];
        // Pauses at 10-10.5 s, 20.5-21 s and 41-41.5 s.
        let samples =
            [speech(10.0), pause.clone(), speech(10.0), pause.clone(), speech(20.0), pause, speech(12.0)].concat();
        let pieces = pieces(&samples);
        assert_eq!(pieces.concat(), samples);
        let cuts: Vec<f32> = pieces[..pieces.len() - 1]
            .iter()
            .scan(0, |at, piece| {
                *at += piece.len();
                Some(*at as f32 / RATE as f32)
            })
            .collect();
        assert_eq!(cuts.len(), 2);
        assert!((20.5..21.0).contains(&cuts[0]) && (41.0..41.5).contains(&cuts[1]), "{cuts:?}");
        // Without a pause there are still cuts, and none past Whisper's reach.
        let samples = speech(95.0);
        assert_eq!(super::pieces(&samples).concat(), samples);
        assert!(lengths(&samples).iter().all(|seconds| (0.0..=30.0).contains(seconds)));
    }

    #[test]
    fn pieces_of_silence_are_left_out() {
        // Whisper would answer the last piece with "[BLANK_AUDIO]" or "you".
        for level in [0.0, 0.0005] {
            let samples = [speech(25.0), vec![level; RATE * 20]].concat();
            assert_eq!(lengths(&samples).len(), 1, "a quiet end at {level}");
            let samples = [speech(25.0), vec![level; RATE * 70], speech(5.0)].concat();
            let heard = pieces(&samples).concat();
            assert_eq!(
                heard.iter().filter(|s| s.abs() > 0.1).count(),
                samples.iter().filter(|s| s.abs() > 0.1).count()
            );
            assert!(heard.len() < RATE * 90, "{} s", heard.len() / RATE);
        }
        assert!(pieces(&vec![0.0; RATE * 40]).is_empty());
    }
}
