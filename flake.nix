# Adapted from DeterminateSystems/nixos-iso (Apache-2.0).
# Official graphical base, native Rust installer, unchanged system input lock.
{
  description = "Sekka: NixOS with Genkan, Aizome, Tatami and Yukimi";
  inputs.nixpkgs.url = "https://flakehub.com/f/NixOS/nixpkgs/0.1";
  inputs.determinate.url = "https://flakehub.com/f/DeterminateSystems/determinate/*";
  inputs.fh.url = "https://flakehub.com/f/DeterminateSystems/fh/*.tar.gz";
  # Application updates are independent of the already-tested base system.
  inputs.applications.url = "github:NixOS/nixpkgs/nixos-unstable";
  inputs.ai-apps.url = "github:numtide/llm-agents.nix";
  # Track upstream development so the nightly's flake update advances omp.
  inputs.omp.url = "github:can1357/oh-my-pi/main";
  # Catalog applications packaged by other flakes, from forks under bitemyapp:
  # only commits there reach the nightly. Sekka builds them with the
  # applications' Nixpkgs and gives them to the catalog as its own packages
  # (nix/components.nix), so installed systems keep them beneath Sekka
  # (nix/installed-lock.nix) rather than as inputs of their own.
  inputs.superluminal.url = "github:bitemyapp/superluminal-nix-linux";
  inputs.superluminal.inputs.nixpkgs.follows = "applications";
  inputs.tracy.url = "github:bitemyapp/tracy-flake";
  inputs.tracy.inputs.nixpkgs.follows = "applications";
  # Uta, the YouTube Music client, as source: Sekka builds it against
  # Aizome's kit from this checkout (nix/uta.nix), not the Aizome its own
  # lock names. Pinned by revision, so the nightly's input update doesn't
  # move it: a Uta that needs a different Aizome would fail the nightly's
  # checks and hold back every other input. Re-pin as DEVELOPERS.md (Aizome)
  # describes: from a sekka branch of bitemyapp/uta, never its main.
  inputs.uta = {
    url = "github:bitemyapp/uta/6281c579fa213294327afc8be5fdb6711b528925";
    flake = false;
  };

  # Sekka's own packages, and numtide's for the AI applications, also
  # configured on Sekka systems by installer/genkan/rust/system/binary-cache.nix
  # (checks.binary-cache).
  nixConfig = {
    extra-substituters = [
      "https://cache.sekka.computer"
      "https://cache.numtide.com?priority=55"
    ];
    extra-trusted-public-keys = [
      "cache.sekka.computer-1:JJsOkmRt3iCwjvJrol8x2a7euU+kMV7iHaDSFzofA+Y="
      "niks3.numtide.com-1:DTx8wZduET09hRmMtKdQDxNNthLQETkc/yaX7M4qK0g="
    ];
  };

  outputs =
    externalInputs@{
      self,
      nixpkgs,
      determinate,
      fh,
      ...
    }:
    let
      components = import ./nix/components.nix {
        inherit nixpkgs;
        inherit (externalInputs)
          applications
          superluminal
          tracy
          uta
          ;
      };
      inputs = externalInputs // components;
      installedLock = import ./nix/installed-lock.nix { inherit self; };
      system = "x86_64-linux";
      hyprlandOverlay = nixpkgs.lib.composeManyExtensions (import ./nix/overlays);
      xappOverlay = import ./nix/overlays/xapp.nix;
      avahiOverlay = import ./nix/overlays/avahi.nix;
      pipewireOverlay = import ./nix/overlays/pipewire.nix;
      cargoGeigerOverlay = import ./nix/overlays/cargo-geiger.nix;
      discordOverlay = import ./nix/overlays/discord.nix;
      mkInstaller =
        target:
        nixpkgs.lib.nixosSystem {
          system = target;
          specialArgs = {
            inherit inputs installedLock;
            sekkaSource = self.outPath;
          };
          modules = [
            {
              nixpkgs.config =
                if target == "aarch64-linux" then
                  { allowUnfreePredicate = import ./nix/redistributable.nix { inherit (nixpkgs) lib; }; }
                else
                  { allowUnfree = true; };
            }
            determinate.nixosModules.default
            "${nixpkgs}/nixos/modules/installer/cd-dvd/installation-cd-graphical-base.nix"
            ./modules/installer.nix
          ];
        };
      armSystem = "aarch64-linux";
      armInstaller = platforms.${armSystem}.installer;
      armPkgs = platforms.${armSystem}.pkgs;
      mkArmIso =
        buildPkgs:
        import ./nix/aarch64-iso.nix {
          inherit buildPkgs;
          pkgs = armPkgs;
          iso = armInstaller.config.system.build.isoImage;
          contents = import ./nix/aarch64-live-menu.nix {
            inherit buildPkgs;
            installer = armInstaller;
            inherit (armInstaller.config.isoImage) contents;
          };
          # Sekka's boards' trees must be in the default entry's image.
          compatibles = nixpkgs.lib.mapAttrsToList (_: board: board.compatible) (
            import ./nix/aarch64-boards.nix {
              pkgs = armPkgs;
              kernel = null;
            }
          );
        };
      armCatalog = platforms.${armSystem}.applicationCatalog;
      platforms = nixpkgs.lib.genAttrs [ system armSystem ] (system: rec {
        pkgs = nixpkgs.legacyPackages.${system};
        runnerNix = inputs.determinate.inputs.nix.packages.${system}.default;
        hyprlandPkgs = pkgs.extend hyprlandOverlay;
        xappPkgs = pkgs.extend xappOverlay;
        avahiPkgs = pkgs.extend avahiOverlay;
        pipewirePkgs = pkgs.extend pipewireOverlay;
        cargoGeigerPkgs = pkgs.extend cargoGeigerOverlay;
        tools = import ./nix/tools.nix { inherit pkgs; };
        pushCache = import ./nix/push-cache.nix { inherit pkgs; };
        publishNightly = import ./nix/publish-nightly.nix { inherit pkgs; };
        kakehashi = import ./nix/kakehashi.nix { inherit pkgs; };
        site = import ./nix/site.nix {
          inherit pkgs;
          revision = self.shortRev or self.dirtyShortRev or "unknown";
          date =
            let
              d = self.lastModifiedDate or "19700101000000";
            in
            "${builtins.substring 0 4 d}-${builtins.substring 4 2 d}-${builtins.substring 6 2 d}";
        };
        aizomeSite = import ./nix/aizome-site.nix {
          inherit pkgs;
          revision = self.shortRev or self.dirtyShortRev or "unknown";
          date =
            let
              d = self.lastModifiedDate or "19700101000000";
            in
            "${builtins.substring 0 4 d}-${builtins.substring 4 2 d}-${builtins.substring 6 2 d}";
        };
        fixture = import ./nix/fixture.nix { inherit pkgs; };
        calamares = import ./nix/calamares.nix {
          inherit pkgs;
          source = inputs.calamares;
          inherit applicationCatalog;
          fonts = inputs.aizome.packages.${system}.fonts;
        };
        applicationCatalog = import ./nix/applications.nix { inherit inputs system; };
        installer = mkInstaller system;
        # The installed systems the media carries (nix/reference-systems.nix),
        # evaluated once for all the checks that inspect them: each evaluating
        # its own copy repeated the same seven NixOS evaluations.
        referenceSystems = import ./nix/reference-systems.nix {
          inherit inputs applicationCatalog system;
          redistributable = pkgs.stdenv.hostPlatform.isAarch64;
          desktops = installer.config.respin.referenceDesktops;
        };
        # An installed system with Genkan's defaults and no desktop chosen.
        installedDefault = nixpkgs.lib.nixosSystem {
          inherit system;
          inherit (applicationCatalog) specialArgs;
          modules = [ inputs.calamares.nixosModules.default ];
        };
        # Shared unfree package set with installedDefault's overlays, so checks
        # inspecting unfree overlaid packages avoid a second full NixOS evaluation.
        installedUnfreePkgs = import nixpkgs {
          inherit system;
          config.allowUnfree = true;
          overlays = installedDefault.config.nixpkgs.overlays;
        };
        etc = installer.config.environment.etc;
        liveConfigs = [
          installer.config
        ]
        ++ builtins.map (s: s.configuration) (builtins.attrValues installer.config.specialisation);
        menuLabel =
          c:
          c.isoImage.prependToMenuLabel
          + c.system.nixos.distroName
          + " "
          + c.system.nixos.label
          + c.isoImage.appendToMenuLabel;
      });
      inherit (platforms.${system})
        pkgs
        runnerNix
        hyprlandPkgs
        cargoGeigerPkgs
        tools
        pushCache
        publishNightly
        kakehashi
        site
        aizomeSite
        fixture
        calamares
        applicationCatalog
        referenceSystems
        installer
        ;
    in
    {
      overlays.default = nixpkgs.lib.composeManyExtensions [
        hyprlandOverlay
        xappOverlay
        avahiOverlay
        pipewireOverlay
        cargoGeigerOverlay
        discordOverlay
      ];
      nixosModules = {
        default = inputs.calamares.nixosModules.default;
        desktops = inputs.calamares.nixosModules.desktops;
        applications = inputs.calamares.nixosModules.applications;
        tatami = inputs.tatami.nixosModules.default;
        yukimi = inputs.yukimi.nixosModules.default;
        aizome = inputs.aizome.nixosModules.default;
        sekka-discord = import ./nix/sekka-discord-service.nix;
      };
      lib = {
        inherit installedLock;
        inherit components;
      };
      devShells.${system} = {
        kakehashi = kakehashi.shell;
        # Aizome's workspace (desktop/aizome), which its `just` recipes and
        # aizome-dev enter.
        aizome = inputs.aizome.devShells.${system}.default;
        default = pkgs.mkShell {
          inputsFrom = [
            calamares
            inputs.yukimi.packages.${system}.yukimi.helper
          ];
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.nixfmt
            pkgs.python3
            pkgs.pkg-config
            pkgs.gtk4
            pkgs.libadwaita
            # Tatami's Sound window links libpulse for its level meter.
            pkgs.libpulseaudio
          ];
        };
      };
      nixosConfigurations.installer = installer;
      nixosConfigurations.installer-aarch64 = armInstaller;
      packages.aarch64-linux = rec {
        inherit (platforms.${armSystem}) tools;
        sekka-discord = import ./nix/sekka-discord.nix { pkgs = armPkgs; };
        chatgpt = (import ./nix/ai-packages.nix inputs.ai-apps.packages.${armSystem}).chatgpt;
        yukimi-discover = import ./nix/yukimi-discover.nix {
          pkgs = armPkgs;
          inherit nixpkgs;
          desktopsModule = inputs.calamares.nixosModules.desktops;
          applicationsModule = inputs.calamares.nixosModules.applications;
        };
        default = iso;
        iso = mkArmIso armPkgs;
        runner = import ./nix/runner.nix {
          pkgs = armPkgs;
          inherit (armPkgs) lib;
          nixPackage = inputs.determinate.inputs.nix.packages.${armSystem}.default;
        };
        genkan = platforms.${armSystem}.calamares;
        inherit (inputs.aizome.packages.${armSystem}) aizome psx-openbios;
        inherit (inputs.yukimi.packages.${armSystem}) yukimi;
        inherit (inputs.catalog.packages.${armSystem}) uta kakehashi;
        inherit (inputs.tatami.packages.${armSystem})
          tatami
          displays
          network
          bluetooth
          sound
          activity
          wallpapers
          ;
        inherit (platforms.${armSystem}.hyprlandPkgs) hyprland aquamarine;
        inherit (platforms.${armSystem}.cargoGeigerPkgs) cargo-geiger;
        vm-fixture = platforms.${armSystem}.fixture;
        installed-lock = armPkgs.writeText "sekka-installed-flake.lock" (builtins.toJSON installedLock);
        installed-systems = import ./nix/installed-systems.nix {
          inherit inputs;
          pkgs = armPkgs;
          applicationCatalog = armCatalog;
          installer = armInstaller;
        };
        publish-nightly = platforms.${armSystem}.publishNightly;
        push-cache = platforms.${armSystem}.pushCache;
      };
      apps.aarch64-linux.push-cache = {
        type = "app";
        program = "${self.packages.${armSystem}.push-cache}/bin/sekka-push-cache";
        inherit (self.packages.${armSystem}.push-cache) meta;
      };
      apps.aarch64-linux.publish-nightly = {
        type = "app";
        program = "${self.packages.${armSystem}.publish-nightly}/bin/sekka-publish-nightly";
        inherit (self.packages.${armSystem}.publish-nightly) meta;
      };
      apps.aarch64-linux.update = {
        type = "app";
        program = "${inputs.yukimi.packages.${armSystem}.yukimi}/bin/sekka-update";
      };
      # Aizome's own VM checks (desktop/aizome/nix), under the names its
      # flake gave them: `nix build .#aizome-checks.session`. Not among
      # `checks`, which pull requests and the nightly run: these run on main,
      # in a workflow of their own (.github/workflows/aizome.yml).
      legacyPackages.${system} = {
        aizome-checks = inputs.aizome.checks.${system};
        # The ISO's own checks, which the manual ISO workflow (and a release)
        # runs with the image: `nix build .#iso-checks.desktop-references`.
        # Not among `checks`: evaluating the media means evaluating every
        # prebuilt desktop system, which alone took most of a CI evaluation.
        iso-checks = {
          aarch64-application-cache = import ./nix/iso-application-cache-test.nix {
            inherit pkgs;
            applicationCatalog = armCatalog;
            installer = armInstaller;
          };
          desktop-references = import ./nix/iso-desktop-references-test.nix {
            inherit pkgs fixture installer;
            references = referenceSystems;
          };
          copytoram = import ./nix/iso-copytoram-test.nix { inherit pkgs; };
          store-integrity = import ./nix/iso-integrity-test.nix { inherit pkgs; };
          copytoram-initrd = import ./nix/iso-copytoram-initrd-test.nix {
            inherit pkgs installer;
          };
          application-cache = import ./nix/iso-application-cache-test.nix {
            inherit pkgs applicationCatalog installer;
          };
        };
      };
      apps.${system} = {
        update = {
          type = "app";
          program = "${inputs.yukimi.packages.${system}.yukimi}/bin/sekka-update";
          meta.description = "Update an installed Sekka system, migrating predecessor installations automatically";
        };
        push-cache = {
          type = "app";
          program = "${pushCache}/bin/sekka-push-cache";
          inherit (pushCache) meta;
        };
        publish-nightly = {
          type = "app";
          program = "${publishNightly}/bin/sekka-publish-nightly";
          inherit (publishNightly) meta;
        };
      };
      packages.${system} = {
        default = self.packages.${system}.iso;
        iso-aarch64 = mkArmIso pkgs;
        iso = import ./nix/verified-iso.nix {
          inherit pkgs;
          iso = installer.config.system.build.isoImage;
        };
        inherit tools calamares;
        sekka-discord = import ./nix/sekka-discord.nix { inherit pkgs; };
        chatgpt = (import ./nix/ai-packages.nix inputs.ai-apps.packages.${system}).chatgpt;
        inherit (inputs.aizome.packages.${system}) aizome psx-openbios;
        hotaru = inputs.aizome.packages.${system}.hotaru;
        # Aizome's session fonts in one folder, for $AIZOME_FONT_DIR
        # (desktop/aizome/docs/kit.md).
        aizome-fonts = inputs.aizome.packages.${system}.fonts;
        inherit (hyprlandPkgs) aquamarine hyprland;
        inherit (cargoGeigerPkgs) cargo-geiger;
        genkan = calamares;
        vm-fixture = fixture;
        # The catalog installs these same packages (nix/components.nix).
        inherit (inputs.catalog.packages.${system}) kakehashi uta;
        # The release workflow's sandboxed runner (nix/runner.nix).
        runner = import ./nix/runner.nix {
          inherit pkgs;
          inherit (pkgs) lib;
          nixPackage = runnerNix;
        };
        screenshots = import ./nix/screenshots.nix {
          inherit pkgs;
          desktopsModule = inputs.calamares.nixosModules.desktops;
        };
        # Aizome's README captures (docs/screenshots.md).
        screenshots-aizome = import ./nix/screenshots-aizome.nix {
          inherit pkgs;
          genkan = calamares;
          desktopsModule = inputs.calamares.nixosModules.desktops;
        };
        # A development check of Yukimi's Discover; not run with the others.
        yukimi-discover = import ./nix/yukimi-discover.nix {
          inherit pkgs nixpkgs;
          desktopsModule = inputs.calamares.nixosModules.desktops;
          applicationsModule = inputs.calamares.nixosModules.applications;
        };
        inherit (inputs.tatami.packages.${system})
          tatami
          displays
          network
          bluetooth
          sound
          activity
          wallpapers
          ;
        inherit (inputs.yukimi.packages.${system}) yukimi;
        installed-lock = pkgs.writeText "sekka-installed-flake.lock" (builtins.toJSON installedLock);
        installed-systems = import ./nix/installed-systems.nix {
          inherit
            pkgs
            inputs
            applicationCatalog
            installer
            ;
        };
        application-cache = applicationCatalog.cache;
        # sekka.computer and aizome.computer, ready to upload; the sites
        # workflow publishes them from main (DEVELOPERS.md).
        inherit site;
        site-preview = site.preview;
        aizome-site = aizomeSite;
        # Exported separately for isolated Wi-Fi regression tests, not shipped
        # in the public ISO or installed as a live access-point service.
        wifi-test-tools = pkgs.symlinkJoin {
          name = "respin-wifi-test-tools";
          paths = [
            pkgs.hostapd
            pkgs.iw
            pkgs.iproute2
            pkgs.iputils
          ];
        };
      };
      checks = builtins.mapAttrs (
        system: platform:
        import ./nix/checks.nix {
          inherit
            self
            inputs
            nixpkgs
            system
            armPkgs
            platform
            ;
        }
      ) platforms;
      formatter.${system} = pkgs.nixfmt;
    };
}
