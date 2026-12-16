//! System updates for Chanoma's grown-up settings: checking upstream sources
//! without administrator rights, reading pending completion state, running
//! `aizome-chanoma-update` through `pkexec` with live Nix progress, and
//! restarting through `systemd-logind` when an update asks for one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use yukimi_config::lock::{FlakeLock, Input, Movement};
use yukimi_config::sekka::{self, Track};
use yukimi_config::{branch, edit};
use yukimi_system::channels;
use yukimi_system::completion::{self, Action, Completion};
use yukimi_system::log::Progress;
use yukimi_system::nix;
use yukimi_system::setup::{Kind, Setup};
use yukimi_system::updates as yupdates;

/// The polkit action Chanoma's scoped system update helper runs under.
pub const ACTION: &str = "org.aizome.Chanoma.update-system";
/// The polkit policy installed with Chanoma that names the helper's path.
pub const POLICY: &str = "org.aizome.Chanoma.Update.policy";
/// The scoped root update helper binary name.
pub const HELPER: &str = "aizome-chanoma-update";

const YUKIMI_ACTION: &str = "io.github.bitemyapp.Yukimi.change-system";
const YUKIMI_POLICY: &str = "io.github.bitemyapp.Yukimi.policy";
const YUKIMI_FALLBACK: &str = "/run/current-system/sw/bin/yukimi-helper";
const ACTION_DIRS: [&str; 3] =
    ["/run/current-system/sw/share/polkit-1/actions", "/etc/polkit-1/actions", "/usr/share/polkit-1/actions"];

/// How old a cached update check may be before Chanoma checks again on its own.
pub const STALE_AFTER: i64 = 10 * 60;
/// How often live progress snapshots are sent to the UI.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// Whether `name` is a valid plain Sekka branch name (rejecting `refs/…` such
/// as `refs/pull/…`, matching `aizome-chanoma-update`).
pub fn valid_sekka_branch(name: &str) -> bool {
    branch::valid(name) && !name.starts_with("refs/")
}

/// What kind of system configuration Chanoma will update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Sekka { branch: String, migrating: bool },
    Flake { dir: String, input_count: usize },
    Channels { count: usize },
    Unavailable(String),
}

impl SourceKind {
    pub fn label(&self) -> String {
        match self {
            SourceKind::Sekka { branch, migrating: true } => format!("Sekka ({branch}, migration)"),
            SourceKind::Sekka { branch, migrating: false } => format!("Sekka ({branch})"),
            SourceKind::Flake { dir, .. } => format!("Flake ({dir})"),
            SourceKind::Channels { count } => {
                if *count == 1 {
                    "NixOS channel".into()
                } else {
                    format!("{count} NixOS channels")
                }
            }
            SourceKind::Unavailable(_) => "Unavailable".into(),
        }
    }

    pub fn subject(&self) -> String {
        match self {
            SourceKind::Sekka { branch, .. } => format!("sekka:{branch}"),
            SourceKind::Flake { dir, .. } => dir.clone(),
            SourceKind::Channels { .. } => "channels".into(),
            SourceKind::Unavailable(_) => String::new(),
        }
    }

    pub fn sekka_branch(&self) -> Option<&str> {
        match self {
            SourceKind::Sekka { branch, .. } => Some(branch.as_str()),
            _ => None,
        }
    }
}

/// Local (instant, no-network) view of the system's update readiness and
/// pending completion state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub source: SourceKind,
    pub helper_available: bool,
    pub completion: Completion,
    /// True when Chanoma is running from an older `/nix/store` path than the
    /// active `/run/current-system` (a live switch updated Chanoma itself).
    pub chanoma_restart_needed: bool,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            source: SourceKind::Unavailable("System update status not loaded".into()),
            helper_available: false,
            completion: Completion::default(),
            chanoma_restart_needed: false,
        }
    }
}

/// Cached result of checking upstream sources for newer versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSummary {
    pub when: i64,
    pub of: String,
    pub available: usize,
    #[serde(default)]
    pub updated_names: Vec<String>,
    #[serde(default)]
    pub older: Vec<String>,
    #[serde(default)]
    pub failures: Vec<String>,
}

