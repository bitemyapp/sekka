# Use an actual AA64 EFI executable from Nixpkgs. The fixture builder runs
# on the workstation's own architecture and needs no ARM emulator.
{ pkgs, armPkgs }:
let
  esp =
    pkgs.runCommand "sekka-aa64-test-esp.img"
      {
        nativeBuildInputs = [
          pkgs.dosfstools
          pkgs.mtools
        ];
      }
      ''
        truncate -s 8M "$out"
        mkfs.vfat --invariant "$out"
        mmd -i "$out" ::/EFI ::/EFI/BOOT
        mcopy -i "$out" ${pkgs.pkgsCross.aarch64-multiplatform.refind}/share/refind/refind_aa64.efi ::/EFI/BOOT/BOOTAA64.EFI
      '';
  contents = [
    {
      source = esp;
      target = "/boot/efi.img";
    }
  ];
  iso = armPkgs.callPackage "${armPkgs.path}/nixos/lib/make-iso9660-image.nix" {
    inherit contents;
    efiBootable = true;
    efiBootImage = "boot/efi.img";
    squashfsContents = [ (pkgs.writeText "arm-layout-test" "test payload") ];
    volumeID = "SEKKA_ARM_TEST";
    syslinux = null;
  };
  image = import ./aarch64-iso.nix {
    pkgs = armPkgs;
    buildPkgs = pkgs;
    inherit iso contents;
  };
in
assert iso.system == "aarch64-linux";
assert image.system == pkgs.stdenv.buildPlatform.system;
image
