//! Grown-up system updates in Chanoma: status inspection, upstream update
//! checks, confirmation modals, full-screen live update progress, and restart
//! handling — designed for controller-only living-room operation.

use std::collections::VecDeque;

use aizome_kit::Icon;
use aizome_kit::prelude::*;
use aizome_kit::theme::Role;
use yukimi_system::completion::Action;
use yukimi_system::nix;

use super::grownups::Sub;
use super::{Chanoma, Input, MenuKind, Msg, Screen};
use crate::devtools::Field;
use crate::pad::{Button, Dir, Family};
use crate::ui::keyboard::{Key, Keyboard, Typed};
use crate::ui::screens::{Art, Message, ProgressBar};
use crate::ui::settings::{Do, Row, Value};
use crate::ui::signin::SignIn;
use crate::updates::{
    AuthorizationFailure, CheckSummary, SourceKind, StatusSnapshot, UpdateDone, UpdateEvent, completion_message,
    explain_failure, load_cached, valid_sekka_branch,
};

const MAX_LOG_LINES: usize = 60;

/// Persistent in-memory update state while Chanoma runs.
#[derive(Default)]
pub struct UpdatesState {
    pub inspected: bool,
    pub status: StatusSnapshot,
    pub check: Option<CheckSummary>,
    pub checking: bool,
    pub check_error: Option<String>,
    pub check_gen: u64,
    pub branches: Vec<String>,
    pub branches_loaded: bool,
    pub branches_loading: bool,
    pub branches_error: Option<String>,
    pub branches_gen: u64,
    pub pending_branch: Option<String>,
    pub branch_input: Option<BranchInput>,
    pub job: Option<UpdateJob>,
    pub job_gen: u64,
    pub rebooting: bool,
}

/// Typing a custom `bitemyapp/sekka` branch name on `Screen::UpdateBranchInput`.
#[derive(Clone, Debug, PartialEq)]
pub struct BranchInput {
    pub text: String,
    pub keys: Keyboard,
    pub error: Option<String>,
}

impl UpdatesState {
    /// True while a privileged system update is actively in progress.
    pub fn running(&self) -> bool {
        matches!(self.job.as_ref().map(|j| &j.phase), Some(JobPhase::Running { .. }))
    }

    pub fn committing(&self) -> bool {
        matches!(self.job.as_ref().map(|j| &j.phase), Some(JobPhase::Running { committing: true, .. }))
    }

    pub fn stopping(&self) -> bool {
        matches!(self.job.as_ref().map(|j| &j.phase), Some(JobPhase::Running { stop, .. }) if stop.requested())
    }
}

pub struct UpdateJob {
    pub id: u64,
    pub branch: Option<String>,
    pub phase: JobPhase,
}

