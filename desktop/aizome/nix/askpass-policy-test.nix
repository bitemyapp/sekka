# Verify Aizome's NixOS module wires programs.ssh.askPassword to aizome-askpass
# by default without preventing administrator overrides or affecting systems
# where programs.aizome.enable is false.
{ pkgs, self }:
let
  eval =
    module:
    (self.inputs.nixpkgs.lib.nixosSystem {
      system = pkgs.stdenv.hostPlatform.system;
      modules = [
        self.nixosModules.default
        module
      ];
    }).config;

  enabled = eval { programs.aizome.enable = true; };
  withAskpassEnv = eval {
    programs.aizome.enable = true;
    services.xserver.enable = true;
  };
  overridden = eval {
    programs.aizome.enable = true;
    programs.ssh.enableAskPassword = true;
    programs.ssh.askPassword = "/run/current-system/sw/bin/custom-askpass";
  };
  disabled = eval { programs.aizome.enable = false; };
  expected = "${enabled.programs.aizome.package}/libexec/aizome-askpass";
in
assert enabled.programs.ssh.askPassword == expected;
assert withAskpassEnv.programs.ssh.askPassword == expected;
assert withAskpassEnv.environment.variables.SSH_ASKPASS == expected;
assert overridden.programs.ssh.askPassword == "/run/current-system/sw/bin/custom-askpass";
assert overridden.environment.variables.SSH_ASKPASS == "/run/current-system/sw/bin/custom-askpass";
assert !(pkgs.lib.hasSuffix "/libexec/aizome-askpass" disabled.programs.ssh.askPassword);
pkgs.runCommand "aizome-askpass-policy" { } "touch $out"
