//! Low-latency, token-frugal read-only vision capture for Tasuke.
//!
//! Captures the active window (or primary display) directly through Aizome's
//! compositor socket into RAM (via tmpfs), computes a fast perceptual signature
//! (`dhash` + localized luma grid) to suppress redundant frames, and encodes:
//! - **Overview frames** (scaled to ≤1024 px wide, JPEG Q82: ~300–550 tokens)
//! - **Native-resolution crops** (`zoom_screen`: 1:1 pixels straight out of the
//!   cached RGBA buffer in RAM, ~150–300 tokens for fine UI text like quest logs
//!   or item tooltips).
//!
//! [`VisionBuffer`] also supports **preflight capture** ("capture on speech
//! start"): the daemon grabs a frame the instant voice input begins, holds it
//! in memory, and attaches or serves it with zero extra capture latency.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::exec;
use crate::ids::SessionId;

/// Default maximum width for read-only Jarvis overview frames.
pub const DEFAULT_OVERVIEW_WIDTH: u32 = 1024;
/// Default maximum width for `zoom_screen` native-resolution crops.
pub const DEFAULT_CROP_MAX_WIDTH: u32 = 1024;
/// Default JPEG quality for vision frames (5–10× smaller than PNG, sharp UI text).
pub const DEFAULT_JPEG_QUALITY: u8 = 82;
/// How long a preflight frame stays fresh for auto-attachment or `look_at_screen`.
/// Covers the full default voice capture window (45 s) plus transcription headroom
/// so longer spoken questions still reuse their speech-start frame.
pub const DEFAULT_PREFLIGHT_MAX_AGE: Duration = Duration::from_secs(60);

/// How aggressively read-only vision attaches screenshots to a user turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VisionPolicy {
    /// Never capture or offer read-only vision tools.
    Off,
    /// Never auto-attach; capture preflight into RAM and let the model call
    /// `look_at_screen` / `zoom_screen` on demand (zero tokens unless needed).
    OnDemand,
    /// Capture on speech start into RAM; auto-attach the overview only when the
    /// utterance looks visually grounded and the screen changed since the last
    /// frame sent in this session. Otherwise attach a one-line active-window cue.
    #[default]
    Auto,
    /// Auto-attach on every turn whenever the screen changed since the last frame.
    Always,
}

impl VisionPolicy {
    pub fn parse(s: &str) -> Option<VisionPolicy> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "disabled" => Some(VisionPolicy::Off),
            "on-demand" | "on_demand" | "ondemand" | "demand" => Some(VisionPolicy::OnDemand),
            "auto" | "smart" => Some(VisionPolicy::Auto),
            "always" => Some(VisionPolicy::Always),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            VisionPolicy::Off => "off",
            VisionPolicy::OnDemand => "on-demand",
            VisionPolicy::Auto => "auto",
            VisionPolicy::Always => "always",
        }
    }
}

/// What region a read-only vision capture targets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureTarget {
    /// The focused window only (falls back to the primary output if none).
    #[default]
    FocusedWindow,
    /// The whole primary output.
    Screen,
}

impl CaptureTarget {
    pub fn parse(s: &str) -> Option<CaptureTarget> {
        match s.trim().to_ascii_lowercase().as_str() {
            "window" | "focused" | "focused-window" | "focused_window" | "active" => Some(CaptureTarget::FocusedWindow),
            "screen" | "output" | "display" | "full" => Some(CaptureTarget::Screen),
            _ => None,
        }
    }
}

/// Metadata about the captured window or output.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl WindowContext {
    /// A concise human-readable label for prompts and daemon status.
    pub fn summary(&self) -> String {
        if !self.title.is_empty() && !self.app_id.is_empty() {
            format!("\"{}\" ({})", self.title, self.app_id)
        } else if !self.title.is_empty() {
            format!("\"{}\"", self.title)
        } else if !self.app_id.is_empty() {
            self.app_id.clone()
        } else if let Some(out) = &self.output {
            format!("display {out}")
        } else {
            "screen".into()
        }
    }
}

/// Compact perceptual fingerprint of a frame: a 64-bit horizontal difference
/// hash plus a 32×18 luma grid so localized UI changes (a tooltip, quest line,
/// or dialog box popping up over a static scene) are still detected cleanly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameHash {
    pub dhash: u64,
    pub luma_grid: Vec<u8>,
}

const GRID_W: usize = 32;
const GRID_H: usize = 18;

