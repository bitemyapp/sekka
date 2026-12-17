# Sekka's one aarch64 kernel, for the ARM media and installed ARM systems:
# Linux 7.4-rc5 with NixOS's generic aarch64 configuration. Linux 7.3, the
# stable release in the lock, has device trees for only three Snapdragon X2
# boards and no Mahua laptop; 7.4 adds the Zenbook A14, EliteBook X G2q,
# Yoga Slim 7x and ThinkPad T14s Gen 7, and Sekka's own boards
# (nix/aarch64-boards.nix) need it. Return to `linux_latest` once it is 7.4
# or newer, keeping only the patches that have not landed.
#
# The source is pinned rather than taken from whatever `linux_testing` the
# lock names: the nightly input update moves that to each new candidate and,
# after the release, to `linux_latest`, and patches that have landed upstream
# meanwhile would stop applying. Move the pin and the patch set together;
# checks.aarch64-linux.arm-boards builds the kernel, so a patch that stops
# applying fails CI.
#
# 27 of the patches touch only Qualcomm drivers. Four reach code any arm64
# machine runs: 0001 (r8169 receive stall), 0004 and 0005 (PCIe Maximum
# Payload Size: Root Ports start at their maximum, and any device that needs
# less lowers its whole hierarchy), and 0007, which applies only to Qualcomm
# SMMU-500 domains.
{ pkgs }:
let
  inherit (pkgs) lib;
  version = "7.4-rc5";
  patch = name: {
    inherit name;
    patch = ./patches/aarch64-kernel/${name}.patch;
  };
  patches =
    map patch [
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
    ]
    # On rc5 the GMU times out during calibration while RPMh holds the GPU
    # rails at their highest corner. Linux 7.4-rc6 includes 89625a08484d.
    ++ lib.optional (version == "7.4-rc5") (
      patch "0031-pmdomain-qcom-rpmhpd-allow-GPU-rail-votes-before-sync-state"
    );
  # The patches go after Nixpkgs' own, as boot.kernelPatches would put them,
  # so systems that name this kernel and systems that add the patches to it
  # build the same derivation.
  kernel = pkgs.linux_testing.override (previous: {
    kernelPatches = (previous.kernelPatches or [ ]) ++ patches;
    argsOverride = {
      inherit version;
      modDirVersion = "7.4.0-rc5";
      # As Nixpkgs fetches release candidates (kernel/mainline.nix), with the
      # hash its kernels-org.json gave this one.
      src = pkgs.fetchzip {
        url = "https://git.kernel.org/torvalds/t/linux-${version}.tar.gz";
        hash = "sha256:0fdr9q6dgclkv6m60cnm6ili62pv2l5lfzjbbmvl73pgbshb0py9";
      };
    };
  });
in
assert pkgs.stdenv.hostPlatform.isAarch64;
pkgs.linuxPackagesFor kernel
