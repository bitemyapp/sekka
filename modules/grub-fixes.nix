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
  mirror = builtins.head grub.mirroredBoots;
  # Genkan saved a kernel device name. Refuse to write GRUB to another disk
  # if that name was reassigned. Explicit persistent targets and mirrors
  # retain their existing NixOS behavior.
  guarded =
    readsXfs
    && (options.calamares.installUser.isDefined or false)
    && builtins.match "/dev/[^/]+" grub.device != null
    && builtins.isString (root.device or null)
    && lib.hasPrefix "/dev/disk/by-uuid/" root.device
    && builtins.length grub.mirroredBoots == 1
    && mirror.path == "/boot"
    && mirror.devices == [ grub.device ];
  # What install-grub.pl has recorded when it has no GRUB to write: lines 3 to
  # 5 of its state, and the fields of the JSON object on line 6.
  recorded = "no ${grub.device} ${
    if mirror.efiSysMountPoint == null then mirror.path else mirror.efiSysMountPoint
  }";
  package = ''"grub":${builtins.toJSON "${pkgs.grub2}"}'';
  arguments = ''"extraGrubInstallArgs":${builtins.toJSON grub.extraGrubInstallArgs}'';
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
          # Unless a reinstallation is forced or the recorded state differs,
          # NixOS only rewrites the boot menu, which names no disk. Refusing
          # that would leave deleted generations in the menu.
          if [[ "''${NIXOS_INSTALL_BOOTLOADER:-}" != 1 && "''${NIXOS_INSTALL_GRUB:-}" != 1 &&
            -r /boot/grub/state ]]; then
            mapfile -t state < /boot/grub/state
            if [[ "''${state[*]:2:3}" == ${lib.escapeShellArg recorded} &&
              "''${state[5]:-}" == *${lib.escapeShellArg package}* &&
              "''${state[5]:-}" == *${lib.escapeShellArg arguments}* &&
              "''${state[5]:-}" == *'"grubEfi":""'* ]]; then
              exec ${original} "$@"
            fi
          fi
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
            refuse "$target is not the disk containing $expected; set boot.loader.grub.device to the /dev/disk/by-id path of /dev/$parent"
          exec ${original} "$@"
        '';
  };
}