impl CheckSummary {
    pub fn stale(&self, now: i64) -> bool {
        now - self.when > STALE_AFTER
    }
}

/// Throttled snapshot of live Nix progress during an update.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProgressSnapshot {
    pub current: Option<String>,
    pub summary: String,
    pub fraction: Option<f64>,
    pub lines: Vec<String>,
    /// True once `yukimi-helper` has entered system activation/boot setup and
    /// can no longer be stopped cleanly.
    pub committing: bool,
}

impl ProgressSnapshot {
    fn merge(&mut self, later: ProgressSnapshot) {
        self.current = later.current;
        self.summary = later.summary;
        self.fraction = later.fraction.or(self.fraction);
        self.lines.extend(later.lines);
        self.committing |= later.committing;
    }
}

/// Polkit authorization failures identified strictly from `pkexec`'s complete
/// stderr and exit code before the privileged helper ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorizationFailure {
    Unavailable,
    Cancelled,
    Denied,
}

impl AuthorizationFailure {
    pub fn message(self, tv: bool) -> &'static str {
        match self {
            Self::Unavailable if tv => {
                "System updates from the TV account aren't allowed on this computer right now. Nothing was changed. \
                 Update from a grown-up's account, or enable programs.aizome.chanoma.allowSystemUpdates."
            }
            Self::Unavailable => {
                "The administrator password dialog is unavailable. Nothing was changed. Try again from the desktop or Yukimi."
            }
            Self::Cancelled => "Cancelled. Nothing was changed.",
            Self::Denied => "Administrator permission was denied. Nothing was changed.",
        }
    }
}

/// Final completion status after a system update succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateDone {
    pub completion: Completion,
    pub chanoma_restart_needed: bool,
}

/// Events streamed from the background system update worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateEvent {
    Started,
    Progress(ProgressSnapshot),
    AuthorizationFailed(AuthorizationFailure),
    Done(Result<UpdateDone, String>),
}

/// Backend operations for system updates, injectable for headless tests.
pub trait Backend: Send + Sync {
    fn inspect(&self) -> StatusSnapshot;
    fn check(&self, cache_dir: &Path) -> Result<CheckSummary, String>;
    fn branches(&self) -> Result<Vec<String>, String>;
    fn run_update(&self, branch: Option<String>, stop: nix::Stop, send: Box<dyn Fn(UpdateEvent) + Send>);
    fn reboot(&self) -> Result<(), String>;
}

/// The real system update backend talking to `yukimi-system`,
/// `aizome-chanoma-update` (via `pkexec`), and `systemd-logind`.
#[derive(Default)]
pub struct SystemBackend;

impl SystemBackend {
    pub fn new() -> Self {
        Self
    }
}

impl Backend for SystemBackend {
    fn inspect(&self) -> StatusSnapshot {
        let setup = Setup::detect();
        let source = inspect_source(&setup);
        let helper_available = find_chanoma_helper().is_ok() && find_yukimi_helper().is_ok();
        let completion =
            if Path::new("/run/current-system").exists() { completion::read() } else { Completion::default() };
        let chanoma_restart_needed = chanoma_binary_changed();
        StatusSnapshot { source, helper_available, completion, chanoma_restart_needed }
    }

    fn check(&self, cache_dir: &Path) -> Result<CheckSummary, String> {
        let setup = Setup::detect();
        let source = inspect_source(&setup);
        let of = source.subject();
        let summary = check_setup(&setup, &of, cache_dir)?;
        save_cached(cache_dir, &summary);
        Ok(summary)
    }

    fn branches(&self) -> Result<Vec<String>, String> {
        fetch_sekka_branches()
    }

