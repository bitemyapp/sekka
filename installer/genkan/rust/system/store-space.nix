# SPDX-License-Identifier: GPL-3.0-or-later
# Nix collects garbage by itself when a build or download leaves less than
# 5 GB free, until 20 GB is: only store paths nothing refers to, never a
# generation in the boot menu or a project's pinned shell. It sits under
# Yukimi's own check, which stops an update below 4 GB, so neither an update
# nor anything else Nix does fills the disk.
{ config, lib, ... }:
{
  nix.settings = {
    min-free = lib.mkDefault 5000000000;
    max-free = lib.mkDefault 20000000000;
  };
  # Legacy BIOS installations with a separate 1 GiB ext4 /boot partition copy
  # kernels and initrds into /boot/kernels/. NixOS's default configurationLimit
  # (100) can exhaust 1 GiB after ~15-20 updates, so cap at 10 by default while
  # allowing users to override it in configuration.nix.
  boot.loader.grub.configurationLimit = lib.mkIf (
    config.boot.loader.grub.enable && config.fileSystems ? "/boot"
  ) (lib.mkDefault 10);
}