impl FrameHash {
    pub fn compute(width: u32, height: u32, rgba: &[u8]) -> FrameHash {
        if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
            return FrameHash { dhash: 0, luma_grid: vec![0; GRID_W * GRID_H] };
        }
        // 9×8 luma grid for 64-bit horizontal gradient dhash.
        let small = downsample_luma(width, height, rgba, 9, 8);
        let mut dhash = 0u64;
        for row in 0..8 {
            for col in 0..8 {
                let left = small[row * 9 + col];
                let right = small[row * 9 + col + 1];
                if left > right {
                    dhash |= 1u64 << (row * 8 + col);
                }
            }
        }
        let luma_grid = downsample_luma(width, height, rgba, GRID_W, GRID_H);
        FrameHash { dhash, luma_grid }
    }

    pub fn hamming(&self, other: &FrameHash) -> u32 {
        (self.dhash ^ other.dhash).count_ones()
    }

    /// Mean absolute difference and maximum single-cell difference across the
    /// 32×18 luma grid (0–255 scale).
    pub fn grid_diff(&self, other: &FrameHash) -> (f32, u8) {
        if self.luma_grid.len() != other.luma_grid.len() || self.luma_grid.is_empty() {
            return (255.0, 255);
        }
        let mut sum = 0u64;
        let mut max_d = 0u8;
        for (&a, &b) in self.luma_grid.iter().zip(other.luma_grid.iter()) {
            let d = a.abs_diff(b);
            sum += u64::from(d);
            if d > max_d {
                max_d = d;
            }
        }
        (sum as f32 / self.luma_grid.len() as f32, max_d)
    }

    /// Whether two frames differ meaningfully enough to justify spending vision
    /// tokens again.
    pub fn differs(&self, other: &FrameHash) -> bool {
        if self.hamming(other) > 4 {
            return true;
        }
        let (mad, max_cell) = self.grid_diff(other);
        mad > 2.5 || max_cell > 18
    }
}

/// A native-resolution frame held in memory (zero-copy shareable via `Arc`).
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub id: u64,
    pub captured_at: Instant,
    pub capture_ms: u64,
    pub target: CaptureTarget,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub window: Option<WindowContext>,
    pub hash: FrameHash,
}

/// An encoded JPEG/PNG image ready for disk or wire transport.
#[derive(Clone, Debug)]
pub struct EncodedFrame {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub media_type: &'static str,
    pub estimated_tokens: u64,
}

/// A vision image written into a session's `.files/` directory.
#[derive(Clone, Debug)]
pub struct SavedFrame {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub bytes_len: usize,
    pub estimated_tokens: u64,
}

