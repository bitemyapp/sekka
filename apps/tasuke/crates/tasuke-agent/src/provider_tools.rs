//! Provider-specific built-in tool schemas (OpenAI Responses API & Anthropic
//! Messages API) and local execution handlers for provider-native client tools
//! (`apply_patch`, `str_replace_based_edit_tool`, `memory`, `computer`, and
//! base64 image artifact decoding for OpenAI `image_generation`).

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};
use tasuke_models::{AnthropicToolsConfig, OpenAiToolsConfig};

use crate::desktop::Desktop;
use crate::event::{MouseButton, ToolOutput};
use crate::options::DataDir;

/// Built-in Anthropic request additions computed from [`AnthropicToolsConfig`].
#[derive(Clone, Debug, Default)]
pub(crate) struct AnthropicBuiltins {
    pub tools: Vec<Value>,
    pub mcp_servers: Vec<Value>,
    pub betas: Vec<&'static str>,
}

/// Whether `model` supports Claude 4.6+ / 5+ server tool versions (`20260120` / `20260209`).
pub(crate) fn anthropic_supports_2026_tools(model: &str) -> bool {
    let tail = model.trim_start_matches("claude-");
    ["opus-4-6", "opus-4-7", "opus-4-8", "sonnet-4-6"].iter().any(|m| tail.starts_with(m))
        || tail.split('-').nth(1).and_then(|v| v.parse::<u32>().ok()).is_some_and(|major| major >= 5)
}

/// Build OpenAI Responses API built-in tool objects and corresponding `include`
/// fields for stateless (`store: false`) multi-turn replay.
pub(crate) fn openai_builtin_tools(
    cfg: &OpenAiToolsConfig,
    screen: (u32, u32),
    desktop_active: bool,
    act: bool,
) -> (Vec<Value>, Vec<&'static str>) {
    let mut tools = Vec::new();
    let mut includes: Vec<&'static str> = Vec::new();

    if cfg.web_search {
        let mut obj = Map::new();
        obj.insert("type".into(), json!("web_search"));
        let ctx = cfg.web_search_context_size.trim();
        if matches!(ctx, "low" | "medium" | "high") {
            obj.insert("search_context_size".into(), json!(ctx));
        }
        if !cfg.web_search_allowed_domains.is_empty() {
            obj.insert("filters".into(), json!({"allowed_domains": cfg.web_search_allowed_domains}));
        }
        tools.push(Value::Object(obj));
        includes.push("web_search_call.action.sources");
    }

    if cfg.code_interpreter {
        let mem = cfg.code_interpreter_memory.trim();
        let container = if matches!(mem, "1g" | "4g" | "16g" | "64g") {
            json!({"type": "auto", "memory_limit": mem})
        } else {
            json!({"type": "auto"})
        };
        tools.push(json!({"type": "code_interpreter", "container": container}));
        includes.push("code_interpreter_call.outputs");
    }

    if cfg.image_generation {
        let mut obj = Map::new();
        obj.insert("type".into(), json!("image_generation"));
        let q = cfg.image_generation_quality.trim();
        if matches!(q, "low" | "medium" | "high" | "auto") {
            obj.insert("quality".into(), json!(q));
        }
        let sz = cfg.image_generation_size.trim();
        if matches!(sz, "1024x1024" | "1024x1536" | "1536x1024" | "auto") {
            obj.insert("size".into(), json!(sz));
        }
        tools.push(Value::Object(obj));
    }

    if cfg.file_search && !cfg.file_search_vector_store_ids.is_empty() {
        let mut obj = Map::new();
        obj.insert("type".into(), json!("file_search"));
        obj.insert("vector_store_ids".into(), json!(cfg.file_search_vector_store_ids));
        if let Some(max) = cfg.file_search_max_results {
            obj.insert("max_num_results".into(), json!(max.clamp(1, 50)));
        }
        tools.push(Value::Object(obj));
        includes.push("file_search_call.results");
    }

    if cfg.hosted_shell {
        tools.push(json!({"type": "shell", "environment": {"type": "container_auto"}}));
    }

    if cfg.local_shell {
        tools.push(json!({"type": "local_shell"}));
    }

    if cfg.apply_patch && act {
        tools.push(json!({"type": "apply_patch"}));
    }

    if cfg.computer_use && desktop_active && act {
        tools.push(json!({
            "type": "computer_use_preview",
            "display_width": screen.0.max(1),
            "display_height": screen.1.max(1),
            "environment": "linux",
        }));
    }

    if cfg.mcp {
        for srv in &cfg.mcp_servers {
            let label = srv.label.trim();
            let url = srv.url.trim();
            if label.is_empty() || url.is_empty() {
                continue;
            }
            let mut obj = Map::new();
            obj.insert("type".into(), json!("mcp"));
            obj.insert("server_label".into(), json!(label));
            obj.insert("server_url".into(), json!(url));
            let approval = if srv.require_approval.trim() == "never" { "never" } else { "always" };
            obj.insert("require_approval".into(), json!(approval));
            if let Some(tok) = srv.resolve_token(tasuke_models::CloudProvider::OpenAi) {
                obj.insert("authorization".into(), json!(tok));
            }
            if !srv.allowed_tools.is_empty() {
                obj.insert("allowed_tools".into(), json!(srv.allowed_tools));
            }
            tools.push(Value::Object(obj));
        }
    }

    (tools, includes)
}

