# Check optional Aizu installation separately from the ISO's offline app cache.
{
  pkgs,
  applicationCatalog,
  installer,
  aizu,
}:
let
  inherit (pkgs) lib;
  catalog = applicationCatalog.catalog;
  entry = lib.findFirst (app: app.id == "aizu") null catalog;
  signalIdx = lib.lists.findFirstIndex (app: app.id == "signal") (-1) catalog;
  aizuIdx = lib.lists.findFirstIndex (app: app.id == "aizu") (-1) catalog;
  selected = (applicationCatalog.evaluate [ "aizu" ]).config;
  empty = applicationCatalog.empty.config;
  preloaded = applicationCatalog.preloadedSystem.config;
  manifest =
    config:
    builtins.fromJSON (
      builtins.unsafeDiscardStringContext config.environment.etc."installer-applications.json".text
    );
  hasAizu =
    config: lib.any (package: toString package == toString aizu) config.environment.systemPackages;
  iso = installer.config;
in
assert entry != null && entry.source == "sekka" && !entry.preload && !(entry.unfree or false);
assert signalIdx >= 0 && aizuIdx == signalIdx + 1;
assert hasAizu selected && (manifest selected).selected == [ "aizu" ];
assert !hasAizu empty && !hasAizu preloaded && !hasAizu iso;
assert !(builtins.elem "aizu" (manifest preloaded).selected);
assert aizu.meta.license.spdxId == "AGPL-3.0-only";
pkgs.writeText "aizu-installation.json" (
  builtins.toJSON {
    catalog = entry;
    selected = (manifest selected).selected;
    preload = (manifest preloaded).selected;
    package = toString aizu;
    license = aizu.meta.license.spdxId;
    isoPreloaded = false;
  }
)
