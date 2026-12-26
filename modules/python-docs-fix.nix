{
  nixpkgs.overlays = [ (import ../nix/overlays/python-docs.nix) ];
}
