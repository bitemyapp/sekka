# Which shell terminals open in (calamares.terminalShell): Sekka's bash
# wherever Aizome is installed; plain bash with Tatami or another desktop
# alone (Omarchy's own fish is opt-in); fish where the system chose the
# catalog's former "fish", turns calamares.fish on, or picks it, as Yukimi
# offers. Evaluation only; checks.bash and checks.fish log in to a system
# with each.
{
  pkgs,
  inputs,
  applicationCatalog,
}:
let
  inherit (pkgs) lib;
  installed =
    settings:
    (inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      inherit (applicationCatalog) specialArgs;
      modules = [
        inputs.calamares.nixosModules.default
        {
          calamares.installUser = "alice";
          calamares.applications = lib.mkDefault [ ];
          users.users.alice.isNormalUser = true;
          system.stateVersion = "26.11";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "none";
            fsType = "tmpfs";
          };
        }
        settings
      ];
    }).config;
  desktops = list: {
    calamares.desktops = list;
    calamares.defaultDesktop = builtins.head list;
  };
  aizome = installed (desktops [ "aizome" ]);
  together = installed (desktops [
    "tatami"
    "aizome"
  ]);
  tatami = installed (desktops [ "tatami" ]);
  plasma = installed (desktops [ "plasma" ]);
  # Systems that chose fish among the applications, before it came with
  # Aizome, keep it, with Aizome or without.
  chosen = installed {
    imports = [ (desktops [ "tatami" ]) ];
    calamares.applications = [
      "fish"
      "firefox"
    ];
  };
  chosenWithAizome = installed {
    imports = [ (desktops [ "aizome" ]) ];
    calamares.applications = [ "fish" ];
  };
  # Systems that set calamares.fish.enable, as Yukimi's Terminal shell did
  # before calamares.terminalShell, keep what they set.
  turnedOn = installed {
    imports = [ (desktops [ "tatami" ]) ];
    calamares.fish.enable = true;
  };
  declined = installed {
    imports = [ (desktops [ "aizome" ]) ];
    calamares.fish.enable = false;
  };
  declinedWithFish = installed (
    { pkgs, ... }:
    {
      imports = [ (desktops [ "aizome" ]) ];
      calamares.fish.enable = false;
      # Fish can still be useful for scripts without being the default shell.
      environment.systemPackages = [ pkgs.fish ];
      calamares.applications = [ "fish" ];
    }
  );
  # What Yukimi writes.
  picked =
    shell:
    installed {
      imports = [ (desktops [ "aizome" ]) ];
      calamares.terminalShell = shell;
    };
  pickedFish = picked "fish";
  pickedPlain = picked "plain";
  # A choice in Yukimi wins over the earlier setting.
  pickedOverDeclined = installed {
    imports = [ (desktops [ "aizome" ]) ];
    calamares.fish.enable = false;
    calamares.terminalShell = "bash";
  };
  hotaruShell = c: c.environment.etc."xdg/aizome/hotaru-shell".text;
  init = c: builtins.unsafeDiscardStringContext c.programs.bash.interactiveShellInit;
  handsOver =
    c:
    lib.hasInfix (builtins.unsafeDiscardStringContext "exec ${lib.getExe c.programs.fish.package} ") (
      init c
    );
  sourcesSekka = c: lib.hasInfix "-sekka.bash\n" (init c);
  fish =
    c:
    c.calamares.terminalShell == "fish"
    && c.programs.fish.enable
    && handsOver c
    && !(sourcesSekka c)
    && lib.elem c.programs.fish.package c.environment.systemPackages
    && hotaruShell c == "${lib.getExe c.programs.fish.package}\n";
  sekkaBash =
    c:
    c.calamares.terminalShell == "bash"
    && !c.programs.fish.enable
    && !(lib.hasInfix "fish" (init c))
    && sourcesSekka c
    && lib.elem applicationCatalog.specialArgs.applicationPkgs.starship c.environment.systemPackages
    && hotaruShell c == "${lib.getExe pkgs.bashInteractive}\n";
  plain =
    c:
    c.calamares.terminalShell == "plain"
    && !c.programs.fish.enable
    && !(lib.hasInfix "fish" (init c))
    && !(sourcesSekka c)
    && hotaruShell c == "${lib.getExe pkgs.bashInteractive}\n";
  json = file: builtins.fromJSON (builtins.unsafeDiscardStringContext file.text);
  manifest = c: json c.environment.etc."installer-applications.json";
  choice =
    c:
    lib.findFirst (choice: choice.setting == "calamares.terminalShell") null
      (json c.environment.etc."yukimi/system.json").choices;
  # Sekka's bash is sourced last in the interactive part of /etc/bashrc, after
  # NixOS's ls alias, which it replaces with eza's.
  bashrc = c: builtins.unsafeDiscardStringContext c.environment.etc.bashrc.text;
  after =
    c: first: second:
    let
      parts = lib.splitString first (bashrc c);
    in
    builtins.length parts == 2 && lib.hasInfix second (builtins.elemAt parts 1);
in
assert sekkaBash aizome && sekkaBash together && sekkaBash pickedOverDeclined;
assert plain tatami && plain plasma && plain declined && plain pickedPlain;
assert fish chosen && fish chosenWithAizome && fish turnedOn && fish pickedFish;
assert plain declinedWithFish && (choice declinedWithFish).value == "plain";
assert lib.elem pkgs.fish declinedWithFish.environment.systemPackages;
assert after aizome "alias -- ls='ls --color=tty'" "-sekka.bash\n";
# fish is no longer among the applications, for Genkan or Yukimi's Discover.
assert !(lib.any (app: app.id == "fish") applicationCatalog.catalog);
assert (manifest aizome).selected == [ ] && (manifest chosen).selected == [ "firefox" ];
# Yukimi offers all three, whichever the system has.
assert (choice aizome).value == "bash" && (choice declined).value == "plain";
assert (choice tatami).value == "plain" && (choice chosen).value == "fish";
assert
  !(choice aizome).boolean
  &&
    map (option: option.id) (choice aizome).options == [
      "bash"
      "fish"
      "plain"
    ];
# Force module assertions, not just the options above.
assert builtins.all (c: c.system.build.toplevel.drvPath != "") [
  aizome
  tatami
  chosen
];
pkgs.writeText "terminal-shell.json" (
  builtins.toJSON (
    lib.mapAttrs (_: c: c.calamares.terminalShell) {
      inherit
        aizome
        together
        tatami
        plasma
        chosen
        chosenWithAizome
        turnedOn
        declined
        declinedWithFish
        pickedFish
        pickedPlain
        pickedOverDeclined
        ;
    }
  )
)
