# Private adapter for the pinned NixOS GRUB module. Keep all its option
# merging, XML and menu generation. Drop the entire install/state phase
# in managed configurations, even if a force flag reaches the renderer.
managed:
{
  config,
  options,
  lib,
  modulesPath,
  pkgs,
  ...
}@args:
let
  source = modulesPath + "/system/boot/loader/grub";
  renderOnly =
    src:
    let
      boundary = "# Install GRUB if the parameters changed from the last time we installed it.";
      parts = lib.splitString boundary (builtins.readFile src);
    in
    # Review both the cut and the caller whenever either upstream file changes.
    assert
      builtins.hashFile "sha256" src
      == "f3391a9cdfa7c8603eeae094f001f47f372ceb75603d69a47e6775316765bd44";
    assert
      builtins.hashFile "sha256" (source + "/grub.nix")
      == "eafb917928e6f2489563e070b378ad45dbb08b78584db120d54ba3ae274961e1";
    assert builtins.length parts == 2;
    pkgs.writeText "render-grub.pl" (builtins.head parts);
in
import (source + "/grub.nix") (
  args
  // {
    pkgs = pkgs // {
      replaceVars =
        src:
        pkgs.replaceVars (if managed && baseNameOf src == "install-grub.pl" then renderOnly src else src);
    };
  }
)
