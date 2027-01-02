// SPDX-License-Identifier: MIT OR Apache-2.0
//! Preflight BIOS GRUB target verification before activating an existing
//! generation (such as rolling back to a pre-fix generation whose own
//! bootloader installer has no stale-disk guard).
use std::collections::BTreeSet;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use super::{Failure, Result, command};

/// Parsed fields of a NixOS `grub-config.xml` that decide whether
/// `install-grub.pl` will run `grub-install` on a BIOS disk.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GrubConfig {
    boot_path: String,
    devices: Vec<String>,
    efi_sys_mount_point: String,
    grub: String,
    grub_efi: String,
    extra_grub_install_args: Vec<String>,
}

impl GrubConfig {
    fn efi_target(&self) -> &'static str {
        match (!self.grub.is_empty(), !self.grub_efi.is_empty()) {
            (true, true) => "both",
            (true, false) => "no",
            (false, true) => "only",
            (false, false) => "neither",
        }
    }

    fn single_raw_bios_target(&self) -> Option<&str> {
        // Compare components without resolving symlinks or parent components.
        // Keep the original spelling for install-grub.pl's state comparison.
        if self.efi_target() != "no" || Path::new(&self.boot_path) != Path::new("/boot") {
            return None;
        }
        // install-grub.pl skips nodev only when installing. Keep the
        // original list for comparison with the recorded GRUB state.
        let mut targets = self.devices.iter().map(String::as_str).filter(|&device| device != "nodev");
        let target = targets.next()?;
        (targets.next().is_none() && is_raw_device(target)).then_some(target)
    }
}

/// Parsed `/boot/grub/state` matching `install-grub.pl`'s `readGrubState`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GrubState {
    efi: String,
    devices: BTreeSet<String>,
    efi_mount_point: String,
    grub: String,
    grub_efi: String,
    extra_grub_install_args: BTreeSet<String>,
}

fn is_raw_device(path: &str) -> bool {
    let path = Path::new(path);
    path.parent() == Some(Path::new("/dev")) && path.file_name().is_some()
}

/// What someone can do when GRUB's configured target is another disk.
#[derive(Clone, Copy, Debug)]
pub enum Remedy {
    /// The configuration can still change, so it can name the disk by ID.
    SetDevice,
    /// This generation is already built with the old name. Booting it from
    /// the menu runs no installer.
    BootMenu { generation: u32 },
}

impl Remedy {
    fn advice(self, target: &str, parent: &str) -> String {
        match self {
            // The XML has the merged list, so we can't name the option
            // that contributed the stale path. Adding another keeps both.
            Remedy::SetDevice => format!(
                "replace {target} in the existing boot.loader.grub setting (device, devices, or mirroredBoots) \
                 with the whole-disk /dev/disk/by-id path for /dev/{parent}. Do not add a second target. \
                 Rebuild before retrying."
            ),
            Remedy::BootMenu { generation } => format!(
                "choose generation {generation} from the boot menu if it is listed. \
                 If it is missing, check the GRUB disk target in the current configuration, \
                 raise the menu limit (configurationLimit) if needed, and run nixos-rebuild boot. \
                 Check /boot/grub/grub.cfg for the entry before restarting."
            ),
        }
    }
}

/// Verify that activating `target_system` will not write BIOS GRUB onto a
/// reassigned raw `/dev/<disk>` name for Genkan's UUID-pinned XFS root layout.
/// Menu-only updates (matching `/boot/grub/state`) are allowed even when the
/// recorded device name shifted. A refused disk ends with `remedy`'s advice.
pub fn preflight_system(target_system: &Path, remedy: Remedy) -> Result<()> {
    let forced = std::env::var_os("NIXOS_INSTALL_BOOTLOADER").is_some_and(|v| v == "1")
        || std::env::var_os("NIXOS_INSTALL_GRUB").is_some_and(|v| v == "1");
    preflight_system_with(target_system, Path::new("/boot"), forced, |target_dev, expected_root, boot_root| {
        verify_disk_for_boot(target_dev, expected_root, boot_root, remedy)
    })
}

fn preflight_system_with<F>(target_system: &Path, boot_root: &Path, forced: bool, verify_disk: F) -> Result<()>
where
    F: FnOnce(&str, &str, &Path) -> Result<()>,
{
    let Some(loader_script) = extract_target_install_bootloader(target_system) else {
        return Ok(());
    };
    let Some(expected_root) = guarded_xfs_root(target_system, &loader_script) else {
        return Ok(());
    };
    let Some(config_paths) = find_grub_configs_from(&loader_script)? else {
        return Ok(());
    };
    if config_paths.len() != 1 {
        return Ok(());
    }
    let xml = std::fs::read_to_string(&config_paths[0]).map_err(|e| {
        Failure(format!(
            "Refusing to install BIOS GRUB: cannot read target GRUB configuration {}: {e}",
            config_paths[0].display()
        ))
    })?;
    let config = parse_grub_config_xml(&xml).map_err(|e| {
        Failure(format!(
            "Refusing to install BIOS GRUB: cannot parse target GRUB configuration {}: {e}",
            config_paths[0].display()
        ))
    })?;
    let Some(target_dev) = config.single_raw_bios_target() else {
        return Ok(());
    };
    let state_path = boot_root.join("grub/state");
    if !forced
        && let Ok(state_text) = std::fs::read_to_string(&state_path)
        && let Ok(state) = parse_grub_state(&state_text)
        && state_matches_config(&state, &config)
    {
        return Ok(());
    }
    verify_disk(target_dev, &expected_root, boot_root)
}

