//! Photos and file attachments for the composer and transcript, plus
//! off-UI-thread clipboard reading (text, images, PDFs, copied files) and
//! image copying (`PreparedClipboard`).

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aizome_kit::{ClipboardRead, Icon, PreparedClipboard};

const TEXT_READ_TIMEOUT: Duration = Duration::from_secs(2);
const TEXT_MAX_BYTES: usize = 16 * 1024 * 1024;
const MEDIA_READ_TIMEOUT: Duration = Duration::from_secs(5);
const MEDIA_MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;

const GNOME_FILES: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";

/// A photo or file attached to a draft or sent user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    pub bytes: u64,
    /// True when Tasuke wrote a staged copy from raw clipboard data into its draft directory.
    pub staged: bool,
}

impl Attachment {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/") && self.mime != "image/svg+xml"
    }

    pub fn from_path(path: impl Into<PathBuf>) -> Result<Attachment, String> {
        let path = path.into();
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_dir() {
            return Err(format!("{} is a folder", path.display()));
        }
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", path.display()));
        }
        if meta.len() > MAX_ATTACHMENT_BYTES {
            return Err(format!(
                "{} is {} (larger than the {} limit)",
                path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
                format_bytes(meta.len()),
                format_bytes(MAX_ATTACHMENT_BYTES)
            ));
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment")
            .to_owned();
        let mut head = [0u8; 512];
        let n = std::fs::File::open(&path).and_then(|mut f| f.read(&mut head))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mime = detect_mime(&head[..n], &path);
        Ok(Attachment { path, name, mime, bytes: meta.len(), staged: false })
    }

    #[cfg(feature = "live")]
    pub fn to_agent(&self) -> tasuke_agent::Attachment {
        tasuke_agent::Attachment {
            path: self.path.clone(),
            name: self.name.clone(),
            mime: self.mime.clone(),
            bytes: self.bytes,
        }
    }

    #[cfg(feature = "live")]
    pub fn from_agent(a: tasuke_agent::Attachment) -> Attachment {
        Attachment { path: a.path, name: a.name, mime: a.mime, bytes: a.bytes, staged: false }
    }
}

/// Wrapper around [`PreparedClipboard`] implementing `Debug` for `Msg`.
#[derive(Clone)]
pub struct PreparedClip(pub PreparedClipboard);

impl std::fmt::Debug for PreparedClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedClip(..)")
    }
}

/// Result of reading the system clipboard on a worker thread for a paste action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Text(String),
    Attachments { items: Vec<Attachment>, notice: Option<String> },
    Empty,
    Error(String),
}

