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
  # Match absolute path components without resolving symlinks or "..".
  # Keep the original spellings below, as install-grub.pl records them.
  pathComponents = path: builtins.filter (part: part != "" && part != ".") (lib.splitString "/" path);
  matchesPath = parts: path: lib.hasPrefix "/" path && pathComponents path == parts;
  isBoot = matchesPath [ "boot" ];
  # NixOS writes mountPoint to fstab even when the attribute has another name.
  fileSystems = builtins.attrValues config.fileSystems;
  root = lib.findFirst (fs: matchesPath [ ] fs.mountPoint) { } fileSystems;
  readsXfs =
    grub.enable
    && !grub.efiSupport
    && (root.fsType or null) == "xfs"
    && !(builtins.any (fs: isBoot fs.mountPoint) fileSystems);
  mirror = builtins.head grub.mirroredBoots;
  # install-grub.pl records the entire list, but skips "nodev" in its
  # grub-install loop. A merged list can contain both nodev and one disk.
  installTargets = builtins.filter (dev: dev != "nodev") mirror.devices;
  target = builtins.head installTargets;
  targetParts = pathComponents target;
  rawTarget =
    lib.hasPrefix "/" target
    && builtins.length targetParts == 2
    && builtins.head targetParts == "dev"
    && builtins.elemAt targetParts 1 != "..";
  # Genkan saved a kernel device name. Refuse to write GRUB to another disk
  # if that name was reassigned. Explicit persistent targets and mirrors
  # retain their existing NixOS behavior.
  guarded =
    readsXfs
    && (options.calamares.installUser.isDefined or false)
    && builtins.isString (root.device or null)
    && lib.hasPrefix "/dev/disk/by-uuid/" root.device
    && builtins.length grub.mirroredBoots == 1
    && isBoot mirror.path
    && builtins.length installTargets == 1
    && rawTarget;
  # What install-grub.pl has recorded when it has no GRUB to write: lines 3 to
  # 5 of its state, and the fields of the JSON object on line 6.
  efiMountPoint = if mirror.efiSysMountPoint == null then mirror.path else mirror.efiSysMountPoint;
  grubPackage =
    if config.system.build.grub != null && (config.system.build.grub.grubTarget or "") != "" then
      "${config.system.build.grub}"
    else
      "";
  deviceOption =
    if grub.device == target then
      "boot.loader.grub.device"
    else if grub.devices != [ ] then
      "boot.loader.grub.devices"
    else
      "boot.loader.grub.mirroredBoots";
  util = "${lib.getBin pkgs.util-linux}/bin";
  jq = "${lib.getBin pkgs.jq}/bin/jq";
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
          # Read the file directly with jq. Bash strings lose embedded NULs
          # that Perl keeps. Like install-grub.pl, drop only trailing empty
          # device fields and compare both lists as sets. Supply defaults
          # for absent JSON keys only (jq's // would also replace false).
          if [[ "''${NIXOS_INSTALL_BOOTLOADER:-}" != 1 && "''${NIXOS_INSTALL_GRUB:-}" != 1 &&
            -n ${lib.escapeShellArg grubPackage} && -r /boot/grub/state ]] &&
            ${jq} -Rse \
              --arg grub ${lib.escapeShellArg grubPackage} \
              --arg mount ${lib.escapeShellArg efiMountPoint} \
              --argjson devices ${lib.escapeShellArg (builtins.toJSON mirror.devices)} \
              --argjson args ${lib.escapeShellArg (builtins.toJSON grub.extraGrubInstallArgs)} \
              'index("\u0000") == null and (split("\n")
               | .[2] == "no" and .[4] == $mount
                 and (.[3] | sub(",+$"; "") | split(",") | unique) == ($devices | unique)
                 and (.[5] | fromjson | {grubEfi: "", extraGrubInstallArgs: []} + .
                      | .grub == $grub and .grubEfi == ""
                        and (.extraGrubInstallArgs | unique) == ($args | unique)))' \
              /boot/grub/state >/dev/null 2>&1; then
            exec ${original} "$@"
          fi
          expected=${lib.escapeShellArg root.device}
          target=${lib.escapeShellArg target}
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
            refuse "$target is not the disk containing $expected; replace $target in ${deviceOption} with the whole-disk /dev/disk/by-id path for /dev/$parent"
          exec ${original} "$@"
        '';
  };
}
