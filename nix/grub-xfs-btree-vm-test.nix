# Legacy BIOS GRUB upgrade on a disposable GPT disk with an XFS root.
{
  pkgs,
  patchedGrub,
  yukimiHelper,
}:
let
  device = "/dev/disk/by-id/virtio-SEKKA_GRUB_XFS_TEST";
  other = "/dev/disk/by-id/virtio-SEKKA_OTHER_DRIVE";
  rootUuid = "11111111-2222-4333-8444-555555555555";
  installedSystem =
    {
      generation,
      extra ? { },
    }:
    (pkgs.nixos {
      imports = [
        (pkgs.path + "/nixos/modules/profiles/minimal.nix")
      ]
      ++ pkgs.lib.optionals (generation >= 2) [
        ../modules/grub-fixes.nix
        # The full application catalog declares this Genkan option.
        {
          options.calamares.installUser = pkgs.lib.mkOption { type = pkgs.lib.types.str; };
          config.calamares.installUser = "installer";
        }
      ]
      ++ [ extra ];
      system.stateVersion = "26.11";
      system.switch.enable = true;
      # Pre-fix and post-fix Genkan installations both carry the application catalog manifest.
      environment.etc."installer-applications.json".text = "{}";
      fileSystems."/" = {
        device = "/dev/disk/by-uuid/${rootUuid}";
        fsType = "xfs";
      };
      boot.initrd.availableKernelModules = [
        "virtio_pci"
        "virtio_blk"
      ];
      # The kernel's init= selects stage 2 independently of the loaded initrd.
      # Record the running initrd's own generation in /run before switch-root.
      boot.initrd.systemd.services.record-grub-generation = {
        wantedBy = [ "initrd.target" ];
        before = [ "initrd.target" ];
        unitConfig.DefaultDependencies = false;
        serviceConfig.Type = "oneshot";
        script = ''
          echo ${toString generation} > /run/sekka-grub-generation
        '';
      };
      boot.kernelParams = [
        "console=ttyS0,115200"
        "panic=-1"
      ];
      networking.useDHCP = false;
      # Reaching this service requires the real stage-2 system on XFS.
      # After checking the target disk, the first generation upgrades itself.
      systemd.services.verify-grub-upgrade = {
        wantedBy = [ "multi-user.target" ];
        after = [
          "local-fs.target"
          "nix-daemon.socket"
        ];
        onFailure = [ "poweroff.target" ];
        serviceConfig = {
          Type = "oneshot";
          StandardOutput = "journal+console";
          StandardError = "journal+console";
        };
        path = [
          pkgs.coreutils
          pkgs.util-linux
        ];
        script = ''
          read -r initrd_generation < /run/sekka-grub-generation
          echo "GRUB loaded initrd generation $initrd_generation for system generation ${toString generation}"
          test "$initrd_generation" = "${toString generation}"
          test "$(findmnt -nro FSTYPE /)" = xfs
          test "$(findmnt -nro LABEL /)" = SEKKA_XFS
          test "$(readlink -f /run/current-system)" = "$(readlink -f /nix/var/nix/profiles/system-${toString generation}-link)"
          profile=/nix/var/nix/profiles/system
          boot_state() {
            readlink "$profile"
            sha256sum /boot/grub/{grub.cfg,state}
            if [[ -e /var/lib/yukimi/update.json ]]; then
              sha256sum /var/lib/yukimi/update.json
            fi
          }
          refused() {
            local before
            before=$(boot_state)
            if output=$("$@" 2>&1); then
              echo "Accepted a stale bootloader target: $*" >&2
              exit 1
            fi
            echo "$output"
            [[ "$output" == *"Refusing to install BIOS GRUB: /dev/vdb is not the disk containing"* ]]
            test "$(boot_state)" = "$before"
          }
          ${pkgs.lib.optionalString (generation == 1) ''
            read -r next < /var/lib/next-system
            read -r devices_next < /var/lib/devices-system
            read -r mirror_next < /var/lib/mirror-system
            # In the first run a different disk has taken the install-time name.
            if [[ ${other} -ef /dev/vdb ]]; then
              refused "$next/bin/switch-to-configuration" boot
              refused "$devices_next/bin/switch-to-configuration" boot
              [[ "$output" == *"replace /dev/vdb in boot.loader.grub.devices with"* ]]
              # A trailing slash names the same boot directory. Both the
              # target's installer and Yukimi must still check the disk.
              refused "$mirror_next/bin/switch-to-configuration" boot
              [[ "$output" == *"replace /dev/vdb in boot.loader.grub.mirroredBoots with"* ]]
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$mirror_next"
              ${pkgs.nix}/bin/nix-env --profile "$profile" --switch-generation 1
              refused ${yukimiHelper}/bin/yukimi-helper rollback 2
              [[ "$output" == *"choose generation 2 from the boot menu if it is listed"* ]]
              [[ "$output" != *"boot.loader."* ]]
              ${pkgs.nix}/bin/nix-env --profile "$profile" --delete-generations 2
              echo SEKKA_GRUB_XFS_BOOT_OK marker=refused
              exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
            fi
            test ${device} -ef /dev/vdb
            # A nonrecursive bind exposes the backing XFS root beneath the
            # read-only /nix/store mount. Keep NixOS's normal store mount.
            (
              root=/run/grub-xfs-root
              mkdir -p "$root"
              mount --bind / "$root"
              trap 'umount "$root"' EXIT
              printf -v payload '%0256d' 0
              for ((i = 0; i < 18000; i++)); do
                printf -v name '%032x-pkg-%05d' "$i" "$i"
                printf %s "$payload" > "$root/nix/store/$name"
              done
              test "$(stat -c %s "/nix/store/$name")" = 256
              sync -f "$root/nix/store"
            )
            ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$next"
            "$next/bin/switch-to-configuration" boot
          ''}
          ${pkgs.lib.optionalString (generation == 2) ''
            # The name is stale again, but GRUB is already current. The menu
            # still has to follow the generations; writing GRUB is refused.
            if [[ ${other} -ef /dev/vdb ]]; then
              read -r mirror_next < /var/lib/mirror-system
              read -r zfs_next < /var/lib/zfs-system
              read -r devices_next < /var/lib/devices-system
              read -r nodev_next < /var/lib/nodev-system
              update=/run/current-system/bin/switch-to-configuration
              rm /boot/grub/grub.cfg
              # nixos-rebuild sets 0 when it forces nothing; Yukimi sets nothing.
              NIXOS_INSTALL_BOOTLOADER=0 "$update" boot
              test -s /boot/grub/grub.cfg
              "$update" boot
              # The equivalent single-entry devices list also permits a menu update.
              "$devices_next/bin/switch-to-configuration" boot
              # Normalize only for guard selection. The installer's recorded
              # mount string still differs between /boot and /boot/.
              refused "$mirror_next/bin/switch-to-configuration" boot
              cp /boot/grub/state /run/grub-path-state
              sed -i '5c/boot/' /boot/grub/state
              rm /boot/grub/grub.cfg
              "$mirror_next/bin/switch-to-configuration" boot
              test -s /boot/grub/grub.cfg
              cp /run/grub-path-state /boot/grub/state
              refused env NIXOS_INSTALL_BOOTLOADER=1 "$update" boot
              # Changing GRUB variants (ZFS) changes config.system.build.grub and must be refused.
              refused "$zfs_next/bin/switch-to-configuration" boot
              # Rolling back via Yukimi to unguarded stock generation 1 would rewrite GRUB.
              refused ${yukimiHelper}/bin/yukimi-helper rollback 1
              # Generation 1 can't be reconfigured, so the message names the boot menu.
              [[ "$output" == *"choose generation 1 from the boot menu if it is listed"* ]]
              [[ "$output" != *"boot.loader."* ]]
              # Register two generations without activating either. Yukimi must
              # reject the ZFS variant before changing the selected profile.
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$zfs_next"
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$devices_next"
              test "$(readlink "$profile")" = "system-4-link"
              # The profile link exists, but no menu rewrite has listed generation 3.
              test -e "$profile-3-link"
              grep -Fq ' - Configuration 1 (' /boot/grub/grub.cfg
              [[ "$(< /boot/grub/grub.cfg)" != *" - Configuration 3 ("* ]]
              refused ${yukimiHelper}/bin/yukimi-helper rollback 3
              [[ "$output" == *"choose generation 3 from the boot menu if it is listed"*"If it is missing,"* ]]
              [[ "$output" != *"boot.loader."* ]]
              # Rolling back between generations sharing the installed GRUB is menu-only.
              ${yukimiHelper}/bin/yukimi-helper rollback 2
              test "$(readlink "$profile")" = "system-2-link"
              cp /boot/grub/state /run/grub-state
              # Bash drops the NUL, but Perl sees a changed EFI field and
              # would reinstall GRUB on the other disk.
              sed -i '3s/$/\x00/' /boot/grub/state
              refused "$update" boot
              refused ${yukimiHelper}/bin/yukimi-helper rollback 2
              cp /run/grub-state /boot/grub/state
              # A JSON boolean is not the empty EFI package path recorded by GRUB.
              sed -i 's/"grubEfi":""/"grubEfi":false/' /boot/grub/state
              grep -F '"grubEfi":false' /boot/grub/state
              refused "$update" boot
              # Explicit nulls must trigger the same disk check in Yukimi as
              # in the installer, before deleting a generation still in the menu.
              grep -Fq ' - Configuration 1 (' /boot/grub/grub.cfg
              gen1=$(readlink "$profile-1-link")
              for key in grubEfi extraGrubInstallArgs; do
                sed -E "6s/\"$key\":(\"\"|\\[\\])/\"$key\":null/" /run/grub-state > /boot/grub/state
                grep -Fq "\"$key\":null" /boot/grub/state
                refused "$update" boot
                refused ${yukimiHelper}/bin/yukimi-helper delete 1
                test "$(readlink "$profile-1-link")" = "$gen1"
              done
              cp /run/grub-state /boot/grub/state
              # GRUB records nodev in its state but skips it when writing disks.
              refused "$nodev_next/bin/switch-to-configuration" boot
              # Changing device instead would leave /dev/vdb in the list.
              [[ "$output" == *"replace /dev/vdb in boot.loader.grub.devices with"* ]]
              sed -i 's/"extraGrubInstallArgs":\[\]/"extraGrubInstallArgs":["--old"]/' /boot/grub/state
              grep -F -- --old /boot/grub/state
              refused "$update" boot
              refused ${yukimiHelper}/bin/yukimi-helper rollback 2
              # Yukimi sees the merged device list. Its repair must replace
              # the old path, even when the scalar option is "nodev".
              cp /run/grub-state /boot/grub/state
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$nodev_next"
              refused ${yukimiHelper}/bin/yukimi-helper delete 1
              test -e "$profile-1-link"
              [[ "$output" == *"replace /dev/vdb"*"existing boot.loader.grub"*"Do not add a second target"* ]]
              # The installer compares sets, including nodev. A missing
              # entry still matters, but order and repetition do not.
              sed -i '4cnodev,,/dev/vdb' /boot/grub/state
              refused "$nodev_next/bin/switch-to-configuration" boot
              sed -i '4cnodev,/dev/vdb' /boot/grub/state
              rm /boot/grub/grub.cfg
              "$nodev_next/bin/switch-to-configuration" boot
              test -s /boot/grub/grub.cfg
              ${pkgs.nix}/bin/nix-env --profile "$profile" --switch-generation 2
              sed -i '4cnodev,/dev/vdb,nodev' /boot/grub/state
              ${yukimiHelper}/bin/yukimi-helper rollback 5
              test "$(readlink "$profile")" = "system-5-link"
              echo SEKKA_GRUB_XFS_BOOT_OK marker=menu
              exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
            fi
          ''}
          echo SEKKA_GRUB_XFS_BOOT_OK marker=gen${toString generation}
          ${pkgs.systemd}/bin/systemctl --no-block poweroff
        '';
      };
      boot.loader.timeout = 0;
      boot.loader.grub = {
        enable = true;
        # Existing Genkan configuration, unchanged across the update.
        device = pkgs.lib.mkDefault "/dev/vdb";
        splashImage = null;
        extraConfig = ''
          serial --unit=0 --speed=115200
          terminal_output serial console
        '';
      };
    }).config.system.build.toplevel;
  stockSystem = installedSystem { generation = 1; };
  patchedSystem = installedSystem { generation = 2; };
  devicesSystem = installedSystem {
    generation = 2;
    extra = {
      boot.loader.grub.device = "";
      boot.loader.grub.devices = [ "/dev/vdb" ];
    };
  };
  zfsSystem = installedSystem {
    generation = 2;
    extra.boot.loader.grub.zfsSupport = true;
  };
  mirrorSystem = installedSystem {
    generation = 2;
    extra.boot.loader.grub = {
      device = "";
      mirroredBoots = [
        {
          path = "/boot/";
          devices = [ "/dev/vdb" ];
        }
      ];
    };
  };
  nodevSystem = installedSystem {
    generation = 2;
    extra.boot.loader.grub = {
      device = "nodev";
      devices = [ "/dev/vdb" ];
    };
  };
