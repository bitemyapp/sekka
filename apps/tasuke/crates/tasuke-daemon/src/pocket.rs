//! Local neural TTS via Kyutai's Pocket TTS (100M, MIT/CC-BY-4.0) running on
//! CPU through `sherpa-onnx`'s C API (`libsherpa-onnx-c-api.so`), loaded
//! dynamically with `dlopen` alongside Kokoro.
//!
//! Supports zero-shot voice conditioning from short WAV reference clips
//! (cached inside sherpa-onnx via `voice_embedding_cache_capacity`) and live
//! chunk-by-chunk streaming playback via `SherpaOnnxOfflineTtsGenerateWithConfig`.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::fs;
use std::path::{Path, PathBuf};

type Str = *const c_char;

/// Curated Pocket TTS voice reference clips: `(voice_id, display_label)`.
/// Each ID resolves to `<model_dir>/voices/<id>.wav` or `<model_dir>/test_wavs/<id>.wav`.
pub const POCKET_VOICES: &[(&str, &str)] = &[
    ("bria", "Bria · US F"),
    ("alba", "Alba · UK F"),
    ("azelma", "Azelma · CA F"),
    ("fantine", "Fantine · UK F"),
    ("george", "George · US M"),
    ("charles", "Charles · UK M"),
    ("javert", "Javert · Deep M"),
    ("marius", "Marius · Warm M"),
    ("loona", "Loona · Bright"),
];

/// Locate the Pocket TTS model directory and `libsherpa-onnx-c-api.so`.
pub fn find_paths(override_dir: Option<&Path>, override_lib: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let dir = override_dir
        .map(PathBuf::from)
        .filter(|p| model_ready(p))
        .or_else(|| env_path("TASUKE_POCKET_TTS").filter(|p| model_ready(p)))
        .or_else(default_model_dir)?;
    let lib = override_lib
        .map(PathBuf::from)
        .or_else(|| env_path("TASUKE_SHERPA_ONNX"))
        .or_else(|| env_path("SEKKA_EDU_SHERPA_ONNX"))
        .unwrap_or_else(|| PathBuf::from("libsherpa-onnx-c-api.so"));
    if lib.is_absolute() && !lib.is_file() {
        return None;
    }
    Some((dir, lib))
}

/// Default user-installed Pocket TTS directory under `~/.local/share/tasuke/tts/`.
pub fn default_model_dir() -> Option<PathBuf> {
    let base = tts_data_dir()?;
    for name in [
        "sherpa-onnx-pocket-tts-int8-2026-01-26",
        "pocket-tts",
        "sherpa-onnx-pocket-tts-2026-01-26",
    ] {
        let p = base.join(name);
        if model_ready(&p) {
            return Some(p);
        }
    }
    None
}

pub(crate) fn tts_data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("TASUKE_DATA_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d).join("tts"));
    }
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d).join("tasuke").join("tts"));
    }
    let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".local/share/tasuke/tts"))
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

struct ModelFiles {
    lm_flow: PathBuf,
    lm_main: PathBuf,
    encoder: PathBuf,
    decoder: PathBuf,
    text_conditioner: PathBuf,
    vocab_json: PathBuf,
    token_scores_json: PathBuf,
}

fn resolve_files(dir: &Path) -> Option<ModelFiles> {
    let pick = |a: &str, b: &str| {
        let pa = dir.join(a);
        if pa.is_file() {
            return Some(pa);
        }
        let pb = dir.join(b);
        if pb.is_file() { Some(pb) } else { None }
    };
    let need = |name: &str| {
        let p = dir.join(name);
        if p.is_file() { Some(p) } else { None }
    };
    Some(ModelFiles {
        lm_flow: pick("lm_flow.int8.onnx", "lm_flow.onnx")?,
        lm_main: pick("lm_main.int8.onnx", "lm_main.onnx")?,
        encoder: pick("encoder.onnx", "encoder.int8.onnx")?,
        decoder: pick("decoder.int8.onnx", "decoder.onnx")?,
        text_conditioner: pick("text_conditioner.onnx", "text_conditioner.int8.onnx")?,
        vocab_json: need("vocab.json")?,
        token_scores_json: need("token_scores.json")?,
    })
}

