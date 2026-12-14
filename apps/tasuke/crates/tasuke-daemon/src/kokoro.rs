//! Local neural TTS via Kokoro-82M (`kokoro-multi-lang-v1_0`) running on CPU
//! through `sherpa-onnx`'s C API (`libsherpa-onnx-c-api.so`), loaded dynamically
//! with `dlopen` so builds have zero compile-time C++ dependency.
//!
//! Adapted from Sekka Edu's `crates/sekka-voice/src/kokoro.rs`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};

type Str = *const c_char;

/// Curated Kokoro-82M (`kokoro-multi-lang-v1_0`) English voices:
/// `(config_id, display_label, speaker_id)`.
pub const KOKORO_VOICES: &[(&str, &str, i32)] = &[
    ("af_heart", "Heart (US female · warm)", 3),
    ("af_bella", "Bella (US female · bright)", 2),
    ("af_nova", "Nova (US female · crisp)", 7),
    ("af_sky", "Sky (US female · clear)", 10),
    ("am_michael", "Michael (US male · calm)", 16),
    ("am_fenrir", "Fenrir (US male · deep)", 14),
    ("bf_emma", "Emma (UK female · clear)", 21),
    ("bm_george", "George (UK male · measured)", 26),
    ("bm_fable", "Fable (UK male · expressive)", 25),
];

/// Map a voice name (e.g. `"af_heart"`, `"bm_george"`) or integer speaker ID
/// string (e.g. `"3"`) to a `kokoro-multi-lang-v1_0` speaker index.
pub fn resolve_speaker(spec: &str) -> i32 {
    let trimmed = spec.trim();
    if let Ok(id) = trimmed.parse::<i32>() {
        return id.clamp(0, 52);
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some((_, _, id)) = KOKORO_VOICES.iter().find(|(name, _, _)| *name == lower) {
        return *id;
    }
    // Full alphabetically-ordered English voice table for kokoro-multi-lang-v1_0.
    match lower.as_str() {
        "af_alloy" => 0,
        "af_aoede" => 1,
        "af_bella" => 2,
        "af_heart" => 3,
        "af_jessica" => 4,
        "af_kore" => 5,
        "af_nicole" => 6,
        "af_nova" => 7,
        "af_river" => 8,
        "af_sarah" => 9,
        "af_sky" => 10,
        "am_adam" => 11,
        "am_echo" => 12,
        "am_eric" => 13,
        "am_fenrir" => 14,
        "am_liam" => 15,
        "am_michael" => 16,
        "am_onyx" => 17,
        "am_puck" => 18,
        "am_santa" => 19,
        "bf_alice" => 20,
        "bf_emma" => 21,
        "bf_isabella" => 22,
        "bf_lily" => 23,
        "bm_daniel" => 24,
        "bm_fable" => 25,
        "bm_george" => 26,
        "bm_lewis" => 27,
        _ => 3, // af_heart default
    }
}

/// Locate the Kokoro model directory and `libsherpa-onnx-c-api.so` library from
/// config overrides or environment variables (`TASUKE_KOKORO`, `TASUKE_SHERPA_ONNX`).
pub fn find_paths(override_dir: Option<&Path>, override_lib: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    let dir = override_dir
        .map(PathBuf::from)
        .or_else(|| env_path("TASUKE_KOKORO"))
        .or_else(|| env_path("SEKKA_EDU_KOKORO"))
        .filter(|p| model_ready(p))?;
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

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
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
struct Pocket {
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
    pocket: Pocket,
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

/// Whether `dir` contains Kokoro-82M's required model files.
pub fn model_ready(dir: &Path) -> bool {
    ["model.onnx", "voices.bin", "tokens.txt", "lexicon-us-en.txt", "espeak-ng-data"]
        .iter()
        .all(|f| dir.join(f).exists())
}

/// Loaded Kokoro-82M model (belongs to the `SpeechPlayer` worker thread).
pub struct Kokoro {
    api: Api,
    tts: *const c_void,
    pub dir: PathBuf,
    pub lib: PathBuf,
}

impl Kokoro {
    pub fn open(lib: &Path, dir: &Path, threads: i32) -> Result<Kokoro, String> {
        if !model_ready(dir) {
            return Err(format!("no Kokoro model in {}", dir.display()));
        }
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
                generate: symbol(handle, c"SherpaOnnxOfflineTtsGenerateWithConfig")?,
                free: symbol(handle, c"SherpaOnnxDestroyOfflineTtsGeneratedAudio")?,
            }
        };
        let v = unsafe { CStr::from_ptr(version()) }.to_string_lossy().into_owned();
        if !v.starts_with("1.13.") {
            return Err(format!("sherpa-onnx {v}, expected 1.13.x"));
        }
        let files = ["model.onnx", "voices.bin", "tokens.txt", "espeak-ng-data", "lexicon-us-en.txt"]
            .map(|f| c(&dir.join(f)))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let provider = c"cpu";
        let lang = c"en-us";
        let mut config = Roomy::<Config>::zeroed();
        let m = &mut config.inner.model;
        m.num_threads = threads.clamp(1, 8);
        m.provider = provider.as_ptr();
        m.kokoro.model = files[0].as_ptr();
        m.kokoro.voices = files[1].as_ptr();
        m.kokoro.tokens = files[2].as_ptr();
        m.kokoro.data_dir = files[3].as_ptr();
        m.kokoro.lexicon = files[4].as_ptr();
        m.kokoro.lang = lang.as_ptr();
        m.kokoro.length_scale = 1.0;
        config.inner.max_num_sentences = 1;
        config.inner.silence_scale = 0.2;

        // SAFETY: config and pointed CStrings live across create().
        let tts = unsafe { (api.create)(&config.inner) };
        if tts.is_null() {
            return Err(format!("sherpa-onnx couldn't load Kokoro from {}", dir.display()));
        }
        Ok(Kokoro { api, tts, dir: dir.to_owned(), lib: lib.to_owned() })
    }

    /// Synthesize `text` using `speaker` ID and `speed` (1.0 = normal).
    /// Returns mono f32 samples in `[-1.0, 1.0]` and their sample rate (typically 24 kHz).
    pub fn speak(&self, text: &str, speaker: i32, speed: f32) -> Option<(Vec<f32>, u32)> {
        let text = CString::new(text.replace('\0', " ")).ok()?;
        let mut g = Roomy::<GenerationConfig>::zeroed();
        g.inner.silence_scale = 0.2;
        g.inner.speed = speed.clamp(0.5, 2.0);
        g.inner.sid = speaker.clamp(0, 52);
        // SAFETY: tts is live until Drop; text and g outlive the call.
        let audio = unsafe { (self.api.generate)(self.tts, text.as_ptr(), &g.inner, None, std::ptr::null_mut()) };
        if audio.is_null() {
            return None;
        }
        let out = unsafe {
            let a = &*audio;
            let samples = if a.samples.is_null() || a.n <= 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(a.samples, a.n as usize).to_vec()
            };
            let rate = a.sample_rate.max(1) as u32;
            (self.api.free)(audio);
            (samples, rate)
        };
        (!out.0.is_empty()).then_some(out)
    }
}

