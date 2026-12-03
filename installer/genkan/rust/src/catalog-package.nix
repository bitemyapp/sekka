# SPDX-License-Identifier: GPL-3.0-or-later
{ lib, pkgs }:
let
  withKeyring = import ./keyring.nix { inherit lib pkgs; };
in
app: upstream:
let
  # Discord 1.0.171 stopped looking in the per-user module directory staged
  # by Nixpkgs. Backport NixOS/nixpkgs#596428 until the applications pin has
  # its localModulesRoot, keeping the FHS launcher and its command-line flags.
  unwrapped = upstream.unwrappedDiscord;
  package =
    if
      app.id == "discord"
      && pkgs.stdenv.hostPlatform.isLinux
      && (upstream.version or null) == "1.0.171"
      && upstream ? unwrappedDiscord
      && !lib.hasInfix "localModulesRoot" (unwrapped.postInstall or "")
    then
      upstream.override {
        unwrappedDiscord = unwrapped.overrideAttrs (old: {
          postInstall = (old.postInstall or "") + ''
            app="$out/opt/Discord"
            ${lib.getExe pkgs.jq} --arg root "$app/modules" \
              '. + {disableUpdater: true, localModulesRoot: $root}' \
              "$app/resources/build_info.json" > build_info.json
            install -m444 build_info.json "$app/resources/build_info.json"

            # The bootstrap reads the packaged modules directly. Drop the
            # old launcher hooks that wrote settings and recreated the link.
            sed -i -e '\|^${old.stageModules} |d' \
              -e '\|^${lib.getExe old.disableBreakingUpdates}$|d' "$app/Discord"
          '';
        });
      }
    else
      upstream;
in
withKeyring app package
