// SPDX-License-Identifier: MIT OR Apache-2.0
//! Packages a user installed for themselves with `nix profile`.
//!
//! The profile's current generation has a `manifest.json` listing each
//! package: the flake it came from, the attribute in it, and its store
//! paths. Versions 2 (a list) and 3 (named entries) are both read.
//!
//! Because NixOS places a user's profile (`~/.nix-profile`) ahead of
//! `/run/current-system/sw` on `PATH`, `XDG_DATA_DIRS`, and systemd user unit
//! search paths, active entries in a user profile can shadow updated system
//! commands, desktop launchers, or user services. [`inspect`] detects those
//! overrides against the running system profile.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use yukimi_store::StorePath;

use crate::generations::{self, Generation};

/// The running system's software profile, where system commands, desktop
/// entries and systemd user units are linked.
pub const SYSTEM_SW: &str = "/run/current-system/sw";

/// What kind of file in a user profile shadows the running system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShadowKind {
    /// A program in `bin/`, taking precedence on `PATH`.
    Command,
    /// A desktop launcher in `share/applications/`, taking precedence in `XDG_DATA_DIRS`.
    Application,
    /// A systemd user unit, taking precedence over `/run/current-system/sw` units.
    UserService,
}

impl ShadowKind {
    pub fn label(self) -> &'static str {
        match self {
            ShadowKind::Command => "Command",
            ShadowKind::Application => "Desktop entry",
            ShadowKind::UserService => "User service",
        }
    }
}

/// An active file in a user-profile package that overrides a different build
/// in `/run/current-system/sw`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub kind: ShadowKind,
    /// File name (e.g. `aizome-settei`, `discord`, `org.aizome.Settei.desktop`).
    pub name: String,
    /// Resolved target inside the user-profile package.
    pub user_target: PathBuf,
    /// Resolved target inside the system profile.
    pub system_target: PathBuf,
}

/// How a user-profile package was installed, which determines whether
/// `nix profile upgrade` can move it to newer builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Installed from an unlocked flake reference (`flake:nixpkgs`,
    /// `github:owner/repo`, a local flake directory): `nix profile upgrade`
    /// fetches newer builds.
    Flake,
    /// Installed from a locked flake reference or Nix store snapshot
    /// (`path:/nix/store/…`, a pinned commit): stays at that revision.
    PinnedFlake,
    /// Installed directly from a Nix store path (no flake URL or attribute):
    /// never updates with the system or `nix profile upgrade`.
    StorePath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// The name `nix profile remove` and `nix profile upgrade` take.
    pub name: String,
    /// The attribute it was installed from, such as
    /// `legacyPackages.x86_64-linux.htop`.
    pub attr_path: Option<String>,
    /// The flake it was installed from, as written: `flake:nixpkgs`, `github:…`, `path:…`.
    pub original_url: Option<String>,
    /// The locked flake URL recorded in `manifest.json`, when installed from a flake.
    pub url: Option<String>,
    /// The profile priority recorded in `manifest.json` (Nix defaults to 5).
    pub priority: Option<u32>,
    pub store_paths: Vec<StorePath>,
    pub active: bool,
    /// Executable names exposed under `bin/`.
    pub commands: Vec<String>,
    /// Desktop entry filenames exposed under `share/applications/*.desktop`.
    pub applications: Vec<String>,
    /// Active files in this package that override different builds in `/run/current-system/sw`.
    pub shadows: Vec<Shadow>,
}

impl Element {
    /// The package's attribute in Nixpkgs, without the
    /// `legacyPackages.<system>.` in front.
    pub fn package_attr(&self) -> Option<&str> {
        let attr = self.attr_path.as_deref()?;
        Some(
            attr.strip_prefix("legacyPackages.")
                .or_else(|| attr.strip_prefix("packages."))
                .and_then(|rest| rest.split_once('.').map(|(_, a)| a))
                .unwrap_or(attr),
        )
    }

