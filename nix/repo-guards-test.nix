# Runs static repository structural guards against Sekka's carried overlays,
# fix modules, DEVELOPERS.md documentation, and VM test files.
{ pkgs }:
let
  src = pkgs.lib.fileset.toSource {
    root = ./..;
    fileset = pkgs.lib.fileset.unions [
      ../DEVELOPERS.md
      ../modules
      ../nix
      ../scripts/check_repo_guards.py
      ../tests
    ];
  };
in
pkgs.runCommand "sekka-repo-guards" { nativeBuildInputs = [ pkgs.python3 ]; } ''
  python3 ${src}/scripts/check_repo_guards.py ${src}
  touch "$out"
''
