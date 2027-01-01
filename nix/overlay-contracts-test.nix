# Generic contract check for Sekka's carried Nixpkgs overlays (both
# `overlays.default` and the overlays installed systems activate via
# `nixosModules.default`).
#
# Catches the classic Nix overlay bugs automatically:
# - Pinning a sub-derivation (`unwrappedDiscord = ...`) in `.override`, which
#   leaks stable's build into sibling channels (`discord-ptb`, `discord-canary`,
#   `discord-development`) and makes downstream `.override` flags inert.
# - Changing a package's identity (`pname`, `version`, `meta.mainProgram`) or
#   collapsing its `passthru.tests` variants.
# - Overriding conditional feature flags (such as `disableUpdates = false`)
#   when backporting a fix.
{
  pkgs,
  nixpkgs,
  overlays,
  extraPackages ? [ ],
}:
let
  inherit (pkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;
  upstreamPkgs = import nixpkgs {
    inherit system;
    config.allowUnfree = true;
  };
  composed = lib.composeManyExtensions overlays;
  overlaidPkgs = import nixpkgs {
    inherit system;
    config.allowUnfree = true;
    overlays = [ composed ];
  };
  overlayNames = builtins.attrNames (composed overlaidPkgs upstreamPkgs);
  checkedNames = lib.unique (
    builtins.filter (name: upstreamPkgs ? ${name} && overlaidPkgs ? ${name}) (
      overlayNames ++ extraPackages
    )
  );

  checkPackage =
    name:
    let
      up = upstreamPkgs.${name};
      ov = overlaidPkgs.${name};
      isDrv = lib.isDerivation up && lib.isDerivation ov;

      identityErrors = lib.optionals isDrv (
        lib.optional ((ov.pname or null) != (up.pname or null))
          "${name}: pname changed from ${toString (up.pname or "<none>")} to ${
            toString (ov.pname or "<none>")
          }"
        ++
          lib.optional ((ov.version or null) != (up.version or null))
            "${name}: version changed from ${toString (up.version or "<none>")} to ${
              toString (ov.version or "<none>")
            }"
        ++
          lib.optional ((ov.meta.mainProgram or null) != (up.meta.mainProgram or null))
            "${name}: meta.mainProgram changed from ${toString (up.meta.mainProgram or "<none>")} to ${
              toString (ov.meta.mainProgram or "<none>")
            }"
      );

      unwrappedAttrs = lib.optionals isDrv (
        builtins.filter
          (
            attr: (up ? ${attr}) && (ov ? ${attr}) && lib.isDerivation up.${attr} && lib.isDerivation ov.${attr}
          )
          [
            "unwrapped"
            "unwrappedDiscord"
          ]
      );

      unwrappedErrors = lib.concatMap (
        attr:
        let
          upU = up.${attr};
          ovU = ov.${attr};
        in
        lib.optional ((ovU.pname or null) != (upU.pname or null))
          "${name}.${attr}: pname changed from ${toString (upU.pname or "<none>")} to ${
            toString (ovU.pname or "<none>")
          }"
        ++
          lib.optional ((ovU.version or null) != (upU.version or null))
            "${name}.${attr}: version changed from ${toString (upU.version or "<none>")} to ${
              toString (ovU.version or "<none>")
            }"
        ++
          lib.optional ((ovU.meta.mainProgram or null) != (upU.meta.mainProgram or null))
            "${name}.${attr}: meta.mainProgram changed from ${toString (upU.meta.mainProgram or "<none>")} to ${
              toString (ovU.meta.mainProgram or "<none>")
            }"
      ) unwrappedAttrs;

      # Every `passthru.tests.<t>` derivation that differs from `up` upstream
      # must still differ from `ov` (and keep its upstream `name`), and if it
      # varies `unwrappedDiscord` upstream, it must still vary it after overlay.
      upTests =
        if isDrv && (up ? passthru.tests) && builtins.isAttrs up.passthru.tests then
          up.passthru.tests
        else
          { };
      ovTests =
        if isDrv && (ov ? passthru.tests) && builtins.isAttrs ov.passthru.tests then
          ov.passthru.tests
        else
          { };
      testErrors = lib.concatMap (
        tName:
        let
          upT = upTests.${tName};
          ovT = ovTests.${tName} or null;
        in
        if !(lib.isDerivation upT) then
          [ ]
        else if !(lib.isDerivation ovT) then
          [ "${name}.passthru.tests.${tName}: missing or not a derivation after overlay" ]
        else
          lib.optional (upT.drvPath != up.drvPath && ovT.drvPath == ov.drvPath)
            "${name}.passthru.tests.${tName}: collapsed onto plain ${name} (downstream .override became inert)"
          ++ lib.optional (
            ovT.name != upT.name
          ) "${name}.passthru.tests.${tName}: name changed from ${upT.name} to ${ovT.name}"
          ++
            lib.optionals
              (
                (up ? unwrappedDiscord)
                && (ov ? unwrappedDiscord)
                && (upT ? unwrappedDiscord)
                && (ovT ? unwrappedDiscord)
                && lib.isDerivation upT.unwrappedDiscord
                && lib.isDerivation ovT.unwrappedDiscord
              )
              (
                lib.optional
                  (
                    upT.unwrappedDiscord.drvPath != up.unwrappedDiscord.drvPath
                    && ovT.unwrappedDiscord.drvPath == ov.unwrappedDiscord.drvPath
                  )
                  "${name}.passthru.tests.${tName}: unwrappedDiscord collapsed onto plain ${name}.unwrappedDiscord (override flag ignored)"
              )
      ) (builtins.attrNames upTests);

      # If an overlaid package exposes `disableUpdates` on `.override`,
      # passing `disableUpdates = false` must not force `disableUpdater: true`.
      overrideArgs = if isDrv && (ov ? override) then lib.functionArgs ov.override else { };
      disableUpdatesErrors = lib.optionals (overrideArgs ? disableUpdates) (
        let
          noDisable = ov.override { disableUpdates = false; };
          unwrappedPost =
            if noDisable ? unwrappedDiscord && lib.isDerivation noDisable.unwrappedDiscord then
              noDisable.unwrappedDiscord.postInstall or ""
            else
              noDisable.postInstall or "";
        in
        lib.optional (lib.hasInfix "disableUpdater: true" unwrappedPost) "${name}.override { disableUpdates = false; }: still injects disableUpdater: true"
      );
    in
    {
      inherit name;
      errors = identityErrors ++ unwrappedErrors ++ testErrors ++ disableUpdatesErrors;
    };

  results = map checkPackage checkedNames;
  # Both public interfaces install the GRUB overlay. A second copy of the
  # patch in either target would fail the package's patch phase.
  grubPatchErrors =
    lib.concatMap
      (
        name:
        lib.optional
          (lib.count (p: p == ./patches/grub-xfs-btree-bounds.patch) overlaidPkgs.${name}.patches != 1)
          "${name}: composing overlays.default with nixosModules.default must apply the XFS patch exactly once"
      )
      [
        "grub2"
        "grub2_efi"
      ];
  allErrors = (lib.concatMap (r: r.errors) results) ++ grubPatchErrors;
in
pkgs.runCommand "sekka-overlay-contracts"
  {
    passAsFile = [ "report" ];
    report = builtins.toJSON {
      checked = checkedNames;
      errors = allErrors;
    };
  }
  ''
    ${lib.optionalString (allErrors != [ ]) ''
      echo "Overlay contract violations:" >&2
      ${lib.concatMapStringsSep "\n" (err: "echo ${lib.escapeShellArg "  - ${err}"} >&2") allErrors}
      exit 1
    ''}
    cp "$reportPath" "$out"
  ''
