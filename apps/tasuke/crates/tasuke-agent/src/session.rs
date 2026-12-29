//! Conversations: `sessions/<id>.jsonl` under the data directory, append
//! only, one record per line. The first line says when it was created, the
//! first user message suggests a title unless renamed. Screenshots go beside it in `<id>.files/`.
//!
//! A crash can leave the last line cut off; reading skips it, and the next
//! append starts a fresh line.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::chat::{Attachment, Message};
use crate::event::Event;
use crate::ids::{SessionId, Timestamp, TurnNumber};
use crate::options::DataDir;

const FORMAT: u32 = 1;
const TITLE_CHARS: usize = 60;

/// One line of a session file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Record {
    Meta {
        format: u32,
        id: SessionId,
        created: Timestamp,
    },
    /// What the person typed (the model's copy, with the environment block, is a `Message`).
    User {
        turn: TurnNumber,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
        at: Timestamp,
    },
    Event {
        turn: TurnNumber,
        event: Event,
    },
    /// A message of the model's conversation, in order.
    Message {
        message: Message,
    },
    /// The conversation was summarized: the history is now this note and
    /// the last `keep` messages before it.
    Summary {
        text: String,
        keep: usize,
    },
    /// A user-supplied (or background LLM-generated) name taking precedence over the placeholder.
    Title {
        title: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto: bool,
    },
    /// Project attached to (or detached from) this session.
    Project {
        project: Option<String>,
        at: Timestamp,
    },
    /// Whether the user marked this session completed (moved out of active groups).
    Completed {
        completed: bool,
        at: Timestamp,
    },
    /// Whether the user pinned this session to the top of the conversation list.
    Pinned {
        pinned: bool,
        at: Timestamp,
    },
    /// Official ACP session ID (e.g. Google Antigravity) associated with this conversation.
    AcpSession {
        session_id: String,
        /// Last canonical Tasuke turn number known to be synced into this ACP session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        synced_turn: Option<TurnNumber>,
        at: Timestamp,
    },
    /// Official Claude Code CLI session ID associated with this conversation.
    ClaudeSession {
        session_id: String,
        /// Last canonical Tasuke turn number known to be synced into this Claude session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        synced_turn: Option<TurnNumber>,
        at: Timestamp,
    },
    /// Pull / merge request explicitly linked to this session (e.g. via tool or UI).
    LinkedPr {
        pr: Option<LinkedPr>,
        at: Timestamp,
    },
    /// Tracker issue explicitly linked to this session (e.g. via tool or Issues pane).
    LinkedIssue {
        issue: Option<LinkedIssue>,
        at: Timestamp,
    },
    /// Provenance marker for a conversation imported from an external app
    /// (e.g. T3 Code) so repeated imports never create duplicate sessions.
    ImportedFrom {
        source: String,
        external_id: String,
        at: Timestamp,
    },
}

/// Pull / merge request metadata persisted on a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedPr {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// Issue metadata persisted on a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedIssue {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// Default character budget for cross-harness conversation handoff prompts.
pub(crate) const HANDOFF_MAX_CHARS: usize = 24_000;

/// A transcript entry, for showing a conversation again.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User { turn: TurnNumber, text: String, attachments: Vec<Attachment>, at: Timestamp },
    Event { turn: TurnNumber, event: Event },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    id: SessionId,
    path: PathBuf,
    title: String,
    title_explicit: bool,
    title_manual: bool,
    project: Option<String>,
    completed: bool,
    pinned: bool,
    linked_pr: Option<LinkedPr>,
    linked_issue: Option<LinkedIssue>,
    created: Timestamp,
    updated: Timestamp,
}

impl Session {
    /// A new, empty conversation (its file exists from now on).
    pub fn create(dir: &DataDir) -> io::Result<Session> {
        Session::create_in_project(dir, None)
    }

    /// A new, empty conversation optionally attached to a project slug.
    pub fn create_in_project(dir: &DataDir, project: Option<&str>) -> io::Result<Session> {
        Self::create_in_dir(&dir.sessions(), project)
    }

    /// A persisted child session for local `delegate_task` runs, kept under
    /// `sessions/delegated/` so it never clutters [`Session::list`].
    pub(crate) fn create_delegated(dir: &DataDir, project: Option<&str>) -> io::Result<Session> {
        Self::create_in_dir(&dir.sessions().join("delegated"), project)
    }

    /// Create and populate a conversation imported from an external app,
    /// preserving its creation time, mtime (`updated`), metadata, and turns.
    pub(crate) fn create_imported(
        dir: &DataDir,
        created: Timestamp,
        updated: Timestamp,
        records: &[Record],
    ) -> io::Result<Session> {
        let sessions = dir.sessions();
        std::fs::create_dir_all(&sessions)?;
        let id = SessionId::generate(created);
        let path = sessions.join(format!("{id}.jsonl"));
        let mut f = OpenOptions::new().create_new(true).write(true).open(&path)?;
        let meta = serde_json::to_string(&Record::Meta { format: FORMAT, id: id.clone(), created })?;
        f.write_all(format!("{meta}\n").as_bytes())?;
        for rec in records {
            let line = serde_json::to_string(rec)?;
            f.write_all(format!("{line}\n").as_bytes())?;
        }
        f.sync_all()?;
        let effective_updated = updated.max(created);
        if effective_updated.0 > 0 {
            let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(effective_updated.0);
            let _ = f.set_modified(mtime);
        }
        drop(f);
        Session::open(path)
    }

    /// Collect external IDs already imported from `source` across `dir/sessions/*.jsonl`.
    pub(crate) fn imported_external_ids(dir: &DataDir, source: &str) -> std::collections::HashSet<String> {
        let mut out = std::collections::HashSet::new();
        let Ok(entries) = std::fs::read_dir(dir.sessions()) else {
            return out;
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(file) = File::open(&p) else { continue };
            for line in BufReader::new(file).lines().take(12).flatten() {
                let trimmed = line.trim();
                if !trimmed.contains("\"kind\":\"imported_from\"") {
                    continue;
                }
                if let Ok(Record::ImportedFrom { source: s, external_id, .. }) = serde_json::from_str::<Record>(trimmed)
                    && s == source
                {
                    out.insert(external_id);
                    break;
                }
            }
        }
        out
    }

