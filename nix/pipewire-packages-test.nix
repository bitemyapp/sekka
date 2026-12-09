# Check the service packages and unchanged client libraries for each desktop.
{
  pkgs,
  installer,
  references,
  installed,
  patched,
  patchedWireplumber,
}:
let
  inherit (pkgs) lib;
  maxwell = pkgs.callPackage ./audeze-maxwell.nix { };
  configurations = {
    installed-default = installed.config;
    live-default = installer.config;
    iso-together = references.together.config;
  }
  // lib.mapAttrs' (
    name: s: lib.nameValuePair "live-${name}" s.configuration
  ) installer.config.specialisation
  // lib.mapAttrs' (name: s: lib.nameValuePair "iso-${name}" s.config) references.systems;
in
assert installed.pkgs.pipewire.outPath == pkgs.pipewire.outPath;
assert installer.pkgs.pipewire.outPath == pkgs.pipewire.outPath;
assert installed.pkgs.wireplumber.outPath == pkgs.wireplumber.outPath;
assert installer.pkgs.wireplumber.outPath == pkgs.wireplumber.outPath;
assert lib.all (s: s.pkgs.pipewire.outPath == pkgs.pipewire.outPath) (
  [ references.together ] ++ builtins.attrValues references.systems
);
assert lib.all (s: s.pkgs.wireplumber.outPath == pkgs.wireplumber.outPath) (
  [ references.together ] ++ builtins.attrValues references.systems
);
pkgs.writeText "sekka-pipewire-packages.json" (
  builtins.toJSON (
    lib.mapAttrs (
      name: config:
      let
        # `installed-default` is a partial eval without calamares.installUser,
        # so systemPackages is checked on every complete live and reference ISO
        # system (which covers Aizome, Tatami, Hyprland, Plasma, and GNOME).
        checkSystemPackages = name != "installed-default";
        systemWireplumbers = builtins.filter (
          p: (p.pname or null) == "wireplumber"
        ) config.environment.systemPackages;
      in
      assert config.services.pipewire.package.outPath == patched.outPath;
      assert config.services.pipewire.wireplumber.package.outPath == patchedWireplumber.outPath;
      assert (
        !checkSystemPackages || lib.all (p: p.outPath == patchedWireplumber.outPath) systemWireplumbers
      );
      assert builtins.elem maxwell.outPath (
        map (package: package.outPath) config.services.pipewire.wireplumber.configPackages
      );
      {
        inherit (config.services.pipewire) enable;
        package = config.services.pipewire.package.outPath;
        wireplumberPackage = config.services.pipewire.wireplumber.package.outPath;
      }
    ) configurations
  )
)
