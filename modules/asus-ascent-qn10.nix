# Only the QN10 live boot entry and installations on that board enable this.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.calamares.asusAscentQn10;
  patch = name: {
    inherit name;
    patch = ../nix/patches/asus-ascent-qn10/${name}.patch;
  };
  # The board patches below were written and tested against this release
  # candidate, so its source is pinned rather than taken from whatever
  # `linux_testing` the lock names. The nightly input update moves that to
  # each new candidate and, once 7.4 is released, to `linux_latest`; patches
  # that land upstream meanwhile would stop applying. Move this pin and the
  # patch set together, and let checks.aarch64-linux.qn10-on-media build it.
  version = "7.4-rc5";
  kernel = pkgs.linux_testing.override {
    argsOverride = {
      inherit version;
      modDirVersion = "7.4.0-rc5";
      # As Nixpkgs fetches release candidates (kernel/mainline.nix), with
      # the hash its kernels-org.json gave this one.
      src = pkgs.fetchzip {
        url = "https://git.kernel.org/torvalds/t/linux-${version}.tar.gz";
        hash = "sha256:0fdr9q6dgclkv6m60cnm6ili62pv2l5lfzjbbmvl73pgbshb0py9";
      };
    };
  };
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

    # Glymur's QMP PCIe reset revert, pcie-qcom msi-map / #iommu-cells fixes,
    # pwrseq-pcie-m2 lifetime fixes, and Adreno X2 (a8xx) alpha filtering
    # precision, GMEM_BASE, preempt_record_size, and AQE firmware landed in
    # 7.4-rc5. Layer the remaining upstream, FROMLIST, and QN10-specific fixes
    # for RTL8125BP Ethernet, Glymur PCIe/USB GDSCs, QCC2072 Wi-Fi/Bluetooth,
    # v8 eDP/HDMI PHY, DPU/UBWC7, Adreno EL2, and QN10 SCM on top.
    boot.kernelPackages = lib.mkForce (pkgs.linuxPackagesFor kernel);
    boot.kernelPatches =
      (map patch [
        "0001-r8169-clear-RxOverflow-before-unmasking-interrupts"
        "0002-clk-qcom-gcc-glymur-use-collapse-voting-for-PCIe-GDSCs"
        "0003-clk-qcom-gcc-glymur-Use-PWRSTS_RET_ON-flag-for-USB-GDSCs"
        "0004-PCI-Match-the-hierarchys-MPS-to-a-devices-MPSS"
        "0005-PCI-Configure-Root-Port-MPS-during-host-probing"
        "0006-PCI-qcom-Disable-halting-feature"
        "0007-iommu-arm-smmu-Work-around-Qualcomm-SMMU-500-TLBIVAL-granule"
        "0008-pwrseq-pcie-m2-Add-QCC2072-BT-PCI-device-ID"
        "0009-pwrseq-pcie-m2-Deassert-W_DISABLE2-when-no-UART-serdev"
        "0010-Bluetooth-qca-add-QCC2072-support"
        "0011-Bluetooth-hci_qca-Add-M2-Bluetooth-support-using-pwrseq"
        "0012-Bluetooth-hci_qca-Rename-power_ctrl_enabled-to-bt_en_available"
        "0013-Bluetooth-hci_qca-Set-bt_en_available-from-W_DISABLE2"
        "0014-Bluetooth-btqca-declare-QCC2072-firmware"
        "0015-wifi-ath12k-Fix-missing-station-power-save-configuration"
        "0016-wifi-ath12k-keep-ML-mgmt-tx-on-active-link"
        "0017-wifi-ath12k-set-STA-EHT-MU-mode-before-peer-assoc"
        "0018-wifi-ath12k-fix-MLO-4-way-handshake-timeout-on-QCC2072"
        "0019-wifi-ath12k-declare-QCC2072-firmware"
        "0020-phy-qcom-edp-split-power-on-sequencing-by-PHY-version"
        "0021-phy-qcom-edp-update-v8-power-on-programming-sequence"
        "0022-drm-msm-dp-wake-threaded-handler-for-HPD-IRQs"
        "0023-drm-msm-dp-skip-LTTPR-init-when-no-LTTPRs-are-present"
        "0024-drm-msm-dp-skip-sink-requests-while-mainlink-clocks-off"
        "0025-soc-qcom-ubwc-Dont-use-swizzle-enable-values-as-flags-for-UBWC7"
        "0026-drm-msm-dpu-link-Glymur-mixers-4-7-to-their-DSPPs"
        "0027-drm-msm-adreno-Skip-zap-shader-when-running-at-EL2"
        "0028-drm-msm-adreno-declare-gen80100-firmware"
        "0029-firmware-qcom-scm-Allow-QSEECOM-on-ASUS-Ascent-QN10"
        "0030-firmware-qcom-scm-Retry-PAS-init-from-TZMem"
      ])
      # On rc5 the GMU times out during calibration while RPMh holds the GPU
      # rails at their highest corner. Linux 7.4-rc6 includes 89625a08484d.
      ++ lib.optional (version == "7.4-rc5") (
        patch "0031-pmdomain-qcom-rpmhpd-allow-GPU-rail-votes-before-sync-state"
      );

    # - efi=noruntime: EFI runtime services can stall for two minutes on QN10.
    # - cma=128M: contiguous DMA/display pool for DPU and Adreno X2.
    # - deferred_probe_timeout=30: give Glymur clock/PHY/pwrseq chains room to
    #   finish probing across stage 1 and stage 2.
    boot.kernelParams = [
      "efi=noruntime"
      "cma=128M"
      "deferred_probe_timeout=30"
    ];

    # Reach the USB installation medium, PCIe NVMe targets, and M.2 Key E power
    # sequencing in stage 1. The Glymur GCC, interconnect, pinctrl, SPMI PMIC,
    # Qualcomm PCIe, and DWC3 host controller drivers are built into the pinned
    # ARM kernel; pwrseq_pcie_m2 and pci_pwrctrl_pwrseq are modules that pcie4
    # (QCC2072 Wi-Fi/BT) needs when pcie_qcom probes in stage 1.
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
      "pwrseq_pcie_m2"
      "pci_pwrctrl_pwrseq"
      "nvme"
      "uas"
      "usb_storage"
    ];

    # Redistributable upstream linux-firmware updates after nixpkgs' 20261124
    # snapshot (notably QCC2072 board-2.bin for Foxconn NCM820A 17cb:1112
    # subsystem 105b:e14f and Glymur USB4 firmware).
    hardware.firmware = [
      (pkgs.callPackage ../nix/asus-ascent-qn10-firmware.nix { })
    ];

    # QN10 UEFI exposes TPM2 event logs, but QTEE does not expose qcom.tz.tpm
    # to Linux so /dev/tpm0 never appears; waiting on tpm2.target stalls boot.
    systemd.tpm2.enable = lib.mkDefault false;
    boot.initrd.systemd.tpm2.enable = lib.mkDefault false;

    # systemd-boot copies the selected generation's DTB to the ESP and adds
    # its devicetree entry. bootctl installs the AA64 fallback executable with
    # EFI variables disabled, including on a newly formatted ESP.
    hardware.deviceTree = lib.mkIf config.boot.loader.systemd-boot.enable {
      enable = true;
      dtbSource = pkgs.callPackage ../nix/asus-ascent-qn10-dtb.nix {
        kernel = config.boot.kernelPackages.kernel;
      };
      name = "qcom/glymur-asus-ascent-qn10.dtb";
    };
    boot.loader.efi.canTouchEfiVariables = lib.mkForce false;
  };
}
