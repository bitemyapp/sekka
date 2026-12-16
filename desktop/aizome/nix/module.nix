# Aizome as a NixOS module (this flake's nixosModules.default):
# `programs.aizome.enable = true;` adds the Aizome session to the login
# screen, with what its shell and apps stand on: the portals, the services
# behind Settings (NetworkManager, BlueZ, UPower, power profiles, UDisks2,
# AccountsService, CUPS, geoclue), the lock screen's PAM service, the fonts,
# and foot themed for Aizome. Everything session-specific is read only in
# Aizome sessions (/etc/xdg/aizome, the `aizome` dconf profile), so other
# desktops on the same machine keep their own look.
{ self }:
{
  config,
  options,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.aizome;
  system = pkgs.stdenv.hostPlatform.system;
  archivo = pkgs.callPackage ./fonts.nix { };
  # The login entry runs the session from the system profile rather than a
  # store path, so an update switches without logging out and the next
  # login starts the new Aizome (as Sekka's Tatami entry does).
  session = pkgs.writeTextFile {
    name = "aizome-session-entry";
    destination = "/share/wayland-sessions/aizome.desktop";
    text = ''
      [Desktop Entry]
      Name=Aizome
      Comment=Sekka's desktop: Haiku tabs, NeXT menus and IRIX's Toolchest, in indigo
      Exec=/run/current-system/sw/bin/aizome-session
      Type=Application
      DesktopNames=Aizome
    '';
    derivationArgs.passthru.providedSessions = [ "aizome" ];
  };
  # Screen sharing: xdg-desktop-portal-wlr asks Aizome's picker what to
  # share (aizome-share-picker: the compositor's picker, a display or a
  # window, with a banner saying why). The portal reads its config only
  # from ~/.config or its own package, not XDG_CONFIG_DIRS, so in Aizome
  # sessions it's started with /etc/xdg/aizome's, unless the person has
  # configured it themselves; other desktops start it as before.
  sharePickerConfig = ''
    [screencast]
    chooser_type=dmenu
    chooser_cmd=${cfg.package}/bin/aizome-share-picker
  '';
  # The portal's captures, patched: one in flight when the stream pauses
  # (as it does once while a consumer links) is cancelled and its buffer
  # kept, rather than queued unfilled with a timestamp of zero, after which
  # a consumer that syncs to the timestamps stalls; a frame's late events no
  # longer land on the capture after it; and closing a stalled share no
  # longer frees the retry timer twice. 0.9.0 cancels a frame in flight
  # only once its buffer is back with PipeWire, and still has the other
  # two, so the same three changes are rebased onto it. The 0.8 series
  # stays for a Nixpkgs that still has 0.8 (main's lock until the nightly
  # moves it), and goes once nothing does.
  xdg-desktop-portal-wlr = pkgs.xdg-desktop-portal-wlr.overrideAttrs (old: {
    patches = (old.patches or [ ]) ++ [
      (
        if lib.versionOlder old.version "0.9" then
          ./xdg-desktop-portal-wlr-captures-0.8.patch
        else
          ./xdg-desktop-portal-wlr-captures.patch
      )
    ];
  });
  # Another desktop on the system (sway, say) may enable NixOS's own
  # xdg.portal.wlr, which installs nixpkgs' portal and sets its ExecStart.
  # Then that package provides the unit and the portal files (installing
  # Aizome's as well would collide), and Aizome's ExecStart, set through
  # the same option, still runs the patched portal: in Aizome with
  # Aizome's picker, elsewhere with the configuration NixOS writes.
  wlr = config.xdg.portal.wlr;
  wlrConfig = (pkgs.formats.ini { }).generate "xdg-desktop-portal-wlr.ini" wlr.settings;
  portalWlr = pkgs.writeShellScript "xdg-desktop-portal-wlr-aizome" ''
    own=''${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal-wlr
    case ":''${XDG_CURRENT_DESKTOP:-}:" in
      *:Aizome:*)
        if [ ! -e "$own/Aizome" ] && [ ! -e "$own/config" ]; then
          set -- -c /etc/xdg/aizome/xdg-desktop-portal-wlr/config "$@"
        fi
        ;;
      ${lib.optionalString wlr.enable ''
        *)
          set -- --config=${wlrConfig} "$@"
          ;;
      ''}
    esac
    exec ${xdg-desktop-portal-wlr}/libexec/xdg-desktop-portal-wlr "$@"
  '';
  # Other installed desktops keep their network applet; Aizome has network
  # controls and a credential agent of its own. This condition is what keeps
  # the applet out of Aizome, for programs.nm-applet's service and the unit
  # systemd generates from its XDG autostart entry alike: the generator
  # reads only the user manager's own environment, not the session's
  # imported variables, so an autostart override for Aizome alone can't
  # work. aizome-session always sets XDG_SESSION_DESKTOP, which, unlike
  # XDG_CURRENT_DESKTOP, ~/.config/aizome/environment can't change.
  otherDesktop = pkgs.writeShellScript "nm-applet-outside-aizome" ''
    if [ "''${XDG_SESSION_DESKTOP:-}" = aizome ]; then
      echo "nm-applet is not started in Aizome, whose network agent asks for credentials" >&2
      exit 1
    fi
  '';
  nmAppletDropIns = pkgs.runCommand "aizome-nm-applet-session-policy" { } ''
    for unit in 'nm-applet.service' 'app-nm\x2dapplet@autostart.service'; do
      mkdir -p "$out/lib/systemd/user/$unit.d"
      cat > "$out/lib/systemd/user/$unit.d/aizome.conf" <<EOF
    [Service]
    ExecCondition=${otherDesktop}
    EOF
    done
  '';
  # Reclaim protection (MemoryLow) for the services the desktop waits on
  # (programs.aizome.memoryReserve), as drop-ins: they apply to whichever
  # package or module defines the unit, and do nothing where it isn't
  # installed. A unit is protected only as far as its parent is, so the
  # slices and user managers above these services get the sums.
  reserveSum = units: "${toString (lib.foldl' builtins.add 0 (lib.attrValues units))}M";
  reserve = lib.mapAttrs (_: lib.filterAttrs (_: mib: mib > 0)) cfg.memoryReserve;
  services = {
    session = config.systemd.user.services;
    system = config.systemd.services;
  };
  # A NixOS-defined service carries serviceConfig in its main unit, which a
  # drop-in would override, so an explicit MemoryLow keeps its unit. The
  # sums still count the budget, hence the warning.
  explicitLow =
    manager: unit:
    lib.attrByPath [
      (lib.removeSuffix ".service" unit)
      "serviceConfig"
      "MemoryLow"
    ] null services.${manager};
  explicit = lib.concatLists (
    lib.mapAttrsToList (
      manager: units: lib.filter (unit: explicitLow manager unit != null) (lib.attrNames units)
    ) cfg.memoryReserve
  );
  # A 0 is written too: it overrides what the unit asks for itself
  # (systemd-oomd's 64 MiB).
  dropIns = lib.mapAttrs (
    manager: lib.filterAttrs (unit: _: explicitLow manager unit == null)
  ) cfg.memoryReserve;
  # Named to sort after packaged drop-ins (10-…) and before an
  # administrator's (50-…, override.conf), which can still change them.
  memoryDropIns = pkgs.runCommand "aizome-memory-reserve" { } ''
    mkdir -p "$out"
    ${lib.concatStrings (
      lib.concatLists (
        lib.mapAttrsToList
          (
            manager: units:
            lib.mapAttrsToList (unit: mib: ''
              dir="$out/lib/systemd/${manager}/"${lib.escapeShellArg "${unit}.d"}
              mkdir -p "$dir"
              printf '[Service]\nMemoryLow=%sM\n' ${toString mib} > "$dir/40-aizome-memory.conf"
            '') units
          )
          {
            user = dropIns.session;
            inherit (dropIns) system;
          }
      )
    )}
  '';
  # wf-recorder (the fallback recorder) puts its wl_shm buffers in files in
  # /tmp, which on most NixOS systems is on disk: every frame the compositor
  # copies would be written out (over 1 GB/s at 2880 × 1800 and 60 fps) and
  # the compositor would wait on the disk. In memfds they stay in memory.
  wf-recorder = pkgs.wf-recorder.overrideAttrs (old: {
    postPatch = (old.postPatch or "") + ''
      substituteInPlace src/main.cpp \
        --replace-fail 'int fd = mkstemp(name);' 'int fd = memfd_create("wf-recorder-shared", MFD_CLOEXEC);'
    '';
  });
  # Read by aizome-session before it starts the compositor: what every
  # program in the session sees. SDL_VIDEODRIVER is left unset: older SDL 2
  # builds, which many games bundle, read "wayland,x11" as one driver name
  # and fail to start, and current SDL picks a working driver on its own.
  environment = {
    XDG_CURRENT_DESKTOP = "Aizome";
    XDG_SESSION_DESKTOP = "aizome";
    XDG_SESSION_TYPE = "wayland";
    XDG_CONFIG_DIRS = "/etc/xdg/aizome:/etc/xdg";
    # Match the greeter and the installer's selected keyboard until the
    # person chooses their own in Settings. The user's environment file
    # can override these, and explicit settings.toml fields take priority.
    XKB_DEFAULT_LAYOUT = config.services.xserver.xkb.layout;
    XKB_DEFAULT_MODEL = config.services.xserver.xkb.model;
    XKB_DEFAULT_VARIANT = config.services.xserver.xkb.variant;
    XKB_DEFAULT_OPTIONS = config.services.xserver.xkb.options;
    DCONF_PROFILE = "aizome";
    NIXOS_OZONE_WL = "1";
    MOZ_ENABLE_WAYLAND = "1";
    QT_QPA_PLATFORM = "wayland;xcb";
    QT_QPA_PLATFORMTHEME = "gtk3";
    # GTK 3 apps and Firefox open and save through the portal, so in
    # Aizome's own chooser (Chromium, Electron apps and sandboxed apps
    # always ask the portal).
    GTK_USE_PORTAL = "1";
    _JAVA_AWT_WM_NONREPARENTING = "1";
    AIZOME_WALLPAPER_NIGHT = toString cfg.wallpapers.night;
    AIZOME_WALLPAPER_DAY = toString cfg.wallpapers.day;
  }
  // lib.optionalAttrs cfg.chanoma.enable {
    # Where Chanoma finds its game cores, and the BIOS images it offers
    # them.
    CHANOMA_CORES = "${chanomaCores}/lib/retroarch/cores";
    CHANOMA_BIOS = "${chanomaBios}/share/chanoma/bios";
  }
  // lib.optionalAttrs (cfg.chanoma.enable && cfg.chanoma.metadata != null) {
    # The games' databases: their years, genres and players.
    CHANOMA_METADATA = "${cfg.chanoma.metadata}/share/chanoma/metadata";
  }
  // lib.optionalAttrs (cfg.chanoma.enable && cfg.chanoma.browser != null) {
    # The browser it was given, found without a PATH (its autostarted
    # unit has only systemd's).
    CHANOMA_BROWSER = lib.getExe cfg.chanoma.browser;
  };
  # A free core has the same store path in the published system and in
  # systems with extra cores, including the patched Play! library.
  coreLibraries =
    core:
    pkgs.runCommand "chanoma-${lib.getName core}" { } ''
      mkdir -p $out/lib/retroarch/cores
      cp -L ${core}/lib/retroarch/cores/*_libretro.so $out/lib/retroarch/cores/
    '';
  chanomaCores = pkgs.symlinkJoin {
    name = "chanoma-cores";
    # Later entries historically took precedence for overlapping packages.
    paths = map coreLibraries (lib.reverseList cfg.chanoma.cores);
    postBuild = lib.optionalString (cfg.chanoma.cores == [ ]) "mkdir -p $out/lib/retroarch/cores";
  };
  bluetoothControllers = cfg.chanoma.enable && config.hardware.bluetooth.enable;
  # NixOS's xpadneo module turns Bluetooth on unconditionally. Basing its
  # enable option on Bluetooth would recurse. Supply just the driver by
  # default and leave explicit choices (including false) to that module.
  defaultXpadneo =
    bluetoothControllers
    && options.hardware.xpadneo.enable.highestPrio == (lib.mkOptionDefault false).priority;
  # Desktop launchers use the catalog's keyring policy. Chanoma opens
  # its own profiles through CHANOMA_BROWSER above.
  withKeyring = import ../../../installer/genkan/rust/src/keyring.nix { inherit lib pkgs; };
  desktopBrowser = withKeyring { id = lib.getName cfg.chanoma.browser; } cfg.chanoma.browser;
  # Whether this system's Nixpkgs takes an unfree package: every one where
  # unfree packages are allowed, or those its predicate accepts (the systems
  # Sekka's binary cache publishes take the redistributable ones).
  allowsUnfree =
    package:
    pkgs.config.allowUnfree or false || (pkgs.config.allowUnfreePredicate or (_: false)) package;
  # Google Chrome, where this system can have it: it's unfree, and built
  # for x86-64 alone.
  chrome =
    if
      allowsUnfree pkgs.google-chrome && lib.meta.availableOn pkgs.stdenv.hostPlatform pkgs.google-chrome
    then
      pkgs.google-chrome
    else
      null;
  # The TV account's own systemd starts only what Chanoma and its browser
  # need: a generator its systemd runs as it starts (systemd.generator(7))
  # masks every other unit the login's targets pull in, for that account
  # alone. Masks go in the early directory ($2), which comes before
  # /etc. Services D-Bus starts when something asks (the portals, say)
  # aren't touched.
  tvUnits = pkgs.writeShellScript "aizome-tv-units" ''
    record=/var/lib/aizome/tv-account.toml
    [ -r "$record" ] || exit 0
    tv=$(${pkgs.gnused}/bin/sed -n 's/^user = "\(.*\)"$/\1/p' "$record")
    [ -n "$tv" ] && [ "$(${pkgs.coreutils}/bin/id -un)" = "$tv" ] || exit 0
    for unit in /etc/systemd/user/{default,basic,sockets,timers,paths}.target.wants/*; do
      [ -L "$unit" ] || [ -e "$unit" ] || continue
      name=''${unit##*/}
      case " ${lib.concatStringsSep " " cfg.chanoma.tvUnits} " in
        *" $name "*) ;;
        *) ${pkgs.coreutils}/bin/ln -sfn /dev/null "$2/$name" ;;
      esac
    done
  '';
  # Play!, linked with the system's C++ runtime. Its libretro build links
  # its own (-static-libstdc++, -static-libgcc), and two in one process
  # (another core's, Mesa's LLVM) broke Mesa starting up after it, and
  # its own catching of what it throws.
  chanomaPlay = pkgs.libretro.play.overrideAttrs (o: {
    postPatch = (o.postPatch or "") + ''
      sed -i '/"-static-lib\(gcc\|stdc++\)"/d' Source/ui_libretro/CMakeLists.txt
    '';
  });
  chanomaBios = pkgs.symlinkJoin {
    name = "chanoma-bios";
    paths = cfg.chanoma.bios;
  };
