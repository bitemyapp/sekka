# Resolve the catalog against maintained, locked application sources.
{
  inputs,
  system ? "x86_64-linux",
}:
let
  inherit (inputs.nixpkgs) lib;
  # Genkan's source as a path: reading through it needs no store copy (see
  # nix/calamares.nix).
  genkan = inputs.calamares.outPath;
  entries = builtins.fromJSON (builtins.readFile (genkan + "/rust/src/applications.json"));
  specialArgs = {
    applicationPkgs = import inputs.applications {
      inherit system;
      config.allowUnfree = true;
    };
    aiPackages = inputs.ai-apps.packages.${system};
    ompPackage = inputs.omp.packages.${system}.omp;
  };
  # As installer/genkan/rust/src/applications.nix resolves them; the module
  # gets Sekka's own packages from nix/components.nix.
  sources = {
    ai = import ./ai-packages.nix specialArgs.aiPackages;
    sekka = inputs.catalog.packages.${system};
  };
  # Genkan and the ISO preload only applications available on this system.
  # Resolve them with the same metadata and platform lists as installed Yukimi.
  catalog = builtins.filter (app: app.unavailable == null) (
    import ../apps/yukimi/nix/catalog.nix {
      inherit lib;
      inherit (specialArgs.applicationPkgs) config;
      inherit (specialArgs.applicationPkgs.stdenv) hostPlatform;
      listed = app: (app.source or "nixpkgs") != "nixpkgs";
      packagesFor = app: map (name: specialArgs.applicationPkgs.${name} or null) app.packages;
    } entries
  );
  redistributes = import ./redistributable.nix { inherit lib; };
  # Unfree catalog entries must positively name redistributable licences.
  # Superluminal, for example, declares no licence in its package metadata.
  redistributable =
    app:
    !(app.unfree or false)
    || lib.all (package: (package.meta.license or [ ]) != [ ] && redistributes package) (
      packageList app
    );
  armMedia = system == "aarch64-linux";
  evaluateWith =
    restrictUnfree: ids:
    let
      policy =
        if restrictUnfree then { allowUnfreePredicate = redistributes; } else { allowUnfree = true; };
    in
    inputs.nixpkgs.lib.nixosSystem {
      inherit system;
      specialArgs =
        specialArgs
        // lib.optionalAttrs restrictUnfree {
          applicationPkgs = import inputs.applications {
            inherit system;
            config = policy;
          };
        };
      modules = [
        inputs.calamares.nixosModules.applications
        {
          calamares.applications = ids;
          calamares.installUser = "catalog-test";
          nixpkgs.config = policy;
          users.users.catalog-test.isNormalUser = true;
          fileSystems."/" = {
            device = "/dev/disk/by-label/test";
            fsType = "ext4";
          };
          boot.loader.grub.enable = false;
          system.stateVersion = "26.11";
        }
      ];
    };
  evaluate = evaluateWith false;
  all = evaluate (map (app: app.id) catalog);
  # No application chosen; uta-installation checks the same system.
  empty = evaluate [ ];
  # What Genkan offers. On ARM it leaves out applications that no cache has
  # an aarch64-linux build of: choosing one would compile it on the computer
  # being installed, during installation. LibreOffice had none in
  # cache.nixos.org at this PR's lock (nixpkgs f13cc226, checked
  # 2026-12-11), and Sekka's cache builds ARM only with SEKKA_CACHE_AARCH64.
  # Its CppunitTest suite also crashes qemu-aarch64 in emulated workstation
  # builds. It stays in `catalog`, so installed-systems still asks push-cache
  # to build it for ARM; offer it again once a cache has it.
  uncachedOnArm = [ "libreoffice" ];
  offered = builtins.filter (app: !armMedia || !builtins.elem app.id uncachedOnArm) catalog;
  # Catalog visibility and offline media contents are separate policies.
  # Download-only apps remain selectable and eligible for the binary cache.
  preloaded = builtins.filter (
    app: (app.preload or true) && (!armMedia || redistributable app)
  ) offered;
  # Every preloaded app installed: the ISO's offline application cache.
  preloadedSystem = evaluateWith armMedia (map (app: app.id) preloaded);
  catalogPackage = import (genkan + "/rust/src/catalog-package.nix") {
    inherit lib;
    pkgs = specialArgs.applicationPkgs;
  };
  # Steam is the one `programs.steam` builds, as the module installs it
  # (`fromPrograms` there). It follows the system it is built for: the
  # media carry the preloaded system's (`cache` below), so that one is
  # listed.
  fromPrograms = lib.optionalAttrs (builtins.any (app: app.id == "steam") catalog) {
    steam = preloadedSystem.config.programs.steam.package;
  };
  packageList =
    app:
    if (app.source or "nixpkgs") == "omp" then
      [ specialArgs.ompPackage ]
    else
      map (
        name:
        catalogPackage app (
          if (app.source or "nixpkgs") == "nixpkgs" && fromPrograms ? ${name} then
            fromPrograms.${name}
          else
            (sources.${app.source or "nixpkgs"} or specialArgs.applicationPkgs).${name}
        )
      ) app.packages;
  # What the system the media carry installs.
  carried = map toString (
    builtins.filter lib.isDerivation preloadedSystem.config.environment.systemPackages
  );
  # The Steams among a system's packages.
  steams =
    config:
    lib.unique (
      map toString (
        builtins.filter (
          package: lib.isDerivation package && lib.getName package == "steam"
        ) config.environment.systemPackages
      )
    );
in
{
  inherit
    catalog
    offered
    specialArgs
    evaluate
    packageList
    redistributable
    preloaded
    preloadedSystem
    empty
    ;
  cache = preloadedSystem.config.system.build.installerApplications;
  # The generated per-choice matrix runs in separate evaluator processes.
  # Retaining all those complete NixOS systems here exhausts small builders.
  check =
    # A system has one Steam, the one `programs.steam` builds. The catalog's
    # plain package beside it wins every file: the module's is then built on
    # each machine and linked nowhere, so the binary cache never has it.
    assert
      steams all.config == lib.optional specialArgs.applicationPkgs.stdenv.hostPlatform.isx86_64 (
        toString all.config.programs.steam.package
      );
    # The media list each preloaded application's packages as the system
    # they carry installs them.
    assert lib.all (package: builtins.elem (toString package) carried) (
      lib.concatMap packageList preloaded
    );
    builtins.deepSeq
      (map (c: c.config.system.build.toplevel.drvPath) ([
        all
        empty
      ]))
      (
        all.pkgs.writeText "application-catalog.json" (
          builtins.toJSON (
            map (app: {
              inherit (app) id name;
              source = app.source or "nixpkgs";
              packages = map (p: {
                inherit (p) name;
                version = p.version or null;
                path = p.outPath;
              }) (packageList app);
            }) catalog
          )
        )
      );
}
