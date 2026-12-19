# SPDX-License-Identifier: GPL-3.0-or-later
# Genkan puts the BIOS embedding area and the filesystem containing /boot
# on the same disk. Resolve that disk on every activation, including the
# first update from a configuration which still names e.g. /dev/sdb.
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  grub = config.boot.loader.grub;
  rawDevice = builtins.match "/dev/[^/]+" grub.device != null;
  managed = grub.enable && !grub.efiSupport && config.calamares.grubOnBootDisk;
  # install-grub.pl calls abs_path on the configured target immediately
  # before grub-install. Keep the verified disk open across exec instead of
  # leaving a mutable symlink behind for another activation.
  target = "/proc/self/fd/9";
  boot = config.fileSystems."/boot" or config.fileSystems."/";
  rootPart = config.boot.initrd.luks.devices.cryptroot.device or config.fileSystems."/".device;
  util = "${lib.getBin pkgs.util-linux}/bin";
  install =
    original:
    pkgs.writeShellScript "install-genkan-bios-grub" ''
      set -eu
      fail() {
        echo "Refusing to install BIOS GRUB: $*" >&2
        exit 1
      }

      # Encrypted installations have a separate plain /boot partition.
      # For Btrfs, omit the subvolume suffix from the mount source.
      expected=${lib.escapeShellArg boot.device}
      path=/boot
      if [[ ! -d /boot ]]; then path=/; fi
      part=$(${util}/findmnt -nro SOURCE --nofsroot --target "$path") || fail "cannot locate /boot"
      [[ -b "$part" && "$part" -ef "$expected" ]] ||
        fail "/boot is on $part, expected $expected"
      uuid=$(${util}/blkid -p -s UUID -o value "$part") || fail "cannot identify $part"
      [[ -n "$uuid" && "/dev/disk/by-uuid/$uuid" = "$expected" ]] ||
        fail "unexpected filesystem UUID on $part"

      [[ $(${util}/lsblk -dnro TYPE "$part") = part ]] || fail "$part is not a partition"
      parent=$(${util}/lsblk -dnro PKNAME "$part") || fail "cannot identify the parent of $part"
      disk=/dev/$parent
      [[ -b "$disk" && $(${util}/lsblk -dnro TYPE "$disk") = disk ]] ||
        fail "no unique parent disk for $part"
      # Genkan always places root (or its LUKS container) on partition 2
      # and reserves partition 1 for BIOS GRUB. Don't redirect custom layouts.
      # The install chroot doesn't always have udev's partition metadata.
      # Use the kernel's parent/partition relationship and read the GPT.
      root=$(${util}/lsblk -dnro KNAME ${lib.escapeShellArg rootPart}) || fail "cannot identify root"
      number=/sys/class/block/$parent/$root/partition
      [[ -r "$number" && $(<"$number") = 2 ]] ||
        fail "the root partition is not on the expected disk"
      biosType=$(${util}/partx --show --noheadings --nr 1:1 --output TYPE "$disk") ||
        fail "cannot read partition table on $disk"
      [[ "''${biosType,,}" = 21686148-6449-6e6f-744e-656564454649 ]] ||
        fail "missing BIOS boot partition on $disk"
      echo "Installing the Genkan boot configuration for $part on $disk" >&2
      exec 9<"$disk"
      exec ${original} "$@"
    '';
in
{
  options.calamares.grubOnBootDisk = lib.mkOption {
    type = lib.types.bool;
    default = (options.calamares.installUser.isDefined or false) && rawDevice;
    defaultText = "Enabled for legacy Genkan installations with a kernel disk name.";
    description = ''
      Install BIOS GRUB on the disk containing the UUID-pinned /boot or
      root filesystem. Disable this for an intentionally separate GRUB disk.
    '';
  };

  # New installations don't save a kernel disk name. Explicit NixOS
  # devices or mirrored boots take precedence over this default.
  config.boot.loader.grub.mirroredBoots = lib.mkIf managed (
    lib.mkDefault [
      {
        path = "/boot";
        devices = [ target ];
      }
    ]
  );

  # NixOS folds the legacy singular device into a /boot entry. Rewrite
  # only that layout, leaving persistent paths, nodev and mirrors intact.
  options.boot.loader.grub.mirroredBoots = lib.mkOption {
    apply =
      boots:
      if
        managed
        && rawDevice
        && builtins.length boots == 1
        && (builtins.head boots).path == "/boot"
        && (builtins.head boots).devices == [ grub.device ]
      then
        [ ((builtins.head boots) // { devices = [ target ]; }) ]
      else
        boots;
  };
  options.system.build.installBootLoader = lib.mkOption {
    apply =
      original:
      if managed && lib.any (b: b.devices == [ target ]) grub.mirroredBoots then
        install original
      else
        original;
  };
}
