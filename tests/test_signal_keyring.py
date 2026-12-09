"""The real catalog wrapper must keep Signal on a working keyring across desktops."""

from contextlib import ExitStack
import itertools
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time


def run_mock_secret_service(locked: bool) -> int:
    import dbus
    import dbus.exceptions
    import dbus.mainloop.glib
    import dbus.service
    from gi.repository import GLib

    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    session_bus = dbus.SessionBus()
    loop = GLib.MainLoop()
    session_bus.add_signal_receiver(
        lambda *_: loop.quit(),
        signal_name="Disconnected",
        dbus_interface="org.freedesktop.DBus.Local",
    )

    class MockSecretObject(dbus.service.Object):
        def __init__(self, bus_conn, path, props):
            super().__init__(bus_conn, path)
            self._props = props

        @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
        def Get(self, interface, prop):
            try:
                return self._props[(str(interface), str(prop))]
            except KeyError as exc:
                raise dbus.exceptions.DBusException(
                    f"Unknown property {interface}.{prop}",
                    name="org.freedesktop.DBus.Error.InvalidArgs",
                ) from exc

    _service_obj = MockSecretObject(
        session_bus,
        "/org/freedesktop/secrets",
        {
            ("org.freedesktop.Secret.Service", "Collections"): dbus.Array(
                [dbus.ObjectPath("/org/freedesktop/secrets/collection/login")],
                signature="o",
            )
        },
    )
    _default_obj = MockSecretObject(
        session_bus,
        "/org/freedesktop/secrets/aliases/default",
        {("org.freedesktop.Secret.Collection", "Locked"): dbus.Boolean(locked)},
    )
    _bus_name = dbus.service.BusName("org.freedesktop.secrets", session_bus)
    loop.run()
    return 0


if len(sys.argv) >= 3 and sys.argv[1] == "--mock-secret-service":
    raise SystemExit(run_mock_secret_service(sys.argv[2] == "locked"))

wrapped, original = map(Path, sys.argv[1:])
executable = wrapped / "bin/signal-desktop"
dbus_test_tool = shutil.which("dbus-test-tool")
assert dbus_test_tool, "dbus-test-tool not found on PATH"
false_bin = shutil.which("false") or "/bin/false"
self_script = Path(__file__).resolve()
keyrings = [
    "org.freedesktop.secrets",
    "org.kde.kwalletd",
    "org.kde.kwalletd5",
    "org.kde.kwalletd6",
]
buses = itertools.count()