    fn run_update(&self, branch: Option<String>, stop: nix::Stop, send: Box<dyn Fn(UpdateEvent) + Send>) {
        if let Some(target) = &branch
            && !valid_sekka_branch(target)
        {
            send(UpdateEvent::Done(Err(format!("Not a valid Sekka branch name: {target:?}"))));
            return;
        }
        let helper = match find_chanoma_helper() {
            Ok(path) => path,
            Err(why) => {
                send(UpdateEvent::Done(Err(why)));
                return;
            }
        };
        if let Err(why) = find_yukimi_helper() {
            send(UpdateEvent::Done(Err(why)));
            return;
        }
        let mut command = pkexec_command(&helper);
        if let Some(target) = &branch {
            command.arg("follow").arg(target);
        }
        // Never send SIGTERM to root pkexec/helper; closing stdin requests
        // clean cancellation before commit.
        stop.signal(false);
        send(UpdateEvent::Started);

        let (mut last, mut seen) = (Instant::now() - PROGRESS_EVERY, 0u64);
        let mut pending: Option<ProgressSnapshot> = None;
        let result = nix::stream_command(&mut command, &stop, |progress| {
            let newer = snapshot(progress, &mut seen);
            match &mut pending {
                Some(p) => p.merge(newer),
                None => pending = Some(newer),
            }
            if last.elapsed() >= PROGRESS_EVERY {
                last = Instant::now();
                if let Some(p) = pending.take() {
                    send(UpdateEvent::Progress(p));
                }
            }
        });
        if let Some(p) = pending.take() {
            send(UpdateEvent::Progress(p));
        }

        match result {
            Ok((out, progress)) => {
                send(UpdateEvent::Progress(snapshot(&progress, &mut seen)));
                let mut report: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_default();
                completion::finish_update(&mut report);
                let completion = serde_json::from_value::<Completion>(report["completion"].clone())
                    .unwrap_or_else(|_| completion::read());
                send(UpdateEvent::Done(Ok(UpdateDone {
                    completion,
                    chanoma_restart_needed: chanoma_binary_changed(),
                })));
            }
            Err(error) => {
                if let Some(failure) = authorization_failure(&error) {
                    if stop.requested() {
                        send(UpdateEvent::AuthorizationFailed(AuthorizationFailure::Cancelled));
                    } else {
                        send(UpdateEvent::AuthorizationFailed(failure));
                    }
                } else {
                    send(UpdateEvent::Done(Err(error.to_string())));
                }
            }
        }
    }

    fn reboot(&self) -> Result<(), String> {
        let logind = aizome_sys::power::Logind::new(aizome_sys::Wake::new(|| {}));
        logind.reboot().wait().map_err(|e| match e {
            aizome_sys::Error::NotAuthorized(_) | aizome_sys::Error::Cancelled => {
                "Another session is signed in or permission is needed, so Chanoma can't restart on its own. \
                 Sign out of other sessions or restart from the login screen."
                    .into()
            }
            other => format!("Couldn't restart: {other}"),
        })
    }
}

/// Load a previously cached check if it matches `of`.
pub fn load_cached(cache_dir: &Path, of: &str) -> Option<CheckSummary> {
    if of.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(cache_dir.join("chanoma-updates.json")).ok()?;
    let summary: CheckSummary = serde_json::from_str(&text).ok()?;
    (summary.of == of).then_some(summary)
}

pub fn save_cached(cache_dir: &Path, summary: &CheckSummary) {
    let _ = std::fs::create_dir_all(cache_dir);
    let _ = std::fs::write(
        cache_dir.join("chanoma-updates.json"),
        serde_json::to_string_pretty(summary).unwrap_or_default(),
    );
}

fn inspect_source(setup: &Setup) -> SourceKind {
    match setup.kind {
        Kind::Channels => {
            let count = channels::root().len();
            if count == 0 && !setup.dir.join("configuration.nix").is_file() {
                SourceKind::Unavailable("No NixOS system configuration was found on this computer".into())
            } else {
                SourceKind::Channels { count }
            }
        }
        Kind::Flake => {
            let Ok(flake_text) = std::fs::read_to_string(setup.dir.join("flake.nix")) else {
                return SourceKind::Unavailable(format!("Couldn't read {}", setup.dir.join("flake.nix").display()));
            };
            let inputs = read_flake_inputs(&setup.dir);
            if sekka::supported(&flake_text) {
                let sekka_input = inputs.iter().find(|i| i.name == "sekka");
                let migrating = sekka_input.is_none();
                let branch = edit::string_value(&flake_text, &["inputs", "sekka", "url"])
                    .ok()
                    .flatten()
                    .and_then(|url| sekka::track(&url))
                    .map(|track| match track {
                        Track::Nightly => "nightly".to_owned(),
                        Track::Early => "main".to_owned(),
                        Track::Branch(Some(b)) => b.strip_prefix("refs/heads/").unwrap_or(&b).to_owned(),
                        Track::Branch(None) => "main".to_owned(),
                        Track::Pinned(rev) => rev[..rev.len().min(7)].to_owned(),
                    })
                    .or_else(|| {
                        sekka_input
                            .and_then(|i| i.original.as_ref().or(i.locked.as_ref()))
                            .and_then(|s| s.reference.clone())
                    })
                    .unwrap_or_else(|| "nightly".into());
                return SourceKind::Sekka { branch, migrating };
            }
            let count = inputs.iter().filter(|i| i.follows.is_none() && i.locked.is_some()).count();
            SourceKind::Flake { dir: setup.flake(), input_count: count }
        }
    }
}

