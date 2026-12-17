# Sekka's aarch64 hardware layer for installed systems.
#
# Every aarch64 system can name the one ARM kernel
# (calamares.arm64.kernelPackages, nix/aarch64-kernel.nix); Genkan writes it
# for the newest-kernel choice. A device tree applies only to hardware Genkan
# identified from the tree the media booted with: one of the kernel's own,
# for the machines systemd's hardware-ID database names
# (calamares.deviceTree), or one Sekka carries for a board the kernel lacks
# (calamares.board, nix/aarch64-boards.nix). Any other machine keeps what its
# firmware describes, ACPI or its own device tree, and none of this applies.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.calamares;
  boards = import ../nix/aarch64-boards.nix {
    inherit pkgs;
    inherit (config.boot.kernelPackages) kernel;
  };
  board = boards.${cfg.board};
  armKernel = import ../nix/aarch64-kernel.nix { inherit pkgs; };
  onArmKernel = config.boot.kernelPackages.kernel.version == cfg.arm64.kernelPackages.kernel.version;
in
{
  options.calamares = {
    arm64.kernelPackages = lib.mkOption {
      type = lib.types.raw;
      readOnly = true;
      default = armKernel;
      defaultText = lib.literalMD "Sekka's aarch64 kernel (`nix/aarch64-kernel.nix`)";
      description = "The kernel Sekka's ARM media boot and installed ARM systems use.";
    };
    board = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.enum [
          "asus-ascent-qn10"
          "hp-omnibook-5-16-bf1xxx"
        ]
      );
      default = null;
      description = "An aarch64 board whose device tree Sekka carries (nix/aarch64-boards.nix).";
    };
    deviceTree = lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "[A-Za-z0-9_./-]+\\.dtb");
      default = null;
      example = "qcom/x1e80100-dell-xps13-9345.dtb";
      description = "One of the kernel's device trees, for hardware whose firmware describes it only in ACPI.";
    };
  };

  config = lib.mkIf (cfg.board != null || cfg.deviceTree != null) (
    lib.mkMerge [
      {
        assertions = [
          {
            assertion = pkgs.stdenv.hostPlatform.isAarch64;
            message = "calamares.board and calamares.deviceTree require aarch64-linux.";
          }
          {
            assertion = cfg.board == null || cfg.deviceTree == null;
            message = "Set calamares.board or calamares.deviceTree, not both.";
          }
        ];
        boot.initrd.availableKernelModules = import ../nix/aarch64-initrd-modules.nix;
        boot.initrd.allowMissingModules = lib.mkIf (!onArmKernel) true;

        # Redistributable upstream linux-firmware updates after nixpkgs'
        # 20261124 snapshot: QCC2072 and WCN7850 board data and Glymur USB4.
        hardware.firmware = [ (pkgs.callPackage ../nix/asus-ascent-qn10-firmware.nix { }) ];

        # Snapdragon firmware reports a TPM that Linux has no driver for, so
        # waiting on tpm2.target stalls boot.
        systemd.tpm2.enable = lib.mkDefault false;
        boot.initrd.systemd.tpm2.enable = lib.mkDefault false;

        # systemd-boot copies the selected generation's DTB to the ESP and
        # adds its devicetree entry. UEFI variables need the TrustZone's
        # secure app on these machines, so bootctl installs the AA64
        # fallback executable without them, including on a new ESP.
        hardware.deviceTree = lib.mkIf config.boot.loader.systemd-boot.enable {
          enable = true;
          name = if cfg.board != null then board.dtb else cfg.deviceTree;
        };
        boot.loader.efi.canTouchEfiVariables = lib.mkForce false;
      }
      (lib.mkIf (cfg.board != null) {
        # Sekka's boards need Sekka's kernel, whichever Genkan was asked for.
        boot.kernelPackages = lib.mkForce cfg.arm64.kernelPackages;
        boot.kernelParams = board.kernelParams;
        hardware.deviceTree.dtbSource = lib.mkIf config.boot.loader.systemd-boot.enable board.dtbSource;
      })
    ]
  );
}
