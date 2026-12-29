//! How a transcript reads at a glance: consecutive agent steps (tool calls
//! and intermediate thoughts) between user prompts, assistant messages,
//! approval gates, screenshots, and refused calls fold into one expandable
//! work-log row ("Worked · 16 steps") with category filter chips.

use crate::agent::Kind;
use crate::diff;
use crate::transcript::{Body, Item, Millis, Tool, ToolState};

/// High-level category for a work-log step and its filter chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkCategory {
    Read,
    Command,
    Edit,
    Thought,
    Other,
}

impl WorkCategory {
    /// Classify a transcript item into a work-log category.
    pub fn of(item: &Item) -> Option<Self> {
        match &item.body {
            Body::Reasoning(_) => Some(Self::Thought),
            Body::Tool(t) => Some(tool_category(t)),
            _ => None,
        }
    }
}

fn tool_category(t: &Tool) -> WorkCategory {
    let acp_kind = if t.call.name == "acp_tool" {
        t.call.args.get("kind").and_then(|v| v.as_str()).unwrap_or("")
    } else {
        ""
    };
    if matches!(t.described.kind, Kind::FileChange { .. })
        || matches!(
            t.call.name.as_str(),
            "edit_file" | "write_file" | "machine_edit_file" | "machine_write_file" | "apply_patch"
        )
        || (t.call.name == "str_replace_based_edit_tool"
            && t.call.args.get("command").and_then(|v| v.as_str()) != Some("view"))
        || matches!(acp_kind, "edit" | "write" | "delete")
    {
        return WorkCategory::Edit;
    }
    if matches!(
        t.call.name.as_str(),
        "read_file"
            | "machine_read_file"
            | "load_skill"
            | "recall_memory"
            | "memory_query"
            | "search_conversations"
            | "read_clipboard"
            | "list_windows"
            | "ui_elements"
            | "list_machines"
            | "machine_telemetry"
            | "machine_session"
            | "list_agents"
            | "pr_failed_logs"
            | "link_pull_request"
            | "link_issue"
            | "system_usage"
    ) || (t.call.name == "acp_tool"
        && (matches!(acp_kind, "read" | "search" | "fetch") || (t.looks && acp_kind != "execute")))
    {
        return WorkCategory::Read;
    }
    if matches!(t.described.kind, Kind::Command | Kind::RootCommand)
        || matches!(
            t.call.name.as_str(),
            "run_command" | "run_as_root" | "machine_run" | "machine_dispatch" | "delegate_task"
        )
        || (t.call.name == "acp_tool" && acp_kind == "execute")
    {
        return WorkCategory::Command;
    }
    WorkCategory::Other
}

/// Active category filter inside an expanded work-log drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkFilter {
    #[default]
    All,
    Reads,
    Commands,
    Edits,
    Thoughts,
    Other,
}

impl WorkFilter {
    pub fn matches(self, cat: WorkCategory) -> bool {
        match self {
            Self::All => true,
            Self::Reads => cat == WorkCategory::Read,
            Self::Commands => cat == WorkCategory::Command,
            Self::Edits => cat == WorkCategory::Edit,
            Self::Thoughts => cat == WorkCategory::Thought,
            Self::Other => cat == WorkCategory::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Reads => "Reads",
            Self::Commands => "Cmds",
            Self::Edits => "Edits",
            Self::Thoughts => "Thoughts",
            Self::Other => "Other",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Reads => "reads",
            Self::Commands => "cmds",
            Self::Edits => "edits",
            Self::Thoughts => "thoughts",
            Self::Other => "other",
        }
    }
}

/// One line of the transcript as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// An item on its own, by its index in the transcript.
    Item(usize),
    /// A collapsible work-log bundle.
    Looked(Run),
}

/// Consecutive work steps (tools and thoughts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// Its first item's id: what its open or closed state is kept by, the
    /// same while the run grows.
    pub key: u64,
    /// Its items' indices in the transcript, in order.
    pub items: Vec<usize>,
}

/// Aggregated file edits inside a work-log bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditSummary {
    pub files: Vec<String>,
    pub added: usize,
    pub removed: usize,
}

impl EditSummary {
    pub fn files_label(&self) -> String {
        match self.files.len() {
            0 => String::new(),
            1 => self.files[0].clone(),
            2 => format!("{}, {}", self.files[0], self.files[1]),
            n => format!("{}, {} (+{} more)", self.files[0], self.files[1], n - 2),
        }
    }

    pub fn count_label(&self) -> String {
        let n = self.files.len().max(1);
        if n == 1 { "Edited 1 file".to_owned() } else { format!("Edited {n} files") }
    }
}

