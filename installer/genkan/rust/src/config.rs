// SPDX-License-Identifier: GPL-3.0-or-later
//! NixOS option semantics adapted from calamares-nixos-extensions 0.3.23.
//! No Python/C++ module or global-storage hooks are executed by this installer.
use crate::{
    Firmware, Hostname, InstallPlan, Kernel, Settings, SuperKey, filesystem::Identities,
    read_trusted,
};
use anyhow::{Context, Result, ensure};
use std::{collections::BTreeSet, fs, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub fn nix_string(value: &str) -> String {
    // JSON quoting does not escape Nix interpolation. Escape dollars *after*
    // JSON encoding so a literal ${...} cannot become an executable expression.
    serde_json::to_string(value)
        .expect("string serialization")
        .replace("${", "\\${")
}

/// Inputs of the installed flake besides Sekka, which supplies all first-party
/// system modules. Each follows Sekka's own, so updating Sekka moves them only
/// to the revisions its nightly build checked and cached.
const FOLLOWED_INPUTS: [&str; 6] = [
    "nixpkgs",
    "determinate",
    "fh",
    "applications",
    "ai-apps",
    "omp",
];

pub struct Template {
    pub flake: String,
    pub lock: Vec<u8>,
}
impl Template {
    pub fn load(settings: &Settings, hostname: &Hostname) -> Result<Self> {
        let dir = Path::new(&settings.template_dir);
        let template = String::from_utf8(read_trusted(&dir.join("flake.nix.in"))?)?;
        let lock = read_trusted(&dir.join("flake.lock"))?;
        Self::parse(template, lock, hostname)
    }
    pub fn parse(template: String, lock: Vec<u8>, hostname: &Hostname) -> Result<Self> {
        ensure!(
            template.matches("@HOSTNAME@").count() == 1,
            "Template must contain exactly one hostname placeholder"
        );
        let value: serde_json::Value = serde_json::from_slice(&lock)?;
        ensure!(value["version"] == 7, "Unsupported lock version");
        let root = value["root"].as_str().context("Missing lock root")?;
        let inputs = value["nodes"][root]["inputs"]
            .as_object()
            .context("Missing inputs")?;
        let mut expected = BTreeSet::from(FOLLOWED_INPUTS);
        expected.insert("sekka");
        ensure!(
            inputs.keys().map(String::as_str).collect::<BTreeSet<_>>() == expected,
            "Unexpected target flake inputs"
        );
        let locked = |node: &str| {
            value["nodes"][node]["locked"]["narHash"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha256-"))
        };
        let sekka = inputs["sekka"]
            .as_str()
            .context("Expected Sekka to be locked directly")?;
        ensure!(locked(sekka), "Unlocked input: sekka");
        for name in FOLLOWED_INPUTS {
            ensure!(
                inputs[name] == serde_json::json!(["sekka", name]),
                "{name} must follow Sekka's"
            );
            let node = value["nodes"][sekka]["inputs"][name]
                .as_str()
                .context("Expected Sekka's input to be locked directly")?;
            ensure!(locked(node), "Unlocked input: sekka/{name}");
        }
        Ok(Self {
            flake: template
                .replace("@HOSTNAME@", &nix_string(hostname.as_str()))
                .replace(
                    "@SYSTEM@",
                    &nix_string(&format!("{}-linux", std::env::consts::ARCH)),
                ),
            lock,
        })
    }
    /// The system modules come from the locked `calamares` input, not from
    /// files written here, so they can be updated after installation.
    pub fn write(&self, dir: &Path) -> Result<()> {
        fs::write(dir.join("flake.nix"), &self.flake)?;
        fs::write(dir.join("flake.lock"), &self.lock)?;
        Ok(())
    }
}

/// The device trees the ARM media apply by hardware ID, by first compatible
/// (nix/aarch64-device-trees.nix): boards Sekka carries a tree for, and the
/// kernel's own trees by path.
const DEVICE_TREES: &str = "/etc/sekka/device-trees.json";

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeviceTrees {
    boards: std::collections::BTreeMap<String, String>,
    device_trees: std::collections::BTreeMap<String, String>,
}

/// The tree the live system booted with, carried into the installed system.
/// `compatible` is the live tree's compatible property, a NUL-separated list
/// whose first entry is the one systemd-stub matched. A tree the media did
/// not choose (the firmware's own) gives nothing, as does an ACPI boot.
fn board_lines(compatible: &[u8], device_trees: &[u8]) -> Result<String> {
    let Some(first) = compatible.split(|b| *b == 0).next().filter(|id| !id.is_empty()) else {
        return Ok(String::new());
    };
    let first = std::str::from_utf8(first).context("The live device tree's compatible is not text")?;
    let trees: DeviceTrees =
        serde_json::from_slice(device_trees).context("Reading the media's device-tree list")?;
    if let Some(board) = trees.boards.get(first) {
        ensure!(
            !board.is_empty() && board.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "Unexpected board name in the media's device-tree list"
        );
        return Ok(format!("  calamares.board = {};\n", nix_string(board)));
    }
    if let Some(path) = trees.device_trees.get(first) {
        ensure!(
            path.ends_with(".dtb")
                && !path.starts_with('/')
                && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
                && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-/".contains(&b)),
            "Unexpected device-tree path in the media's device-tree list"
        );
        return Ok(format!("  calamares.deviceTree = {};\n", nix_string(path)));
    }
    Ok(String::new())
}

fn board_configuration() -> Result<String> {
    match fs::read("/proc/device-tree/compatible") {
        Ok(compatible) => board_lines(&compatible, &read_trusted(Path::new(DEVICE_TREES))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()), // ACPI boot
        Err(e) => Err(e).context("Reading the live system's device tree"),
    }
}

/// The installed system's configuration.nix. Filesystem identities are chosen
/// before erasure, requested when formatting and verified from each superblock,
/// so the complete system can be built while nothing has been written yet.
/// They are pinned with mkForce: hardware detection run later must not select
/// an obsolete /dev/disk/by-uuid alias.
pub fn configuration(request: &InstallPlan, ids: &Identities) -> Result<String> {
    let settings = request.settings();
    let q = nix_string;
    let boot = match request.firmware() {
        Firmware::Uefi => "boot.loader.systemd-boot.enable = true;\n  boot.loader.efi.canTouchEfiVariables = true;".into(),
        Firmware::Bios => format!("boot.loader.grub.enable = true;\n  boot.loader.grub.device = {};\n  boot.loader.grub.useOSProber = false;", q(&request.disk().path)),
    };
    let kernel = match settings.kernel {
        // Sekka's one aarch64 kernel, which the ARM media boot.
        Kernel::Latest if cfg!(target_arch = "aarch64") => {
            "  boot.kernelPackages = config.calamares.arm64.kernelPackages;\n"
        }
        Kernel::Latest => "  boot.kernelPackages = pkgs.linuxPackages_latest;\n",
        Kernel::Lts => "",
    };
    let board = if cfg!(target_arch = "aarch64") {
        board_configuration()?
    } else {
        String::new()
    };
    let storage = storage_configuration(request, ids)?;
    let graphics = match (&request.graphics().nvidia, request.allow_unfree()) {
        (Some(nvidia), true) => {
            let mut text = String::from(
                "  # NVIDIA's driver (latest release, open kernel modules) instead of nouveau.\n  calamares.nvidia.enable = true;\n",
            );
            match (&request.graphics().integrated, request.graphics().offload) {
                (Some(gpu), true) => text.push_str(&format!(
                    "  # The displays are on the integrated GPU; nvidia-offload runs a program on the NVIDIA GPU.\n  calamares.nvidia.prime = {{ nvidiaBusId = {}; {} = {}; }};\n",
                    q(nvidia),
                    gpu.option(),
                    q(gpu.bus_id())
                )),
                (Some(_), false) => text.push_str(
                    "  # The displays are on the NVIDIA GPU, so it is the primary GPU.\n",
                ),
                (None, _) => {}
            }
            text
        }
        (Some(_), false) => {
            "  # An NVIDIA GPU was found, but its driver needs unfree packages, which were declined.\n".into()
        }
        (None, _) => String::new(),
    };
    // The GitHub step: authorized keys, the SSH server and a Git identity.
    let onboarding = request.onboarding();
    let authorized_keys = match onboarding.github() {
        Some(user) if !onboarding.keys().is_empty() => format!(
            "    # Public SSH keys of github.com/{}, fetched during installation.\n    openssh.authorizedKeys.keys = [\n{}    ];\n",
            user.as_str(),
            onboarding
                .keys()
                .iter()
                .map(|key| format!("      {}\n", q(&key.text())))
                .collect::<String>()
        ),
        _ => String::new(),
    };
    let ssh = match (onboarding.ssh_server(), onboarding.password_login()) {
        (false, _) => "",
        (true, false) => {
            "  # The SSH server, for the authorized keys only: passwords are refused.\n  services.openssh = {\n    enable = true;\n    settings.PasswordAuthentication = false;\n    settings.KbdInteractiveAuthentication = false;\n  };\n"
        }
        (true, true) => {
            "  # The SSH server, with password login: no keys were authorized.\n  services.openssh.enable = true;\n"
        }
    };
    let git = onboarding.git().map_or_else(String::new, |identity| {
        format!(
            "  # Git's name and address for commits, for every account (/etc/gitconfig);\n  # `git config --global` sets your own.\n  programs.git = {{\n    enable = true;\n    config.user = {{ name = {}; email = {}; }};\n  }};\n",
            q(identity.name()),
            q(identity.email())
        )
    });
    let diagnostic = if settings.test_diagnostics {
        "  # Disposable QEMU verification only. Plymouth would show only text with\n  # a serial console; the boot splash is part of what is verified.\n  services.qemuGuest.enable = true;\n  boot.kernelParams = [ \"console=ttyS0,115200n8\" \"console=tty0\" \"plymouth.ignore-serial-consoles\" ];\n"
    } else {
        ""
    };
    // The keyboard step: ❖ just left of the space bar, for every keyboard
    // (Aizome's Settings sets up others' keys of their own).
    let super_key = match request.super_key() {
        SuperKey::AsIs => String::new(),
        SuperKey::SwapAlt => format!(
            "  # Left Alt and Super swapped, so ❖ is just left of the space bar.\n  services.xserver.xkb.options = {};\n",
            q(SuperKey::SwapAlt.xkb_options())
        ),
    };
    let list = |items: Vec<String>| items.iter().map(|i| q(i)).collect::<Vec<_>>().join(" ");
    Ok(format!(
        r#"# Generated by the NixOS-focused Rust Calamares installer.
{{ config, lib, pkgs, ... }}: {{
  # The calamares.* options come from the flake's `calamares` input.
  imports = [ ./hardware-configuration.nix ];
  calamares.installUser = {username};
  calamares.applications = [ {applications} ];
  calamares.desktops = [ {desktops} ];
  calamares.defaultDesktop = {default_desktop};
  # CachyOS-inspired kernel, memory, I/O and service defaults (rust/system/tuning.nix in the calamares input).
  calamares.tuning.enable = {tuning};
  # Sekka's boot splash; Esc shows the boot messages (rust/system/boot-splash).
  calamares.bootSplash.enable = true;
  {boot}
{board}{kernel}{storage}{graphics}  networking.hostName = {hostname};
  networking.networkmanager.enable = true;
  # Include redistributable device firmware even when additional unfree
  # packages are declined. This is not a strictly free-software-only system.
  hardware.enableRedistributableFirmware = true;
  time.timeZone = {timezone};
  i18n.defaultLocale = {locale};
  services.xserver.xkb.layout = {keyboard};
{super_key}  console.useXkbConfig = true;
  services.printing.enable = true;
  security.rtkit.enable = true;
  services.pipewire = {{ enable = true; alsa.enable = true; alsa.support32Bit = pkgs.stdenv.hostPlatform.isx86_64; pulse.enable = true; }};
  users.mutableUsers = true;
  users.users.root.initialHashedPassword = "!";
  users.users.{username} = {{
    isNormalUser = true;
    description = {full_name};
    extraGroups = [ "networkmanager" "wheel" ];
    # A root-only file on the target, never a Nix store source path.
    hashedPasswordFile = "/etc/nixos-secrets/user-password.hash";
{authorized_keys}  }};
{ssh}{git}  nixpkgs.config.allowUnfree = {unfree};
  system.stateVersion = {state};
{diagnostic}}}
"#,
        hostname = q(request.hostname().as_str()),
        applications = list(request.applications().ids()),
        desktops = list(
            request
                .desktops()
                .selected()
                .iter()
                .map(|d| d.id().to_owned())
                .collect()
        ),
        default_desktop = q(request.desktops().default().id()),
        tuning = request.tuning(),
        timezone = q(request.timezone().as_str()),
        locale = q(request.locale()),
        keyboard = q(request.keyboard()),
        super_key = super_key,
        username = q(request.username().as_str()),
        full_name = q(request.full_name()),
        unfree = request.allow_unfree(),
        state = q(&settings.state_version)
    ))
}

/// Shared storage fragment, also evaluated by the encrypted-boot VM check.
pub(crate) fn storage_configuration(request: &InstallPlan, ids: &Identities) -> Result<String> {
    let q = nix_string;
    let by_uuid = |uuid: &str| q(&format!("/dev/disk/by-uuid/{uuid}"));
    crate::filesystem::check_uuid(&ids.root, request.filesystem().name())?;
    ensure!(
        ids.efi.is_some() == (request.firmware() == Firmware::Uefi),
        "EFI filesystem identity does not match the reviewed firmware"
    );
    ensure!(
        ids.swap.is_some() == request.swap(),
        "Swap identity does not match the reviewed choice"
    );
    ensure!(
        ids.encryption.is_some() == request.encrypt(),
        "Encryption identities do not match the reviewed choice"
    );
    ensure!(
        ids.bios_boot.is_some() == (request.encrypt() && request.firmware() == Firmware::Bios),
        "Boot filesystem identity does not match the reviewed layout"
    );
    let mut options = request.filesystem().mount_options().to_vec();
    let mut storage = String::new();
    if request.encrypt() {
        // An encrypted root appears only once someone types its passphrase.
        // The initrd otherwise gives up on it after systemd's 90 s device
        // timeout, at a locked emergency console, with the prompt still up.
        options.push("x-systemd.device-timeout=0");
        storage.push_str("  # Root appears once its passphrase is typed, so the initrd waits for it however long that takes.\n");
    }
    storage.push_str(&format!(
        "  fileSystems.\"/\" = {{\n    device = lib.mkForce {};\n    fsType = {};\n    options = [ {} ];\n  }};\n",
        by_uuid(&ids.root),
        q(request.filesystem().name()),
        options.iter().map(|o| q(o)).collect::<Vec<_>>().join(" ")
    ));
    if let Some(serial) = &ids.efi {
        crate::filesystem::check_uuid(serial, "vfat")?;
        storage.push_str(&format!(
            "  fileSystems.\"/boot\" = {{\n    device = lib.mkForce {};\n    fsType = \"vfat\";\n    options = [ \"fmask=0077\" \"dmask=0077\" ];\n  }};\n",
            by_uuid(serial)
        ));
    }
    if let Some(uuid) = &ids.bios_boot {
        crate::filesystem::check_uuid(uuid, "ext4")?;
        // Preserve the boot framebuffer: switching back to VGA text can leave
        // the initrd unlock prompt invisible when DRM takes over.
        storage.push_str("  boot.loader.grub.gfxpayloadBios = \"keep\";\n");
        storage.push_str(&format!(
            "  fileSystems.\"/boot\" = {{ device = lib.mkForce {}; fsType = \"ext4\"; options = [ \"nosuid\" \"nodev\" ]; }};\n",
            by_uuid(uuid)
        ));
    }
    if let Some(encryption) = &ids.encryption {
        ensure!(
            encryption.swap.is_some() == request.swap(),
            "Encrypted swap identity does not match the reviewed choice"
        );
        storage.push_str("  console.earlySetup = true;\n");
        for (name, uuid) in [
            ("cryptroot", Some(&encryption.root)),
            ("cryptswap", encryption.swap.as_ref()),
        ] {
            if let Some(uuid) = uuid {
                crate::filesystem::check_uuid(uuid, "crypto_LUKS")?;
                storage.push_str(&format!(
                    "  boot.initrd.luks.devices.{name} = {{ device = {}; allowDiscards = true; }};\n",
                    by_uuid(uuid)
                ));
            }
        }
        if encryption.swap.is_some() {
            // Asked at once, swap would also be tried with a mistyped root
            // passphrase and then ask again for itself. After root, it opens
            // with the passphrase root opened with, so it never asks.
            storage.push_str("  # Swap opens after root, with root's passphrase, so it never asks for its own.\n  boot.initrd.systemd.services.\"systemd-cryptsetup@cryptswap\" = { overrideStrategy = \"asDropin\"; after = [ \"systemd-cryptsetup@cryptroot.service\" ]; };\n");
        }
    }
    match &ids.swap {
        Some(uuid) => {
            crate::filesystem::check_uuid(uuid, "swap")?;
            storage.push_str(&format!(
                "  # Swap partition matched to installed RAM, also used to resume from hibernation.\n  swapDevices = lib.mkForce [ {{ device = {0}; }} ];\n  boot.resumeDevice = {0};\n  calamares.zswap.enable = true;\n",
                by_uuid(uuid)
            ));
        }
        None => storage.push_str("  swapDevices = lib.mkForce [ ];\n"),
    }
    Ok(storage)
}

pub fn write_secret(path: &Path, hash: &str) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    writeln!(file, "{hash}")?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_device_tree_names_the_installed_board_or_tree() {
        let trees = br#"{
            "boards": {"asus,ascent-qn10": "asus-ascent-qn10"},
            "deviceTrees": {"lenovo,thinkpad-t14s-oled": "qcom/x1e78100-lenovo-thinkpad-t14s-oled.dtb"}
        }"#;
        assert_eq!(
            board_lines(b"asus,ascent-qn10\0qcom,glymur\0", trees).unwrap(),
            "  calamares.board = \"asus-ascent-qn10\";\n"
        );
        assert_eq!(
            board_lines(b"lenovo,thinkpad-t14s-oled\0qcom,x1e78100\0qcom,x1e80100\0", trees).unwrap(),
            "  calamares.deviceTree = \"qcom/x1e78100-lenovo-thinkpad-t14s-oled.dtb\";\n"
        );
        // Only the first compatible, as systemd-stub matched it: a tree the
        // firmware supplied, an unknown board, or an ACPI boot's empty
        // compatible configures nothing.
        for compatible in [
            b"qcom,glymur\0asus,ascent-qn10\0".as_slice(),
            b"asus,ascent-qn10x\0qcom,glymur\0",
            b"raspberrypi,5-model-b\0brcm,bcm2712\0",
            b"",
        ] {
            assert_eq!(board_lines(compatible, trees).unwrap(), "");
        }
        for bad in [
            br#"{"boards": {"x": "Board; evil"}, "deviceTrees": {}}"#.as_slice(),
            br#"{"boards": {}, "deviceTrees": {"x": "../x.dtb"}}"#,
            br#"{"boards": {}, "deviceTrees": {"x": "/nix/x.dtb"}}"#,
            br#"{"boards": {}, "deviceTrees": {"x": "qcom/x.dts"}}"#,
        ] {
            assert!(board_lines(b"x\0", bad).is_err());
        }
        assert!(board_lines(b"x\0", b"{}").is_err());
    }

    #[test]
    fn escape_interpolation_and_quotes() {
        assert_eq!(nix_string("${abort \"x\"}"), "\"\\${abort \\\"x\\\"}\"");
        assert_eq!(nix_string("x\\y"), "\"x\\\\y\"");
    }
    #[test]
    fn lock_and_placeholder_are_mandatory() {
        let hostname = Hostname::parse("test").unwrap();
        assert!(Template::parse("no placeholder".into(), b"{}".to_vec(), &hostname).is_err());
        assert!(
            Template::parse(
                "@HOSTNAME@".into(),
                br#"{"version":7,"root":"root","nodes":{"root":{"inputs":{}}}}"#.to_vec(),
                &hostname
            )
            .is_err()
        );
        let following: &str = r#"{"version":7,"root":"root","nodes":{
            "root":{"inputs":{"sekka":"sekka","nixpkgs":["sekka","nixpkgs"],"determinate":["sekka","determinate"],
              "fh":["sekka","fh"],"applications":["sekka","applications"],"ai-apps":["sekka","ai-apps"],"omp":["sekka","omp"]}},
            "sekka":{"locked":{"narHash":"sha256-s"},"inputs":{"nixpkgs":"n","determinate":"d","fh":"f",
              "applications":"a","ai-apps":"i","omp":"o"}},
            "n":{"locked":{"narHash":"sha256-n"}},"d":{"locked":{"narHash":"sha256-d"}},
            "f":{"locked":{"narHash":"sha256-f"}},"a":{"locked":{"narHash":"sha256-a"}},
            "i":{"locked":{"narHash":"sha256-i"}},"o":{"locked":{"narHash":"sha256-o"}}}}"#;
        let rendered = Template::parse(
            "@HOSTNAME@ @SYSTEM@".into(),
            following.as_bytes().to_vec(),
            &hostname,
        )
        .unwrap();
        assert_eq!(
            rendered.flake,
            format!(r#""test" "{}-linux""#, std::env::consts::ARCH)
        );
        let own = following.replace(r#""nixpkgs":["sekka","nixpkgs"]"#, r#""nixpkgs":"n""#);
        assert!(Template::parse("@HOSTNAME@".into(), own.into_bytes(), &hostname).is_err());
        let unlocked = following.replace(r#""sha256-i""#, "null");
        assert!(Template::parse("@HOSTNAME@".into(), unlocked.into_bytes(), &hostname).is_err());
    }
    /// The installation media prebuild rust/reference.nix so installations
    /// find their packages already present. Settings that affect which
    /// packages an installed system contains must match between the two.
    fn test_request() -> crate::RawRequest {
        crate::RawRequest {
            disk: crate::disk::Identity {
                path: "/dev/vda".into(),
                major_minor: "252:0".into(),
                bytes: 64 * 1024u64.pow(3),
                serial: "test".into(),
                wwn: "".into(),
                model: "test".into(),
            },
            firmware: Firmware::Uefi,
            filesystem: crate::Filesystem::Ext4,
            encrypt: false,
            encryption_password: String::new(),
            hostname: "nixos".into(),
            username: "alice".into(),
            full_name: "".into(),
            password: "long-enough-test-password".into(),
            locale: "en_US.UTF-8".into(),
            timezone: "Etc/UTC".into(),
            keyboard: "us".into(),
            super_key: Default::default(),
            desktops: vec![crate::Desktop::Plasma],
            default_desktop: crate::Desktop::Plasma,
            applications: crate::applications::default_selection(),
            copy_wifi: false,
            wifi_profiles: vec![],
            allow_unfree: true,
            swap: true,
            tuning: true,
            graphics: Default::default(),
            github_user: String::new(),
            ssh_keys: vec![],
            ssh_server: false,
            git_name: String::new(),
            git_email: String::new(),
            confirmation: String::new(),
        }
    }
    fn generate(request: crate::RawRequest) -> String {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Etc")).unwrap();
        std::fs::write(dir.path().join("Etc/UTC"), "TZif").unwrap();
        let settings = Settings {
            template_dir: "/unused".into(),
            zoneinfo: dir.path().to_string_lossy().into_owned(),
            state_version: "26.11".into(),
            kernel: Kernel::Latest,
            test_diagnostics: false,
        };
        let ids = Identities {
            encryption: None,
            bios_boot: None,
            root: "00000000-0000-4000-8000-000000000000".into(),
            efi: Some("0000-0000".into()),
            swap: Some("00000000-0000-4000-8000-000000000001".into()),
        };
        configuration(&request.parse(&settings).unwrap(), &ids).unwrap()
    }
    #[test]
    fn reference_system_shares_closure_relevant_settings() {
        let squash = |text: &str| text.split_whitespace().collect::<String>();
        let reference = squash(include_str!("../reference.nix"));
        let generated = squash(&generate(test_request()));
        for fragment in [
            "calamares.applications=",
            "calamares.desktops=",
            "calamares.tuning.enable=",
            "calamares.bootSplash.enable=true;",
            "boot.loader.systemd-boot.enable=true;",
            "boot.loader.efi.canTouchEfiVariables=true;",
            if cfg!(target_arch = "aarch64") {
                "config.calamares.arm64.kernelPackages"
            } else {
                "pkgs.linuxPackages_latest"
            },
            "options=[\"fmask=0077\"\"dmask=0077\"];",
            "calamares.zswap.enable=",
            "networking.networkmanager.enable=true;",
            "hardware.enableRedistributableFirmware=true;",
            "console.useXkbConfig=true;",
            "services.printing.enable=true;",
            "security.rtkit.enable=true;",
            "enable=true;alsa.enable=true;alsa.support32Bit=pkgs.stdenv.hostPlatform.isx86_64;pulse.enable=true;",
            "users.mutableUsers=true;",
            "users.users.root.initialHashedPassword=\"!\";",
            "extraGroups=[\"networkmanager\"\"wheel\"];",
            "hashedPasswordFile=\"/etc/nixos-secrets/user-password.hash\";",
            "nixpkgs.config.allowUnfree=",
        ] {
            assert!(generated.contains(fragment), "config.rs lacks {fragment}");
            assert!(
                reference.contains(fragment),
                "reference.nix lacks {fragment}"
            );
        }
    }
    #[test]
    fn github_step_writes_keys_server_and_git_identity() {
        const KEY: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIF8y4b2kcB5eEPbrb5tU80+lphiIk3o7v09PPFOqRtH3";
        let plain = generate(test_request());
        for absent in ["openssh", "programs.git", "github.com/"] {
            assert!(!plain.contains(absent), "{absent} without the GitHub step");
        }
        let mut request = test_request();
        request.github_user = "ada-l".into();
        request.ssh_keys = vec![format!("{KEY} ada@laptop")];
        request.ssh_server = true;
        request.git_name = "Ada \"${x}\" Lovelace".into();
        request.git_email = "ada@example.com".into();
        let text = generate(request);
        assert!(text.contains(&format!(
            "    # Public SSH keys of github.com/ada-l, fetched during installation.\n    openssh.authorizedKeys.keys = [\n      \"{KEY}\"\n    ];\n  }};\n"
        )));
        assert!(text.contains("settings.PasswordAuthentication = false;"));
        assert!(text.contains(
            "config.user = { name = \"Ada \\\"\\${x}\\\" Lovelace\"; email = \"ada@example.com\"; };"
        ));
        // Without keys the server accepts passwords: the only way to log in.
        let mut request = test_request();
        request.ssh_server = true;
        let text = generate(request);
        assert!(text.contains("  services.openssh.enable = true;\n"));
        assert!(!text.contains("PasswordAuthentication") && !text.contains("authorizedKeys"));
    }
    #[test]
    fn the_keyboard_step_puts_super_beside_the_space_bar() {
        let plain = generate(test_request());
        assert!(
            !plain.contains("xkb.options"),
            "the modifier keys stay as they are"
        );
        assert!(
            plain.contains(
                "  services.xserver.xkb.layout = \"us\";\n  console.useXkbConfig = true;\n"
            )
        );
        let mut request = test_request();
        request.keyboard = "de".into();
        request.super_key = SuperKey::SwapAlt;
        let text = generate(request);
        assert!(
            text.contains(
                "  services.xserver.xkb.layout = \"de\";\n  # Left Alt and Super swapped, so ❖ is just left of the space bar.\n  services.xserver.xkb.options = \"altwin:swap_lalt_lwin\";\n  console.useXkbConfig = true;\n"
            ),
            "{text}"
        );
        assert_eq!(
            SuperKey::from_xkb_options("altwin:swap_lalt_lwin"),
            Some(SuperKey::SwapAlt)
        );
        // From the wire: kebab-case, and absent in older requests. Genkan
        // swaps left Alt and Super only.
        let wire = |text: &str| serde_json::from_str::<SuperKey>(text).unwrap();
        assert_eq!(wire("\"swap-alt\""), SuperKey::SwapAlt);
        assert_eq!(wire("\"as-is\""), SuperKey::AsIs);
        for other in ["\"altwin:swap_lalt_lwin\"", "\"swap-control\""] {
            assert!(serde_json::from_str::<SuperKey>(other).is_err(), "{other}");
        }
        let mut value = serde_json::to_value(test_request()).unwrap();
        value.as_object_mut().unwrap().remove("super_key");
        let older: crate::RawRequest = serde_json::from_value(value).unwrap();
        assert_eq!(older.super_key, SuperKey::AsIs);
    }
    #[test]
    fn secrets_are_exclusive_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("hash");
        write_secret(&path, "$6$test").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write_secret(&path, "overwrite").is_err());
    }
}
