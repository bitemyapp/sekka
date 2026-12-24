# Verifies Aizome routes Qt file/folder dialogs to Hako's portal chooser
# (QT_QPA_PLATFORMTHEME=xdgdesktopportal) without leaking globally to other
# desktops, and exposes GTK 3 and desktop GSettings schemas in XDG_DATA_DIRS
# so programs that bypass the portal or explicitly force
# QT_QPA_PLATFORMTHEME=gtk3 do not abort in GIO.
{ pkgs, inputs }:
let
  inherit (pkgs) lib;
  alone =
    (inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      modules = [
        inputs.aizome.nixosModules.default
        {
          programs.aizome.enable = true;
          system.stateVersion = "26.11";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "none";
            fsType = "tmpfs";
          };
        }
      ];
    }).config;
  coexist =
    (inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      modules = [
        inputs.calamares.nixosModules.desktops
        {
          calamares.desktops = [
            "aizome"
            "gnome"
            "plasma"
            "tatami"
          ];
          calamares.defaultDesktop = "aizome";
          system.stateVersion = "26.11";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "none";
            fsType = "tmpfs";
          };
        }
      ];
    }).config;
  splitDataDirs =
    cfg:
    let
      raw = cfg.environment.sessionVariables.XDG_DATA_DIRS or "";
    in
    lib.concatMap (lib.splitString ":") (if builtins.isList raw then raw else [ raw ]);
  envLines = lib.splitString "\n" alone.environment.etc."xdg/aizome/environment".text;
  dataDirs = splitDataDirs alone;
  coexistDataDirs = splitDataDirs coexist;
  hasPath =
    needle: haystack:
    lib.hasInfix (builtins.unsafeDiscardStringContext needle) (
      builtins.unsafeDiscardStringContext haystack
    );
  pamEnv = alone.environment.etc."pam/environment".text;
  coexistPamEnv = coexist.environment.etc."pam/environment".text;
  gtk3SchemaDir = "${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}";
  desktopSchemaDir = "${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}";
  schemaDataDirs = lib.concatStringsSep ":" [
    gtk3SchemaDir
    desktopSchemaDir
  ];
in
assert builtins.elem "QT_QPA_PLATFORMTHEME=xdgdesktopportal" envLines;
assert !(builtins.elem "QT_QPA_PLATFORMTHEME=gtk3" envLines);
assert builtins.elem "GTK_USE_PORTAL=1" envLines;
assert !(alone.environment.variables ? QT_QPA_PLATFORMTHEME);
assert !(alone.environment.sessionVariables ? QT_QPA_PLATFORMTHEME);
assert !(coexist.environment.variables ? QT_QPA_PLATFORMTHEME);
assert !(coexist.environment.sessionVariables ? QT_QPA_PLATFORMTHEME);
assert builtins.elem gtk3SchemaDir dataDirs;
assert builtins.elem desktopSchemaDir dataDirs;
assert builtins.elem gtk3SchemaDir coexistDataDirs;
assert builtins.elem desktopSchemaDir coexistDataDirs;
assert hasPath gtk3SchemaDir pamEnv;
assert hasPath desktopSchemaDir pamEnv;
assert hasPath "/run/current-system/sw/share" pamEnv;
assert hasPath gtk3SchemaDir coexistPamEnv;
assert hasPath desktopSchemaDir coexistPamEnv;
assert hasPath "/run/current-system/sw/share" coexistPamEnv;
assert builtins.elem pkgs.xdg-desktop-portal-gtk alone.xdg.portal.extraPortals;
assert builtins.elem alone.programs.aizome.package alone.xdg.portal.configPackages;
pkgs.runCommand "aizome-qt-portal-chooser"
  {
    nativeBuildInputs = [ pkgs.glib ];
  }
  ''
    set -euo pipefail
    grep -qx 'org.freedesktop.impl.portal.FileChooser=aizome' \
      ${../desktop/aizome/session/aizome-portals.conf}
    test -f ${pkgs.qt6.qtbase}/${pkgs.qt6.qtbase.qtPluginPrefix}/platformthemes/libqxdgdesktopportal.so
    test -f ${pkgs.qt5.qtbase.bin}/${pkgs.qt5.qtbase.qtPluginPrefix}/platformthemes/libqxdgdesktopportal.so
    test -f ${gtk3SchemaDir}/glib-2.0/schemas/gschemas.compiled
    test -f ${desktopSchemaDir}/glib-2.0/schemas/gschemas.compiled
    schemas=$(XDG_DATA_DIRS=${lib.escapeShellArg schemaDataDirs} gsettings list-schemas)
    printf '%s\n' "$schemas" | grep -qx 'org.gtk.Settings.FileChooser'
    printf '%s\n' "$schemas" | grep -qx 'org.gnome.desktop.interface'
    printf 'QT_QPA_PLATFORMTHEME=xdgdesktopportal + GSettings schemas + coexistence verified\n' > "$out"
  ''