/// Build Anthropic Messages API built-in tools, remote MCP servers, and
/// required `anthropic-beta` header tokens.
pub(crate) fn anthropic_builtin_tools(
    model: &str,
    cfg: &AnthropicToolsConfig,
    screen: (u32, u32),
    desktop_active: bool,
    act: bool,
) -> AnthropicBuiltins {
    let mut out = AnthropicBuiltins::default();
    let push_beta = |betas: &mut Vec<&'static str>, b: &'static str| {
        if !betas.contains(&b) {
            betas.push(b);
        }
    };
    let modern = anthropic_supports_2026_tools(model);
    let dynamic_web = cfg.dynamic_web_filtering && modern;

    if cfg.web_search {
        let mut obj = Map::new();
        obj.insert("type".into(), json!(if dynamic_web { "web_search_20260209" } else { "web_search_20250305" }));
        obj.insert("name".into(), json!("web_search"));
        if let Some(max) = cfg.web_max_uses {
            obj.insert("max_uses".into(), json!(max.clamp(1, 50)));
        }
        if !cfg.web_allowed_domains.is_empty() {
            obj.insert("allowed_domains".into(), json!(cfg.web_allowed_domains));
        } else if !cfg.web_blocked_domains.is_empty() {
            obj.insert("blocked_domains".into(), json!(cfg.web_blocked_domains));
        }
        out.tools.push(Value::Object(obj));
        if dynamic_web {
            push_beta(&mut out.betas, "code-execution-web-tools-2026-02-09");
        }
    }

    if cfg.web_fetch {
        let mut obj = Map::new();
        obj.insert("type".into(), json!(if dynamic_web { "web_fetch_20260209" } else { "web_fetch_20250910" }));
        obj.insert("name".into(), json!("web_fetch"));
        obj.insert("citations".into(), json!({"enabled": true}));
        if let Some(max) = cfg.web_max_uses {
            obj.insert("max_uses".into(), json!(max.clamp(1, 50)));
        }
        if !cfg.web_allowed_domains.is_empty() {
            obj.insert("allowed_domains".into(), json!(cfg.web_allowed_domains));
        } else if !cfg.web_blocked_domains.is_empty() {
            obj.insert("blocked_domains".into(), json!(cfg.web_blocked_domains));
        }
        out.tools.push(Value::Object(obj));
        if dynamic_web {
            push_beta(&mut out.betas, "code-execution-web-tools-2026-02-09");
        } else {
            push_beta(&mut out.betas, "web-fetch-2025-09-10");
        }
    }

    if cfg.code_execution {
        if modern {
            out.tools.push(json!({"type": "code_execution_20260120", "name": "code_execution"}));
            push_beta(&mut out.betas, "code-execution-web-tools-2026-02-09");
        } else {
            out.tools.push(json!({"type": "code_execution_20250825", "name": "code_execution"}));
            push_beta(&mut out.betas, "code-execution-2025-08-25");
        }
    }

    if cfg.tool_search {
        let regex = cfg.tool_search_mode.trim().eq_ignore_ascii_case("regex");
        out.tools.push(if regex {
            json!({"type": "tool_search_tool_regex_20251119", "name": "tool_search_tool_regex"})
        } else {
            json!({"type": "tool_search_tool_bm25_20251119", "name": "tool_search_tool_bm25"})
        });
        push_beta(&mut out.betas, "advanced-tool-use-2025-11-20");
    }

    if cfg.bash {
        out.tools.push(json!({"type": "bash_20250124", "name": "bash"}));
    }

    if cfg.text_editor {
        out.tools.push(json!({"type": "text_editor_20250728", "name": "str_replace_based_edit_tool"}));
    }

    if cfg.memory {
        out.tools.push(json!({"type": "memory_20250818", "name": "memory"}));
        push_beta(&mut out.betas, "context-management-2025-06-27");
    }

    if cfg.computer && desktop_active && act {
        out.tools.push(json!({
            "type": "computer_20251124",
            "name": "computer",
            "display_width_px": screen.0.max(1),
            "display_height_px": screen.1.max(1),
        }));
        push_beta(&mut out.betas, "computer-use-2025-11-24");
    }

    if cfg.mcp {
        for srv in &cfg.mcp_servers {
            let name = srv.label.trim();
            let url = srv.url.trim();
            if name.is_empty() || url.is_empty() {
                continue;
            }
            let mut s = Map::new();
            s.insert("type".into(), json!("url"));
            s.insert("name".into(), json!(name));
            s.insert("url".into(), json!(url));
            if let Some(tok) = srv.resolve_token(tasuke_models::CloudProvider::Anthropic) {
                s.insert("authorization_token".into(), json!(tok));
            }
            out.mcp_servers.push(Value::Object(s));
            let mut toolset = Map::new();
            toolset.insert("type".into(), json!("mcp_toolset"));
            toolset.insert("mcp_server_name".into(), json!(name));
            if !srv.allowed_tools.is_empty() {
                let mut configs = Map::new();
                for t in &srv.allowed_tools {
                    configs.insert(t.clone(), json!({"enabled": true}));
                }
                toolset.insert("default_config".into(), json!({"enabled": false}));
                toolset.insert("configs".into(), Value::Object(configs));
            }
            out.tools.push(Value::Object(toolset));
        }
        if !out.mcp_servers.is_empty() {
            push_beta(&mut out.betas, "mcp-client-2025-11-20");
        }
    }

    out
}

