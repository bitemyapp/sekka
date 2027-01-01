# Check optional Edutainment installation, Sekka Kids auto-inclusion, split
# packaging, and absence from the ISO's offline application cache.
{
  pkgs,
  applicationCatalog,
  installer,
  sekka-kids,
  sekka-anzan,
  sekka-ondoku,
}:
let
  inherit (pkgs) lib;
  catalog = applicationCatalog.catalog;
  find = id: lib.findFirst (app: app.id == id) null catalog;
  kidsEntry = find "sekka-kids";
  anzanEntry = find "anzan";
  ondokuEntry = find "ondoku";
  edutainment = builtins.filter (app: app.category == "Edutainment") catalog;

  # Evaluate both explicit and single-app selections (without listing
  # sekka-kids explicitly): every edutainment app must still install Sekka Kids.
  kidsOnly = (applicationCatalog.evaluate [ "sekka-kids" ]).config;
  anzanOnly = (applicationCatalog.evaluate [ "anzan" ]).config;
  ondokuOnly = (applicationCatalog.evaluate [ "ondoku" ]).config;
  allEdutainment =
    (applicationCatalog.evaluate [
      "sekka-kids"
      "anzan"
      "ondoku"
    ]).config;
  empty = applicationCatalog.empty.config;
  preloaded = applicationCatalog.preloadedSystem.config;
  iso = installer.config;

  manifest =
    config:
    builtins.fromJSON (
      builtins.unsafeDiscardStringContext config.environment.etc."installer-applications.json".text
    );
  hasPkg =
    pkg: config: lib.any (package: toString package == toString pkg) config.environment.systemPackages;
  hasKids = hasPkg sekka-kids;
  hasAnzan = hasPkg sekka-anzan;
  hasOndoku = hasPkg sekka-ondoku;
in
assert kidsEntry != null && anzanEntry != null && ondokuEntry != null;
assert builtins.all (
  app:
  app.source == "sekka"
  && !app.preload
  && !(app.unfree or false)
  && (app.id == "sekka-kids" || builtins.elem "sekka-kids" (app.requires or [ ]))
) edutainment;
# Selecting Sekka Kids alone installs only Sekka Kids.
assert hasKids kidsOnly && !hasAnzan kidsOnly && !hasOndoku kidsOnly;
assert (manifest kidsOnly).selected == [ "sekka-kids" ];
# Selecting Anzan or Ondoku without naming sekka-kids still installs Sekka Kids
# regardless, without pulling the other edutainment app.
assert hasKids anzanOnly && hasAnzan anzanOnly && !hasOndoku anzanOnly;
assert builtins.elem "sekka-kids" (manifest anzanOnly).selected;
assert builtins.elem "anzan" (manifest anzanOnly).selected;
assert hasKids ondokuOnly && hasOndoku ondokuOnly && !hasAnzan ondokuOnly;
assert builtins.elem "sekka-kids" (manifest ondokuOnly).selected;
assert builtins.elem "ondoku" (manifest ondokuOnly).selected;
# Selecting all three installs all three cleanly.
assert hasKids allEdutainment && hasAnzan allEdutainment && hasOndoku allEdutainment;
assert
  (manifest allEdutainment).selected == [
    "sekka-kids"
    "anzan"
    "ondoku"
  ];
# None of the Edutainment apps are preloaded on the ISO or default empty system.
assert
  !hasKids empty
  && !hasAnzan empty
  && !hasOndoku empty
  && !hasKids preloaded
  && !hasAnzan preloaded
  && !hasOndoku preloaded
  && !hasKids iso
  && !hasAnzan iso
  && !hasOndoku iso;
assert builtins.all (id: !(builtins.elem id (manifest preloaded).selected)) [
  "sekka-kids"
  "anzan"
  "ondoku"
];
pkgs.runCommand "sekka-edu-installation-check" { } ''
    # Each split package ships only its own binary, desktop entry and icon.
    test -x ${sekka-kids}/bin/sekka-kids
    test ! -e ${sekka-kids}/bin/sekka-anzan
    test ! -e ${sekka-kids}/bin/sekka-ondoku
    test -f ${sekka-kids}/share/applications/computer.sekka.Kids.desktop
    test -f ${sekka-kids}/share/icons/hicolor/scalable/apps/computer.sekka.Kids.svg
    grep -qF 'SEKKA_EDU_KOKORO' ${sekka-kids}/bin/sekka-kids
    grep -qF 'SEKKA_EDU_SHERPA_ONNX' ${sekka-kids}/bin/sekka-kids
    ! grep -qF 'SEKKA_EDU_WHISPER' ${sekka-kids}/bin/sekka-kids

    test -x ${sekka-anzan}/bin/sekka-anzan
    test ! -e ${sekka-anzan}/bin/sekka-kids
    test ! -e ${sekka-anzan}/bin/sekka-ondoku
    test -f ${sekka-anzan}/share/applications/computer.sekka.Anzan.desktop
    test -f ${sekka-anzan}/share/icons/hicolor/scalable/apps/computer.sekka.Anzan.svg
    grep -qF 'SEKKA_EDU_KOKORO' ${sekka-anzan}/bin/sekka-anzan
    grep -qF 'SEKKA_EDU_SHERPA_ONNX' ${sekka-anzan}/bin/sekka-anzan
    ! grep -qF 'SEKKA_EDU_WHISPER' ${sekka-anzan}/bin/sekka-anzan

    test -x ${sekka-ondoku}/bin/sekka-ondoku
    test ! -e ${sekka-ondoku}/bin/sekka-kids
    test ! -e ${sekka-ondoku}/bin/sekka-anzan
    test -f ${sekka-ondoku}/share/applications/computer.sekka.Ondoku.desktop
    test -f ${sekka-ondoku}/share/icons/hicolor/scalable/apps/computer.sekka.Ondoku.svg
    grep -qF 'SEKKA_EDU_KOKORO' ${sekka-ondoku}/bin/sekka-ondoku
    grep -qF 'SEKKA_EDU_SHERPA_ONNX' ${sekka-ondoku}/bin/sekka-ondoku
    grep -qF 'SEKKA_EDU_WHISPER' ${sekka-ondoku}/bin/sekka-ondoku
    grep -qF 'SEKKA_EDU_READING_FONT' ${sekka-ondoku}/bin/sekka-ondoku

    cat > $out <<'EOF'
  ${builtins.toJSON {
    catalog = edutainment;
    kidsOnly = (manifest kidsOnly).selected;
    anzanOnly = (manifest anzanOnly).selected;
    ondokuOnly = (manifest ondokuOnly).selected;
    allEdutainment = (manifest allEdutainment).selected;
    packages = {
      sekka-kids = toString sekka-kids;
      sekka-anzan = toString sekka-anzan;
      sekka-ondoku = toString sekka-ondoku;
    };
    isoPreloaded = false;
  }}
  EOF
''