/// Inspect a captured [`ClipboardRead`] snapshot on a worker thread and produce
/// either plain text or staged photo/file attachments.
pub fn read_clipboard_paste(read: &ClipboardRead, plain_text_only: bool) -> PasteOutcome {
    if !read.is_current() {
        return PasteOutcome::Empty;
    }

    if plain_text_only {
        return match read.read(TEXT_READ_TIMEOUT, TEXT_MAX_BYTES) {
            Some(text) if !text.is_empty() => PasteOutcome::Text(text.to_string()),
            _ => PasteOutcome::Empty,
        };
    }

    let types = read.types();
    if types.is_empty() {
        return PasteOutcome::Empty;
    }

    // 1. Copied files from a file manager (`x-special/gnome-copied-files` or `text/uri-list`).
    // Checked before plain text because file managers also offer file paths as `text/plain`.
    if let Some(uri_mime) = find_mime(&types, &[GNOME_FILES, URI_LIST])
        && let Some(raw) = read.read_type(&uri_mime, TEXT_READ_TIMEOUT, TEXT_MAX_BYTES)
    {
        let urls = parse_clipboard_urls(&uri_mime, &raw);
        let paths = parse_file_urls(&urls);
        if !paths.is_empty() {
            let (items, notice) = attachments_from_paths(paths);
            if !items.is_empty() {
                return PasteOutcome::Attachments { items, notice };
            }
            if let Some(msg) = notice {
                return PasteOutcome::Error(msg);
            }
        }
    }

    // 2. Copied image/photo/screenshot (`image/png`, `image/jpeg`, `image/webp`, `image/gif`, `image/bmp`).
    // Checked before plain text because browsers often offer both `image/png` and `text/html`/URL on Copy Image.
    if let Some(img_mime) = select_image_mime(&types) {
        if let Some(bytes) = read.read_type(&img_mime, MEDIA_READ_TIMEOUT, MEDIA_MAX_BYTES)
            && !bytes.is_empty()
        {
            return match stage_clipboard_image(&bytes, &img_mime) {
                Ok(att) => PasteOutcome::Attachments { items: vec![att], notice: None },
                Err(e) => PasteOutcome::Error(e),
            };
        }
        return PasteOutcome::Error("Couldn't read the image from the clipboard (too large or timed out).".into());
    }

    // 3. Raw PDF on the clipboard when no plain text is offered.
    let has_text = types.iter().any(|m| is_plain_text_mime(m));
    if !has_text
        && let Some(pdf_mime) = find_mime(&types, &["application/pdf"])
        && let Some(bytes) = read.read_type(&pdf_mime, MEDIA_READ_TIMEOUT, MEDIA_MAX_BYTES)
        && !bytes.is_empty()
    {
        return match stage_clipboard_bytes(&bytes, "pasted-document", "pdf", "application/pdf") {
            Ok(att) => PasteOutcome::Attachments { items: vec![att], notice: None },
            Err(e) => PasteOutcome::Error(e),
        };
    }

    // 4. Plain text.
    if let Some(text) = read.read(TEXT_READ_TIMEOUT, TEXT_MAX_BYTES)
        && !text.is_empty()
    {
        return PasteOutcome::Text(text.to_string());
    }

    PasteOutcome::Empty
}

/// File managers need a URI, not just text. Escape raw bytes, including
/// newlines, so one filename always produces exactly one clipboard entry.
pub fn prepare_file_clipboard(path: &Path) -> Result<PreparedClipboard, String> {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;

    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err(format!("{} is not an available file", path.display()));
    }
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(char::from(b));
        } else {
            write!(uri, "%{b:02X}").unwrap();
        }
    }
    PreparedClipboard::new(
        Some(path.display().to_string()),
        vec![
            (GNOME_FILES.into(), Arc::from(format!("copy\n{uri}").into_bytes())),
            (URI_LIST.into(), Arc::from(format!("{uri}\r\n").into_bytes())),
        ],
    )
    .map_err(|e| e.to_string())
}

/// Build a multi-representation [`PreparedClipboard`] containing an image's PNG
/// bytes (plus its original format if JPEG/WebP/GIF) so other apps and Tasuke
/// itself can paste the photo directly.
pub fn prepare_image_clipboard(path: &Path) -> Result<PreparedClipboard, String> {
    let raw = std::fs::read(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let mime = detect_mime(&raw, path);
    let mut reps: Vec<(String, Arc<[u8]>)> = Vec::new();
    if mime == "image/png" {
        reps.push(("image/png".into(), Arc::from(raw)));
    } else {
        // Always offer `image/png` because most Wayland apps request PNG first.
        let img = image::load_from_memory(&raw).map_err(|e| format!("couldn't decode image: {e}"))?;
        let mut png_bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .map_err(|e| format!("couldn't encode PNG: {e}"))?;
        reps.push(("image/png".into(), Arc::from(png_bytes)));
        if matches!(mime.as_str(), "image/jpeg" | "image/webp" | "image/gif") {
            reps.push((mime, Arc::from(raw)));
        }
    }
    PreparedClipboard::from_representations(reps).map_err(|e| format!("couldn't prepare clipboard image: {e}"))
}

/// Turn local paths (from paste URI list, drag-and-drop, or Hako picker) into
/// [`Attachment`]s, returning an optional user-facing notice if any were skipped.
pub fn attachments_from_paths(paths: Vec<PathBuf>) -> (Vec<Attachment>, Option<String>) {
    let mut items = Vec::new();
    let mut skipped_dirs = 0usize;
    let mut errors: Vec<String> = Vec::new();

    for path in paths {
        if path.is_dir() {
            skipped_dirs += 1;
            continue;
        }
        match Attachment::from_path(&path) {
            Ok(att) => items.push(att),
            Err(e) => errors.push(e),
        }
    }

    let mut notes = Vec::new();
    if skipped_dirs > 0 {
        notes.push(if skipped_dirs == 1 {
            "Skipped 1 folder (attach individual files, or add folders under Projects).".to_owned()
        } else {
            format!("Skipped {skipped_dirs} folders (attach individual files, or add folders under Projects).")
        });
    }
    if !errors.is_empty() {
        notes.push(errors.join("; "));
    }
    let notice = (!notes.is_empty()).then(|| notes.join(" "));
    (items, notice)
}

/// Parse `file://` URLs (from `Event::Drop` or clipboard `text/uri-list`) into local paths.
pub fn parse_file_urls(urls: &[String]) -> Vec<PathBuf> {
    urls.iter().filter_map(|u| decode_file_uri(u.trim())).collect()
}

pub fn decode_file_uri(uri: &str) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let rest = uri.strip_prefix("file://").or_else(|| uri.strip_prefix("FILE://"))?;
    let path_part = rest
        .strip_prefix("localhost")
        .or_else(|| rest.strip_prefix("LOCALHOST"))
        .unwrap_or(rest);
    let path_part = path_part.split(['?', '#']).next().unwrap_or(path_part);
    if !path_part.starts_with('/') {
        return None;
    }
    let bytes = path_part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

fn parse_clipboard_urls(mime: &str, data: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(data);
    if mime.eq_ignore_ascii_case(GNOME_FILES) {
        // First line is "copy" or "cut", followed by one URI per line.
        text.lines().skip(1).map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect()
    } else {
        text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_owned).collect()
    }
}