// ---------------------------------------------------------------------------
// OpenAI V4A `apply_patch` execution

/// Apply an OpenAI `apply_patch` operation (`create_file`, `update_file`, `delete_file`).
pub(crate) fn exec_apply_patch(operation: &str, path: &Path, diff: &str) -> ToolOutput {
    match operation {
        "create_file" => {
            let content = decode_v4a_create_diff(diff);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && let Err(e) = fs::create_dir_all(parent)
            {
                return ToolOutput::failed(format!("couldn't create {}: {e}", parent.display()));
            }
            match fs::write(path, &content) {
                Ok(()) => ToolOutput::done(format!("Created {} ({} bytes).", path.display(), content.len())),
                Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
            }
        }
        "delete_file" => match fs::remove_file(path) {
            Ok(()) => ToolOutput::done(format!("Deleted {}.", path.display())),
            Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
        },
        "update_file" => {
            let current = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
            };
            match apply_v4a_update(&current, diff) {
                Ok((updated, hunks)) => match fs::write(path, &updated) {
                    Ok(()) => ToolOutput::done(format!("Updated {} ({hunks} hunk(s) applied).", path.display())),
                    Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
                },
                Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
            }
        }
        other => ToolOutput::failed(format!("unsupported apply_patch operation {other:?}")),
    }
}

