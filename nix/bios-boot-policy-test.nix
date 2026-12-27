# Evaluate store-space.nix's GRUB configurationLimit policy for separate /boot
# BIOS systems, user overrides, legacy single-partition BIOS systems, and UEFI.
{ pkgs, inputs }:
let
  eval =
    extra:
    (inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      modules = [
        ../installer/genkan/rust/system/store-space.nix
        {
          system.stateVersion = "26.11";
          fileSystems."/" = {
            device = "/dev/disk/by-uuid/11111111-2222-4333-8444-555555555555";
            fsType = "xfs";
          };
        }
        extra
      ];
    }).config;

  biosSeparateBoot = eval {
    boot.loader.grub.enable = true;
    boot.loader.grub.device = "/dev/vda";
    fileSystems."/boot" = {
      device = "/dev/disk/by-uuid/12345678-1234-4567-8901-123456789012";
      fsType = "ext4";
      options = [
        "nosuid"
        "nodev"
      ];
    };
  };

  biosOverride = eval {
    boot.loader.grub.enable = true;
    boot.loader.grub.device = "/dev/vda";
    boot.loader.grub.configurationLimit = 25;
    fileSystems."/boot" = {
      device = "/dev/disk/by-uuid/12345678-1234-4567-8901-123456789012";
      fsType = "ext4";
    };
  };

  biosSingleRoot = eval {
    boot.loader.grub.enable = true;
    boot.loader.grub.device = "/dev/vda";
  };

  uefi = eval {
    boot.loader.grub.enable = false;
    boot.loader.systemd-boot.enable = true;
    fileSystems."/boot" = {
      device = "/dev/disk/by-uuid/A1B2-C3D4";
      fsType = "vfat";
    };
  };
in
assert biosSeparateBoot.boot.loader.grub.configurationLimit == 10;
assert biosOverride.boot.loader.grub.configurationLimit == 25;
assert biosSingleRoot.boot.loader.grub.configurationLimit == 100;
assert !uefi.boot.loader.grub.enable;
assert builtins.all (c: c.system.build.toplevel.drvPath != "") [
  biosSeparateBoot
  biosOverride
  biosSingleRoot
  uefi
];
pkgs.writeText "sekka-bios-boot-policy.json" (
  builtins.toJSON {
    biosSeparateBoot = biosSeparateBoot.boot.loader.grub.configurationLimit;
    biosOverride = biosOverride.boot.loader.grub.configurationLimit;
    biosSingleRoot = biosSingleRoot.boot.loader.grub.configurationLimit;
    uefiGrubEnable = uefi.boot.loader.grub.enable;
  }
)
