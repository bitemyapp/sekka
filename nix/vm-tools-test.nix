# The VM that Nixpkgs' vmTools boots to build disk images
# (nix/overlays/vm-tools.nix, DEVELOPERS.md): its initrd loads the kernel
# modules that mount the store, and only then can the command run. Fails, as
# make-disk-image does, when a program in that initrd lacks a library. Also
# fails if the fix changed the kmod that systems install.
{ pkgs, nixpkgs }:
let
  inherit (pkgs) lib;
  upstream = nixpkgs.legacyPackages.${pkgs.stdenv.hostPlatform.system};
in
assert lib.assertMsg (
  pkgs.kmod.drvPath == upstream.kmod.drvPath
) "vm-tools: the fix changed the kmod systems install, not only vmTools'";
pkgs.vmTools.runInLinuxVM (
  pkgs.runCommand "sekka-vm-tools" { } ''
    echo "kernel modules loaded: $(wc -l < /proc/modules)"
    mkdir -p $out
    cp /proc/modules $out/modules
  ''
)
