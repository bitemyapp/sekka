// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn legacy() -> Contract {
    serde_json::from_value(json!({
        "mode":"legacy", "devices":["/dev/vdb"], "rootUuid":"11111111-2222-4333-8444-555555555555",
        "bootPath": "/boot", "configurationLimit":100, "efiMountPoint":"/boot", "grub":"/nix/store/grub",
        "extraConfig":"", "extraPerEntryConfig":"", "extraEntries":"",
        "grubName":"grub","grubVersion":"2.12", "target":"i386-pc","args":[], "forceInstall":true,
        "renderer":"/nix/store/renderer", "program":"/nix/store/program", "utilLinux":"/nix/store/util/bin"
    })).unwrap()
}

fn decide(contract: &Contract, state: Option<&[u8]>, configured: u64) -> Result<Plan> {
    contract.validate()?;
    Plan::decide(
        Path::new("/nix/store/system"),
        contract,
        &disk::fixture(1),
        state,
        false,
        |_| Ok(configured),
    )
}

#[test]
fn literal_aliases_are_one_constraint_and_nodev_is_never_a_disk() {
    let mut c = legacy();
    c.devices = vec!["nodev".into(), "/dev/vdb".into(), "/dev//./vdb".into()];
    c.boot_path = "/boot/".into();
    let valid = decide(&c, None, 1).unwrap();
    assert!(valid.action == Action::Install);
    assert!(decide(&c, None, 9).is_err());
    assert!(
        String::from_utf8(valid.record)
            .unwrap()
            .contains("\nnodev,/dev/vdb,/dev//./vdb\n")
    );
    c.devices.push("/dev/vdc".into());
    assert!(c.validate().is_err());
    c.mode = Mode::Managed;
    assert!(c.validate().is_err());
    c.devices = vec!["nodev".into()];
    assert!(decide(&c, None, 9).unwrap().action == Action::Install);
    c.mode = Mode::Legacy;
    assert!(c.validate().is_err());
}

#[test]
fn one_embedded_loader_has_one_state_directory() {
    let mut c = legacy();
    for path in ["/boot", "/boot/", "//boot/.", "/./boot//"] {
        c.boot_path = path.into();
        c.validate().unwrap();
        assert_eq!(c.directory().as_os_str(), "/boot/grub");
        let record = String::from_utf8(c.record(&disk::fixture(1).identity)).unwrap();
        let fields: serde_json::Value =
            serde_json::from_str(record.lines().nth(5).unwrap()).unwrap();
        assert_eq!(fields["sekka"]["bootPath"], path);
    }
    for path in ["/boot1", "/boot1/", "/boot/../boot", "/boot/subdir", "boot"] {
        c.boot_path = path.into();
        assert!(
            c.validate()
                .unwrap_err()
                .to_string()
                .contains("calamares.grubOnBootDisk = false")
        );
    }
}

#[test]
fn managed_menu_allows_serial_setup_but_no_selection_or_entry_scripts() {
    let mut c = legacy();
    c.extra_config = "\n  # Serial console\nserial --unit=0 --speed=115200\n\
                      terminal_input --append serial\nterminal_output serial console\n"
        .into();
    c.validate().unwrap();
    for line in [
        "set default=1",
        "terminal_output serial; set default=1",
        "serial --unit=0\\",
        "# console\rset default=1",
        "# continuation\\",
        "terminal_input ${terminal}",
        "source /boot/custom.cfg",
        "menuentry 'earlier' {}",
    ] {
        let mut invalid = legacy();
        invalid.extra_config = format!("{}{line}", c.extra_config);
        assert!(
            invalid
                .validate()
                .unwrap_err()
                .to_string()
                .contains("calamares.grubOnBootDisk = false"),
            "{line}"
        );
    }
    c.extra_per_entry_config = "set root=(hd1)".into();
    assert!(c.validate().is_err());
    // NixOS appends extraEntries as a top-level script even when ordered last.
    let mut custom = legacy();
    custom.extra_entries = "set default=1\nmenuentry 'Other' {}".into();
    assert!(custom.validate().is_err());
}

