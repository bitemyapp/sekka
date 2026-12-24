# The boot menu's "Disable display-manager" entry (modules/live-text-console.nix),
# against Nixpkgs's greetd module and systemd: with the kernel parameter the
# entry adds, the login screen stays off and the first console gets a text
# login; without it the login screen starts and keeps that console. A sleep
# stands in for the desktop. The image's own menu and session are not run here.
{ pkgs }:
let
  machine =
    { pkgs, ... }:
    {
      imports = [ ../modules/live-text-console.nix ];
      services.greetd = {
        enable = true;
        settings.default_session.command = "${pkgs.coreutils}/bin/sleep infinity";
      };
    };
in
pkgs.testers.runNixOSTest {
  name = "sekka-live-text-console";
  nodes.desktop = machine;
  nodes.console = {
    imports = [ machine ];
    # As iso-image.nix's "Disable display-manager" submenu adds them.
    boot.kernelParams = [
      "systemd.mask=display-manager.service"
      "plymouth.enable=0"
    ];
  };
  testScript = ''
    def shown(machine, unit, name):
        return machine.succeed(f"systemctl show -p {name} --value {unit}").strip()

    start_all()

    with subtest("an ordinary boot starts the login screen, which keeps the first console"):
        desktop.wait_for_unit("graphical.target")
        desktop.wait_for_unit("greetd.service")
        assert shown(desktop, "display-manager.service", "ActiveState") == "active"
        assert shown(desktop, "getty@tty1.service", "ActiveState") == "inactive"
        assert shown(desktop, "sekka-live-text-login.service", "ConditionResult") == "no"

    with subtest("the menu entry's parameter keeps the login screen from starting"):
        console.wait_for_unit("graphical.target")
        assert shown(console, "display-manager.service", "LoadState") == "masked"
        assert shown(console, "greetd.service", "ActiveState") == "inactive"
        assert shown(console, "greetd.service", "ExecMainStartTimestampMonotonic") == "0"

    with subtest("and the first console shows a text login"):
        console.wait_for_unit("getty@tty1.service")
        console.wait_until_tty_matches("1", "login: ")
  '';
}
