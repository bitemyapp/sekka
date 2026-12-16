//! Grown-up system updates in Chanoma: status inspection, upstream update
//! checks, confirmation modals, full-screen live update progress, and restart
//! handling — designed for controller-only living-room operation.

use std::collections::VecDeque;

use aizome_kit::prelude::*;
use yukimi_system::completion::Action;
use yukimi_system::nix;

use super::grownups::Sub;
use super::{Chanoma, Input, MenuKind, Msg, Screen};
use crate::pad::{Button, Dir};
use crate::ui::screens::{Art, Message, ProgressBar};
use crate::ui::settings::{Do, Row, Value};
use crate::updates::{
    AuthorizationFailure, CheckSummary, SourceKind, StatusSnapshot, UpdateDone, UpdateEvent, completion_message,
    explain_failure, load_cached,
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
    pub job: Option<UpdateJob>,
    pub job_gen: u64,
    pub rebooting: bool,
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

    /// Focus the first actionable row on `Sub::Updates` (e.g. "Update system"
    /// or "Restart now") when focus would otherwise rest on a non-interactive
    /// status row or heading.
    pub(super) fn focus_updates_row(&mut self) {
        if self.screen == Screen::GrownUps && self.grownups.sub == Some(Sub::Updates) {
            let page = self.grownups_page();
            let focus_actionable =
                page.rows.iter().position(|r| !r.heading && !matches!(r.value, Value::None | Value::Note(_)));
            if page.rows.get(self.grownups.row).is_none_or(|r| r.heading || matches!(r.value, Value::None)) {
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
        if !self.is_grownup() || self.updates.running() {
            return;
        }
        self.updates.job_gen += 1;
        let id = self.updates.job_gen;
        let stop = nix::Stop::new(false);
        self.updates.job = Some(UpdateJob {
            id,
            phase: JobPhase::Running {
                status: "Starting system update…".into(),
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
                    *status = "Starting system update…".into();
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
                        self.updates.status.completion = done.completion.clone();
                        self.updates.status.chanoma_restart_needed = done.chanoma_restart_needed;
                        // An update just succeeded: invalidate the cached "available" count.
                        if let Some(check) = &mut self.updates.check {
                            check.available = 0;
                            check.updated_names.clear();
                            check.when = now;
                        }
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
                    "Finishing the update"
                } else if stop.requested() {
                    "Stopping update…"
                } else {
                    "Updating the system"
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
                let (title, body) = completion_message(&done.completion, self.config.tv, done.chanoma_restart_needed);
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
                    UpdateAction::TryAgain => self.start_system_update(cx),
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
    Restart,
    LogOut,
}
