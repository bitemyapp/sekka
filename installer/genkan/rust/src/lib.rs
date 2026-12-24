// SPDX-License-Identifier: GPL-3.0-or-later
// Unsafe code lives in `sys` and NetworkManager's FFI (`wifi::nm`) only; the
// helper's Nix check fails if any other module allows it.
#![deny(unsafe_code)]
// Programs start only in `process` (clippy.toml); the same check fails if
// anything else allows the ban.
#![deny(clippy::disallowed_methods)]
pub mod applications;
pub mod config;
pub mod desktop;
pub mod storage;
mod sys;
pub use storage::{disk, encryption, filesystem};
pub mod github;
pub mod graphics;
pub mod install;
pub mod memory;
pub mod nixlog;
pub mod plan;
pub mod power;
pub mod precache;
pub mod process;
pub mod session;
pub use filesystem::Filesystem;
pub use plan::{ConfirmedInstall, Hostname, InstallPlan, RawRequest, Username};
pub mod timezone;
pub mod wifi;
#[cfg(feature = "zonemap")]
pub mod zonemap;
pub use desktop::Desktop;
#[cfg(test)]
mod plan_tests;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, os::unix::fs::MetadataExt, path::Path};

pub const SETTINGS: &str = "/etc/calamares-nixos/settings.json";
fn enabled() -> bool {
    true
}
/// Hardware-friendly GUI default; the review page and request retain an opt-out.
pub const DEFAULT_ALLOW_UNFREE: bool = true;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub template_dir: String,
    pub zoneinfo: String,
    pub state_version: String,
    pub kernel: Kernel,
    // Set only by a root-owned VM test configuration, never by the UI request.
    #[serde(default)]
    pub test_diagnostics: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kernel {
    Lts,
    Latest,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Firmware {
    Uefi,
    Bios,
}
impl Firmware {
    pub fn current() -> Self {
        if Path::new("/sys/firmware/efi").exists() {
            Self::Uefi
        } else {
            Self::Bios
        }
    }
}

pub const LOCALES: &[&str] = &[
    "en_US.UTF-8",
    "en_GB.UTF-8",
    "de_DE.UTF-8",
    "fr_FR.UTF-8",
    "es_ES.UTF-8",
    "it_IT.UTF-8",
    "ja_JP.UTF-8",
    "pt_BR.UTF-8",
];
pub const KEYBOARDS: &[&str] = &["us", "gb", "de", "fr", "es", "it", "jp", "br"];

/// What the installed system makes of the key just left of the space bar,
/// which the keyboard step asks the person to press: the modifier keys as
/// they are, or, where that key is Alt (most PC keyboards), Alt and Super
/// swapped to put ❖ there, under the thumb. Other keys there stay as they
/// are; Aizome's Settings has the other arrangements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuperKey {
    #[default]
    AsIs,
    SwapAlt,
}
impl SuperKey {
    pub const ALL: [Self; 2] = [Self::AsIs, Self::SwapAlt];
    /// Its XKB options, as Aizome's Settings writes the same arrangement.
    pub fn xkb_options(self) -> &'static str {
        match self {
            Self::AsIs => "",
            // Only the key the installer asked about. Swapping right Alt too
            // removes AltGr on layouts such as German and French.
            Self::SwapAlt => "altwin:swap_lalt_lwin",
        }
    }
    pub fn from_xkb_options(options: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|key| key.xkb_options() == options)
    }
}

fn trusted_component(path: &Path, uid: u32, mode: u32, directory: bool) -> bool {
    // Nix's store root is root:nixbld 1775 on the live image. The sticky
    // directory prevents builders from replacing root-owned store entries.
    // Every referenced entry below it is still checked for root ownership
    // and no group/other writes. Do not extend this exception to arbitrary
    // shared directories or to a store without the sticky bit.
    let store_root = path == Path::new("/nix/store") && directory && mode & 0o1777 == 0o1775;
    uid == 0 && (mode & 0o022 == 0 || store_root)
}

pub fn read_trusted(path: &Path) -> Result<Vec<u8>> {
    // All parents, including symlink targets, must be owned by root and not
    // writable by another user. NixOS /etc links into /nix/store are expected.
    let resolved = path.canonicalize()?;
    for p in path.ancestors().chain(resolved.ancestors()) {
        let m = fs::metadata(p)?;
        ensure!(
            fs::symlink_metadata(p)?.uid() == 0
                && trusted_component(p, m.uid(), m.mode(), m.is_dir()),
            "Untrusted installer configuration: {}",
            p.display()
        );
    }
    ensure!(
        fs::metadata(&resolved)?.is_file(),
        "Not a regular settings file"
    );
    ensure!(
        fs::metadata(&resolved)?.len() < 1024 * 1024,
        "Settings too large"
    );
    Ok(fs::read(resolved)?)
}

impl Settings {
    pub fn load() -> Result<Self> {
        let settings: Self = serde_json::from_slice(&read_trusted(Path::new(SETTINGS))?)?;
        ensure!(
            matches!(settings.state_version.as_str(), "26.05" | "26.11" | "27.05"),
            "Unsupported state version"
        );
        ensure!(
            Path::new(&settings.template_dir).is_absolute()
                && Path::new(&settings.zoneinfo).is_absolute(),
            "Settings paths must be absolute"
        );
        Ok(settings)
    }
}

#[cfg(test)]
mod trust_tests {
    use super::*;
    #[test]
    fn sticky_nix_store_is_the_only_shared_directory_exception() {
        assert!(trusted_component(Path::new("/nix/store"), 0, 0o41775, true));
        assert!(trusted_component(
            Path::new("/nix/store/root-owned-entry"),
            0,
            0o40755,
            true
        ));
        assert!(!trusted_component(
            Path::new("/nix/store"),
            0,
            0o40775,
            true
        ));
        assert!(!trusted_component(
            Path::new("/nix/store"),
            1000,
            0o41775,
            true
        ));
        assert!(!trusted_component(
            Path::new("/nix/store"),
            0,
            0o101775,
            false
        ));
        assert!(!trusted_component(Path::new("/tmp"), 0, 0o41777, true));
        assert!(!trusted_component(
            Path::new("/nix/store/writable-entry"),
            0,
            0o40775,
            true
        ));
    }
}