/// Summary metadata for a work-log bundle's header, filter bar, and edit strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Headline {
    pub total: usize,
    pub reads: usize,
    pub commands: usize,
    pub edits: usize,
    pub thoughts: usize,
    pub other: usize,
    /// True while any tool or reasoning step inside the bundle is still running.
    pub open: bool,
    /// Number of failed/timed-out non-look steps (or crashed looks without an exit code).
    pub failed: usize,
    /// Total elapsed wall seconds across the steps in the bundle, when >= 1s.
    pub duration_secs: Option<i64>,
    /// Latest running or final step preview shown while `open` is true.
    pub live_step: Option<String>,
    /// Present when one or more steps inside the bundle edited files.
    pub edit_summary: Option<EditSummary>,
}

impl Headline {
    /// `"Worked · 16 steps"` or `"Working · 9 steps…"`.
    pub fn words(&self) -> String {
        let steps = if self.total == 1 { "step" } else { "steps" };
        if self.open {
            format!("Working · {} {steps}…", self.total)
        } else {
            format!("Worked · {} {steps}", self.total)
        }
    }

    /// Quiet category counts shown after `"Worked · N steps"`: e.g. `"7 reads · 6 cmds · 2 edits"`.
    pub fn breakdown(&self) -> String {
        let noun = |n: usize, one: &str, many: &str| {
            if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
        };
        let mut parts = Vec::new();
        if self.reads > 0 {
            parts.push(noun(self.reads, "read", "reads"));
        }
        if self.commands > 0 {
            parts.push(noun(self.commands, "cmd", "cmds"));
        }
        if self.edits > 0 {
            parts.push(noun(self.edits, "edit", "edits"));
        }
        if self.thoughts > 0 {
            parts.push(noun(self.thoughts, "thought", "thoughts"));
        }
        if self.other > 0 {
            parts.push(format!("{} other", self.other));
        }
        parts.join(" · ")
    }

    /// Filter chips to show when expanded (`All` followed by non-zero categories).
    pub fn categories(&self) -> Vec<(WorkFilter, usize)> {
        let mut out = vec![(WorkFilter::All, self.total)];
        for (filter, count) in [
            (WorkFilter::Reads, self.reads),
            (WorkFilter::Commands, self.commands),
            (WorkFilter::Edits, self.edits),
            (WorkFilter::Thoughts, self.thoughts),
            (WorkFilter::Other, self.other),
        ] {
            if count > 0 {
                out.push((filter, count));
            }
        }
        out
    }

    /// Formatted duration label (`"6 s"` or `"1m 12s"`), if >= 1s.
    pub fn duration_label(&self) -> Option<String> {
        let secs = self.duration_secs.filter(|&s| s >= 1)?;
        if secs >= 60 {
            Some(format!("{}m {}s", secs / 60, secs % 60))
        } else {
            Some(format!("{secs} s"))
        }
    }
}

fn is_foldable(items: &[Item], i: usize) -> bool {
    match items.get(i).map(|it| &it.body) {
        Some(Body::Reasoning(_)) => true,
        Some(Body::Tool(t)) => {
            t.gate.is_none() && t.call.name != "screenshot" && !matches!(t.state, ToolState::Refused { .. })
        }
        _ => false,
    }
}

/// The transcript's rows: runs of two or more foldable steps collapse into a
/// single work-log bundle; single steps, answers, approvals, screenshots,
/// refused calls, notices, and errors stand on their own.
pub fn rows(items: &[Item]) -> Vec<Row> {
    let mut out = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        if !is_foldable(items, i) {
            out.push(Row::Item(i));
            i += 1;
            continue;
        }
        let mut end = i;
        while end < items.len() && is_foldable(items, end) {
            end += 1;
        }
        let run: Vec<usize> = (i..end).collect();
        if run.len() >= 2 {
            out.push(Row::Looked(Run { key: items[i].id, items: run }));
        } else {
            out.extend(run.into_iter().map(Row::Item));
        }
        i = end;
    }
    out
}

/// Cut `raw` to a single short line suitable for inline summaries.
pub fn brief_line(raw: &str, max_chars: usize) -> String {
    let line = raw.lines().next().unwrap_or("").trim();
    if line.chars().count() > max_chars {
        let cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    } else {
        line.to_owned()
    }
}