/// OpenAI's `create_file` diff prefixes each line with `+` (or omits it if raw).
fn decode_v4a_create_diff(diff: &str) -> String {
    let lines: Vec<&str> = diff.lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    let all_prefixed = lines.iter().all(|l| l.starts_with('+') || l.starts_with("@@") || l.is_empty());
    let mut out = String::new();
    for line in &lines {
        if all_prefixed && line.starts_with("@@") {
            continue;
        }
        let body = if all_prefixed { line.strip_prefix('+').unwrap_or(line) } else { line };
        out.push_str(body);
        out.push('\n');
    }
    if !diff.ends_with('\n') && out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Apply V4A / unified-style `@@` hunks to `original`.
pub(crate) fn apply_v4a_update(original: &str, diff: &str) -> Result<(String, usize), String> {
    let trailing_newline = original.ends_with('\n');
    let mut lines: Vec<String> = original.lines().map(str::to_owned).collect();

    #[derive(Default)]
    struct Hunk {
        header: String,
        old_lines: Vec<String>,
        new_lines: Vec<String>,
    }

    let mut hunks: Vec<Hunk> = Vec::new();
    let mut cur: Option<Hunk> = None;
    for raw in diff.lines() {
        if raw.starts_with("@@") {
            if let Some(h) = cur.take() {
                hunks.push(h);
            }
            let header = raw.trim_start_matches("@@").trim().to_owned();
            cur = Some(Hunk { header, ..Hunk::default() });
            continue;
        }
        if raw.starts_with("*** End of File") || raw.starts_with("\\ No newline") {
            continue;
        }
        let h = cur.get_or_insert_with(Hunk::default);
        if let Some(rest) = raw.strip_prefix(' ') {
            h.old_lines.push(rest.to_owned());
            h.new_lines.push(rest.to_owned());
        } else if let Some(rest) = raw.strip_prefix('-') {
            h.old_lines.push(rest.to_owned());
        } else if let Some(rest) = raw.strip_prefix('+') {
            h.new_lines.push(rest.to_owned());
        } else if raw.is_empty() {
            h.old_lines.push(String::new());
            h.new_lines.push(String::new());
        } else {
            return Err(format!("unrecognized diff line prefix: {raw:?}"));
        }
    }
    if let Some(h) = cur.take() {
        hunks.push(h);
    }
    if hunks.is_empty() {
        return Err("patch contained no hunks".into());
    }

    let mut search_from = 0usize;
    let applied = hunks.len();
    for (hi, h) in hunks.iter().enumerate() {
        if h.old_lines.is_empty() {
            // Pure insertion: anchor after header if present, else append.
            let pos = if !h.header.is_empty() {
                lines[search_from..]
                    .iter()
                    .position(|l| l.contains(&h.header))
                    .map(|p| search_from + p + 1)
                    .unwrap_or(lines.len())
            } else {
                lines.len()
            };
            lines.splice(pos..pos, h.new_lines.iter().cloned());
            search_from = pos + h.new_lines.len();
            continue;
        }
        let find_match = |start: usize, fuzzy_ws: bool| -> Option<usize> {
            let n = h.old_lines.len();
            if n > lines.len() || start > lines.len().saturating_sub(n) {
                return None;
            }
            for i in start..=(lines.len() - n) {
                let ok = lines[i..i + n].iter().zip(&h.old_lines).all(|(a, b)| {
                    if fuzzy_ws { a.trim() == b.trim() } else { a == b }
                });
                if ok {
                    return Some(i);
                }
            }
            None
        };
        let pos = find_match(search_from, false)
            .or_else(|| find_match(0, false))
            .or_else(|| find_match(search_from, true))
            .or_else(|| find_match(0, true))
            .ok_or_else(|| format!("hunk {} context did not match file contents", hi + 1))?;
        lines.splice(pos..pos + h.old_lines.len(), h.new_lines.iter().cloned());
        search_from = pos + h.new_lines.len();
    }

    let mut out = lines.join("\n");
    if trailing_newline || (!out.is_empty() && diff.ends_with('\n')) {
        out.push('\n');
    }
    Ok((out, applied))
}

// ---------------------------------------------------------------------------
// Anthropic `str_replace_based_edit_tool` execution

pub(crate) fn exec_text_editor(command: &str, path: &Path, params: &Value) -> ToolOutput {
    match command {
        "view" => {
            if path.is_dir() {
                let mut entries: Vec<String> = match fs::read_dir(path) {
                    Ok(rd) => rd
                        .flatten()
                        .filter_map(|e| {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name.starts_with('.') {
                                return None;
                            }
                            let is_dir = e.file_type().ok().is_some_and(|t| t.is_dir());
                            Some(if is_dir { format!("{name}/") } else { name })
                        })
                        .collect(),
                    Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
                };
                entries.sort();
                entries.truncate(200);
                return ToolOutput::done(format!("Directory {}:\n{}", path.display(), entries.join("\n")));
            }
            let text = match fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
            };
            let lines: Vec<&str> = text.lines().collect();
            let (start, end) = match params.get("view_range").and_then(Value::as_array) {
                Some(arr) if arr.len() == 2 => {
                    let s = arr[0].as_i64().unwrap_or(1).max(1) as usize;
                    let e = arr[1].as_i64().unwrap_or(-1);
                    let end = if e < 0 { lines.len() } else { (e as usize).min(lines.len()) };
                    (s, end)
                }
                _ => (1, lines.len().min(400)),
            };
            let mut out = String::new();
            for (i, line) in lines.iter().enumerate() {
                let ln = i + 1;
                if ln >= start && ln <= end {
                    out.push_str(&format!("{ln:6}\t{line}\n"));
                }
            }
            if lines.len() > end {
                out.push_str(&format!("… ({} total lines; pass view_range to read further)\n", lines.len()));
            }
            ToolOutput::done(out)
        }
        "create" => {
            let content = params.get("file_text").and_then(Value::as_str).unwrap_or("");
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && let Err(e) = fs::create_dir_all(parent)
            {
                return ToolOutput::failed(format!("couldn't create {}: {e}", parent.display()));
            }
            match fs::write(path, content) {
                Ok(()) => ToolOutput::done(format!("Created {} ({} bytes).", path.display(), content.len())),
                Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
            }
        }
        "str_replace" => {
            let old = params.get("old_str").and_then(Value::as_str).unwrap_or("");
            let new = params.get("new_str").and_then(Value::as_str).unwrap_or("");
            if old.is_empty() {
                return ToolOutput::failed("old_str cannot be empty");
            }
            let text = match fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
            };
            let count = text.matches(old).count();
            if count == 0 {
                return ToolOutput::failed(format!("old_str did not occur in {}", path.display()));
            }
            if count > 1 {
                return ToolOutput::failed(format!("old_str occurred {count} times in {}; provide more context", path.display()));
            }
            match fs::write(path, text.replacen(old, new, 1)) {
                Ok(()) => ToolOutput::done(format!("Replaced text in {}.", path.display())),
                Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
            }
        }
        "insert" => {
            let insert_line = params.get("insert_line").and_then(Value::as_u64).unwrap_or(0) as usize;
            let new_str = params.get("new_str").and_then(Value::as_str).unwrap_or("");
            let text = match fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) => return ToolOutput::failed(format!("{}: {e}", path.display())),
            };
            let trailing = text.ends_with('\n');
            let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
            let pos = insert_line.min(lines.len());
            let inserted: Vec<String> = new_str.lines().map(str::to_owned).collect();
            lines.splice(pos..pos, inserted);
            let mut out = lines.join("\n");
            if trailing || !out.is_empty() {
                out.push('\n');
            }
            match fs::write(path, out) {
                Ok(()) => ToolOutput::done(format!("Inserted lines at {pos} in {}.", path.display())),
                Err(e) => ToolOutput::failed(format!("{}: {e}", path.display())),
            }
        }
        other => ToolOutput::failed(format!("unsupported text_editor command {other:?}")),
    }
}