/// Crop rectangle in the coordinate space of the overview image the model saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CapturedFrame {
    /// Construct a frame directly from RGBA pixels (useful in tests and custom backends).
    pub fn from_rgba(
        id: u64,
        target: CaptureTarget,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        window: Option<WindowContext>,
        capture_ms: u64,
    ) -> CapturedFrame {
        let hash = FrameHash::compute(width, height, &rgba);
        CapturedFrame { id, captured_at: Instant::now(), capture_ms, target, width, height, rgba, window, hash }
    }

    pub fn age(&self) -> Duration {
        self.captured_at.elapsed()
    }

    /// Whether this frame represents a meaningfully different view than `prev`.
    pub fn differs_from(&self, prev: &FrameSignature) -> bool {
        let win_id = self.window.as_ref().and_then(|w| w.id);
        let win_title = self.window.as_ref().map(|w| w.title.as_str()).unwrap_or("");
        if win_id != prev.window_id || win_title != prev.window_title {
            return true;
        }
        self.hash.differs(&prev.hash)
    }

    pub fn signature(&self) -> FrameSignature {
        FrameSignature {
            frame_id: self.id,
            window_id: self.window.as_ref().and_then(|w| w.id),
            window_title: self.window.as_ref().map(|w| w.title.clone()).unwrap_or_default(),
            hash: self.hash.clone(),
        }
    }

    /// Encode a token-frugal overview JPEG scaled to at most `max_width` px.
    pub fn encode_overview(&self, max_width: u32, quality: u8) -> Result<EncodedFrame, String> {
        let max_width = max_width.max(64);
        let (w, h, rgb) = if self.width > max_width {
            let dst_w = max_width;
            let dst_h = ((u64::from(self.height) * u64::from(dst_w) + u64::from(self.width) / 2)
                / u64::from(self.width))
            .max(1) as u32;
            (dst_w, dst_h, resize_rgba_to_rgb(self.width, self.height, &self.rgba, dst_w, dst_h))
        } else {
            (self.width, self.height, rgba_to_rgb(&self.rgba))
        };
        encode_jpeg_rgb(w, h, &rgb, quality)
    }

    /// Crop a region out of the native-resolution RGBA buffer in RAM.
    /// `overview_size` is the `(width, height)` of the overview image the model
    /// referenced; coordinates are mapped cleanly back to native pixels so the
    /// returned crop has 1:1 native pixel sharpness (capped at `max_width`).
    pub fn encode_crop(
        &self,
        overview_size: Option<(u32, u32)>,
        rect: CropRect,
        max_width: u32,
        quality: u8,
    ) -> Result<EncodedFrame, String> {
        if self.width == 0 || self.height == 0 {
            return Err("empty frame".into());
        }
        let (sx, sy) = match overview_size {
            Some((ow, oh)) if ow > 0 && oh > 0 => {
                (f64::from(self.width) / f64::from(ow), f64::from(self.height) / f64::from(oh))
            }
            _ => (1.0, 1.0),
        };
        let nx = ((f64::from(rect.x) * sx).floor() as u32).min(self.width.saturating_sub(1));
        let ny = ((f64::from(rect.y) * sy).floor() as u32).min(self.height.saturating_sub(1));
        let nw = ((f64::from(rect.width.max(16)) * sx).ceil() as u32).clamp(1, self.width - nx);
        let nh = ((f64::from(rect.height.max(16)) * sy).ceil() as u32).clamp(1, self.height - ny);

        let mut crop_rgba = vec![0u8; nw as usize * nh as usize * 4];
        let src_stride = self.width as usize * 4;
        let dst_stride = nw as usize * 4;
        for row in 0..nh as usize {
            let src_off = (ny as usize + row) * src_stride + nx as usize * 4;
            let dst_off = row * dst_stride;
            crop_rgba[dst_off..dst_off + dst_stride].copy_from_slice(&self.rgba[src_off..src_off + dst_stride]);
        }

        let max_width = max_width.max(64);
        let (w, h, rgb) = if nw > max_width {
            let dst_w = max_width;
            let dst_h = ((u64::from(nh) * u64::from(dst_w) + u64::from(nw) / 2) / u64::from(nw)).max(1) as u32;
            (dst_w, dst_h, resize_rgba_to_rgb(nw, nh, &crop_rgba, dst_w, dst_h))
        } else {
            (nw, nh, rgba_to_rgb(&crop_rgba))
        };
        encode_jpeg_rgb(w, h, &rgb, quality)
    }

    pub fn write_overview(&self, dir: &Path, stem: &str, max_width: u32) -> Result<SavedFrame, String> {
        let encoded = self.encode_overview(max_width, DEFAULT_JPEG_QUALITY)?;
        save_encoded(dir, stem, encoded)
    }

    pub fn write_crop(
        &self,
        dir: &Path,
        stem: &str,
        overview_size: Option<(u32, u32)>,
        rect: CropRect,
        max_width: u32,
    ) -> Result<SavedFrame, String> {
        let encoded = self.encode_crop(overview_size, rect, max_width, DEFAULT_JPEG_QUALITY)?;
        save_encoded(dir, stem, encoded)
    }
}

fn save_encoded(dir: &Path, stem: &str, encoded: EncodedFrame) -> Result<SavedFrame, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let ext = if encoded.media_type == "image/jpeg" { "jpg" } else { "png" };
    let path = dir.join(format!("{stem}.{ext}"));
    std::fs::write(&path, &encoded.bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(SavedFrame {
        path,
        width: encoded.width,
        height: encoded.height,
        bytes_len: encoded.bytes.len(),
        estimated_tokens: encoded.estimated_tokens,
    })
}

/// Lightweight fingerprint retained per session after a frame is sent, without
/// holding raw RGBA buffers forever.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSignature {
    pub frame_id: u64,
    pub window_id: Option<u64>,
    pub window_title: String,
    pub hash: FrameHash,
}

/// Summary returned to daemon clients when preflight capture completes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreflightInfo {
    pub frame_id: u64,
    pub width: u32,
    pub height: u32,
    pub capture_ms: u64,
    pub target: CaptureTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowContext>,
    pub changed: bool,
}