/// Whether `dir` contains all required sherpa-onnx Pocket TTS files.
pub fn model_ready(dir: &Path) -> bool {
    resolve_files(dir).is_some()
}

/// Resolve a voice ID (e.g. `"bria"`, `"zoey"`) or explicit `.wav` path to a
/// reference clip on disk inside `model_dir`.
pub fn resolve_voice_wav(model_dir: &Path, voice: &str) -> Option<PathBuf> {
    let trimmed = voice.trim();
    if !trimmed.is_empty() {
        let direct = PathBuf::from(trimmed);
        if direct.is_file() {
            return Some(direct);
        }
        let stem = trimmed.strip_suffix(".wav").unwrap_or(trimmed).to_ascii_lowercase();
        for sub in ["voices", "test_wavs", "."] {
            let candidate = model_dir.join(sub).join(format!("{stem}.wav"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Fallback to bria.wav or first available .wav in voices/ or test_wavs/.
    for sub in ["voices", "test_wavs"] {
        let bria = model_dir.join(sub).join("bria.wav");
        if bria.is_file() {
            return Some(bria);
        }
    }
    for sub in ["voices", "test_wavs"] {
        if let Ok(entries) = fs::read_dir(model_dir.join(sub)) {
            let mut wavs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|s| s.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("wav")))
                .collect();
            wavs.sort();
            if let Some(first) = wavs.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

/// Read a standard RIFF WAV file (16-bit PCM or 32-bit IEEE float, mono or
/// multi-channel downmixed to mono) into normalized `[-1.0, 1.0]` f32 samples
/// and its sample rate in Hz.
pub fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, i32), String> {
    let data = fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(format!("{}: not a RIFF/WAVE file", path.display()));
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut pcm_range: Option<(usize, usize)> = None;

    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(data.len());
        if id == b"fmt " && body_end - body_start >= 16 {
            audio_format = u16::from_le_bytes(data[body_start..body_start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(data[body_start + 2..body_start + 4].try_into().unwrap());
            sample_rate = u32::from_le_bytes(data[body_start + 4..body_start + 8].try_into().unwrap());
            bits_per_sample = u16::from_le_bytes(data[body_start + 14..body_start + 16].try_into().unwrap());
        } else if id == b"data" {
            pcm_range = Some((body_start, body_end));
        }
        // Chunks are word-aligned (even offset).
        pos = body_start.saturating_add(size + (size & 1));
    }

    let Some((start, end)) = pcm_range else {
        return Err(format!("{}: WAV missing data chunk", path.display()));
    };
    if channels == 0 || sample_rate == 0 {
        return Err(format!("{}: WAV missing fmt chunk", path.display()));
    }
    let ch = channels as usize;
    let raw = &data[start..end];
    let samples = match (audio_format, bits_per_sample) {
        (1, 16) => {
            let frame_bytes = 2 * ch;
            let n_frames = raw.len() / frame_bytes;
            let mut out = Vec::with_capacity(n_frames);
            for f in 0..n_frames {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let off = f * frame_bytes + c * 2;
                    let s = i16::from_le_bytes([raw[off], raw[off + 1]]);
                    acc += (s as f32) / 32768.0;
                }
                out.push(acc / ch as f32);
            }
            out
        }
        (3, 32) => {
            let frame_bytes = 4 * ch;
            let n_frames = raw.len() / frame_bytes;
            let mut out = Vec::with_capacity(n_frames);
            for f in 0..n_frames {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let off = f * frame_bytes + c * 4;
                    let s = f32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
                    acc += s;
                }
                out.push((acc / ch as f32).clamp(-1.0, 1.0));
            }
            out
        }
        _ => {
            return Err(format!(
                "{}: unsupported WAV format={audio_format} bits={bits_per_sample} (expected 16-bit PCM or 32-bit float)",
                path.display()
            ));
        }
    };
    if samples.is_empty() {
        return Err(format!("{}: WAV has 0 samples", path.display()));
    }
    Ok((samples, sample_rate as i32))
}

#[repr(C)]
struct Vits {
    model: Str,
    lexicon: Str,
    tokens: Str,
    data_dir: Str,
    noise_scale: f32,
    noise_scale_w: f32,
    length_scale: f32,
    dict_dir: Str,
}

#[repr(C)]
struct Matcha {
    acoustic_model: Str,
    vocoder: Str,
    lexicon: Str,
    tokens: Str,
    data_dir: Str,
    noise_scale: f32,
    length_scale: f32,
    dict_dir: Str,
}

#[repr(C)]
struct KokoroConfig {
    model: Str,
    voices: Str,
    tokens: Str,
    data_dir: Str,
    length_scale: f32,
    dict_dir: Str,
    lexicon: Str,
    lang: Str,
}

#[repr(C)]
struct Kitten {
    model: Str,
    voices: Str,
    tokens: Str,
    data_dir: Str,
    length_scale: f32,
}

#[repr(C)]
struct Zipvoice {
    tokens: Str,
    encoder: Str,
    decoder: Str,
    vocoder: Str,
    data_dir: Str,
    lexicon: Str,
    feat_scale: f32,
    t_shift: f32,
    target_rms: f32,
    guidance_scale: f32,
}

#[repr(C)]
struct PocketConfig {
    lm_flow: Str,
    lm_main: Str,
    encoder: Str,
    decoder: Str,
    text_conditioner: Str,
    vocab_json: Str,
    token_scores_json: Str,
    voice_embedding_cache_capacity: i32,
}

#[repr(C)]
struct Supertonic {
    duration_predictor: Str,
    text_encoder: Str,
    vector_estimator: Str,
    vocoder: Str,
    tts_json: Str,
    unicode_indexer: Str,
    voice_style: Str,
}

#[repr(C)]
struct ModelConfig {
    vits: Vits,
    num_threads: i32,
    debug: i32,
    provider: Str,
    matcha: Matcha,
    kokoro: KokoroConfig,
    kitten: Kitten,
    zipvoice: Zipvoice,
    pocket: PocketConfig,
    supertonic: Supertonic,
}

#[repr(C)]
struct Config {
    model: ModelConfig,
    rule_fsts: Str,
    max_num_sentences: i32,
    rule_fars: Str,
    silence_scale: f32,
}

#[repr(C)]
struct GenerationConfig {
    silence_scale: f32,
    speed: f32,
    sid: i32,
    reference_audio: *const f32,
    reference_audio_len: i32,
    reference_sample_rate: i32,
    reference_text: Str,
    num_steps: i32,
    extra: Str,
}

#[repr(C)]
struct Generated {
    samples: *const f32,
    n: i32,
    sample_rate: i32,
}

#[repr(C)]
struct Roomy<T> {
    inner: T,
    room: [u64; 64],
}

impl<T> Roomy<T> {
    fn zeroed() -> Box<Roomy<T>> {
        // SAFETY: all fields are pointers, integers, or floats where zero is valid.
        unsafe { Box::new(std::mem::zeroed()) }
    }
}

type Progress = Option<unsafe extern "C" fn(*const f32, i32, f32, *mut c_void) -> i32>;

struct Api {
    create: unsafe extern "C" fn(*const Config) -> *const c_void,
    destroy: unsafe extern "C" fn(*const c_void),
    sample_rate: unsafe extern "C" fn(*const c_void) -> i32,
    generate:
        unsafe extern "C" fn(*const c_void, Str, *const GenerationConfig, Progress, *mut c_void) -> *const Generated,
    free: unsafe extern "C" fn(*const Generated),
}

unsafe fn symbol<F: Copy>(lib: *mut c_void, name: &CStr) -> Result<F, String> {
    // SAFETY: lib is a valid dlopen handle; name is NUL-terminated.
    let p = unsafe { libc::dlsym(lib, name.as_ptr()) };
    if p.is_null() {
        return Err(format!("no {} in sherpa-onnx", name.to_string_lossy()));
    }
    // SAFETY: caller guarantees F matches the C symbol type.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&p) })
}

/// Loaded Kyutai Pocket TTS engine (belongs to the `SpeechPlayer` worker thread).
pub struct Pocket {
    api: Api,
    tts: *const c_void,
    sample_rate: u32,
    pub dir: PathBuf,
    pub lib: PathBuf,
    wav_cache: HashMap<PathBuf, (Vec<f32>, i32)>,
}

impl Pocket {
    pub fn open(lib: &Path, dir: &Path, threads: i32) -> Result<Pocket, String> {
        let files = resolve_files(dir).ok_or_else(|| format!("no Pocket TTS model in {}", dir.display()))?;
        let c = |p: &Path| CString::new(p.as_os_str().as_encoded_bytes()).map_err(|_| "a path with a NUL".to_owned());
        let lib_name = c(lib)?;
        // SAFETY: lib_name is NUL-terminated; library stays loaded for process lifetime.
        let handle = unsafe { libc::dlopen(lib_name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let why = unsafe { libc::dlerror() };
            let why = if why.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(why) }.to_string_lossy().into_owned()
            };
            return Err(format!("can't load {}: {why}", lib.display()));
        }
        // SAFETY: types match sherpa-onnx 1.13 c-api.h.
        let version: unsafe extern "C" fn() -> Str = unsafe { symbol(handle, c"SherpaOnnxGetVersionStr")? };
        let api = unsafe {
            Api {
                create: symbol(handle, c"SherpaOnnxCreateOfflineTts")?,
                destroy: symbol(handle, c"SherpaOnnxDestroyOfflineTts")?,
                sample_rate: symbol(handle, c"SherpaOnnxOfflineTtsSampleRate")?,
                generate: symbol(handle, c"SherpaOnnxOfflineTtsGenerateWithConfig")?,
                free: symbol(handle, c"SherpaOnnxDestroyOfflineTtsGeneratedAudio")?,
            }
        };
        let v = unsafe { CStr::from_ptr(version()) }.to_string_lossy().into_owned();
        if !v.starts_with("1.13.") {
            return Err(format!("sherpa-onnx {v}, expected 1.13.x"));
        }

        let lm_flow = c(&files.lm_flow)?;
        let lm_main = c(&files.lm_main)?;
        let encoder = c(&files.encoder)?;
        let decoder = c(&files.decoder)?;
        let text_conditioner = c(&files.text_conditioner)?;
        let vocab_json = c(&files.vocab_json)?;
        let token_scores_json = c(&files.token_scores_json)?;
        let provider = c"cpu";

        let mut config = Roomy::<Config>::zeroed();
        let m = &mut config.inner.model;
        // Pocket TTS runs fastest with <= 4 threads due to sequential AR steps.
        m.num_threads = threads.clamp(1, 4);
        m.provider = provider.as_ptr();
        m.pocket.lm_flow = lm_flow.as_ptr();
        m.pocket.lm_main = lm_main.as_ptr();
        m.pocket.encoder = encoder.as_ptr();
        m.pocket.decoder = decoder.as_ptr();
        m.pocket.text_conditioner = text_conditioner.as_ptr();
        m.pocket.vocab_json = vocab_json.as_ptr();
        m.pocket.token_scores_json = token_scores_json.as_ptr();
        m.pocket.voice_embedding_cache_capacity = 16;
        config.inner.max_num_sentences = 1;
        config.inner.silence_scale = 0.2;

        // SAFETY: config and pointed CStrings live across create().
        let tts = unsafe { (api.create)(&config.inner) };
        if tts.is_null() {
            return Err(format!("sherpa-onnx couldn't load Pocket TTS from {}", dir.display()));
        }
        // SAFETY: tts is non-null.
        let sr = unsafe { (api.sample_rate)(tts) }.max(1) as u32;
        Ok(Pocket {
            api,
            tts,
            sample_rate: sr,
            dir: dir.to_owned(),
            lib: lib.to_owned(),
            wav_cache: HashMap::new(),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Synthesize `text` conditioned on the reference voice WAV, streaming
    /// generated chunks incrementally to `on_chunk`. Returning `false` from
    /// `on_chunk` cancels generation immediately (barge-in).
    pub fn speak_streaming<F>(&mut self, text: &str, voice: &str, speed: f32, mut on_chunk: F) -> Result<bool, String>
    where
        F: FnMut(&[f32], u32) -> bool,
    {
        let wav_path = resolve_voice_wav(&self.dir, voice).ok_or_else(|| {
            format!(
                "no Pocket TTS reference voice WAV found for {voice:?} in {}",
                self.dir.display()
            )
        })?;
        if !self.wav_cache.contains_key(&wav_path) {
            let loaded = read_wav_mono(&wav_path)?;
            self.wav_cache.insert(wav_path.clone(), loaded);
        }
        let (ref_samples, ref_sr) = self.wav_cache.get(&wav_path).expect("inserted above");
        let text_c = CString::new(text.replace('\0', " ")).map_err(|_| "text contains NUL".to_owned())?;

        let mut g = Roomy::<GenerationConfig>::zeroed();
        g.inner.silence_scale = 0.2;
        g.inner.speed = speed.clamp(0.5, 2.0);
        g.inner.reference_audio = ref_samples.as_ptr();
        g.inner.reference_audio_len = ref_samples.len() as i32;
        g.inner.reference_sample_rate = *ref_sr;

        struct CbState<'a, F> {
            on_chunk: &'a mut F,
            sample_rate: u32,
            emitted_any: bool,
        }

        unsafe extern "C" fn trampoline<F: FnMut(&[f32], u32) -> bool>(
            samples: *const f32,
            n: i32,
            _progress: f32,
            arg: *mut c_void,
        ) -> i32 {
            if samples.is_null() || n <= 0 || arg.is_null() {
                return 1;
            }
            // SAFETY: arg points to live CbState for the duration of generate().
            let state = unsafe { &mut *(arg as *mut CbState<'_, F>) };
            let slice = unsafe { std::slice::from_raw_parts(samples, n as usize) };
            state.emitted_any = true;
            if (state.on_chunk)(slice, state.sample_rate) { 1 } else { 0 }
        }

        let mut state = CbState { on_chunk: &mut on_chunk, sample_rate: self.sample_rate, emitted_any: false };
        // SAFETY: tts is live until Drop; text_c, g, ref_samples, and state outlive generate().
        let audio = unsafe {
            (self.api.generate)(
                self.tts,
                text_c.as_ptr(),
                &g.inner,
                Some(trampoline::<F>),
                (&mut state as *mut CbState<'_, F>).cast::<c_void>(),
            )
        };
        if !audio.is_null() {
            // If sherpa-onnx returned audio without firing the progress callback, emit it now.
            if !state.emitted_any {
                unsafe {
                    let a = &*audio;
                    if !a.samples.is_null() && a.n > 0 {
                        let slice = std::slice::from_raw_parts(a.samples, a.n as usize);
                        let sr = a.sample_rate.max(1) as u32;
                        state.emitted_any = true;
                        let _ = (state.on_chunk)(slice, sr);
                    }
                }
            }
            // SAFETY: audio came from generate().
            unsafe { (self.api.free)(audio) };
        }
        Ok(state.emitted_any)
    }
}

impl Drop for Pocket {
    fn drop(&mut self) {
        // SAFETY: tts came from create() and is destroyed once.
        unsafe { (self.api.destroy)(self.tts) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pocket_structs_match_sherpa_onnx_1_13_layout() {
        assert_eq!(std::mem::size_of::<PocketConfig>(), 64);
        assert_eq!(std::mem::size_of::<Supertonic>(), 56);
        assert_eq!(std::mem::offset_of!(GenerationConfig, reference_audio), 16);
    }

    #[test]
    fn wav_reader_parses_16bit_stereo_to_mono_f32() {
        let dir = std::env::temp_dir().join(format!("tasuke-pocket-wav-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("sample.wav");
        // 2 stereo frames: (+16384, +16384) and (-16384, 0) at 24000 Hz.
        let mut pcm = Vec::new();
        for s in [16384i16, 16384, -16384, 0] {
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&24000u32.to_le_bytes());
        wav.extend_from_slice(&(24000u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        fs::write(&p, &wav).unwrap();

        let (samples, sr) = read_wav_mono(&p).unwrap();
        assert_eq!(sr, 24000);
        assert_eq!(samples.len(), 2);
        assert!((samples[0] - 0.5).abs() < 1e-4, "{samples:?}");
        assert!((samples[1] - (-0.25)).abs() < 1e-4, "{samples:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
