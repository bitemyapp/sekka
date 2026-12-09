# Exercise the packaged Signal keyring launcher, desktop entry, and closure
# bounds (no full systemd or KWallet bloat).
{ pkgs }:
let
  package = pkgs.runCommand "signal-launcher-fixture" { } ''
    mkdir -p $out/bin $out/share/applications
    cat > $out/bin/signal-desktop <<'PYEOF'
    #!${pkgs.python3}/bin/python3
    import json, sys
    print(json.dumps(sys.argv[1:]))
    PYEOF
    chmod +x $out/bin/signal-desktop
    cat > $out/share/applications/signal.desktop <<DESKEOF
    [Desktop Entry]
    Name=Signal
    Type=Application
    Exec=$out/bin/signal-desktop %U
    DESKEOF
  '';
  withKeyring = import ../installer/genkan/rust/src/keyring.nix {
    inherit pkgs;
    inherit (pkgs) lib;
  };
  wrapped = withKeyring { id = "signal"; } package;
  closure = pkgs.closureInfo { rootPaths = [ wrapped ]; };
in
pkgs.runCommand "signal-keyring-check"
  {
    nativeBuildInputs = [
      (pkgs.python3.withPackages (ps: [
        ps.dbus-python
        ps.pygobject3
      ]))
      pkgs.dbus
      pkgs.shellcheck
    ];
  }
  ''
    ${pkgs.lib.optionalString (builtins.pathExists ../installer/genkan/rust/src/signal-keyring.sh) ''
      shellcheck -s bash ${../installer/genkan/rust/src/signal-keyring.sh}
    ''}
    # Guard against pulling full systemd, KWallet, Qt 6, KDE Frameworks, or Plasma into the Signal wrapper.
    if grep -qE "kwallet|qtbase|qt6|kf[56]-|-kde-|-plasma-|-systemd-[0-9]" ${closure}/store-paths; then
      echo "Unexpected bloat in Signal wrapper closure:" >&2
      grep -E "kwallet|qtbase|qt6|kf[56]-|-kde-|-plasma-|-systemd-[0-9]" ${closure}/store-paths >&2
      exit 1
    fi
    python3 ${../tests/test_signal_keyring.py} ${wrapped} ${package}
    touch $out
  ''
