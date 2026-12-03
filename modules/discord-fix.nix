{
  nixpkgs.overlays = [ (import ../nix/overlays/discord.nix) ];
}
