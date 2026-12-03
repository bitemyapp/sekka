# SPDX-License-Identifier: GPL-3.0-or-later
# Discord 1.0.171 (and current PTB/Canary/Development builds) removed the legacy
# module updater, so Nixpkgs' staged `~/.config/discord/<version>/modules` link
# and `SKIP_MODULE_UPDATE` settings are ignored and Discord crashes at startup
# with `Cannot find module 'discord_desktop_core'` (NixOS/nixpkgs#587050).
#
# Backport NixOS/nixpkgs#596428 by recording `disableUpdater` and
# `localModulesRoot` in `resources/build_info.json` and dropping the legacy
# launcher hooks while keeping the FHS wrapper and its command-line flags.
# Automatically steps aside once Nixpkgs sets `localModulesRoot` in
# `unwrappedDiscord.postInstall`.
{
  lib,
  jq,
  isLinux,
}:
upstream:
let
  unwrapped = upstream.unwrappedDiscord;
  needsFix =
    isLinux
    && upstream ? override
    && upstream ? unwrappedDiscord
    && lib.versionAtLeast (upstream.version or "0") "1.0.171"
    && !lib.hasInfix "localModulesRoot" (unwrapped.postInstall or "");
in
if !needsFix then
  upstream
else
  upstream.override {
    unwrappedDiscord = unwrapped.overrideAttrs (old: {
      postInstall = (old.postInstall or "") + ''
        for app in "$out"/opt/*/; do
          if [ -f "$app/resources/build_info.json" ] && [ -d "$app/modules" ]; then
            ${lib.getExe jq} --arg root "''${app}modules" \
              '. + {disableUpdater: true, localModulesRoot: $root}' \
              "$app/resources/build_info.json" > build_info.json
            install -m444 build_info.json "$app/resources/build_info.json"
            rm -f build_info.json

            launcher="''${app}$(basename "$app")"
            if [ -f "$launcher" ]; then
              ${lib.optionalString (old ? stageModules) ''
                sed -i -e '\|^${old.stageModules} |d' "$launcher"
              ''}
              ${lib.optionalString (old ? disableBreakingUpdates) ''
                sed -i -e '\|^${lib.getExe old.disableBreakingUpdates}$|d' "$launcher"
              ''}
            fi
          fi
        done
      '';
    });
  }
