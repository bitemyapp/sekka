# SPDX-License-Identifier: GPL-3.0-or-later
# Discord 1.0.171 (and current PTB/Canary/Development builds) removed the legacy
# module updater, so Nixpkgs' staged `~/.config/discord/<version>/modules` link
# and `SKIP_MODULE_UPDATE` settings are ignored and Discord crashes at startup
# with `Cannot find module 'discord_desktop_core'` (NixOS/nixpkgs#587050).
#
# Backport NixOS/nixpkgs#596428 by wrapping `callPackage` inside `.override`
# rather than pinning `unwrappedDiscord` (which would leak stable's build into
# sibling channels and make downstream `.override` flags inert). Steps aside
# automatically once Nixpkgs supplies `localModulesRoot` or adds `jq`
# unconditionally to `unwrappedDiscord.nativeBuildInputs`, and honors
# `disableUpdates = false`.
{
  lib,
  jq,
  isLinux,
}:
upstream:
let
  unwrapped = upstream.unwrappedDiscord;
  hasUpstreamFix =
    drv:
    lib.hasInfix "localModulesRoot" (drv.postInstall or "")
    || builtins.any (dep: (dep.pname or "") == "jq") (drv.nativeBuildInputs or [ ]);
  needsFix =
    isLinux
    && upstream ? override
    && upstream ? unwrappedDiscord
    && lib.versionAtLeast (upstream.version or "0") "1.0.171"
    && !(hasUpstreamFix unwrapped);
in
if !needsFix then
  upstream
else
  upstream.override (old: {
    callPackage =
      fn: args:
      let
        result = old.callPackage fn args;
        disableUpdates = args.disableUpdates or true;
      in
      # `callPackage ./metadata.nix { }` returns a plain attrset; only
      # `linux.nix`'s result is a derivation.
      if lib.isDerivation result && disableUpdates && !(hasUpstreamFix result) then
        result.overrideAttrs (o: {
          postInstall = (o.postInstall or "") + ''
            for app in "$out"/opt/*/; do
              if [ -f "$app/resources/build_info.json" ] && [ -d "$app/modules" ]; then
                ${lib.getExe jq} --arg root "''${app}modules" \
                  '. + {disableUpdater: true, localModulesRoot: $root}' \
                  "$app/resources/build_info.json" > build_info.json
                install -m444 build_info.json "$app/resources/build_info.json"
                rm -f build_info.json

                launcher="''${app}$(basename "$app")"
                if [ -f "$launcher" ]; then
                  ${lib.optionalString (o ? stageModules) ''
                    sed -i -e '\|^${o.stageModules} |d' "$launcher"
                  ''}
                  ${lib.optionalString (o ? disableBreakingUpdates) ''
                    sed -i -e '\|^${lib.getExe o.disableBreakingUpdates}$|d' "$launcher"
                  ''}
                fi
              fi
            done
          '';
        })
      else
        result;
  })
