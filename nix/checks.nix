# Portable component checks are built and tested natively on each Linux architecture.
{
  self,
  inputs,
  nixpkgs,
  system,
  armPkgs,
  platform,
}:
let
  inherit (platform)
    pkgs
    runnerNix
    hyprlandPkgs
    xappPkgs
    avahiPkgs
    pipewirePkgs
    tools
    site
    aizomeSite
    fixture
    calamares
    applicationCatalog
    referenceSystems
    installedDefault
    installedUnfreePkgs
    etc
    liveConfigs
    menuLabel
    installer
    ;
in
{
  aarch64-iso-layout = import ./aarch64-iso-test.nix { inherit pkgs armPkgs; };
  cargo-geiger = self.packages.${system}.cargo-geiger;
  aizome-media-defaults = import ./aizome-media-defaults-test.nix {
    inherit pkgs inputs installer;
  };
  aizome-chanoma-defaults = import ./aizome-chanoma-defaults-test.nix {
    inherit
      pkgs
      inputs
      installer
      applicationCatalog
      ;
    references = referenceSystems;
  };
  audeze-maxwell = import ./audeze-maxwell-test.nix { inherit pkgs inputs; };
  pipewire-packages = import ./pipewire-packages-test.nix {
    inherit pkgs installer;
    references = referenceSystems;
    installed = installedDefault;
    patched = pipewirePkgs.sekka-pipewire-daemon;
    patchedWireplumber = pipewirePkgs.sekka-wireplumber;
  };
  pipewire-x11-disconnect = import ./pipewire-x11-disconnect-test.nix {
    inherit pkgs;
    patched = pipewirePkgs.sekka-pipewire-daemon;
  };
  pipewire-lineout-auto-mute = import ./pipewire-lineout-auto-mute-test.nix {
    inherit pkgs;
    patched = pipewirePkgs.sekka-pipewire-daemon;
    patchedWireplumber = pipewirePkgs.sekka-wireplumber;
  };
  avahi-packages = import ./avahi-packages-test.nix {
    inherit pkgs installer;
    references = referenceSystems;
    installed = installedDefault;
    patched = avahiPkgs.sekka-avahi-daemon;
  };
  avahi-startup = import ./avahi-startup-test.nix {
    inherit pkgs;
    patched = avahiPkgs.sekka-avahi-daemon;
  };
  plasma-login-config = import ./plasma-login-config-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  plasma-login-session = import ./plasma-login-session-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  runner-protocol = import ./runner-protocol-test.nix {
    inherit pkgs;
    runner = self.packages.${system}.runner;
  };
  pr-ci = import ./pr-ci-test.nix { inherit pkgs; };
  repo-guards = import ./repo-guards-test.nix { inherit pkgs; };
  overlay-contracts = import ./overlay-contracts-test.nix {
    inherit pkgs nixpkgs;
    overlays = [
      self.overlays.default
    ]
    ++ installedDefault.config.nixpkgs.overlays;
    extraPackages = [
      "discord"
      "discord-ptb"
      "discord-canary"
      "discord-development"
    ];
  };
  ci-cache = import ./ci-cache-test.nix {
    inherit pkgs;
    nixPackage = runnerNix;
  };
  libsecret-dh = import ./libsecret-dh-test.nix { inherit pkgs; };
  sekka-discord-deploy = import ./sekka-discord-deploy-test.nix {
    inherit pkgs;
    module = self.nixosModules.sekka-discord;
    package = self.packages.${system}.sekka-discord;
  };
  session-environment = import ./session-environment-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  xapp-packages = import ./xapp-packages-test.nix {
    inherit
      pkgs
      inputs
      applicationCatalog
      installer
      ;
    references = referenceSystems;
    patched = xappPkgs.xdg-desktop-portal-xapp;
  };
  xapp-settings = import ./xapp-settings-test.nix {
    inherit pkgs;
    patched = xappPkgs.xdg-desktop-portal-xapp;
  };
  hyprlauncher-software = import ./hyprlauncher-software-test.nix { pkgs = hyprlandPkgs; };
  aizome-ibus = import ./aizome-ibus-test.nix { inherit pkgs inputs; };
  aizome-memory-policy = import ./aizome-memory-policy-test.nix { inherit pkgs inputs; };
  # Aizome's toolkit's own tests, under a headless sway
  # (desktop/aizome/sukumo).
  sukumo = import ./sukumo-test.nix {
    inherit pkgs;
    fonts = inputs.aizome.packages.${system}.fonts;
  };
  ibus-wayland-serial = import ./ibus-wayland-serial-test.nix { inherit pkgs; };
  mpv-software = import ./mpv-software-test.nix { inherit pkgs inputs; };
  genkan-live-media = import ./genkan-live-media-test.nix { inherit pkgs; };
  genkan-preflight = import ./genkan-preflight-test.nix {
    inherit pkgs;
    helper = calamares.helper;
    nixPackage = runnerNix;
  };
  chatgpt-plugins = import ./chatgpt/test.nix {
    inherit pkgs;
    chatgpt = self.packages.${system}.chatgpt;
  };
  hyprland-packages = import ./hyprland-packages-test.nix {
    inherit pkgs inputs applicationCatalog;
    references = referenceSystems;
    inherit (hyprlandPkgs)
      aquamarine
      hyprland
      hyprtoolkit
      hyprlauncher
      ;
  };
  aquamarine = import ./aquamarine-test.nix {
    inherit pkgs;
    inherit (hyprlandPkgs) aquamarine hyprland;
  };
  native-installer = calamares;
  storage = calamares.storageTest;
  encrypted-storage = import ../installer/genkan/nix/encryption-test.nix { inherit pkgs; };
  encrypted-boot-splash = import ../installer/genkan/nix/encrypted-splash-test.nix { inherit pkgs; };
  applications = applicationCatalog.check;
  signal-keyring = import ./signal-keyring-test.nix { inherit pkgs; };
  signal-startup = import ./signal-startup-test.nix {
    inherit pkgs inputs applicationCatalog;
  };
  uta-installation = import ./uta-installation-test.nix {
    inherit pkgs applicationCatalog installer;
    uta = self.packages.${system}.uta;
  };
  # Uta is third-party code: it runs here, in the build sandbox, not in
  # the workflows' jobs, which go on to hold the cache's secrets.
  uta-rustypipe =
    let
      inherit (self.packages.${system}) uta;
    in
    pkgs.runCommand "uta-rustypipe-check" { } ''
      version=$(${uta}/bin/aizome-uta --version)
      echo "$version"
      grep -qF '(RustyPipe: true)' <<< "$version"
      # The GPL-3.0-only build's notices and directions to its source,
      # and the source push-cache publishes beside it.
      doc=${uta}/share/doc/aizome-uta
      for notice in LICENSE-RustyPipe LICENSE-EJS; do
        if [[ ! -s $doc/$notice ]]; then
          echo "$doc/$notice is missing or empty" >&2
          exit 1
        fi
      done
      grep -qF "github:bitemyapp/uta/${inputs.uta.rev or "(not a Git revision)"}" "$doc/SOURCE"
      test -f ${uta.source}/uta/vendor/rustypipe/LICENSE
      test -f ${uta.source}/aizome/crates/aizome-kit/Cargo.toml
      test -f ${uta.source}/sekka/nix/uta.nix
      test -s ${uta.source}/sekka/nix/patches/uta-mpris-readiness.patch
      echo "$version" > $out
    '';
  application-platforms = import ./yukimi-catalog-test.nix { inherit pkgs inputs; };
  application-cache = applicationCatalog.cache;
  live-profiles =
    let
      normal = installer.config;
      lts = normal.specialisation.lts_kernel.configuration;
      recovery = normal.specialisation.compatibility.configuration;
    in
    # The newest stable kernel on PCs; Sekka's one aarch64 kernel on ARM.
    assert
      normal.boot.kernelPackages.kernel.version == (
        if pkgs.stdenv.hostPlatform.isx86_64 then
          pkgs.linuxPackages_latest.kernel.version
        else
          normal.calamares.arm64.kernelPackages.kernel.version
      );
    assert lts.boot.kernelPackages.kernel.version == pkgs.linuxPackages.kernel.version;
    assert recovery.boot.kernelPackages.kernel.version == normal.boot.kernelPackages.kernel.version;
    assert normal.services.displayManager.defaultSession == "aizome";
    assert recovery.services.displayManager.defaultSession == "aizome";
    # Pixman and software GL in the recovery entry alone.
    assert recovery.environment.sessionVariables.AIZOME_RENDERER == "pixman";
    assert recovery.environment.sessionVariables.LIBGL_ALWAYS_SOFTWARE == "1";
    assert pkgs.lib.hasInfix "AIZOME_RENDERER=pixman"
      recovery.environment.etc."xdg/aizome/environment".text;
    assert !(normal.environment.sessionVariables ? AIZOME_RENDERER);
    assert !(lts.environment.sessionVariables ? AIZOME_RENDERER);
    # The x86 media loads NVIDIA's driver. ARM and the fallback omit it.
    assert builtins.all
      (
        c:
        if pkgs.stdenv.hostPlatform.isx86_64 then
          builtins.elem "nvidia" c.services.xserver.videoDrivers
          && builtins.elem "nouveau" c.boot.blacklistedKernelModules
          && c.hardware.nvidia.open
          && c.hardware.nvidia.powerManagement.enable
        else
          !(builtins.elem "nvidia" c.services.xserver.videoDrivers)
      )
      [
        normal
        lts
      ];
    # The live session never locks or turns its displays off on its own,
    # and opens on Genkan rather than Aizome's welcome tour.
    assert pkgs.lib.hasInfix "lock_after_minutes = 0\nmonitors_off_after_minutes = 0"
      normal.systemd.tmpfiles.settings."10-installer-desktop"."/home/nixos/.config/aizome/settings.toml".f.argument;
    assert !etc."xdg/autostart/org.aizome.Annai.Welcome.desktop".enable;
    assert !(builtins.elem "nvidia" recovery.services.xserver.videoDrivers);
    assert builtins.elem "nouveau" recovery.boot.blacklistedKernelModules;
    assert
      recovery.environment.etc."calamares-nixos/settings.json".text
      == etc."calamares-nixos/settings.json".text;
    assert builtins.all (
      c:
      builtins.stringLength (menuLabel c) <= 64
      && pkgs.lib.hasPrefix c.boot.kernelPackages.kernel.version (menuLabel c)
      && c.isoImage.configurationName == null
      && c.services.libinput.enable
      && c.networking.networkmanager.enable
      && c.networking.networkmanager.wifi.backend == "wpa_supplicant"
      && c.networking.wireless.enable
      && c.networking.wireless.dbusControlled
      && !c.networking.wireless.autoDetectInterfaces
      && c.boot.supportedFilesystems.ext4
      && c.boot.supportedFilesystems.btrfs
      && c.boot.supportedFilesystems.xfs
      && c.boot.supportedFilesystems.vfat
      && c.hardware.enableRedistributableFirmware
      && c.hardware.cpu.intel.updateMicrocode == pkgs.stdenv.hostPlatform.isx86_64
      && c.hardware.cpu.amd.updateMicrocode == pkgs.stdenv.hostPlatform.isx86_64
      && (c.nixpkgs.config.allowUnfree or false) == pkgs.stdenv.hostPlatform.isx86_64
      # Aizome, logged in automatically, behind Sekka's boot splash.
      && c.programs.aizome.enable
      && c.programs.aizome.greeter.enable
      && c.services.greetd.enable
      && c.services.displayManager.autoLogin.enable
      && c.services.displayManager.autoLogin.user == "nixos"
      && !c.services.desktopManager.plasma6.enable
      && c.boot.plymouth.enable
      && c.boot.plymouth.theme == "sekka"
      # A serial console would otherwise turn the splash into text.
      && builtins.elem "plymouth.ignore-serial-consoles" c.boot.kernelParams
      && !(c.environment.etc ? "nixos-generate-config.conf")
    ) liveConfigs;
    pkgs.writeText "live-profile-checks.json" (
      builtins.toJSON (
        builtins.map (c: {
          label = menuLabel c;
          kernel = c.boot.kernelPackages.kernel.version;
          session = c.services.displayManager.defaultSession;
          wifiBackend = c.networking.networkmanager.wifi.backend;
          supplicantEnabled = c.networking.wireless.enable;
          redistributableFirmware = c.hardware.enableRedistributableFirmware;
          intelMicrocode = c.hardware.cpu.intel.updateMicrocode;
          amdMicrocode = c.hardware.cpu.amd.updateMicrocode;
          allowUnfree = c.nixpkgs.config.allowUnfree or false;
        }) liveConfigs
      )
    );
  # The live media and installed systems use the caches this flake
  # advertises, with the same keys. An installed system with NVIDIA's
  # driver, and no other, also uses the NixOS CUDA team's cache, which
  # the flake leaves out: nothing built from it is a CUDA build.
  binary-cache =
    let
      advertised = (import ../flake.nix).nixConfig;
      reference =
        (import ./reference-systems.nix {
          inherit inputs applicationCatalog system;
          desktops = [ "tatami" ];
        }).systems.tatami;
      installed = reference.config;
      nvidia = (reference.extendModules { modules = [ { calamares.nvidia.enable = true; } ]; }).config;
      uses =
        c:
        builtins.all (name: builtins.all (v: builtins.elem v c.nix.settings.${name}) advertised.${name}) [
          "extra-substituters"
          "extra-trusted-public-keys"
        ];
      # Whether a system asks the CUDA cache, and whether it trusts its key.
      cuda =
        c:
        map (builtins.any (nixpkgs.lib.hasInfix "cache.nixos-cuda.org")) [
          c.nix.settings.extra-substituters
          c.nix.settings.extra-trusted-public-keys
        ];
      both = [
        true
        true
      ];
      neither = [
        false
        false
      ];
    in
    assert uses installer.config;
    assert uses installed;
    assert pkgs.stdenv.hostPlatform.isx86_64 -> (uses nvidia && cuda nvidia == both);
    assert cuda installed == neither;
    assert cuda installer.config == neither;
    assert cuda { nix.settings = advertised; } == neither;
    pkgs.writeText "binary-cache.json" (builtins.toJSON advertised);
  cache-coverage =
    pkgs.runCommand "cache-coverage-tests"
      {
        nativeBuildInputs = [
          pkgs.nix
          pkgs.python3
        ];
        TEST_SHELL = "${pkgs.pkgsStatic.busybox}/bin/busybox";
      }
      ''
        mkdir -p scripts tests apps/yukimi/crates/yukimi-system/data
        cp ${../scripts/check_cache_coverage.py} scripts/check_cache_coverage.py
        cp ${../tests/test_cache_coverage.py} tests/test_cache_coverage.py
        # The cases Yukimi's update check sorts the same way.
        cp ${../apps/yukimi/crates/yukimi-system/data/build-kinds.json} \
          apps/yukimi/crates/yukimi-system/data/build-kinds.json
        python3 -m unittest discover -s tests -p test_cache_coverage.py -v
        touch $out
      '';
  cache-publication = import ./cache-publication-test.nix {
    inherit pkgs;
    nixPackage = runnerNix;
  };
  # Tatami's login entry starts uwsm and tatami from the system profile.
  # A store path in it would change display-manager.service with every
  # Tatami build, and Yukimi would stage each such update for the next
  # boot instead of switching to it.
  tatami-session-entry =
    let
      inherit (pkgs) lib;
      installed =
        (import ./reference-systems.nix {
          inherit inputs applicationCatalog system;
          desktops = [ "tatami" ];
        }).systems.tatami.config;
      entry = lib.findFirst (
        p: p.name == "tatami-session"
      ) (throw "Tatami offers no login session") installed.services.displayManager.sessionPackages;
      exec = lib.findFirst (lib.hasPrefix "Exec=") "" (lib.splitString "\n" entry.text);
      profile = "/run/current-system/sw/bin/";
      programs = map (lib.removePrefix profile) (
        lib.filter (lib.hasPrefix profile) (lib.splitString " " (lib.removePrefix "Exec=" exec))
      );
      installs =
        name: lib.any (p: (p.meta.mainProgram or null) == name) installed.environment.systemPackages;
    in
    assert !(lib.hasInfix builtins.storeDir entry.text);
    assert
      programs == [
        "uwsm"
        "tatami"
      ];
    assert lib.all installs programs;
    pkgs.writeText "tatami.desktop" entry.text;
  tatami = self.packages.${system}.tatami;
  tatami-recording = import ./tatami-recording-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) tatami;
    inherit (hyprlandPkgs) hyprland;
  };
  screenshot-notifications = import ./screenshot-notifications-vm-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) tatami;
    inherit (hyprlandPkgs) hyprland;
  };
  tuning = import ./tuning-test.nix {
    inherit pkgs;
    aizomeSource = inputs.aizome.outPath;
  };
  tuning-policy = import ./scheduling/policy-test.nix { inherit nixpkgs system; };
  boot-splash = import ./boot-splash-test.nix { inherit pkgs; };
  boot-splash-choice = import ./boot-splash-choice-test.nix { inherit pkgs inputs; };
  auto-login-choice = import ./auto-login-choice-test.nix { inherit pkgs inputs; };
  prebuilt-binaries = import ./prebuilt-binaries-vm-test.nix { inherit pkgs; };
  fish = import ./fish-vm-test.nix {
    inherit pkgs;
    applicationsModule = inputs.calamares.nixosModules.applications;
    inherit (applicationCatalog.specialArgs) applicationPkgs;
  };
  fish-default = import ./fish-default-test.nix { inherit pkgs inputs applicationCatalog; };
  genkan-keyboard = import ./genkan-keyboard-test.nix {
    inherit pkgs;
    genkan = calamares;
    sekkaModule = inputs.calamares.nixosModules.default;
  };
  keep-awake = import ./keep-awake-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) tatami;
  };
  usb-wake = pkgs.runCommand "usb-wake-tests" { nativeBuildInputs = [ pkgs.python3 ]; } ''
    mkdir -p installer/genkan/rust/system tests
    cp ${../installer/genkan/rust/system/usb-wake.py} installer/genkan/rust/system/usb-wake.py
    cp ${../tests/test_usb_wake.py} tests/test_usb_wake.py
    python3 -m unittest discover -s tests -p test_usb_wake.py -v
    touch $out
  '';
  tatami-background =
    pkgs.runCommand "tatami-background-tests"
      {
        nativeBuildInputs = [ (pkgs.python3.withPackages (p: [ p.pillow ])) ];
      }
      ''
        python3 ${../tests/test_tatami_background.py} ${self.packages.${system}.tatami}/bin/tatami
        touch $out
      '';
  displays = self.packages.${system}.displays;
  network = self.packages.${system}.network;
  bluetooth = self.packages.${system}.bluetooth;
  sound = self.packages.${system}.sound;
  sound-integration = import ./sound-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) sound;
  };
  activity = self.packages.${system}.activity;
  kakehashi = self.packages.${system}.kakehashi;
  kakehashi-vm = import ./kakehashi-vm-test.nix {
    inherit pkgs;
    kakehashi = self.packages.${system}.kakehashi;
  };
  network-vm = import ./network-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  network-fit-vm = import ./network-fit-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  network-dns-vm = import ./network-dns-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
    network = self.packages.${system}.network;
  };
  wpa-supplicant-scan = import ./wpa-supplicant-scan-test.nix {
    inherit pkgs;
    # The live session, in each of its boot entries, and an installed
    # system.
    systems = liveConfigs ++ [ referenceSystems.systems.plasma.config ];
  };
  activity-vm = import ./activity-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  aizome-login = import ./aizome-login-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  aizome-automatic-login = import ./aizome-automatic-login-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  aizome-greeter-desktops = import ./aizome-greeter-desktops-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  tatami-aizome-displays = import ./tatami-aizome-displays-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  display-recovery-vm = import ./display-recovery-vm-test.nix {
    inherit pkgs;
    inherit (hyprlandPkgs) hyprland;
    inherit (self.packages.${system}) tatami displays;
  };
  displays-fit-vm = import ./displays-fit-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  window-pop-vm = import ./window-pop-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  background-validation-vm = import ./background-validation-vm-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  displays-cursor-vm = import ./displays-cursor-vm-test.nix {
    inherit pkgs;
    inherit (hyprlandPkgs) hyprland;
    inherit (self.packages.${system}) tatami displays;
  };
  screenshare-sessions = import ./screenshare-sessions-vm-test.nix {
    inherit pkgs;
    inherit (hyprlandPkgs) hyprland;
    unpatchedHyprland = pkgs.hyprland;
  };
  capture-cursor-vm = import ./capture-cursor-vm-test.nix {
    inherit pkgs;
    inherit (hyprlandPkgs) hyprland;
    unpatchedHyprland = pkgs.hyprland;
  };
  display-recovery =
    pkgs.runCommand "tatami-display-recovery-tests"
      {
        nativeBuildInputs = [
          pkgs.python3
          pkgs.bubblewrap
          pkgs.coreutils
        ];
      }
      ''
        python3 ${../tests/test_display_recovery.py} ${self.packages.${system}.tatami}/bin/tatami -v
        touch $out
      '';
  # Tatami's patched Elephant and launcher configuration over the
  # first-party desktop entries; stock Elephant is the negative control.
  launcher-search =
    pkgs.runCommand "tatami-launcher-search-tests" { nativeBuildInputs = [ pkgs.python3 ]; }
      ''
        python3 ${../tests/test_launcher_search.py} \
          ${inputs.tatami.packages.${system}.elephant} ${pkgs.elephant} \
          ${../desktop/tatami/config/elephant} \
          ${../desktop/aizome/apps/yukimi/data/org.aizome.Yukimi.desktop} \
          ${../apps/kakehashi/linux/computer.sekka.Kakehashi.desktop} \
          ${../desktop/tatami/activity/data/org.tatami.Activity.desktop} \
          ${../desktop/tatami/network/data/org.tatami.Network.desktop} \
          ${../desktop/tatami/bluetooth/data/org.tatami.Bluetooth.desktop} \
          ${../desktop/tatami/sound/data/org.tatami.Sound.desktop} \
          ${../desktop/tatami/displays/data/org.tatami.Displays.desktop} -v
        touch $out
      '';
  tatami-weather =
    pkgs.runCommand "tatami-weather-tests"
      {
        nativeBuildInputs = [
          pkgs.python3
          pkgs.bubblewrap
        ];
      }
      ''
        python3 ${../tests/test_tatami_weather.py} ${self.packages.${system}.tatami}/bin/tatami -v
        touch $out
      '';
  wallpapers =
    pkgs.runCommand "wallpaper-originals-check"
      {
        nativeBuildInputs = [ (pkgs.python3.withPackages (p: [ p.pillow ])) ];
      }
      ''
        python3 ${../tests/check_wallpapers.py} ${../desktop/tatami/wallpapers} ${
          self.packages.${system}.wallpapers
        }
        touch $out
      '';
  yukimi = self.packages.${system}.yukimi;
  yukimi-tatami = self.packages.${system}.yukimi-discover;
  yukimi-preflight =
    pkgs.runCommand "yukimi-preflight-tests"
      {
        nativeBuildInputs = [
          pkgs.python3
          pkgs.bubblewrap
          pkgs.nix
          pkgs.bash
          pkgs.git
        ];
        YUKIMI_TEST_RUNTIME = "${
          pkgs.closureInfo {
            rootPaths = [
              self.packages.${system}.yukimi.helper
              pkgs.nix
              pkgs.bash
              pkgs.git
            ];
          }
        }/store-paths";
      }
      ''
        python3 ${../tests/test_yukimi_preflight.py} ${self.packages.${system}.yukimi.helper}/bin -v
        touch $out
      '';
  yukimi-x11 = import ./yukimi-x11-test.nix {
    inherit pkgs;
    desktopsModule = inputs.calamares.nixosModules.desktops;
  };
  update-completion = import ./update-completion-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) yukimi;
    yukimiModule = inputs.yukimi.nixosModules.default;
  };
  yukimi-generations = import ./yukimi-generations-test.nix {
    inherit pkgs;
    inherit (self.packages.${system}) yukimi;
    yukimiModule = inputs.yukimi.nixosModules.default;
  };
  tools = tools;
  site = site;
  aizome-site = aizomeSite;
  template-lock = pkgs.runCommand "template-lock-tests" { } ''
    ${tools}/bin/respin-tools check-config template ${../templates/flake.nix.in} ${
      self.packages.${system}.installed-lock
    }
    ${fixture}/bin/calamares-vm-fixture validate-template ${../templates/flake.nix.in} ${
      self.packages.${system}.installed-lock
    } > /dev/null
    touch $out
  '';
  release-assets = pkgs.runCommand "release-asset-tests" { nativeBuildInputs = [ pkgs.python3 ]; } ''
    mkdir -p scripts tests
    cp ${../scripts/prepare-release.py} scripts/prepare-release.py
    cp ${../tests/test_release.py} tests/test_release.py
    cp ${../flake.lock} flake.lock
    python3 -m unittest discover -s tests -p test_release.py
    touch $out
  '';
  publish-nightly =
    pkgs.runCommand "publish-nightly-tests"
      {
        nativeBuildInputs = [
          pkgs.python3
          pkgs.git
        ];
      }
      ''
        mkdir -p scripts tests
        cp ${../scripts/publish-nightly.py} scripts/publish-nightly.py
        cp ${../tests/test_publish_nightly.py} tests/test_publish_nightly.py
        cp ${../flake.lock} flake.lock
        python3 -m unittest discover -s tests -p test_publish_nightly.py -v
        touch $out
      '';
  release-workflow =
    pkgs.runCommand "release-workflow-check"
      {
        nativeBuildInputs = [
          pkgs.actionlint
          pkgs.shellcheck
        ];
      }
      ''
        # The sole constant-false job is intentional until publication is enabled.
        actionlint -ignore 'constant expression "false" in condition' -config-file ${../.github/actionlint.yaml} ${../.github/workflows/release.yml}
        actionlint -config-file ${../.github/actionlint.yaml} ${../.github/workflows/nightly.yml}
        touch $out
      '';
  kernel-settings =
    let
      lts =
        pkgs.writeText "lts-settings.json"
          installer.config.specialisation.lts_kernel.configuration.environment.etc."calamares-nixos/settings.json".text;
      latest = pkgs.writeText "latest-settings.json" etc."calamares-nixos/settings.json".text;
    in
    assert !(etc ? "nixos-generate-config.conf");
    assert !(etc ? "determinate-installer/flake.lock");
    assert builtins.all (
      p:
      !(builtins.elem (pkgs.lib.getName p) [
        "calamares-nixos"
        "calamares-nixos-extensions"
        "respin-tools"
      ])
    ) installer.config.environment.systemPackages;
    pkgs.runCommand "native-kernel-settings-tests" { } ''
      ${tools}/bin/respin-tools check-config settings ${lts} ${latest}
      touch $out
    '';
}
# aizome-ibus-policy and one check per system it evaluates.
// import ./aizome-ibus-policy-test.nix { inherit pkgs inputs; }
// pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isx86_64 {
  # Discord's Linux desktop binary and Genkan's NVIDIA PRIME option are x86-only.
  discord-startup = import ./discord-startup-test.nix {
    inherit
      pkgs
      inputs
      applicationCatalog
      installedUnfreePkgs
      ;
  };
  # An installed system with an NVIDIA GPU uses the driver build on the
  # media, for the latest and LTS kernels alike.
  nvidia-on-media =
    let
      installed =
        kernel:
        (nixpkgs.lib.nixosSystem {
          inherit system;
          inherit (applicationCatalog) specialArgs;
          modules = [
            inputs.determinate.nixosModules.default
            (import ../installer/genkan/rust/reference.nix {
              desktops = [ "plasma" ];
              inherit kernel;
            })
            inputs.tatami.nixosModules.default
            inputs.yukimi.nixosModules.default
            inputs.aizome.nixosModules.default
            {
              calamares.nvidia = {
                enable = true;
                prime = {
                  nvidiaBusId = "PCI:1:0:0";
                  intelBusId = "PCI:0:2:0";
                };
              };
            }
          ];
        }).config;
      same =
        installed: live: installed.hardware.nvidia.package.outPath == live.hardware.nvidia.package.outPath;
      latest = installed "latest";
    in
    assert same latest installer.config;
    assert same (installed "lts") installer.config.specialisation.lts_kernel.configuration;
    assert latest.hardware.nvidia.open && latest.hardware.nvidia.prime.offload.enable;
    assert latest.hardware.nvidia.powerManagement.finegrained;
    pkgs.writeText "nvidia-on-media" latest.hardware.nvidia.package.version;
}
// pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isAarch64 {
  # Systemd-stub applies a bundled device tree by hardware ID, and boots a
  # machine it does not know on ACPI as before.
  aarch64-dtbauto = import ./aarch64-dtbauto-test.nix { inherit pkgs; };
  # The live media and installed ARM systems share Sekka's aarch64 kernel.
  # Sekka's boards get their own tree, kernel arguments and no UEFI variable
  # writes only where Genkan named the board; a kernel tree likewise; other
  # machines get none of it. This builds the kernel, each board's tree and
  # the media's device-tree set: the patches apply to a pinned release
  # candidate (nix/aarch64-kernel.nix), and only a build shows an input
  # update breaking its configuration, patches or trees.
  arm-boards =
    let
      inherit (pkgs) lib;
      live = installer.config;
      armKernel = live.calamares.arm64.kernelPackages.kernel;
      reference =
        arguments:
        (import ./reference-systems.nix (
          {
            inherit inputs applicationCatalog system;
            desktops = [ "aizome" ];
            redistributable = true;
          }
          // arguments
        )).systems.aizome.config;
      boards = import ./aarch64-boards.nix {
        inherit pkgs;
        kernel = armKernel;
      };
      installed = lib.mapAttrs (name: _: reference { board = name; }) boards;
      plain = reference { };
      lts = reference { kernel = "lts"; };
      tree = live.system.build.sekkaDeviceTrees;
    in
    assert live.boot.kernelPackages.kernel.outPath == armKernel.outPath;
    assert plain.boot.kernelPackages.kernel.outPath == armKernel.outPath;
    assert lts.boot.kernelPackages.kernel.version == pkgs.linuxPackages.kernel.version;
    # NixOS enables hardware.deviceTree on aarch64 by default; none is named.
    assert lib.all (c: c.hardware.deviceTree.name == null && c.boot.loader.efi.canTouchEfiVariables) [
      plain
      lts
    ];
    assert lib.all (
      name:
      let
        c = installed.${name};
        board = boards.${name};
      in
      c.boot.kernelPackages.kernel.outPath == armKernel.outPath
      && c.hardware.deviceTree.enable
      && c.hardware.deviceTree.name == board.dtb
      && !c.boot.loader.efi.canTouchEfiVariables
      && lib.all (p: builtins.elem p c.boot.kernelParams) board.kernelParams
    ) (lib.attrNames boards);
    assert !(builtins.elem "efi=noruntime" installed.hp-omnibook-5-16-bf1xxx.boot.kernelParams);
    # The media have no ESP to keep a random seed on; installed systems do.
    assert !live.systemd.services.systemd-boot-random-seed.enable;
    assert plain.systemd.services.systemd-boot-random-seed.enable;
    pkgs.runCommand "arm-boards"
      {
        nativeBuildInputs = [ pkgs.python3 ];
        boards = builtins.toJSON (lib.mapAttrs (_: board: board.compatible) boards);
      }
      ''
        python3 -I - ${tree} <<'EOF'
        import hashlib, json, os, pathlib, sys, uuid
        tree = pathlib.Path(sys.argv[1])
        trees = json.loads((tree / "device-trees.json").read_text())
        boards = json.loads(os.environ["boards"])
        assert trees["boards"] == {c: name for name, c in boards.items()}, trees["boards"]
        # The kernel's own trees for the laptops systemd's database names.
        assert trees["deviceTrees"]["lenovo,thinkpad-t14s-oled"] == "qcom/x1e78100-lenovo-thinkpad-t14s-oled.dtb"
        assert trees["deviceTrees"]["hp,elitebook-x-g2q"] == "qcom/glymur-hp-elitebook-x-g2q.dtb"
        assert len(trees["deviceTrees"]) >= 30, len(trees["deviceTrees"])
        # A hardware ID on the media names one model, so an unknown machine
        # gets no tree rather than another model's.
        entries = [json.loads(p.read_text()) for p in (tree / "hwids").glob("*.json")]
        named_by = {}
        for entry in entries:
            for hwid in entry["hwids"]:
                named_by.setdefault(hwid.lower(), set()).add(entry["compatible"])
        assert all(len(c) == 1 for c in named_by.values()), named_by
        namespace = uuid.UUID("70ffd812-4c7f-4c7d-0000-000000000000").bytes
        for fields in (
            ("ASUS", ""),
            ("ASUSTeK COMPUTER INC.", ""),
            ("Acer", ""),
            ("HP", "103C_5336AN HP EliteBook"),
            ("HP", "1234567#ABA"),
            ("HUAWEI", "C233"),
            ("HONOR", "C233"),
            ("Elitegroup Computer Systems Co., LTD.", "6"),
            ("Qualcomm", "6"),
            ("Qualcomm", "CRD"),
        ):
            digest = hashlib.sha1(namespace + "&".join(fields).encode("utf-16-le")).digest()
            assert str(uuid.UUID(bytes=digest[:16], version=5)) not in named_by, fields
        # A machine systemd knows but this kernel has no tree for keeps its entry.
        assert "acer,swift-go14-01" in {entry["compatible"] for entry in entries}
        EOF
        {
          echo ${armKernel}
          ${lib.concatMapStringsSep "\n" (c: "echo ${c.hardware.deviceTree.package}") (
            lib.attrValues installed
          )}
          cat ${tree}/summary.txt
        } > $out
      '';
}