impl Drop for Kokoro {
    fn drop(&mut self) {
        // SAFETY: tts came from create() and is destroyed once.
        unsafe { (self.api.destroy)(self.tts) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_match_sherpa_onnx_1_13_headers() {
        assert_eq!(std::mem::size_of::<Vits>(), 56);
        assert_eq!(std::mem::size_of::<KokoroConfig>(), 64);
        assert_eq!(std::mem::size_of::<Kitten>(), 40);
        assert_eq!(std::mem::size_of::<Zipvoice>(), 64);
        assert_eq!(std::mem::size_of::<Pocket>(), 64);
        assert_eq!(std::mem::size_of::<Supertonic>(), 56);
        assert_eq!(std::mem::offset_of!(ModelConfig, matcha), 72);
        assert_eq!(std::mem::offset_of!(ModelConfig, kokoro), 72 + 56);
        assert_eq!(std::mem::offset_of!(GenerationConfig, reference_audio), 16);
        assert_eq!(std::mem::size_of::<Generated>(), 16);
    }

    #[test]
    fn speaker_names_and_numbers_resolve() {
        assert_eq!(resolve_speaker("af_heart"), 3);
        assert_eq!(resolve_speaker("bm_george"), 26);
        assert_eq!(resolve_speaker("25"), 25);
        assert_eq!(resolve_speaker("unknown_voice"), 3);
    }
}
