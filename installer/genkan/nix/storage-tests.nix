{ pkgs }:
let
  testBinary = pkgs.callPackage ../../../nix/cargo-test-binary.nix { };
in
pkgs.rustPlatform.buildRustPackage {
  pname = "calamares-storage-tests";
  version = "0.1.0";
  src = pkgs.lib.fileset.toSource {
    root = ../rust;
    fileset = pkgs.lib.fileset.unions [
      ../rust/Cargo.toml
      ../rust/Cargo.lock
      ../rust/reference.nix
      ../rust/src
    ];
  };
  cargoLock.lockFile = ../rust/Cargo.lock;
  CALAMARES_TOOL_PATH = pkgs.lib.makeBinPath [
    pkgs.parted
    pkgs.systemd
    pkgs.kmod
    pkgs.util-linux
    pkgs.cryptsetup
    pkgs.e2fsprogs
    pkgs.btrfs-progs
    pkgs.xfsprogs
    pkgs.dosfstools
    pkgs.coreutils
  ];
  buildPhase = ''
    runHook preBuild
    ${testBinary.build "--release --offline --locked --no-default-features --lib --target ${pkgs.stdenv.hostPlatform.rust.rustcTarget}"}
    runHook postBuild
  '';
  doCheck = false;
  installPhase = testBinary.install "$out/bin/storage-tests";
}