fn state_matches_config(state: &GrubState, config: &GrubConfig) -> bool {
    // install-grub.pl compares both lists by symmetric difference.
    let devices: BTreeSet<_> = config.devices.iter().cloned().collect();
    let config_args: BTreeSet<_> = config.extra_grub_install_args.iter().cloned().collect();
    state.efi == config.efi_target()
        && state.devices == devices
        && state.efi_mount_point == config.efi_sys_mount_point
        && state.grub == config.grub
        && state.grub_efi == config.grub_efi
        && state.extra_grub_install_args == config_args
}

/// Return the expected `/dev/disk/by-uuid/...` root device when `target_system`
/// matches `modules/grub-fixes.nix`'s guard scope: a Genkan installation (or a
/// generation already wrapped with `install-grub-xfs`) booting directly from a
/// UUID-pinned XFS root without a separate `/boot` filesystem.
fn guarded_xfs_root(target_system: &Path, loader_script: &Path) -> Option<String> {
    let is_genkan_or_guarded = target_system.join("etc/installer-applications.json").exists()
        || loader_script
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("-install-grub-xfs"));
    if !is_genkan_or_guarded {
        return None;
    }
    let fstab = std::fs::read_to_string(target_system.join("etc/fstab")).ok()?;
    xfs_uuid_root_from_fstab(&fstab)
}

fn xfs_uuid_root_from_fstab(fstab: &str) -> Option<String> {
    let mut root_device = None;
    for line in fstab.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split_whitespace();
        let (Some(device), Some(mount_point), Some(fs_type)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let mount = Path::new(mount_point);
        if mount == Path::new("/boot") {
            return None;
        }
        if mount == Path::new("/") {
            if fs_type == "xfs" && device.strip_prefix("/dev/disk/by-uuid/").is_some_and(|uuid| !uuid.is_empty()) {
                root_device = Some(device.to_owned());
            } else {
                return None;
            }
        }
    }
    root_device
}

fn extract_target_install_bootloader(target_system: &Path) -> Option<PathBuf> {
    let switch_path = target_system.join("bin/switch-to-configuration");
    let switch_text = std::fs::read_to_string(&switch_path).ok()?;
    extract_install_bootloader(&switch_text)
}

/// Follow `target_system/bin/switch-to-configuration` → `INSTALL_BOOTLOADER`
/// (through any wrapper such as `install-grub-xfs`) → `install-grub.pl` calls.
/// Returns `Ok(None)` when the target does not invoke `install-grub.pl`.
#[cfg(test)]
fn find_grub_configs(target_system: &Path) -> Result<Option<Vec<PathBuf>>> {
    let Some(loader_script) = extract_target_install_bootloader(target_system) else {
        return Ok(None);
    };
    find_grub_configs_from(&loader_script)
}

fn find_grub_configs_from(loader_script: &Path) -> Result<Option<Vec<PathBuf>>> {
    let mut script_path = loader_script.to_path_buf();
    for _ in 0..4 {
        let Ok(script) = std::fs::read_to_string(&script_path) else {
            return Ok(None);
        };
        let configs = extract_grub_config_paths(&script);
        if !configs.is_empty() {
            return Ok(Some(configs));
        }
        if let Some(next) = extract_exec_wrapper_target(&script)
            && next != script_path
        {
            script_path = next;
            continue;
        }
        if mentions_install_grub_pl(&script) {
            return Err(Failure(format!(
                "Refusing to install BIOS GRUB: could not identify GRUB configuration in {}",
                script_path.display()
            )));
        }
        return Ok(None);
    }
    Ok(None)
}

fn mentions_install_grub_pl(script: &str) -> bool {
    script.lines().any(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with('#') && trimmed.contains("install-grub.pl")
    })
}

fn extract_install_bootloader(switch_script: &str) -> Option<PathBuf> {
    for line in switch_script.lines() {
        let trimmed = line.trim();
        let rest =
            trimmed.strip_prefix("export INSTALL_BOOTLOADER=").or_else(|| trimmed.strip_prefix("INSTALL_BOOTLOADER="));
        if let Some(value) = rest {
            let unquoted = unquote_shell_value(value.trim());
            let first = unquoted.split_whitespace().next()?;
            if first.starts_with('/') {
                return Some(PathBuf::from(first));
            }
        }
    }
    None
}

fn extract_exec_wrapper_target(script: &str) -> Option<PathBuf> {
    for line in script.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("exec ") {
            let first = rest.split_whitespace().next()?;
            let path = unquote_shell_value(first);
            if path.starts_with('/') {
                return Some(PathBuf::from(path));
            }
        }
    }
    None
}