pub enum JobPhase {
    Running {
        status: String,
        summary: String,
        fraction: Option<f64>,
        log: VecDeque<String>,
        committing: bool,
        stop: nix::Stop,
    },
    Done(UpdateDone),
    Failed {
        title: String,
        detail: String,
        log: VecDeque<String>,
        retryable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateAction {
    Stop,
    RestartNow,
    LogOutNow,
    TryAgain,
    Done,
}

impl Chanoma {
    /// True while a system update is actively running (exempts grown-up mode
    /// from idle relock).
    pub fn updating(&self) -> bool {
        self.updates.running()
    }

    /// Read local system update status and any cached check result without
    /// hitting the network.
    pub fn refresh_update_status(&mut self) {
        let status = self.config.updater.inspect();
        let subject = status.source.subject();
        if self.updates.check.as_ref().is_none_or(|c| c.of != subject) {
            self.updates.check = load_cached(&self.config.dirs.cache, &subject);
        }
        self.updates.status = status;
        self.updates.inspected = true;
    }

    /// Called when entering `Sub::Updates`: refresh local completion status
    /// and check upstream automatically if never checked or stale.
    pub fn enter_updates_page(&mut self, cx: &mut Cx<Msg>) {
        self.refresh_update_status();
        let now = self.now_secs() as i64;
        let stale = self.updates.check.as_ref().is_none_or(|c| c.stale(now));
        let usable = !matches!(self.updates.status.source, SourceKind::Unavailable(_));
        if usable && stale && !self.updates.checking && !self.updates.running() {
            self.check_system_updates(cx);
        }
    }

    /// Start an unprivileged upstream check for newer system versions.
    pub fn check_system_updates(&mut self, cx: &mut Cx<Msg>) {
        if self.updates.checking || self.updates.running() {
            return;
        }
        self.refresh_update_status();
        if matches!(self.updates.status.source, SourceKind::Unavailable(_)) {
            return;
        }
        self.updates.check_gen += 1;
        let generation = self.updates.check_gen;
        self.updates.checking = true;
        self.updates.check_error = None;
        let backend = self.config.updater.clone();
        let cache = self.config.dirs.cache.clone();
        cx.spawn(move || Msg::UpdateChecked(generation, backend.check(&cache)));
    }

    /// Focus the first actionable status row on `Sub::Updates` (e.g. "Update
    /// system", "Restart now", or "Check again") when focus would otherwise
    /// rest on a non-interactive row or heading, without jumping down into the
    /// `Advanced` section while a check is still in flight.
    pub(super) fn focus_updates_row(&mut self) {
        if self.screen == Screen::GrownUps && self.grownups.sub == Some(Sub::Updates) {
            let page = self.grownups_page();
            let status_end = page
                .rows
                .iter()
                .position(|r| r.heading && matches!(r.label.as_str(), "About" | "Advanced"))
                .unwrap_or(page.rows.len());
            let focus_actionable = page.rows[..status_end]
                .iter()
                .position(|r| !r.heading && !matches!(r.value, Value::None | Value::Note(_)));
            if page
                .rows
                .get(self.grownups.row)
                .is_none_or(|r| r.heading || matches!(r.value, Value::None | Value::Note(_)))
            {
                self.grownups.row = focus_actionable.unwrap_or_else(|| page.first_row());
                self.focus = self.grownups.focus();
            }
        }
    }

    pub fn update_checked(&mut self, generation: u64, result: Result<CheckSummary, String>) {
        if generation != self.updates.check_gen {
            return;
        }
        self.updates.checking = false;
        match result {
            Ok(summary) => {
                self.updates.check = Some(summary);
                self.updates.check_error = None;
            }
            Err(why) => {
                self.updates.check_error = Some(why);
            }
        }
        self.focus_updates_row();
    }

    /// Start the privileged system update transaction and move to the
    /// full-screen progress screen.
    pub fn start_system_update(&mut self, cx: &mut Cx<Msg>) {
        self.start_system_update_on_branch(None, cx);
    }

    /// Start a privileged system update, optionally switching the tracked
    /// `bitemyapp/sekka` branch to `branch` first.
    pub fn start_system_update_on_branch(&mut self, branch: Option<String>, cx: &mut Cx<Msg>) {
        if !self.is_grownup() || self.updates.running() {
            return;
        }
        if let Some(ref b) = branch
            && !valid_sekka_branch(b)
        {
            self.toast_note(crate::ui::Note::Outside, format!("Invalid branch name: {b}"), cx);
            return;
        }
        self.updates.job_gen += 1;
        let id = self.updates.job_gen;
        let stop = nix::Stop::new(false);
        let initial_status = match &branch {
            Some(target) => format!("Switching Sekka updates to {target}…"),
            None => "Starting system update…".into(),
        };
        self.updates.job = Some(UpdateJob {
            id,
            branch: branch.clone(),
            phase: JobPhase::Running {
                status: initial_status,
                summary: String::new(),
                fraction: None,
                log: VecDeque::new(),
                committing: false,
                stop: stop.clone(),
            },
        });
        self.go(Screen::Updating, cx);
        let backend = self.config.updater.clone();
        match self.sender.clone() {
            Some(tx) => {
                let _ = std::thread::Builder::new().name("chanoma-update".into()).spawn(move || {
                    backend.run_update(
                        branch,
                        stop,
                        Box::new(move |event| {
                            tx.send(Msg::UpdateEvent(id, event));
                        }),
                    );
                });
            }
            None => {
                // Fallback for direct unit tests without a running event loop.
                self.update_event(id, UpdateEvent::Done(Err("Chanoma's event loop is not running".into())), cx);
            }
        }
    }

    /// Called when opening `Sub::UpdateBranch`: refresh local branch status and
    /// fetch available `bitemyapp/sekka` branches if not already loaded.
    pub fn enter_update_branch_page(&mut self, cx: &mut Cx<Msg>) {
        self.refresh_update_status();
        if !self.updates.branches_loaded && !self.updates.branches_loading {
            self.fetch_update_branches(cx);
        }
    }

    /// Fetch remote branch names from `bitemyapp/sekka` in the background.
    pub fn fetch_update_branches(&mut self, cx: &mut Cx<Msg>) {
        if self.updates.branches_loading {
            return;
        }
        self.updates.branches_gen += 1;
        let generation = self.updates.branches_gen;
        self.updates.branches_loading = true;
        self.updates.branches_error = None;
        let backend = self.config.updater.clone();
        cx.spawn(move || Msg::UpdateBranches(generation, backend.branches()));
    }

    pub fn update_branches_loaded(&mut self, generation: u64, result: Result<Vec<String>, String>) {
        if generation != self.updates.branches_gen {
            return;
        }
        self.updates.branches_loading = false;
        match result {
            Ok(mut branches) => {
                branches.retain(|b| valid_sekka_branch(b));
                branches.sort();
                branches.dedup();
                self.updates.branches = branches;
                self.updates.branches_loaded = true;
                self.updates.branches_error = None;
            }
            Err(why) => {
                self.updates.branches_error = Some(why);
            }
        }
    }

    /// Open the confirmation modal before switching to `branch`.
    pub fn confirm_follow_branch(&mut self, branch: String, cx: &mut Cx<Msg>) {
        if !self.is_grownup() {
            return;
        }
        let branch = branch.trim().to_owned();
        if !valid_sekka_branch(&branch) {
            self.toast_note(crate::ui::Note::Outside, format!("Invalid branch name: {branch}"), cx);
            return;
        }
        if self.updates.status.source.sekka_branch() == Some(branch.as_str()) {
            self.toast_note(crate::ui::Note::Outside, format!("Already following {branch}"), cx);
            return;
        }
        self.updates.pending_branch = Some(branch);
        self.open_menu(MenuKind::FollowBranch, cx);
    }

    /// Title, subtitle, and choices for `MenuKind::FollowBranch`.
    /// "Not now" comes first so an extra tap never switches branches by accident.
    pub fn follow_branch_menu(&self) -> (String, String, [&'static str; 2]) {
        let target = self.updates.pending_branch.as_deref().unwrap_or("nightly");
        let current = self.updates.status.source.sekka_branch().unwrap_or("nightly");
        let title = format!("Follow {target}?");
        let subtitle = format!(
            "Advanced: switches Sekka updates from {current} to {target} and updates the system. Nothing restarts on its own."
        );
        (title, subtitle, ["Not now", "Switch and update"])
    }

    /// Confirmed in `MenuKind::FollowBranch`: switch to the pending branch and
    /// update the system.
    pub fn follow_branch_confirmed(&mut self, cx: &mut Cx<Msg>) {
        let Some(target) = self.updates.pending_branch.take() else { return };
        self.updates.branch_input = None;
        self.start_system_update_on_branch(Some(target), cx);
    }

    /// Open the on-screen keyboard screen to type a custom Sekka branch name.
    pub fn start_branch_input(&mut self, cx: &mut Cx<Msg>) {
        if !self.is_grownup() {
            return;
        }
        self.updates.branch_input = Some(BranchInput { text: String::new(), keys: Keyboard::new(None), error: None });
        self.go(Screen::UpdateBranchInput, cx);
        self.sync_hud(cx);
    }

    pub fn branch_input_view(&self) -> SignIn {
        let current = self.updates.status.source.sekka_branch().unwrap_or("nightly");
        let error = self.updates.branch_input.as_ref().and_then(|b| b.error.clone());
        SignIn {
            title: "Custom update branch".into(),
            lines: vec![
                format!("Currently following {current} on bitemyapp/sekka."),
                "Advanced: enter a branch name (for example, nightly or main).".into(),
            ],
            error,
            checking: false,
            icon: Some((Icon::GitBranch, Role::Accent)),
        }
    }

    pub fn branch_keyboard(&self) -> Option<Keyboard> {
        let b = self.updates.branch_input.as_ref()?;
        let family = match self.family {
            Family::Keyboard => self.controllers.first().map_or(Family::Generic, |p| self.controller_family(p)),
            f => f,
        };
        let n = b.text.chars().count();
        Some(Keyboard {
            family,
            ok: self.ok_button(family),
            back: self.back_button(family),
            fixed_caret: true,
            field: Some(Field {
                label: "Sekka branch".into(),
                text: b.text.clone(),
                length: n,
                caret: n,
                secret: false,
            }),
            ..b.keys.clone()
        })
    }

    pub fn branch_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        let keyboard = self.family == Family::Keyboard;
        let Some(b) = &mut self.updates.branch_input else { return };
        match i {
            Input::Dir(d) => b.keys.step(d),
            Input::Ok if keyboard => self.submit_branch_input(cx),
            Input::Ok => {
                let key = b.keys.key();
                self.branch_key(key, cx);
            }
            Input::Typed(c) => self.branch_type(&c.to_string()),
            Input::Digit(d) => self.branch_type(&d.to_string()),
            Input::Space => {
                b.error = Some("Branch names can't contain spaces".into());
            }
            Input::Erase => {
                b.text.pop();
                b.error = None;
            }
            Input::Menu => self.submit_branch_input(cx),
            Input::Back => self.leave_branch_input(cx),
            _ => {}
        }
    }

    pub fn branch_click_key(&mut self, n: usize, cx: &mut Cx<Msg>) {
        let Some(b) = &mut self.updates.branch_input else { return };
        b.keys.go_to(n);
        let key = b.keys.key();
        self.branch_key(key, cx);
    }

    fn branch_key(&mut self, key: Key, cx: &mut Cx<Msg>) {
        let Some(b) = &mut self.updates.branch_input else { return };
        match b.keys.press(key) {
            Some(Typed::Text(t)) if t.chars().any(char::is_whitespace) => {
                b.error = Some("Branch names can't contain spaces".into());
            }
            Some(Typed::Text(t)) => self.branch_type(&t),
            Some(Typed::Edit(crate::devtools::Key::Backspace)) => {
                b.text.pop();
                b.error = None;
            }
            Some(Typed::Edit(crate::devtools::Key::Enter)) => self.submit_branch_input(cx),
            _ => {}
        }
    }

    fn branch_type(&mut self, t: &str) {
        if let Some(b) = &mut self.updates.branch_input {
            if t.chars().any(char::is_whitespace) {
                b.error = Some("Branch names can't contain spaces".into());
                return;
            }
            b.text.push_str(t);
            b.error = None;
        }
    }

    fn submit_branch_input(&mut self, cx: &mut Cx<Msg>) {
        let current = self.updates.status.source.sekka_branch().map(str::to_owned);
        let Some(b) = &mut self.updates.branch_input else { return };
        let candidate = b.text.trim().to_owned();
        if candidate.is_empty() {
            b.error = Some("Type a branch name on bitemyapp/sekka".into());
            return;
        }
        if candidate.starts_with("refs/") {
            b.error = Some("Use a branch name like main or nightly — refs/… paths aren't allowed".into());
            return;
        }
        if !valid_sekka_branch(&candidate) {
            b.error = Some("Not a valid branch name (no spaces, .., or leading -)".into());
            return;
        }
        if current.as_deref() == Some(candidate.as_str()) {
            b.error = Some(format!("Already following {candidate}"));
            return;
        }
        b.error = None;
        self.confirm_follow_branch(candidate, cx);
    }

    fn leave_branch_input(&mut self, cx: &mut Cx<Msg>) {
        self.updates.branch_input = None;
        self.go(Screen::GrownUps, cx);
        self.grownups.section = super::grownups::CHANOMA;
        self.grownups.sub = Some(Sub::UpdateBranch);
        self.grownups.in_list = true;
        let page = self.grownups_page();
        self.grownups.row = self.grownups.row.min(page.rows.len().saturating_sub(1));
        self.focus = self.grownups.focus();
    }

    pub fn update_event(&mut self, id: u64, event: UpdateEvent, cx: &mut Cx<Msg>) {
        if self.updates.job.as_ref().is_none_or(|j| j.id != id) {
            return;
        }
        // Keep grown-up mode alive while progress streams in.
        self.touched();
        let now = self.now_secs() as i64;
        let tv = self.config.tv;
        match event {
            UpdateEvent::Started => {
                if let Some(job) = self.updates.job.as_mut()
                    && let JobPhase::Running { status, stop, .. } = &mut job.phase
                    && !stop.requested()
                {
                    *status = match &job.branch {
                        Some(target) => format!("Switching Sekka updates to {target}…"),
                        None => "Starting system update…".into(),
                    };
                }
            }
            UpdateEvent::Progress(snap) => {
                if let Some(job) = self.updates.job.as_mut()
                    && let JobPhase::Running { status, summary, fraction, log, committing, stop } = &mut job.phase
                {
                    *committing |= snap.committing;
                    if *committing {
                        *status = snap.current.unwrap_or_else(|| "Finishing the update…".into());
                    } else if !stop.requested() {
                        *status = snap.current.unwrap_or_else(|| "Updating the system…".into());
                    }
                    if !snap.summary.is_empty() {
                        *summary = snap.summary;
                    }
                    if snap.fraction.is_some() {
                        *fraction = snap.fraction;
                    }
                    for line in snap.lines {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            log.push_back(trimmed.to_owned());
                            while log.len() > MAX_LOG_LINES {
                                log.pop_front();
                            }
                        }
                    }
                }
            }
            UpdateEvent::AuthorizationFailed(failure) => {
                let title = match failure {
                    AuthorizationFailure::Cancelled => "Update cancelled",
                    AuthorizationFailure::Denied => "Permission denied",
                    AuthorizationFailure::Unavailable => "Permission needed",
                }
                .to_owned();
                let detail = failure.message(tv).to_owned();
                let retryable = !matches!(failure, AuthorizationFailure::Unavailable if tv);
                if let Some(job) = self.updates.job.as_mut() {
                    job.phase = JobPhase::Failed { title, detail, log: VecDeque::new(), retryable };
                }
                self.focus.row = 0;
            }
            UpdateEvent::Done(result) => {
                let (stopped, prior_log) = match self.updates.job.as_mut().map(|j| &mut j.phase) {
                    Some(JobPhase::Running { stop, log, .. }) => (stop.requested(), std::mem::take(log)),
                    _ => (false, VecDeque::new()),
                };
                match result {
                    Ok(done) => {
                        // Re-read local status so a branch switch updates the displayed branch immediately.
                        self.refresh_update_status();
                        self.updates.status.completion = done.completion.clone();
                        self.updates.status.chanoma_restart_needed = done.chanoma_restart_needed;
                        let subject = self.updates.status.source.subject();
                        self.updates.check = Some(CheckSummary {
                            when: now,
                            of: subject,
                            available: 0,
                            updated_names: Vec::new(),
                            older: Vec::new(),
                            failures: Vec::new(),
                        });
                        if let Some(job) = self.updates.job.as_mut() {
                            job.phase = JobPhase::Done(done);
                        }
                        self.focus.row = 0;
                    }
                    Err(why) => {
                        let title = if stopped { "Update stopped" } else { "Update didn't finish" }.to_owned();
                        let detail = explain_failure(&why, stopped);
                        if let Some(job) = self.updates.job.as_mut() {
                            job.phase = JobPhase::Failed { title, detail, log: prior_log, retryable: true };
                        }
                        self.focus.row = 0;
                    }
                }
                let _ = cx;
            }
        }
    }

    pub fn request_update_stop(&mut self) {
        let Some(job) = self.updates.job.as_mut() else { return };
        if let JobPhase::Running { status, committing, stop, .. } = &mut job.phase
            && !*committing
            && !stop.requested()
        {
            stop.request();
            *status = "Stopping and restoring the previous configuration…".into();
        }
    }

    pub fn reboot_system(&mut self, cx: &mut Cx<Msg>) {
        if !self.is_grownup() || self.updates.rebooting {
            return;
        }
        self.updates.rebooting = true;
        self.toast_note(crate::ui::Note::Outside, "Restarting…", cx);
        let backend = self.config.updater.clone();
        cx.spawn(move || Msg::RebootDone(backend.reboot()));
    }

    pub fn reboot_done(&mut self, result: Result<(), String>, cx: &mut Cx<Msg>) {
        self.updates.rebooting = false;
        if let Err(why) = result {
            log::warn!("chanoma: reboot failed: {why}");
            self.toast_note(crate::ui::Note::Drive, why, cx);
        }
    }

    /// Summary row for Settings › Chanoma ("System updates").
    pub fn updates_summary_row(&self) -> Row {
        let st = &self.updates;
        let (note, detail, badge) = if st.status.completion.action == Action::Reboot {
            (String::new(), "An update is prepared and needs a restart to finish".to_owned(), Some("Restart"))
        } else if self.config.tv && (st.status.completion.action == Action::Logout || st.status.chanoma_restart_needed)
        {
            (String::new(), "Log out to start the updated version of Chanoma".to_owned(), Some("Log out"))
        } else if st.checking {
            ("Checking…".to_owned(), "Looking for newer versions".to_owned(), None)
        } else if let Some(check) = &st.check {
            if check.available > 0 {
                let msg = if check.available == 1 {
                    "A newer version of the system is ready to install".to_owned()
                } else {
                    format!("{} updates are ready to install", check.available)
                };
                (String::new(), msg, Some("Update"))
            } else {
                let age = yukimi_system::human_age(check.when, self.now_secs() as i64);
                ("Up to date".to_owned(), format!("Checked {age} · check for and install system updates"), None)
            }
        } else {
            (String::new(), "Check for and install system updates".to_owned(), None)
        };
        let mut row = Row::new("System updates", Value::Open(note)).detail(detail);
        if let Some(b) = badge {
            row = row.badge(b);
        }
        row
    }

    /// Rows for `Sub::Updates` ("Chanoma › System updates").
    pub(super) fn updates_sub_rows(&self) -> Vec<(Row, UpdatesRowAct)> {
        let st = &self.updates;
        let mut rows = Vec::new();
        rows.push((Row::heading("Status"), UpdatesRowAct::None));

        let completion = &st.status.completion;
        let tv_logout = self.config.tv && (completion.action == Action::Logout || st.status.chanoma_restart_needed);
        let source_label = st.status.source.label();

        if completion.action == Action::Reboot {
            let (_, body) = completion_message(completion, self.config.tv, st.status.chanoma_restart_needed);
            rows.push((
                Row::new("Restart to finish updating", Value::None).detail(body).badge("Restart"),
                UpdatesRowAct::None,
            ));
            rows.push((
                Row::new("Restart now", Value::Do(Do::Restart))
                    .detail("Restart the computer to boot into the prepared update"),
                UpdatesRowAct::Restart,
            ));
        } else if tv_logout {
            let (title, body) = completion_message(completion, self.config.tv, st.status.chanoma_restart_needed);
            rows.push((Row::new(title, Value::None).detail(body).badge("Log out"), UpdatesRowAct::None));
            rows.push((
                Row::new("Log out to finish", Value::Do(Do::LogOut))
                    .detail("Ends this TV session so the updated Chanoma starts"),
                UpdatesRowAct::LogOut,
            ));
        } else {
            if matches!(completion.action, Action::Logout | Action::Reload | Action::Unknown) {
                let (title, body) = completion_message(completion, self.config.tv, st.status.chanoma_restart_needed);
                rows.push((Row::new(title, Value::None).detail(body), UpdatesRowAct::None));
            }

            if let SourceKind::Unavailable(why) = &st.status.source {
                rows.push((Row::new("Updates unavailable", Value::None).detail(why.clone()), UpdatesRowAct::None));
            } else if st.checking {
                rows.push((
                    Row::new("Checking for updates…", Value::None).detail(format!("Looking at {source_label}")),
                    UpdatesRowAct::None,
                ));
            } else if let Some(err) = &st.check_error {
                rows.push((
                    Row::new("Couldn't check for updates", Value::None).detail(err.clone()),
                    UpdatesRowAct::None,
                ));
                rows.push((
                    Row::new("Try checking again", Value::Do(Do::TryAgain)).detail("Ask the update server again"),
                    UpdatesRowAct::Check,
                ));
                if st.status.helper_available {
                    rows.push((
                        Row::new("Update system anyway", Value::Do(Do::UpdateSystem))
                            .detail("Run the system updater even though the quick check couldn't finish"),
                        UpdatesRowAct::Update,
                    ));
                }
            } else if let Some(check) = &st.check {
                let age = yukimi_system::human_age(check.when, self.now_secs() as i64);
                if check.available > 0 {
                    let title = if check.available == 1 {
                        "System update available".to_owned()
                    } else {
                        format!("{} updates available", check.available)
                    };
                    let what = if check.updated_names.is_empty() {
                        source_label.clone()
                    } else {
                        check.updated_names.join(", ")
                    };
                    rows.push((
                        Row::new(title, Value::None).detail(format!("{what} · checked {age}")).badge("Ready"),
                        UpdatesRowAct::None,
                    ));
                    if st.status.helper_available {
                        rows.push((
                            Row::new("Update system", Value::Do(Do::UpdateSystem))
                                .detail("Downloads and installs the update. Nothing restarts on its own."),
                            UpdatesRowAct::Update,
                        ));
                    } else {
                        rows.push((
                            Row::new("Updater not installed", Value::None)
                                .detail("System updates need Yukimi's helper and Chanoma's update helper"),
                            UpdatesRowAct::None,
                        ));
                    }
                } else {
                    rows.push((
                        Row::new("System is up to date", Value::None).detail(format!("{source_label} · checked {age}")),
                        UpdatesRowAct::None,
                    ));
                }
                rows.push((
                    Row::new("Check again", Value::Do(Do::LookAgain))
                        .detail("Ask for newer versions without changing anything"),
                    UpdatesRowAct::Check,
                ));
            } else {
                rows.push((
                    Row::new("Check for updates", Value::Do(Do::LookAgain))
                        .detail(format!("Ask {source_label} for newer versions")),
                    UpdatesRowAct::Check,
                ));
            }
        }

        if !matches!(st.status.source, SourceKind::Unavailable(_)) {
            rows.push((Row::heading("About"), UpdatesRowAct::None));
            let helper_note = if st.status.helper_available {
                "Scoped system updater ready"
            } else {
                "System updater helper not installed"
            };
            rows.push((Row::new("Update source", Value::Note(source_label)).detail(helper_note), UpdatesRowAct::None));
        }

        if let SourceKind::Sekka { branch, .. } = &st.status.source {
            rows.push((Row::heading("Advanced"), UpdatesRowAct::None));
            if st.status.helper_available {
                rows.push((
                    Row::new("Update branch", Value::Open(branch.clone()))
                        .detail("Advanced · choose which bitemyapp/sekka branch updates follow (default: nightly)"),
                    UpdatesRowAct::OpenBranch,
                ));
            } else {
                rows.push((
                    Row::new("Update branch", Value::Note(branch.clone()))
                        .detail("Changing branches needs Chanoma's update helper"),
                    UpdatesRowAct::None,
                ));
            }
        }

        rows
    }

    /// Rows for `Sub::UpdateBranch` ("System updates › Update branch").
    pub(super) fn update_branch_sub_rows(&self) -> Vec<(Row, BranchRowAct)> {
        let st = &self.updates;
        let current = st.status.source.sekka_branch().unwrap_or("nightly");
        let mut rows = Vec::new();

        if current != "nightly" && current != "main" {
            rows.push((Row::heading("Currently following"), BranchRowAct::None));
            rows.push((
                Row::new(current, Value::Note("Current".into()))
                    .detail("Custom branch on bitemyapp/sekka")
                    .badge("Current"),
                BranchRowAct::None,
            ));
        }

        rows.push((Row::heading("Recommended"), BranchRowAct::None));
        for (name, desc) in [("nightly", "Default rolling Sekka builds"), ("main", "Mainline Sekka development branch")]
        {
            if current == name {
                rows.push((
                    Row::new(name, Value::Note("Current".into())).detail(desc).badge("Current"),
                    BranchRowAct::None,
                ));
            } else {
                rows.push((
                    Row::new(name, Value::Do(Do::SwitchBranch)).detail(desc),
                    BranchRowAct::Select(name.to_owned()),
                ));
            }
        }

        rows.push((Row::heading("Custom branch (advanced)"), BranchRowAct::None));
        rows.push((
            Row::new("Type a branch name…", Value::Do(Do::EditBranch))
                .detail("Advanced · enter any branch on bitemyapp/sekka; experimental branches may be unstable"),
            BranchRowAct::TypeCustom,
        ));

        rows.push((Row::heading("Other branches on bitemyapp/sekka"), BranchRowAct::None));
        if st.branches_loading {
            rows.push((
                Row::new("Loading branches…", Value::None).detail("Reading branches from github.com/bitemyapp/sekka"),
                BranchRowAct::None,
            ));
        } else if let Some(err) = &st.branches_error {
            rows.push((Row::new("Couldn't load branch list", Value::None).detail(err.clone()), BranchRowAct::None));
            rows.push((
                Row::new("Try loading branches again", Value::Do(Do::TryAgain))
                    .detail("You can still pick nightly, main, or type a branch name above"),
                BranchRowAct::Refresh,
            ));
        } else {
            let mut others: Vec<&String> = st
                .branches
                .iter()
                .filter(|b| b.as_str() != "nightly" && b.as_str() != "main" && b.as_str() != current)
                .collect();
            others.sort();
            if others.is_empty() {
                rows.push((
                    Row::new("No other branches found", Value::None).detail("Only nightly and main were returned"),
                    BranchRowAct::None,
                ));
            } else {
                for branch in others {
                    rows.push((
                        Row::new(branch.clone(), Value::Do(Do::SwitchBranch))
                            .detail("Advanced · experimental or feature branch"),
                        BranchRowAct::Select(branch.clone()),
                    ));
                }
            }
            rows.push((
                Row::new("Refresh branch list", Value::Do(Do::LookAgain))
                    .detail("Check github.com/bitemyapp/sekka for new branches"),
                BranchRowAct::Refresh,
            ));
        }

        rows
    }

    fn updating_actions(&self) -> Vec<(String, UpdateAction)> {
        let Some(job) = &self.updates.job else {
            return vec![("Back".into(), UpdateAction::Done)];
        };
        match &job.phase {
            JobPhase::Running { committing, stop, .. } => {
                if *committing || stop.requested() {
                    Vec::new()
                } else {
                    vec![("Stop".into(), UpdateAction::Stop)]
                }
            }
            JobPhase::Done(done) => {
                if done.completion.action == Action::Reboot {
                    vec![("Restart now".into(), UpdateAction::RestartNow), ("Later".into(), UpdateAction::Done)]
                } else if self.config.tv && (done.completion.action == Action::Logout || done.chanoma_restart_needed) {
                    vec![("Log out now".into(), UpdateAction::LogOutNow), ("Later".into(), UpdateAction::Done)]
                } else {
                    vec![("Done".into(), UpdateAction::Done)]
                }
            }
            JobPhase::Failed { retryable, .. } => {
                if *retryable {
                    vec![("Try again".into(), UpdateAction::TryAgain), ("Back".into(), UpdateAction::Done)]
                } else {
                    vec![("Back".into(), UpdateAction::Done)]
                }
            }
        }
    }

    pub fn updating_message(&self) -> Message {
        let actions: Vec<String> = self.updating_actions().into_iter().map(|(label, _)| label).collect();
        let Some(job) = &self.updates.job else {
            return Message::new(Art::Update, "System updates", "").actions(&["Back"]);
        };
        match &job.phase {
            JobPhase::Running { status, summary, fraction, log, committing, stop } => {
                let title = if *committing {
                    if job.branch.is_some() { "Finishing the switch".into() } else { "Finishing the update".into() }
                } else if stop.requested() {
                    if job.branch.is_some() { "Stopping branch switch…".into() } else { "Stopping update…".into() }
                } else if let Some(target) = &job.branch {
                    format!("Switching to {target}")
                } else {
                    "Updating the system".into()
                };
                let bar_summary = if *committing {
                    "Don't turn off the TV while the new system is activated.".to_owned()
                } else if !summary.is_empty() {
                    summary.clone()
                } else if stop.requested() {
                    "Waiting for the updater to restore the previous configuration.".to_owned()
                } else {
                    "This can take a few minutes. Nothing restarts on its own.".to_owned()
                };
                let mut m = Message::new(Art::Update, title, status.clone());
                m.progress = Some(ProgressBar {
                    permille: fraction.map(|f| (f.clamp(0.0, 1.0) * 1000.0).round() as u16),
                    summary: bar_summary,
                });
                m.lines = log.iter().rev().take(2).rev().cloned().collect();
                m.actions = actions;
                m
            }
            JobPhase::Done(done) => {
                let art = match done.completion.action {
                    Action::Reboot => Art::Restart,
                    Action::Unknown => Art::Oops,
                    _ => Art::Done,
                };
                let (mut title, mut body) =
                    completion_message(&done.completion, self.config.tv, done.chanoma_restart_needed);
                if let Some(target) = &job.branch {
                    if done.completion.action == Action::None {
                        title = format!("Now following {target}");
                    } else {
                        body = format!("Now following {target}. {body}");
                    }
                }
                let mut m = Message::new(art, title, body);
                m.actions = actions;
                m
            }
            JobPhase::Failed { title, detail, log, .. } => {
                let mut m = Message::new(Art::Oops, title.clone(), detail.clone());
                m.lines = log.iter().rev().take(2).rev().cloned().collect();
                m.actions = actions;
                m
            }
        }
    }

    pub fn updating_hints(&self) -> Vec<(Button, String)> {
        let actions = self.updating_actions();
        if self.updates.running() {
            if actions.is_empty() { Vec::new() } else { self.hints("Stop", None) }
        } else {
            self.hints("Choose", Some("Back"))
        }
    }

    pub fn updating_input(&mut self, i: Input, cx: &mut Cx<Msg>) {
        let actions = self.updating_actions();
        match i {
            Input::Dir(Dir::Left) | Input::Dir(Dir::Up) => {
                self.focus.row = self.focus.row.saturating_sub(1);
            }
            Input::Dir(Dir::Right) | Input::Dir(Dir::Down) => {
                self.focus.row = (self.focus.row + 1).min(actions.len().saturating_sub(1));
            }
            Input::Back => {
                if self.updates.committing() {
                    self.toast_note(crate::ui::Note::Outside, "Finishing the update — don't turn off the TV", cx);
                } else if self.updates.stopping() {
                    self.toast_note(crate::ui::Note::Outside, "Stopping the update…", cx);
                } else if self.updates.running() {
                    self.toast_note(crate::ui::Note::Outside, "Choose Stop to cancel the update", cx);
                } else {
                    self.leave_updating(cx);
                }
            }
            Input::Ok => {
                let Some(action) = actions.get(self.focus.row).map(|(_, a)| *a) else { return };
                match action {
                    UpdateAction::Stop => self.request_update_stop(),
                    UpdateAction::RestartNow => self.open_menu(MenuKind::Restart, cx),
                    UpdateAction::LogOutNow => {
                        self.leave_grownups(cx);
                        self.shutdown();
                        cx.quit();
                    }
                    UpdateAction::TryAgain => {
                        let branch = self.updates.job.as_ref().and_then(|j| j.branch.clone());
                        self.start_system_update_on_branch(branch, cx);
                    }
                    UpdateAction::Done => self.leave_updating(cx),
                }
            }
            _ => {}
        }
    }

    fn leave_updating(&mut self, cx: &mut Cx<Msg>) {
        self.updates.job = None;
        self.refresh_update_status();
        self.go(Screen::GrownUps, cx);
        self.grownups.section = super::grownups::CHANOMA;
        self.grownups.sub = Some(Sub::Updates);
        self.grownups.in_list = true;
        self.grownups.row = self.grownups_page().first_row();
        self.focus_updates_row();
        self.focus = self.grownups.focus();
    }
}

/// Actions offered on `Sub::Updates`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UpdatesRowAct {
    None,
    Check,
    Update,
    OpenBranch,
    Restart,
    LogOut,
}

/// Actions offered on `Sub::UpdateBranch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BranchRowAct {
    None,
    Select(String),
    TypeCustom,
    Refresh,
}
