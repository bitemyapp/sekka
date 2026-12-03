# Regression check for Discord startup across both Sekka installation paths:
# the Genkan/Yukimi application catalog (`calamares.applications`) and
# standalone `pkgs.discord` (through `nixosModules.default` -> `modules/discord-fix.nix`).
#
# Launches the real packaged binaries inside a disposable NixOS VM (real
# bubblewrap FHS environment, X11 display, D-Bus, and Sekka's patched GNOME
# Keyring with verified `org.freedesktop.secrets` ownership) so a future
# Discord or Nixpkgs update that breaks module resolution fails CI before
# nightly publication.
{
  pkgs,
  inputs,
  applicationCatalog,
  installedUnfreePkgs,
}:
let
  inherit (pkgs) lib;
  unpatchedDiscord = applicationCatalog.specialArgs.applicationPkgs.discord;
  unpatchedUnwrapped = unpatchedDiscord.unwrappedDiscord or unpatchedDiscord;
  installedStandaloneDiscord = installedUnfreePkgs.discord;
  installedStandaloneUnwrapped =
    installedStandaloneDiscord.unwrappedDiscord or installedStandaloneDiscord;
  presentChannels = builtins.filter (name: installedUnfreePkgs ? ${name}) [
    "discord"
    "discord-ptb"
    "discord-canary"
    "discord-development"
  ];
  # Verify every present Discord channel wraps its own unwrapped package (not
  # stable's) and carries `localModulesRoot`.
  overlaidChannelsValid = builtins.all (
    name:
    let
      p = installedUnfreePkgs.${name};
      u = p.unwrappedDiscord or p;
    in
    lib.isDerivation p
    && (u.pname or null) == "${name}-unwrapped"
    && (u.version or null) == (p.version or null)
    && lib.hasInfix "localModulesRoot" (u.postInstall or "")
  ) presentChannels;
