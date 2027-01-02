# Aizome's outputs, as its own flake gave them before it moved into Sekka:
# its packages, its NixOS module, its VM checks and its development shell,
# built with Sekka's Nixpkgs (nix/components.nix). The checks and their
# names are the flake's; Sekka offers them as `aizome-checks`
# (`nix build .#aizome-checks.session`), and the shell as
# `nix develop .#aizome`.
{
  nixpkgs,
  version ? "0.1.0",
  rev ? null,
}:
let
  lib = nixpkgs.lib;
  systems = [
    "x86_64-linux"
    "aarch64-linux"
  ];
  forAll = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
  # The network agent's libsecret, with the Secret Service key fix that
  # Nixpkgs' lacks until 0.21.8 (nix/libsecret-dh-padding.nix).
  libsecretFor = pkgs: import ../../../nix/libsecret-dh-padding.nix { inherit (pkgs) lib libsecret; };
  # Nixpkgs with the gnome-keyring Sekka's systems run
  # (nix/overlays/gnome-keyring.nix), for the checks that log in with a
  # password or read the keyring: Nixpkgs' daemon aborts when a client's
  # first call comes before it has recorded the client, and the login
  # keyring is locked from then on. A check's VM is built from the packages
  # the check is given and takes no overlay from a module
  # (pkgs.testers.runNixOSTest makes nixpkgs.overlays read-only), so the fix
  # comes as the check's packages, and Aizome's module sets no overlay.
  keyringPkgs = forAll (pkgs: pkgs.extend (import ../../../nix/overlays/gnome-keyring.nix));
  # Libraries the compositor (smithay), the toolkit (Sukumo) and the
  # apps link against or load at run time.
  buildInputs =
    pkgs: with pkgs; [
      wayland
      libxkbcommon
      libinput
      udev
      seatd
      libdrm
      mesa
      libgbm
      libglvnd
      pixman
      fontconfig
      freetype
      dbus
      pam
      # aizome-sys talks to PipeWire through pipewire-pulse.
      libpulseaudio
      (libsecretFor pkgs)
      # aizome-media: FFmpeg demuxes and decodes (VA-API through its
      # hwcontext), PipeWire plays. The same FFmpeg as mpv's.
      ffmpeg
      pipewire
    ];
  # Only what the build reads: the workspace and the files the package
  # installs.
  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions (
      [
        ../Cargo.toml
        ../Cargo.lock
        ../crates
        ../icons
        ../etc
        ../scripts
        # Sukumo, the toolkit: its workspace manifest, for what its crates
        # inherit, and the crates.
        ../sukumo/Cargo.toml
        ../sukumo/crates
        # Forked Smithay compositor library. The same manifest feeds the
        # core's ABI fingerprint and aizome-dev's source watcher.
        ../smithay/LICENSE.txt
        ../smithay/README.md
        # The local backend patch is also part of the core ABI.
        ../wayland-backend/Cargo.toml
        ../wayland-backend/build.rs
        ../wayland-backend/src
        ../wayland-backend/LICENSE.txt
        ../wayland-backend/README.md
        (lib.fileset.maybeMissing ../apps)
        (lib.fileset.maybeMissing ../session)
      ]
      ++ map (input: ../smithay + "/${input}") (
        lib.filter (input: input != "") (
          lib.splitString "\n" (builtins.readFile ../scripts/smithay-inputs.txt)
        )
      )
    );
  };
  # Only the shared backend and its workspace metadata, not the privileged
  # helper. Helper-only edits must not rebuild Aizome.
  yukimiSrc = lib.fileset.toSource {
    root = ../../../apps/yukimi;
    fileset = lib.fileset.unions [
      ../../../apps/yukimi/Cargo.toml
      ../../../apps/yukimi/crates
    ];
  };
  hotaruSrc = lib.fileset.toSource {
    root = ../../../apps/hotaru;
    fileset = lib.fileset.unions [
      ../../../apps/hotaru/Cargo.toml
      ../../../apps/hotaru/crates
      ../../../apps/hotaru/resources
      ../../../apps/hotaru/vendor/simdutf8
    ];
  };
  ghosttyLicense = ../../../apps/hotaru/upstream/LICENSE.ghostty;
  uucodeLicense = ../../../apps/hotaru/upstream/LICENSE.uucode;
  unicodeLicense = ../../../apps/hotaru/upstream/LICENSE.unicode;
  self = {
    outPath = ../.;
    # What the checks build their systems with.
    inputs = { inherit nixpkgs; };

    packages = forAll (
      pkgs:
      let
        # Sources and dependency builds that compile only what changed.
        workspace = pkgs.callPackage ./workspace.nix { };
      in
      rec {
        aizome = pkgs.callPackage ./package.nix {
          libsecret = libsecretFor pkgs;
          yukimi = aizome-yukimi;
          inherit
            src
            yukimiSrc
            hotaruSrc
            ghosttyLicense
            uucodeLicense
            unicodeLicense
            version
            rev
            fonts
            hotaruFonts
            workspace
            ;
        };
        # Yukimi's app, every desktop's software manager, built alone.
        aizome-yukimi = pkgs.callPackage ./yukimi.nix {
          libsecret = libsecretFor pkgs;
          inherit
            fonts
            hotaruFonts
            version
            workspace
            ;
        };
        hotaru = pkgs.callPackage ./hotaru.nix {
          inherit
            workspace
            ghosttyLicense
            uucodeLicense
            unicodeLicense
            fonts
            hotaruFonts
            version
            ;
        };
        archivo = pkgs.callPackage ./fonts.nix { };
        # The session's fonts (Archivo, and nixpkgs' IBM Plex Mono and Noto
        # Sans Symbols 2) as files in one folder, for $AIZOME_FONT_DIR
        # (docs/kit.md).
        fonts = pkgs.callPackage ./aizome-fonts.nix { inherit archivo; };
        hotaruFonts = pkgs.callPackage ./hotaru-fonts.nix { };
        # Chanoma, the television (programs.aizome.chanoma).
        chanoma = aizome.chanoma;
        # A free PlayStation BIOS for its games (programs.aizome.chanoma.bios).
        psx-openbios = pkgs.callPackage ./openbios.nix { };
        # What libretro-database knows of its games
        # (programs.aizome.chanoma.metadata).
        chanoma-metadata = pkgs.callPackage ./chanoma-metadata.nix { };
        default = aizome;
      }
    );

    nixosModules.default = import ./module.nix { inherit self; };
    nixosModules.aizome = self.nixosModules.default;

    # The GPU-free SHM component check and Aizome's disposable VM checks.
    checks = forAll (pkgs: {
      shm = pkgs.callPackage ./shm-tests.nix {
        workspace = pkgs.callPackage ./workspace.nix { };
        buildInputs = buildInputs pkgs;
        fonts = self.packages.${pkgs.stdenv.hostPlatform.system}.fonts;
      };
      session-launcher = import ./session-launcher-test.nix { inherit pkgs; };
      session-launcher-systemd = import ./session-launcher-systemd-test.nix { inherit pkgs; };
      session = import ./vm-test.nix { inherit pkgs self; };
      # Changes something in every pane of Settings and checks the
      # system took it (vm-settings-test.nix).
      settings = import ./vm-settings-test.nix { inherit pkgs self; };
      timezone-policy = import ./timezone-policy-test.nix { inherit pkgs self; };
      # The login screen: people, sessions (another Wayland one, an X11
      # one), a wrong password, logging out and back (vm-greeter-test.nix).
      greeter = import ./vm-greeter-test.nix {
        pkgs = keyringPkgs.${pkgs.stdenv.hostPlatform.system};
        inherit self;
      };
      greeter-x11 = import ./vm-greeter-x11-test.nix {
        pkgs = keyringPkgs.${pkgs.stdenv.hostPlatform.system};
        inherit self;
      };
      koyomi-session = import ./vm-koyomi-session-test.nix { inherit pkgs self; };
      koyomi-modal = import ./vm-koyomi-modal-test.nix { inherit pkgs self; };
      shashin-modal = import ./vm-shashin-modal-test.nix { inherit pkgs self; };
      # Packaged Shiori: a document opened, drawn and found through its
      # worker, the worker killed and replaced (vm-shiori-test.nix).
      shiori = import ./vm-shiori-test.nix { inherit pkgs self; };
      file-panel-multiple = import ./vm-file-panel-multiple-test.nix { inherit pkgs self; };
      terminal-shortcuts = import ./vm-terminal-shortcuts-test.nix { inherit pkgs self; };
      shashin-wallpaper = import ./vm-shashin-wallpaper-test.nix { inherit pkgs self; };
      # Utsushi playing a video opened as the desktop opens one, and a song
      # paused and resumed, through PipeWire (vm-utsushi-test.nix).
      utsushi = import ./vm-utsushi-test.nix { inherit pkgs self; };
      # A display turned off and on, and one whose turning on fails (the
      # session paused on another VT) still off and listed
      # (vm-output-enable-test.nix).
      output-enable = import ./vm-output-enable-test.nix { inherit pkgs self; };
      # A video playing in Utsushi, mpv or VLC holds off the idle lock and
      # the displays' turning off; paused or gone, it doesn't
      # (vm-idle-inhibit-test.nix).
      idle-inhibit = import ./vm-idle-inhibit-test.nix { inherit pkgs self; };
      # Chanoma with a virtual controller alone: found and held, a game
      # opened, played and paused from it, kept where it was left
      # (vm-chanoma-test.nix).
      chanoma = import ./vm-chanoma-test.nix { inherit pkgs self; };
      # The login screen and the TV account from a controller alone: the
      # keyboard on the screen, the PIN pad, Chanoma's session in kiosk
      # mode, and Log Out (vm-tv-test.nix).
      tv = import ./vm-tv-test.nix { inherit pkgs self; };
      standard-menu = import ./vm-standard-menu-test.nix { inherit pkgs self; };
      tokei-reorder = import ./vm-tokei-reorder-test.nix { inherit pkgs self; };
      loop-images = import ./vm-loop-images-test.nix { inherit pkgs self; };
      myaku-grouping = import ./vm-myaku-grouping-test.nix { inherit pkgs self; };
      # The processor's power meter: root's, asked by Myaku as a user
      # (vm-power-meter-test.nix).
      power-meter = import ./vm-power-meter-test.nix { inherit pkgs self; };
      tansu-size = import ./vm-tansu-size-test.nix { inherit pkgs self; };
      tansu-resize = import ./vm-tansu-resize-test.nix { inherit pkgs self; };
      tansu-compression = import ./vm-tansu-compression-test.nix { inherit pkgs self; };
      sumi-search = import ./vm-sumi-search-test.nix { inherit pkgs self; };
      fusen-save = import ./vm-fusen-save-test.nix { inherit pkgs self; };
      encrypted-volumes = import ./vm-encrypted-volumes-test.nix { inherit pkgs self; };
      wallpaper-choice = import ./vm-wallpaper-choice-test.nix { inherit pkgs self; };
      network-auth = import ./vm-network-auth-test.nix {
        pkgs = keyringPkgs.${pkgs.stdenv.hostPlatform.system};
        inherit self;
      };
      polkit-recovery = import ./vm-polkit-recovery-test.nix { inherit pkgs self; };
      # Nisshi's reader through real polkit and pkexec: your own journal,
      # the system's once polkit says yes, refused without (vm-nisshi-test.nix).
      nisshi = import ./vm-nisshi-test.nix { inherit pkgs self; };
      # Koe set up from its window, and its service on, off and at the
      # next start (vm-koe-test.nix).
      koe = import ./vm-koe-test.nix { inherit pkgs self; };
    });

    devShells = forAll (pkgs: {
      default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [
          just
          rustc
          cargo
          clippy
          rustfmt
          rust-analyzer
          pkg-config
          clang
          mold
          # Koe's whisper.cpp, built by whisper-rs-sys.
          cmake
          # Bindings generated from C headers: FFmpeg's and PipeWire's.
          rustPlatform.bindgenHook
        ];
        buildInputs = buildInputs pkgs;
        # dlopen'd at run time: EGL/GL drivers, fontconfig, xkbcommon.
        LD_LIBRARY_PATH = lib.makeLibraryPath (buildInputs pkgs);
        # whisper-rs's own bindings, for the CPU build (the package's
        # Vulkan build makes its own; package.nix).
        WHISPER_DONT_GENERATE_BINDINGS = "1";
        AIZOME_DEV_SHELL = "1";
        AIZOME_FONT_DIR = "${self.packages.${pkgs.stdenv.hostPlatform.system}.fonts}";
        HOTARU_FONT_DIR = "${self.packages.${pkgs.stdenv.hostPlatform.system}.hotaruFonts}";
        HOTARU_RESOURCES_DIR = "${../../../apps/hotaru/resources}";
        HOTARU_TERMINFO_DIR = "${pkgs.runCommand "hotaru-development-terminfo"
          { nativeBuildInputs = [ pkgs.ncurses ]; }
          ''
            mkdir -p $out
            tic -x -o $out ${../../../apps/hotaru/resources/hotaru.terminfo}
          ''
        }";
        RUSTFLAGS = "-C link-arg=-fuse-ld=mold";
        # The compositor's core is a Rust dylib that needs -C prefer-dynamic
        # (docs/reload.md); the wrapper adds it for that crate alone.
        RUSTC_WRAPPER = "${../scripts/rustc-wrapper}";
      };
    });
  };
in
self