    /// The package's human-facing name: its Nixpkgs attribute if known, else
    /// its profile entry name.
    pub fn display_name(&self) -> &str {
        self.package_attr().unwrap_or(&self.name)
    }

    /// The first non-empty version parsed from its store paths, if any.
    pub fn version(&self) -> &str {
        self.store_paths.iter().map(|p| p.version()).find(|v| !v.is_empty()).unwrap_or("")
    }

    /// How this element was installed: mutable flake, locked flake/snapshot,
    /// or raw store path.
    pub fn origin(&self) -> Origin {
        match self.original_url.as_deref() {
            None => Origin::StorePath,
            Some(url) if is_locked_flake_url(url) => Origin::PinnedFlake,
            Some(_) => Origin::Flake,
        }
    }

    /// Whether `nix profile upgrade <name>` can fetch a newer build for this
    /// entry.
    pub fn can_upgrade(&self) -> bool {
        self.active && self.origin() == Origin::Flake
    }

    /// Whether any active file in this entry overrides a different build in
    /// `/run/current-system/sw`.
    pub fn shadows_system(&self) -> bool {
        !self.shadows.is_empty()
    }

    /// If this element was installed from a `path:/nix/store/…` snapshot
    /// (as Yukimi's "Install for Me" does), that store path.
    pub fn pinned_store_url(&self) -> Option<&str> {
        let url = self.original_url.as_deref()?;
        let path = url.strip_prefix("path:").unwrap_or(url);
        path.starts_with("/nix/store/").then_some(path)
    }

    /// Whether this element was installed from a `path:/nix/store/…` Nixpkgs
    /// snapshot that differs from the running system's current Nixpkgs.
    pub fn from_older_nixpkgs(&self, current_nixpkgs: Option<&str>) -> bool {
        self.active
            && self.package_attr().is_some()
            && self.pinned_store_url().zip(current_nixpkgs).is_some_and(|(old, current)| old != current)
    }
}

/// What was found in the current user's Nix profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserProfile {
    /// The profile link (`~/.local/state/nix/profiles/profile` or `~/.nix-profile`).
    pub path: Option<PathBuf>,
    /// Packages in its current `manifest.json`, enriched with exposed commands
    /// and system shadows.
    pub elements: Vec<Element>,
    /// Kept generations of the user profile, oldest first.
    pub generations: Vec<Generation>,
}

impl UserProfile {
    /// The currently active generation of the user profile.
    pub fn current_generation(&self) -> Option<&Generation> {
        self.generations.iter().find(|g| g.current).or_else(|| self.generations.last())
    }

    /// The generation `nix profile rollback` switches to: the newest
    /// generation numbered below the current one.
    pub fn previous_generation(&self) -> Option<&Generation> {
        let current = self.current_generation()?.number;
        self.generations.iter().rev().find(|g| g.number < current)
    }

    /// Whether `nix profile rollback` has an earlier generation to switch to.
    pub fn can_rollback(&self) -> bool {
        self.previous_generation().is_some()
    }

    /// How many non-current generations are kept in the profile history.
    pub fn old_generations(&self) -> usize {
        self.generations.iter().filter(|g| !g.current).count()
    }
}

/// Format a profile path with `~` when it lies under `$HOME`.
pub fn display_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() { "~".to_owned() } else { format!("~/{}", rest.display()) };
    }
    path.display().to_string()
}

fn is_locked_flake_url(url: &str) -> bool {
    if url.starts_with("path:/nix/store/") || url.starts_with("/nix/store/") {
        return true;
    }
    if url.starts_with("https://api.flakehub.com/f/pinned/") {
        return true;
    }
    if let Some((_, query)) = url.split_once('?')
        && query.split('&').any(|pair| {
            let key = pair.split_once('=').map_or(pair, |(k, _)| k);
            matches!(key, "rev" | "narHash")
        })
    {
        return true;
    }
    // `github:owner/repo/<40-hex-rev>` (and gitlab / sourcehut equivalents).
    let without_query = url.split_once('?').map_or(url, |(base, _)| base);
    if let Some(rest) = without_query
        .strip_prefix("github:")
        .or_else(|| without_query.strip_prefix("gitlab:"))
        .or_else(|| without_query.strip_prefix("sourcehut:"))
    {
        let mut parts = rest.split('/');
        let (_owner, _repo, third) = (parts.next(), parts.next(), parts.next());
        if let Some(rev) = third
            && parts.next().is_none()
            && rev.len() == 40
            && rev.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return true;
        }
    }
    false
}