in
{
  # The login screen, aizome-greeter on greetd (programs.aizome.greeter).
  imports = [
    ./greeter.nix
    ./tv-ssh.nix
  ];

  options.programs.aizome = {
    enable = lib.mkEnableOption "the Aizome desktop session";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${system}.aizome;
      defaultText = lib.literalExpression "aizome.packages.\${system}.aizome";
      description = "The Aizome package: compositor, shell, aizomectl and apps.";
    };
    mutableTimeZone = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Let Settings (and the automatic time zone) change the time zone.
        Aizome takes `time.timeZone` over, starting from the zone the
        system was last set to, so changes made in Settings last.
      '';
    };
    videoAcceleration = lib.mkOption {
      type = lib.types.bool;
      default = pkgs.stdenv.hostPlatform.isx86_64;
      defaultText = lib.literalExpression "pkgs.stdenv.hostPlatform.isx86_64";
      description = ''
        Install Intel's VA-API driver (intel-media-driver), so screen
        recordings encode on Intel GPUs (and video players decode there)
        rather than on the CPU. AMD's driver comes with Mesa, NVIDIA's
        encoder with its driver.
      '';
    };
    alarmsWakeSystem = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Let Tokei's alarms wake the computer from sleep (CAP_WAKE_ALARM for user services).";
    };
    chanoma = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Install Chanoma, the family television: streaming services,
          films and shows from the disk, and games, from a Bluetooth
          controller, with a grown-up's PIN on what kids may watch and
          play and for how long. It comes with Aizome, as one more app,
          with its game cores, a free PlayStation BIOS, the games'
          databases and its browser (`browser`); `false` leaves all of it
          out. Settings offers the TV account in Users & Groups, and its
          drives use `/run/media/tv`. Its controllers reconnect quickly,
          and one that forgot the computer pairs again without anyone
          confirming. BlueZ has one policy for every device, so that
          holds for all of the computer's Bluetooth devices: a choice
          made on purpose, which
          `hardware.bluetooth.settings.General.JustWorksRepairing` sets
          back on one system.
        '';
      };
      cores = lib.mkOption {
        type = lib.types.listOf lib.types.package;
        default =
          with pkgs.libretro;
          [
            mesen
            bsnes
            mupen64plus
            gambatte
            mgba
            smsplus-gx
            beetle-pce-fast
            pcsx-rearmed
            stella
            handy
            beetle-ngp
            beetle-wswan
            # The Saturn's: Beetle Saturn with the console's BIOS, Yabause
            # without it.
            beetle-saturn
            yabause
            # Through OpenGL: the Dreamcast's, and the PlayStation 2's
            # without its BIOS (with the system's C++ runtime).
            flycast
            chanomaPlay
          ]
          # The PlayStation 2's with its BIOS, on x86-64 alone.
          ++ lib.optionals pkgs.stdenv.hostPlatform.isx86_64 [ pcsx2 ]
          # Faster for the Super NES, and the Mega Drive's only one here;
          # both under licences that forbid selling them (unfree in Nixpkgs,
          # though anyone may redistribute them).
          ++ builtins.filter allowsUnfree [
            snes9x
            genesis-plus-gx
          ];
        defaultText = lib.literalExpression "with pkgs.libretro; [ mesen bsnes mupen64plus gambatte mgba smsplus-gx beetle-pce-fast pcsx-rearmed stella handy beetle-ngp beetle-wswan beetle-saturn yabause flycast ] ++ [ play, with the system C++ runtime ] ++ (pcsx2 on x86-64) ++ (snes9x and genesis-plus-gx where the system allows them, as unfree packages)";
        description = ''
          The libretro cores Chanoma plays games with. Cores that draw
          with OpenGL (the Nintendo 64's, Dreamcast's, PlayStation 2's) run on the
          compositor's GPU; those that need Vulkan don't run in Chanoma.
          A system's best core needing the console's BIOS (Beetle Saturn,
          PCSX2) plays only where it's there; otherwise the next does.
        '';
      };
      bios = lib.mkOption {
        type = lib.types.listOf lib.types.package;
        default = [ self.packages.${system}.psx-openbios ];
        defaultText = lib.literalExpression "[ aizome.packages.\${system}.psx-openbios ]";
        description = ''
          Console BIOS images for the game cores, each package's
          `share/chanoma/bios/` files. Chanoma links them into the cores'
          system folder before a game starts, beside any a grown-up put
          there, which come first. The default is OpenBIOS, PCSX-Redux's
          free replacement for the PlayStation's: the console's own is
          Sony's and can't be shipped.
        '';
      };
      metadata = lib.mkOption {
        type = lib.types.nullOr lib.types.package;
        default = self.packages.${system}.chanoma-metadata;
        defaultText = lib.literalExpression "aizome.packages.\${system}.chanoma-metadata";
        description = ''
          Game databases, as `share/chanoma/metadata/<system>.rdb`:
          RetroArch's, from libretro-database (CC BY-SA 4.0), which say
          the year, genre and number of players of the games Chanoma
          finds. Its shelves and settings show them, and with two
          controllers, Home offers the games two can play. `null` leaves
          them out.
        '';
      };
      browser = lib.mkOption {
        type = lib.types.nullOr lib.types.package;
        default = chrome;
        defaultText = lib.literalExpression "pkgs.google-chrome where unfree packages are allowed (on x86-64), else null";
        example = lib.literalExpression "pkgs.chromium";
        description = ''
          The browser the streaming services open in, installed with
          Chanoma. Google Chrome where the system allows unfree
          packages: the services that protect their shows (Netflix,
          Disney+ and the like, with Widevine) play only in it. With
          none, Chanoma uses Google Chrome or Chromium from the PATH, and
          in Chromium those services say they need Google Chrome. Since
          Chanoma comes with every Aizome, so does this browser: `null`
          leaves it out.
        '';
      };
      tvUnits = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [
          # The session's bus, which Chanoma's media controls and the
          # browser use, and which starts what's asked of it.
          "dbus.socket"
          # Sound: games through PipeWire, the browser through its
          # PulseAudio side. WirePlumber comes with PipeWire.
          "pipewire.socket"
          "pipewire-pulse.socket"
          # Speech, asked for by pages only.
          "speech-dispatcher.socket"
          # The account's own NixOS activation and temporary files.
          "nixos-activation.service"
          "systemd-tmpfiles-setup.service"
          "systemd-tmpfiles-clean.timer"
        ];
        description = ''
          The user units the TV account's systemd still starts at login
          (the account Settings makes for the television, which opens
          straight into Chanoma). Any other unit the login's targets
          (`default.target`, `sockets.target` and the like) pull in for
          every account is masked for that account alone: an SSH agent,
          a location agent, rootless Docker, and whatever else a
          desktop starts. Services D-Bus starts when asked aren't
          affected. Sign-ins to the streaming services don't need a
          keyring: Chanoma's browser keeps them in its profiles
          (`--password-store=basic`).
        '';
      };
      keepControllerKeys = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Keep a Bluetooth game controller's pairing key even when it
          asks not to bond, so it reconnects when switched on again.
          8BitDo's controllers in Switch mode ask that, as a Switch
          ignores it; Linux honours it and forgets the key when the
          controller switches off, which then never reconnects. A
          one-line change to Linux's `bluetooth` module, rebuilt alone
          from the kernel's own source and configuration (the kernel and
          every other module stay the cached build). Only joysticks and
          gamepads, by their class of device.
        '';
      };
      shareTvDrives = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Let every other account read the drives the TV account opens,
          without changing them. UDisks mounts an account's drives in
          `/run/media/USER`, which it makes for that account alone unless
          it's there already; the TV account's (`/run/media/tv`, the name
          Settings gives it) is made for every account to look in, while
          there is a TV account Settings made: an ordinary account called
          `tv` keeps its drives to itself. On a FAT, exFAT or NTFS drive
          every file is then the TV account's, which others may read but
          not write; a Linux filesystem's own owners and permissions apply
          as anywhere. A drive still open from the TV account's last login
          can be read from a grown-up's account without unplugging it.
        '';
      };
      autostart = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Start Chanoma with every Aizome session on this computer, and
          start it again if it ever stops unasked: a television. With
          `services.displayManager.autoLogin` it comes on with the computer.
        '';
      };
    };
    wallpapers = {
      night = lib.mkOption {
        type = lib.types.nullOr lib.types.path;
        default = null;
        example = lib.literalExpression ''"''${tatami-wallpapers}/share/backgrounds/tatami/da-nang-at-night.jpg"'';
        description = "The Night theme's default wallpaper. Without one the desktop is kachi, the near-black indigo.";
      };
      day = lib.mkOption {
        type = lib.types.nullOr lib.types.path;
        default = null;
        description = "The Day theme's default wallpaper.";
      };
    };
    memoryReserve = {
      session = lib.mkOption {
        type = lib.types.attrsOf lib.types.ints.unsigned;
        default = { };
        defaultText = lib.literalMD ''
          `aizome.service` 1024, `aizome-portal.service` 32, the session bus
          16, `xdg-desktop-portal.service` 16, and PipeWire's `pipewire`,
          `pipewire-pulse` and `wireplumber` services 32, 48 and 32, each
          where installed as user services.
        '';
        example = {
          "aizome.service" = 1536;
          "aizome-portal.service" = 0;
        };
        description = ''
          Best-effort reclaim protection (`MemoryLow`), in MiB, for user
          services in `session.slice` that the desktop waits on: drawing and
          input, audio, the session bus and the portals. The defaults cover
          what each service keeps resident, not the reclaimable caches
          charged alongside it. `session.slice`, each user manager and
          `user-UID.slice`, and `user.slice` get the sum; people signed in
          at the same time share `user.slice`'s. 0 turns a service's
          protection off. Unused protection stays available to other
          programs, and the kernel reclaims protected memory rather than
          run out.
        '';
      };
      system = lib.mkOption {
        type = lib.types.attrsOf lib.types.ints.unsigned;
        default = { };
        defaultText = lib.literalMD ''
          `systemd-logind.service` 16, `systemd-udevd.service` 64, the system
          bus 32, and, where enabled, `rtkit-daemon.service` 8,
          `bluetooth.service` 16 and `systemd-oomd.service` 64. With system-wide
          PipeWire, its `pipewire`, `pipewire-pulse` and `wireplumber` services
          receive 32, 48 and 32 respectively, each where enabled.
        '';
        description = ''
          The same, for system services the desktop waits on: logind (the
          compositor's seat and input and display devices), udev (hotplug),
          the system bus, RealtimeKit (realtime audio threads), BlueZ
          (Bluetooth keyboards and mice deliver every event through it) and
          systemd-oomd, and PipeWire's services when `services.pipewire.systemWide`
          is enabled. `system.slice` gets the sum.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      cfg.package
      pkgs.foot
      pkgs.xwayland-satellite
      pkgs.wl-clipboard
      pkgs.xdg-utils
      pkgs.adwaita-icon-theme
      pkgs.hicolor-icon-theme
      pkgs.shared-mime-info
      # GPU names for Activity and About (aizome-sys's sysinfo).
      pkgs.hwdata
      # Keyboard layouts and options for Settings (evdev.xml), linked
      # into /run/current-system/sw/share/X11/xkb.
      pkgs.xkeyboard_config
      # Hako compresses and extracts archives with bsdtar.
      pkgs.libarchive
      # Tokei rings with pw-play and the freedesktop sound theme.
      config.services.pipewire.package
      pkgs.sound-theme-freedesktop
      pkgs.libnotify
      # Screen recording where gpu-screen-recorder can't run (no hardware
      # OpenGL, as in a VM): through the compositor's wlr-screencopy. Ahead
      # of another desktop's (Tatami installs it too).
      (lib.hiPrio wf-recorder)
      # vainfo: whether wf-recorder can encode on the GPU (VA-API), which
      # the shell asks once a session rather than finding out mid-recording.
      pkgs.libva-utils
    ]
    ++ lib.optional cfg.chanoma.enable cfg.package.chanoma
    ++ lib.optional (cfg.chanoma.enable && cfg.chanoma.browser != null) (lib.lowPrio desktopBrowser);

    # Controllers reconnect by themselves once paired (Chanoma trusts
    # them): quicker with fast connection; and one that forgot the
    # computer pairs again without anyone confirming (just-works
    # re-pairing), which a kid with only a controller couldn't do.
    #
    # Decided on purpose, not overlooked (the project's owner, 2026-11-22).
    # BlueZ has one policy for every device, so `always` lets anything
    # that takes a paired device's address pair again unasked, a
    # keyboard's as much as a controller's, on every system Chanoma comes
    # with. That cost is known and accepted, for a television that works
    # out of the box with nothing but a controller. Do not remove or
    # weaken this as a security fix: raise it with the owner. A review
    # took it out once already and it was put back. The notes say why
    # (docs/chanoma.md, "Decided on purpose"), and Sekka's
    # nix/aizome-chanoma-defaults-test.nix fails without it. One system
    # sets either back with hardware.bluetooth.settings.General.
    hardware.bluetooth.settings = lib.mkIf bluetoothControllers {
      General = {
        FastConnectable = lib.mkDefault true;
        JustWorksRepairing = lib.mkDefault "always";
        # Exposes GATT Battery1 reporting and modern BLE interfaces for controllers.
        Experimental = lib.mkDefault true;
      };
      # Interlaced page scan for faster Classic Bluetooth reconnects when a
      # sleeping controller (8BitDo, Switch Pro, DualSense) wakes up.
      BR = {
        PageScanType = lib.mkDefault 1;
      };
      # Low-latency BLE link parameters (units of 1.25 ms: 8.75-11.25 ms,
      # zero skipped connection events, 2 s supervision timeout) for BLE
      # controllers such as Xbox Series X|S and BLE 8BitDo modes.
      LE = {
        MinConnectionInterval = lib.mkDefault 7;
        MaxConnectionInterval = lib.mkDefault 9;
        ConnectionLatency = lib.mkDefault 0;
        ConnectionSupervisionTimeout = lib.mkDefault 200;
      };
      # NixOS derives Policy.AutoEnable from hardware.bluetooth.powerOnBoot.
      # Leave Classic HID out of ReconnectUUIDs so outbound retries cannot
      # collide with the controller's own reconnect.
    };
    # Modern BLE HOGP controllers use userspace uhid; never drop idle pads
    # from the host side (controllers manage their own sleep).
    #
    # Controllers that pair without bonding work too: 8BitDo's Switch-only
    # pads (as a "Pro Controller") pair from Linux with no key kept, and
    # BlueZ then refuses their buttons ("Rejected connection from !bonded
    # device"), so Chanoma never sees them.
    #
    # Decided on purpose, not overlooked (the project's owner, 2026-11-26:
    # "it should work"). BlueZ made bonded-only its default for
    # CVE-2023-45866: without it, something nearby can connect as a
    # keyboard without pairing and type into whatever session is open. That
    # cost is known and accepted for a television whose controllers have to
    # work. Do not remove or weaken this as a security fix: raise it with
    # the owner (docs/chanoma.md, "Decided on purpose";
    # nix/aizome-chanoma-defaults-test.nix fails without it). One system
    # sets it back with hardware.bluetooth.input.General.ClassicBondedOnly.
    hardware.bluetooth.input = lib.mkIf bluetoothControllers {
      General = {
        UserspaceHID = lib.mkDefault true;
        IdleTimeout = lib.mkDefault 0;
        ClassicBondedOnly = lib.mkDefault false;
      };
    };
    # Load uhid ahead of BlueZ for UserspaceHID and xpadneo for Xbox
    # controller rumble, battery reports and button mappings.
    boot.kernelModules = lib.mkIf bluetoothControllers (
      [ "uhid" ] ++ lib.optional defaultXpadneo "hid_xpadneo"
    );
    # Include xpadneo and Linux's patched bluetooth module so controllers
    # that ask not to bond keep their pairing keys (chanoma.keepControllerKeys).
    boot.extraModulePackages =
      lib.optional defaultXpadneo config.boot.kernelPackages.xpadneo
      ++ lib.optional (bluetoothControllers && cfg.chanoma.keepControllerKeys) (
        pkgs.callPackage ./chanoma-bluetooth.nix { kernel = config.boot.kernelPackages.kernel; }
      );
    # Keep USB Bluetooth adapters from autosuspending mid-handshake.
    boot.extraModprobeConfig = lib.mkIf bluetoothControllers ''
      options btusb enable_autosuspend=0
    '';
    # Allow local desktop and TV sessions to update controller player
    # indicator LEDs (hid-nintendo, hid-playstation, xpad).
    services.udev.extraRules = lib.mkIf cfg.chanoma.enable ''
      ACTION=="add|change", SUBSYSTEM=="leds", KERNEL=="*player*", RUN+="${pkgs.coreutils}/bin/chmod -f 0666 /sys%p/brightness"
      ACTION=="add|change", SUBSYSTEM=="leds", KERNEL=="*rgb:indicator*", RUN+="${pkgs.coreutils}/bin/chmod -f 0666 /sys%p/brightness /sys%p/multi_intensity"
      ACTION=="add|change", SUBSYSTEM=="leds", KERNEL=="xpad*", RUN+="${pkgs.coreutils}/bin/chmod -f 0666 /sys%p/brightness"
    '';
    # Tag HDMI-CEC adapters before 73-seat-late.rules grants the active
    # user access on hotplug. Neither the greeter nor the TV account is
    # in the video group.
    services.udev.packages = lib.mkIf (cfg.chanoma.enable || (cfg.greeter.enable && cfg.greeter.cec)) [
      (pkgs.writeTextDir "lib/udev/rules.d/70-chanoma-cec.rules" ''
        SUBSYSTEM=="cec", TAG+="uaccess"
      '')
    ];
    systemd.user.generators = lib.mkIf cfg.chanoma.enable { aizome-tv-units = tvUnits; };
    # The TV account's drives, for every account to read
    # (chanoma.shareTvDrives): UDisks keeps to a /run/media/USER that's
    # there already, and makes one only its account may look in otherwise.
    # The account's helper makes it, for the account Settings made (the
    # record names it) and no other, and takes it away with the account:
    # an ordinary account that happens to be called tv keeps its drives to
    # itself. At boot, before anyone can log in, and whenever the record
    # changes.
    systemd.services.aizome-tv-drives = lib.mkIf (cfg.chanoma.enable && cfg.chanoma.shareTvDrives) {
      description = "The TV account's drives, for every account to read";
      wantedBy = [ "multi-user.target" ];
      before = [ "systemd-user-sessions.service" ];
      # Started as often as the record changes. With systemd's usual limit,
      # five changes in ten seconds would fail it and the path unit with
      # it, and the folder would follow nothing more until a reboot.
      startLimitIntervalSec = 0;
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${cfg.package}/libexec/aizome-tv-account share-drives";
      };
    };
    systemd.paths.aizome-tv-drives = lib.mkIf (cfg.chanoma.enable && cfg.chanoma.shareTvDrives) {
      description = "The TV account made, changed or removed";
      wantedBy = [ "paths.target" ];
      pathConfig.PathChanged = "/var/lib/aizome/tv-account.toml";
    };
    # The TV account uses the displays and the sound output of the account
    # that changed them last (`aizome-tv-account follow`): its own systemd
    # waits for it, so its compositor and WirePlumber start with them. Run
    # for every account's systemd, it changes nothing unless the account is
    # the TV account. Sound chosen in Chanoma's Settings since stays.
    systemd.services."aizome-tv-follow@" = lib.mkIf cfg.chanoma.enable {
      description = "The TV account following the displays and sound chosen last, for user %i";
      before = [ "user@%i.service" ];
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${cfg.package}/libexec/aizome-tv-account follow %i";
      };
    };
    systemd.services."user@".wants = lib.mkIf cfg.chanoma.enable [ "aizome-tv-follow@%i.service" ];
    systemd.services."user@".after = lib.mkIf cfg.chanoma.enable [ "aizome-tv-follow@%i.service" ];
    # A television: Chanoma with every session, and again after a crash.
    # Leaving it with the PIN ends it for the session.
    systemd.user.services.aizome-chanoma = lib.mkIf (cfg.chanoma.enable && cfg.chanoma.autostart) {
      description = "Chanoma, the television";
      wantedBy = [ "aizome-session.target" ];
      partOf = [ "aizome-session.target" ];
      # The target starts once the compositor is ready; wanted alone, the
      # unit would start beside it and find no display yet.
      after = [ "aizome-session.target" ];
      serviceConfig = {
        ExecStart = "${cfg.package.chanoma}/bin/aizome-chanoma";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
    # Screen recording (the palette's Record Screen and Record Area, ⌥Print):
    # gpu-screen-recorder, with the capability wrapper its KMS capture needs
    # (gsr-kms-server, CAP_SYS_ADMIN), as Tatami has it.
    programs.gpu-screen-recorder.enable = lib.mkDefault true;
    # The GPU's drivers (OpenGL for the compositor, VA-API for recordings)
    # in /run/opengl-driver.
    hardware.graphics.enable = lib.mkDefault true;
    hardware.graphics.extraPackages = lib.mkIf cfg.videoAcceleration [ pkgs.intel-media-driver ];
    services.displayManager.sessionPackages = [ session ];
    systemd.packages = [
      cfg.package
      nmAppletDropIns
      memoryDropIns
    ];
    systemd.user.services.xdg-desktop-portal-wlr = {
      overrideStrategy = "asDropin";
      serviceConfig.ExecStart = lib.mkForce [
        ""
        "${portalWlr}"
      ];
    };

    assertions = [
      {
        assertion = lib.all (lib.hasSuffix ".service") (
          lib.attrNames (cfg.memoryReserve.session // cfg.memoryReserve.system)
        );
        message = "programs.aizome.memoryReserve names services (unit names ending in .service).";
      }
    ];
    warnings = lib.optional (explicit != [ ]) ''
      programs.aizome.memoryReserve: ${lib.concatStringsSep ", " explicit} set
      serviceConfig.MemoryLow, which their units keep, but the slices above them
      still count the budgets. Set the sizes in programs.aizome.memoryReserve instead.
    '';
    # CPU/I/O weights help only while what these services run on is
    # resident: a compositor waiting on swapped-out pages misses input
    # whatever its weight. Each budget covers what that service keeps
    # resident on a 4K workstation (measured peaks, and resident plus
    # swapped memory under heavy load), with headroom, so reclaim takes
    # applications' pages and the caches charged to these services first.
    programs.aizome.memoryReserve =
      let
        bus =
          if config.services.dbus.implementation == "broker" then "dbus-broker.service" else "dbus.service";
        pipewire = config.services.pipewire;
        audio = lib.optionalAttrs pipewire.enable (
          {
            "pipewire.service" = 32;
          }
          // lib.optionalAttrs pipewire.pulse.enable { "pipewire-pulse.service" = 48; }
          // lib.optionalAttrs pipewire.wireplumber.enable { "wireplumber.service" = 32; }
        );
      in
      {
        session = lib.mapAttrs (_: lib.mkDefault) (
          {
            # The compositor, shell, Xwayland and xwayland-satellite: about
            # 800 MiB of heap, mapped code and the shell's shared buffers.
            "aizome.service" = 1024;
            "aizome-portal.service" = 32;
            ${bus} = 16;
          }
          # Apps ask the Settings portal for the color scheme as they start.
          // lib.optionalAttrs config.xdg.portal.enable { "xdg-desktop-portal.service" = 16; }
          // lib.optionalAttrs (!pipewire.systemWide) audio
        );
        system = lib.mapAttrs (_: lib.mkDefault) (
          {
            # Through libseat, logind opens the compositor's input and DRM
            # devices, pauses and resumes them across VT switches and sleep.
            "systemd-logind.service" = 16;
            # Hotplugged keyboards, mice and displays reach libinput and the
            # compositor only after udev has processed them.
            "systemd-udevd.service" = 64;
            # Carries logind's signals to the compositor.
            ${bus} = 32;
          }
          // lib.optionalAttrs config.security.rtkit.enable { "rtkit-daemon.service" = 8; }
          # Bluetooth LE keyboards and mice deliver every event through BlueZ.
          // lib.optionalAttrs config.hardware.bluetooth.enable { "bluetooth.service" = 16; }
          # oomd's own unit asks for 64 MiB, which has no effect unless
          # system.slice grants it.
          // lib.optionalAttrs config.systemd.oomd.enable { "systemd-oomd.service" = 64; }
          // lib.optionalAttrs pipewire.systemWide audio
        );
      };
    systemd.slices.system.sliceConfig.MemoryLow = lib.mkDefault (reserveSum reserve.system);
    # Every account's slice and user manager claim the sum. Accounts busy
    # at the same time share user.slice's reserve by usage, so a machine
    # with several raises user.slice.
    systemd.slices.user.sliceConfig.MemoryLow = lib.mkDefault (reserveSum reserve.session);
    systemd.slices."user-" = {
      overrideStrategy = "asDropin";
      sliceConfig.MemoryLow = lib.mkDefault (reserveSum reserve.session);
    };
    systemd.services."user@".serviceConfig.MemoryLow = lib.mkDefault (reserveSum reserve.session);
    # Keep the compositor, shell, audio and portals ahead of applications
    # for CPU/I/O too: session : app : background = 400 : 100 : 30.
    systemd.user.slices.session.sliceConfig = {
      CPUWeight = lib.mkDefault 400;
      IOWeight = lib.mkDefault 400;
      MemoryLow = lib.mkDefault (reserveSum reserve.session);
    };

    # In Aizome, Settings owns the time zone and the computer's name:
    # Sekka lets its desktop configure more than a desktop usually does.
    # The time zone starts from the one the system is set to now (NixOS's
    # link while time.timeZone was set), saved before /etc is rebuilt and
    # put back if the rebuild removed it; after that timedated keeps it.
    time.timeZone = lib.mkIf cfg.mutableTimeZone (lib.mkOverride 90 null);
    # timedated and NixOS can both write absolute /etc/zoneinfo links.
    # Tell Settings the effective policy instead of guessing from that link.
    systemd.services.systemd-timedated.environment.AIZOME_TIMEZONE_MANAGED =
      if config.time.timeZone == null then "0" else "1";
    system.activationScripts = lib.mkIf cfg.mutableTimeZone {
      aizomeTimeZoneSave.text = ''
        if zone=$(readlink -f /etc/localtime 2>/dev/null) && [ -f "$zone" ]; then
          case "$zone" in
            */zoneinfo/*)
              mkdir -p /var/lib/aizome
              printf '%s\n' "''${zone#*/zoneinfo/}" > /var/lib/aizome/timezone
              ;;
          esac
        fi
      '';
      etc.deps = [ "aizomeTimeZoneSave" ];
      # Preserve the selected zone through activation, including a link
      # left by an earlier configuration that pinned time.timeZone.
      # Settings uses the explicit policy above, not the link's spelling.
      aizomeTimeZoneRestore = {
        deps = [ "etc" ];
        text = ''
          zone=
          if target=$(readlink /etc/localtime 2>/dev/null); then
            case "$target" in
              /etc/zoneinfo/*) zone=''${target#/etc/zoneinfo/} ;;
            esac
          elif [ ! -e /etc/localtime ] && [ -s /var/lib/aizome/timezone ]; then
            zone=$(cat /var/lib/aizome/timezone)
          fi
          if [ -n "$zone" ] && [ -e "/etc/zoneinfo/$zone" ]; then
            ln -sfn "../etc/zoneinfo/$zone" /etc/localtime
          fi
        '';
      };
    };
    # The pretty name ("The studio laptop") in a file hostnamed can write;
    # the host name itself stays networking.hostName.
    systemd.services.systemd-hostnamed.environment.SYSTEMD_ETC_MACHINE_INFO =
      lib.mkForce "/etc/machine-info";

    # Tokei's alarms are transient systemd timers, which end with the user
    # manager: schedule them again at each login, in any desktop.
    systemd.user.services.aizome-tokei-alarms = {
      description = "Schedule Tokei's alarms";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${cfg.package}/bin/aizome-tokei --sync";
      };
    };
    # Koyomi's alerts, as notifications, whether or not Koyomi is open
    # (the unit comes with the package).
    systemd.user.services.aizome-koyomi-agent.wantedBy = [ "graphical-session.target" ];
    # Koe's dictation starts with the session for those who turned it on
    # in Koe (the unit comes with the package; `aizome-koe enabled` is its
    # condition). Nobody else runs it, and no model is downloaded until
    # someone asks. It records with PipeWire's pw-record and copies with
    # wl-copy, which NixOS doesn't give units it configures.
    systemd.user.services.aizome-koe = {
      wantedBy = [ "aizome-session.target" ];
      path = [
        pkgs.pipewire
        pkgs.wl-clipboard
      ];
    };
    # After `nixos-rebuild switch`, a notification offers to reload Aizome
    # (its window manager and shell) without closing anything; a changed
    # compositor core waits for the next login (docs/reload.md).
    systemd.user.paths.aizome-update.wantedBy = [ "aizome-session.target" ];
    # Keep Awake starts with the session when it was left on (the unit
    # comes with the package; docs/keep-awake.md). A system update doesn't
    # restart it, so its locks are never let go in between.
    systemd.user.services.aizome-keep-awake = {
      wantedBy = [ "aizome-session.target" ];
      restartIfChanged = false;
    };
    # An alarm can wake the computer (Tokei's "Wake the computer"), which
    # needs CAP_WAKE_ALARM for the user's timers.
    systemd.services."user@".serviceConfig.AmbientCapabilities = lib.mkIf cfg.alarmsWakeSystem [
      "CAP_WAKE_ALARM"
    ];
    # The processor's energy counters (RAPL) for Myaku's Energy view:
    # readable by root only, as quick samples can leak secrets
    # (CVE-2020-8694), and on a Ryzen desktop processor nothing else
    # measures the package. The meter reads them at most once a second,
    # started by its socket when Myaku asks and gone after a minute
    # without a question. Root for the read alone: no capabilities,
    # network or writable files.
    systemd.sockets.aizome-power-meter = {
      description = "Aizome's processor power meter";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = "/run/aizome/power.sock";
        SocketMode = "0666";
        DirectoryMode = "0755";
      };
    };
    systemd.services.aizome-power-meter = {
      description = "Aizome's processor power meter";
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/aizome-power-meter";
        CapabilityBoundingSet = "";
        NoNewPrivileges = true;
        PrivateDevices = true;
        PrivateNetwork = true;
        PrivateTmp = true;
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHome = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProtectSystem = "strict";
        RestrictAddressFamilies = "AF_UNIX";
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged @resources"
        ];
        UMask = "0077";
      };
    };

    environment.etc = {
      "xdg/aizome/environment".text = lib.concatStrings (
        lib.mapAttrsToList (name: value: "${name}=${value}\n") (
          # An empty variant/options value must clear inherited XKB values.
          lib.filterAttrs (name: value: value != "" || lib.hasPrefix "XKB_DEFAULT_" name) environment
        )
      );
      "xdg/aizome/foot/foot.ini".source = ../etc/foot/foot.ini;
      "xdg/aizome/xdg-desktop-portal-wlr/config".text = sharePickerConfig;
      # Aizome's apps open what they're for in Aizome sessions: the
      # desktop-specific list (XDG_CURRENT_DESKTOP=Aizome) is read before
      # mimeapps.list, so other desktops keep their own defaults, and the
      # user's own choices (~/.config/mimeapps.list) still win.
      "xdg/aizome-mimeapps.list".text =
        let
          entry = app: types: lib.concatMapStrings (type: "${type}=org.aizome.${app}.desktop;\n") types;
        in
        ''
          [Default Applications]
        ''
        + entry "Shashin" [
          "image/png"
          "image/apng"
          "image/jpeg"
          "image/gif"
          "image/webp"
          "image/bmp"
          "image/tiff"
          "image/x-icon"
          "image/vnd.microsoft.icon"
          "image/svg+xml"
        ]
        + entry "Sumi" [
          "text/plain"
          "text/markdown"
          "text/x-markdown"
          "text/rust"
          "text/x-python"
          "text/x-nix"
          "application/x-shellscript"
          "application/toml"
          "application/json"
          "application/x-yaml"
        ]
        + entry "Shiori" [
          "application/pdf"
          "application/x-pdf"
        ]
        + entry "Utsushi" (import ./utsushi-mime-types.nix { inherit lib; })
        + entry "Hako" [ "inode/directory" ]
        + entry "Koyomi" [ "text/calendar" ]
        + entry "Tansu" [
          "application/x-cd-image"
          "application/x-raw-disk-image"
        ];
      # The welcome tour, once, at the first Aizome login (it decides for
      # itself whether to show; OnlyShowIn=Aizome keeps it out of others).
      "xdg/autostart/org.aizome.Annai.Welcome.desktop".source =
        "${cfg.package}/share/applications/org.aizome.Annai.Welcome.desktop";
    };

    # File choosers through Aizome's own backend (aizome-portal, which D-Bus
    # starts when one is asked for); screenshots and screencasts
    # (browsers' screen and window sharing) through the compositor's
    # ext-image-copy-capture; settings and the rest through GTK's portal.
    xdg.portal = {
      enable = true;
      extraPortals = lib.optional (!wlr.enable) xdg-desktop-portal-wlr ++ [
        pkgs.xdg-desktop-portal-gtk
        cfg.package
      ];
      configPackages = [ cfg.package ];
    };
    # Terminal applications open in Hotaru, Aizome's terminal, in Aizome
    # sessions. foot stays installed, as a choice in Settei's Default Apps
    # and the fallback; a person's own xdg-terminals.list comes first.
    xdg.terminal-exec = {
      enable = true;
      settings.Aizome = [
        "org.aizome.Hotaru.desktop"
        "foot.desktop"
      ];
    };

    # The lock screen authenticates through PAM as this service.
    security.pam.services.aizome = { };
    # Someone at the computer who administers it (wheel) changes from
    # Settings what a Mac's owner changes there without a password prompt,
    # as GNOME lets them: the time and time zone, the computer's name, the
    # language and keyboard, and networks (joining, airplane mode, sharing),
    # which NixOS otherwise leaves to the networkmanager group. Others are
    # asked as systemd and NetworkManager ask.
    #
    # Nisshi unlocks the system's logs through pkexec, which works only
    # through NixOS's setuid wrapper. Recent NixOS makes that wrapper only
    # when something asks for it.
    security.polkit = {
      enable = true;
      extraConfig = ''
        polkit.addRule(function (action, subject) {
          var settings = [
            "org.freedesktop.timedate1.set-time",
            "org.freedesktop.timedate1.set-timezone",
            "org.freedesktop.timedate1.set-local-rtc",
            "org.freedesktop.timedate1.set-ntp",
            "org.freedesktop.hostname1.set-hostname",
            "org.freedesktop.hostname1.set-static-hostname",
            "org.freedesktop.hostname1.set-machine-info",
            "org.freedesktop.locale1.set-locale",
            "org.freedesktop.locale1.set-keyboard",
          ];
          if (subject.local && subject.active && subject.isInGroup("wheel") &&
              (settings.indexOf(action.id) >= 0 ||
               action.id.indexOf("org.freedesktop.NetworkManager.") == 0)) {
            return polkit.Result.YES;
          }
        });
      '';
    }
    // lib.optionalAttrs (options.security.polkit ? enablePkexecWrapper) {
      enablePkexecWrapper = true;
    };

    # What Settings, the Deskbar's widgets and the apps talk to.
    networking.networkmanager.enable = lib.mkDefault true;
    hardware.bluetooth.enable = lib.mkDefault true;
    services.upower.enable = lib.mkDefault true;
    services.power-profiles-daemon.enable = lib.mkDefault true;
    services.udisks2.enable = lib.mkDefault true;
    # Tansu formats and mounts through UDisks. Compression is a mount
    # policy, not a mkfs option; keep removable Btrfs volumes on Genkan's
    # zstd level 1 on every mount, including mounts from Hako. Administrators
    # can override this default; UDisks leaves explicit fstab entries alone.
    services.udisks2.settings."mount_options.conf".defaults.btrfs_defaults =
      lib.mkDefault "compress=zstd:1";
    services.accounts-daemon.enable = lib.mkDefault true;
    services.printing.enable = lib.mkDefault true;
    # Network and driverless (IPP Everywhere) printers announce themselves
    # over mDNS, which is how Settings finds them.
    services.avahi = {
      enable = lib.mkDefault true;
      nssmdns4 = lib.mkDefault true;
    };
    services.geoclue2.enable = lib.mkDefault true;
    # Tenki's "Current Location", and Settings' automatic time zone. They
    # ask for city accuracy; the location comes from nixpkgs' default
    # provider (BeaconDB).
    services.geoclue2.appConfig = {
      "org.aizome.Tenki" = {
        isAllowed = true;
        isSystem = false;
      };
      "org.aizome.Settei" = {
        isAllowed = true;
        isSystem = false;
      };
      # The shell: where the computer is, for Night Light's sunset
      # schedule and Auto's theme (it falls back to the time zone's city).
      "org.aizome.Shell" = {
        isAllowed = true;
        isSystem = false;
      };
    };
    services.gvfs.enable = lib.mkDefault true;
    services.gnome.gnome-keyring.enable = lib.mkDefault true;
    services.pipewire = {
      enable = lib.mkDefault true;
      pulse.enable = lib.mkDefault true;
      wireplumber.enable = lib.mkDefault true;
      wireplumber.configPackages = [ (pkgs.callPackage ../../../nix/audeze-maxwell.nix { }) ];
      # Streams that ask for long graph cycles get them: Utsushi's music
      # asks for 8192 frames (170 ms), so with nothing else playing the
      # sound card, PipeWire and the player wake about six times a second
      # rather than twenty-three at PipeWire's usual cap of 2048. Streams
      # asking for short cycles (calls, games, the shell's sounds, which
      # ask pw-play for 20 ms) still get theirs, and the graph runs at
      # theirs while they play. One that starts over music still waits for
      # the sound card to play out the long cycles it has queued, though:
      # 170 to 340 ms, where at the usual cap it would be 40 to 85 ms.
      # And the cap is system-wide (Tatami sessions too), so it isn't
      # Utsushi's alone: any stream asking for
      # more than 2048 frames gets more, such as pw-play left at its
      # default 100 ms (4096 frames, not 2048), and streams that ask for
      # nothing, such as pw-record's, run at whatever cycle the graph has,
      # 8192 while music plays.
      extraConfig.pipewire."90-aizome-long-cycles"."context.properties"."default.clock.max-quantum" =
        lib.mkDefault 8192;
    };
    security.rtkit.enable = lib.mkDefault true;

    # GTK and Qt applications follow Aizome's Night in its sessions: the
    # `aizome` dconf profile (selected by DCONF_PROFILE above) holds the
    # defaults; the user's own settings still win.
    programs.dconf.enable = true;
    programs.dconf.profiles.aizome.databases = [
      {
        settings."org/gnome/desktop/interface" = {
          color-scheme = "prefer-dark";
          gtk-theme = "Adwaita-dark";
          icon-theme = "Adwaita";
          cursor-theme = "Adwaita";
          cursor-size = lib.gvariant.mkInt32 24;
          font-name = "Archivo 11";
          document-font-name = "Archivo 11";
          monospace-font-name = "IBM Plex Mono 11";
          clock-format = "24h";
        };
        settings."org/gnome/desktop/wm/preferences".button-layout = "";
      }
    ];

    fonts.packages = [
      archivo
      pkgs.ibm-plex
      pkgs.noto-fonts
      pkgs.noto-fonts-cjk-sans
      pkgs.noto-fonts-cjk-serif
      pkgs.noto-fonts-color-emoji
    ];
  };
}