    /// Collect native provider session IDs already owned by Tasuke conversations
    /// (`(claude_session_ids, acp_session_ids)`) so external importers never
    /// duplicate sessions that originated inside Tasuke itself.
    pub(crate) fn native_provider_session_ids(
        dir: &DataDir,
    ) -> (std::collections::HashSet<String>, std::collections::HashSet<String>) {
        let mut claude = std::collections::HashSet::new();
        let mut acp = std::collections::HashSet::new();
        let Ok(entries) = std::fs::read_dir(dir.sessions()) else {
            return (claude, acp);
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(file) = File::open(&p) else { continue };
            for line in BufReader::new(file).lines().flatten() {
                let trimmed = line.trim();
                if trimmed.contains("\"kind\":\"claude_session\"") {
                    if let Ok(Record::ClaudeSession { session_id, .. }) = serde_json::from_str::<Record>(trimmed)
                        && !session_id.is_empty()
                    {
                        claude.insert(session_id);
                    }
                } else if trimmed.contains("\"kind\":\"acp_session\"")
                    && let Ok(Record::AcpSession { session_id, .. }) = serde_json::from_str::<Record>(trimmed)
                    && !session_id.is_empty()
                {
                    acp.insert(session_id);
                }
            }
        }
        (claude, acp)
    }

    fn create_in_dir(sessions: &Path, project: Option<&str>) -> io::Result<Session> {
        std::fs::create_dir_all(sessions)?;
        let created = Timestamp::now();
        let id = SessionId::generate(created);
        let path = sessions.join(format!("{id}.jsonl"));
        let mut f = OpenOptions::new().write(true).create_new(true).open(&path)?;
        let line = serde_json::to_string(&Record::Meta { format: FORMAT, id: id.clone(), created })?;
        f.write_all(format!("{line}\n").as_bytes())?;
        let clean_project = project
            .map(crate::projects::normalize_project_id)
            .filter(|p| !p.is_empty());
        if let Some(ref p) = clean_project {
            let pline = serde_json::to_string(&Record::Project { project: Some(p.clone()), at: created })?;
            f.write_all(format!("{pline}\n").as_bytes())?;
        }
        f.sync_all()?;
        Ok(Session {
            id,
            path,
            title: String::new(),
            title_explicit: false,
            title_manual: false,
            project: clean_project,
            completed: false,
            pinned: false,
            linked_pr: None,
            linked_issue: None,
            created,
            updated: created,
        })
    }

    pub fn load(dir: &DataDir, id: &SessionId) -> io::Result<Session> {
        Session::open(dir.sessions().join(format!("{id}.jsonl")))
    }