fn find_mime(offered: &[String], wanted: &[&str]) -> Option<String> {
    for want in wanted {
        if let Some(found) = offered.iter().find(|m| m.trim().eq_ignore_ascii_case(want)) {
            return Some(found.clone());
        }
    }
    None
}

fn select_image_mime(offered: &[String]) -> Option<String> {
    let preferred = ["image/png", "image/jpeg", "image/webp", "image/gif", "image/bmp"];
    if let Some(found) = find_mime(offered, &preferred) {
        return Some(found);
    }
    offered
        .iter()
        .find(|m| {
            let lower = m.trim().to_ascii_lowercase();
            lower.starts_with("image/") && lower != "image/svg+xml"
        })
        .cloned()
}

fn is_plain_text_mime(mime: &str) -> bool {
    let lower = mime.trim().to_ascii_lowercase();
    lower.starts_with("text/plain")
        || matches!(lower.as_str(), "utf8_string" | "string" | "text")
}

fn draft_dir() -> PathBuf {
    if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(rt).join("tasuke").join("drafts")
    } else {
        std::env::temp_dir().join("tasuke-drafts")
    }
}

fn unique_stamp() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("{secs}-{}-{seq}", std::process::id())
}

fn stage_clipboard_image(bytes: &[u8], offered_mime: &str) -> Result<Attachment, String> {
    let detected = detect_mime(bytes, Path::new(""));
    let mime = if detected.starts_with("image/") && detected != "image/svg+xml" {
        detected
    } else {
        offered_mime.split(';').next().unwrap_or("image/png").trim().to_ascii_lowercase()
    };

    // Normalize BMP or exotic image formats to PNG so all vision models accept them.
    let (final_bytes, ext, final_mime): (Vec<u8>, &'static str, &'static str) = match mime.as_str() {
        "image/png" => (bytes.to_vec(), "png", "image/png"),
        "image/jpeg" => (bytes.to_vec(), "jpg", "image/jpeg"),
        "image/webp" => (bytes.to_vec(), "webp", "image/webp"),
        "image/gif" => (bytes.to_vec(), "gif", "image/gif"),
        _ => {
            let img = image::load_from_memory(bytes)
                .map_err(|e| format!("Couldn't decode pasted image ({mime}): {e}"))?;
            let mut png = Vec::new();
            img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| format!("Couldn't convert pasted image to PNG: {e}"))?;
            (png, "png", "image/png")
        }
    };
    stage_clipboard_bytes(&final_bytes, "pasted-image", ext, final_mime)
}