fn extract_grub_config_paths(script: &str) -> Vec<PathBuf> {
    let mut configs = Vec::new();
    for line in script.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        for pair in tokens.windows(2) {
            let cmd = unquote_shell_value(pair[0]);
            if cmd.starts_with('/') && cmd.ends_with("-install-grub.pl") {
                let cfg = unquote_shell_value(pair[1]);
                if cfg.starts_with('/') {
                    configs.push(PathBuf::from(cfg));
                }
            }
        }
    }
    configs
}

fn unquote_shell_value(raw: &str) -> String {
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return inner.replace("'\\''", "'");
    }
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return inner.to_owned();
    }
    raw.to_owned()
}

fn parse_grub_state(text: &str) -> std::result::Result<GrubState, String> {
    if text.contains('\0') {
        return Err("NUL byte in /boot/grub/state".into());
    }
    // Match install-grub.pl's chomp on Linux. str::lines would silently
    // remove a trailing CR and mistake a reinstall for a menu update.
    let lines: Vec<&str> = text.split_terminator('\n').take(6).collect();
    if lines.len() < 5 {
        return Err("incomplete /boot/grub/state".into());
    }
    let efi = lines[2].to_owned();
    // Perl's split /,/ removes trailing empty fields only.
    let devices = lines[3].trim_end_matches(',').split(',').map(str::to_owned).collect();
    let efi_mount_point = lines[4].to_owned();
    let json_line = lines.get(5).copied().unwrap_or("").trim();
    let json_value: serde_json::Value = if json_line.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(json_line).map_err(|e| format!("malformed state JSON: {e}"))?
    };
    let obj = json_value.as_object().ok_or_else(|| "state JSON is not an object".to_owned())?;
    // Match the activation guard. Only absent fields get historical defaults.
    // Explicit nulls must trigger verification before changing any generation.
    let grub = match obj.get("grub") {
        None => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return Err("state JSON grub is not a string".into()),
    };
    let grub_efi = match obj.get("grubEfi") {
        None => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return Err("state JSON grubEfi is not a string".into()),
    };
    let extra_grub_install_args = match obj.get("extraGrubInstallArgs") {
        None => BTreeSet::new(),
        Some(serde_json::Value::Array(items)) => {
            let mut set = BTreeSet::new();
            for item in items {
                let s = item.as_str().ok_or_else(|| "extraGrubInstallArgs item is not a string".to_owned())?;
                set.insert(s.to_owned());
            }
            set
        }
        Some(_) => return Err("state JSON extraGrubInstallArgs is not an array".into()),
    };
    Ok(GrubState { efi, devices, efi_mount_point, grub, grub_efi, extra_grub_install_args })
}

/// Parse Nix's `builtins.toXML` representation of `grub-config.xml`.
/// Tracks `<attrs>` depth so nested maps (such as `users`) never collide with
/// top-level attribute names.
fn parse_grub_config_xml(xml: &str) -> std::result::Result<GrubConfig, String> {
    let mut boot_path = None;
    let mut devices = None;
    let mut efi_sys_mount_point = None;
    let mut grub = None;
    let mut grub_efi = None;
    let mut extra_grub_install_args = None;

    let mut attrs_depth: usize = 0;
    let mut top_attr: Option<String> = None;
    let mut in_list = false;
    let mut list_items: Vec<String> = Vec::new();

    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else {
            return Err("unterminated XML tag".into());
        };
        let raw_tag = rest[..close].trim();
        rest = &rest[close + 1..];

        if raw_tag.starts_with('?') || raw_tag.starts_with('!') {
            continue;
        }
        let self_closing = raw_tag.ends_with('/');
        let tag = raw_tag.trim_end_matches('/').trim();

        if tag == "attrs" {
            if !self_closing {
                attrs_depth += 1;
            }
            continue;
        }
        if tag == "/attrs" {
            attrs_depth = attrs_depth.saturating_sub(1);
            continue;
        }
        if attrs_depth != 1 {
            continue;
        }

        if let Some(after) = tag.strip_prefix("attr")
            && after.starts_with(char::is_whitespace)
        {
            if !self_closing {
                top_attr = xml_attr(after, "name");
                in_list = false;
                list_items.clear();
            }
            continue;
        }
        if tag == "/attr" {
            top_attr = None;
            in_list = false;
            list_items.clear();
            continue;
        }

        let Some(name) = top_attr.as_deref() else {
            continue;
        };

        if tag == "list" {
            if self_closing {
                match name {
                    "devices" => devices = Some(Vec::new()),
                    "extraGrubInstallArgs" => extra_grub_install_args = Some(Vec::new()),
                    _ => {}
                }
            } else {
                in_list = true;
                list_items.clear();
            }
            continue;
        }
        if tag == "/list" {
            if in_list {
                match name {
                    "devices" => devices = Some(std::mem::take(&mut list_items)),
                    "extraGrubInstallArgs" => extra_grub_install_args = Some(std::mem::take(&mut list_items)),
                    _ => list_items.clear(),
                }
                in_list = false;
            }
            continue;
        }

        if let Some(after) = tag.strip_prefix("string")
            && after.starts_with(char::is_whitespace)
        {
            let value = xml_attr(after, "value").ok_or_else(|| format!("missing string value for {name}"))?;
            if in_list {
                list_items.push(value);
            } else {
                match name {
                    "bootPath" => boot_path = Some(value),
                    "efiSysMountPoint" => efi_sys_mount_point = Some(value),
                    "grub" => grub = Some(value),
                    "grubEfi" => grub_efi = Some(value),
                    _ => {}
                }
            }
        }
    }

    Ok(GrubConfig {
        boot_path: boot_path.ok_or("missing bootPath")?,
        devices: devices.ok_or("missing devices")?,
        efi_sys_mount_point: efi_sys_mount_point.ok_or("missing efiSysMountPoint")?,
        grub: grub.ok_or("missing grub")?,
        grub_efi: grub_efi.ok_or("missing grubEfi")?,
        extra_grub_install_args: extra_grub_install_args.ok_or("missing extraGrubInstallArgs")?,
    })
}