#[test]
fn no_path_or_argument_can_redirect_a_write() {
    let mut c = legacy();
    c.validate().unwrap();
    for arg in [
        "--boot-directory=/etc",
        "--target=x86_64-efi",
        "-d",
        "/dev/vdc",
        "--modules=../evil",
        "--force",
    ] {
        c.args = vec![arg.into()];
        assert!(c.validate().is_err());
    }
    c.args.clear();
    for path in ["/", "/boot/../etc", "relative"] {
        c.boot_path = path.into();
        assert!(c.validate().is_err());
    }
}

#[test]
fn native_fields_are_readable_but_only_complete_managed_success_permits_menu() {
    let c = legacy();
    let record = String::from_utf8(decide(&c, None, 1).unwrap().record).unwrap();
    let prefix = "grub\n2.12\nno\n/dev/vdb\n/boot\n";
    let fields: serde_json::Value =
        serde_json::from_str(record.strip_prefix(prefix).unwrap()).unwrap();
    assert_eq!(fields["grub"], "/nix/store/grub");
    assert_eq!(fields["grubEfi"], "");
    assert_eq!(fields["extraGrubInstallArgs"], json!([]));
    assert_eq!(fields["sekka"]["version"], 1);

    let native = format!(
        "{prefix}{}\n",
        json!({"grub":"/nix/store/grub","grubEfi":"","extraGrubInstallArgs":[]})
    );
    for changed in [
        native,
        record.replace("\nno\n", "\nno\0\n"),
        record.replace("\"grubEfi\":\"\"", "\"grubEfi\":false"),
        record.replace("\"version\":1", "\"version\":2"),
        format!("{prefix}null\n"),
        "truncated".into(),
    ] {
        assert!(decide(&c, Some(changed.as_bytes()), 1).unwrap().action == Action::Install);
        assert!(decide(&c, Some(changed.as_bytes()), 9).is_err());
    }
    assert!(decide(&c, Some(record.as_bytes()), 9).unwrap().action == Action::Menu);
}

#[test]
fn renumbering_is_menu_only_but_changed_identity_or_package_needs_verification() {
    let mut c = legacy();
    let first = decide(&c, None, 1).unwrap();
    let state = Some(first.record.as_slice());
    let top = Path::new("/nix/store/system");
    let menu = Plan::decide(top, &c, &disk::fixture(9), state, false, |_| {
        panic!("menu must not resolve stale target")
    })
    .unwrap();
    assert!(menu.action == Action::Menu);
    let different = String::from_utf8(first.record.clone())
        .unwrap()
        .replace("b62c9cfc", "a62c9cfc");
    assert!(decide(&c, Some(different.as_bytes()), 9).is_err());
    c.grub = "/nix/store/grub-zfs".into();
    assert!(decide(&c, state, 9).is_err());
    assert!(decide(&c, state, 1).unwrap().action == Action::Install);
}

#[test]
fn force_flag_is_not_a_reinstall_request_and_refresh_can_never_install() {
    let c = legacy();
    assert!(c.force_install);
    let first = decide(&c, None, 1).unwrap();
    let state = Some(first.record.as_slice());
    let menu = decide(&c, state, 9).unwrap();
    assert!(menu.authorize(true, Some(&menu.expectation)).is_ok());
    assert!(!forced(Some("0"), None));
    for request in [forced(Some("1"), None), forced(Some("0"), Some("1"))] {
        let plan = Plan::decide(
            Path::new("/nix/store/system"),
            &c,
            &disk::fixture(1),
            state,
            request,
            |_| Ok(1),
        )
        .unwrap();
        assert!(plan.action == Action::Install);
        assert!(plan.authorize(false, Some(&menu.expectation)).is_err());
        assert!(plan.authorize(true, None).is_err());
        assert!(plan.authorize(true, Some(&plan.expectation)).is_err());
    }
}