fn stage_clipboard_bytes(bytes: &[u8], stem: &str, ext: &str, mime: &str) -> Result<Attachment, String> {
    let dir = draft_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't create draft dir {}: {e}", dir.display()))?;
    let stamp = unique_stamp();
    let filename = format!("{stem}-{stamp}.{ext}");
    let display_name = format!("{stem}.{ext}");
    let path = dir.join(&filename);
    std::fs::write(&path, bytes).map_err(|e| format!("couldn't save pasted file {}: {e}", path.display()))?;
    Ok(Attachment {
        path,
        name: display_name,
        mime: mime.to_owned(),
        bytes: bytes.len() as u64,
        staged: true,
    })
}

/// Detect MIME type from magic bytes and filename extension.
pub fn detect_mime(head: &[u8], path: &Path) -> String {
    if head.len() >= 8 && &head[..8] == b"\x89PNG\r\n\x1a\n" {
        return "image/png".into();
    }
    if head.len() >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
        return "image/jpeg".into();
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if head.len() >= 6 && (&head[..6] == b"GIF87a" || &head[..6] == b"GIF89a") {
        return "image/gif".into();
    }
    if head.len() >= 2 && &head[..2] == b"BM" {
        return "image/bmp".into();
    }
    if head.len() >= 5 && &head[..5] == b"%PDF-" {
        return "application/pdf".into();
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()) {
        let by_ext = match ext.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "webp" => Some("image/webp"),
            "gif" => Some("image/gif"),
            "bmp" => Some("image/bmp"),
            "svg" => Some("image/svg+xml"),
            "pdf" => Some("application/pdf"),
            "txt" | "log" | "env" | "conf" | "cfg" | "ini" => Some("text/plain"),
            "md" | "markdown" => Some("text/markdown"),
            "csv" => Some("text/csv"),
            "tsv" => Some("text/tab-separated-values"),
            "html" | "htm" => Some("text/html"),
            "css" => Some("text/css"),
            "xml" => Some("application/xml"),
            "json" | "jsonl" => Some("application/json"),
            "yaml" | "yml" => Some("application/yaml"),
            "toml" => Some("application/toml"),
            "rs" | "py" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "cc" | "go"
            | "java" | "kt" | "rb" | "sh" | "bash" | "zsh" | "fish" | "nix" | "sql" | "lua" | "zig" | "swift"
            | "diff" | "patch" => Some("text/plain"),
            "mp3" => Some("audio/mpeg"),
            "wav" => Some("audio/wav"),
            "ogg" | "opus" => Some("audio/ogg"),
            "flac" => Some("audio/flac"),
            "m4a" => Some("audio/mp4"),
            "mp4" => Some("video/mp4"),
            "webm" => Some("video/webm"),
            "mkv" => Some("video/x-matroska"),
            "zip" => Some("application/zip"),
            "tar" => Some("application/x-tar"),
            "gz" | "tgz" => Some("application/gzip"),
            "xz" => Some("application/x-xz"),
            "7z" => Some("application/x-7z-compressed"),
            _ => None,
        };
        if let Some(m) = by_ext {
            return m.into();
        }
    }
    if !head.is_empty() && !head.contains(&0) && std::str::from_utf8(head).is_ok() {
        return "text/plain".into();
    }
    "application/octet-stream".into()
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MIB {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{:.1} MB", bytes as f64 / MIB)
    }
}

