# Only the QN10 live boot entry and installations on that board enable this.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.calamares.asusAscentQn10;
in
{
  options.calamares.asusAscentQn10.enable = lib.mkEnableOption "ASUS Ascent QN10 board support";

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = pkgs.stdenv.hostPlatform.isAarch64;
        message = "ASUS Ascent QN10 requires aarch64-linux.";
      }
    ];

    # The board DT uses Glymur drivers in the current kernel.
    boot.kernelPackages = lib.mkForce pkgs.linuxPackages_latest;
    # EFI runtime services can stall for two minutes on this firmware.
    boot.kernelParams = [ "efi=noruntime" ];
    # Reach both the USB installation medium and the PCIe NVMe target.
    # The Glymur GCC, interconnect and pinctrl drivers, Qualcomm PCIe and
    # DWC3 host controller are built into the pinned ARM kernel.
    boot.initrd.availableKernelModules = [
      "tcsrcc_glymur"
      "i2c_qcom_geni"
      "phy_nxp_ptn3222"
      "phy_qcom_eusb2_repeater"
      "phy_qcom_qmp_combo"
      "phy_qcom_qmp_usb"
      "phy_qcom_m31_eusb2"
      "phy_qcom_qmp_pcie"
      "phy_qcom_qmp_pcie_multiphy"
      "nvme"
      "uas"
      "usb_storage"
    ];

    # systemd-boot copies the selected generation's DTB to the ESP and adds
    # its devicetree entry. bootctl installs the AA64 fallback executable with
    # EFI variables disabled, including on a newly formatted ESP.
    hardware.deviceTree = lib.mkIf config.boot.loader.systemd-boot.enable {
      enable = true;
      dtbSource = pkgs.callPackage ../nix/asus-ascent-qn10-dtb.nix { };
      name = "qcom/glymur-asus-ascent-qn10.dtb";
    };
    boot.loader.efi.canTouchEfiVariables = lib.mkForce false;
  };
}
