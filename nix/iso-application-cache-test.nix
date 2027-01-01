# The media carries the offline application cache, and optional download-only
# applications (Uta and Sekka Edu) stay out of it.
{
  pkgs,
  applicationCatalog,
  installer,
}:
let
  inherit (pkgs) lib;
  iso = installer.config;
  notPreloaded =
    id:
    !(lib.any (
      file: file.target == "/calamares/closures/application-${id}.paths"
    ) iso.isoImage.contents);
in
assert builtins.elem (toString applicationCatalog.cache) (map toString iso.isoImage.storeContents);
assert notPreloaded "uta";
assert notPreloaded "sekka-kids";
assert notPreloaded "anzan";
assert notPreloaded "ondoku";
pkgs.writeText "iso-application-cache.json" (
  builtins.toJSON {
    applicationCache = true;
    utaPreloaded = false;
    sekkaEduPreloaded = false;
  }
)
