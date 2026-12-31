# Only BIOS installations reading boot files from the XFS root need a new
# GRUB. NixOS reinstalls the loader when its package store path changes.
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  grub = config.boot.loader.grub;
  root = config.fileSystems."/" or { };
  readsXfs =
    grub.enable
    && !grub.efiSupport
    && (root.fsType or null) == "xfs"
    && !(config.fileSystems ? "/boot");
  # Genkan saved a kernel device name. Refuse to reinstall on another disk
  # if that name was reassigned. Explicit persistent targets and mirrors
  # retain their existing NixOS behavior.
  guarded =
    readsXfs
    && (options.calamares.installUser.isDefined or false)
    && builtins.match "/dev/[^/]+" grub.device != null
    && builtins.isString (root.device or null)
    && lib.hasPrefix "/dev/disk/by-uuid/" root.device
    && builtins.length grub.mirroredBoots == 1
    && (builtins.head grub.mirroredBoots).path == "/boot"
    && (builtins.head grub.mirroredBoots).devices == [ grub.device ];
  util = "${lib.getBin pkgs.util-linux}/bin";
in
{
  # Delay the condition until grub2 is used to avoid a package-set cycle.
  config.nixpkgs.overlays = [
    (final: prev: {
      grub2 = if readsXfs then (import ../nix/overlays/grub.nix final prev).grub2 else prev.grub2;
    })
  ];
  options.system.build.installBootLoader = lib.mkOption {
    apply =
      original:
      if !guarded then
        original
      else
        pkgs.writeShellScript "install-grub-xfs" ''
          set -eu
          refuse() {
            echo "Refusing to install BIOS GRUB: $*" >&2
            exit 1
          }
          expected=${lib.escapeShellArg root.device}
          target=${lib.escapeShellArg grub.device}
          # A fresh installation has not created /boot yet.
          path=/boot
          if [[ ! -d /boot ]]; then path=/; fi
          part=$(${util}/findmnt -nro SOURCE --nofsroot --target "$path") ||
            refuse "cannot identify the filesystem containing /boot"
          [[ -b "$part" && "$part" -ef "$expected" ]] ||
            refuse "/boot is on $part, expected $expected"
          [[ $(${util}/lsblk -dnro TYPE "$part") = part ]] ||
            refuse "$part is not a partition"
          parent=$(${util}/lsblk -dnro PKNAME "$part") ||
            refuse "cannot identify the parent disk of $part"
          [[ -n "$parent" ]] ||
            refuse "cannot identify the parent disk of $part"
          [[ -b "$target" && "$target" -ef "/dev/$parent" ]] ||
            refuse "$target is not the disk containing $expected (currently on /dev/$parent); correct boot.loader.grub.device"
          exec ${original} "$@"
        '';
  };
}