fn read_flake_inputs(dir: &Path) -> Vec<Input> {
    std::fs::read_to_string(dir.join("flake.lock"))
        .ok()
        .and_then(|text| FlakeLock::parse(&text).ok())
        .map(|lock| lock.inputs())
        .unwrap_or_default()
}

/// Fetch maintainer branches on `bitemyapp/sekka` from GitHub (up to 3 pages
/// of 100 branches, stopping early on the last page).
fn fetch_sekka_branches() -> Result<Vec<String>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(concat!("chanoma/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut names = Vec::new();
    for page in 1..=3u32 {
        let url = format!("https://api.github.com/repos/bitemyapp/sekka/branches?per_page=100&page={page}");
        let response = agent.get(&url).header("Accept", "application/vnd.github+json").call().map_err(|e| match e {
            ureq::Error::StatusCode(403 | 429) => "GitHub's hourly limit of 60 checks was reached".to_owned(),
            ureq::Error::StatusCode(code) => format!("api.github.com answered with HTTP {code}"),
            other => format!("Couldn't reach api.github.com: {other}"),
        })?;
        let text = response.into_body().read_to_string().map_err(|e| e.to_string())?;
        let body: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let Some(entries) = body.as_array() else {
            return Err("GitHub's branch list couldn't be read".into());
        };
        for item in entries {
            if let Some(name) = item["name"].as_str()
                && valid_sekka_branch(name)
            {
                names.push(name.to_owned());
            }
        }
        if entries.len() < 100 {
            break;
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

fn check_setup(setup: &Setup, of: &str, cache_dir: &Path) -> Result<CheckSummary, String> {
    let now = yukimi_system::now();
    match setup.kind {
        Kind::Channels => {
            let list = channels::root();
            if list.is_empty() {
                return Err("No NixOS channels were found to check".into());
            }
            let answers = yupdates::check_channels(&list);
            let mut updated_names = Vec::new();
            let mut older = Vec::new();
            let mut failures = Vec::new();
            let mut succeeded = 0usize;
            for ch in &list {
                match answers.get(&ch.name) {
                    Some(Ok(release)) => {
                        succeeded += 1;
                        match yupdates::channel_movement(ch, release) {
                            Movement::Newer(_) => updated_names.push(ch.name.clone()),
                            Movement::Older(_) => older.push(ch.name.clone()),
                            Movement::Current => {}
                        }
                    }
                    Some(Err(e)) => failures.push(format!("{}: {e}", ch.name)),
                    None => {}
                }
            }
            if succeeded == 0 && !failures.is_empty() {
                return Err(failures.remove(0));
            }
            Ok(CheckSummary {
                when: now,
                of: of.to_owned(),
                available: updated_names.len(),
                updated_names,
                older,
                failures,
            })
        }
        Kind::Flake => {
            let flake_text = std::fs::read_to_string(setup.dir.join("flake.nix"))
                .map_err(|e| format!("Couldn't read flake.nix: {e}"))?;
            let inputs = read_flake_inputs(&setup.dir);
            let is_sekka = sekka::supported(&flake_text);
            if is_sekka && !inputs.iter().any(|i| i.name == "sekka") {
                // Pre-Sekka configuration eligible for automatic migration.
                return Ok(CheckSummary {
                    when: now,
                    of: of.to_owned(),
                    available: 1,
                    updated_names: vec!["Sekka".into()],
                    older: Vec::new(),
                    failures: Vec::new(),
                });
            }
            // Match exactly the inputs `aizome-chanoma-update` updates so the
            // check count and the update action never disagree.
            let target_inputs: Vec<Input> = if is_sekka {
                inputs.iter().filter(|i| i.name == "sekka").cloned().collect()
            } else {
                inputs.iter().filter(|i| i.follows.is_none() && i.locked.is_some()).cloned().collect()
            };
            if target_inputs.is_empty() {
                return Err("No updatable flake inputs were found in flake.lock".into());
            }
            let scratch = cache_dir.join("chanoma-update-checks");
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
            let mut answers = yupdates::check_flake(&setup.flake(), &target_inputs, &scratch);
            let _ = std::fs::remove_dir_all(&scratch);
            if is_sekka {
                yupdates::sekka_targets(&flake_text, &target_inputs, &mut answers);
            }
            summarize_flake_answers(&target_inputs, answers, now, of, is_sekka)
        }
    }
}

fn summarize_flake_answers(
    inputs: &[Input],
    answers: BTreeMap<String, Result<yupdates::Release, String>>,
    when: i64,
    of: &str,
    is_sekka: bool,
) -> Result<CheckSummary, String> {
    let mut updated_names = Vec::new();
    let mut older = Vec::new();
    let mut failures = Vec::new();
    let mut succeeded = 0usize;
    for input in inputs {
        let Some(locked) = input.locked.as_ref() else { continue };
        match answers.get(&input.name) {
            Some(Ok(release)) => {
                succeeded += 1;
                let display = if is_sekka && input.name == "sekka" { "Sekka".to_owned() } else { input.name.clone() };
                match yupdates::movement(locked, release) {
                    Movement::Newer(_) => updated_names.push(display),
                    Movement::Older(_) => older.push(display),
                    Movement::Current => {}
                }
            }
            Some(Err(e)) => failures.push(e.clone()),
            None => {}
        }
    }
    if succeeded == 0 && !failures.is_empty() {
        return Err(failures.remove(0));
    }
    Ok(CheckSummary { when, of: of.to_owned(), available: updated_names.len(), updated_names, older, failures })
}

fn snapshot(progress: &Progress, seen: &mut u64) -> ProgressSnapshot {
    let lines = progress.since(*seen).map(str::to_owned).collect();
    *seen = progress.logged;
    let current = progress.current();
    let committing = current.as_deref().is_some_and(|c| {
        c.starts_with("Switching to the new system") || c.starts_with("Setting it up for the next start")
    });
    ProgressSnapshot { current, summary: progress.summary(), fraction: progress.fraction(), lines, committing }
}

/// Detect whether the installed Chanoma binary in `/run/current-system`
/// differs from the currently running `/nix/store` executable (meaning a live
/// switch updated Chanoma itself).
fn chanoma_binary_changed() -> bool {
    let Ok(running) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    if !running.starts_with("/nix/store/") {
        return false;
    }
    let installed = ["/run/current-system/sw/bin/.aizome-chanoma-wrapped", "/run/current-system/sw/bin/aizome-chanoma"]
        .into_iter()
        .find_map(|p| std::fs::canonicalize(p).ok());
    installed.is_some_and(|path| path != running)
}

/// Locate Chanoma's scoped update helper, preferring the exact store path
/// declared in its installed polkit policy so `pkexec` matches the action.
pub fn find_chanoma_helper() -> Result<PathBuf, String> {
    let dirs = ACTION_DIRS.map(Path::new);
    let sibling = std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        [dir.join("../libexec").join(HELPER), dir.join(HELPER)].into_iter().find(|p| p.is_file())
    });
    find_helper_in(
        &dirs,
        POLICY,
        ACTION,
        sibling.as_deref(),
        "Chanoma's system update helper isn't installed on this computer.",
    )
}

fn find_yukimi_helper() -> Result<PathBuf, String> {
    let dirs = ACTION_DIRS.map(Path::new);
    find_helper_in(
        &dirs,
        YUKIMI_POLICY,
        YUKIMI_ACTION,
        Some(Path::new(YUKIMI_FALLBACK)),
        "Yukimi's helper isn't installed, so system updates aren't available here (enable programs.yukimi.enable).",
    )
}

pub fn find_helper_in(
    dirs: &[&Path],
    policy_file: &str,
    action: &str,
    fallback: Option<&Path>,
    missing_message: &str,
) -> Result<PathBuf, String> {
    for dir in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(policy_file)) else { continue };
        if let Some(path) = exec_path(&text, action).map(PathBuf::from)
            && path.is_file()
        {
            return Ok(path);
        }
    }
    if let Some(fallback) = fallback
        && let Ok(path) = std::fs::canonicalize(fallback)
        && path.is_file()
    {
        return Ok(path);
    }
    Err(missing_message.to_owned())
}

