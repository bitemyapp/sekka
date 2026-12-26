# Reusable NixOS VM test module providing Sekka's patched GNOME Keyring
# (`modules/gnome-keyring-fixes.nix`) and the D-Bus tools (`dbus-run-session`,
# `dbus-send`) needed to verify `org.freedesktop.secrets` ownership before
# launching keyring-dependent apps, with Python for the probes (and the fix
# its documentation needs to build, `modules/python-docs-fix.nix`).
{ pkgs, ... }:
{
  imports = [
    ../modules/gnome-keyring-fixes.nix
    ../modules/python-docs-fix.nix
  ];
  services.gnome.gnome-keyring.enable = true;
  environment.systemPackages = [
    pkgs.dbus
    pkgs.python3
  ];
}
