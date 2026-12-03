# Regression check for Discord startup across both Sekka installation paths:
# the Genkan/Yukimi application catalog (`calamares.applications`) and
# standalone `pkgs.discord` (through `nixosModules.default` -> `modules/discord-fix.nix`).
#
# Launches the real packaged binaries inside a disposable NixOS VM (real
# bubblewrap FHS environment, X11 display, D-Bus and GNOME Keyring) so a future
# Discord or Nixpkgs update that breaks module resolution fails CI before
# nightly publication.
{
  pkgs,
  inputs,
  applicationCatalog,
  installed,
}:
let
  unpatchedDiscord = applicationCatalog.specialArgs.applicationPkgs.discord;
  unpatchedUnwrapped = unpatchedDiscord.unwrappedDiscord or unpatchedDiscord;
  installedUnfree = installed.extendModules {
    modules = [ { nixpkgs.config.allowUnfree = true; } ];
  };
  installedStandaloneDiscord = installedUnfree.pkgs.discord;
  installedStandaloneUnwrapped =
    installedStandaloneDiscord.unwrappedDiscord or installedStandaloneDiscord;
  # Verify every Discord channel exposed by the overlay evaluates with the fix.
  overlaidChannels =
    builtins.all
      (
        name:
        let
          p = installedUnfree.pkgs.${name};
          u = p.unwrappedDiscord or p;
        in
        pkgs.lib.isDerivation p && pkgs.lib.hasInfix "localModulesRoot" (u.postInstall or "")
      )
      [
        "discord"
        "discord-ptb"
        "discord-canary"
        "discord-development"
      ];
in
assert overlaidChannels;
pkgs.testers.runNixOSTest {
  name = "sekka-discord-startup";
  globalTimeout = 600;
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
      services.gnome.gnome-keyring.enable = true;
      environment.systemPackages = [
        pkgs.xvfb-run
        pkgs.dbus
        pkgs.python3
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
    import json
    import shlex

    paths = json.loads(machine.succeed("cat /etc/sekka-discord-paths.json"))

    runner = r"""
    import json
    import os
    import pty
    import select
    import signal
    import subprocess
    import sys
    import time

    binary = sys.argv[1]
    mode = sys.argv[2]
    home = sys.argv[3]
    os.makedirs(home, exist_ok=True)
    env = os.environ.copy()
    env.update({
        "HOME": home,
        "XDG_CONFIG_HOME": os.path.join(home, ".config"),
        "XDG_CACHE_HOME": os.path.join(home, ".cache"),
        "XDG_DATA_HOME": os.path.join(home, ".local", "share"),
        "XDG_CURRENT_DESKTOP": "aizome",
        "LIBGL_ALWAYS_SOFTWARE": "1",
    })
    # Start a private D-Bus session and unlocked login keyring so
    # `--password-store=gnome-libsecret` exercises the real Secret Service path.
    cmd = [
        "dbus-run-session", "--",
        "xvfb-run", "-a", "-s", "-screen 0 1280x800x24",
        "sh", "-c",
        'printf "test-only\n" | gnome-keyring-daemon --unlock --components=secrets >/dev/null 2>&1 || true; '
        'exec "$@"',
        "sh",
        binary,
    ]
    master, slave = pty.openpty()
    proc = subprocess.Popen(
        cmd,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        start_new_session=True,
    )
    os.close(slave)

    chunks = []
    deadline = time.monotonic() + (30 if mode == "expect-ok" else 15)
    core_ready = False
    fatal_seen = False
    try:
        while time.monotonic() < deadline:
            r, _, _ = select.select([master], [], [], 0.25)
            if r:
                try:
                    data = os.read(master, 65536)
                except OSError:
                    data = b""
                if not data:
                    break
                chunks.append(data.decode("utf-8", errors="replace"))
            text = "".join(chunks)
            if "fatal: Error:" in text or "Cannot find module 'discord_desktop_core'" in text:
                fatal_seen = True
                if mode == "expect-fail":
                    break
            # After discord_desktop_core loads and runs core.startup, mainScreen
            # creates the renderer window and attempts to load the web app
            # (creating renderer_js.log and logging WebContents/mainScreen events).
            if (
                "Starting updater." in text
                and (
                    "[WebContents]" in text
                    or "discordapp.com/app" in text
                    or "discord.com/app" in text
                    or "Optional module ./ElectronTestRpc" in text
                    or os.path.exists(os.path.join(home, ".config", "discord", "logs", "renderer_js.log"))
                )
            ):
                core_ready = True
                # Give it a short grace period to catch late fatal errors.
                grace = time.monotonic() + 3.0
                while time.monotonic() < grace:
                    r2, _, _ = select.select([master], [], [], 0.2)
                    if r2:
                        try:
                            d2 = os.read(master, 65536)
                        except OSError:
                            d2 = b""
                        if not d2:
                            break
                        chunks.append(d2.decode("utf-8", errors="replace"))
                break
            if proc.poll() is not None:
                break
    finally:
        exit_code = proc.poll()
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        os.close(master)

    output = "".join(chunks)
    result = {
        "exit_code": exit_code,
        "core_ready": core_ready,
        "fatal_seen": fatal_seen,
        "output": output[-8000:],
    }
    print(json.dumps(result))
    """

    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed("cat <<'PY' > /tmp/probe-discord.py\n" + runner + "\nPY")

    def probe(binary, mode, name):
        home = f"/tmp/home-{name}"
        machine.succeed(f"rm -rf {shlex.quote(home)} && mkdir -p {shlex.quote(home)} && chown alice:users {shlex.quote(home)}")
        raw = machine.succeed(
            "runuser -u alice -- python3 /tmp/probe-discord.py "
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
        print("catalog output:\n" + res["output"])
        assert not res["fatal_seen"], res["output"]
        assert "Cannot find module" not in res["output"], res["output"]
        assert "resolved outside the native module directories" not in res["output"], res["output"]
        assert "Starting updater." in res["output"], res["output"]
        assert res["core_ready"], res["output"]
        assert res["exit_code"] is None, f"Discord exited early with {res['exit_code']}:\n{res['output']}"
        machine.succeed("test -z \"$(coredumpctl --no-pager --no-legend list .Discord-wrapped 2>/dev/null)\"")

    with subtest("standalone pkgs.discord from nixosModules.default also starts cleanly"):
        res = probe(paths["standaloneDiscord"], "expect-ok", "standalone")
        print("standalone output:\n" + res["output"])
        assert not res["fatal_seen"], res["output"]
        assert "Cannot find module" not in res["output"], res["output"]
        assert "resolved outside the native module directories" not in res["output"], res["output"]
        assert "Starting updater." in res["output"], res["output"]
        assert res["core_ready"], res["output"]
        assert res["exit_code"] is None, f"Standalone Discord exited early with {res['exit_code']}:\n{res['output']}"

    with subtest("negative control: unpatched upstream Discord reproduces the failure while unfixed"):
        unpatched_info = json.loads(
            machine.succeed(f"cat {shlex.quote(paths['unpatchedUnwrapped'])}/opt/Discord/resources/build_info.json")
        )
        if not unpatched_info.get("localModulesRoot"):
            res = probe(paths["unpatchedDiscord"], "expect-fail", "unpatched")
            print("unpatched output:\n" + res["output"])
            assert "Cannot find module 'discord_desktop_core'" in res["output"], res["output"]
        else:
            print("upstream Nixpkgs already sets localModulesRoot; skipping unpatched failure control")
  '';
}