#[test]
fn expectations_bind_generation_observation_and_previous_state_even_for_same_action() {
    let c = legacy();
    let token = decide(&c, None, 1).unwrap().expectation;
    for (top, dev, state) in [
        ("other", 1, None),
        ("system", 9, None),
        ("system", 1, Some(b"damaged".as_slice())),
    ] {
        let plan = Plan::decide(
            &Path::new("/nix/store").join(top),
            &c,
            &disk::fixture(dev),
            state,
            false,
            |_| Ok(dev),
        )
        .unwrap();
        assert!(plan.authorize(false, Some(&token)).is_err());
    }
}

#[test]
fn missing_legacy_device_is_a_constraint_even_with_no_previous_state() {
    let error = Plan::decide(
        Path::new("/nix/store/system"),
        &legacy(),
        &disk::fixture(1),
        None,
        false,
        |_| bail!("device absent"),
    )
    .err()
    .unwrap()
    .to_string();
    assert!(error.contains("/dev/vdb is not the disk containing"));
    assert!(error.contains("calamares.grubOnBootDisk = true"));
    assert!(error.contains("/dev/disk/by-id"));
}

#[test]
fn refresh_and_stale_expectations_do_not_reach_a_writer() {
    let c = legacy();
    let install = decide(&c, None, 1).unwrap();
    let menu = decide(&c, Some(&install.record), 9).unwrap();
    let dir = env::temp_dir().join(format!("grub-no-write-{}", std::process::id()));
    let never = || panic!("unexpected mutation");
    let mut rendered = false;
    menu.execute(
        &dir,
        true,
        Some(&menu.expectation),
        || {
            rendered = true;
            Ok(())
        },
        never,
        |()| Ok(()),
    )
    .unwrap();
    assert!(rendered);
    assert!(
        install
            .execute(
                &dir,
                true,
                Some(&install.expectation),
                never,
                never,
                |()| panic!()
            )
            .is_err()
    );
    assert!(
        install
            .execute(
                &dir,
                false,
                Some(&menu.expectation),
                never,
                never,
                |()| panic!()
            )
            .is_err()
    );
    assert!(!dir.exists());
}

#[test]
fn interrupted_write_or_render_never_publishes_success_or_retries() {
    // Only scratch files and injected operations. No probes or installer.
    let plan = decide(&legacy(), Some(b"original"), 1).unwrap();
    for phase in ["pending", "write", "render", "publish", "complete"] {
        let dir = env::temp_dir().join(format!("grub-{phase}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert!(read_state(&dir).unwrap().is_none());
        let pending = dir.join("state.sekka-pending");
        let state = dir.join("state");
        fs::write(&state, b"original").unwrap();
        if phase == "pending" {
            File::create(&pending).unwrap();
        }
        let mut wrote = false;
        let mut rendered = false;
        let result = plan.execute(
            &dir,
            false,
            Some(&plan.expectation),
            || {
                rendered = true;
                ensure!(phase != "render", "simulated candidate rejection");
                Ok(())
            },
            || {
                assert!(read_state(&dir).is_err());
                assert_eq!(fs::read(&pending)?, plan.record);
                wrote = true;
                ensure!(phase != "write", "simulated partial install");
                Ok(())
            },
            |()| {
                if phase == "publish" {
                    // A directory cannot be replaced by the receipt rename.
                    fs::remove_file(&state)?;
                    fs::create_dir(&state)?;
                }
                Ok(())
            },
        );
        assert_eq!(wrote, !matches!(phase, "pending" | "render"));
        assert!(rendered);
        if phase == "render" {
            assert!(result.is_err());
            assert!(!pending.exists());
            assert_eq!(read_state(&dir).unwrap().unwrap(), b"original");
        } else if phase == "complete" {
            result.unwrap();
            assert_eq!(read_state(&dir).unwrap().unwrap(), plan.record);
            assert!(!pending.exists());
        } else {
            assert!(result.is_err());
            assert!(read_state(&dir).is_err());
            assert!(commit(&dir, b"retry", || panic!("must not retry")).is_err());
            if phase != "publish" {
                assert_eq!(fs::read(&state).unwrap(), b"original");
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
