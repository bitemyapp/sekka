// SPDX-License-Identifier: MIT OR Apache-2.0
//! Generations: every version of the system Nix keeps, so any of them can
//! be returned to.
//!
//! A profile (`/nix/var/nix/profiles/system`, or a user's packages) is a
//! symlink to its current generation, `system-42-link`, which points at a
//! build in the store. Each generation's link was made when it was built,
//! and the build says which NixOS release and kernel it holds.
use std::path::{Path, PathBuf};

use yukimi_store::StorePath;

/// NixOS gives each specialisation its own toplevel, but the parent
/// generation owns its menu entry and keeps it reachable by the collector.
pub fn includes(target: &Path, system: Option<&Path>) -> std::io::Result<bool> {
    let Some(system) = system else { return Ok(false) };
    if target == system {
        return Ok(true);
    }
    let children = match std::fs::read_dir(target.join("specialisation")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for child in children {
        if std::fs::read_link(child?.path())? == system {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The system profile.
pub const SYSTEM_PROFILE: &str = "/nix/var/nix/profiles/system";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    pub number: u32,
    pub link: PathBuf,
    /// The build this generation is.
    pub target: StorePath,
    /// When it was made, as Unix time.
    pub created: i64,
    /// For system generations: the NixOS release, such as `26.11.20261001.c59305b`.
    pub nixos_version: Option<String>,
    /// For system generations: the kernel version.
    pub kernel_version: Option<String>,
    /// The profile points at this one.
    pub current: bool,
    /// This generation is actually active, independently of the boot selection.
    pub active: bool,
    /// The machine started with this one.
    pub booted: bool,
}

impl Generation {
    /// Whether it may be deleted: not the one selected for the next start,
    /// the running one or the one the computer started with (the helper
    /// refuses those).
    pub fn deletable(&self) -> bool {
        !self.current && !self.active && !self.booted
    }
}

/// The generations of a profile, oldest first. `profile` is the profile's
/// symlink, such as `/nix/var/nix/profiles/system`; `booted` is the store
/// path the machine started with, if known.
pub fn list(profile: &Path, booted: Option<&str>) -> Vec<Generation> {
    let (Some(dir), Some(name)) = (profile.parent(), profile.file_name().and_then(|n| n.to_str())) else {
        return Vec::new();
    };
    let current = std::fs::read_link(profile)
        .ok()
        .and_then(|target| target.file_name().map(|n| n.to_string_lossy().into_owned()));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut generations: Vec<Generation> = entries
        .flatten()
        .filter_map(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            let number = generation_number(&file, name)?;
            let link = entry.path();
            let target = std::fs::read_link(&link).ok()?;
            let target = StorePath::parse(target.to_str()?)?;
            let created = std::fs::symlink_metadata(&link).map(|m| mtime(&m)).unwrap_or(0);
            let nixos_version = std::fs::read_to_string(Path::new(target.as_str()).join("nixos-version"))
                .ok()
                .map(|v| v.trim().to_owned());
            let kernel_version = std::fs::read_link(Path::new(target.as_str()).join("kernel"))
                .ok()
                .and_then(|k| StorePath::parse(k.to_str()?).map(|p| p.version().to_owned()))
                .filter(|v| !v.is_empty());
            Some(Generation {
                current: current.as_deref() == Some(file.as_str()),
                active: false,
                booted: includes(Path::new(target.as_str()), booted.map(Path::new)).unwrap_or(false),
                number,
                link,
                target,
                created,
                nixos_version,
                kernel_version,
            })
        })
        .collect();
    generations.sort_by_key(|g| g.number);
    generations
}

/// The system's generations, with the running and started ones marked.
pub fn system() -> Vec<Generation> {
    let booted = std::fs::read_link("/run/booted-system")
        .ok()
        .and_then(|p| p.to_str().and_then(StorePath::parse))
        .map(|p| p.as_str().to_owned());
    let active = std::fs::canonicalize("/run/current-system").ok();
    let mut generations = list(Path::new(SYSTEM_PROFILE), booted.as_deref());
    for g in &mut generations {
        g.active = includes(Path::new(g.target.as_str()), active.as_deref()).unwrap_or(false);
    }
    generations
}

/// `system-42-link` is generation 42 of `system`.
pub fn generation_number(file: &str, profile: &str) -> Option<u32> {
    file.strip_prefix(profile)?.strip_prefix('-')?.strip_suffix("-link")?.parse().ok()
}

/// Generations that Clean Up offers and the helper may delete. As with
/// `nix-env --delete-generations <n>d`, keep the highest-numbered generation
/// before the cutoff (Unix time) and every generation made since. Yukimi
/// also protects the selected, running and booted generations.
pub fn older_than(generations: &[Generation], cutoff: i64) -> Vec<u32> {
    let mut sorted: Vec<&Generation> = generations.iter().collect();
    sorted.sort_by_key(|g| std::cmp::Reverse(g.number));
    let Some(first) = sorted.iter().position(|g| g.created < cutoff) else {
        return Vec::new();
    };
    let mut numbers: Vec<u32> =
        sorted[first + 1..].iter().filter(|g| g.created < cutoff && g.deletable()).map(|g| g.number).collect();
    numbers.sort_unstable();
    numbers
}

fn mtime(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn numbers_from_link_names() {
        assert_eq!(generation_number("system-42-link", "system"), Some(42));
        assert_eq!(generation_number("profile-3-link", "profile"), Some(3));
        assert_eq!(generation_number("system", "system"), None);
        assert_eq!(generation_number("system-boot-link", "system"), None);
        assert_eq!(generation_number("system-1-link", "profile"), None);
    }

    #[test]
    fn clean_up_keeps_the_cutoff_and_protected_generations() {
        let h = "0123456789abcdfghijklmnpqrsvwxyz";
        let generation = |number: u32, created: i64, current: bool| Generation {
            number,
            link: PathBuf::from(format!("/nix/var/nix/profiles/system-{number}-link")),
            target: StorePath::parse(&format!("/nix/store/{h}-nixos-system-{number}")).unwrap(),
            created,
            nixos_version: None,
            kernel_version: None,
            current,
            active: current,
            booted: false,
        };
        let gens: Vec<Generation> =
            [(1, 10), (2, 20), (3, 30), (4, 40), (5, 50)].map(|(n, t)| generation(n, t, n == 5)).to_vec();
        // Before 35: 3 was in use then, so it stays; 1 and 2 go.
        assert_eq!(older_than(&gens, 35), vec![1, 2]);
        assert_eq!(older_than(&gens, 31), vec![1, 2]);
        assert_eq!(older_than(&gens, 30), vec![1]);
        assert!(older_than(&gens, 5).is_empty());
        // Everything is old: all but the newest.
        assert_eq!(older_than(&gens, 1000), vec![1, 2, 3, 4]);
        // The current one is never deleted, wherever it is.
        let mut back = gens.clone();
        back[4].current = false;
        back[1].current = true;
        assert_eq!(older_than(&back, 1000), vec![1, 3, 4]);
        // Yukimi also keeps the running and booted generations when
        // another generation has been chosen for the next start.
        let mut pending = gens.clone();
        pending[0].booted = true;
        pending[1].active = true;
        assert_eq!(older_than(&pending, 45), vec![3]);
        assert!(older_than(&pending, 35).is_empty());
        // A clock that was wrong: 2 made "after" the cutoff stays.
        let mut skewed = gens.clone();
        skewed[1].created = 100;
        assert_eq!(older_than(&skewed, 35), vec![1]);
    }

    #[test]
    fn generations_in_a_profile_directory() {
        let dir = std::env::temp_dir().join(format!("yukimi-gens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let h = "0123456789abcdfghijklmnpqrsvwxyz";
        symlink(format!("/nix/store/{h}-nixos-system-acer-26.11.1"), dir.join("system-1-link")).unwrap();
        symlink(format!("/nix/store/{h}-nixos-system-acer-26.11.2"), dir.join("system-2-link")).unwrap();
        symlink("system-2-link", dir.join("system")).unwrap();
        let booted = format!("/nix/store/{h}-nixos-system-acer-26.11.1");
        let gens = list(&dir.join("system"), Some(&booted));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(gens.iter().map(|g| g.number).collect::<Vec<_>>(), vec![1, 2]);
        assert!(gens[1].current && !gens[0].current);
        assert!(gens[0].booted && !gens[1].booted);
        assert_eq!(gens[1].target.version(), "26.11.2");
    }
}
