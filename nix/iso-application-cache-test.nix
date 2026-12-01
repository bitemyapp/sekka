# The media carries the offline application cache, and Uta, an optional
# application, stays out of it (uta-installation checks the catalog side).
{
  pkgs,
  applicationCatalog,
  installer,
}:
let
  inherit (pkgs) lib;
  iso = installer.config;
  arm = installer.pkgs.stdenv.hostPlatform.isAarch64;
  ids = map (app: app.id);
  offline = ids applicationCatalog.preloaded;
  online = lib.subtractLists offline (ids applicationCatalog.catalog);
  lists = map (entry: entry.target) iso.isoImage.contents;
in
assert builtins.elem (toString applicationCatalog.cache) (map toString iso.isoImage.storeContents);
assert
  !(lib.any (file: file.target == "/calamares/closures/application-uta.paths") iso.isoImage.contents);
assert
  !arm
  || (
    lib.all applicationCatalog.redistributable applicationCatalog.preloaded
    && lib.all (id: builtins.elem id online) [
      "google-chrome"
      "vscode"
      "uta"
    ]
    && builtins.elem "firefox" offline
    && lib.all (id: builtins.elem "/calamares/closures/application-${id}.paths" lists) offline
    && lib.all (id: !(builtins.elem "/calamares/closures/application-${id}.paths" lists)) online
  );
pkgs.writeText "iso-application-cache.json" (
  builtins.toJSON (
    {
      applicationCache = true;
      utaPreloaded = false;
    }
    // lib.optionalAttrs arm { inherit offline online; }
  )
)
