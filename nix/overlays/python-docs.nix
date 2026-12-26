# CPython 3.14.11 and 3.15.3 name their search scorer relative to Doc/
# (`html_search_scorer = "tools/static/search_scorer.js"` in Doc/conf.py),
# and Sphinx opens it relative to the directory it runs in. CPython's own
# Makefile runs Sphinx in Doc/; Nixpkgs' `passthru.doc` runs sphinxHook from
# the source root (`sphinxRoot = "Doc"`), so the documentation fails with
# "No such file or directory: 'tools/static/search_scorer.js'".
#
# NixOS installs every system package's `doc` (documentation.doc.enable), and
# an interpreter's `withPackages` environments inherit its passthru, so any
# system with Python in its packages failed to build. Name the scorer from
# conf.py's own directory instead, which holds wherever Sphinx runs. Only the
# passthru `doc` changes: the interpreter's derivation stays Nixpkgs' own.
# Steps aside for an interpreter whose `doc` already patches the scorer.
final: prev:
let
  inherit (prev) lib;
  fixDoc =
    doc:
    if lib.hasInfix "search_scorer" (doc.postPatch or "") then
      doc
    else
      doc.overrideAttrs (old: {
        postPatch = (old.postPatch or "") + ''
          substituteInPlace Doc/conf.py --replace-warn \
            'html_search_scorer = "tools/static/search_scorer.js"' \
            'html_search_scorer = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tools", "static", "search_scorer.js")'
        '';
      });
  fixPython =
    name:
    prev.${name}.overrideAttrs (old: {
      passthru = old.passthru // {
        doc = fixDoc old.passthru.doc;
      };
    });
in
lib.genAttrs (builtins.filter (name: prev ? ${name}) [
  "python314"
  "python315"
]) fixPython
