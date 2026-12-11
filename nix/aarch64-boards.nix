# The aarch64 boards Sekka carries a device tree for because the kernel has
# none yet. Each applies only where it is identified: on the media by its
# hardware IDs (systemd-stub's .hwids, nix/aarch64-uki.nix) and its SMBIOS
# strings (GRUB, nix/aarch64-live-menu.nix); on an installed system by the
# board Genkan found from the live device tree (modules/aarch64-boards.nix).
#
# - compatible: the tree's first compatible, which systemd-stub matches;
# - dtb: the tree's path among the kernel's own (hardware.deviceTree.name);
# - dtbSource: a directory holding `dtb`, built against the kernel's sources;
# - hwids: systemd-stub's description of the hardware IDs that name only this
#   model (`systemd-analyze chid` types 3 to 10);
# - smbios: the manufacturer and product name GRUB compares;
# - kernelParams: arguments the board needs on every boot.
{ pkgs, kernel }:
{
  asus-ascent-qn10 = {
    compatible = "asus,ascent-qn10";
    dtb = "qcom/glymur-asus-ascent-qn10.dtb";
    dtbSource = pkgs.callPackage ./asus-ascent-qn10-dtb.nix { inherit kernel; };
    hwids = ./hwids/asus-ascent-qn10.json;
    smbios = {
      manufacturer = "ASUS";
      product = "QN10";
    };
    # - efi=noruntime: EFI runtime services can stall for two minutes.
    # - cma=128M: contiguous DMA/display pool for DPU and Adreno X2.
    # - deferred_probe_timeout=30: give Glymur clock/PHY/pwrseq chains room to
    #   finish probing across stage 1 and stage 2.
    kernelParams = [
      "efi=noruntime"
      "cma=128M"
      "deferred_probe_timeout=30"
    ];
  };
  # Snapdragon X2 Elite X2E-84-100, the 12-core Mahua die. Community
  # bring-up for this one model (nix/hp-omnibook-5-16-dtb.nix); experimental.
  hp-omnibook-5-16-bf1xxx = {
    compatible = "hp,omnibook-5-16-bf1xxx";
    dtb = "qcom/mahua-hp-omnibook-5-bf1xxx.dtb";
    dtbSource = pkgs.callPackage ./hp-omnibook-5-16-dtb.nix { inherit kernel; };
    hwids = ./hwids/hp-omnibook-5-16-bf1xxx.json;
    smbios = {
      manufacturer = "HP";
      product = "HP OmniBook 5 Laptop 16-bf1xxx";
    };
    kernelParams = [ ];
  };
}
