# A fixture with its own display device needs exactly that adapter. On ARM
# the NixOS test driver adds this bare device even when the fixture supplies
# -vga none and its own adapter, including a GPU with named heads or a VGA
# device used for the firmware framebuffer.
{ lib, pkgs, ... }:
{
  options.virtualisation.qemu.options = lib.mkOption {
    apply =
      options:
      if pkgs.stdenv.hostPlatform.isAarch64 then lib.remove "-device virtio-gpu-pci" options else options;
  };
}
