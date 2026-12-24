# Every packaged program built on Aizome's kit names X11's compose tables
# (SIDESTEP_XLOCALEDIR, read where sidestep-engine is compiled). NixOS has the
# tables nowhere the kit would find them by itself, and without them a dead
# key or a Compose sequence types its keys one by one. Each package sets the
# variable in its own build, so one that leaves it out is found here.
#
# Only that the tables are named and exist: typing is tried in the kit's own
# tests (.#checks.x86_64-linux.sukumo) and, in a session, in Settei
# (.#aizome-checks.settings).
{
  pkgs,
  # By name, for the message.
  packages,
}:
let
  inherit (pkgs) lib;
in
pkgs.runCommand "kit-compose-tables" { } ''
  named() {
    # grep ends with 1 when nothing matches and with more when it could not
    # read; the pipeline ends with grep's status.
    status=0
    found=$(grep -rhaoE '/nix/store/[a-z0-9]{32}-[^/]+/share/X11/locale' "$2" | sort -u) || status=$?
    case $status in
      0) ;;
      1)
        echo "$1: nothing in $2 names X11's compose tables (SIDESTEP_XLOCALEDIR)" >&2
        exit 1
        ;;
      *)
        echo "$1: could not read $2" >&2
        exit 1
        ;;
    esac
    for tables in $found; do
      if [ ! -f "$tables/compose.dir" ]; then
        echo "$1: $tables has no compose.dir" >&2
        exit 1
      fi
      echo "$1: $tables"
    done
  }
  ${lib.concatStrings (lib.mapAttrsToList (name: package: "named ${name} ${package}\n") packages)}
  touch $out
''
