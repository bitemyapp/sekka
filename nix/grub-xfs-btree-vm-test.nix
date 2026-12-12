# Legacy BIOS GRUB upgrade on a disposable GPT disk with an XFS root.
{
  pkgs,
  patchedGrub,
}:
let
  device = "/dev/disk/by-id/virtio-SEKKA_GRUB_XFS_TEST";
  installedSystem =
    generation:
    (pkgs.nixos {
      imports = [
        (pkgs.path + "/nixos/modules/profiles/minimal.nix")
      ]
      ++ pkgs.lib.optional (generation == 2) ../modules/grub-fixes.nix;
      system.stateVersion = "26.11";
      system.switch.enable = true;
      fileSystems."/" = {
        device = "/dev/disk/by-label/SEKKA_XFS";
        fsType = "xfs";
      };
      boot.initrd.availableKernelModules = [
        "virtio_pci"
        "virtio_blk"
      ];
      boot.initrd.systemd.contents."/etc/sekka-grub-generation".source =
        pkgs.writeText "sekka-grub-generation" "${toString generation}\n";
      boot.kernelParams = [
        "console=ttyS0,115200"
        "panic=-1"
      ];
      networking.useDHCP = false;
      # Reaching this service requires the real stage-2 system on XFS. The
      # first boot upgrades itself just as an existing BIOS installation does.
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
          test "$(findmnt -nro FSTYPE /)" = xfs
          test "$(findmnt -nro LABEL /)" = SEKKA_XFS
          test "$(readlink -f /run/current-system)" = "$(readlink -f /nix/var/nix/profiles/system-${toString generation}-link)"
          ${pkgs.lib.optionalString (generation == 1) ''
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
            read -r next < /var/lib/next-system
            ${pkgs.nix}/bin/nix-env --profile /nix/var/nix/profiles/system --set "$next"
            "$next/bin/switch-to-configuration" boot
          ''}
          echo SEKKA_GRUB_XFS_BOOT_OK marker=gen${toString generation}
          ${pkgs.systemd}/bin/systemctl --no-block poweroff
        '';
      };
      boot.loader.timeout = 0;
      boot.loader.grub = {
        enable = true;
        devices = [ device ];
        splashImage = null;
        extraConfig = ''
          serial --unit=0 --speed=115200
          terminal_output serial console
        '';
      };
    }).config.system.build.toplevel;
  stockSystem = installedSystem 1;
  patchedSystem = installedSystem 2;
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
      ];
      cores = 2;
      emptyDiskImages = [
        {
          size = 6144;
          driveConfig.deviceExtraOpts.serial = "SEKKA_GRUB_XFS_TEST";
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
    ${builtins.readFile ../tests/grub_xfs_boot.py}

    disk_by_id = "${device}"
    qemu = "${pkgs.qemu_kvm}/bin/qemu-system-x86_64"

    def installed_grub(expected: str) -> str:
        state = machine.succeed("cat /mnt/boot/grub/state").splitlines()
        assert json.loads(state[5])["grub"] == expected, state
        machine.succeed(f"cmp /mnt/boot/grub/i386-pc/xfs.mod {expected}/lib/grub/i386-pc/xfs.mod")
        return machine.succeed(f"sha256sum {disk_by_id}-part1").split()[0]

    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed(
        f"parted -s {disk_by_id} -- mklabel gpt "
        "mkpart bios_grub 1MiB 3MiB set 1 bios_grub on "
        "mkpart root xfs 3MiB 100%"
    )
    machine.succeed("udevadm settle")
    root_part = f"{disk_by_id}-part2"
    machine.succeed(f"mkfs.xfs -f -L SEKKA_XFS {root_part}")
    machine.succeed(f"mkdir -p /mnt && mount {root_part} /mnt")
    machine.succeed(
        "nixos-install --root /mnt --no-channel-copy --no-root-passwd --system ${stockSystem}",
        "nix copy --no-check-sigs --to 'local?root=/mnt' ${patchedSystem}",
        "echo ${patchedSystem} > /mnt/var/lib/next-system",
    )
    initrd1 = machine.succeed("readlink -f ${stockSystem}/initrd").strip()
    initrd2 = machine.succeed("readlink -f ${patchedSystem}/initrd").strip()
    assert initrd1 != initrd2, (initrd1, initrd2)
    old_core = installed_grub("${pkgs.grub2}")
    machine.succeed("umount -R /mnt")
    machine.shutdown()
    qcow2 = str(machine.state_dir / "empty0.qcow2")
    boot_grub_disk(qemu, qcow2, "gen1", serial="SEKKA_GRUB_XFS_TEST")

    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed(f"mount {root_part} /mnt")
    new_core = installed_grub("${patchedGrub}")
    assert old_core != new_core, "The embedded BIOS GRUB image was not replaced on upgrade"
    machine.succeed("umount /mnt")
    info = machine.succeed(
        f"xfs_db -r {root_part} -c 'path /nix/store' -c 'p core.format core.forkoff'"
    )
    assert "core.format = 3 (btree)" in info, info
    machine.shutdown()
    boot_grub_disk(qemu, qcow2, "gen2", serial="SEKKA_GRUB_XFS_TEST")
  '';
}
