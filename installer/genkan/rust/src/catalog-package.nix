# SPDX-License-Identifier: GPL-3.0-or-later
{ lib, pkgs }:
let
  withKeyring = import ./keyring.nix { inherit lib pkgs; };
  fixDiscord = import ../../../../nix/discord-fix.nix {
    inherit lib;
    inherit (pkgs) jq;
    inherit (pkgs.stdenv.hostPlatform) isLinux;
  };
in
app: upstream:
let
  package = if app.id == "discord" then fixDiscord upstream else upstream;
in
withKeyring app package