fn exec_path(policy: &str, action: &str) -> Option<String> {
    let start = policy.find(&format!("<action id=\"{action}\""))?;
    let body = &policy[start..];
    let body = &body[..body.find("</action>")?];
    let key = "<annotate key=\"org.freedesktop.policykit.exec.path\">";
    let value = &body[body.find(key)? + key.len()..];
    let value = value[..value.find("</annotate>")?].trim();
    let value = value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
    value.starts_with('/').then_some(value)
}

fn pkexec_command(helper: &Path) -> Command {
    let wrapper = Path::new("/run/wrappers/bin/pkexec");
    let mut c = Command::new(if wrapper.exists() { wrapper } else { Path::new("pkexec") });
    // Never touch /dev/tty from a graphical TV session.
    c.arg("--disable-internal-agent").arg(helper).env("LC_ALL", "C");
    c
}

/// Strictly classify `pkexec` authorization errors that happen before the
/// helper runs (never infer from a Nix build log or exit code alone).
pub fn authorization_failure(error: &nix::Error) -> Option<AuthorizationFailure> {
    let nix::Error::CommandFailed { code, stdout, stderr: Some(stderr), .. } = error else { return None };
    if !stdout.is_empty() {
        return None;
    }
    match (*code, stderr.trim()) {
        (Some(127), "Error executing command as another user: No authentication agent found.") => {
            Some(AuthorizationFailure::Unavailable)
        }
        (Some(127), diagnostic)
            if !diagnostic.contains('\n')
                && diagnostic.starts_with(&format!("Error checking for authorization {ACTION}: ")) =>
        {
            Some(AuthorizationFailure::Unavailable)
        }
        (Some(127), diagnostic)
            if !diagnostic.contains('\n') && diagnostic.starts_with("Error getting authority: ") =>
        {
            Some(AuthorizationFailure::Unavailable)
        }
        (Some(126), "Error executing command as another user: Request dismissed") => {
            Some(AuthorizationFailure::Cancelled)
        }
        (Some(127), "Error executing command as another user: Not authorized\n\nThis incident has been reported.") => {
            Some(AuthorizationFailure::Denied)
        }
        _ => None,
    }
}

