# Starting Aizome when its person already has another login open, in a
# disposable VM. Alice logs in over SSH first: to logind a session without a
# seat, as a serial console's is. Then her Aizome session starts each way it
# can: greetd logging her in by itself, her password at the login screen, and
# `aizome-session` typed at a text console.
#
# The compositor runs in her systemd user manager, outside every login
# session, so it has to be told which login it belongs to. Left to look,
# its seat library takes the one logind calls her "display" session: the
# first of her logins of the best kind, here the one over SSH, which has no
# seat to give. The desktop then never reaches the screen.
#
# Each way is tried even after another failed, so one run says which work.
#
#     nix build .#aizome-checks.prior-login -L
{ pkgs, self }:
pkgs.testers.runNixOSTest {
  name = "aizome-prior-login";
  globalTimeout = 1200;

  nodes.machine =
    { lib, pkgs, ... }:
    {
      imports = [ self.nixosModules.default ];
      programs.aizome.enable = true;
      programs.aizome.greeter.enable = true;
      services.displayManager.defaultSession = "aizome";
      # greetd's initial session: Alice, logged in by itself.
      services.displayManager.autoLogin = {
        enable = true;
        user = "alice";
      };
      # The machine comes up without its display manager (graphical.target
      # wants it), so greetd, and with it Alice's desktop, starts when the
      # test says: after her other login.
      systemd.defaultUnit = lib.mkForce "multi-user.target";

      services.openssh.enable = true;
      users.users.alice = {
        isNormalUser = true;
        description = "Alice Kimura";
        password = "alices-password";
        uid = 1000;
        extraGroups = [ "wheel" ];
      };

      # What the greeter shows, as files the test reads (the kit writes
      # them where AIZOME_KIT_INSPECT says), and what Alice's shell shows:
      # its password dialog.
      services.greetd.settings.default_session.command =
        lib.mkForce "env AIZOME_KIT_INSPECT=/run/greeter-inspect ${
          self.packages.${pkgs.stdenv.hostPlatform.system}.aizome
        }/bin/aizome-greeter";
      systemd.tmpfiles.rules = [ "d /run/greeter-inspect 0755 greeter greeter -" ];
      systemd.user.settings.Manager.DefaultEnvironment =
        "AIZOME_KIT_INSPECT=/run/user/1000/desktop-inspect";
      systemd.user.tmpfiles.rules = [ "d %t/desktop-inspect 0700 - - -" ];

      virtualisation = {
        memorySize = 4096;
        cores = 4;
        qemu.options = [
          "-vga none"
          "-device virtio-gpu-pci,xres=1440,yres=900"
        ];
      };
    };

  testScript = builtins.readFile ./vm-prior-login-test.py;
}
