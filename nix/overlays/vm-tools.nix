# kmod 34.2 (Nixpkgs 534ab47e) links zlib, but the initrd of the VM that
# Nixpkgs' vmTools boots to build disk images (`initrdUtils` in
# pkgs/build-support/vm/default.nix) copies only libzstd and liblzma beside
# it. Every insmod in that VM fails on libz.so.1, its store never mounts, and
# make-disk-image, which every `virtualisation.useBootLoader` VM check runs,
# fails with "Virtual machine didn't produce an exit code". Nixpkgs master
# fixed it on 2026-12-25 (NixOS/nixpkgs#607347) by building that initrd with
# makeInitrdNG, which drops `initrdUtils`.
#
# Until then vmTools gets a kmod without gzip support: the kernels it boots
# compress their modules with xz or zstd. Only vmTools changes; the kmod
# systems install stays Nixpkgs' own. Steps aside once vmTools has no
# `initrdUtils` or kmod no longer links zlib.
final: prev:
let
  inherit (prev) lib;
  needsFix =
    prev.vmTools ? initrdUtils
    && lib.any (input: lib.getName input == "zlib") (prev.kmod.buildInputs or [ ]);
in
{
  vmTools =
    if needsFix then
      prev.vmTools.override {
        kmod = prev.kmod.overrideAttrs (old: {
          mesonFlags = old.mesonFlags ++ [ (lib.mesonEnable "zlib" false) ];
        });
      }
    else
      prev.vmTools;
}
