# The media carries the offline cache. Only preloaded applications get
# per-application closure lists.
{
  pkgs,
  applicationCatalog,
  installer,
}:
let
  inherit (pkgs) lib;
  iso = installer.config;
  targets = map (file: file.target) iso.isoImage.contents;
  hasList = id: builtins.elem "/calamares/closures/application-${id}.paths" targets;
in
assert builtins.elem (toString applicationCatalog.cache) (map toString iso.isoImage.storeContents);
assert lib.all (app: hasList app.id == (app.preload or true)) applicationCatalog.catalog;
pkgs.writeText "iso-application-cache.json" (
  builtins.toJSON {
    applicationCache = true;
    utaPreloaded = hasList "uta";
    openbnetPreloaded = hasList "openbnet";
  }
)
