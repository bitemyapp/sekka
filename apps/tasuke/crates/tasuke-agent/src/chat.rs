//! The conversation as the model sees it: chat messages, kept in the
//! session file and turned into the API's wire format per request (OpenAI's
//! chat locally; Anthropic's or OpenAI's own for a cloud model).

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ids::CallId;
pub use crate::provider::{RawTurn, Wire};

/// Maximum bytes of a text/code attachment inlined into a prompt before truncating
/// (the model still receives the exact file path so `read_file` can inspect more).
pub const INLINE_TEXT_LIMIT: usize = 64 * 1024;
/// Maximum bytes of a PDF or binary document sent inline as base64 to cloud APIs.
pub const INLINE_PDF_LIMIT: usize = 20 * 1024 * 1024;

/// A photo or other file attached by the person to a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub path: PathBuf,
    pub name: String,
    pub mime: String,
    #[serde(default)]
    pub bytes: u64,
}

impl Attachment {
    /// Inspect an existing file on disk and build an [`Attachment`] with detected MIME and size.
    pub fn from_path(path: impl Into<PathBuf>) -> std::io::Result<Attachment> {
        let path = path.into();
        let meta = std::fs::metadata(&path)?;
        let bytes = meta.len();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment")
            .to_owned();
        let mut head = [0u8; 512];
        let n = std::fs::File::open(&path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
        let mime = detect_mime(&head[..n], &path);
        Ok(Attachment { path, name, mime, bytes })
    }

    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/") && self.mime != "image/svg+xml"
    }

    pub fn is_pdf(&self) -> bool {
        self.mime == "application/pdf"
    }

    pub fn is_text(&self) -> bool {
        is_text_mime(&self.mime) || is_text_extension(&self.path)
    }
}

/// Detect MIME type from leading magic bytes, falling back to extension and UTF-8 sniffing.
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
            "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
            "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
            "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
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

pub fn is_text_mime(mime: &str) -> bool {
    let base = mime.split(';').next().unwrap_or(mime).trim().to_ascii_lowercase();
    base.starts_with("text/")
        || matches!(
            base.as_str(),
            "application/json"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
                | "application/javascript"
                | "application/typescript"
                | "application/x-sh"
                | "image/svg+xml"
        )
}

fn is_text_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        ext.as_str(),
        "txt"
            | "md"
            | "markdown"
            | "log"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "svg"
            | "rs"
            | "py"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "cc"
            | "go"
            | "java"
            | "kt"
            | "rb"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "nix"
            | "sql"
            | "lua"
            | "zig"
            | "swift"
            | "diff"
            | "patch"
            | "conf"
            | "cfg"
            | "ini"
            | "env"
    )
}

/// Read up to `max_bytes` of UTF-8 text from `path`. Returns `None` if the file
/// cannot be read or contains binary/non-UTF-8 data.
pub(crate) fn read_text_attachment(path: &Path, mime: &str, max_bytes: usize) -> Option<(String, bool)> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1)).read_to_end(&mut buf).ok()?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() && buf.len() > max_bytes.saturating_sub(4) {
            buf.pop();
        }
    }
    if buf.contains(&0) {
        return None;
    }
    if !(is_text_mime(mime) || is_text_extension(path)) && std::str::from_utf8(&buf).is_err() {
        return None;
    }
    let text = String::from_utf8(buf).ok()?;
    Some((text, truncated))
}

/// Format a non-image attachment as a structured text block for models that don't
/// have a native wire representation for its MIME type (or alongside native blocks).
pub(crate) fn format_file_part_text(path: &Path, name: &str, mime: &str, max_inline_bytes: usize) -> String {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if !path.exists() {
        return format!("[Attached file {name:?} ({mime}) is no longer on disk at {}]", path.display());
    }
    if let Some((text, truncated)) = read_text_attachment(path, mime, max_inline_bytes) {
        let note = if truncated {
            format!(
                "\n[truncated to first {} bytes of {}; use read_file on {} for the rest]",
                text.len(),
                size,
                path.display()
            )
        } else {
            String::new()
        };
        format!(
            "<attachment name=\"{name}\" mime=\"{mime}\" bytes=\"{size}\" path=\"{}\">\n{text}{note}\n</attachment>",
            path.display()
        )
    } else {
        format!(
            "<attachment name=\"{name}\" mime=\"{mime}\" bytes=\"{size}\" path=\"{}\">\n\
             [Binary file attached on disk; inspect it with your tools if needed.]\n\
             </attachment>",
            path.display()
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    /// An image on disk (PNG, JPEG, WebP, GIF); sent as base64 / data URL.
    Image {
        path: PathBuf,
    },
    /// A non-image file attached by the person (PDF, text/code, audio, binary, etc.).
    File {
        path: PathBuf,
        name: String,
        mime: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Parts(Vec<Part>),
}

impl Default for Content {
    fn default() -> Content {
        Content::Text(String::new())
    }
}

impl Content {
    /// The text parts, joined.
    pub fn text(&self) -> String {
        match self {
            Content::Text(t) => t.clone(),
            Content::Parts(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    Part::Text { text } => Some(text.as_str()),
                    Part::Image { .. } | Part::File { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    pub fn images(&self) -> usize {
        match self {
            Content::Text(_) => 0,
            Content::Parts(parts) => parts.iter().filter(|p| matches!(p, Part::Image { .. })).count(),
        }
    }

    pub fn files(&self) -> usize {
        match self {
            Content::Text(_) => 0,
            Content::Parts(parts) => parts.iter().filter(|p| matches!(p, Part::File { .. })).count(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Content::Text(t) => t.len(),
            Content::Parts(parts) => parts
                .iter()
                .map(|p| match p {
                    Part::Text { text } => text.len(),
                    Part::Image { .. } | Part::File { .. } => 0,
                })
                .sum(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0 && self.images() == 0 && self.files() == 0
    }
}

/// A tool call as the model sent it: the arguments are its JSON text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireCall {
    pub id: CallId,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<WireCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<CallId>,
    /// Optional wire-specific tool output item for provider-native client tools
    /// (e.g. OpenAI `local_shell_call_output`, `apply_patch_call_output`,
    /// `computer_call_output`, `mcp_approval_response`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_output: Option<serde_json::Value>,
    /// A cloud model's reply as its API gave it, replayed unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<RawTurn>,
}

impl Message {
    pub fn system(text: impl Into<String>) -> Message {
        Message::new(Role::System, Content::Text(text.into()))
    }

    pub fn user(text: impl Into<String>) -> Message {
        Message::new(Role::User, Content::Text(text.into()))
    }

    pub fn assistant(text: impl Into<String>) -> Message {
        Message::new(Role::Assistant, Content::Text(text.into()))
    }

    pub fn tool(id: CallId, text: impl Into<String>) -> Message {
        Message { tool_call_id: Some(id), ..Message::new(Role::Tool, Content::Text(text.into())) }
    }

    pub fn tool_with_wire(id: CallId, text: impl Into<String>, wire_output: serde_json::Value) -> Message {
        Message {
            tool_call_id: Some(id),
            wire_output: Some(wire_output),
            ..Message::new(Role::Tool, Content::Text(text.into()))
        }
    }

    pub fn tool_parts(id: CallId, parts: Vec<Part>) -> Message {
        Message { tool_call_id: Some(id), ..Message::new(Role::Tool, Content::Parts(parts)) }
    }

    pub fn new(role: Role, content: Content) -> Message {
        Message {
            role,
            content,
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            wire_output: None,
            raw: None,
        }
    }
}
