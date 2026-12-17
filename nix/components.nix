# First-party source is always taken from this checkout, Aizome's with its
# toolkit, Sukumo (desktop/aizome/sukumo), and the catalog's applications
# from other repositories from Sekka's own inputs of those names.
{
  nixpkgs,
  applications,
  superluminal,
  tracy,
  uta,
}:
let
  systems = [
    "x86_64-linux"
    "aarch64-linux"
  ];
  forSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
in
rec {
  aizome = import ../desktop/aizome/nix { inherit nixpkgs; };
  tatami = {
    outPath = ../desktop/tatami;
    nixosModules.default = ../desktop/tatami/module.nix;
    packages = forSystems (pkgs: {
      tatami = pkgs.callPackage ../desktop/tatami/tool/package.nix { };
      displays = pkgs.callPackage ../desktop/tatami/displays/package.nix { };
      network = pkgs.callPackage ../desktop/tatami/network/package.nix { };
      bluetooth = pkgs.callPackage ../desktop/tatami/bluetooth/package.nix { };
      sound = pkgs.callPackage ../desktop/tatami/sound/package.nix { };
      activity = pkgs.callPackage ../desktop/tatami/activity/package.nix { };
      wallpapers = pkgs.callPackage ../desktop/tatami/wallpapers/package.nix { };
      elephant = pkgs.callPackage ../desktop/tatami/elephant/package.nix { };
    });
  };
  yukimi = {
    outPath = ../apps/yukimi;
    nixosModules.default = import ../apps/yukimi/nix/module.nix yukimi;
    packages = forSystems (pkgs: {
      yukimi = pkgs.callPackage ../apps/yukimi/nix/package.nix {
        nativeYukimi = aizome.packages.${pkgs.stdenv.hostPlatform.system}.aizome-yukimi;
      };
    });
  };
  kakehashi = {
    outPath = ../apps/kakehashi;
    packages = nixpkgs.lib.genAttrs systems (system: {
      inherit (catalog.packages.${system}) kakehashi;
    });
  };
  # The catalog's applications from this flake (source "sekka"): its own, and
  # those other repositories package, built with the applications' Nixpkgs.
  # checks.application-platforms resolves the same definition for ARM.
  catalog = {
    packagesFor = target: {
      kakehashi =
        (import ./kakehashi.nix {
          pkgs = nixpkgs.legacyPackages.${target};
        }).package;
      # Some upstream flakes have no output for a target (Superluminal on ARM).
      # Let checks report that absence without evaluating a missing attribute.
      superluminal = superluminal.packages.${target}.default or null;
      tracy = tracy.packages.${target}.tracy or null;
      # With the session's fonts, which it draws with too.
      uta = import ./uta.nix {
        pkgs = applications.legacyPackages.${target};
        inherit uta;
        inherit (aizome.packages.${target}) fonts;
      };
    };
    packages = nixpkgs.lib.genAttrs systems catalog.packagesFor;
  };
  calamares = {
    outPath = ../installer/genkan;
    nixosModules = {
      default.imports = [
        calamares.nixosModules.desktops
        calamares.nixosModules.applications
      ];
      desktops.imports = [
        ../installer/genkan/rust/system
        tatami.nixosModules.default
        yukimi.nixosModules.default
        aizome.nixosModules.default
      ];
      # Installed systems make this flake's inputs their own, so these are the
      # same store paths as `nix run .#push-cache` publishes for the free ones.
      applications = { pkgs, ... }: {
        key = "sekka#applications";
        imports = [ ../installer/genkan/rust/src/applications.nix ];
        _module.args.sekkaPackages = catalog.packages.${pkgs.stdenv.hostPlatform.system};
      };
    };
  };
}