#[derive(Deserialize)]
struct Manifest {
    version: u32,
    elements: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawElement {
    #[serde(default = "yes")]
    active: bool,
    attr_path: Option<String>,
    original_url: Option<String>,
    url: Option<String>,
    priority: Option<u32>,
    #[serde(default)]
    store_paths: Vec<String>,
}

fn yes() -> bool {
    true
}

/// Parse a `manifest.json`.
pub fn parse(text: &str) -> Option<Vec<Element>> {
    let manifest: Manifest = serde_json::from_str(text).ok()?;
    let named: Vec<(String, RawElement)> = match manifest.version {
        3 => serde_json::from_value::<std::collections::BTreeMap<String, RawElement>>(manifest.elements)
            .ok()?
            .into_iter()
            .collect(),
        2 => serde_json::from_value::<Vec<RawElement>>(manifest.elements)
            .ok()?
            .into_iter()
            .enumerate()
            .map(|(i, e)| (i.to_string(), e))
            .collect(),
        _ => return None,
    };
    Some(
        named
            .into_iter()
            .map(|(name, raw)| {
                let store_paths: Vec<StorePath> = raw.store_paths.iter().filter_map(|p| StorePath::parse(p)).collect();
                // Version 2 has no names: use the package's.
                let name = if manifest.version == 2 {
                    store_paths.first().map(|p| p.name().to_owned()).unwrap_or(name)
                } else {
                    name
                };
                Element {
                    name,
                    attr_path: raw.attr_path,
                    original_url: raw.original_url,
                    url: raw.url,
                    priority: raw.priority,
                    store_paths,
                    active: raw.active,
                    commands: Vec::new(),
                    applications: Vec::new(),
                    shadows: Vec::new(),
                }
            })
            .collect(),
    )
}

/// Inspect each element's store paths on disk to collect its exposed commands
/// and desktop entries, and detect any active files overriding a different
/// build in `system_sw` (`/run/current-system/sw`).
pub fn enrich(elements: &mut [Element], system_sw: &Path) {
    enrich_in(elements, Path::new(yukimi_store::STORE_DIR), system_sw);
}

/// [`enrich`], reading store paths from `store_dir` instead of `/nix/store`.
pub fn enrich_in(elements: &mut [Element], store_dir: &Path, system_sw: &Path) {
    let sys_bin = system_sw.join("bin");
    let sys_apps = system_sw.join("share/applications");
    let sys_unit_dirs = [
        system_sw.join("etc/xdg/systemd/user"),
        system_sw.join("share/systemd/user"),
        system_sw.join("lib/systemd/user"),
    ];

    for element in elements {
        let mut commands = BTreeSet::new();
        let mut applications = BTreeSet::new();
        let mut shadows: Vec<Shadow> = Vec::new();
        let mut seen_shadows: BTreeSet<(ShadowKind, String)> = BTreeSet::new();

        for sp in &element.store_paths {
            let rel_store = sp
                .as_str()
                .strip_prefix(yukimi_store::STORE_DIR)
                .and_then(|s| s.strip_prefix('/'))
                .unwrap_or(sp.as_str());
            let root = store_dir.join(rel_store);

            // 1. Commands in bin/
            if let Ok(entries) = std::fs::read_dir(root.join("bin")) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    commands.insert(name.clone());
                    if element.active {
                        let sys_path = sys_bin.join(&name);
                        if let Some(shadow) = check_shadow(ShadowKind::Command, &name, &path, &sys_path)
                            && seen_shadows.insert((shadow.kind, shadow.name.clone()))
                        {
                            shadows.push(shadow);
                        }
                    }
                }
            }

            // 2. Desktop entries in share/applications/*.desktop
            if let Ok(entries) = std::fs::read_dir(root.join("share/applications")) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !name.ends_with(".desktop") {
                        continue;
                    }
                    applications.insert(name.clone());
                    if element.active {
                        let sys_path = sys_apps.join(&name);
                        if let Some(shadow) = check_shadow(ShadowKind::Application, &name, &path, &sys_path)
                            && seen_shadows.insert((shadow.kind, shadow.name.clone()))
                        {
                            shadows.push(shadow);
                        }
                    }
                }
            }

            // 3. Systemd user units in etc/xdg/systemd/user/ and share/systemd/user/
            if element.active {
                for rel in ["etc/xdg/systemd/user", "share/systemd/user"] {
                    let Ok(entries) = std::fs::read_dir(root.join(rel)) else { continue };
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if !path.is_file() {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().into_owned();
                        for sys_dir in &sys_unit_dirs {
                            let sys_path = sys_dir.join(&name);
                            if let Some(shadow) = check_shadow(ShadowKind::UserService, &name, &path, &sys_path) {
                                if seen_shadows.insert((shadow.kind, shadow.name.clone())) {
                                    shadows.push(shadow);
                                }
                                break;
                            }
                        }
                    }
                }
            }
        }

        shadows.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
        element.commands = commands.into_iter().collect();
        element.applications = applications.into_iter().collect();
        element.shadows = shadows;
    }
}