# The buses stop before their directory is removed, also when a check fails.
with tempfile.TemporaryDirectory() as directory, ExitStack() as cleanup:
    root = Path(directory)

    def start(*command, **options):
        process = subprocess.Popen(command, **options)
        cleanup.callback(process.wait)
        cleanup.callback(process.terminate)
        return process

    def bus(*activatable, broken=(), secrets_mode="unlocked"):
        """A private session bus with working (and optional failing) activatable services."""
        services = root / f"bus-{next(buses)}"
        services.mkdir()
        for name in activatable:
            if name == "org.freedesktop.secrets" and secrets_mode in ("unlocked", "locked"):
                exec_cmd = f"{sys.executable} {self_script} --mock-secret-service {secrets_mode}"
            else:
                exec_cmd = f"{dbus_test_tool} echo --session --name={name}"
            (services / f"{name}.service").write_text(
                f"[D-BUS Service]\nName={name}\nExec={exec_cmd}\n"
            )
        for name in broken:
            (services / f"{name}.service").write_text(
                f"[D-BUS Service]\nName={name}\nExec={false_bin}\n"
            )
        (services / "bus.conf").write_text(
            f"""<busconfig>
  <type>session</type>
  <listen>unix:path={services}/socket</listen>
  <servicedir>{services}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""
        )
        daemon = start(
            "dbus-daemon",
            "--nofork",
            "--print-address",
            f"--config-file={services}/bus.conf",
            stdout=subprocess.PIPE,
            text=True,
        )
        return daemon.stdout.readline().strip()

    def hung_bus():
        """A Unix socket that accepts connections and never responds."""
        sock_path = root / f"hung-{next(buses)}.sock"
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(sock_path))
        srv.listen(4)
        held = []
        stop_event = threading.Event()

        def accept_loop():
            srv.settimeout(0.2)
            while not stop_event.is_set():
                try:
                    conn, _ = srv.accept()
                    held.append(conn)
                except socket.timeout:
                    continue
                except OSError:
                    break

        t = threading.Thread(target=accept_loop, daemon=True)
        t.start()

        def close_all():
            stop_event.set()
            srv.close()
            for conn in held:
                try:
                    conn.close()
                except OSError:
                    pass
            t.join(timeout=2)

        cleanup.callback(close_all)
        return f"unix:path={sock_path}"

    config_home = root / "configuration with spaces"
    profile = config_home / "Signal"
    profile.mkdir(parents=True)
    config = profile / "config.json"
    # A launcher must never modify either this database or the key metadata.
    database = profile / "sql/db.sqlite"
    database.parent.mkdir()
    database.write_bytes(b"encrypted database fixture")
    env = dict(
        os.environ,
        HOME=str(root),
        XDG_CONFIG_HOME=str(config_home),
        DBUS_SESSION_BUS_ADDRESS=bus(*keyrings),
    )
    env.pop("NODE_CONFIG", None)
    env.pop("XDG_RUNTIME_DIR", None)

    def run(*args, desktop="Aizome", path=executable, extra_env=None):
        before = config.read_bytes() if config.exists() else None
        result = subprocess.run(
            [str(path), *args],
            env=dict(env, XDG_CURRENT_DESKTOP=desktop, **(extra_env or {})),
            check=True,
            text=True,
            capture_output=True,
        )
        assert (config.read_bytes() if config.exists() else None) == before
        assert database.read_bytes() == b"encrypted database fixture"
        return json.loads(result.stdout)

    def run_fail(*args, desktop="Aizome", path=executable, extra_env=None):
        before = config.read_bytes() if config.exists() else None
        result = subprocess.run(
            [str(path), *args],
            env=dict(env, XDG_CURRENT_DESKTOP=desktop, **(extra_env or {})),
            check=False,
            text=True,
            capture_output=True,
        )
        assert result.returncode != 0, f"expected failure, got stdout={result.stdout!r}"
        assert result.stdout == "", f"wrapper launched Signal on failure: {result.stdout!r}"
        assert "org.freedesktop.secrets" in result.stderr, result.stderr
        assert (config.read_bytes() if config.exists() else None) == before
        assert database.read_bytes() == b"encrypted database fixture"
        return result

    # Negative control: the old unwrapped package supplies no keyring in Aizome.
    assert run(path=original / "bin/signal-desktop") == []
    # Fresh profiles use GNOME Keyring in every desktop, Plasma included.
    for desktop in ["Aizome", "KDE", "GNOME", "Hyprland", "Tatami:Hyprland"]:
        assert run(desktop=desktop) == ["--password-store=gnome-libsecret"]

    # Existing profiles keep their recorded backend across desktops when reachable.
    for backend, flag in [
        ("kwallet6", "kwallet6"),
        ("kwallet5", "kwallet5"),
        ("kwallet", "kwallet"),
        ("gnome_libsecret", "gnome-libsecret"),
        ("basic_text", "basic"),
    ]:
        config.write_text(
            json.dumps({"safeStorageBackend": backend, "encryptedKey": "fixture"})
        )
        for desktop in ["Aizome", "KDE", "GNOME", "Hyprland", "Tatami:Hyprland"]:
            assert run(
                "--use-tray-icon",
                "sgnl://test?one=two&three=four",
                desktop=desktop,
            ) == [
                f"--password-store={flag}",
                "--use-tray-icon",
                "sgnl://test?one=two&three=four",
            ]

    # A recorded keyring the session cannot reach (e.g. kwallet6 after Plasma is
    # removed, or a broken .service file whose activation fails): never force
    # --password-store, which makes Electron report the backend as selected and
    # triggers Signal's generic "Delete and Restart" error instead of its
    # non-destructive backend-mismatch message.
    bare = {"DBUS_SESSION_BUS_ADDRESS": bus()}
    absent = {"DBUS_SESSION_BUS_ADDRESS": f"unix:path={root}/no-bus"}
    broken_bus = {"DBUS_SESSION_BUS_ADDRESS": bus(broken=keyrings)}
    for backend in ["kwallet6", "kwallet5", "kwallet", "gnome_libsecret"]:
        config.write_text(
            json.dumps({"safeStorageBackend": backend, "encryptedKey": "fixture"})
        )
        assert run("sgnl://test", extra_env=bare) == ["sgnl://test"]
        assert run(extra_env=absent) == []
        assert run(extra_env=broken_bus) == []
    config.write_text(
        json.dumps({"safeStorageBackend": "basic_text", "encryptedKey": "fixture"})
    )
    assert run(extra_env=bare) == ["--password-store=basic"]

    # Fresh launches fail closed with a retryable error when Secret Service is
    # unavailable, broken, a non-Secret-Service Peer.Ping stub, locked, or timed
    # out, so Signal cannot silently write a plaintext database key to config.json.
    stub_secrets = {"DBUS_SESSION_BUS_ADDRESS": bus("org.freedesktop.secrets", secrets_mode="stub")}
    locked_secrets = {"DBUS_SESSION_BUS_ADDRESS": bus("org.freedesktop.secrets", secrets_mode="locked")}
    config.write_text(
        json.dumps({"safeStorageBackend": "gnome_libsecret", "encryptedKey": "fixture"})
    )
    assert run(extra_env=stub_secrets) == []
    assert run(extra_env=locked_secrets) == ["--password-store=gnome-libsecret"]

    config.unlink()
    run_fail(extra_env=bare)
    run_fail(extra_env=absent)
    run_fail(extra_env=broken_bus)
    run_fail(extra_env=stub_secrets)
    run_fail(extra_env=locked_secrets)

    # A hung session bus must time out promptly rather than wedging startup,
    # both for a fresh profile (fail closed) and for a recorded profile (unset).
    hung = {"DBUS_SESSION_BUS_ADDRESS": hung_bus()}
    t0 = time.monotonic()
    run_fail(extra_env=hung)
    elapsed = time.monotonic() - t0
    assert elapsed < 8.0, f"fresh launcher stalled for {elapsed:.2f}s on a hung bus"

    config.write_text(
        json.dumps({"safeStorageBackend": "kwallet6", "encryptedKey": "fixture"})
    )
    t0 = time.monotonic()
    assert run(extra_env=hung) == []
    elapsed = time.monotonic() - t0
    assert elapsed < 8.0, f"recorded launcher stalled for {elapsed:.2f}s on a hung bus"

    # A running keyring that is wedged (stopped, never replies) must NOT be forced.
    wedged = {"DBUS_SESSION_BUS_ADDRESS": bus()}
    wedged_proc = subprocess.Popen(
        [dbus_test_tool, "echo", "--session", "--name=org.kde.kwalletd6"],
        env=dict(env, **wedged),
    )
    cleanup.callback(wedged_proc.wait)
    cleanup.callback(wedged_proc.kill)
    for _ in range(100):
        probe = subprocess.run(
            [
                "dbus-send",
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus.NameHasOwner",
                "string:org.kde.kwalletd6",
            ],
            env=dict(env, **wedged),
            text=True,
            capture_output=True,
        )
        if probe.returncode == 0 and "boolean true" in probe.stdout:
            break
        time.sleep(0.05)
    else:
        raise AssertionError("wedged kwalletd6 did not claim bus name")
    wedged_proc.send_signal(signal.SIGSTOP)
    t0 = time.monotonic()
    assert run(extra_env=wedged) == []
    elapsed = time.monotonic() - t0
    assert elapsed < 8.0, f"launcher stalled for {elapsed:.2f}s on wedged keyring"

    # A keyring that is running and responsive without a .service file counts as reachable.
    start(
        dbus_test_tool,
        "echo",
        "--session",
        "--name=org.kde.kwalletd6",
        env=dict(env, **bare),
    )
    for _ in range(100):
        if run(extra_env=bare) == ["--password-store=kwallet6"]:
            break
        time.sleep(0.1)
    else:
        raise AssertionError("a running kwalletd6 was not found")

    # Explicit --password-store (and single-dash -password-store) always wins.
    for args in [
        ["--password-store=gnome-libsecret", "sgnl://test"],
        ["-password-store=gnome-libsecret", "sgnl://test"],
        ["--password-store", "kwallet6"],
    ]:
        assert run(*args) == args

    # Electron's --user-data-dir=PATH / -user-data-dir=PATH selects that profile;
    # space-separated --user-data-dir PATH leaves it default, and a trailing
    # empty --user-data-dir= resets back to default (matching Chromium).
    # Inherited NODE_CONFIG is cleared by packaged Signal and must not disable
    # keyring selection.
    alternate = root / "other profile"
    alternate.mkdir()
    alternate_config = alternate / "config.json"
    alternate_config.write_text('{"safeStorageBackend":"gnome_libsecret"}')
    assert run(f"--user-data-dir={alternate}") == [
        "--password-store=gnome-libsecret",
        f"--user-data-dir={alternate}",
    ]
    assert run(f"-user-data-dir={alternate}") == [
        "--password-store=gnome-libsecret",
        f"-user-data-dir={alternate}",
    ]
    assert run(f"--user-data-dir={alternate}", "--user-data-dir=") == [
        "--password-store=kwallet6",
        f"--user-data-dir={alternate}",
        "--user-data-dir=",
    ]
    assert run("--user-data-dir", str(alternate)) == [
        "--password-store=kwallet6",
        "--user-data-dir",
        str(alternate),
    ]
    assert run("--user-data-dir=") == [
        "--password-store=kwallet6",
        "--user-data-dir=",
    ]
    assert run(extra_env={"NODE_CONFIG": "{}"}) == ["--password-store=kwallet6"]
    assert run(extra_env={"NODE_CONFIG": '{"storageProfile":"test"}'}) == [
        "--password-store=kwallet6"
    ]

    # The desktop entry must execute our wrapper, including store-qualified Exec.
    entry = (wrapped / "share/applications/signal.desktop").read_text()
    entry_executable = shlex.split(
        next(line[5:] for line in entry.splitlines() if line.startswith("Exec="))
    )[0]
    assert entry_executable == str(executable)
    assert run(path=entry_executable) == ["--password-store=kwallet6"]

    # Unknown, malformed, or encrypted-without-backend metadata stays untouched.
    for content in [
        '{"encryptedKey":"fixture"}',
        '{"safeStorageBackend":"future_backend"}',
        '{"safeStorageBackend":["kwallet6"]}',
        '{"safeStorageBackend":null}',
        '{"safeStorageBackend":"$(touch SHOULD_NOT_EXIST)"}',
        "{broken",
        "[]",
        "null",
    ]:
        config.write_text(content)
        assert run() == []
    config.write_text('{"key":"legacy plaintext fixture"}')
    assert run() == ["--password-store=gnome-libsecret"]
    config.unlink()
    assert run(extra_env={"XDG_CONFIG_HOME": ""}) == ["--password-store=gnome-libsecret"]

print("Signal keeps its recorded backend across desktops; new profiles use the keyring.")