/// Shorten absolute project paths and `git -C <repo>` prefixes so dense tool
/// logs stay scannable.
pub fn shorten_display(raw: &str, roots: &[String]) -> String {
    let mut s = raw.to_owned();
    let mut sorted_roots: Vec<&str> =
        roots.iter().map(|r| r.trim().trim_end_matches('/')).filter(|r| r.len() > 1).collect();
    sorted_roots.sort_by(|a, b| b.len().cmp(&a.len()));
    sorted_roots.dedup();

    let mut matched_root = false;
    for root in sorted_roots {
        let git_c = format!("git -C {root} ");
        if s.contains(&git_c) {
            s = s.replace(&git_c, "git ");
            matched_root = true;
        }
        let git_c_sub = format!("git -C {root}/");
        if s.contains(&git_c_sub) {
            s = s.replace(&git_c_sub, "git -C ");
            matched_root = true;
        }
        let prefix = format!("{root}/");
        if s.contains(&prefix) {
            s = s.replace(&prefix, "");
            matched_root = true;
        }
        if s.trim() == root {
            let name = root.rsplit('/').next().unwrap_or(root);
            s = name.to_owned();
            matched_root = true;
        }
    }

    if !matched_root {
        // Fallback when a conversation has no project attached: strip `git -C /home/<user>/...`
        // prefixes and collapse `$HOME/` to `~/`.
        if let Some(rest) = s.strip_prefix("git -C ")
            && let Some((dir, after)) = rest.split_once(' ')
            && (dir.starts_with("/home/") || dir.starts_with("~/"))
            && !after.trim().is_empty()
        {
            s = format!("git {}", after.trim_start());
        }
        if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned()) {
            let home_trimmed = home.trim_end_matches('/');
            if home_trimmed.len() > 1 {
                let home_slash = format!("{home_trimmed}/");
                s = s.replace(&home_slash, "~/");
            }
        }
    }
    s
}

fn live_step_text(t: &Tool, roots: &[String]) -> String {
    let verb = if t.state.is_open() { t.described.doing } else { t.described.done };
    let target = t.described.target.lines().next().unwrap_or("").trim();
    let is_read = t.call.name == "read_file"
        || (t.call.name == "acp_tool" && t.call.args.get("kind").and_then(|v| v.as_str()) == Some("read"));
    let short = if is_read {
        target.rsplit('/').next().unwrap_or(target).to_owned()
    } else {
        shorten_display(target, roots)
    };
    let clipped = brief_line(&short, 40);
    if clipped.is_empty() { verb.to_owned() } else { format!("{verb} {clipped}") }
}

