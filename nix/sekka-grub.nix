{ pkgs }:
let
  root = ../boot/sekka-grub;
in
pkgs.rustPlatform.buildRustPackage {
  pname = "sekka-grub";
  version = "0.1.0";
  src = pkgs.lib.fileset.toSource {
    inherit root;
    fileset = pkgs.lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/src")
    ];
  };
  cargoLock.lockFile = root + "/Cargo.lock";
  meta.mainProgram = "sekka-grub";
}