/// Shared, thread-safe preflight capture buffer owned by `tasuke-daemon` (or a
/// standalone session). Holds the latest few native frames in RAM and tracks
/// the last visual signature sent to each session.
#[derive(Default)]
pub struct VisionBuffer {
    next_id: AtomicU64,
    state: Mutex<BufferState>,
}

impl std::fmt::Debug for VisionBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self.state.lock().map(|s| s.frames.len()).unwrap_or(0);
        f.debug_struct("VisionBuffer").field("frames", &count).finish()
    }
}

#[derive(Default)]
struct BufferState {
    frames: Vec<Arc<CapturedFrame>>,
    last_sent_by_session: HashMap<SessionId, FrameSignature>,
    last_captured: Option<FrameSignature>,
}

const MAX_BUFFERED_FRAMES: usize = 4;

impl VisionBuffer {
    pub fn new() -> VisionBuffer {
        VisionBuffer::default()
    }

    /// Capture immediately into RAM ("capture on speech start") and record
    /// whether the visual content changed relative to the previous frame.
    pub fn capture_preflight(
        &self,
        aizomectl: &[String],
        target: CaptureTarget,
        session: Option<&SessionId>,
        cancel: &AtomicBool,
    ) -> Result<PreflightInfo, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let frame = Arc::new(capture_frame(id, aizomectl, target, cancel)?);
        Ok(self.insert_frame(frame, session))
    }

    /// Insert an already-captured frame (useful for tests and external capture hooks).
    pub fn insert_frame(&self, frame: Arc<CapturedFrame>, session: Option<&SessionId>) -> PreflightInfo {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = session.and_then(|s| st.last_sent_by_session.get(s)).or(st.last_captured.as_ref());
        let changed = prev.is_none_or(|p| frame.differs_from(p));
        let info = PreflightInfo {
            frame_id: frame.id,
            width: frame.width,
            height: frame.height,
            capture_ms: frame.capture_ms,
            target: frame.target,
            window: frame.window.clone(),
            changed,
        };
        st.last_captured = Some(frame.signature());
        st.frames.push(frame);
        if st.frames.len() > MAX_BUFFERED_FRAMES {
            let excess = st.frames.len() - MAX_BUFFERED_FRAMES;
            st.frames.drain(0..excess);
        }
        info
    }

    pub fn get(&self, frame_id: u64) -> Option<Arc<CapturedFrame>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.frames.iter().rev().find(|f| f.id == frame_id).cloned()
    }

    pub fn latest_if_fresh(&self, max_age: Duration) -> Option<Arc<CapturedFrame>> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.frames.last().filter(|f| f.age() <= max_age).cloned()
    }

    pub fn latest_info(&self) -> Option<PreflightInfo> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let f = st.frames.last()?;
        Some(PreflightInfo {
            frame_id: f.id,
            width: f.width,
            height: f.height,
            capture_ms: f.capture_ms,
            target: f.target,
            window: f.window.clone(),
            changed: true,
        })
    }

    pub fn has_changed_for(&self, session: &SessionId, frame: &CapturedFrame) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.last_sent_by_session.get(session).is_none_or(|prev| frame.differs_from(prev))
    }

    pub fn mark_sent(&self, session: &SessionId, frame: &CapturedFrame) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.last_sent_by_session.insert(session.clone(), frame.signature());
    }
}

/// Fast, deterministic visual-intent classifier for [`VisionPolicy::Auto`].
/// Returns `true` when the utterance likely refers to what is on screen right
/// now (deictic references, UI/game-state questions, visual troubleshooting).
pub fn looks_visual(utterance: &str) -> bool {
    let lower = utterance.to_ascii_lowercase();
    let padded = format!(" {lower} ");
    const PHRASES: &[&str] = &[
        "on screen",
        "on my screen",
        "look at",
        "looking at",
        "can you see",
        "do you see",
        "what am i",
        "where am i",
        "what is this",
        "what's this",
        "who is this",
        "which one",
        "right here",
        "right now",
        "this quest",
        "my quest",
        "quest log",
        "quest line",
        "questline",
        "my character",
        "my gear",
        "my bags",
        "my bag",
        "my inventory",
        "my talents",
        "talent tree",
        "my build",
        "my stats",
        "my health",
        "my mana",
        "my gold",
        "my map",
        "minimap",
        "action bar",
        "tooltip",
        "this item",
        "this spell",
        "this boss",
        "this zone",
        "this error",
        "this window",
        "this page",
        "this chart",
        "this dialog",
        "this message",
        "screenshot",
        "showing",
        "displayed",
        "highlighted",
        "leveling",
        "next quest",
        "best route",
        "should i pick",
        "should i equip",
        "is this upgrade",
        "is this an upgrade",
        "upgrade over",
    ];
    if PHRASES.iter().any(|p| padded.contains(p)) {
        return true;
    }
    // Single-word strong visual/deictic cues checked on token boundaries.
    const WORDS: &[&str] = &["screen", "screenshot", "tooltip", "minimap", "questlog", "hud", "ui"];
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
        .any(|w| WORDS.contains(&w))
}

