# Regression check for Signal Desktop startup and keyring persistence across
# desktops inside a disposable NixOS VM (real Signal binary, X11 display,
# D-Bus, and Sekka's patched GNOME Keyring with verified `org.freedesktop.secrets`
# ownership — and no KWallet daemon installed).
{
  pkgs,
  inputs,
  applicationCatalog,
}:
let
  unwrappedSignal = applicationCatalog.specialArgs.applicationPkgs.signal-desktop;
in
pkgs.testers.runNixOSTest {
  name = "sekka-signal-startup";
  nodeDefaults = ./vm-explicit-display.nix;
  globalTimeout = 900;
  node.pkgsReadOnly = false;
  node.specialArgs = applicationCatalog.specialArgs;
  nodes.machine =
    { config, pkgs, ... }:
    let
      catalogPkg = pkgs.lib.findFirst (
        p: pkgs.lib.isDerivation p && pkgs.lib.getName p == "signal-desktop"
      ) (throw "signal-desktop missing from calamares.applications") config.environment.systemPackages;
    in
    {
      imports = [
        inputs.calamares.nixosModules.applications
        ./vm-keyring.nix
      ];
      calamares = {
        applications = [ "signal" ];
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
      environment.etc."sekka-signal-paths.json".text = builtins.toJSON {
        catalogSignal = "/run/current-system/sw/bin/signal-desktop";
        catalogPackage = "${catalogPkg}";
        unwrappedSignal = "${unwrappedSignal}/bin/signal-desktop";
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

    paths = json.loads(machine.succeed("cat /etc/sekka-signal-paths.json"))

    machine.start()
    machine.wait_for_unit("multi-user.target")

    def reset_home(name):
        home = f"/tmp/home-{name}"
        machine.succeed(
            f"rm -rf {shlex.quote(home)} && mkdir -p {shlex.quote(home)} && chown alice:users {shlex.quote(home)}"
        )
        return home

    def probe(binary, mode, home, desktop):
        raw = machine.succeed(
            "runuser -u alice -- python3 ${../tests/signal_startup_probe.py} "
            + shlex.quote("${../tests/vm_helpers.py}") + " "
            + shlex.quote(binary) + " "
            + shlex.quote(mode) + " "
            + shlex.quote(home) + " "
            + shlex.quote(desktop)
        )
        return json.loads(raw)

    with subtest("catalog Signal wraps signal-desktop and VM has no KWallet daemon"):
        assert paths["catalogPackage"] != paths["unwrappedSignal"].rsplit("/bin/", 1)[0], paths
        status, _ = machine.execute(
            "ls /run/current-system/sw/share/dbus-1/services/*kwallet* 2>/dev/null"
        )
        assert status != 0, "Unexpected kwallet D-Bus service on non-Plasma system"

    with subtest("fresh Signal launch in Aizome uses gnome_libsecret and initializes SQLCipher"):
        home = reset_home("aizome-fresh")
        res = probe(paths["catalogSignal"], "expect-ok", home, "Aizome")
        print("fresh Aizome output:\n" + res["output_tail"])
        print("fresh Aizome main.log:\n" + res["main_log_tail"])
        assert not res["saw_keyring_error"], res
        assert not res["fatal"], res
        assert res["ready"], res
        assert res["db_exists"], res
        meta = res["config_meta"]
        assert meta.get("safeStorageBackend") == "gnome_libsecret", meta
        assert meta.get("has_encryptedKey") is True, meta
        assert meta.get("encryptedKey_prefix") == "v11", meta
        assert_no_coredumps(machine)

    with subtest("same Signal profile reopens cleanly across desktop changes (KDE and Tatami)"):
        for desktop in ("KDE", "Tatami:Hyprland", "Aizome"):
            res = probe(paths["catalogSignal"], "expect-ok", home, desktop)
            print(f"reopen in {desktop} main.log:\n" + res["main_log_tail"])
            assert not res["saw_keyring_error"], (desktop, res)
            assert not res["fatal"], (desktop, res)
            assert res["ready"], (desktop, res)
            assert res["saw_decrypting_key"], (desktop, res)
            assert res["config_meta"].get("safeStorageBackend") == "gnome_libsecret", (desktop, res)
            assert_no_coredumps(machine)

    with subtest("negative control: unwrapped Signal in Aizome falls back to a plaintext DB key"):
        basic_home = reset_home("unwrapped-aizome")
        res = probe(paths["unwrappedSignal"], "expect-ok", basic_home, "Aizome")
        print("unwrapped Aizome main.log:\n" + res["main_log_tail"])
        assert not res["saw_keyring_error"], res
        assert not res["fatal"], res
        assert res["ready"], res
        meta = res["config_meta"]
        assert meta.get("safeStorageBackend") is None, meta
        assert meta.get("has_encryptedKey") is False, meta
        assert meta.get("has_plaintext_key") is True, meta
        assert_no_coredumps(machine)

    with subtest("wrapped Signal cleanly migrates an existing Aizome plaintext-key profile to gnome_libsecret"):
        res = probe(paths["catalogSignal"], "expect-ok", basic_home, "Aizome")
        print("wrapped plaintext reopen main.log:\n" + res["main_log_tail"])
        assert not res["saw_keyring_error"], res
        assert not res["fatal"], res
        assert res["ready"], res
        meta = res["config_meta"]
        assert meta.get("safeStorageBackend") == "gnome_libsecret", meta
        assert meta.get("has_encryptedKey") is True, meta
        assert meta.get("encryptedKey_prefix") == "v11", meta
        assert meta.get("has_plaintext_key") is False, meta
        assert_no_coredumps(machine)

    with subtest("unreachable kwallet6 profile avoids destructive decrypt error"):
        kw_home = reset_home("unreachable-kwallet6")
        machine.succeed(
            f"cp -a {shlex.quote(home)}/.config {shlex.quote(kw_home)}/.config "
            f"&& chown -R alice:users {shlex.quote(kw_home)}/.config"
        )
        # Mutate only the copied fixture profile to simulate a Plasma-created kwallet6
        # profile on a system where Plasma/kwalletd6 is no longer installed.
        machine.succeed(
            "runuser -u alice -- python3 -c "
            + shlex.quote(
                "import json, pathlib; "
                f"p = pathlib.Path({kw_home!r}) / '.config/Signal/config.json'; "
                "d = json.loads(p.read_text()); "
                "d['safeStorageBackend'] = 'kwallet6'; "
                "p.write_text(json.dumps(d))"
            )
        )
        res = probe(paths["catalogSignal"], "expect-backend-mismatch", kw_home, "Aizome")
        print("unreachable kwallet6 output:\n" + res["output_tail"])
        assert not res["saw_keyring_error"], res
        assert not res["saw_cant_decrypt"], res
        assert res["saw_backend_mismatch"], res
        assert_no_coredumps(machine)
  '';
}