/// Plain-English summary of a non-authorization failure (never claims
/// configuration rollback unless the helper itself confirmed it).
pub fn explain_failure(error: &str, stopped: bool) -> String {
    if stopped {
        return format!("The update was stopped. {error}");
    }
    error.to_owned()
}

/// Human-friendly completion text adapted for Chanoma's living-room UI.
pub fn completion_message(completion: &Completion, tv: bool, chanoma_restart_needed: bool) -> (String, String) {
    match completion.action {
        Action::Reboot => {
            let reason = if completion.reasons.is_empty() {
                "The update is prepared and will take effect after you restart.".to_owned()
            } else {
                format!("{} Restart whenever you're ready.", completion.reasons.join(" "))
            };
            ("Restart to finish updating".into(), reason)
        }
        Action::Logout => {
            let title = if tv { "Log out to finish updating" } else { "Sign out to finish the desktop update" };
            let reason = if completion.reasons.is_empty() {
                "The update is ready. Log out and back in to use the new version.".to_owned()
            } else {
                completion.reasons.join(" ")
            };
            (title.into(), reason)
        }
        Action::Reload => {
            let reason = if completion.reasons.is_empty() {
                "Reload Aizome from the desktop to finish applying the update.".to_owned()
            } else {
                format!("{} Reload Aizome from the desktop when you're ready.", completion.reasons.join(" "))
            };
            ("Update applied".into(), reason)
        }
        Action::Unknown => {
            let reason = if completion.reasons.is_empty() {
                "The system update status could not be verified.".to_owned()
            } else {
                completion.reasons.join(" ")
            };
            ("Update needs attention".into(), reason)
        }
        Action::None if tv && chanoma_restart_needed => (
            "Update applied".into(),
            "Chanoma was updated too. Log out and open TV again to use the new version.".into(),
        ),
        Action::None => ("Update applied".into(), "The update is active now. No restart is needed.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yukimi_config::lock::Locked;

    #[test]
    fn finds_helper_from_policy_before_fallback() {
        let dir = std::env::temp_dir().join(format!("chanoma-find-helper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let actions = dir.join("actions");
        let bin = dir.join("libexec");
        std::fs::create_dir_all(&actions).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let helper = bin.join(HELPER);
        std::fs::write(&helper, "#!/bin/sh\n").unwrap();

        assert!(find_helper_in(&[actions.as_path()], POLICY, ACTION, None, "missing").is_err());
        assert_eq!(
            find_helper_in(&[actions.as_path()], POLICY, ACTION, Some(&helper), "missing").unwrap(),
            helper.canonicalize().unwrap()
        );

        let helper2 = bin.join("from-policy");
        std::fs::write(&helper2, "#!/bin/sh\n").unwrap();
        std::fs::write(
            actions.join(POLICY),
            format!(
                r#"<policyconfig>
  <action id="{ACTION}">
    <annotate key="org.freedesktop.policykit.exec.path">{}</annotate>
  </action>
</policyconfig>"#,
                helper2.display()
            ),
        )
        .unwrap();
        assert_eq!(find_helper_in(&[actions.as_path()], POLICY, ACTION, Some(&helper), "missing").unwrap(), helper2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn classifies_only_exact_pkexec_authorization_failures() {
        let err = |code, stdout: &str, stderr: Option<&str>| nix::Error::CommandFailed {
            message: "failed".into(),
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.map(str::to_owned),
        };
        assert_eq!(
            authorization_failure(&err(
                127,
                "",
                Some("Error executing command as another user: No authentication agent found.\n")
            )),
            Some(AuthorizationFailure::Unavailable)
        );
        assert_eq!(
            authorization_failure(&err(126, "", Some("Error executing command as another user: Request dismissed\n"))),
            Some(AuthorizationFailure::Cancelled)
        );
        assert_eq!(
            authorization_failure(&err(
                127,
                "",
                Some("Error executing command as another user: Not authorized\n\nThis incident has been reported.\n")
            )),
            Some(AuthorizationFailure::Denied)
        );
        // Non-empty stdout or build output must never be misclassified.
        assert_eq!(
            authorization_failure(&err(
                127,
                "{}",
                Some("Error executing command as another user: No authentication agent found.\n")
            )),
            None
        );
        assert_eq!(authorization_failure(&err(127, "", Some("error: builder failed\n"))), None);
    }

    #[test]
    fn summarizes_flake_movements_accurately() {
        let input = Input {
            name: "sekka".into(),
            original: None,
            locked: Some(Locked {
                kind: "git".into(),
                rev: Some("aaaa".into()),
                last_modified: Some(100),
                ..Locked::default()
            }),
            follows: None,
            follows_inputs: Vec::new(),
        };
        let mut answers = BTreeMap::new();
        answers.insert(
            "sekka".into(),
            Ok(yupdates::Release { rev: Some("bbbb".into()), last_modified: Some(200), ..Default::default() }),
        );
        let summary = summarize_flake_answers(std::slice::from_ref(&input), answers, 1000, "sekka", true).unwrap();
        assert_eq!(summary.available, 1);
        assert_eq!(summary.updated_names, vec!["Sekka"]);

        let mut same = BTreeMap::new();
        same.insert(
            "sekka".into(),
            Ok(yupdates::Release { rev: Some("aaaa".into()), last_modified: Some(100), ..Default::default() }),
        );
        let current = summarize_flake_answers(&[input], same, 1000, "sekka", true).unwrap();
        assert_eq!(current.available, 0);
        assert!(current.updated_names.is_empty());
    }
}