in
pkgs.testers.runNixOSTest {
  name = "grub-xfs-btree-vm";
  globalTimeout = 900;
  nodes.machine = {
    boot.supportedFilesystems = [ "xfs" ];
    virtualisation = {
      memorySize = 2048;
      additionalPaths = [
        stockSystem
        patchedSystem
        devicesSystem
        mirrorSystem
        zfsSystem
        nodevSystem
      ];
      cores = 2;
      emptyDiskImages = [
        {
          size = 6144;
          driveConfig.deviceExtraOpts.serial = "SEKKA_GRUB_XFS_TEST";
        }
        {
          size = 128;
          driveConfig.deviceExtraOpts.serial = "SEKKA_OTHER_DRIVE";
        }
      ];
    };
    nix.enable = true;
    nix.settings.experimental-features = [ "nix-command" ];
    environment.systemPackages = [
      pkgs.nixos-install
      pkgs.parted
      pkgs.xfsprogs
      pkgs.util-linux
    ];
  };
  testScript = ''
    import json
    import subprocess

    disk_by_id = "${device}"
    other = "${other}"
    qemu = "${pkgs.qemu_kvm}/bin/qemu-system-x86_64"

    def boot(marker: str, swapped: bool = False) -> None:
        # Only the two disposable disks, no installer, store share or network.
        disks = [
            ("empty0", "SEKKA_GRUB_XFS_TEST", 1),
            ("empty1", "SEKKA_OTHER_DRIVE", 2),
        ]
        args = [qemu, "-enable-kvm", "-machine", "pc", "-m", "2048", "-nic", "none",
                "-display", "none", "-serial", "stdio", "-monitor", "none", "-no-reboot"]
        for disk, serial, index in (disks if swapped else disks[::-1]):
            args += [
                "-drive", f"file={machine.state_dir}/{disk}.qcow2,format=qcow2,if=none,id={disk}",
                "-device", f"virtio-blk-pci,drive={disk},serial={serial},bootindex={index}",
            ]
        result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True, timeout=180)
        log = result.stdout
        print(log)
        assert result.returncode == 0 and "Power down" in log
        assert "invalid number of XFS" not in log and "Kernel panic" not in log
        assert f"SEKKA_GRUB_XFS_BOOT_OK marker={marker}" in log

    def installed_grub(expected: str) -> str:
        state = machine.succeed("cat /mnt/boot/grub/state").splitlines()
        assert json.loads(state[5])["grub"] == expected, state
        machine.succeed(f"cmp /mnt/boot/grub/i386-pc/xfs.mod {expected}/lib/grub/i386-pc/xfs.mod")
        return machine.succeed(f"sha256sum {disk_by_id}-part1").split()[0]

    machine.start()
    machine.wait_for_unit("multi-user.target")
    assert machine.succeed(f"readlink -f {disk_by_id}").strip() == "/dev/vdb"
    # Give the second disk a valid GRUB embedding area. An update that
    # blindly uses the old name could otherwise fail without writing to it.
    machine.succeed(
        f"parted -s {other} -- mklabel gpt mkpart bios_grub 1MiB 3MiB set 1 bios_grub on "
        "mkpart data ext4 3MiB 100%"
    )
    machine.succeed("udevadm settle")
    other_before = machine.succeed(f"sha256sum {other}")
    machine.succeed(
        f"parted -s {disk_by_id} -- mklabel gpt "
        "mkpart bios_grub 1MiB 3MiB set 1 bios_grub on "
        "mkpart root xfs 3MiB 100%"
    )
    machine.succeed("udevadm settle")
    root_part = f"{disk_by_id}-part2"
    machine.succeed(f"mkfs.xfs -f -m uuid=${rootUuid} -L SEKKA_XFS {root_part}")
    machine.succeed(
        f"udevadm trigger --action=change --settle {root_part}",
        f"test {root_part} -ef /dev/disk/by-uuid/${rootUuid}",
        f"mkdir -p /mnt && mount -t xfs {root_part} /mnt",
    )
    machine.succeed(
        "nixos-install --root /mnt --no-channel-copy --no-root-passwd --system ${stockSystem}",
        "nix copy --no-check-sigs --to 'local?root=/mnt' ${patchedSystem} ${devicesSystem} ${mirrorSystem} ${zfsSystem} ${nodevSystem}",
        "echo ${patchedSystem} > /mnt/var/lib/next-system",
        "echo ${devicesSystem} > /mnt/var/lib/devices-system",
        "echo ${mirrorSystem} > /mnt/var/lib/mirror-system",
        "echo ${zfsSystem} > /mnt/var/lib/zfs-system",
        "echo ${nodevSystem} > /mnt/var/lib/nodev-system",
    )
    initrd1 = machine.succeed("readlink -f ${stockSystem}/initrd").strip()
    initrd2 = machine.succeed("readlink -f ${patchedSystem}/initrd").strip()
    assert initrd1 != initrd2, (initrd1, initrd2)
    old_core = installed_grub("${pkgs.grub2}")
    machine.succeed("umount -R /mnt")
    machine.shutdown()
    boot("refused", swapped=True)
    boot("gen1")

    machine.start()
    machine.wait_for_unit("multi-user.target")
    assert machine.succeed(f"sha256sum {other}") == other_before, "GRUB changed the wrong disk"
    machine.succeed(f"mount {root_part} /mnt")
    new_core = installed_grub("${patchedGrub}")
    assert old_core != new_core, "The embedded BIOS GRUB image was not replaced on upgrade"
    machine.succeed("umount /mnt")
    info = machine.succeed(
        f"xfs_db -r {root_part} -c 'path /nix/store' -c 'p core.format core.forkoff'"
    )
    assert "core.format = 3 (btree)" in info, info
    machine.shutdown()
    boot("gen2")

    boot("menu", swapped=True)

    machine.start()
    machine.wait_for_unit("multi-user.target")
    assert machine.succeed(f"sha256sum {other}") == other_before, "GRUB changed the wrong disk"
    core = machine.succeed(f"sha256sum {disk_by_id}-part1").split()[0]
    assert core == new_core, "A menu update rewrote GRUB"
    # Exercise the guard inside nixos-install's chroot on a fresh filesystem.
    machine.succeed(
        f"mkfs.xfs -f -m uuid=${rootUuid} -L SEKKA_XFS {root_part}",
        f"udevadm trigger --action=change --settle {root_part}",
        f"mount {root_part} /mnt",
        "nixos-install --root /mnt --no-channel-copy --no-root-passwd --system ${patchedSystem}",
    )
    installed_grub("${patchedGrub}")
    machine.succeed("umount -R /mnt")
    machine.shutdown()
  '';
}