fn check_shadow(kind: ShadowKind, name: &str, user_path: &Path, sys_path: &Path) -> Option<Shadow> {
    if std::fs::symlink_metadata(sys_path).is_err() {
        return None;
    }
    let user_target = resolve(user_path);
    let system_target = resolve(sys_path);
    (user_target != system_target).then(|| Shadow { kind, name: name.to_owned(), user_target, system_target })
}

fn resolve(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).or_else(|_| std::fs::read_link(path)).unwrap_or_else(|_| path.to_path_buf())
}

/// Follow an alias link such as `~/.nix-profile -> ~/.local/state/nix/profiles/profile`
/// to the profile link that lives beside its `<name>-<n>-link` generations.
fn generation_profile_link(profile: &Path) -> PathBuf {
    if let Ok(target) = std::fs::read_link(profile) {
        let resolved = if target.is_absolute() {
            target
        } else {
            profile.parent().map_or_else(|| target.clone(), |p| p.join(&target))
        };
        let is_gen_link = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .zip(profile.file_name().and_then(|n| n.to_str()))
            .is_some_and(|(t, name)| generations::generation_number(t, name).is_some());
        if !is_gen_link && std::fs::symlink_metadata(&resolved).is_ok() {
            return resolved;
        }
    }
    profile.to_path_buf()
}

/// The current user's profile link: `~/.local/state/nix/profiles/profile`,
/// or the older `~/.nix-profile`.
pub fn user_profile() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let state =
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| Path::new(&home).join(".local/state"));
    [state.join("nix/profiles/profile"), Path::new(&home).join(".nix-profile")]
        .into_iter()
        .find(|p| std::fs::symlink_metadata(p).is_ok())
}

/// Inspect a user profile at `profile` against `system_sw`.
pub fn inspect_in(profile: Option<&Path>, system_sw: &Path) -> UserProfile {
    let Some(path) = profile else {
        return UserProfile::default();
    };
    let mut elements =
        std::fs::read_to_string(path.join("manifest.json")).ok().and_then(|text| parse(&text)).unwrap_or_default();
    enrich(&mut elements, system_sw);
    let gen_link = generation_profile_link(path);
    let generations = generations::list(&gen_link, None);
    UserProfile { path: Some(path.to_path_buf()), elements, generations }
}

