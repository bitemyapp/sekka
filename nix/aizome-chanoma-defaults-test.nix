# Chanoma comes with Aizome, whole, with nothing to turn on: the app, its
# browser where the system may have Google Chrome, and its controllers
# pairing again by themselves. Evaluated for Aizome's module alone (with
# unfree packages allowed and refused), the live media, and the installed
# Aizome system the media carries. The installed system the binary cache
# publishes allows only unfree packages anyone may redistribute: it has the
# snes9x and Genesis Plus GX cores, and no Chrome. A configuration check: it
# builds and runs nothing of Chanoma.
{
  pkgs,
  inputs,
  installer,
  references,
  applicationCatalog,
}:
let
  inherit (pkgs) lib;
  alone =
    extra:
    (inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      modules = [
        inputs.aizome.nixosModules.default
        {
          programs.aizome.enable = true;
          services.openssh.enable = true;
        }
        extra
      ];
    }).config;
  # As the media and most installed systems are.
  on = alone { nixpkgs.config.allowUnfree = true; };
  # As the systems the binary cache publishes are.
  free = alone { nixpkgs.config.allowUnfree = false; };
  off = alone {
    nixpkgs.config.allowUnfree = true;
    programs.aizome.chanoma.enable = false;
  };
  noUpdates = alone {
    nixpkgs.config.allowUnfree = true;
    programs.aizome.chanoma.allowSystemUpdates = false;
  };
  media = references.systems.aizome.config;
  # The same installed system as the binary cache publishes it
  # (packages.installed-systems).
  published =
    (import ./reference-systems.nix {
      inherit inputs applicationCatalog;
      desktops = [ "aizome" ];
      redistributable = true;
    }).systems.aizome.config;

  packages = config: builtins.filter builtins.isAttrs config.environment.systemPackages;
  # The package's `chanoma` output: the app, its entry and the TV session.
  hasChanoma = config: lib.any (p: (p.outputName or null) == "chanoma") (packages config);
  browsers =
    config:
    builtins.filter (name: name == "google-chrome" || lib.hasPrefix "chromium" name) (
      map lib.getName (packages config)
    );
  bluetooth = config: config.hardware.bluetooth.settings.General or { };
  bluetoothBr = config: config.hardware.bluetooth.settings.BR or { };
  bluetoothLe = config: config.hardware.bluetooth.settings.LE or { };
  bluetoothPolicy = config: config.hardware.bluetooth.settings.Policy or { };
  bluetoothInput = config: config.hardware.bluetooth.input.General or { };
  # The two cores whose licences forbid selling them, which anyone may
  # redistribute.
  unfreeCores =
    config:
    builtins.filter (
      name:
      builtins.elem name [
        "libretro-snes9x"
        "libretro-genesis-plus-gx"
      ]
    ) (map lib.getName config.programs.aizome.chanoma.cores);
  summary = config: {
    chanoma = hasChanoma config;
    browsers = browsers config;
    unfree = config.nixpkgs.config.allowUnfree;
    pairsAgain = (bluetooth config).JustWorksRepairing or null;
  };
in
# With Aizome, and with what its services and controllers need.
assert hasChanoma on;
assert browsers on == [ "google-chrome" ];
# A Bluetooth device that forgot the computer pairs again unasked. That is
# decided on purpose (desktop/aizome/docs/chanoma.md, "Decided on
# purpose"): a change that takes it out is not a fix, and fails here.
assert (bluetooth on).JustWorksRepairing == "always" && (bluetooth on).FastConnectable;
assert (bluetooth on).Experimental;
assert (bluetoothBr on).PageScanType == 1;
assert
  (bluetoothLe on).MinConnectionInterval == 7
  && (bluetoothLe on).MaxConnectionInterval == 9
  && (bluetoothLe on).ConnectionLatency == 0
  && (bluetoothLe on).ConnectionSupervisionTimeout == 200;