pub fn icon_for(mime: &str, name: &str) -> Icon {
    if mime.starts_with("image/") {
        return Icon::FileImage;
    }
    if mime.starts_with("audio/") {
        return Icon::FileMusic;
    }
    if mime.starts_with("video/") {
        return Icon::Video;
    }
    if matches!(
        mime,
        "application/zip" | "application/x-tar" | "application/gzip" | "application/x-xz" | "application/x-7z-compressed"
    ) {
        return Icon::FileArchive;
    }
    if matches!(mime, "text/csv" | "text/tab-separated-values")
        || name.ends_with(".xlsx")
        || name.ends_with(".ods")
    {
        return Icon::FileSpreadsheet;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase());
    if matches!(
        ext.as_deref(),
        Some(
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "go" | "java" | "nix" | "sh" | "json"
                | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "sql" | "lua"
        )
    ) {
        return Icon::FileCode;
    }
    if mime == "application/pdf" || mime.starts_with("text/") {
        return Icon::FileText;
    }
    Icon::File
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn copy_file_round_trip_is_one_attachment_or_plain_path() {
        let path = std::env::temp_dir().join(format!("{} 日 #?%\nnotes.txt", unique_stamp()));
        std::fs::write(&path, b"hello").unwrap();
        let clip = prepare_file_clipboard(&path).unwrap();
        for mime in [GNOME_FILES, URI_LIST] {
            let urls = parse_clipboard_urls(mime, clip.data(mime).unwrap());
            assert_eq!(parse_file_urls(&urls), vec![path.clone()]);
        }
        let read = ClipboardRead::from_prepared(&clip);
        assert_eq!(read_clipboard_paste(&read, false), PasteOutcome::Attachments {
            items: vec![Attachment::from_path(&path).unwrap()], notice: None,
        });
        assert_eq!(read_clipboard_paste(&read, true), PasteOutcome::Text(path.display().to_string()));
        std::fs::remove_file(&path).unwrap();
        assert!(prepare_file_clipboard(&path).is_err());
    }

    #[test]
    fn paste_prefers_copied_files_over_plain_text_paths() {
        let dir = std::env::temp_dir().join(format!("tasuke-attach-test-{}", unique_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("spec.pdf");
        std::fs::write(&pdf, b"%PDF-1.7 test").unwrap();

        let uri = format!("file://{}\r\n", pdf.display());
        let prep = PreparedClipboard::new(
            Some(pdf.display().to_string()),
            vec![(URI_LIST.into(), Arc::from(uri.into_bytes()))],
        )
        .unwrap();
        let read = ClipboardRead::from_prepared(&prep);

        match read_clipboard_paste(&read, false) {
            PasteOutcome::Attachments { items, notice } => {
                assert!(notice.is_none());
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].name, "spec.pdf");
                assert_eq!(items[0].mime, "application/pdf");
                assert_eq!(items[0].path, pdf);
                assert!(!items[0].staged);
            }
            other => panic!("expected Attachments, got {other:?}"),
        }

        // Paste as Plain Text ignores the URI list and pastes the text path.
        assert_eq!(
            read_clipboard_paste(&read, true),
            PasteOutcome::Text(pdf.display().to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paste_handles_clipboard_png_image_and_round_trips_copy_image() {
        let png = tiny_png();
        let prep = PreparedClipboard::from_representations(vec![("image/png".into(), Arc::from(png.clone()))]).unwrap();
        let read = ClipboardRead::from_prepared(&prep);

        let att = match read_clipboard_paste(&read, false) {
            PasteOutcome::Attachments { items, notice } => {
                assert!(notice.is_none());
                assert_eq!(items.len(), 1);
                items.into_iter().next().unwrap()
            }
            other => panic!("expected image attachment, got {other:?}"),
        };
        assert!(att.is_image());
        assert_eq!(att.mime, "image/png");
        assert!(att.staged);
        assert!(att.path.exists());

        // Copy it back to clipboard and verify PNG bytes are offered.
        let copied = prepare_image_clipboard(&att.path).unwrap();
        assert_eq!(copied.data("image/png"), Some(png.as_slice()));

        let _ = std::fs::remove_file(&att.path);
    }

    #[test]
    fn paste_falls_back_to_plain_text() {
        let read = ClipboardRead::from_text(Some(Arc::from("hello clipboard")));
        assert_eq!(read_clipboard_paste(&read, false), PasteOutcome::Text("hello clipboard".into()));
    }

    #[test]
    fn decodes_percent_encoded_file_uris() {
        assert_eq!(
            decode_file_uri("file:///home/scott/My%20Photos/cat%20pic.png"),
            Some(PathBuf::from("/home/scott/My Photos/cat pic.png"))
        );
        assert_eq!(
            decode_file_uri("file://localhost/tmp/a%20b.pdf"),
            Some(PathBuf::from("/tmp/a b.pdf"))
        );
        assert_eq!(decode_file_uri("https://example.com/a.png"), None);
    }
}
