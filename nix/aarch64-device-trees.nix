# The device trees an ARM boot entry can apply by hardware ID: those of the
# kernel's own trees that systemd's hardware-ID database names, and Sekka's
# boards (nix/aarch64-boards.nix) for a kernel that can run them. See
# aarch64-device-trees.py for what the output holds.
{
  pkgs,
  buildPkgs ? pkgs,
  kernel,
  boards ? { },
}:
let
  inherit (pkgs) lib;
  boardList = lib.mapAttrsToList (name: board: {
    inherit name;
    inherit (board) compatible dtb;
    source = "${board.dtbSource}/${board.dtb}";
    hwids = "${board.hwids}";
  }) boards;
in
buildPkgs.runCommand "sekka-aarch64-device-trees-${kernel.version}"
  {
    nativeBuildInputs = [
      buildPkgs.python3
      buildPkgs.dtc
    ];
    boardsJson = builtins.toJSON boardList;
    passAsFile = [ "boardsJson" ];
  }
  ''
    python3 ${./aarch64-device-trees.py} \
      ${buildPkgs.systemdUkify}/lib/systemd/boot/hwids/aa64 ${kernel}/dtbs "$boardsJsonPath" "$out"
    cat "$out/summary.txt"
  ''
