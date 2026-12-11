{
  nixpkgs.overlays = [ (import ../nix/overlays/grub.nix) ];
}