/// Detect image MIME type from magic bytes (falls back to path extension, then PNG).
pub fn media_type_for(bytes: &[u8], path: &Path) -> &'static str {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return "image/jpeg";
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return "image/png";
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return "image/gif";
    }
    match path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/png",
    }
}

/// Rough vision token estimate from image dimensions (~1 token per 750 px,
/// matching Claude/OpenAI/Qwen-VL scaling).
pub fn estimate_image_tokens(width: u32, height: u32) -> u64 {
    let px = u64::from(width) * u64::from(height);
    if px == 0 {
        return 1100;
    }
    (px / 750).clamp(85, 2200)
}

/// Read image dimensions cheaply from JPEG/PNG headers without full pixel decode.
pub fn image_dimensions(path: &Path) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok()
}

/// Capture a live frame from Aizome (direct `$AIZOME_SOCKET` IPC first, falling
/// back to `aizomectl` when the socket env var is absent, e.g., eval VMs).
pub fn capture_frame(
    id: u64,
    aizomectl: &[String],
    target: CaptureTarget,
    cancel: &AtomicBool,
) -> Result<CapturedFrame, String> {
    let started = Instant::now();
    let raw_dir = runtime_vision_dir();
    std::fs::create_dir_all(&raw_dir).map_err(|e| format!("{}: {e}", raw_dir.display()))?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let raw_path = raw_dir.join(format!("raw-{}-{seq}.png", std::process::id()));

    let result = if let Some(sock) = aizome_socket() {
        capture_via_socket(&sock, &raw_path, target)
    } else {
        capture_via_cli(aizomectl, &raw_path, target, cancel)
    };

    let window = match result {
        Ok(w) => w,
        Err(e) => {
            let _ = std::fs::remove_file(&raw_path);
            return Err(e);
        }
    };

    let decoded = decode_image_rgba(&raw_path);
    let _ = std::fs::remove_file(&raw_path);
    let (width, height, rgba) = decoded?;
    let capture_ms = started.elapsed().as_millis() as u64;
    Ok(CapturedFrame::from_rgba(id, target, width, height, rgba, window, capture_ms))
}

/// Query the currently focused window metadata without capturing pixels.
pub fn focused_window_context(aizomectl: &[String], cancel: &AtomicBool) -> Option<WindowContext> {
    if let Some(sock) = aizome_socket() {
        return socket_focused_window(&sock).ok().flatten();
    }
    let out = run_aizomectl(aizomectl, &["--json", "windows"], cancel).ok()?;
    let v: Value = serde_json::from_str(out.trim()).ok()?;
    let wins = v.get("windows")?.as_array()?;
    wins.iter().find(|w| w.get("focused").and_then(Value::as_bool).unwrap_or(false)).map(parse_window_value)
}

fn aizome_socket() -> Option<PathBuf> {
    std::env::var_os("AIZOME_SOCKET").filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.exists())
}

fn runtime_vision_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("tasuke")
        .join("vision")
}

