# Legacy BIOS GRUB upgrade on a disposable GPT disk with an XFS root.
{
  pkgs,
  patchedGrub,
  yukimiHelper,
  # Optional old package from a separate pre-contract checkout.
  legacyYukimiHelper ? null,
}:
let
  device = "/dev/disk/by-id/virtio-SEKKA_GRUB_XFS_TEST";
  other = "/dev/disk/by-id/virtio-SEKKA_OTHER_DRIVE";
  clone = "/dev/disk/by-id/virtio-SEKKA_CLONE_DRIVE";
  rootUuid = "11111111-2222-4333-8444-555555555555";
  # Unmodified NixOS installer, fed the identical loader and nodev mirror.
  # This exercises native consumption of the new six-line record safely.
  nativeRenderer =
    (pkgs.nixos {
      nixpkgs.overlays = [ (import ./overlays/grub.nix) ];
      system.stateVersion = "26.11";
      fileSystems."/" = {
        device = "/dev/disk/by-uuid/${rootUuid}";
        fsType = "xfs";
      };
      boot.loader.grub = {
        enable = true;
        splashImage = null;
        mirroredBoots = [
          {
            path = "/boot";
            devices = [ "nodev" ];
          }
        ];
      };
    }).config.system.build.installBootLoader;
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
      # Compare stock and managed menu contents for the same specialisation.
      specialisation = pkgs.lib.optionalAttrs (generation != 2) {
        recovery.configuration.boot.kernelParams = [ "sekka-recovery" ];
      };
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
          pkgs.diffutils
          pkgs.jq
          pkgs.util-linux
        ];
        script = ''
          read -r initrd_generation < /run/sekka-grub-generation
          echo "GRUB loaded initrd generation $initrd_generation for system generation ${toString generation}"
          test "$initrd_generation" = "${toString generation}"
          test "$(findmnt -nro FSTYPE /)" = xfs
          test "$(findmnt -nro LABEL /)" = SEKKA_XFS
          profile=/nix/var/nix/profiles/system
          current=$(readlink -f /run/current-system)
          test "$current" = "$(readlink -f "$profile-${if generation == 2 then "2" else "1"}-link")"
          helper=${yukimiHelper}/bin/yukimi-helper
          receipt=/var/lib/yukimi/update.json
          grub_state() {
            sha256sum /boot/grub/{grub.cfg,state} ${device}-part1
          }
          boot_state() {
            readlink "$profile" "$profile"-*-link
            grub_state
            if [[ -e $receipt ]]; then
              sha256sum "$receipt"
            fi
          }
          refused() {
            local reason=$1 before output
            shift
            before=$(boot_state)
            if output=$("$@" 2>&1); then
              echo "Unexpectedly accepted: $*" >&2
              exit 1
            fi
            echo "$output"
            [[ "$output" == *"$reason"* ]]
            test "$(boot_state)" = "$before"
            test ! -e /boot/grub/state.sekka-pending
            test ! -e /nix/var/nix/gcroots/yukimi-recovery
          }
          ${pkgs.lib.optionalString (generation == 1) ''
            # A one-shot selection boots this payload under the new loader.
            # Never activate its old writer or make it the persistent default.
            if [[ $(readlink "$profile") == system-2-link ]]; then
              test "$(readlink -f "$profile")" != "$current"
              echo SEKKA_GRUB_XFS_BOOT_OK marker=legacy
              exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
            fi
            read -r next < /var/lib/next-system
            jq -e '."computer.sekka.boot.v1".mode == "legacy"' "$next/boot.json"
            if ! [[ ${device} -ef /dev/vdb ]]; then
              if [[ ! -e /dev/vdb ]]; then
                refused GRUB "$next/bin/switch-to-configuration" boot
                echo SEKKA_GRUB_XFS_BOOT_OK marker=absent
                exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
              fi
              test ${other} -ef /dev/vdb
              for variant in next devices mirror nodev aliases; do
                read -r target < "/var/lib/$variant-system"
                refused "not the disk containing" "$target/bin/switch-to-configuration" boot
              done
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$next"
              ${pkgs.nix}/bin/nix-env --profile "$profile" --switch-generation 1
              refused GRUB "$helper" rollback 2
              ${pkgs.lib.optionalString (legacyYukimiHelper != null) ''
                # The old caller moves the profile before activation. The new
                # installer can still protect the menu and the physical disks.
                before=$(grub_state)
                if output=$(${legacyYukimiHelper}/bin/yukimi-helper rollback 2 2>&1); then
                  exit 1
                fi
                echo "$output"
                [[ "$output" == *"not the disk containing"* ]]
                test "$(readlink "$profile")" = system-2-link
                jq -e '.state == "activating"' "$receipt"
                test "$(grub_state)" = "$before"
                ${pkgs.nix}/bin/nix-env --profile "$profile" --switch-generation 1
                mv "$receipt" "$receipt.interrupted"
                echo SEKKA_GRUB_XFS_OLD_HELPER_RECOVERED
              ''}
              ${pkgs.nix}/bin/nix-env --profile "$profile" --delete-generations 2
              echo SEKKA_GRUB_XFS_BOOT_OK marker=refused
              exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
            fi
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
            # A failed old appender must not silently drop the recovery
            # archive or publish a menu without it, even on first migration.
            archive=/boot/kernels/$(basename "$current")-secrets
            saved_archive=$(sha256sum "$archive")
            mv /var/lib/recovery-test /run/recovery-test
            refused "missing initrd secrets" "$next/bin/switch-to-configuration" boot
            test "$(sha256sum "$archive")" = "$saved_archive"
            # A successful appender followed by a rejected kernel copy
            # must also leave the previous menu's archive untouched.
            echo changed > /var/lib/recovery-test
            initrd=$(readlink -f "$next/initrd")
            relative=''${initrd#/nix/store/}
            copied=/boot/kernels/''${relative//\//-}
            test -s "$copied"
            echo truncated > "$copied"
            refused "invalid copied initrd" "$next/bin/switch-to-configuration" boot
            test "$(sha256sum "$archive")" = "$saved_archive"
            test "$(echo /boot/kernels/*-secrets*)" = "$archive"
            rm "$copied"
            mv /run/recovery-test /var/lib/recovery-test
            "$next/bin/switch-to-configuration" boot
            test ! -e "$archive"
          ''}
          ${pkgs.lib.optionalString (generation >= 2) ''
            program=$(jq -er '."computer.sekka.boot.v1".program' "$current/boot.json")
            update="$current/bin/switch-to-configuration"
            "$program" plan "$current" | jq -e '.action == "menu"'
          ''}
          ${pkgs.lib.optionalString (generation == 2) ''
            # Refuse the old writer even when its configured disk is correct.
            grep -Fq ' - Configuration 1 (' /boot/grub/grub.cfg
            refused "boot menu" "$helper" rollback 1
            if [[ ${device} -ef /dev/vdb ]]; then
              # All configurations -> generation 1 -> Default.
              ${patchedGrub}/bin/grub-reboot '1>1>0'
            else
              test ${other} -ef /dev/vdb
              if [[ -L $profile-4-link ]]; then
                test "$(readlink "$profile")" = system-2-link
                test ! -L "$profile-3-link"
                echo SEKKA_GRUB_XFS_BOOT_OK marker=cleanup
                exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
              fi
              read -r zfs_next < /var/lib/zfs-system
              read -r devices_next < /var/lib/devices-system
              # The child still inherits grub.devices on this pin. Its
              # installer must not reach the old writer on the wrong disk.
              refused "parent generation" "$devices_next/specialisation/recovery/bin/switch-to-configuration" boot
              for path in /boot /boot/grub /boot/kernels /boot/grub/state /boot/grub/i386-pc /boot/kernels/*-secrets.*; do
                mount --bind "$path" "$path"
                refused "mount point" "$update" boot
                umount "$path"
              done
              # The renderer alone can stage a candidate, never publish it
              # or write state, even with a missing record and force set.
              renderer=$(jq -er '."computer.sekka.boot.v1".renderer' "$current/boot.json")
              mv /boot/grub/state /run/grub-state
              rm /boot/grub/grub.cfg
              SEKKA_GRUB_ARCHIVE_ID=$(cat /proc/sys/kernel/random/uuid) NIXOS_INSTALL_BOOTLOADER=1 "$renderer" "$current"
              grep -Fq 'sekka-recovery' /boot/grub/grub.cfg.tmp
              test ! -e /boot/grub/grub.cfg
              test ! -e /boot/grub/state
              cp /run/grub-state /boot/grub/state
              NIXOS_INSTALL_BOOTLOADER=0 "$update" boot
              test -s /boot/grub/grub.cfg
              "$devices_next/bin/switch-to-configuration" boot
              cmp /run/grub-state /boot/grub/state
              refused GRUB env NIXOS_INSTALL_BOOTLOADER=1 "$update" boot
              refused GRUB env NIXOS_INSTALL_GRUB=1 "$update" boot
              refused GRUB "$zfs_next/bin/switch-to-configuration" boot

              # Register two generations without activating either. The new
              # helper must reject the variant requiring an install before
              # selecting it. A compatible rollback only needs a new menu.
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$zfs_next"
              ${pkgs.nix}/bin/nix-env --profile "$profile" --set "$devices_next"
              test "$(readlink "$profile")" = system-4-link
              test -e "$profile-3-link"
              saved=/var/lib/yukimi/configurations/generation-3
              mkdir -p "$saved"
              echo fixture > "$saved/flake.lock"
              [[ "$(< /boot/grub/grub.cfg)" != *" - Configuration 3 ("* ]]
              refused GRUB "$helper" rollback 3
              "$helper" rollback 2
              test "$(readlink "$profile")" = system-2-link
              grep -Fq ' - Configuration 3 (' /boot/grub/grub.cfg

              # A damaged install record invalidates both rollback and cleanup
              # preflight. Preserve all links and the previous receipt.
              printf 'damaged\n' > /boot/grub/state
              refused GRUB "$update" boot
              refused GRUB "$helper" rollback 4
              refused GRUB "$helper" delete 3
              test "$(readlink -f "$profile-3-link")" = "$zfs_next"
              test "$(< "$saved/flake.lock")" = fixture
              cp /run/grub-state /boot/grub/state
              "$helper" delete 3
              test ! -L "$profile-3-link"
              test ! -e "$saved"
              [[ "$(< /boot/grub/grub.cfg)" != *" - Configuration 3 ("* ]]
              grep -Fq ' - Configuration 1 (' /boot/grub/grub.cfg
              cmp /run/grub-state /boot/grub/state
              echo SEKKA_GRUB_XFS_BOOT_OK marker=menu
              exec ${pkgs.systemd}/bin/systemctl --no-block poweroff
            fi
          ''}
          ${pkgs.lib.optionalString (generation == 3) ''
            # Fresh managed intent follows the actual root disk after renumbering.
            test ${other} -ef /dev/vdb
            jq -e '."computer.sekka.boot.v1".mode == "managed"' "$current/boot.json"
            token=$("$program" plan "$current" | jq -er '.expectation')
            refused expectation env SEKKA_GRUB_EXPECTATION="$token" NIXOS_INSTALL_BOOTLOADER=1 "$update" boot
            refused GRUB env NIXOS_INSTALL_GRUB=1 "$program" refresh-menu "$current"
            refused "another NixOS activation" flock /run/nixos/switch-to-configuration.lock "$program" refresh-menu "$current"
            # A stock nodev activation must accept the managed record as
            # current. Only a forced native rewrite drops the proof.
            cp /boot/grub/state /run/managed-state
            ${nativeRenderer} "$current"
            cmp /run/managed-state /boot/grub/state
            NIXOS_INSTALL_BOOTLOADER=1 ${nativeRenderer} "$current"
            tail -n 1 /boot/grub/state | jq -e '.grub == "${patchedGrub}" and (has("sekka") | not)'
            "$program" plan "$current" | jq -e '.action == "install"'
            refused expectation env SEKKA_GRUB_EXPECTATION="$token" "$update" boot
            NIXOS_INSTALL_BOOTLOADER=1 "$update" boot
            "$program" plan "$current" | jq -e '.action == "menu"'
            # Introduce the conflicting UUID only after Linux has mounted the
            # intended root, on a third disk reserved for this negative case.
            ${pkgs.xfsprogs}/bin/mkfs.xfs -f -m uuid=${rootUuid} ${clone}
            test "$(blkid -p -s UUID -o value ${clone})" = ${rootUuid}
            refused GRUB env NIXOS_INSTALL_BOOTLOADER=1 "$update" boot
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
  stockSystem = installedSystem {
    generation = 1;
    extra = {
      # Stock GRUB can already hit the XFS bug on the very first boot.
      # Keep this upgrade source independent of /nix/store directory size.
      boot.loader.grub.copyKernels = true;
      boot.initrd.secrets."/etc/sekka-recovery-test" = "/var/lib/recovery-test";
      # Upstream treats every child as current and would abort before
      # the Rust check for the older parent's missing archive runs.
      specialisation.recovery.configuration.boot.initrd.secrets = pkgs.lib.mkForce { };
    };
  };
  patchedSystem = installedSystem {
    generation = 2;
    extra.boot.loader.grub.copyKernels = true;
  };
  managedSystem = installedSystem {
    generation = 3;
    extra = {
      calamares.grubOnBootDisk = true;
      boot.loader.grub.device = "";
    };
  };
  aliasesSystem = installedSystem {
    generation = 2;
    extra.boot.loader.grub.devices = [ "/dev//vdb" ];
  };
  devicesSystem = installedSystem {
    generation = 2;
    extra = {
      boot.kernelParams = [ "sekka-devices-option" ];
      specialisation.recovery.configuration.boot.kernelParams = [ "devices-child" ];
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
        managedSystem
        aliasesSystem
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
        {
          size = 512;
          driveConfig.deviceExtraOpts.serial = "SEKKA_CLONE_DRIVE";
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
        # Only disposable disks, no installer, store share or network.
        disks = [
            ("empty0", "SEKKA_GRUB_XFS_TEST", 1),
            ("empty1", "SEKKA_OTHER_DRIVE", 2),
        ]
        if marker == "absent":
            disks.pop()
        if marker == "gen3":
            disks.append(("empty2", "SEKKA_CLONE_DRIVE", 3))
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
        installs = log.count("Installing BIOS GRUB on /dev/")
        assert installs == int(marker in ("gen1", "gen3")), (marker, installs)

    def verify_menu(system: str) -> None:
        menu = machine.succeed("cat /mnt/boot/grub/grub.cfg")
        default, recovery = [line for line in menu.splitlines() if line.strip().startswith("linux ")][:2]
        alternate = machine.succeed(f"readlink -f {system}/specialisation/recovery/init").strip()
        assert f"init={system}/init " in default and "sekka-recovery" not in default, default
        assert f"init={alternate} " in recovery and "sekka-recovery" in recovery, recovery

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
        "mkdir -p /mnt/var/lib && echo test > /mnt/var/lib/recovery-test",
        "nixos-install --root /mnt --no-channel-copy --no-root-passwd --system ${stockSystem}",
        "nix copy --no-check-sigs --to 'local?root=/mnt' ${patchedSystem} ${devicesSystem} ${mirrorSystem} ${zfsSystem} ${nodevSystem} ${aliasesSystem}",
        "echo ${aliasesSystem} > /mnt/var/lib/aliases-system",
        "echo ${patchedSystem} > /mnt/var/lib/next-system",
        "echo ${devicesSystem} > /mnt/var/lib/devices-system",
        "echo ${mirrorSystem} > /mnt/var/lib/mirror-system",
        "echo ${zfsSystem} > /mnt/var/lib/zfs-system",
        "echo ${nodevSystem} > /mnt/var/lib/nodev-system",
    )
    initrd1 = machine.succeed("readlink -f ${stockSystem}/initrd").strip()
    initrd2 = machine.succeed("readlink -f ${patchedSystem}/initrd").strip()
    assert initrd1 != initrd2, (initrd1, initrd2)
    verify_menu("${stockSystem}")
    old_core = installed_grub("${pkgs.grub2}")
    machine.succeed("umount -R /mnt")
    machine.shutdown()
    boot("absent")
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
    boot("legacy")
    boot("menu", swapped=True)
    boot("cleanup", swapped=True)

    machine.start()
    machine.wait_for_unit("multi-user.target")
    assert machine.succeed(f"sha256sum {other}") == other_before, "GRUB changed the wrong disk"
    core = machine.succeed(f"sha256sum {disk_by_id}-part1").split()[0]
    assert core == new_core, "A menu update rewrote GRUB"
    # Exercise explicit managed intent inside nixos-install on a fresh filesystem.
    machine.succeed(
        f"mkfs.xfs -f -m uuid=${rootUuid} -L SEKKA_XFS {root_part}",
        f"udevadm trigger --action=change --settle {root_part}",
        f"mount {root_part} /mnt",
        "nixos-install --root /mnt --no-channel-copy --no-root-passwd --system ${managedSystem}",
    )
    verify_menu("${managedSystem}")
    installed_grub("${patchedGrub}")
    machine.succeed("umount -R /mnt")
    machine.shutdown()
    boot("gen3", swapped=True)
    machine.start()
    machine.wait_for_unit("multi-user.target")
    assert machine.succeed(f"sha256sum {other}") == other_before, "Managed install changed the wrong disk"
    machine.shutdown()
  '';
}
