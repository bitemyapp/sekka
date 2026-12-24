# Live media only: the boot menu's "Disable display-manager" entry, for a
# machine whose desktop never appears. Nixpkgs's ISO menu boots it with
# systemd.mask=display-manager.service. greetd answers to that name only as an
# alias, and graphical.target asked for greetd.service by its own name, so
# masking the alias left the desktop starting as before.
{ config, lib, ... }:
let
  # What the entry puts on the kernel command line. nix/iso-boot-menu.nix
  # fails the image's build if the menu stops saying it.
  mask = "systemd.mask=display-manager.service";
in
{
  # graphical.target asks for the login screen by the name the entry masks.
  systemd.services.greetd.wantedBy = lib.mkForce [ ];
  systemd.targets.graphical.wants = [ "display-manager.service" ];

  # greetd's module keeps the text login off the first console, which is
  # greetd's. With the desktop masked nothing else draws there and the screen
  # stays black. Starting the login from a unit of its own, instead of wanting
  # getty@tty1 from a target, keeps it out of an ordinary boot's transaction:
  # greetd conflicts with it, and a start queued beside greetd's can stop the
  # desktop (the reason Nixpkgs gives for masking autovt@tty1).
  systemd.services.sekka-live-text-login = {
    description = "Text login on the first console when the boot menu turned the desktop off";
    wantedBy = [ "multi-user.target" ];
    unitConfig.ConditionKernelCommandLine = mask;
    serviceConfig = {
      Type = "oneshot";
      ExecStart = "${config.systemd.package}/bin/systemctl start --no-block getty@tty1.service";
    };
  };
}
