// SPDX-License-Identifier: MIT OR Apache-2.0
//! The worker owns generation selection. Only the target generation's
//! installer knows when (and where) a physical install is required.

use super::{Failure, PROFILE, Result, command, commit, current_generation, generation_target, output, run};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

const CONTRACT: &str = "computer.sekka.boot.v1";
const RECOVERY: &str = "/nix/var/nix/gcroots/yukimi-recovery";
const EXPECTATION: &str = "SEKKA_GRUB_EXPECTATION";

#[derive(Clone, Debug)]
struct Provider {
    root: String,
    program: String,
}

fn parse_contract(spec: &Value) -> Result<Option<Provider>> {
    let invalid = || Failure("Invalid Sekka GRUB generation contract".into());
    let fields = spec.as_object().ok_or_else(invalid)?;
    if fields.keys().any(|key| key.starts_with("computer.sekka.boot.") && key != CONTRACT) {
        return Err(Failure("Unsupported Sekka GRUB generation contract version".into()));
    }
    let Some(contract) = fields.get(CONTRACT) else { return Ok(None) };
    match contract["mode"].as_str() {
        Some("native") => return Ok(None),
        Some("managed" | "legacy" | "specialisation") => (),
        _ => return Err(invalid()),
    }
    let root = contract["rootUuid"].as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
    let program = contract["program"].as_str().ok_or_else(invalid)?;
    let package = Path::new(program).strip_prefix("/nix/store").map_err(|_| invalid())?;
    if package.components().count() != 3
        || !package.ends_with("bin/sekka-grub")
        || !matches!(package.components().next(), Some(std::path::Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(Some(Provider { root: root.to_owned(), program: program.to_owned() }))
}

fn provider(system: &Path) -> Result<Option<Provider>> {
    let path = system.join("boot.json");
    if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == ErrorKind::NotFound) {
        return Ok(None);
    }
    let parse = || parse_contract(&serde_json::from_slice(&fs::read(&path)?)?);
    parse().map_err(|e| Failure(format!("Cannot read GRUB contract in {}. {}", path.display(), e.0)))
}

// Positive evidence of a managed machine even after an external profile
// change. We never interpret the installer's record as permission to write.
fn established() -> Result<bool> {
    if Path::new("/boot/grub/state.sekka-pending").try_exists()? {
        return Ok(true);
    }
    match fs::read("/boot/grub/state") {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).contains(r#""sekka""#)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn choose(host: &[Option<Provider>], established: bool, target: Option<Provider>) -> Result<Option<Provider>> {
    let Some(target) = target else {
        if established || host.iter().any(Option::is_some) {
            return Err(Failure(
                concat!(
                    "Cannot persistently select a generation without a managed GRUB contract. ",
                    "For an earlier generation, use the boot menu. If it is missing, increase ",
                    "boot.loader.grub.configurationLimit in the current managed configuration, ",
                    "rebuild and verify the entry before restarting."
                )
                .into(),
            ));
        }
        return Ok(None);
    };
    if host.iter().flatten().any(|p| !p.root.eq_ignore_ascii_case(&target.root)) {
        return Err(Failure("The target GRUB contract identifies a different root filesystem".into()));
    }
    Ok(Some(target))
}

fn expectation(plan: &Value, refresh: bool) -> Result<String> {
    match plan["action"].as_str() {
        Some("install") if refresh => {
            return Err(Failure(
                "Cannot refresh the boot menu until the selected generation's GRUB installation has been repaired"
                    .into(),
            ));
        }
        Some("menu" | "install") => (),
        _ => return Err(Failure("Unrecognized GRUB activation plan".into())),
    }
    plan["expectation"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        .map(str::to_owned)
        .ok_or_else(|| Failure("The GRUB plan has no valid activation identity".into()))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Systems {
    pub selected: u32,
    pub profile: PathBuf,
    pub active: PathBuf,
    pub booted: Option<PathBuf>,
}

pub fn generation(number: u32) -> Result<PathBuf> {
    let link = PathBuf::from(format!("{PROFILE}-{number}-link"));
    let target = generation_target(&link).ok_or_else(|| Failure(format!("There is no generation {number}")))?;
    if fs::canonicalize(link)? != target {
        return Err(Failure(format!("Generation {number} does not point directly to a system build")));
    }
    Ok(target)
}

impl Systems {
    pub fn read() -> Result<Self> {
        let selected = current_generation().ok_or_else(|| Failure("Cannot identify the selected generation".into()))?;
        let profile = generation(selected)?;
        if fs::canonicalize(PROFILE)? != profile {
            return Err(Failure("The selected system generation changed".into()));
        }
        Ok(Self {
            selected,
            profile,
            active: fs::canonicalize("/run/current-system")?,
            // Containers can have no booted system. A dangling symlink
            // or any other read error is still a refusal.
            booted: match fs::symlink_metadata("/run/booted-system") {
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                _ => Some(fs::canonicalize("/run/booted-system")?),
            },
        })
    }

    pub fn begin_activation(&self, target: &Path, rollback: Option<u32>) -> Result<Operation> {
        self.begin(target, rollback, &BTreeMap::new())
    }

    pub fn begin_cleanup(&self, victims: &BTreeMap<u32, PathBuf>) -> Result<Operation> {
        if victims.is_empty() {
            return Err(Failure("No generations to remove".into()));
        }
        self.begin(&self.profile, None, victims)
    }

    /// A planner refusal or changed link still leaves all mutations cancellable.
    /// After commit the on-disk roots outlive errors, worker death and reboot.
    fn begin(&self, target: &Path, rollback: Option<u32>, victims: &BTreeMap<u32, PathBuf>) -> Result<Operation> {
        if target.parent() != Some(Path::new("/nix/store")) || fs::canonicalize(target)? != target {
            return Err(Failure("The requested system is not a canonical store path".into()));
        }
        let booted = self.booted.as_deref().map(provider).transpose()?.flatten();
        let host = [booted, provider(&self.active)?, provider(&self.profile)?];
        let managed = choose(&host, established()?, provider(target)?)?;
        let plan = if let Some(provider) = managed {
            let store = Some(Path::new("/nix/store"));
            if self.booted.as_deref().and_then(Path::parent) != store || self.active.parent() != store {
                return Err(Failure("Cannot verify the active and booted system store paths".into()));
            }
            let mut planner = command(&provider.program);
            planner.arg("plan");
            if rollback.is_none() && victims.is_empty() {
                planner.arg("--set");
            }
            planner.arg(target);
            let result = output(planner, "Planning GRUB activation")?;
            let token = expectation(&serde_json::from_str(&result)?, !victims.is_empty())?;
            Some((provider.program, token))
        } else {
            None
        };
        let operation = Operation {
            target: target.to_owned(),
            generation: if victims.is_empty() { rollback } else { Some(self.selected) },
            plan,
        };
        let ready = || {
            if Systems::read()? != *self
                || fs::canonicalize(target)? != target
                || matches!(rollback, Some(n) if generation(n)? != target)
            {
                return Err(Failure("The selected or requested system changed during planning".into()));
            }
            for (n, path) in victims {
                if generation(*n)? != *path {
                    return Err(Failure(format!("Generation {n} changed during planning")));
                }
            }
            commit()
        };
        // Even on native systems, staging or restoring saved choices can fail
        // after the profile moves. Keep the same recovery boundary for both.
        let receipt = Path::new(yukimi_system::completion::RECEIPT);
        operation.protect(Path::new(RECOVERY), self, victims, receipt, ready)?;
        Ok(operation)
    }
}

pub fn check_recovery() -> Result<()> {
    check_pending(Path::new(RECOVERY))
}

fn check_pending(dir: &Path) -> Result<()> {
    if dir.try_exists()? {
        return Err(Failure(format!(
            "An earlier Yukimi operation is incomplete. Review {RECOVERY}/operation.json and the protected generations. Reconcile the system profile, configuration, update receipt and boot menu before removing {RECOVERY}."
        )));
    }
    Ok(())
}

pub struct Operation {
    target: PathBuf,
    generation: Option<u32>,
    plan: Option<(String, String)>,
}

impl Operation {
    fn protect(
        &self,
        dir: &Path,
        systems: &Systems,
        victims: &BTreeMap<u32, PathBuf>,
        receipt: &Path,
        ready: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
        let prepare = || -> Result<()> {
            symlink(&systems.profile, dir.join("previous"))?;
            symlink(&systems.active, dir.join("active"))?;
            if let Some(booted) = &systems.booted {
                symlink(booted, dir.join("booted"))?;
            }
            symlink(&self.target, dir.join("proposed"))?;
            for (number, target) in victims {
                symlink(target, dir.join(format!("generation-{number}")))?;
            }
            if receipt.try_exists()? {
                let saved = dir.join("previous-update.json");
                fs::copy(receipt, &saved)?;
                File::open(saved)?.sync_all()?;
            }
            let mut journal = File::create(dir.join("operation.json"))?;
            journal.write_all(&serde_json::to_vec_pretty(&json!({
                "previousGeneration": systems.selected,
                "previous": systems.profile, "active": systems.active, "booted": systems.booted,
                "proposed": self.target, "proposedGeneration": self.generation, "delete": victims,
            }))?)?;
            journal.sync_all()?;
            File::open(dir)?.sync_all()?;
            File::open(dir.parent().unwrap())?.sync_all()?;
            ready()
        };
        if let Err(e) = prepare() {
            fs::remove_dir_all(dir)?;
            return Err(e);
        }
        Ok(())
    }

    pub fn verify_selection(&self) -> Result<u32> {
        let selected = Systems::read()?;
        if selected.profile != self.target || self.generation.is_some_and(|n| n != selected.selected) {
            return Err(Failure("The selected generation no longer matches the planned system".into()));
        }
        Ok(selected.selected)
    }

    /// Bind the generation number assigned by nix-env --set before staging its snapshot.
    pub fn bind_selection(&mut self) -> Result<u32> {
        let generation = self.verify_selection()?;
        self.generation = Some(generation);
        Ok(generation)
    }

    pub fn switch(&self, mode: &str) -> Result<()> {
        self.verify_selection()?;
        let mut c = command(self.target.join("bin/switch-to-configuration"));
        c.arg(mode);
        if let Some((_, token)) = &self.plan {
            c.env(EXPECTATION, token);
        }
        run(c, "Switching to the new system")?;
        self.verify_selection()?;
        Ok(())
    }

    pub fn refresh(&self) -> Result<()> {
        let Some((program, token)) = &self.plan else { return self.switch("boot") };
        self.verify_selection()?;
        let mut c = command(program);
        c.env(EXPECTATION, token).arg("refresh-menu").arg(&self.target);
        run(c, "Refreshing the GRUB boot menu")?;
        self.verify_selection()?;
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        fs::remove_dir_all(RECOVERY)?;
        File::open(Path::new(RECOVERY).parent().unwrap())?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cancellation_removes_temporary_roots_but_interruption_preserves_recovery() {
        let dir = std::env::temp_dir().join(format!("yukimi-recovery-{}", std::process::id()));
        let systems = Systems {
            selected: 5,
            profile: "/nix/store/previous".into(),
            active: "/nix/store/active".into(),
            booted: Some("/nix/store/booted".into()),
        };
        let victims = BTreeMap::from([(3, PathBuf::from("/nix/store/old"))]);
        let operation = Operation {
            target: systems.profile.clone(),
            generation: Some(5),
            plan: Some(("sekka-grub".into(), "a".repeat(64))),
        };
        let receipt = dir.with_extension("json");
        fs::write(&receipt, b"previous receipt").unwrap();
        let expected = || {
            assert_eq!(fs::read(dir.join("previous-update.json")).unwrap(), b"previous receipt");
            assert_eq!(fs::read_link(dir.join("previous")).unwrap(), systems.profile);
            assert_eq!(fs::read_link(dir.join("generation-3")).unwrap(), victims[&3]);
            let json: Value = serde_json::from_slice(&fs::read(dir.join("operation.json")).unwrap()).unwrap();
            assert_eq!(json["previousGeneration"], 5);
            assert_eq!(json["delete"]["3"], "/nix/store/old");
        };
        check_pending(&dir).unwrap();
        operation
            .protect(&dir, &systems, &victims, &receipt, || {
                expected();
                Err(Failure("cancel".into()))
            })
            .unwrap_err();
        check_pending(&dir).unwrap();
        operation.protect(&dir, &systems, &victims, &receipt, || Ok(())).unwrap();
        drop(operation);
        check_pending(&dir).unwrap_err();
        expected();
        fs::remove_dir_all(dir).unwrap();
        fs::remove_file(receipt).unwrap();
    }

    fn provider(mode: &str, root: &str) -> Provider {
        parse_contract(&json!({
            "computer.sekka.boot.v1": {
                "mode": mode, "rootUuid": root, "program": "/nix/store/example/bin/sekka-grub"
            }
        }))
        .unwrap()
        .unwrap()
    }

    #[test]
    fn old_or_native_generations_are_only_eligible_on_independent_machines() {
        let native = parse_contract(&json!({"computer.sekka.boot.v1": {"mode":"native"}})).unwrap();
        let old = parse_contract(&json!({"org.nixos.bootspec.v1": {}})).unwrap();
        assert!(choose(&[None], false, native.clone()).unwrap().is_none());
        assert!(choose(std::slice::from_ref(&native), false, old.clone()).unwrap().is_none());
        for target in [old, native] {
            for host in 0..3 {
                let mut systems = [None, None, None];
                systems[host] = Some(provider("managed", "a"));
                assert!(choose(&systems, false, target.clone()).unwrap_err().0.contains("boot menu"));
            }
            assert!(choose(&[None], true, target).is_err());
        }
    }

    #[test]
    fn migration_and_rollback_need_a_compatible_provider() {
        let managed = Some(provider("managed", "a"));
        let legacy = Some(provider("legacy", "a"));
        assert!(choose(&[None], false, legacy.clone()).unwrap().is_some());
        assert!(choose(std::slice::from_ref(&managed), true, legacy.clone()).unwrap().is_some());
        assert!(choose(&[legacy], true, managed.clone()).unwrap().is_some());
        assert!(choose(&[managed], false, Some(provider("managed", "b"))).is_err());
    }

    #[test]
    fn dangling_or_malformed_bootspec_is_not_a_pre_contract_system() {
        let dir = std::env::temp_dir().join(format!("yukimi-bootspec-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert!(super::provider(&dir).unwrap().is_none());
        symlink("missing", dir.join("boot.json")).unwrap();
        assert!(super::provider(&dir).is_err());
        fs::write(dir.join("missing"), b"{").unwrap();
        assert!(super::provider(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unsupported_or_incomplete_metadata_never_falls_back_to_native() {
        for bad in [
            json!({"computer.sekka.boot.v2": {"mode":"native"}}),
            json!({"computer.sekka.boot.v1": null}),
            json!({"computer.sekka.boot.v1": {"mode":"other"}}),
            json!({"computer.sekka.boot.v1": {"mode":"managed","rootUuid":"a"}}),
        ] {
            assert!(parse_contract(&bad).is_err());
        }
        for path in ["/tmp/bin/sekka-grub", "/nix/store/foo/bin/other", "/nix/store/../bin/sekka-grub", "sekka-grub"] {
            assert!(
                parse_contract(&json!({"computer.sekka.boot.v1": {
                    "mode":"legacy","rootUuid":"a","program":path
                }}))
                .is_err()
            );
        }
    }

    #[test]
    fn only_a_bound_menu_decision_can_precede_deletion() {
        let token = "a".repeat(64);
        let install = json!({"action":"install","expectation":token});
        assert!(expectation(&install, true).is_err());
        assert_eq!(expectation(&install, false).unwrap(), token);
        assert_eq!(expectation(&json!({"action":"menu","expectation":token}), true).unwrap(), token);
        for bad in [
            json!({"action":"other","expectation":token}),
            json!({"action":"menu"}),
            json!({"action":"menu","expectation":""}),
        ] {
            assert!(expectation(&bad, false).is_err());
        }
    }
}