fn xml_attr(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs;
    while !rest.is_empty() {
        rest = rest.trim_start();
        let eq = rest.find('=')?;
        let name = rest[..eq].trim();
        rest = rest[eq + 1..].trim_start();
        let quote = rest.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        rest = &rest[quote.len_utf8()..];
        let end = rest.find(quote)?;
        let value = &rest[..end];
        rest = &rest[end + quote.len_utf8()..];
        if name == key {
            return Some(unescape_xml(value));
        }
    }
    None
}

fn unescape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let entity = &rest[..semi];
        rest = &rest[semi + 1..];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                if let Some(ch) = u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ if entity.starts_with('#') => {
                if let Some(ch) = entity[1..].parse::<u32>().ok().and_then(char::from_u32) {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
    }
    out.push_str(rest);
    out
}

fn verify_disk_for_boot(target_dev: &str, expected_root: &str, boot_root: &Path, remedy: Remedy) -> Result<()> {
    let probe_path = if boot_root.is_dir() { boot_root } else { Path::new("/") };
    verify_disk_for_boot_with(
        target_dev,
        expected_root,
        remedy,
        || run_trimmed("findmnt", &["-nro", "SOURCE", "--nofsroot", "--target", &probe_path.to_string_lossy()]),
        |part| run_trimmed("lsblk", &["-dnro", "TYPE", part]),
        |part| run_trimmed("lsblk", &["-dnro", "PKNAME", part]),
        |a, b| same_block_device(Path::new(a), Path::new(b)),
    )
}

fn verify_disk_for_boot_with<FMount, FType, FParent, FSame>(
    target_dev: &str,
    expected_root: &str,
    remedy: Remedy,
    find_mount_source: FMount,
    block_type: FType,
    parent_disk: FParent,
    same_device: FSame,
) -> Result<()>
where
    FMount: FnOnce() -> Option<String>,
    FType: FnOnce(&str) -> Option<String>,
    FParent: FnOnce(&str) -> Option<String>,
    FSame: Fn(&str, &str) -> bool,
{
    let part = find_mount_source().ok_or_else(|| {
        Failure("Refusing to install BIOS GRUB: cannot identify the filesystem containing /boot".into())
    })?;
    if !same_device(&part, expected_root) {
        return Err(Failure(format!("Refusing to install BIOS GRUB: /boot is on {part}, expected {expected_root}")));
    }
    let kind = block_type(&part).unwrap_or_default();
    if kind != "part" {
        return Err(Failure(format!("Refusing to install BIOS GRUB: {part} is not a partition")));
    }
    let parent = parent_disk(&part)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Failure(format!("Refusing to install BIOS GRUB: cannot identify the parent disk of {part}")))?;
    let parent_path = format!("/dev/{parent}");
    if !same_device(target_dev, &parent_path) {
        return Err(Failure(format!(
            "Refusing to install BIOS GRUB: {target_dev} is not the disk containing {expected_root}; {}",
            remedy.advice(target_dev, &parent)
        )));
    }
    Ok(())
}

