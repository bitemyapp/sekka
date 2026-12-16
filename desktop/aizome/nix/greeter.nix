# Aizome's login screen (docs/greeter.md): greetd runs aizome-greeter as the
# greeter user; it starts Aizome's compositor for itself, without the
# shell, and lists every session the system has. greetd's PAM service
# includes `login`, which unlocks GNOME Keyring with the password.
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.aizome;
  g = cfg.greeter;
  toml = pkgs.formats.toml { };
  xkb = config.services.xserver.xkb;
  # The compositor's settings at the login screen: the system's keyboard.
  compositorSettings = toml.generate "aizome-greeter-compositor.toml" {
    input.keyboard = {
      layouts = lib.splitString "," xkb.layout;
      inherit (xkb) variant options model;
    };
  };
  # The desktop Exec alone skips NixOS's environment/session setup. Keep a
  # parent around too: upstream X11 entries such as startxfce4 do not stop
  # the fake graphical target on exit, and the user manager may outlive them.
  x11Session = pkgs.writeShellScript "aizome-x11-session" ''
    cleanup() {
      # A portal's Requisite can keep graphical-session.target needed even
      # after the fake target stops. End the graphical session explicitly.
      ${config.systemd.package}/bin/systemctl --user stop nixos-fake-graphical-session.target graphical-session.target
      ${config.systemd.package}/bin/systemctl --user unset-environment DISPLAY XAUTHORITY XDG_SESSION_ID XDG_CURRENT_DESKTOP XDG_SESSION_DESKTOP XDG_SESSION_TYPE
    }
    trap cleanup EXIT
    ${config.services.displayManager.sessionData.wrapper} "$@"
  '';
  greeterConfig = toml.generate "aizome-greeter.toml" (
    {
      sessions = g.sessionDirs;
      hidden_sessions = g.hiddenSessions;
      # startx runs the X server with NixOS's arguments, on the session's
      # own VT.
      x11_prefix = lib.optionals g.x11 [
        "startx"
        "${x11Session}"
      ];
      hidden_users = config.services.displayManager.hiddenUsers;
      inherit (g)
        power
        controllers
        cec
        webos
        ;
      # SDL's controller database: buttons by where they are, for
      # controllers whose drivers name them their own way.
      controller_database = "${pkgs.sdl_gamecontrollerdb}/share/gamecontrollerdb.txt";
      compositor = [
        "${cfg.package}/bin/aizome"
        "--backend"
        "udev"
        "--no-shell"
        "--no-xwayland"
        "--no-session"
      ];
      compositor_settings = "${compositorSettings}";
    }
    // lib.optionalAttrs (g.defaultSession != null) { default_session = g.defaultSession; }
    // lib.optionalAttrs (cfg.wallpapers.night != null) { wallpaper_night = "${cfg.wallpapers.night}"; }
    // lib.optionalAttrs (cfg.wallpapers.day != null) { wallpaper_day = "${cfg.wallpapers.day}"; }
  );
  autoLogin = config.services.displayManager.autoLogin;
  automatic = autoLogin.enable && autoLogin.user != null;
  # Whether greetd has an initial session, however it was given: from
  # services.displayManager.autoLogin below, or set as greetd's own.
  initial = config.services.greetd.settings ? initial_session;
  # Where greetd notes that it has started once since boot: what its
  # settings say, or its default.
  runFile = config.services.greetd.settings.general.runfile or "/run/greetd.run";