// ---------------------------------------------------------------------------
// Anthropic `memory_20250818` virtual `/memories` sandbox

/// Safely resolve a virtual `/memories/...` path inside `<data_dir>/anthropic-memories`.
pub(crate) fn resolve_memory_path(data_dir: &DataDir, virtual_path: &str) -> Result<PathBuf, String> {
    let root = data_dir.path().join("anthropic-memories");
    fs::create_dir_all(&root).map_err(|e| format!("couldn't prepare memory root: {e}"))?;
    let canon_root = fs::canonicalize(&root).map_err(|e| format!("couldn't canonicalize memory root: {e}"))?;

    let raw = virtual_path.trim();
    if raw.contains('\0') {
        return Err("memory path contains NUL byte".into());
    }
    let rel = raw
        .strip_prefix("/memories")
        .or_else(|| raw.strip_prefix("memories"))
        .unwrap_or(raw)
        .trim_start_matches('/');
    let mut target = canon_root.clone();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => target.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path {virtual_path:?} escapes /memories"));
            }
        }
    }
    // Verify no existing ancestor is a symlink escaping `canon_root`.
    let mut check = target.clone();
    while !check.exists() {
        let Some(p) = check.parent() else { break };
        check = p.to_path_buf();
    }
    if let Ok(resolved) = fs::canonicalize(&check)
        && !resolved.starts_with(&canon_root)
    {
        return Err(format!("path {virtual_path:?} resolves outside /memories"));
    }
    Ok(target)
}

pub(crate) fn exec_anthropic_memory(data_dir: &DataDir, command: &str, virtual_path: &str, params: &Value) -> ToolOutput {
    let target = match resolve_memory_path(data_dir, virtual_path) {
        Ok(p) => p,
        Err(e) => return ToolOutput::failed(e),
    };
    match command {
        "view" | "create" | "str_replace" | "insert" => exec_text_editor(command, &target, params),
        "delete" => {
            if target == data_dir.path().join("anthropic-memories") {
                return ToolOutput::failed("cannot delete the /memories root directory");
            }
            let res = if target.is_dir() { fs::remove_dir_all(&target) } else { fs::remove_file(&target) };
            match res {
                Ok(()) => ToolOutput::done(format!("Deleted {virtual_path}.")),
                Err(e) => ToolOutput::failed(format!("{virtual_path}: {e}")),
            }
        }
        "rename" => {
            let new_raw = params.get("new_path").and_then(Value::as_str).unwrap_or("");
            let dst = match resolve_memory_path(data_dir, new_raw) {
                Ok(p) => p,
                Err(e) => return ToolOutput::failed(e),
            };
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match fs::rename(&target, &dst) {
                Ok(()) => ToolOutput::done(format!("Renamed {virtual_path} to {new_raw}.")),
                Err(e) => ToolOutput::failed(format!("rename {virtual_path} -> {new_raw}: {e}")),
            }
        }
        other => ToolOutput::failed(format!("unsupported memory command {other:?}")),
    }
}

// ---------------------------------------------------------------------------
// Native provider Computer Use (`computer_use_preview` & `computer_20251124`)

