# What stage 1 needs on a Snapdragon device-tree boot to reach a USB or NVMe
# disk. In Sekka's aarch64 kernel the SoCs' clocks, pin control,
# interconnects, RPMh, SPMI and DWC3 glue are built in; the PHYs, eUSB2
# repeaters, USB-C retimers and muxes, PCIe power sequencing and storage
# drivers are modules. Other kernels may lack some of these; systems on them
# allow missing modules (modules/aarch64-boards.nix, modules/installer.nix).
[
  "tcsrcc_glymur"
  "i2c_qcom_geni"
  "phy_nxp_ptn3222"
  "phy_snps_eusb2"
  "phy_qcom_eusb2_repeater"
  "phy_qcom_m31_eusb2"
  "phy_qcom_snps_femto_v2"
  "phy_qcom_qusb2"
  "phy_qcom_qmp_combo"
  "phy_qcom_qmp_usb"
  "phy_qcom_qmp_usbc"
  "phy_qcom_qmp_pcie"
  "phy_qcom_qmp_pcie_multiphy"
  "phy_qcom_qmp_ufs"
  "ps883x"
  "fsa4480"
  "gpio_sbu_mux"
  "onboard_usb_dev"
  "pwrseq_pcie_m2"
  "pci_pwrctrl_pwrseq"
  "ufs_qcom"
  "nvme"
  "uas"
  "usb_storage"
]