in
{
  options.programs.aizome.greeter = {
    enable = lib.mkEnableOption ''
      Aizome's login screen: greetd, with aizome-greeter on Aizome's own
      compositor. It lists every session the system has (Aizome, other
      desktops and window managers) and remembers each person's last one'';
    sessionDirs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [
        "${config.services.displayManager.sessionData.desktops}/share/wayland-sessions"
        "${config.services.displayManager.sessionData.desktops}/share/xsessions"
      ];
      defaultText = lib.literalExpression ''
        [
          "''${config.services.displayManager.sessionData.desktops}/share/wayland-sessions"
          "''${config.services.displayManager.sessionData.desktops}/share/xsessions"
        ]
      '';
      description = "Where the sessions to offer are (a directory named `xsessions` holds X11 ones).";
    };
    hiddenSessions = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "hyprland" ];
      description = "Sessions not to offer, by their desktop file's name without `.desktop`.";
    };
    defaultSession = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = config.services.displayManager.defaultSession;
      defaultText = lib.literalExpression "config.services.displayManager.defaultSession";
      description = "The session picked for someone who hasn't logged in on this computer before.";
    };
    x11 = lib.mkOption {
      type = lib.types.bool;
      default = config.services.xserver.enable;
      defaultText = lib.literalExpression "config.services.xserver.enable";
      description = "Offer X11 sessions, started with startx and NixOS's X server arguments.";
    };
    power = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Offer Sleep, Restart and Shut Down on the login screen.";
    };
    controllers = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Let a game controller work the login screen: nothing shows until
        one of its buttons is pressed, then it moves between the people
        and types passwords on an on-screen keyboard (and the TV account's
        PIN on Chanoma's PIN pad). A button at the top right says how.'';
    };
    cec = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Use HDMI-CEC (`/dev/cec*`) on the login screen to wake the
        television, switch to this HDMI input, and let the television's
        remote navigate login.'';
    };
    webos = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Wake a paired LG webOS television over the local network (Wake-on-LAN
        and SSAP HDMI input switching) at the login screen, using the TV
        paired in Chanoma. Does nothing when no LG TV has been paired.'';
    };
  };

  config = lib.mkIf (cfg.enable && g.enable) {
    environment.etc."aizome/greeter.toml".source = greeterConfig;
    services.greetd = {
      enable = true;
      # From the running system rather than by store path, as Sekka starts
      # Tatami: an Aizome update then leaves greetd's configuration (and
      # unit) as it was, so it applies live, and the next login screen is
      # the new greeter. By store path, every update would change greetd's
      # configuration, which waits for a restart.
      settings.default_session = {
        command = "/run/current-system/sw/bin/aizome-greeter";
        user = "greeter";
      };
      # Logging in by itself at boot: straight into the default session,
      # without the greeter (greetd's initial session).
      settings.initial_session = lib.mkIf automatic {
        command = "/run/current-system/sw/bin/aizome-greeter --session ${
          if g.defaultSession != null then g.defaultSession else "aizome"
        }";
        inherit (autoLogin) user;
      };
      # NixOS stops restarting greetd once there is an initial session, from
      # when a restart logged the person in again. greetd starts it only on
      # its first run since boot (the run file), so with it greetd is
      # restarted as it is without: after the greeter dies, the login screen
      # comes back, and nobody is logged in again.
      restart = lib.mkIf initial true;
    };
    # The login screen always comes up. When the initial session can't
    # start (the account is gone, expired, or has to set a password first),
    # greetd exits with status 1 before it has noted its first run, and
    # would try the same session at every start. So whenever greetd stops,
    # its first run is over, and after that exit it is started again: the
    # second start shows the login screen. Only with an initial session
    # (whichever way it was set), so every other system's unit stays as it
    # was.
    systemd.services.greetd = lib.mkIf initial {
      serviceConfig = {
        RestartForceExitStatus = 1;
        ExecStopPost = "${pkgs.coreutils}/bin/touch ${runFile}";
      };
      # A greeter that can't start exits, and greetd with it, to be started
      # again: without end, taking the console back each time, when each try
      # takes longer than systemd's usual limit counts (five starts in ten
      # seconds). The greeter waits up to 20 s for its compositor, so five
      # starts in three minutes stop that too: the unit fails, and a text
      # console stays where it was switched to.
      startLimitIntervalSec = 180;
      startLimitBurst = 5;
    };
    services.xserver.displayManager.startx.enable = lib.mkIf g.x11 true;
    # Who logged in last and each person's session (nothing secret).
    systemd.tmpfiles.rules = [ "d /var/lib/aizome-greeter 0700 greeter greeter -" ];
    # Unprivileged socket-activated helper so Chanoma (TV account or wheel
    # admin) can sync its paired LG webOS TV target into the greeter's private
    # state (`/var/lib/aizome-greeter/lg-tv.json`, mode 0600) without exposing
    # the pairing key to other users or granting the greeter access to homes.
    systemd.sockets.aizome-greeter-tv = lib.mkIf g.webos {
      description = "LG webOS TV configuration for Aizome's login screen";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = "/run/aizome/greeter-tv.sock";
        SocketUser = "greeter";
        SocketGroup = "greeter";
        SocketMode = "0666";
        DirectoryMode = "0755";
      };
    };
    systemd.services.aizome-greeter-tv = lib.mkIf g.webos {
      description = "LG webOS TV configuration helper for Aizome's login screen";
      after = [ "systemd-tmpfiles-setup.service" ];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/aizome-greeter --serve-tv-config";
        User = "greeter";
        Group = "greeter";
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
        ReadWritePaths = [ "/var/lib/aizome-greeter" ];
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
  };
}