/// Inspect the current user's Nix profile against `/run/current-system/sw`.
pub fn inspect() -> UserProfile {
    inspect_in(user_profile().as_deref(), Path::new(SYSTEM_SW))
}

/// The packages in the current user's profile, enriched with exposed commands
/// and system overrides.
pub fn user_elements() -> Vec<Element> {
    inspect().elements
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const H: &str = "0123456789abcdfghijklmnpqrsvwxyz";
    const H2: &str = "zyxwvsrqpnmlkjihgfdcba9876543210";

    #[test]
    fn version_three() {
        let text = format!(
            r#"{{"version":3,"elements":{{"htop":{{"active":true,"attrPath":"legacyPackages.x86_64-linux.htop",
            "originalUrl":"flake:nixpkgs","outputs":null,"priority":5,"storePaths":["/nix/store/{H}-htop-3.4.1"],
            "url":"github:NixOS/nixpkgs/abc"}}}}}}"#
        );
        let elements = parse(&text).unwrap();
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].name, "htop");
        assert_eq!(elements[0].package_attr(), Some("htop"));
        assert_eq!(elements[0].display_name(), "htop");
        assert_eq!(elements[0].version(), "3.4.1");
        assert_eq!(elements[0].priority, Some(5));
        assert_eq!(elements[0].url.as_deref(), Some("github:NixOS/nixpkgs/abc"));
        assert_eq!(elements[0].origin(), Origin::Flake);
        assert!(elements[0].can_upgrade());
    }

    #[test]
    fn version_two() {
        let text = format!(
            r#"{{"version":2,"elements":[{{"active":true,"attrPath":"legacyPackages.x86_64-linux.ripgrep",
            "originalUrl":"flake:nixpkgs","storePaths":["/nix/store/{H}-ripgrep-14.1.1"]}}]}}"#
        );
        let elements = parse(&text).unwrap();
        assert_eq!(elements[0].name, "ripgrep");
        assert!(parse(r#"{"version":9,"elements":[]}"#).is_none());
    }

    #[test]
    fn origin_and_older_nixpkgs_classification() {
        let make = |original_url: Option<&str>, attr_path: Option<&str>| Element {
            name: "pkg".into(),
            attr_path: attr_path.map(str::to_owned),
            original_url: original_url.map(str::to_owned),
            url: None,
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{H}-pkg-1.0")).unwrap()],
            active: true,
            commands: Vec::new(),
            applications: Vec::new(),
            shadows: Vec::new(),
        };

        // Mutable flake refs can be upgraded.
        for url in ["flake:nixpkgs", "github:NixOS/nixpkgs", "github:NixOS/nixpkgs/nixos-unstable", "path:/home/u/repo"]
        {
            let e = make(Some(url), Some("legacyPackages.x86_64-linux.pkg"));
            assert_eq!(e.origin(), Origin::Flake, "{url}");
            assert!(e.can_upgrade(), "{url}");
        }

        // Pinned store snapshots and locked commit refs cannot be upgraded in place.
        let store_ref = format!("path:/nix/store/{H}-source");
        let commit_ref = "github:NixOS/nixpkgs/13d0c311e3ae923a00f734b43fd1d35b47d8943a";
        let rev_query = "git+https://example.org/repo?rev=abcdef";
        let flakehub = "https://api.flakehub.com/f/pinned/DeterminateSystems/nixpkgs-weekly/0.1/source.tar.gz";
        for url in [store_ref.as_str(), commit_ref, rev_query, flakehub] {
            let e = make(Some(url), Some("legacyPackages.x86_64-linux.pkg"));
            assert_eq!(e.origin(), Origin::PinnedFlake, "{url}");
            assert!(!e.can_upgrade(), "{url}");
        }

        // Store-snapshot Nixpkgs comparison.
        let snap = make(Some(&store_ref), Some("legacyPackages.x86_64-linux.pkg"));
        assert!(!snap.from_older_nixpkgs(Some(&format!("/nix/store/{H}-source"))));
        assert!(snap.from_older_nixpkgs(Some(&format!("/nix/store/{H2}-source"))));

        // Raw store path install (no originalUrl).
        let raw = make(None, None);
        assert_eq!(raw.origin(), Origin::StorePath);
        assert!(!raw.can_upgrade());
        assert!(!raw.from_older_nixpkgs(Some(&format!("/nix/store/{H2}-source"))));
    }

    #[test]
    fn enrich_detects_command_desktop_and_service_shadows() {
        let dir = std::env::temp_dir().join(format!("yukimi-profile-shadow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let user_pkg = dir.join(format!("store/{H}-aizome-koe-0.1.0"));
        let sys_pkg = dir.join(format!("store/{H2}-aizome-0.1.0"));
        let shared_pkg = dir.join(format!("store/{H}-shared-1.0"));
        let sys_sw = dir.join("current-system-sw");

        // User package files.
        std::fs::create_dir_all(user_pkg.join("bin")).unwrap();
        std::fs::create_dir_all(user_pkg.join("share/applications")).unwrap();
        std::fs::create_dir_all(user_pkg.join("share/systemd/user")).unwrap();
        std::fs::write(user_pkg.join("bin/aizome-koe"), "user").unwrap();
        std::fs::write(user_pkg.join("bin/only-user"), "user").unwrap();
        std::fs::write(user_pkg.join("share/applications/org.aizome.Koe.desktop"), "[Desktop Entry]\n").unwrap();
        std::fs::write(user_pkg.join("share/systemd/user/aizome-koe.service"), "[Unit]\n").unwrap();

        // System package files (different targets).
        std::fs::create_dir_all(sys_pkg.join("bin")).unwrap();
        std::fs::create_dir_all(sys_pkg.join("share/applications")).unwrap();
        std::fs::create_dir_all(sys_pkg.join("lib/systemd/user")).unwrap();
        std::fs::write(sys_pkg.join("bin/aizome-koe"), "system").unwrap();
        std::fs::write(sys_pkg.join("share/applications/org.aizome.Koe.desktop"), "[Desktop Entry]\n").unwrap();
        std::fs::write(sys_pkg.join("lib/systemd/user/aizome-koe.service"), "[Unit]\n").unwrap();

        // Identical target (not a shadow).
        std::fs::create_dir_all(shared_pkg.join("bin")).unwrap();
        std::fs::write(shared_pkg.join("bin/same"), "same").unwrap();

        // Link into system sw.
        std::fs::create_dir_all(sys_sw.join("bin")).unwrap();
        std::fs::create_dir_all(sys_sw.join("share/applications")).unwrap();
        std::fs::create_dir_all(sys_sw.join("lib/systemd/user")).unwrap();
        symlink(sys_pkg.join("bin/aizome-koe"), sys_sw.join("bin/aizome-koe")).unwrap();
        symlink(shared_pkg.join("bin/same"), sys_sw.join("bin/same")).unwrap();
        symlink(
            sys_pkg.join("share/applications/org.aizome.Koe.desktop"),
            sys_sw.join("share/applications/org.aizome.Koe.desktop"),
        )
        .unwrap();
        symlink(
            sys_pkg.join("lib/systemd/user/aizome-koe.service"),
            sys_sw.join("lib/systemd/user/aizome-koe.service"),
        )
        .unwrap();

        let make_el = |name: &str, store_name: &str, active: bool| Element {
            name: name.into(),
            attr_path: None,
            original_url: None,
            url: None,
            priority: Some(5),
            store_paths: vec![StorePath::parse(&format!("/nix/store/{store_name}")).unwrap()],
            active,
            commands: Vec::new(),
            applications: Vec::new(),
            shadows: Vec::new(),
        };

        let mut elements = vec![
            make_el("aizome-koe", &format!("{H}-aizome-koe-0.1.0"), true),
            make_el("inactive-koe", &format!("{H}-aizome-koe-0.1.0"), false),
            make_el("shared", &format!("{H}-shared-1.0"), true),
        ];
        enrich_in(&mut elements, &dir.join("store"), &sys_sw);

        // Active shadowing element finds all three kinds and excludes non-shadowed `only-user`.
        assert_eq!(elements[0].commands, vec!["aizome-koe", "only-user"]);
        assert_eq!(elements[0].applications, vec!["org.aizome.Koe.desktop"]);
        assert_eq!(elements[0].shadows.len(), 3);
        assert_eq!(elements[0].shadows[0].kind, ShadowKind::Command);
        assert_eq!(elements[0].shadows[0].name, "aizome-koe");
        assert_eq!(elements[0].shadows[1].kind, ShadowKind::Application);
        assert_eq!(elements[0].shadows[1].name, "org.aizome.Koe.desktop");
        assert_eq!(elements[0].shadows[2].kind, ShadowKind::UserService);
        assert_eq!(elements[0].shadows[2].name, "aizome-koe.service");

        // Inactive element lists its commands/apps, but does NOT claim to shadow the system.
        assert_eq!(elements[1].commands, vec!["aizome-koe", "only-user"]);
        assert!(elements[1].shadows.is_empty());

        // Identical canonical target is NOT flagged as a shadow.
        assert_eq!(elements[2].commands, vec!["same"]);
        assert!(elements[2].shadows.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inspect_in_follows_alias_symlink_for_generations() {
        let dir = std::env::temp_dir().join(format!("yukimi-profile-inspect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let profiles_dir = dir.join("state/nix/profiles");
        let gen1 = dir.join("gen1");
        let gen2 = dir.join("gen2");
        std::fs::create_dir_all(&profiles_dir).unwrap();
        std::fs::create_dir_all(&gen1).unwrap();
        std::fs::create_dir_all(&gen2).unwrap();
        let manifest = format!(
            r#"{{"version":3,"elements":{{"just":{{"active":true,"attrPath":"legacyPackages.x86_64-linux.just",
            "originalUrl":"flake:nixpkgs","priority":5,"storePaths":["/nix/store/{H}-just-1.58.0"]}}}}}}"#
        );
        std::fs::write(gen2.join("manifest.json"), manifest).unwrap();
        // Store-like symlink targets for generations::list.
        symlink(format!("/nix/store/{H}-profile"), profiles_dir.join("profile-1-link")).unwrap();
        symlink(format!("/nix/store/{H2}-profile"), profiles_dir.join("profile-2-link")).unwrap();
        // Point current profile symlink to gen2 for manifest reading when testing directly,
        // and test alias resolution separately.
        let alias_dir = dir.join("home");
        std::fs::create_dir_all(&alias_dir).unwrap();
        symlink("profile-2-link", profiles_dir.join("profile")).unwrap();
        symlink(profiles_dir.join("profile"), alias_dir.join(".nix-profile")).unwrap();

        // Alias `~/.nix-profile` resolves to `state/nix/profiles/profile` so generations are found.
        let resolved = generation_profile_link(&alias_dir.join(".nix-profile"));
        assert_eq!(resolved, profiles_dir.join("profile"));
        let gens = generations::list(&resolved, None);
        assert_eq!(gens.iter().map(|g| g.number).collect::<Vec<_>>(), vec![1, 2]);
        assert!(gens[1].current);

        let profile = UserProfile { path: Some(resolved), elements: Vec::new(), generations: gens };
        assert!(profile.can_rollback());
        assert_eq!(profile.current_generation().map(|g| g.number), Some(2));
        assert_eq!(profile.previous_generation().map(|g| g.number), Some(1));
        assert_eq!(profile.old_generations(), 1);

        // inspect_in on a readable generation dir parses manifest.json.
        let inspected = inspect_in(Some(&gen2), &dir.join("missing-sw"));
        assert_eq!(inspected.elements.len(), 1);
        assert_eq!(inspected.elements[0].name, "just");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