fn socket_exchange(sock: &Path, req: &Value) -> Result<Value, String> {
    let mut stream = UnixStream::connect(sock).map_err(|e| format!("Aizome socket {}: {e}", sock.display()))?;
    let timeout = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| format!("writing Aizome IPC: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).map_err(|e| format!("reading Aizome IPC: {e}"))?;
    let v: Value = serde_json::from_str(reply.trim()).map_err(|e| format!("Aizome IPC reply: {e}"))?;
    if v.get("response").and_then(Value::as_str) == Some("error") {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("Aizome rejected the request");
        return Err(msg.to_owned());
    }
    Ok(v)
}

fn socket_focused_window(sock: &Path) -> Result<Option<WindowContext>, String> {
    let v = socket_exchange(sock, &json!({"request": "focused-window"}))?;
    Ok(v.get("window").filter(|w| !w.is_null()).map(parse_window_value))
}

fn socket_primary_output(sock: &Path) -> Result<Option<WindowContext>, String> {
    let v = socket_exchange(sock, &json!({"request": "outputs"}))?;
    Ok(pick_primary_output(&v))
}

fn capture_via_socket(sock: &Path, raw_path: &Path, target: CaptureTarget) -> Result<Option<WindowContext>, String> {
    let path_str = raw_path.to_string_lossy().into_owned();
    let focused = socket_focused_window(sock).ok().flatten();
    let (req, ctx) = match (target, focused) {
        (CaptureTarget::FocusedWindow, Some(win)) if win.id.is_some() => (
            json!({
                "request": "screenshot",
                "window": win.id,
                "path": path_str,
                "clipboard": false,
                "quiet": true,
            }),
            Some(win),
        ),
        _ => {
            let out = socket_primary_output(sock).ok().flatten();
            let mut req = json!({
                "request": "screenshot",
                "path": path_str,
                "clipboard": false,
                "quiet": true,
            });
            if let Some(name) = out.as_ref().and_then(|o| o.output.as_ref()) {
                req["output"] = json!(name);
            }
            (req, out)
        }
    };
    socket_exchange(sock, &req)?;
    Ok(ctx)
}

fn run_aizomectl(aizomectl: &[String], args: &[&str], cancel: &AtomicBool) -> Result<String, String> {
    let mut argv = aizomectl.to_vec();
    argv.extend(args.iter().map(|s| (*s).to_owned()));
    let run = exec::run(&argv, None, &[], None, Duration::from_secs(15), cancel).map_err(|e| e.to_string())?;
    if run.exit_code == Some(0) {
        Ok(run.output)
    } else {
        Err(run.output.trim().chars().take(400).collect())
    }
}

fn capture_via_cli(
    aizomectl: &[String],
    raw_path: &Path,
    target: CaptureTarget,
    cancel: &AtomicBool,
) -> Result<Option<WindowContext>, String> {
    let path_str = raw_path.to_string_lossy().into_owned();
    let focused = if target == CaptureTarget::FocusedWindow {
        run_aizomectl(aizomectl, &["--json", "windows"], cancel)
            .ok()
            .and_then(|out| serde_json::from_str::<Value>(out.trim()).ok())
            .and_then(|v| {
                v.get("windows")?
                    .as_array()?
                    .iter()
                    .find(|w| w.get("focused").and_then(Value::as_bool).unwrap_or(false))
                    .map(parse_window_value)
            })
    } else {
        None
    };

    if let Some(win) = focused
        && let Some(wid) = win.id
    {
        let wid_s = wid.to_string();
        if run_aizomectl(aizomectl, &["screenshot", "--window", &wid_s, &path_str, "--quiet"], cancel).is_ok() {
            return Ok(Some(win));
        }
    }

    let out_ctx = run_aizomectl(aizomectl, &["--json", "outputs"], cancel)
        .ok()
        .and_then(|out| serde_json::from_str::<Value>(out.trim()).ok())
        .and_then(|v| pick_primary_output(&v));
    let mut args = vec!["screenshot"];
    let out_name = out_ctx.as_ref().and_then(|o| o.output.as_deref());
    if let Some(name) = out_name {
        args.extend(["--output", name]);
    }
    args.push(&path_str);
    args.push("--quiet");
    run_aizomectl(aizomectl, &args, cancel)?;
    Ok(out_ctx)
}

fn parse_window_value(w: &Value) -> WindowContext {
    let g = w.get("geometry").unwrap_or(&Value::Null);
    let gf = |k: &str| g.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    WindowContext {
        id: w.get("id").and_then(Value::as_u64),
        title: w.get("title").and_then(Value::as_str).unwrap_or("").to_owned(),
        app_id: w.get("app_id").and_then(Value::as_str).unwrap_or("").to_owned(),
        output: w.get("output").and_then(Value::as_str).map(str::to_owned),
        x: gf("x"),
        y: gf("y"),
        w: gf("w"),
        h: gf("h"),
    }
}

fn pick_primary_output(v: &Value) -> Option<WindowContext> {
    let outputs = v.get("outputs")?.as_array()?;
    let pick = outputs
        .iter()
        .filter(|o| {
            o.get("enabled").and_then(Value::as_bool).unwrap_or(true) && o.get("mirror").is_none_or(Value::is_null)
        })
        .max_by_key(|o| o.get("primary").and_then(Value::as_bool).unwrap_or(false))?;
    let l = pick.get("logical")?;
    let f = |k: &str| l.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    Some(WindowContext {
        id: None,
        title: String::new(),
        app_id: String::new(),
        output: pick.get("name").and_then(Value::as_str).map(str::to_owned),
        x: f("x"),
        y: f("y"),
        w: f("w"),
        h: f("h"),
    })
}

fn decode_image_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("decoding screenshot: {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    rgb
}

/// Area-averaging box downsample from RGBA8 to RGB8 (clean, crisp UI text).
fn resize_rgba_to_rgb(src_w: u32, src_h: u32, rgba: &[u8], dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 3];
    for dy in 0..dh {
        let y0 = dy * sh / dh;
        let y1 = (((dy + 1) * sh) / dh).max(y0 + 1).min(sh);
        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = (((dx + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut r = 0u64;
            let mut g = 0u64;
            let mut b = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row = sy * sw;
                for sx in x0..x1 {
                    let i = (row + sx) * 4;
                    r += u64::from(rgba[i]);
                    g += u64::from(rgba[i + 1]);
                    b += u64::from(rgba[i + 2]);
                    count += 1;
                }
            }
            let o = (dy * dw + dx) * 3;
            out[o] = (r / count) as u8;
            out[o + 1] = (g / count) as u8;
            out[o + 2] = (b / count) as u8;
        }
    }
    out
}

fn downsample_luma(src_w: u32, src_h: u32, rgba: &[u8], dst_w: usize, dst_h: usize) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let mut out = vec![0u8; dst_w * dst_h];
    for dy in 0..dst_h {
        let y0 = dy * sh / dst_h;
        let y1 = (((dy + 1) * sh) / dst_h).max(y0 + 1).min(sh);
        for dx in 0..dst_w {
            let x0 = dx * sw / dst_w;
            let x1 = (((dx + 1) * sw) / dst_w).max(x0 + 1).min(sw);
            let mut sum = 0u64;
            let mut count = 0u64;
            for sy in y0..y1 {
                let row = sy * sw;
                for sx in x0..x1 {
                    let i = (row + sx) * 4;
                    // Rec. 601 integer luma.
                    let y = (77 * u64::from(rgba[i]) + 150 * u64::from(rgba[i + 1]) + 29 * u64::from(rgba[i + 2])) >> 8;
                    sum += y;
                    count += 1;
                }
            }
            out[dy * dst_w + dx] = (sum / count.max(1)) as u8;
        }
    }
    out
}