fn run_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = command(program);
    cmd.args(args);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn same_block_device(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    ma.file_type().is_block_device() && mb.file_type().is_block_device() && ma.rdev() == mb.rdev()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn sample_xml(grub: &str, devices: &[&str], args: &[&str], grub_efi: &str) -> String {
        let devs: String = devices.iter().map(|d| format!("        <string value=\"{d}\" />\n")).collect();
        let extra: String = args.iter().map(|a| format!("        <string value=\"{a}\" />\n")).collect();
        format!(
            "<?xml version='1.0' encoding='utf-8'?>\n\
             <expr>\n\
               <attrs>\n\
                 <attr name=\"bootPath\"><string value=\"/boot\" /></attr>\n\
                 <attr name=\"devices\"><list>\n{devs}      </list></attr>\n\
                 <attr name=\"efiSysMountPoint\"><string value=\"/boot\" /></attr>\n\
                 <attr name=\"extraGrubInstallArgs\"><list>\n{extra}      </list></attr>\n\
                 <attr name=\"grub\"><string value=\"{grub}\" /></attr>\n\
                 <attr name=\"grubEfi\"><string value=\"{grub_efi}\" /></attr>\n\
                 <attr name=\"users\"><attrs><attr name=\"grub\"><attrs><attr name=\"password\"><string value=\"nested\" /></attr></attrs></attr></attrs></attr>\n\
               </attrs>\n\
             </expr>\n"
        )
    }

    fn sample_state(grub: &str, devices: &str, args_json: &str) -> String {
        format!(
            "grub\n2.14\nno\n{devices}\n/boot\n\
             {{\"grub\":\"{grub}\",\"grubEfi\":\"\",\"extraGrubInstallArgs\":{args_json}}}\n"
        )
    }

    fn write_generation(root: &Path, name: &str, xml: &str, wrapped: bool) -> PathBuf {
        let generation = root.join(name);
        std::fs::create_dir_all(generation.join("bin")).unwrap();
        std::fs::create_dir_all(generation.join("etc")).unwrap();
        std::fs::write(
            generation.join("etc/fstab"),
            "/dev/disk/by-uuid/11111111-2222-4333-8444-555555555555 / xfs defaults 0 0\n",
        )
        .unwrap();
        std::fs::write(generation.join("etc/installer-applications.json"), "{}").unwrap();
        let xml_path = root.join(format!("{name}-grub-config.xml"));
        std::fs::write(&xml_path, xml).unwrap();
        let install_sh = root.join(format!("{name}-install-grub.sh"));
        std::fs::write(
            &install_sh,
            format!(
                "#!/bin/sh\n/nix/store/aaaa-perl/bin/perl /nix/store/bbbb-install-grub.pl {} $@\n",
                xml_path.display()
            ),
        )
        .unwrap();
        let loader = if wrapped {
            let wrapper = root.join(format!("{name}-install-grub-xfs"));
            std::fs::write(&wrapper, format!("#!/bin/bash\nexec {} \"$@\"\n", install_sh.display())).unwrap();
            wrapper
        } else {
            install_sh
        };
        std::fs::write(
            generation.join("bin/switch-to-configuration"),
            format!("#!/bin/bash -e\nexport INSTALL_BOOTLOADER='{}'\n", loader.display()),
        )
        .unwrap();
        generation
    }

    #[test]
    fn parses_xml_ignoring_nested_attrs_and_unescaping_entities() {
        let xml = sample_xml("/nix/store/abc-grub-2.14", &["/dev/vdb"], &["--a&amp;b", "x&quot;y"], "");
        let cfg = parse_grub_config_xml(&xml).unwrap();
        assert_eq!(cfg.boot_path, "/boot");
        assert_eq!(cfg.devices, vec!["/dev/vdb"]);
        assert_eq!(cfg.grub, "/nix/store/abc-grub-2.14");
        assert_eq!(cfg.grub_efi, "");
        assert_eq!(cfg.extra_grub_install_args, vec!["--a&b", "x\"y"]);
        assert_eq!(cfg.single_raw_bios_target(), Some("/dev/vdb"));
    }

    #[test]
    fn equivalent_boot_paths_keep_the_raw_disk_guard() {
        let xml = sample_xml("/nix/store/patched-grub-2.14", &["/dev/vdb"], &[], "");
        for path in ["/boot", "/boot/", "/boot//", "/./boot/", "/boot/.", "//boot"] {
            let config = parse_grub_config_xml(&xml.replace("value=\"/boot\"", &format!("value=\"{path}\""))).unwrap();
            assert_eq!(config.single_raw_bios_target(), Some("/dev/vdb"), "{path}");
            // install-grub.pl records this spelling verbatim. Normalizing
            // guard selection must not normalize its state comparison.
            assert_eq!(config.boot_path, path);
            assert_eq!(config.efi_sys_mount_point, path);
        }
        for path in ["/boot-other", "boot", "/boot/child", "/boot/../boot", "/other/../boot"] {
            let config = parse_grub_config_xml(&xml.replace("value=\"/boot\"", &format!("value=\"{path}\""))).unwrap();
            assert_eq!(config.single_raw_bios_target(), None, "{path}");
        }
    }

    #[test]
    fn equivalent_boot_path_spelling_still_matters_to_installer_state() {
        let grub = "/nix/store/patched-grub-2.14";
        let xml = sample_xml(grub, &["/dev/vdb"], &[], "");
        let config = parse_grub_config_xml(&xml.replace("value=\"/boot\"", "value=\"/boot/\"")).unwrap();
        let canonical_state = parse_grub_state(&sample_state(grub, "/dev/vdb", "[]")).unwrap();
        assert!(!state_matches_config(&canonical_state, &config));
        let matching_state =
            parse_grub_state(&sample_state(grub, "/dev/vdb", "[]").replace("\n/boot\n", "\n/boot/\n")).unwrap();
        assert!(state_matches_config(&matching_state, &config));
    }

    #[test]
    fn equivalent_raw_disk_paths_keep_the_guard_and_original_spelling() {
        let grub = "/nix/store/patched-grub-2.14";
        for device in ["/dev/vdb", "/dev//vdb", "/dev/./vdb", "//dev/vdb", "/./dev/vdb"] {
            let config = parse_grub_config_xml(&sample_xml(grub, &[device], &[], "")).unwrap();
            assert_eq!(config.single_raw_bios_target(), Some(device), "{device}");
            let state = parse_grub_state(&sample_state(grub, device, "[]")).unwrap();
            assert!(state_matches_config(&state, &config));
            if device != "/dev/vdb" {
                let canonical = parse_grub_state(&sample_state(grub, "/dev/vdb", "[]")).unwrap();
                assert!(!state_matches_config(&canonical, &config));
            }
        }
        for device in ["/dev/disk/by-id/virtio-test", "dev/vdb", "/dev/vdb/child", "/dev/../dev/vdb"] {
            let config = parse_grub_config_xml(&sample_xml(grub, &[device], &[], "")).unwrap();
            assert_eq!(config.single_raw_bios_target(), None, "{device}");
        }
    }

    #[test]
    fn nodev_is_recorded_but_is_not_a_second_install_target() {
        let grub = "/nix/store/patched-grub-2.14";
        for devices in [["nodev", "/dev/vdb"], ["/dev/vdb", "nodev"]] {
            let config = parse_grub_config_xml(&sample_xml(grub, &devices, &[], "")).unwrap();
            assert_eq!(config.single_raw_bios_target(), Some("/dev/vdb"));
            for recorded in ["nodev,/dev/vdb", "/dev/vdb,nodev", "nodev,/dev/vdb,nodev", "nodev,/dev/vdb,"] {
                let state = parse_grub_state(&sample_state(grub, recorded, "[]")).unwrap();
                assert!(state_matches_config(&state, &config), "{recorded} vs {devices:?}");
            }
            for recorded in ["/dev/vdb", "nodev,/dev/vdc", "nodev,,/dev/vdb"] {
                let state = parse_grub_state(&sample_state(grub, recorded, "[]")).unwrap();
                assert!(!state_matches_config(&state, &config), "{recorded} vs {devices:?}");
            }
        }
    }

    #[test]
    fn fstab_uses_the_same_mount_components_as_the_installer_guard() {
        let root = "/dev/disk/by-uuid/1111";
        for mount in ["/", "//."] {
            let fstab = format!("{root} {mount} xfs defaults 0 1\n/dev/vda1 /boot/efi vfat defaults 0 2\n");
            assert_eq!(xfs_uuid_root_from_fstab(&fstab).as_deref(), Some(root));
        }
        for mount in ["/boot", "/boot/", "/.//boot/."] {
            let fstab = format!("{root} / xfs defaults 0 1\n/dev/vda1 {mount} ext4 defaults 0 2\n");
            assert_eq!(xfs_uuid_root_from_fstab(&fstab), None, "{mount}");
        }
    }

    #[test]
    fn state_defaults_apply_only_to_missing_keys() {
        let grub = "/nix/store/patched-grub-2.14";
        let expected = parse_grub_state(&sample_state(grub, "/dev/vdb", "[]")).unwrap();
        let parse =
            |fields: &serde_json::Value| parse_grub_state(&format!("grub\n2.14\nno\n/dev/vdb\n/boot\n{fields}\n"));
        let legacy = serde_json::json!({ "grub": grub });
        assert_eq!(parse(&legacy).unwrap(), expected);
        for key in ["grubEfi", "extraGrubInstallArgs", "grub"] {
            let mut damaged = legacy.clone();
            damaged[key] = serde_json::Value::Null;
            assert!(parse(&damaged).is_err(), "{key}");
        }
    }

    #[test]
    fn nul_bytes_in_grub_state_preclude_a_menu_only_update() {
        let state = sample_state("/nix/store/patched-grub-2.14", "/dev/vdb", "[]");
        for field in ["grub\n", "no\n", "/dev/vdb\n", "/boot\n"] {
            let damaged = state.replacen(field, &format!("{}\0\n", field.trim_end()), 1);
            assert!(parse_grub_state(&damaged).is_err(), "{field:?}");
        }
    }

    #[test]
    fn preflight_allows_menu_only_and_refuses_unguarded_grub_change_on_stale_disk() {
        let dir = std::env::temp_dir().join(format!("yukimi-grub-preflight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let boot = dir.join("boot");
        std::fs::create_dir_all(boot.join("grub")).unwrap();

        let stock = "/nix/store/stock-grub-2.14";
        let patched = "/nix/store/patched-grub-2.14";
        let zfs = "/nix/store/zfs-grub-2.14";
        let expected_uuid = "/dev/disk/by-uuid/11111111-2222-4333-8444-555555555555";
        let gen1 = write_generation(&dir, "gen1", &sample_xml(stock, &["/dev/vdb"], &[], ""), false);
        let gen2 = write_generation(&dir, "gen2", &sample_xml(patched, &["/dev/vdb"], &[], ""), true);
        let gen3 = write_generation(&dir, "gen3", &sample_xml(zfs, &["/dev/vdb"], &[], ""), true);
        let by_id =
            write_generation(&dir, "by-id", &sample_xml(stock, &["/dev/disk/by-id/virtio-test"], &[], ""), false);
        let multi = write_generation(&dir, "multi", &sample_xml(stock, &["/dev/vda", "/dev/vdb"], &[], ""), false);
        let efi = write_generation(&dir, "efi", &sample_xml("", &["nodev"], &[], "/nix/store/efi-grub"), false);

        // Patched GRUB is currently installed on disk.
        std::fs::write(boot.join("grub/state"), sample_state(patched, "/dev/vdb", "[]")).unwrap();

        let stale_disk = |dev: &str, expected: &str, _: &Path| {
            assert_eq!(expected, expected_uuid);
            Err(Failure(format!("stale disk {dev}")))
        };
        let ok_disk = |_: &str, expected: &str, _: &Path| {
            assert_eq!(expected, expected_uuid);
            Ok(())
        };

        // Same GRUB (menu-only): allowed without touching the disk check.
        let called = Cell::new(false);
        preflight_system_with(&gen2, &boot, false, |_, _, _| {
            called.set(true);
            Err(Failure("should not check".into()))
        })
        .unwrap();
        assert!(!called.get());

        // Forced reinstall runs the disk check even when state matches.
        assert!(preflight_system_with(&gen2, &boot, true, stale_disk).is_err());

        // Rolling back to unguarded stock gen1 with stale /dev/vdb is refused.
        let err = preflight_system_with(&gen1, &boot, false, stale_disk).unwrap_err();
        assert!(err.0.contains("stale disk /dev/vdb"), "{}", err.0);
        // Allowed when /dev/vdb still points to the real OS disk.
        preflight_system_with(&gen1, &boot, false, ok_disk).unwrap();

        // Changing to ZFS variant on stale disk is also refused before profile mutation.
        assert!(preflight_system_with(&gen3, &boot, false, stale_disk).is_err());

        // Persistent target, multi-device mirror and EFI-only stay unguarded.
        preflight_system_with(&by_id, &boot, false, stale_disk).unwrap();
        preflight_system_with(&multi, &boot, false, stale_disk).unwrap();
        preflight_system_with(&efi, &boot, false, stale_disk).unwrap();

        // Stock-to-stock control: gen1 matches stock state -> menu-only allowed even when stale.
        std::fs::write(boot.join("grub/state"), sample_state(stock, "/dev/vdb", "[]")).unwrap();
        preflight_system_with(&gen1, &boot, false, stale_disk).unwrap();

        // Perl's chomp leaves a carriage return on the device and mount lines.
        // The unguarded installer will reinstall even when the package matches.
        let crlf = sample_state(stock, "/dev/vdb", "[]").replace('\n', "\r\n");
        std::fs::write(boot.join("grub/state"), crlf).unwrap();
        assert!(preflight_system_with(&gen1, &boot, false, stale_disk).is_err());

        // Non-GRUB bootloader (systemd-boot) is unaffected.
        let sd = dir.join("systemd-boot");
        std::fs::create_dir_all(sd.join("bin")).unwrap();
        std::fs::write(
            sd.join("bin/switch-to-configuration"),
            "#!/bin/bash\nexport INSTALL_BOOTLOADER='/nix/store/xxxx-install-systemd-boot.sh'\n",
        )
        .unwrap();
        preflight_system_with(&sd, &boot, false, stale_disk).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_genkan_complex_storage_and_non_xfs_layouts_bypass_preflight() {
        let dir = std::env::temp_dir().join(format!("yukimi-grub-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let boot = dir.join("boot");
        std::fs::create_dir_all(boot.join("grub")).unwrap();

        let stock = "/nix/store/stock-grub-2.14";
        let patched = "/nix/store/patched-grub-2.14";
        std::fs::write(boot.join("grub/state"), sample_state(patched, "/dev/vdb", "[]")).unwrap();

        let stale_disk = |dev: &str, _: &str, _: &Path| Err(Failure(format!("stale disk {dev}")));

        let with_etc = |name: &str, xml: &str, fstab: &str, genkan: bool| {
            let generation = write_generation(&dir, name, xml, false);
            std::fs::write(generation.join("etc/fstab"), fstab).unwrap();
            if !genkan {
                std::fs::remove_file(generation.join("etc/installer-applications.json")).unwrap();
            }
            generation
        };

        let xml_bios = sample_xml(stock, &["/dev/vdb"], &[], "");
        let xml_hybrid = sample_xml(stock, &["/dev/vdb"], &[], "/nix/store/efi-grub");

        let cases = [
            ("lvm", with_etc("lvm", &xml_bios, "/dev/mapper/vg-root / ext4 defaults 0 1\n", false)),
            ("zfs", with_etc("zfs", &xml_bios, "rpool/root / zfs defaults 0 0\n", false)),
            (
                "non-genkan-xfs",
                with_etc("non-genkan-xfs", &xml_bios, "/dev/disk/by-uuid/1111 / xfs defaults 0 0\n", false),
            ),
            ("genkan-ext4", with_etc("genkan-ext4", &xml_bios, "/dev/disk/by-uuid/1111 / ext4 defaults 0 1\n", true)),
            (
                "genkan-separate-boot",
                with_etc(
                    "genkan-separate-boot",
                    &xml_bios,
                    "/dev/disk/by-uuid/1111 / xfs defaults 0 0\n/dev/disk/by-uuid/2222 /boot ext4 defaults 0 2\n",
                    true,
                ),
            ),
            ("hybrid-efi", with_etc("hybrid-efi", &xml_hybrid, "/dev/disk/by-uuid/1111 / xfs defaults 0 0\n", true)),
        ];

        for (label, generation) in cases {
            preflight_system_with(&generation, &boot, false, stale_disk)
                .unwrap_or_else(|e| panic!("{label} should bypass BIOS XFS preflight, got: {}", e.0));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrapper_comment_mentioning_install_grub_pl_still_follows_exec() {
        let dir = std::env::temp_dir().join(format!("yukimi-grub-wrapper-comment-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let generation = dir.join("wrapped-comment");
        std::fs::create_dir_all(generation.join("bin")).unwrap();

        let xml_path = dir.join("grub-config.xml");
        std::fs::write(&xml_path, sample_xml("/nix/store/patched-grub-2.14", &["/dev/vdb"], &[], "")).unwrap();
        let install_sh = dir.join("install-grub.sh");
        std::fs::write(
            &install_sh,
            format!(
                "#!/bin/sh\n/nix/store/aaaa-perl/bin/perl /nix/store/bbbb-install-grub.pl {} $@\n",
                xml_path.display()
            ),
        )
        .unwrap();
        let wrapper = dir.join("install-grub-xfs");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/bash\n# Matches install-grub.pl readGrubState before delegating.\nexec {} \"$@\"\n",
                install_sh.display()
            ),
        )
        .unwrap();
        std::fs::write(
            generation.join("bin/switch-to-configuration"),
            format!("#!/bin/bash -e\nexport INSTALL_BOOTLOADER='{}'\n", wrapper.display()),
        )
        .unwrap();

        let found = find_grub_configs(&generation).unwrap().expect("expected grub config path");
        assert_eq!(found, vec![xml_path]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_state_devices_with_empty_segment_fails_closed() {
        let dir = std::env::temp_dir().join(format!("yukimi-grub-malformed-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let boot = dir.join("boot");
        std::fs::create_dir_all(boot.join("grub")).unwrap();

        let patched = "/nix/store/patched-grub-2.14";
        let generation = write_generation(&dir, "gen", &sample_xml(patched, &["/dev/vdb"], &[], ""), true);
        std::fs::write(boot.join("grub/state"), sample_state(patched, ",/dev/vdb", "[]")).unwrap();

        let stale_disk = |dev: &str, _: &str, _: &Path| Err(Failure(format!("stale disk {dev}")));
        assert!(preflight_system_with(&generation, &boot, false, stale_disk).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_disk_checks_expected_root_uuid_and_parent_disk() {
        let expected = "/dev/disk/by-uuid/11111111-2222-4333-8444-555555555555";

        // Wrong partition mounted at /boot, even on target_dev /dev/vdb, is refused.
        let err = verify_disk_for_boot_with(
            "/dev/vdb",
            expected,
            Remedy::SetDevice,
            || Some("/dev/vdb2".into()),
            |_| Some("part".into()),
            |_| Some("vdb".into()),
            |a, b| a == b,
        )
        .unwrap_err();
        assert!(err.0.contains("/boot is on /dev/vdb2, expected"), "{}", err.0);

        // Matching UUID partition whose parent disk shifted to /dev/vda is refused with hint.
        let shifted = |remedy| {
            verify_disk_for_boot_with(
                "/dev/vdb",
                expected,
                remedy,
                || Some("/dev/vda2".into()),
                |_| Some("part".into()),
                |_| Some("vda".into()),
                |a, b| (a == "/dev/vda2" && b == expected) || a == b,
            )
            .unwrap_err()
            .0
        };
        let message = shifted(Remedy::SetDevice);
        assert!(message.contains("replace /dev/vdb"), "{message}");
        assert!(message.contains("existing boot.loader.grub"), "{message}");
        assert!(message.contains("mirroredBoots"), "{message}");
        assert!(message.contains("/dev/disk/by-id path for /dev/vda"), "{message}");
        assert!(message.contains("Do not add a second target"), "{message}");

        // A retained generation can be missing from the menu, and its own
        // installer still has the stale target even after a rebuild.
        let message = shifted(Remedy::BootMenu { generation: 7 });
        assert!(message.contains("/dev/vdb is not the disk containing"), "{message}");
        assert!(message.contains("choose generation 7 from the boot menu if it is listed"), "{message}");
        assert!(message.contains("If it is missing,"), "{message}");
        assert!(message.contains("current configuration"), "{message}");
        assert!(message.contains("menu limit"), "{message}");
        assert!(message.contains("nixos-rebuild boot"), "{message}");
        assert!(message.contains("/boot/grub/grub.cfg"), "{message}");
        assert!(!message.contains("boot.loader"), "{message}");

        // Matching UUID partition on the configured target disk succeeds.
        verify_disk_for_boot_with(
            "/dev/vdb",
            expected,
            Remedy::SetDevice,
            || Some("/dev/vdb2".into()),
            |_| Some("part".into()),
            |_| Some("vdb".into()),
            |a, b| (a == "/dev/vdb2" && b == expected) || a == b,
        )
        .unwrap();
    }
}
