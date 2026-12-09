"""Shared helpers for Sekka NixOS VM startup and GUI checks.

Centralizes fragile VM-test plumbing so individual checks cannot re-introduce:
- `coredumpctl list <comm>` matching failures on process names > 15 bytes
  (Linux TASK_COMM_LEN truncation);
- ignoring `gnome-keyring-daemon --unlock` exit status or failing to verify
  `org.freedesktop.secrets` ownership on the session bus;
- asserting substrings against a truncated log tail instead of the full stream;
- overly tight cold-start readiness deadlines under loaded CI builders.
"""
from __future__ import annotations

import json
import os
import pty
import select
import shlex
import signal
import subprocess
import time
from typing import Callable


DEFAULT_READINESS_TIMEOUT_S = 120.0
DEFAULT_TAIL_CHARS = 8000


def assert_no_coredumps(machine) -> None:
    """Fail if any process in the disposable VM dumped core."""
    status, output = machine.execute("coredumpctl --no-pager --no-legend list 2>/dev/null")
    # coredumpctl exits 1 with empty output when no coredumps exist.
    lines = [line for line in output.splitlines() if line.strip()]
    assert status != 0 and not lines, f"Unexpected coredumps in VM:\n{output}"


def keyring_session_shell_command(password: str = "test-only") -> str:
    """Return a POSIX sh snippet that unlocks gnome-keyring and verifies bus ownership."""
    pw_literal = shlex.quote(password + "\n")
    return (
        "set -e; "
        f"eval \"$(printf %s {pw_literal} | gnome-keyring-daemon --daemonize --unlock --components=secrets)\"; "
        "export GNOME_KEYRING_CONTROL; "
        "owned=0; "
        "for _i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30; do "
        "  owner=$(dbus-send --session --print-reply --dest=org.freedesktop.DBus "
        "    /org/freedesktop/DBus org.freedesktop.DBus.NameHasOwner "
        "    string:org.freedesktop.secrets); "
        '  case "$owner" in *"boolean true"*) owned=1; break ;; esac; '
        "  sleep 0.1; "
        "done; "
        'if [ "$owned" != 1 ]; then '
        '  echo "SEKKA_KEYRING_ERROR: org.freedesktop.secrets not owned: $owner" >&2; exit 97; '
        "fi; "
        'exec "$@"'
    )


def run_logged_probe(
    cmd: list[str],
    *,
    env: dict[str, str],
    ready_predicate: Callable[[str], bool],
    fatal_predicate: Callable[[str], bool],
    expect_fail: bool = False,
    timeout_s: float = DEFAULT_READINESS_TIMEOUT_S,
    grace_s: float = 3.0,
    tail_chars: int = DEFAULT_TAIL_CHARS,
) -> dict[str, object]:
    """Launch `cmd` on a PTY, evaluate predicates on the full stream, return JSON-safe summary."""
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

    chunks: list[str] = []
    deadline = time.monotonic() + timeout_s
    ready = False
    fatal = False
    try:
        while time.monotonic() < deadline:
            readable, _, _ = select.select([master], [], [], 0.25)
            if readable:
                try:
                    data = os.read(master, 65536)
                except OSError:
                    data = b""
                if not data:
                    break
                chunks.append(data.decode("utf-8", errors="replace"))
            full = "".join(chunks)
            if fatal_predicate(full):
                fatal = True
                if expect_fail:
                    break
            if ready_predicate(full):
                ready = True
                grace = time.monotonic() + grace_s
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

    full = "".join(chunks)
    return {
        "exit_code": exit_code,
        "ready": ready,
        "fatal": fatal or fatal_predicate(full),
        "full_len": len(full),
        "output_tail": full[-tail_chars:],
        "full_text": full,
    }


def main_discord_probe(argv: list[str]) -> int:
    """CLI entrypoint run inside the VM for Discord startup checks."""
    binary, mode, home = argv[1], argv[2], argv[3]
    runtime_dir = os.path.join(home, ".run")
    os.makedirs(runtime_dir, mode=0o700, exist_ok=True)
    os.chmod(runtime_dir, 0o700)
    env = os.environ.copy()
    env.update(
        {
            "HOME": home,
            "XDG_CONFIG_HOME": os.path.join(home, ".config"),
            "XDG_CACHE_HOME": os.path.join(home, ".cache"),
            "XDG_DATA_HOME": os.path.join(home, ".local", "share"),
            "XDG_RUNTIME_DIR": runtime_dir,
            "XDG_CURRENT_DESKTOP": "aizome",
            "LIBGL_ALWAYS_SOFTWARE": "1",
        }
    )
    cmd = [
        "dbus-run-session",
        "--",
        "xvfb-run",
        "-a",
        "-s",
        "-screen 0 1280x800x24",
        "sh",
        "-c",
        keyring_session_shell_command(),
        "sh",
        binary,
    ]
    renderer_log = os.path.join(home, ".config", "discord", "logs", "renderer_js.log")
    expect_fail = mode == "expect-fail"
    res = run_logged_probe(
        cmd,
        env=env,
        ready_predicate=lambda text: "Starting updater." in text
        and (
            "[WebContents]" in text
            or "discordapp.com/app" in text
            or "discord.com/app" in text
            or "Optional module ./ElectronTestRpc" in text
            or os.path.exists(renderer_log)
        ),
        fatal_predicate=lambda text: "fatal: Error:" in text
        or "Cannot find module 'discord_desktop_core'" in text
        or "SEKKA_KEYRING_ERROR:" in text,
        expect_fail=expect_fail,
        timeout_s=20.0 if expect_fail else DEFAULT_READINESS_TIMEOUT_S,
    )
    full = str(res.pop("full_text"))
    res["saw_starting_updater"] = "Starting updater." in full
    res["saw_cannot_find_module"] = "Cannot find module" in full
    res["saw_missing_core"] = "Cannot find module 'discord_desktop_core'" in full
    res["saw_boundary_error"] = "resolved outside the native module directories" in full
    res["saw_keyring_error"] = "SEKKA_KEYRING_ERROR:" in full
    print(json.dumps(res))
    return 0


if __name__ == "__main__":
    import sys

    raise SystemExit(main_discord_probe(sys.argv))