    fn open(path: PathBuf) -> io::Result<Session> {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let id = SessionId::parse(stem).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a session"))?;
        let meta = std::fs::metadata(&path)?;
        let updated = meta
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| Timestamp(d.as_secs()))
            .unwrap_or_default();
        let mut created = None;
        let mut title = String::new();
        let mut title_explicit = false;
        let mut title_manual = false;
        let mut project = None;
        let mut completed = false;
        let mut pinned = false;
        let mut linked_pr = None;
        let mut linked_issue = None;
        let file = File::open(&path)?;
        for (idx, line) in BufReader::new(file).lines().enumerate() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let need_head = title.is_empty() && idx < 64;
            let is_project = trimmed.contains("\"kind\":\"project\"");
            let is_completed = trimmed.contains("\"kind\":\"completed\"");
            let is_pinned = trimmed.contains("\"kind\":\"pinned\"");
            let is_linked_pr = trimmed.contains("\"kind\":\"linked_pr\"");
            let is_linked_issue = trimmed.contains("\"kind\":\"linked_issue\"");
            if !need_head
                && !is_project
                && !is_completed
                && !is_pinned
                && !is_linked_pr
                && !is_linked_issue
                && !trimmed.contains("\"kind\":\"title\"")
            {
                continue;
            }
            if let Ok(record) = serde_json::from_str::<Record>(trimmed) {
                match record {
                    Record::Meta { created: c, .. } if created.is_none() => created = Some(c),
                    Record::User { text, attachments, .. } if title.is_empty() => {
                        title = make_title_with_attachments(&text, &attachments);
                    }
                    Record::Title { title: name, auto } => {
                        title = name;
                        title_explicit = true;
                        title_manual = !auto;
                    }
                    Record::Project { project: p, .. } => project = p,
                    Record::Completed { completed: done, .. } => completed = done,
                    Record::Pinned { pinned: pin, .. } => pinned = pin,
                    Record::LinkedPr { pr, .. } => linked_pr = pr,
                    Record::LinkedIssue { issue, .. } => linked_issue = issue,
                    _ => {}
                }
            }
        }
        Ok(Session {
            id,
            path,
            title,
            title_explicit,
            title_manual,
            project,
            completed,
            pinned,
            linked_pr,
            linked_issue,
            created: created.unwrap_or(updated),
            updated,
        })
    }

    /// Every conversation, the most recently changed first.
    pub fn list(dir: &DataDir) -> io::Result<Vec<Session>> {
        let mut out = Vec::new();
        let entries = match std::fs::read_dir(dir.sessions()) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) == Some("jsonl")
                && let Ok(s) = Session::open(p)
            {
                out.push(s);
            }
        }
        out.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| b.id.cmp(&a.id)));
        Ok(out)
    }

    pub fn delete(dir: &DataDir, id: &SessionId) -> io::Result<()> {
        let sessions = dir.sessions();
        let files = sessions.join(format!("{id}.files"));
        if files.is_dir() {
            std::fs::remove_dir_all(files)?;
        }
        std::fs::remove_file(sessions.join(format!("{id}.jsonl")))
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// The first request's first line, shortened, or its saved title; empty until there is one.
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn has_explicit_title(&self) -> bool {
        self.title_explicit
    }

    pub fn has_manual_title(&self) -> bool {
        self.title_manual
    }

    /// Persist a manual rename without adding anything to the chat history.
    pub fn rename(&mut self, title: &str) -> io::Result<()> {
        let title = title.trim();
        if title.is_empty() || title.contains(char::is_control) || title.chars().count() > 100 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Use a single line of 1–100 characters."));
        }
        let mut writer = Writer::open(self)?;
        writer.append(&Record::Title { title: title.to_owned(), auto: false })?;
        writer.sync()?;
        self.title = title.to_owned();
        self.title_explicit = true;
        self.title_manual = true;
        Ok(())
    }

    /// Persist a background-generated conversation title unless a manual rename already exists
    /// (or always overwrite when `force` is true).
    pub fn set_auto_title(&mut self, title: &str, force: bool) -> io::Result<bool> {
        let title = title.trim();
        if title.is_empty() || title.contains(char::is_control) || title.chars().count() > 100 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid generated title."));
        }
        if !force
            && let Ok(records) = read_records(&self.path)
            && records.iter().any(|r| matches!(r, Record::Title { auto: false, .. }))
        {
            self.title_explicit = true;
            self.title_manual = true;
            return Ok(false);
        }
        let mut writer = Writer::open(self)?;
        writer.append(&Record::Title { title: title.to_owned(), auto: true })?;
        writer.sync()?;
        self.title = title.to_owned();
        self.title_explicit = true;
        self.title_manual = false;
        Ok(true)
    }

    /// Project slug attached to this session, if any.
    pub fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }

    /// Attach this session to `project` (or detach with `None`), persisted to
    /// the session's append-only `.jsonl`.
    pub fn set_project(&mut self, project: Option<&str>) -> io::Result<()> {
        let clean = project
            .map(crate::projects::normalize_project_id)
            .filter(|p| !p.is_empty());
        let mut w = Writer::open(self)?;
        w.append(&Record::Project { project: clean.clone(), at: Timestamp::now() })?;
        w.sync()?;
        self.project = clean;
        Ok(())
    }

    /// Whether this session has been marked completed.
    pub fn is_completed(&self) -> bool {
        self.completed
    }

    /// Mark this session completed (or reopen it), persisted to the session's
    /// append-only `.jsonl`.
    pub fn set_completed(&mut self, completed: bool) -> io::Result<()> {
        if self.completed == completed {
            return Ok(());
        }
        let mut w = Writer::open(self)?;
        w.append(&Record::Completed { completed, at: Timestamp::now() })?;
        w.sync()?;
        self.completed = completed;
        Ok(())
    }

    /// Whether this session is pinned to the top of the conversation list.
    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// Pin or unpin this session without altering its last-updated timestamp,
    /// persisted to the session's append-only `.jsonl`.
    pub fn set_pinned(&mut self, pinned: bool) -> io::Result<()> {
        if self.pinned == pinned {
            return Ok(());
        }
        let prev_mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut w = Writer::open(self)?;
        w.append(&Record::Pinned { pinned, at: Timestamp::now() })?;
        w.sync()?;
        if let Some(mtime) = prev_mtime {
            let _ = w.file.set_modified(mtime);
        }
        self.pinned = pinned;
        Ok(())
    }

    /// Pull / merge request explicitly linked to this session, if any.
    pub fn linked_pr(&self) -> Option<&LinkedPr> {
        self.linked_pr.as_ref()
    }

    /// Persist or clear the pull / merge request linked to this session without
    /// altering its last-updated timestamp.
    pub fn set_linked_pr(&mut self, pr: Option<LinkedPr>) -> io::Result<()> {
        if self.linked_pr == pr {
            return Ok(());
        }
        let prev_mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut w = Writer::open(self)?;
        w.append(&Record::LinkedPr { pr: pr.clone(), at: Timestamp::now() })?;
        w.sync()?;
        if let Some(mtime) = prev_mtime {
            let _ = w.file.set_modified(mtime);
        }
        self.linked_pr = pr;
        Ok(())
    }

    /// Tracker issue explicitly linked to this session, if any.
    pub fn linked_issue(&self) -> Option<&LinkedIssue> {
        self.linked_issue.as_ref()
    }

    /// Persist or clear the tracker issue linked to this session without
    /// altering its last-updated timestamp.
    pub fn set_linked_issue(&mut self, issue: Option<LinkedIssue>) -> io::Result<()> {
        if self.linked_issue == issue {
            return Ok(());
        }
        let prev_mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut w = Writer::open(self)?;
        w.append(&Record::LinkedIssue { issue: issue.clone(), at: Timestamp::now() })?;
        w.sync()?;
        if let Some(mtime) = prev_mtime {
            let _ = w.file.set_modified(mtime);
        }
        self.linked_issue = issue;
        Ok(())
    }

    pub fn created(&self) -> Timestamp {
        self.created
    }

    pub fn updated(&self) -> Timestamp {
        self.updated
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Last official ACP session ID and last synced turn saved for this conversation.
    pub(crate) fn acp_session_state(&self) -> Option<(String, TurnNumber)> {
        self.wrapper_session_state(|r| match r {
            Record::AcpSession { session_id, synced_turn, .. } => Some((session_id.as_str(), *synced_turn)),
            _ => None,
        })
    }

    /// Last official ACP session ID saved for this conversation, if any.
    #[cfg(test)]
    pub(crate) fn acp_session_id(&self) -> Option<String> {
        self.acp_session_state().map(|(id, _)| id)
    }

    /// Last official Claude Code CLI session ID and last synced turn saved for this conversation.
    pub(crate) fn claude_session_state(&self) -> Option<(String, TurnNumber)> {
        self.wrapper_session_state(|r| match r {
            Record::ClaudeSession { session_id, synced_turn, .. } => Some((session_id.as_str(), *synced_turn)),
            _ => None,
        })
    }

    /// Last official Claude Code CLI session ID saved for this conversation, if any.
    #[cfg(test)]
    pub(crate) fn claude_session_id(&self) -> Option<String> {
        self.claude_session_state().map(|(id, _)| id)
    }

    fn wrapper_session_state(
        &self,
        extract: impl Fn(&Record) -> Option<(&str, Option<TurnNumber>)>,
    ) -> Option<(String, TurnNumber)> {
        let mut last: Option<(String, TurnNumber)> = None;
        let mut current_turn = TurnNumber(0);
        if let Ok(records) = read_records(&self.path) {
            for r in &records {
                if let Record::User { turn, .. } = r {
                    current_turn = current_turn.max(*turn);
                }
                if let Some((session_id, synced_turn)) = extract(r)
                    && !session_id.is_empty()
                {
                    let synced = synced_turn.unwrap_or(current_turn);
                    last = Some((session_id.to_owned(), synced));
                }
            }
        }
        last
    }

    /// Render unsynced prior conversation turns (`after_turn < turn < before_turn`)
    /// into a compact text handoff block for a wrapper harness (Antigravity ACP
    /// or Claude Code CLI) when switching models/providers mid-session or starting
    /// a fresh CLI session on an existing conversation.
    pub(crate) fn handoff_transcript_between(
        &self,
        after_turn: TurnNumber,
        before_turn: TurnNumber,
        max_chars: usize,
    ) -> Option<String> {
        let records = read_records(&self.path).ok()?;
        let mut summary: Option<String> = None;
        let mut turns: std::collections::BTreeMap<u32, HandoffTurn> = std::collections::BTreeMap::new();
        let mut pending_calls: std::collections::HashMap<(u32, String), String> = std::collections::HashMap::new();

        for r in records {
            match r {
                Record::Summary { text, .. } if after_turn == TurnNumber(0) => {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        summary = Some(trimmed.to_owned());
                    }
                }
                Record::User { turn, text, attachments, .. } => {
                    if turn > after_turn && turn < before_turn {
                        let entry = turns.entry(turn.0).or_default();
                        entry.user_text = text;
                        entry.attachments = attachments.into_iter().map(|a| a.name).collect();
                    }
                }
                Record::Event { turn, event } if turn > after_turn && turn < before_turn => {
                    let entry = turns.entry(turn.0).or_default();
                    match event {
                        Event::TextDelta { text } => entry.assistant_text.push_str(&text),
                        Event::ToolCall { id, call, .. } => {
                            pending_calls.insert((turn.0, id.as_str().to_owned()), call.summary());
                        }
                        Event::ToolOutput { id, output }
                            if output.status == crate::event::ToolStatus::Done =>
                        {
                            if let Some(what) = pending_calls.remove(&(turn.0, id.as_str().to_owned()))
                                && !what.trim().is_empty()
                                && entry.actions.len() < 8
                                && !entry.actions.iter().any(|existing| existing == &what)
                            {
                                entry.actions.push(what);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }

        let rendered_turns: Vec<String> = turns
            .into_iter()
            .filter_map(|(num, t)| t.render(num))
            .collect();
        if rendered_turns.is_empty() && summary.is_none() {
            return None;
        }

        let header = "[Prior conversation context from earlier turns in this Tasuke session]\n\
                      Continue naturally from these turns without repeating earlier answers.\n";
        let footer = "\n[End of prior conversation context]";
        let budget = max_chars.saturating_sub(header.len() + footer.len() + 64);

        let mut kept_rev: Vec<String> = Vec::new();
        let mut used = 0usize;
        let mut omitted = 0usize;
        for block in rendered_turns.into_iter().rev() {
            let cost = block.len() + 2;
            if used + cost <= budget || kept_rev.is_empty() {
                let piece = if block.len() > budget && budget > 120 {
                    let cut = block.floor_char_boundary(budget.saturating_sub(32));
                    format!("{}… [truncated]", &block[..cut])
                } else {
                    block
                };
                used += piece.len() + 2;
                kept_rev.push(piece);
            } else {
                omitted += 1;
            }
        }
        kept_rev.reverse();

        let mut body = Vec::new();
        if let Some(s) = summary
            && used + s.len() + 32 <= budget
        {
            body.push(format!("Earlier summary:\n{s}"));
        }
        if omitted > 0 {
            body.push(format!("[… {omitted} earlier turn(s) omitted for length …]"));
        }
        body.extend(kept_rev);

        Some(format!("{header}\n{}{footer}", body.join("\n\n")))
    }

    /// Where this conversation's screenshots go.
    pub fn files_dir(&self) -> PathBuf {
        self.path.with_extension("files")
    }

    /// What was said and done, to show the conversation again.
    pub fn transcript(&self) -> io::Result<Vec<Entry>> {
        Ok(read_records(&self.path)?
            .into_iter()
            .filter_map(|r| match r {
                Record::User { turn, text, attachments, at } => Some(Entry::User { turn, text, attachments, at }),
                Record::Event { turn, event } => Some(Entry::Event { turn, event }),
                _ => None,
            })
            .collect())
    }

    /// The model's conversation so far, and the last turn's number.
    pub(crate) fn history(&self) -> io::Result<(Vec<Message>, TurnNumber)> {
        let mut messages = Vec::new();
        let mut turn = TurnNumber(0);
        for r in read_records(&self.path)? {
            match r {
                Record::Message { message } => messages.push(message),
                Record::Summary { text, keep } => {
                    let keep = keep.min(messages.len());
                    let tail = messages.split_off(messages.len() - keep);
                    messages = vec![Message::user(text)];
                    messages.extend(tail);
                }
                Record::User { turn: t, .. } => turn = turn.max(t),
                _ => {}
            }
        }
        Ok((messages, turn))
    }
}

#[derive(Default)]
struct HandoffTurn {
    user_text: String,
    attachments: Vec<String>,
    actions: Vec<String>,
    assistant_text: String,
}

impl HandoffTurn {
    fn render(self, turn_num: u32) -> Option<String> {
        let user = self.user_text.trim();
        let assistant = self.assistant_text.trim();
        if user.is_empty() && self.attachments.is_empty() && assistant.is_empty() && self.actions.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        let mut user_line = String::new();
        if !user.is_empty() {
            user_line.push_str(user);
        }
        if !self.attachments.is_empty() {
            if !user_line.is_empty() {
                user_line.push(' ');
            }
            user_line.push_str(&format!("[Attachments: {}]", self.attachments.join(", ")));
        }
        if !user_line.is_empty() {
            parts.push(format!("Turn {turn_num} — User:\n{user_line}"));
        }
        if !self.actions.is_empty() {
            let list = self.actions.iter().map(|a| format!("- {a}")).collect::<Vec<_>>().join("\n");
            parts.push(format!("Turn {turn_num} — Completed actions:\n{list}"));
        }
        if !assistant.is_empty() {
            parts.push(format!("Turn {turn_num} — Assistant:\n{assistant}"));
        }
        Some(parts.join("\n"))
    }
}

/// What earlier conversations say about `query`: for the best matches
/// (every word of the query counts, newest first on ties), when it was,
/// what the person asked, where the words matched, and the changes that
/// ran with their approval. At most `limit` characters, for the model.
pub fn search(dir: &DataDir, query: &str, exclude: Option<&SessionId>, limit: usize) -> String {
    let trimmed_query = query.trim();
    let recent_mode = matches!(trimmed_query.to_ascii_lowercase().as_str(), "*" | "recent" | "latest");
    let words: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '.')
        .filter(|w| w.len() > 2)
        .map(str::to_owned)
        .collect();
    if words.is_empty() && !recent_mode {
        return "Give a few words to search for.".into();
    }
    let sessions = Session::list(dir).unwrap_or_default();
    let format_recent = |limit_left: usize| -> String {
        let mut out = String::new();
        for s in sessions.iter().filter(|s| exclude != Some(&s.id)).take(5) {
            let line = format!("{} — {}\n", day(s.updated), s.title);
            if out.len() + line.len() > limit_left {
                break;
            }
            out.push_str(&line);
        }
        out
    };
    if recent_mode {
        let list = format_recent(limit);
        return if list.is_empty() { "No earlier conversations found.".into() } else { list };
    }
    let mut hits = Vec::new();
    for s in &sessions {
        if exclude == Some(&s.id) {
            continue;
        }
        let Ok(records) = read_records(&s.path) else { continue };
        let mut asked = Vec::new();
        let mut said = String::new();
        let mut asking = std::collections::HashMap::new();
        let mut changed = Vec::new();
        for r in records {
            match r {
                Record::User { text, .. } => asked.push(text),
                Record::Event { event: Event::TextDelta { text }, .. } => said.push_str(&text),
                Record::Event { event: Event::ToolCall { id, call, needs }, .. } if needs.asks() => {
                    asking.insert(id, call.summary());
                }
                Record::Event { event: Event::ToolOutput { id, output }, .. } => {
                    if output.status == crate::event::ToolStatus::Done
                        && let Some(what) = asking.remove(&id)
                    {
                        changed.push(what);
                    }
                }
                _ => {}
            }
        }
        let text = format!("{}\n{}\n{}\n{}", s.title, asked.join("\n"), said, changed.join("\n"));
        let lower = text.to_lowercase();
        let score = words.iter().filter(|w| lower.contains(w.as_str())).count();
        if score == 0 {
            continue;
        }
        let at = words.iter().filter_map(|w| lower.find(w.as_str())).min().unwrap_or(0);
        hits.push((
            score,
            s.updated,
            s.title.clone(),
            asked.first().cloned().unwrap_or_default(),
            snippet(&text, at),
            changed,
        ));
    }
    if hits.is_empty() {
        let recent = format_recent(limit.saturating_sub(120));
        return if recent.is_empty() {
            format!("No earlier conversation mentions {query:?}.")
        } else {
            format!("No earlier conversation mentions {query:?}.\n\nRecent conversations:\n{recent}")
        };
    }
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = String::new();
    for (_, updated, title, asked, found, changed) in hits.into_iter().take(5) {
        let mut entry =
            format!("{} — {}\n  asked: {}\n  matched: {}\n", day(updated), title, one_line(&asked, 160), found);
        if !changed.is_empty() {
            entry.push_str(&format!("  changes made: {}\n", one_line(&changed.join("; "), 240)));
        }
        if out.len() + entry.len() > limit {
            break;
        }
        out.push_str(&entry);
    }
    out
}

fn one_line(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

/// About 160 characters around byte `at` of `text`, on one line.
fn snippet(text: &str, at: usize) -> String {
    let mut start = at.saturating_sub(60);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (at + 100).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    one_line(&text[start..end], 170)
}

/// A timestamp's local date, YYYY-MM-DD.
fn day(t: Timestamp) -> String {
    // SAFETY: localtime_r writes only into the local `tm`.
    unsafe {
        let secs = t.0 as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

/// Keep short prompts and clean first clauses intact rather than stripping stop words.
pub fn suggested_title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.is_empty() {
        return String::new();
    }
    // Prefer an explicitly suggested name over general heuristics.
    if let Some((before, rest)) = line.split_once(['"', '“'])
        && let Some((name, _)) = rest.split_once(['"', '”'])
        && matches!(
            before.split_whitespace().next_back().map(str::to_ascii_lowercase).as_deref(),
            Some("name" | "title" | "session" | "conversation" | "called" | "named" | "titled")
        )
        && !name.trim().is_empty()
        && name.chars().count() <= TITLE_CHARS
    {
        return name.trim().to_owned();
    }
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let first_clause = split_first_sentence(&collapsed).unwrap_or(&collapsed);
    let candidate = if first_clause.chars().count() >= 12 && first_clause.chars().count() <= TITLE_CHARS {
        first_clause
    } else {
        &collapsed
    };
    let cased = sentence_case_first_word(candidate);
    make_title(&cased)
}

fn split_first_sentence(s: &str) -> Option<&str> {
    let mut iter = s.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if matches!(ch, '?' | '!') {
            return Some(s[..=idx].trim());
        }
        if ch == '.' && iter.peek().is_none_or(|(_, next)| next.is_whitespace()) {
            return Some(s[..idx].trim());
        }
    }
    None
}

fn sentence_case_first_word(s: &str) -> String {
    let first = s.split_whitespace().next().unwrap_or("");
    let looks_literal = first.starts_with(['/', '~', '-', '.'])
        || first.contains("://")
        || first.chars().skip(1).any(char::is_uppercase);
    if looks_literal {
        return s.to_owned();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(ch) if ch.is_lowercase() => format!("{}{}", ch.to_uppercase(), chars.as_str()),
        _ => s.to_owned(),
    }
}

pub(crate) fn make_title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if line.chars().count() <= TITLE_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE_CHARS).collect();
    // At a word boundary when there is one in the second half.
    let at = cut.rfind(' ').filter(|&i| i > TITLE_CHARS / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

pub(crate) fn make_title_with_attachments(text: &str, attachments: &[Attachment]) -> String {
    let t = suggested_title(text);
    if !t.is_empty() {
        return t;
    }
    let Some(first) = attachments.first() else {
        return String::new();
    };
    let prefix = if first.is_image() { "Photo" } else { "Attached" };
    if attachments.len() == 1 {
        make_title(&format!("{prefix}: {}", first.name))
    } else {
        make_title(&format!("{prefix}: {} (+{} more)", first.name, attachments.len() - 1))
    }
}

/// Persist transient draft/clipboard attachments into the session's `.files/` directory
/// so they remain readable across restarts and are cleaned up when the session is deleted.
/// Regular user files on disk keep their original path so tools know where they live.
pub(crate) fn stage_attachments(files_dir: &Path, turn: TurnNumber, attachments: &[Attachment]) -> Vec<Attachment> {
    let runtime_drafts = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(|d| PathBuf::from(d).join("tasuke").join("drafts"));
    let temp_drafts = std::env::temp_dir().join("tasuke-drafts");

    attachments
        .iter()
        .enumerate()
        .map(|(idx, att)| {
            let is_transient = runtime_drafts.as_ref().is_some_and(|d| att.path.starts_with(d))
                || att.path.starts_with(&temp_drafts);
            if !is_transient {
                return att.clone();
            }
            if std::fs::create_dir_all(files_dir).is_err() {
                return att.clone();
            }
            let clean: String = att
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
                .collect();
            let clean = clean.trim_matches('.');
            let clean = if clean.is_empty() { "attachment" } else { clean };
            let dest = files_dir.join(format!("attach-t{}-{}-{clean}", turn.0, idx + 1));
            if std::fs::copy(&att.path, &dest).is_ok() {
                let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(att.bytes);
                Attachment { path: dest, name: att.name.clone(), mime: att.mime.clone(), bytes }
            } else {
                att.clone()
            }
        })
        .collect()
}

/// Every record that parses; a line cut off by a crash is skipped.
fn read_records(path: &Path) -> io::Result<Vec<Record>> {
    let f = File::open(path)?;
    let mut out = Vec::new();
    for line in BufReader::new(f).split(b'\n') {
        let line = line?;
        if let Ok(r) = serde_json::from_slice::<Record>(&line) {
            out.push(r);
        }
    }
    Ok(out)
}

/// Advisory exclusive lock held while a turn runs on a session, so the desktop
/// window and background daemon can never interleave writes into the same
/// `.jsonl` transcript. Let go just before [`Event::TurnFinished`] is sent.
pub struct SessionTurnLock {
    file: File,
}

impl Drop for SessionTurnLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `self.file` is an open file descriptor owned by this guard.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl Session {
    /// Non-blocking per-session advisory lock. Returns `Ok(None)` when another
    /// turn (in this process or another) is already running on this session.
    pub fn try_lock_turn(&self) -> io::Result<Option<SessionTurnLock>> {
        use std::os::unix::io::AsRawFd;
        let lock_path = self.path.with_extension("lock");
        let file = OpenOptions::new().create(true).read(true).write(true).open(&lock_path)?;
        // SAFETY: `file` is a valid open fd; `LOCK_EX | LOCK_NB` never blocks.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Ok(Some(SessionTurnLock { file }))
        } else {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock || err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                Ok(None)
            } else {
                Err(err)
            }
        }
    }
}

/// Appends records to a session's file as they happen.
pub(crate) struct Writer {
    file: File,
}

impl Writer {
    pub(crate) fn open(session: &Session) -> io::Result<Writer> {
        let mut file = OpenOptions::new().read(true).append(true).open(&session.path)?;
        // A cut-off last line (a crash mid-write) must not swallow the next record.
        let len = file.metadata()?.len();
        if len > 0 {
            use std::io::{Read, Seek, SeekFrom};
            let mut last = [0u8];
            let mut r = File::open(&session.path)?;
            r.seek(SeekFrom::Start(len - 1))?;
            r.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
            }
        }
        Ok(Writer { file })
    }

    /// One line, in one write (the file is opened for appending).
    pub(crate) fn append(&mut self, record: &Record) -> io::Result<()> {
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        self.file.write_all(&line)
    }

    pub(crate) fn sync(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{FinishReason, Usage};

    fn temp_dir() -> DataDir {
        DataDir::new(std::env::temp_dir().join(format!("tasuke-sessions-{}", crate::ids::random_hex(4))))
    }

    #[test]
    fn search_finds_what_was_asked_and_what_was_changed() {
        use crate::event::{Approval, ToolCall, ToolOutput};
        use crate::ids::CallId;
        let dir = temp_dir();
        let a = Session::create(&dir).unwrap();
        let mut w = Writer::open(&a).unwrap();
        let t = TurnNumber(1);
        w.append(&Record::User { turn: t, text: "My sound stopped working".into(), attachments: vec![], at: Timestamp(5) }).unwrap();
        let call = ToolCall::RunAsRoot {
            command: "systemctl unmask pipewire.socket".into(),
            purpose: String::new(),
            timeout_seconds: 60,
        };
        let id = CallId::new("c1");
        w.append(&Record::Event {
            turn: t,
            event: Event::ToolCall { id: id.clone(), call, needs: Approval::AskRoot { reason: "root".into() } },
        })
        .unwrap();
        w.append(&Record::Event { turn: t, event: Event::ToolOutput { id, output: ToolOutput::done("ok") } }).unwrap();
        w.append(&Record::Event {
            turn: t,
            event: Event::TextDelta { text: "PipeWire was masked; I unmasked it.".into() },
        })
        .unwrap();
        let b = Session::create(&dir).unwrap();
        let mut w = Writer::open(&b).unwrap();
        w.append(&Record::User { turn: t, text: "Set my time zone to Tokyo".into(), attachments: vec![], at: Timestamp(6) }).unwrap();
        let found = search(&dir, "sound pipewire", None, 1500);
        assert!(found.contains("asked: My sound stopped working"), "{found}");
        assert!(found.contains("changes made: Run as administrator systemctl unmask pipewire.socket"), "{found}");
        assert!(!found.contains("Tokyo"), "{found}");
        assert!(search(&dir, "pipewire", Some(a.id()), 1500).starts_with("No earlier conversation"));
        assert_eq!(search(&dir, "a", None, 1500), "Give a few words to search for.");
        std::fs::remove_dir_all(dir.path()).ok();
    }

    #[test]
    fn create_write_list_load_delete() {
        let dir = temp_dir();
        assert!(Session::list(&dir).unwrap().is_empty());
        let s = Session::create(&dir).unwrap();
        assert_eq!(s.title(), "");
        let mut w = Writer::open(&s).unwrap();
        let t = TurnNumber(1);
        w.append(&Record::User {
            turn: t,
            text: "My sound stopped working after the update".into(),
            attachments: vec![],
            at: Timestamp(5),
        })
        .unwrap();
        w.append(&Record::Message { message: Message::user("env\n\nMy sound stopped working") }).unwrap();
        w.append(&Record::Event { turn: t, event: Event::TextDelta { text: "Let me look.".into() } }).unwrap();
        w.append(&Record::Message { message: Message::assistant("Let me look.") }).unwrap();
        let finished = Event::TurnFinished {
            resolved_model: None,
            reason: FinishReason::Answered,
            usage: Usage::default(),
            decode_tps: None,
        };
        w.append(&Record::Event { turn: t, event: finished.clone() }).unwrap();
        w.sync().unwrap();

        let loaded = Session::load(&dir, s.id()).unwrap();
        assert_eq!(loaded.title(), "My sound stopped working after the update");
        assert_eq!(loaded.created(), s.created());
        let (history, turn) = loaded.history().unwrap();
        assert_eq!(turn, TurnNumber(1));
        assert_eq!(history.len(), 2);
        let transcript = loaded.transcript().unwrap();
        assert_eq!(transcript.len(), 3);
        assert_eq!(transcript[2], Entry::Event { turn: t, event: finished });

        let second = Session::create(&dir).unwrap();
        let listed = Session::list(&dir).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|x| x.id() == second.id()));

        std::fs::create_dir_all(s.files_dir()).unwrap();
        std::fs::write(s.files_dir().join("shot-1.png"), b"png").unwrap();
        Session::delete(&dir, s.id()).unwrap();
        assert!(!s.files_dir().exists());
        assert_eq!(Session::list(&dir).unwrap().len(), 1);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn a_cut_off_last_line_is_skipped_and_not_joined() {
        let dir = temp_dir();
        let s = Session::create(&dir).unwrap();
        let mut w = Writer::open(&s).unwrap();
        w.append(&Record::Message { message: Message::user("first") }).unwrap();
        drop(w);
        // A crash mid-line.
        let mut f = OpenOptions::new().append(true).open(s.path()).unwrap();
        f.write_all(br#"{"kind":"message","message":{"role":"assistant","content":"cut"#).unwrap();
        drop(f);
        assert_eq!(s.history().unwrap().0.len(), 1);
        let mut w = Writer::open(&s).unwrap();
        w.append(&Record::Message { message: Message::user("after") }).unwrap();
        let (h, _) = s.history().unwrap();
        assert_eq!(h.iter().map(|m| m.content.text()).collect::<Vec<_>>(), ["first", "after"]);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn a_summary_replaces_what_came_before() {
        let dir = temp_dir();
        let s = Session::create(&dir).unwrap();
        let mut w = Writer::open(&s).unwrap();
        for i in 0..5 {
            w.append(&Record::Message { message: Message::user(format!("m{i}")) }).unwrap();
        }
        w.append(&Record::Summary { text: "Earlier: m0–m2".into(), keep: 2 }).unwrap();
        w.append(&Record::Message { message: Message::assistant("next") }).unwrap();
        let (h, _) = s.history().unwrap();
        assert_eq!(h.iter().map(|m| m.content.text()).collect::<Vec<_>>(), ["Earlier: m0–m2", "m3", "m4", "next"]);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn automatic_and_manual_titles() {
        assert_eq!(
            suggested_title(r#"For Tasuke, can we have it name the session "Tasuke Session Autonaming"?"#),
            "Tasuke Session Autonaming"
        );
        let prompt = "could you please help me fix the Bluetooth audio on my laptop?";
        assert_eq!(suggested_title(prompt), "Could you please help me fix the Bluetooth audio on my…");
        assert_eq!(suggested_title("is the naming convention fixed?"), "Is the naming convention fixed?");
        let dir = temp_dir();
        let mut s = Session::create(&dir).unwrap();
        assert!(!s.has_explicit_title());
        assert!(!s.has_manual_title());
        assert!(s.set_auto_title("Auto Title", false).unwrap());
        let loaded = Session::load(&dir, s.id()).unwrap();
        assert_eq!(loaded.title(), "Auto Title");
        assert!(loaded.has_explicit_title());
        assert!(!loaded.has_manual_title());

        s.rename("First name").unwrap();
        s.rename("  My headphones  ").unwrap();
        assert!(s.rename(" ").is_err());
        assert!(!s.set_auto_title("Should Not Clobber", false).unwrap());
        assert_eq!(Session::load(&dir, s.id()).unwrap().title(), "My headphones");
        assert!(Session::load(&dir, s.id()).unwrap().has_manual_title());

        assert!(s.set_auto_title("Regenerated Title", true).unwrap());
        let reloaded = Session::load(&dir, s.id()).unwrap();
        assert_eq!(reloaded.title(), "Regenerated Title");
        assert!(!reloaded.has_manual_title());
    }

    #[test]
    fn titles() {
        assert_eq!(make_title("\n  hello there  \nsecond"), "hello there");
        let long = "How do I switch the keyboard layout to Dvorak and keep my shortcuts the same as before";
        let t = make_title(long);
        assert!(t.ends_with('…') && t.chars().count() <= TITLE_CHARS + 1, "{t}");
        assert!(t.starts_with("How do I switch the keyboard layout"));
    }

    #[test]
    fn project_binding_persists_across_reloads_and_reattachments() {
        let dir = temp_dir();
        let mut s = Session::create_in_project(&dir, Some("WoW Quest Pilot")).unwrap();
        assert_eq!(s.project(), Some("wow-quest-pilot"));
        let reloaded = Session::load(&dir, s.id()).unwrap();
        assert_eq!(reloaded.project(), Some("wow-quest-pilot"));

        s.set_project(Some("sekka")).unwrap();
        assert_eq!(Session::load(&dir, s.id()).unwrap().project(), Some("sekka"));

        s.set_project(None).unwrap();
        assert_eq!(Session::load(&dir, s.id()).unwrap().project(), None);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn completed_state_persists_across_reloads_and_reopen() {
        let dir = temp_dir();
        let mut s = Session::create(&dir).unwrap();
        assert!(!s.is_completed());
        assert!(!Session::load(&dir, s.id()).unwrap().is_completed());

        s.set_completed(true).unwrap();
        assert!(s.is_completed());
        assert!(Session::load(&dir, s.id()).unwrap().is_completed());

        s.set_completed(false).unwrap();
        assert!(!s.is_completed());
        assert!(!Session::load(&dir, s.id()).unwrap().is_completed());
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn pinned_state_persists_across_reloads_and_preserves_updated_time() {
        let dir = temp_dir();
        let mut s = Session::create(&dir).unwrap();
        assert!(!s.is_pinned());
        assert!(!Session::load(&dir, s.id()).unwrap().is_pinned());

        let old_mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        OpenOptions::new().write(true).open(s.path()).unwrap().set_modified(old_mtime).unwrap();
        let before = Session::load(&dir, s.id()).unwrap().updated();

        s.set_pinned(true).unwrap();
        assert!(s.is_pinned());
        let reloaded = Session::load(&dir, s.id()).unwrap();
        assert!(reloaded.is_pinned());
        assert_eq!(reloaded.updated(), before);

        s.set_pinned(false).unwrap();
        assert!(!s.is_pinned());
        let unpinned = Session::load(&dir, s.id()).unwrap();
        assert!(!unpinned.is_pinned());
        assert_eq!(unpinned.updated(), before);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn turn_lock_blocks_concurrent_turns_and_releases_on_drop() {
        let dir = temp_dir();
        let s = Session::create(&dir).unwrap();
        let guard = s.try_lock_turn().unwrap();
        assert!(guard.is_some(), "first turn lock should succeed");
        let second = s.try_lock_turn().unwrap();
        assert!(second.is_none(), "second lock while held should report busy");
        drop(guard);
        let third = s.try_lock_turn().unwrap();
        assert!(third.is_some(), "lock should succeed after previous holder drops");
        drop(third);
        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn handoff_transcript_tracks_synced_turns_and_bounces_cleanly() {
        let dir = temp_dir();
        let s = Session::create(&dir).unwrap();
        let mut w = Writer::open(&s).unwrap();
        // Turn 1: Claude CLI
        w.append(&Record::User { turn: TurnNumber(1), text: "Check cargo.toml".into(), attachments: vec![], at: Timestamp::now() }).unwrap();
        w.append(&Record::Event {
            turn: TurnNumber(1),
            event: Event::TextDelta { text: "Cargo.toml uses edition 2024.".into() },
        })
        .unwrap();
        w.append(&Record::ClaudeSession {
            session_id: "cc-1".into(),
            synced_turn: Some(TurnNumber(1)),
            at: Timestamp::now(),
        })
        .unwrap();
        // Turn 2: Native GPT/Local (unsynced for Claude)
        w.append(&Record::User { turn: TurnNumber(2), text: "Switch target to x86_64".into(), attachments: vec![], at: Timestamp::now() }).unwrap();
        w.append(&Record::Event {
            turn: TurnNumber(2),
            event: Event::TextDelta { text: "Updated target triple to x86_64.".into() },
        })
        .unwrap();
        // Turn 3: current turn being started
        w.append(&Record::User { turn: TurnNumber(3), text: "Now run tests".into(), attachments: vec![], at: Timestamp::now() }).unwrap();
        drop(w);

        assert_eq!(s.claude_session_state(), Some(("cc-1".into(), TurnNumber(1))));
        let delta = s.handoff_transcript_between(TurnNumber(1), TurnNumber(3), HANDOFF_MAX_CHARS).unwrap();
        assert!(!delta.contains("Check cargo.toml"), "already synced turn 1 should not be re-injected: {delta}");
        assert!(delta.contains("Switch target to x86_64"), "{delta}");
        assert!(delta.contains("Updated target triple to x86_64."), "{delta}");
        assert!(!delta.contains("Now run tests"), "current turn 3 must not be duplicated: {delta}");

        // Full handoff for a fresh ACP session sees both turns 1 and 2.
        let full = s.handoff_transcript_between(TurnNumber(0), TurnNumber(3), HANDOFF_MAX_CHARS).unwrap();
        assert!(full.contains("Check cargo.toml") && full.contains("Switch target to x86_64"), "{full}");

        // Delegated child session stays out of Session::list.
        let child = Session::create_delegated(&dir, None).unwrap();
        let listed = Session::list(&dir).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id(), s.id());
        assert!(child.path().exists());

        std::fs::remove_dir_all(dir.path()).unwrap();
    }

    #[test]
    fn linked_pr_and_issue_persist_without_changing_mtime() {
        let dir = DataDir::new(std::env::temp_dir().join(format!(
            "tasuke-session-links-{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        let mut s = Session::create(&dir).unwrap();
        let before_updated = s.updated();

        let pr = LinkedPr {
            number: 570,
            url: Some("https://github.com/bitemyapp/sekka/pull/570".into()),
            repo: Some("bitemyapp/sekka".into()),
            state: Some("open".into()),
        };
        let issue = LinkedIssue {
            number: 569,
            url: Some("https://github.com/bitemyapp/sekka/issues/569".into()),
            repo: Some("bitemyapp/sekka".into()),
            state: Some("open".into()),
        };

        s.set_linked_pr(Some(pr.clone())).unwrap();
        s.set_linked_issue(Some(issue.clone())).unwrap();
        assert_eq!(s.linked_pr(), Some(&pr));
        assert_eq!(s.linked_issue(), Some(&issue));

        let reloaded = Session::load(&dir, s.id()).unwrap();
        assert_eq!(reloaded.linked_pr(), Some(&pr));
        assert_eq!(reloaded.linked_issue(), Some(&issue));
        assert_eq!(reloaded.updated(), before_updated);

        let mut cleared = reloaded;
        cleared.set_linked_pr(None).unwrap();
        cleared.set_linked_issue(None).unwrap();
        let reloaded2 = Session::load(&dir, s.id()).unwrap();
        assert_eq!(reloaded2.linked_pr(), None);
        assert_eq!(reloaded2.linked_issue(), None);

        std::fs::remove_dir_all(dir.path()).unwrap();
    }
}
