# The Python documentation fix (nix/overlays/python-docs.nix, DEVELOPERS.md):
# builds each fixed interpreter's documentation, as a system with Python in
# its packages does, and checks that the fix reaches the interpreter's
# withPackages environments (whose `doc` NixOS installs too) while the
# interpreter itself stays Nixpkgs' own derivation, so nothing rebuilds.
{ pkgs, nixpkgs }:
let
  inherit (pkgs) lib;
  upstream = nixpkgs.legacyPackages.${pkgs.stdenv.hostPlatform.system};
  names = builtins.filter (name: upstream ? ${name}) [
    "python314"
    "python315"
  ];
  errors = lib.concatMap (
    name:
    let
      fixed = pkgs.${name};
      environment = fixed.withPackages (_: [ ]);
    in
    lib.optional (
      fixed.drvPath != upstream.${name}.drvPath
    ) "${name}: the interpreter's derivation changed, not only its documentation"
    ++ lib.optional (
      fixed.doc.drvPath == upstream.${name}.doc.drvPath
    ) "${name}: the documentation is Nixpkgs' own, without the fix"
    ++ lib.optional (
      environment.doc.drvPath != fixed.doc.drvPath
    ) "${name}.withPackages: the environment's documentation is not the fixed one"
  ) names;
in
pkgs.runCommand "sekka-python-docs"
  {
    docs = map (name: pkgs.${name}.doc) names;
  }
  ''
    ${lib.concatMapStringsSep "\n" (err: "echo ${lib.escapeShellArg err} >&2") errors}
    ${lib.optionalString (errors != [ ]) "exit 1"}
    for doc in $docs; do
      find "$doc" -name searchindex.js -print -quit | grep -q . || {
        echo "$doc: no search index" >&2
        exit 1
      }
    done
    mkdir -p $out
    printf '%s\n' $docs > $out/docs
  ''