impl Run {
    pub fn headline(&self, items: &[Item], roots: &[String]) -> Headline {
        let mut reads = 0usize;
        let mut commands = 0usize;
        let mut edits = 0usize;
        let mut thoughts = 0usize;
        let mut other = 0usize;
        let mut open = false;
        let mut failed = 0usize;
        let mut min_start: Option<Millis> = None;
        let mut max_end: Option<Millis> = None;
        let mut edit_files: Vec<String> = Vec::new();
        let mut added = 0usize;
        let mut removed = 0usize;

        let mut last_open_step: Option<String> = None;
        let mut last_step: Option<String> = None;

        for &idx in &self.items {
            let Some(item) = items.get(idx) else { continue };
            match WorkCategory::of(item) {
                Some(WorkCategory::Read) => reads += 1,
                Some(WorkCategory::Command) => commands += 1,
                Some(WorkCategory::Edit) => edits += 1,
                Some(WorkCategory::Thought) => thoughts += 1,
                Some(WorkCategory::Other) => other += 1,
                None => {}
            }
            match &item.body {
                Body::Reasoning(r) => {
                    min_start = Some(min_start.map_or(r.started, |m| m.min(r.started)));
                    if let Some(e) = r.ended {
                        max_end = Some(max_end.map_or(e, |m| m.max(e)));
                    } else {
                        open = true;
                        last_open_step = Some("Thinking…".to_owned());
                    }
                    last_step = Some("Thinking…".to_owned());
                }
                Body::Tool(t) => {
                    min_start = Some(min_start.map_or(t.started, |m| m.min(t.started)));
                    if let Some(e) = t.ended {
                        max_end = Some(max_end.map_or(e, |m| m.max(e)));
                    }
                    let step = live_step_text(t, roots);
                    if t.state.is_open() {
                        open = true;
                        last_open_step = Some(step.clone());
                    }
                    last_step = Some(step);
                    let is_err = if t.looks {
                        matches!(t.state, ToolState::TimedOut | ToolState::Failed { exit: None })
                    } else {
                        t.state.is_failure()
                    };
                    if is_err {
                        failed += 1;
                    }
                    if WorkCategory::of(item) == Some(WorkCategory::Edit) {
                        let raw_path = match &t.described.kind {
                            Kind::FileChange { path, diff } => {
                                for line in diff.lines() {
                                    match diff::kind(line) {
                                        diff::Line::Added => added += 1,
                                        diff::Line::Removed => removed += 1,
                                        diff::Line::Note | diff::Line::Same => {}
                                    }
                                }
                                path.as_str()
                            }
                            _ => t.described.target.as_str(),
                        };
                        let cleaned = raw_path
                            .trim()
                            .strip_prefix('[')
                            .and_then(|s| s.split_once("] "))
                            .map_or(raw_path.trim(), |(_, rest)| rest.trim());
                        let base = cleaned.rsplit('/').next().unwrap_or(cleaned).trim();
                        if !base.is_empty() && !edit_files.iter().any(|f| f == base) {
                            edit_files.push(base.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }

        let duration_secs = match (min_start, max_end) {
            (Some(s), Some(e)) if e > s => Some(((e - s + 500) / 1000).max(1)),
            _ => None,
        };
        let edit_summary = (edits > 0).then(|| EditSummary { files: edit_files, added, removed });
        let live_step = if open { last_open_step.or(last_step) } else { None };

        Headline {
            total: self.items.len(),
            reads,
            commands,
            edits,
            thoughts,
            other,
            open,
            failed,
            duration_secs,
            live_step,
            edit_summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::{Approval, Event, ToolCall, ToolOutput};
    use crate::transcript::Transcript;

    fn look(t: &mut Transcript, id: &str, command: &str, exit: Option<i32>) {
        t.apply(
            Event::ToolCall {
                id: id.into(),
                call: ToolCall::new("run_command", json!({ "command": command })),
                needs: Approval::None,
            },
            0,
        );
        if let Some(code) = exit {
            t.apply(
                Event::ToolOutput { id: id.into(), output: ToolOutput { exit: Some(code), ..Default::default() } },
                1,
            );
        }
    }

    fn shape(t: &Transcript) -> Vec<String> {
        rows(&t.items)
            .iter()
            .map(|r| match r {
                Row::Item(i) => format!("item {i}"),
                Row::Looked(run) => format!("looked {:?}", run.items),
            })
            .collect()
    }

    #[test]
    fn consecutive_steps_and_thoughts_fold_while_lone_steps_stand() {
        let mut t = Transcript::new();
        t.user("Why is there no sound?", 0);
        look(&mut t, "a", "wpctl status", Some(0));
        t.apply(Event::ReasoningDelta { text: "The sink is muted?".into() }, 2);
        look(&mut t, "b", "pactl list sinks", Some(0));
        look(&mut t, "c", "journalctl --user -b -u wireplumber --no-pager", Some(1));
        t.apply(Event::ReasoningDelta { text: "Muted.".into() }, 3);
        t.apply(Event::TextDelta { text: "It's muted.".into() }, 4);
        look(&mut t, "d", "wpctl get-volume @DEFAULT_AUDIO_SINK@", Some(0));
        // user, [a, thinking, b, c, thinking], answer, d alone
        assert_eq!(shape(&t), ["item 0", "looked [1, 2, 3, 4, 5]", "item 6", "item 7"]);
        let Row::Looked(run) = &rows(&t.items)[1] else { panic!() };
        assert_eq!(run.key, t.items[1].id, "kept by its first item");
        let h = run.headline(&t.items, &[]);
        assert_eq!((h.total, h.commands, h.thoughts, h.open, h.failed), (5, 3, 2, false, 0));
        assert_eq!(h.words(), "Worked · 5 steps");
        assert_eq!(h.breakdown(), "3 cmds · 2 thoughts");
    }

    #[test]
    fn gates_screenshots_and_refused_calls_break_a_run() {
        let mut t = Transcript::new();
        look(&mut t, "a", "df -h", Some(0));
        t.apply(
            Event::ToolCall {
                id: "b".into(),
                call: ToolCall::new("run_command", json!({"command": "rm -rf ~/.cache/thumbnails"})),
                needs: Approval::Ask { reason: "It deletes files".into() },
            },
            1,
        );
        look(&mut t, "c", "du -sh ~/.cache", Some(0));
        t.apply(
            Event::ToolCall { id: "s".into(), call: ToolCall::new("screenshot", json!({})), needs: Approval::None },
            2,
        );
        look(&mut t, "d", "ls", Some(0));
        t.apply(
            Event::ToolCall {
                id: "r".into(),
                call: ToolCall::new("run_command", json!({"command": "cat ~/.ssh/id_ed25519"})),
                needs: Approval::Refused { reason: "SSH key".into() },
            },
            3,
        );
        look(&mut t, "e", "uptime", Some(0));
        assert_eq!(shape(&t), ["item 0", "item 1", "item 2", "item 3", "item 4", "item 5", "item 6"]);
    }

    #[test]
    fn a_growing_run_says_so_and_keeps_its_key() {
        let mut t = Transcript::new();
        look(&mut t, "a", "df -h", Some(0));
        look(&mut t, "b", "du -xh --max-depth=1 ~", None);
        let Row::Looked(first) = rows(&t.items)[0].clone() else { panic!() };
        let h = first.headline(&t.items, &[]);
        assert!(h.open);
        assert_eq!(h.words(), "Working · 2 steps…");
        assert_eq!(h.live_step.as_deref(), Some("Running du -xh --max-depth=1 ~"));
        look(&mut t, "c", "du -xh --max-depth=1 ~/.cache", None);
        let Row::Looked(grown) = rows(&t.items)[0].clone() else { panic!() };
        assert_eq!(grown.key, first.key);
        assert_eq!(grown.items.len(), 3);
    }

    #[test]
    fn acp_steps_and_edits_bundle_categorize_and_summarize_diffs() {
        let mut t = Transcript::new();
        t.user("Check and edit the repo", 0);
        t.apply(
            Event::ToolCall {
                id: "acp1".into(),
                call: ToolCall::new(
                    "acp_tool",
                    json!({"title": "git -C /home/u/repo grep -n foo", "kind": "execute", "read_only": true}),
                ),
                needs: Approval::None,
            },
            1_000,
        );
        t.apply(Event::ToolOutput { id: "acp1".into(), output: ToolOutput { text: "hit".into(), exit: Some(0), ..Default::default() } }, 2_000);
        t.apply(
            Event::ToolCall {
                id: "acp2".into(),
                call: ToolCall::new(
                    "acp_tool",
                    json!({"title": "/home/u/repo/src/session.rs", "kind": "read", "detail": "", "read_only": true}),
                ),
                needs: Approval::None,
            },
            2_500,
        );
        t.apply(Event::ToolOutput { id: "acp2".into(), output: ToolOutput { text: "code".into(), exit: Some(0), ..Default::default() } }, 3_500);
        t.apply(
            Event::ToolCall {
                id: "ed1".into(),
                call: ToolCall::new(
                    "edit_file",
                    json!({"path": "/home/u/repo/src/session.rs", "old": "a\nb\n", "new": "a\nc\nd\n"}),
                ),
                needs: Approval::None,
            },
            4_000,
        );
        t.apply(Event::ToolOutput { id: "ed1".into(), output: ToolOutput { text: "ok".into(), exit: Some(0), ..Default::default() } }, 7_000);

        assert_eq!(shape(&t), ["item 0", "looked [1, 2, 3]"]);
        let Row::Looked(run) = &rows(&t.items)[1] else { panic!() };
        let h = run.headline(&t.items, &["/home/u/repo".into()]);
        assert_eq!(h.words(), "Worked · 3 steps");
        assert_eq!(h.breakdown(), "1 read · 1 cmd · 1 edit");
        assert_eq!(h.duration_label().as_deref(), Some("6 s"));
        let ed = h.edit_summary.as_ref().expect("edit summary");
        assert_eq!(ed.files, ["session.rs"]);
        assert_eq!((ed.added, ed.removed), (2, 1));
        assert!(WorkFilter::Commands.matches(WorkCategory::of(&t.items[1]).unwrap()));
        assert!(WorkFilter::Reads.matches(WorkCategory::of(&t.items[2]).unwrap()));
        assert!(WorkFilter::Edits.matches(WorkCategory::of(&t.items[3]).unwrap()));
    }

    #[test]
    fn shorten_display_strips_project_roots_and_git_dir_prefixes() {
        let roots = vec!["/home/scott/workspace/tasuke".to_owned()];
        assert_eq!(
            shorten_display("git -C /home/scott/workspace/tasuke grep -nE \"foo\"", &roots),
            "git grep -nE \"foo\""
        );
        assert_eq!(
            shorten_display("/home/scott/workspace/tasuke/desktop/aizome/apps/tasuke/src/ui/sidebar.rs", &roots),
            "desktop/aizome/apps/tasuke/src/ui/sidebar.rs"
        );
        assert_eq!(
            shorten_display("git -C /home/scott/other grep -n bar", &[]),
            "git grep -n bar"
        );
    }
}