pub(crate) fn exec_computer_action(
    provider: &str,
    action: &str,
    params: &Value,
    desktop: &mut Desktop<'_>,
    cancel: &std::sync::atomic::AtomicBool,
) -> (ToolOutput, Option<PathBuf>) {
    let xy = |p: &Value| -> Option<(f64, f64)> {
        if let Some(arr) = p.get("coordinate").and_then(Value::as_array)
            && arr.len() == 2
        {
            return Some((arr[0].as_f64()?, arr[1].as_f64()?));
        }
        Some((p.get("x")?.as_f64()?, p.get("y")?.as_f64()?))
    };

    let res: Result<String, String> = match action {
        "screenshot" => {
            let obs = desktop.observe();
            let mut out = ToolOutput::done(obs.text);
            out.image = obs.image.clone();
            return (out, obs.image);
        }
        "click" | "left_click" | "right_click" | "middle_click" => {
            let Some((x, y)) = xy(params) else {
                return (ToolOutput::failed("click requires x/y or coordinate"), None);
            };
            let btn = match action {
                "right_click" => MouseButton::Right,
                "middle_click" => MouseButton::Middle,
                _ => match params.get("button").and_then(Value::as_str).unwrap_or("left") {
                    "right" => MouseButton::Right,
                    "middle" | "wheel" => MouseButton::Middle,
                    _ => MouseButton::Left,
                },
            };
            let pt = desktop.point(x, y);
            desktop.click(pt, btn, 1).map(|()| format!("Clicked {} at ({x:.0}, {y:.0}).", btn.as_str()))
        }
        "double_click" => {
            let Some((x, y)) = xy(params) else {
                return (ToolOutput::failed("double_click requires x/y or coordinate"), None);
            };
            let pt = desktop.point(x, y);
            desktop.click(pt, MouseButton::Left, 2).map(|()| format!("Double-clicked at ({x:.0}, {y:.0})."))
        }
        "triple_click" => {
            let Some((x, y)) = xy(params) else {
                return (ToolOutput::failed("triple_click requires x/y or coordinate"), None);
            };
            let pt = desktop.point(x, y);
            desktop.click(pt, MouseButton::Left, 3).map(|()| format!("Triple-clicked at ({x:.0}, {y:.0})."))
        }
        "move" | "mouse_move" => {
            let Some((x, y)) = xy(params) else {
                return (ToolOutput::failed("move requires x/y or coordinate"), None);
            };
            let pt = desktop.point(x, y);
            desktop.move_pointer(pt).map(|()| format!("Moved pointer to ({x:.0}, {y:.0})."))
        }
        "drag" | "left_click_drag" => {
            let from = params
                .get("start_coordinate")
                .and_then(Value::as_array)
                .filter(|a| a.len() == 2)
                .and_then(|a| Some((a[0].as_f64()?, a[1].as_f64()?)))
                .or_else(|| {
                    params
                        .get("path")
                        .and_then(Value::as_array)
                        .and_then(|p| p.first())
                        .and_then(|v| Some((v.get("x")?.as_f64()?, v.get("y")?.as_f64()?)))
                });
            let to = xy(params).or_else(|| {
                params
                    .get("path")
                    .and_then(Value::as_array)
                    .and_then(|p| p.last())
                    .and_then(|v| Some((v.get("x")?.as_f64()?, v.get("y")?.as_f64()?)))
            });
            let (Some((fx, fy)), Some((tx, ty))) = (from, to) else {
                return (ToolOutput::failed("drag requires start and end coordinates"), None);
            };
            let a = desktop.point(fx, fy);
            let b = desktop.point(tx, ty);
            desktop.drag(a, b).map(|()| format!("Dragged ({fx:.0},{fy:.0}) -> ({tx:.0},{ty:.0})."))
        }
        "scroll" => {
            let Some((x, y)) = xy(params) else {
                return (ToolOutput::failed("scroll requires x/y or coordinate"), None);
            };
            let lines = if let Some(sy) = params.get("scroll_y").and_then(Value::as_f64) {
                sy / 40.0
            } else {
                let amount = params.get("scroll_amount").and_then(Value::as_f64).unwrap_or(3.0);
                match params.get("scroll_direction").and_then(Value::as_str).unwrap_or("down") {
                    "up" => -amount,
                    _ => amount,
                }
            };
            let pt = desktop.point(x, y);
            desktop.scroll(pt, lines).map(|()| format!("Scrolled {lines:.1} lines at ({x:.0}, {y:.0})."))
        }
        "type" => {
            let text = params.get("text").and_then(Value::as_str).unwrap_or("");
            desktop.type_text(text).map(|()| format!("Typed {} chars.", text.chars().count()))
        }
        "key" | "keypress" => {
            let keys = if let Some(arr) = params.get("keys").and_then(Value::as_array) {
                arr.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("+")
            } else {
                params
                    .get("text")
                    .or_else(|| params.get("key"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            desktop.key(&keys).map(|k| format!("Pressed {k}."))
        }
        "wait" => {
            let secs = params
                .get("duration")
                .or_else(|| params.get("seconds"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
                .clamp(0.0, 10.0);
            let until = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
            while std::time::Instant::now() < until && !cancel.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(format!("Waited {secs:.1} s."))
        }
        "zoom" => {
            let Some(reg) = params.get("region").and_then(Value::as_array).filter(|a| a.len() == 4) else {
                return (ToolOutput::failed("zoom requires region [x1, y1, x2, y2]"), None);
            };
            let x1 = reg[0].as_u64().unwrap_or(0) as u32;
            let y1 = reg[1].as_u64().unwrap_or(0) as u32;
            let x2 = reg[2].as_u64().unwrap_or(x1 as u64) as u32;
            let y2 = reg[3].as_u64().unwrap_or(y1 as u64) as u32;
            let rect = crate::vision::CropRect {
                x: x1,
                y: y1,
                width: x2.saturating_sub(x1).max(1),
                height: y2.saturating_sub(y1).max(1),
            };
            return match desktop.zoom_screen(rect) {
                Ok(obs) => {
                    let mut out = ToolOutput::done(obs.text);
                    out.image = obs.image.clone();
                    (out, obs.image)
                }
                Err(e) => (ToolOutput::failed(e), None),
            };
        }
        other => Err(format!("unsupported {provider} computer action {other:?}")),
    };

    match res {
        Ok(msg) => {
            let obs = desktop.observe();
            let mut out = ToolOutput::done(format!("{msg}\n\n{}", obs.text));
            out.image = obs.image.clone();
            (out, obs.image)
        }
        Err(e) => (ToolOutput::failed(e), None),
    }
}

/// Decode a standard base64 string (ignoring ASCII whitespace) to raw bytes.
pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    const TABLE: [i8; 256] = {
        let mut t = [-1i8; 256];
        let mut i = 0u8;
        while i < 26 {
            t[(b'A' + i) as usize] = i as i8;
            t[(b'a' + i) as usize] = (i + 26) as i8;
            i += 1;
        }
        let mut d = 0u8;
        while d < 10 {
            t[(b'0' + d) as usize] = (d + 52) as i8;
            d += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t[b'-' as usize] = 62;
        t[b'_' as usize] = 63;
        t
    };

    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in bytes {
        if b == b'=' {
            break;
        }
        let v = TABLE[b as usize];
        if v < 0 {
            return Err("invalid base64 character".into());
        }
        buf = (buf << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Ok(out)
}

/// Save a base64 image generated by OpenAI's `image_generation` tool into `dir`.
pub(crate) fn save_generated_image(dir: &Path, stem: &str, b64: &str) -> Result<PathBuf, String> {
    let bytes = decode_base64(b64)?;
    if bytes.is_empty() {
        return Err("empty generated image payload".into());
    }
    let ext = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.starts_with(b"RIFF") && bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        "png"
    };
    fs::create_dir_all(dir).map_err(|e| format!("couldn't create {}: {e}", dir.display()))?;
    let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let path = dir.join(format!("gen-{safe}.{ext}"));
    fs::write(&path, bytes).map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tasuke_models::McpServerConfig;

    #[test]
    fn openai_builder_emits_all_enabled_builtin_tools_and_includes() {
        let mut cfg = OpenAiToolsConfig::default();
        cfg.web_search = true;
        cfg.web_search_allowed_domains = vec!["wowhead.com".into()];
        cfg.code_interpreter = true;
        cfg.image_generation = true;
        cfg.file_search = true;
        cfg.file_search_vector_store_ids = vec!["vs_123".into()];
        cfg.hosted_shell = true;
        cfg.local_shell = true;
        cfg.apply_patch = true;
        cfg.computer_use = true;
        cfg.mcp = true;
        cfg.mcp_servers.push(McpServerConfig {
            label: "docs".into(),
            url: "https://mcp.example.com".into(),
            authorization_token: Some("tok".into()),
            token_in_keyring: false,
            require_approval: "never".into(),
            allowed_tools: vec!["search".into()],
        });

        let (tools, includes) = openai_builtin_tools(&cfg, (1920, 1080), true, true);
        let types: Vec<&str> = tools.iter().filter_map(|t| t["type"].as_str()).collect();
        assert_eq!(
            types,
            [
                "web_search",
                "code_interpreter",
                "image_generation",
                "file_search",
                "shell",
                "local_shell",
                "apply_patch",
                "computer_use_preview",
                "mcp"
            ]
        );
        assert!(includes.contains(&"web_search_call.action.sources"));
        assert!(includes.contains(&"code_interpreter_call.outputs"));
        assert!(includes.contains(&"file_search_call.results"));
    }

    #[test]
    fn anthropic_builder_emits_all_enabled_tools_and_betas() {
        let mut cfg = AnthropicToolsConfig::default();
        cfg.web_search = true;
        cfg.web_fetch = true;
        cfg.dynamic_web_filtering = true;
        cfg.code_execution = true;
        cfg.tool_search = true;
        cfg.bash = true;
        cfg.text_editor = true;
        cfg.memory = true;
        cfg.computer = true;
        cfg.mcp = true;
        cfg.mcp_servers.push(McpServerConfig {
            label: "wiki".into(),
            url: "https://wiki.example.com/mcp".into(),
            authorization_token: None,
            token_in_keyring: false,
            require_approval: "always".into(),
            allowed_tools: Vec::new(),
        });

        let b = anthropic_builtin_tools("claude-sonnet-5-5", &cfg, (1440, 900), true, true);
        let types: Vec<&str> = b.tools.iter().filter_map(|t| t["type"].as_str()).collect();
        assert_eq!(
            types,
            [
                "web_search_20260209",
                "web_fetch_20260209",
                "code_execution_20260120",
                "tool_search_tool_bm25_20251119",
                "bash_20250124",
                "text_editor_20250728",
                "memory_20250818",
                "computer_20251124",
                "mcp_toolset",
            ]
        );
        assert_eq!(b.mcp_servers.len(), 1);
        assert!(b.betas.contains(&"code-execution-web-tools-2026-02-09"));
        assert!(b.betas.contains(&"advanced-tool-use-2025-11-20"));
        assert!(b.betas.contains(&"context-management-2025-06-27"));
        assert!(b.betas.contains(&"computer-use-2025-11-24"));
        assert!(b.betas.contains(&"mcp-client-2025-11-20"));

        // Older Claude model falls back cleanly to 2025 tool versions.
        let old = anthropic_builtin_tools("claude-haiku-4-5", &cfg, (1440, 900), false, true);
        let old_types: Vec<&str> = old.tools.iter().filter_map(|t| t["type"].as_str()).collect();
        assert!(old_types.contains(&"web_search_20250305"));
        assert!(old_types.contains(&"web_fetch_20250910"));
        assert!(old_types.contains(&"code_execution_20250825"));
        assert!(old.betas.contains(&"web-fetch-2025-09-10"));
        assert!(old.betas.contains(&"code-execution-2025-08-25"));
    }

    #[test]
    fn v4a_apply_patch_creates_updates_and_deletes() {
        let dir = std::env::temp_dir().join(format!("tasuke-v4a-{}", crate::ids::random_hex(4)));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("demo.txt");

        let created = exec_apply_patch("create_file", &file, "+alpha\n+beta\n+gamma\n");
        assert_eq!(created.status, crate::event::ToolStatus::Done);
        assert_eq!(fs::read_to_string(&file).unwrap(), "alpha\nbeta\ngamma\n");

        let diff = "@@\n alpha\n-beta\n+BETA\n gamma\n";
        let updated = exec_apply_patch("update_file", &file, diff);
        assert_eq!(updated.status, crate::event::ToolStatus::Done);
        assert_eq!(fs::read_to_string(&file).unwrap(), "alpha\nBETA\ngamma\n");

        let deleted = exec_apply_patch("delete_file", &file, "");
        assert_eq!(deleted.status, crate::event::ToolStatus::Done);
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn anthropic_memory_sandbox_blocks_traversal_and_executes_crud() {
        let dir = std::env::temp_dir().join(format!("tasuke-amem-{}", crate::ids::random_hex(4)));
        let data = DataDir::new(&dir);

        assert!(resolve_memory_path(&data, "/memories/../../etc/passwd").is_err());
        assert!(resolve_memory_path(&data, "/memories/sub/../../../secret").is_err());

        let c = exec_anthropic_memory(&data, "create", "/memories/wow.md", &json!({"file_text": "Level 50\n"}));
        assert_eq!(c.status, crate::event::ToolStatus::Done);
        let r = exec_anthropic_memory(
            &data,
            "str_replace",
            "/memories/wow.md",
            &json!({"old_str": "Level 50", "new_str": "Level 51"}),
        );
        assert_eq!(r.status, crate::event::ToolStatus::Done);
        let v = exec_anthropic_memory(&data, "view", "/memories/wow.md", &json!({}));
        assert!(v.text.contains("Level 51"));
        let rn = exec_anthropic_memory(&data, "rename", "/memories/wow.md", &json!({"new_path": "/memories/char.md"}));
        assert_eq!(rn.status, crate::event::ToolStatus::Done);
        let d = exec_anthropic_memory(&data, "delete", "/memories/char.md", &json!({}));
        assert_eq!(d.status, crate::event::ToolStatus::Done);

        let _ = fs::remove_dir_all(&dir);
    }
}