in
assert presentChannels != [ ];
assert overlaidChannelsValid;
pkgs.testers.runNixOSTest {
  name = "sekka-discord-startup";
  globalTimeout = 900;
  node.pkgsReadOnly = false;
  node.specialArgs = applicationCatalog.specialArgs;
  nodes.machine =
    { config, pkgs, ... }:
    let
      catalogPkg = pkgs.lib.findFirst (
        p: pkgs.lib.isDerivation p && pkgs.lib.getName p == "discord"
      ) (throw "discord missing from calamares.applications") config.environment.systemPackages;
    in
    {
      imports = [
        inputs.calamares.nixosModules.applications
        ../modules/discord-fix.nix
        ./vm-keyring.nix
      ];
      calamares = {
        applications = [ "discord" ];
        installUser = "alice";
      };
      nixpkgs.config.allowUnfree = true;
      users.users.alice = {
        isNormalUser = true;
        uid = 1000;
        password = "test-only";
        extraGroups = [ "video" ];
      };
      hardware.graphics.enable = true;
      environment.systemPackages = [
        pkgs.xvfb-run
      ];
      environment.etc."sekka-discord-paths.json".text = builtins.toJSON {
        catalogDiscord = "/run/current-system/sw/bin/discord";
        catalogPackage = "${catalogPkg}";
        standaloneDiscord = "${installedStandaloneDiscord}/bin/discord";
        standaloneUnwrapped = "${installedStandaloneUnwrapped}";
        nodeStandaloneUnwrapped = "${pkgs.discord.unwrappedDiscord or pkgs.discord}";
        unpatchedDiscord = "${unpatchedDiscord}/bin/discord";
        unpatchedUnwrapped = "${unpatchedUnwrapped}";
      };
      virtualisation = {
        memorySize = 4096;
        cores = 2;
        qemu.options = [
          "-vga none"
          "-device virtio-gpu-pci,xres=1280,yres=800"
        ];
      };
    };
  testScript = ''
    import importlib.util
    import json
    import shlex

    spec = importlib.util.spec_from_file_location("vm_helpers", "${../tests/vm_helpers.py}")
    assert spec and spec.loader
    vm_helpers = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(vm_helpers)
    assert_no_coredumps = vm_helpers.assert_no_coredumps

    paths = json.loads(machine.succeed("cat /etc/sekka-discord-paths.json"))

    machine.start()
    machine.wait_for_unit("multi-user.target")

    def probe(binary, mode, name):
        home = f"/tmp/home-{name}"
        machine.succeed(
            f"rm -rf {shlex.quote(home)} && mkdir -p {shlex.quote(home)} && chown alice:users {shlex.quote(home)}"
        )
        raw = machine.succeed(
            "runuser -u alice -- python3 ${../tests/vm_helpers.py} "
            + shlex.quote(binary) + " " + shlex.quote(mode) + " " + shlex.quote(home)
        )
        return json.loads(raw)

    with subtest("installed nixosModules.default and catalog Discord ship patched build_info.json"):
        assert paths["standaloneUnwrapped"] == paths["nodeStandaloneUnwrapped"], paths
        assert paths["catalogPackage"] != paths["unpatchedDiscord"].rsplit("/bin/", 1)[0], paths
        standalone_info = json.loads(
            machine.succeed(f"cat {shlex.quote(paths['standaloneUnwrapped'])}/opt/Discord/resources/build_info.json")
        )
        assert standalone_info.get("disableUpdater") is True, standalone_info
        assert standalone_info.get("localModulesRoot", "").endswith("/opt/Discord/modules"), standalone_info
        machine.succeed(f"test -f {shlex.quote(standalone_info['localModulesRoot'])}/discord_desktop_core/core.asar")
        launcher = machine.succeed(f"cat {shlex.quote(paths['standaloneUnwrapped'])}/opt/Discord/Discord")
        assert "discord-stage-modules" not in launcher, launcher
        assert "disable-breaking-updates.py" not in launcher, launcher

    with subtest("installed catalog Discord starts and loads discord_desktop_core without fatal errors"):
        res = probe(paths["catalogDiscord"], "expect-ok", "catalog")
        print("catalog output:\n" + res["output_tail"])
        assert not res["saw_keyring_error"], res["output_tail"]
        assert not res["fatal"], res["output_tail"]
        assert not res["saw_cannot_find_module"], res["output_tail"]
        assert not res["saw_boundary_error"], res["output_tail"]
        assert res["saw_starting_updater"], res["output_tail"]
        assert res["ready"], res["output_tail"]
        assert res["exit_code"] is None, f"Discord exited early with {res['exit_code']}:\n{res['output_tail']}"
        assert_no_coredumps(machine)

    with subtest("standalone pkgs.discord from nixosModules.default also starts cleanly"):
        res = probe(paths["standaloneDiscord"], "expect-ok", "standalone")
        print("standalone output:\n" + res["output_tail"])
        assert not res["saw_keyring_error"], res["output_tail"]
        assert not res["fatal"], res["output_tail"]
        assert not res["saw_cannot_find_module"], res["output_tail"]
        assert not res["saw_boundary_error"], res["output_tail"]
        assert res["saw_starting_updater"], res["output_tail"]
        assert res["ready"], res["output_tail"]
        assert res["exit_code"] is None, f"Standalone Discord exited early with {res['exit_code']}:\n{res['output_tail']}"
        assert_no_coredumps(machine)

    with subtest("negative control: unpatched upstream Discord reproduces the failure while unfixed"):
        unpatched_info = json.loads(
            machine.succeed(f"cat {shlex.quote(paths['unpatchedUnwrapped'])}/opt/Discord/resources/build_info.json")
        )
        if not unpatched_info.get("localModulesRoot"):
            res = probe(paths["unpatchedDiscord"], "expect-fail", "unpatched")
            print("unpatched output:\n" + res["output_tail"])
            assert not res["saw_keyring_error"], res["output_tail"]
            assert res["saw_missing_core"], res["output_tail"]
        else:
            print("upstream Nixpkgs already sets localModulesRoot; skipping unpatched failure control")
  '';
}