fn encode_jpeg_rgb(width: u32, height: u32, rgb: &[u8], quality: u8) -> Result<EncodedFrame, String> {
    let mut bytes = Vec::with_capacity((width as usize * height as usize) / 6);
    let enc = JpegEncoder::new_with_quality(&mut bytes, quality);
    enc.write_image(rgb, width, height, ColorType::Rgb8.into()).map_err(|e| format!("encoding JPEG: {e}"))?;
    Ok(EncodedFrame {
        bytes,
        width,
        height,
        media_type: "image/jpeg",
        estimated_tokens: estimate_image_tokens(width, height),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_rgba(w: u32, h: u32, bias: u8) -> Vec<u8> {
        let mut out = vec![0u8; w as usize * h as usize * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y as usize * w as usize + x as usize) * 4;
                out[i] = ((x * 255 / w.max(1)) as u8).saturating_add(bias);
                out[i + 1] = ((y * 255 / h.max(1)) as u8).saturating_add(bias / 2);
                out[i + 2] = (((x ^ y) & 0xff) as u8).saturating_add(bias / 3);
                out[i + 3] = 255;
            }
        }
        out
    }

    #[test]
    fn frame_hash_ignores_identical_frames_and_catches_localized_ui_popup() {
        let a = synthetic_rgba(640, 360, 0);
        let h_a = FrameHash::compute(640, 360, &a);
        let h_same = FrameHash::compute(640, 360, &a);
        assert!(!h_a.differs(&h_same));

        // Draw a small bright tooltip rectangle in the lower-right corner.
        let mut b = a.clone();
        for y in 260..320 {
            for x in 480..600 {
                let i = (y * 640 + x) * 4;
                b[i] = 250;
                b[i + 1] = 240;
                b[i + 2] = 180;
            }
        }
        let h_b = FrameHash::compute(640, 360, &b);
        assert!(h_a.differs(&h_b), "localized UI popup should trigger visual change");
    }

    #[test]
    fn overview_and_native_crop_encode_valid_jpegs_and_map_coordinates() {
        let mut rgba = synthetic_rgba(2560, 1440, 0);
        // Paint a distinct red square in the native top-right quadrant: x=1920..2560, y=0..360.
        for y in 0..360 {
            for x in 1920..2560 {
                let i = (y * 2560 + x) * 4;
                rgba[i] = 240;
                rgba[i + 1] = 20;
                rgba[i + 2] = 20;
            }
        }
        let frame = CapturedFrame::from_rgba(1, CaptureTarget::FocusedWindow, 2560, 1440, rgba, None, 12);
        let overview = frame.encode_overview(1024, DEFAULT_JPEG_QUALITY).unwrap();
        assert_eq!((overview.width, overview.height), (1024, 576));
        assert_eq!(media_type_for(&overview.bytes, Path::new("shot.jpg")), "image/jpeg");
        assert!(overview.estimated_tokens < 900 && overview.estimated_tokens > 400);

        // Request the top-right quarter in overview coordinates (x=768, y=0, w=256, h=144)
        // and confirm it crops native 640×360 pixels cleanly.
        let crop = frame
            .encode_crop(
                Some((overview.width, overview.height)),
                CropRect { x: 768, y: 0, width: 256, height: 144 },
                1024,
                DEFAULT_JPEG_QUALITY,
            )
            .unwrap();
        assert_eq!((crop.width, crop.height), (640, 360));
        let decoded = image::load_from_memory(&crop.bytes).unwrap().to_rgb8();
        let center = decoded.get_pixel(320, 180);
        assert!(center[0] > 200 && center[1] < 60 && center[2] < 60, "expected red crop, got {center:?}");
    }

    #[test]
    fn visual_intent_gates_deictic_and_game_queries_without_over_triggering() {
        assert!(looks_visual("What quest should I do next from my quest log?"));
        assert!(looks_visual("Is this item an upgrade over my current chest?"));
        assert!(looks_visual("Look at my character stats and recommend a leveling zone"));
        assert!(looks_visual("What is this error message?"));
        assert!(!looks_visual("How much free disk space do I have?"));
        assert!(!looks_visual("Remind me to check my backup logs tomorrow"));
        assert!(!looks_visual("What is the fastest way to level Tailoring from 1 to 300?"));
    }

    #[test]
    fn vision_buffer_tracks_per_session_changes_and_preflight_frames() {
        let buf = VisionBuffer::new();
        let s1 = SessionId::parse("20261206-190000-abcd").unwrap();
        let win = WindowContext {
            id: Some(42),
            title: "World of Warcraft".into(),
            app_id: "wow.exe".into(),
            output: Some("DP-1".into()),
            x: 0.0,
            y: 0.0,
            w: 2560.0,
            h: 1440.0,
        };
        let f1 = Arc::new(CapturedFrame::from_rgba(
            1,
            CaptureTarget::FocusedWindow,
            320,
            180,
            synthetic_rgba(320, 180, 0),
            Some(win.clone()),
            8,
        ));
        let info1 = buf.insert_frame(f1.clone(), Some(&s1));
        assert!(info1.changed);
        buf.mark_sent(&s1, &f1);

        let f2 = Arc::new(CapturedFrame::from_rgba(
            2,
            CaptureTarget::FocusedWindow,
            320,
            180,
            synthetic_rgba(320, 180, 0),
            Some(win.clone()),
            7,
        ));
        let info2 = buf.insert_frame(f2.clone(), Some(&s1));
        assert!(!info2.changed, "identical window + pixels must suppress duplicate upload");
        assert!(!buf.has_changed_for(&s1, &f2));

        let mut win2 = win;
        win2.title = "Firefox".into();
        let f3 = Arc::new(CapturedFrame::from_rgba(
            3,
            CaptureTarget::FocusedWindow,
            320,
            180,
            synthetic_rgba(320, 180, 0),
            Some(win2),
            6,
        ));
        let info3 = buf.insert_frame(f3.clone(), Some(&s1));
        assert!(info3.changed, "window title change must register as changed");
        assert!(buf.get(3).is_some());
    }
}