assert (bluetoothPolicy on).AutoEnable && !(bluetoothPolicy on ? ReconnectUUIDs);
assert (bluetoothInput on).UserspaceHID && (bluetoothInput on).IdleTimeout == 0;
assert builtins.elem "uhid" on.boot.kernelModules;
assert lib.hasInfix "options btusb enable_autosuspend=0" on.boot.extraModprobeConfig;
assert lib.hasInfix "KERNEL==\"*player*\"" on.services.udev.extraRules;
assert on.hardware.xpadneo.enable;
# The desktop entry uses the catalog's keyring wrapper. The TV keeps
# its own browser profiles and receives the raw executable by store path.
assert lib.all (p: toString p != toString on.programs.aizome.chanoma.browser) (packages on);
assert builtins.elem "CHANOMA_BROWSER=${lib.getExe on.programs.aizome.chanoma.browser}" (
  lib.splitString "\n" on.environment.etc."xdg/aizome/environment".text
);
# Nothing starts by itself, and the TV account's PIN is no way in over the
# network, wherever Settings may make that account.
assert !(on.systemd.user.services ? aizome-chanoma);
assert on.services.openssh.settings.DenyUsers == null;
assert builtins.elem "aizome-tv-kiosk" on.services.openssh.settings.DenyGroups;
# Nor are the drives of an ordinary account called tv every account's to
# read: the folder for that is made by the TV account's helper, for the
# account Settings made, and by no rule that goes by the name.
assert on.systemd.services ? aizome-tv-drives && on.systemd.paths ? aizome-tv-drives;
assert !(lib.any (lib.hasInfix "/run/media/tv") on.systemd.tmpfiles.rules);
assert !(off.systemd.services ? aizome-tv-drives) && !(off.systemd.paths ? aizome-tv-drives);
# Scoped controller-only system updates from Chanoma: granted only to the
# zero-argument Chanoma update action (never full Yukimi), and removed when
# Chanoma or allowSystemUpdates is disabled.
assert lib.hasInfix "org.aizome.Chanoma.update-system" on.security.polkit.extraConfig;
assert !(lib.hasInfix "io.github.bitemyapp.Yukimi.change-system" on.security.polkit.extraConfig);
assert !(lib.hasInfix "org.aizome.Chanoma.update-system" off.security.polkit.extraConfig);
assert !(lib.hasInfix "org.aizome.Chanoma.update-system" noUpdates.security.polkit.extraConfig);
# Where unfree packages are refused it still comes, without the browser
# and those two cores.
assert hasChanoma free;
assert free.programs.aizome.chanoma.browser == null && browsers free == [ ];
assert unfreeCores free == [ ];
assert
  unfreeCores on == [
    "libretro-snes9x"
    "libretro-genesis-plus-gx"
  ];
# Left out, all of it goes.
assert !hasChanoma off && browsers off == [ ];
assert !(bluetooth off ? JustWorksRepairing) && !(bluetooth off ? FastConnectable);
assert
  !(bluetooth off ? Experimental)
  && (bluetoothBr off) == { }
  && (bluetoothLe off) == { }
  && (bluetoothPolicy off) == { }
  && (bluetoothInput off) == { };
assert !(builtins.elem "uhid" off.boot.kernelModules);
assert !(lib.hasInfix "options btusb enable_autosuspend=0" off.boot.extraModprobeConfig);
assert !(lib.hasInfix "KERNEL==\"*player*\"" off.services.udev.extraRules);
assert !off.hardware.xpadneo.enable;
assert off.services.openssh.settings.DenyUsers == null;
assert builtins.elem "aizome-tv-kiosk" off.services.openssh.settings.DenyGroups;
# The live media and the installed system it carries are as the module
# alone is.
assert installer.config.nixpkgs.config.allowUnfree && media.nixpkgs.config.allowUnfree;
assert hasChanoma installer.config && browsers installer.config == [ "google-chrome" ];
assert hasChanoma media && browsers media == [ "google-chrome" ];
assert (bluetooth media).JustWorksRepairing == "always" && (bluetooth media).FastConnectable;
assert media.hardware.xpadneo.enable;
# The published system allows only redistributable unfree packages:
# Chanoma with both cores, which no other cache has, and no Chrome.
assert !published.nixpkgs.config.allowUnfree;
assert hasChanoma published;
assert published.programs.aizome.chanoma.browser == null && browsers published == [ ];
assert unfreeCores published == unfreeCores on;
pkgs.writeText "aizome-chanoma-defaults.json" (
  builtins.toJSON {
    alone = summary on;
    free = summary free;
    live = summary installer.config;
    media = summary media;
    published = summary published;
  }
)
