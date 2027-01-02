"""Exercise the shipped launcher with isolated stand-ins for session services."""

import os
from pathlib import Path
import signal
import subprocess
import tempfile
import time
import unittest


LAUNCHER = Path(os.environ.get("AIZOME_SESSION_LAUNCHER", Path(__file__).parent / "../session/aizome-session")).resolve()

# No command can reach the host's user manager, activation bus or compositor.
SYSTEMCTL = r'''#!/bin/sh
case "$*" in
  '--user is-system-running') echo running ;;
  # Retained so the pre-fix launcher can serve as a negative control.
  '--user -q is-active aizome.service') test -f "$TEST_DIR/active" ;;
  '--user show -p ActiveState --value aizome.service')
    if test -f "$TEST_DIR/active"; then echo active
    elif test -f "$TEST_DIR/activating"; then echo activating
    else echo inactive; fi ;;
  '--user --wait start aizome.service')
    echo $$ > "$TEST_DIR/client-pid"
    touch "$TEST_DIR/start-entered"
    while test -f "$TEST_DIR/hold-start"; do sleep 0.01; done
    echo start >> "$TEST_DIR/calls"
    touch "$TEST_DIR/activating"
    while test -f "$TEST_DIR/hold-ready"; do sleep 0.01; done
    rm -f "$TEST_DIR/activating"
    touch "$TEST_DIR/active" "$TEST_DIR/ready"
    if test "${TEST_RESULT:-}" = watchdog; then
      rm -f "$TEST_DIR/active"
      exit 1
    fi
    while test -f "$TEST_DIR/active"; do sleep 0.05; done
    exit 7 ;;
  '--user show -p Result --value aizome.service') echo "${TEST_RESULT:-exit-code}" ;;
  '--user start --job-mode=replace-irreversibly aizome-shutdown.target')
    echo shutdown >> "$TEST_DIR/calls"
    touch "$TEST_DIR/cleanup-entered"
    while test -f "$TEST_DIR/hold-cleanup"; do sleep 0.01; done
    rm -f "$TEST_DIR/active" "$TEST_DIR/activating" ;;
  '--user list-units --state=failed --plain --no-legend --no-pager')
    if test -n "${TEST_FAIL_LIST_UNITS:-}"; then
      echo "Failed to list units: simulated error" >&2
      exit 1
    fi
    if test -n "${TEST_FAILED_RAW:-}"; then
      printf '%s\n' "$TEST_FAILED_RAW"
    else
      for unit in ${TEST_FAILED_UNITS:-}; do
        if test "${SYSTEMD_COLORS:-0}" = 1; then
          printf '\033[0;1;31m%s\033[0m loaded failed failed Failed unit\n' "$unit"
        else
          printf '%s loaded failed failed Failed unit\n' "$unit"
        fi
      done
    fi ;;
  '--user show --property=PartOf,BindsTo --value -- '*)
    shift 5
    unit=$1
    if test -n "${TEST_FAIL_SHOW:-}"; then
      echo "Failed to show unit $unit: simulated error" >&2
      exit 1
    fi
    case " ${TEST_SESSION_UNITS:-} " in
      *" $unit "*)
        printf 'graphical-session.target\n\naizome-session.target\n\n' ;;
      *)
        printf '\n\n' ;;
    esac ;;
  '--user reset-failed'*)
    shift 2
    if test "${1:-}" = "--"; then
      shift
    else
      # Simulate systemctl parsing leading-dash operands as options when `--`
      # is omitted, which can leave zero operands and reset every unit.
      while test "$#" -gt 0; do
        case "$1" in
          -*) shift ;;
          *) break ;;
        esac
      done
    fi
    rc=0
    for unit in "$@"; do
      case " ${TEST_UNLOADED_UNITS:-} " in
        *" $unit "*)
          echo "Failed to reset failed state of unit $unit: Unit $unit not loaded." >&2
          rc=1
          ;;
      esac
    done
    echo "$*" >> "$TEST_DIR/reset-failed"
    exit "$rc" ;;
  '--user import-environment '*)
    shift 2
    echo import >> "$TEST_DIR/calls"
    echo "$*" > "$TEST_DIR/imported"
    echo "$*" >> "$TEST_DIR/import-log"
    if test -n "${TEST_FAIL_IMPORT_AT:-}"; then
      count=$(wc -l < "$TEST_DIR/import-log")
      if test "$count" -eq "$TEST_FAIL_IMPORT_AT"; then
        exit 1
      fi
    fi ;;
  '--user unset-environment '*)
    echo unset >> "$TEST_DIR/calls"
    shift 2; echo "$*" > "$TEST_DIR/unset" ;;
  # The manager gives the watch its environment, the launcher's record in it.
  '--user restart aizome-session-watch.service')
    echo watch >> "$TEST_DIR/calls"
    printf '%s' "$AIZOME_ENVIRONMENT_KEYS" > "$TEST_DIR/watch-keys" ;;
  '--user stop aizome-session-watch.service') echo unwatch >> "$TEST_DIR/calls" ;;
esac
'''

# A launch imports the session environment and arms the watch before it starts
# the compositor. Its cleanup ends the session, then disarms the watch while it
# still holds the lock.
LAUNCH = ["import", "watch"]
END = ["shutdown", "unset", "unwatch"]


class Launcher(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        # Override any system environment file's PATH through the launcher's
        # supported user environment, as well as the initial environment.
        config = self.root / "config/aizome"
        config.mkdir(parents=True)
        path = f"{self.bin}:{os.environ['PATH']}"
        (config / "environment").write_text(f"PATH={path}\nTEST_DIR={self.root}\n")
        for name, body in (("systemctl", SYSTEMCTL), ("dbus-update-activation-environment", "#!/bin/sh\nexit 0\n")):
            script = self.bin / name
            script.write_text(body)
            script.chmod(0o755)
        self.env = {"HOME": str(self.root), "XDG_CONFIG_HOME": str(config.parent),
                    "XDG_RUNTIME_DIR": str(self.root), "PATH": path, "TEST_DIR": str(self.root)}
        self.processes = []

    def tearDown(self):
        # Clean up a failing negative control without touching host sessions.
        for process in self.processes:
            # Include surviving children even when the launcher already exited.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.communicate(timeout=3)
        self.temp.cleanup()

    def start(self, launcher=None):
        process = subprocess.Popen(["sh", str(launcher or LAUNCHER), "--no-login-shell"],
                                   env=self.env, start_new_session=True,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.processes.append(process)
        return process

    def ready(self):
        self.await_file("ready")

    def await_file(self, name):
        deadline = time.monotonic() + 3
        while not (self.root / name).exists():
            if time.monotonic() > deadline:
                self.fail(f"launcher did not reach {name}")
            time.sleep(0.01)

    def calls(self):
        return self.lines("calls")

    def lines(self, name):
        path = self.root / name
        return path.read_text().splitlines() if path.exists() else []

    def names(self, name):
        return set((self.root / name).read_text().split())

    def watch(self):
        """aizome-session-watch.service's command, in the environment the
        user manager would give it."""
        keys = (self.root / "watch-keys").read_text()
        process = subprocess.Popen(
            ["flock", str(self.root / "aizome-session.lock"), "sh", str(LAUNCHER), "--end-session"],
            env=dict(self.env, AIZOME_ENVIRONMENT_KEYS=keys), start_new_session=True)
        self.processes.append(process)
        return process

    def test_compositor_exit_preserves_status_and_cleans_up_once(self):
        process = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(process.wait(timeout=3), 7)
        self.assertEqual(self.calls(), LAUNCH + ["start"] + END)

    def test_launcher_removes_exactly_the_variables_it_imported(self):
        # The compositor's own variables are aizome.service's to remove.
        process = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(process.wait(timeout=3), 7)
        imported = self.names("imported")
        self.assertTrue({"XDG_SESSION_DESKTOP", "TEST_DIR", "AIZOME_ENVIRONMENT_KEYS"} <= imported, imported)
        self.assertEqual(self.names("unset"), imported)
        # Started outside any login, it has none to name.
        self.assertNotIn("XDG_SESSION_ID", imported)

    def test_launcher_names_its_login_for_the_compositor(self):
        # pam_systemd's name for the login the launcher runs in reaches the
        # manager, where the compositor takes its seat from it, and leaves
        # with the session. It is no setting: the record does not name it.
        self.env["XDG_SESSION_ID"] = "7"
        process = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(process.wait(timeout=3), 7)
        imported = (self.root / "imported").read_text().split()
        self.assertEqual(imported.count("XDG_SESSION_ID"), 1, imported)
        self.assertEqual(self.names("unset"), set(imported))
        self.assertNotIn("XDG_SESSION_ID", (self.root / "watch-keys").read_text().split())

    def test_login_also_named_by_an_environment_file_is_imported_once(self):
        # systemctl refuses a whole list in which a name repeats.
        self.env["XDG_SESSION_ID"] = "7"
        with (self.root / "config/aizome/environment").open("a") as environment:
            environment.write("XDG_SESSION_ID=9\n")
        process = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(process.wait(timeout=3), 7)
        for names in ("imported", "unset"):
            listed = (self.root / names).read_text().split()
            self.assertEqual(listed.count("XDG_SESSION_ID"), 1, listed)

    def test_only_the_session_units_are_reset(self):
        cases = [
            (
                "failed session units only (including escaped instance, leading dash, forced color)",
                "aizome-portal.service aizome.service aizome-update.service worker@home\\x20desk.service -pfoo.service",
                "aizome-portal.service unrelated.service worker@home\\x20desk.service -pfoo.service aizome.service",
                "aizome-update.service",
                {"SYSTEMD_COLORS": "1"},
                ["aizome-portal.service worker@home\\x20desk.service -pfoo.service aizome.service"],
                b"",
            ),
            (
                "single leading-dash failed session unit does not turn into bare reset-failed",
                "-pfoo.service",
                "-pfoo.service unrelated.service",
                "",
                {},
                ["-pfoo.service"],
                b"",
            ),
            (
                "blank and whitespace lines in list-units output",
                "aizome-portal.service",
                "",
                "",
                {"TEST_FAILED_RAW": "\n   \n  aizome-portal.service loaded failed failed Failed\n\n"},
                ["aizome-portal.service"],
                b"",
            ),
            (
                "unit unloaded between list-units and reset-failed is quiet while resetting remaining units",
                "aizome-portal.service aizome.service",
                "aizome-portal.service aizome.service",
                "aizome-portal.service",
                {},
                ["aizome-portal.service aizome.service"],
                b"",
            ),
            (
                "unloaded session units with no failures",
                "aizome-portal.service aizome-update.service",
                "",
                "aizome-portal.service aizome-update.service",
                {},
                [],
                b"",
            ),
            (
                "unrelated failures only",
                "aizome-portal.service aizome.service",
                "unrelated.service",
                "aizome-portal.service",
                {},
                [],
                b"",
            ),
            (
                "empty session unit list",
                "",
                "unrelated.service",
                "",
                {},
                [],
                b"",
            ),
            (
                "list-units failure skips reset without aborting login",
                "aizome-portal.service",
                "aizome-portal.service",
                "",
                {"TEST_FAIL_LIST_UNITS": "1"},
                [],
                b"Failed to list units: simulated error\n",
            ),
            (
                "show failure skips unit without aborting login",
                "aizome-portal.service",
                "aizome-portal.service",
                "",
                {"TEST_FAIL_SHOW": "1"},
                [],
                b"Failed to show unit aizome-portal.service: simulated error\n",
            ),
        ]
        for label, units, failed, unloaded, extra_env, expected, expected_stderr in cases:
            with self.subTest(case=label):
                (self.root / "reset-failed").unlink(missing_ok=True)
                for key in ("SYSTEMD_COLORS", "TEST_FAILED_RAW", "TEST_FAIL_LIST_UNITS", "TEST_FAIL_SHOW"):
                    self.env.pop(key, None)
                self.env["TEST_SESSION_UNITS"] = units
                self.env["TEST_FAILED_UNITS"] = failed
                self.env["TEST_UNLOADED_UNITS"] = unloaded
                self.env.update(extra_env)
                process = self.start()
                self.ready()
                (self.root / "active").unlink()
                _, stderr = process.communicate(timeout=3)
                self.assertEqual(process.returncode, 7)
                (self.root / "ready").unlink()
                # Never a bare reset-failed, which resets every user unit, and
                # never pass unloaded session units that print tty1 errors.
                self.assertEqual(self.lines("reset-failed"), expected)
                self.assertEqual(stderr, expected_stderr)

    def test_watch_ends_the_session_of_a_killed_launcher(self):
        launcher = self.start()
        self.ready()
        watch = self.watch()
        with self.assertRaises(subprocess.TimeoutExpired, msg="the watch must wait for the launcher's lock"):
            watch.wait(timeout=0.3)
        # SIGKILL: no trap runs, and the kernel releases the launcher's lock.
        launcher.kill()
        launcher.wait(timeout=3)
        self.assertEqual(watch.wait(timeout=3), 0)
        self.assertFalse((self.root / "active").exists())
        self.assertEqual(self.calls(), LAUNCH + ["start", "shutdown", "unset"])
        self.assertEqual(self.names("unset"), self.names("imported"))
        self.assertNotIn("XDG_SESSION_ID", self.names("unset"))
        (self.root / "ready").unlink()
        next_login = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(next_login.wait(timeout=3), 7)

    def test_watch_removes_the_login_a_killed_launcher_named(self):
        # The manager gives the watch the login with the launcher's record.
        self.env["XDG_SESSION_ID"] = "7"
        launcher = self.start()
        self.ready()
        watch = self.watch()
        launcher.kill()
        launcher.wait(timeout=3)
        self.assertEqual(watch.wait(timeout=3), 0)
        unset = (self.root / "unset").read_text().split()
        self.assertEqual(unset.count("XDG_SESSION_ID"), 1, unset)
        self.assertEqual(set(unset), self.names("imported"))

    def check_signal(self, sig, scope=False):
        process = self.start()
        self.ready()
        if scope:
            os.killpg(process.pid, sig)
        else:
            process.send_signal(sig)
        # The stand-in compositor remains alive until cleanup stops it:
        # this catches traps deferred behind a foreground systemctl --wait.
        process.wait(timeout=3)
        self.assertFalse((self.root / "active").exists())
        self.assertEqual(self.calls(), LAUNCH + ["start"] + END)
        self.assertEqual(process.returncode, 128 + sig)
        (self.root / "ready").unlink()
        next_login = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(next_login.wait(timeout=3), 7)
        self.assertEqual(self.calls(), (LAUNCH + ["start"] + END) * 2)

    def test_terminate_launcher(self):
        self.check_signal(signal.SIGTERM)

    def test_hangup_launcher(self):
        self.check_signal(signal.SIGHUP)

    def test_interrupt_launcher(self):
        self.check_signal(signal.SIGINT)

    def test_terminate_login_scope(self):
        self.check_signal(signal.SIGTERM, scope=True)

    def test_duplicate_login_does_not_stop_existing_session(self):
        (self.root / "active").touch()
        process = self.start()
        _, error = process.communicate(timeout=3)
        self.assertEqual(process.returncode, 1)
        self.assertIn(b"already running", error)
        self.assertTrue((self.root / "active").exists())
        self.assertEqual(self.calls(), [])

    def test_unowned_activating_service_is_also_refused(self):
        (self.root / "activating").touch()
        process = self.start()
        _, error = process.communicate(timeout=3)
        self.assertEqual(process.returncode, 1)
        self.assertIn(b"already running", error)
        self.assertTrue((self.root / "activating").exists())
        self.assertEqual(self.calls(), [])

    def check_pending_start(self, sig, scope=False):
        (self.root / "hold-start").touch()
        process = self.start()
        self.await_file("start-entered")
        child = int((self.root / "client-pid").read_text())
        (os.killpg if scope else os.kill)(process.pid, sig)
        self.assertEqual(process.wait(timeout=3), 128 + sig)
        self.assertFalse(Path(f"/proc/{child}").exists(), "start client must be reaped before exit")
        (self.root / "hold-start").unlink()
        self.assertEqual(self.calls(), LAUNCH + END)
        self.assertFalse((self.root / "active").exists())
        # The dead client cannot submit its start, or retain the lock, later.
        next_login = self.start()
        self.ready()
        (self.root / "active").unlink()
        self.assertEqual(next_login.wait(timeout=3), 7)

    def test_terminate_before_start_submission(self):
        self.check_pending_start(signal.SIGTERM)

    def test_hangup_before_start_submission(self):
        self.check_pending_start(signal.SIGHUP)

    def test_interrupt_group_before_start_submission(self):
        self.check_pending_start(signal.SIGINT, scope=True)

    def test_signal_between_fork_and_pid_capture(self):
        # Force the instruction-sized window rather than relying on scheduler
        # luck. Before exec, the child can still have the shell's signal
        # handlers; TERM alone need not end it, so cleanup's wait can hang.
        source = LAUNCHER.read_text()
        capture = "      wait_pid=$!\n"
        self.assertIn(capture, source)
        (self.root / "hold-start").touch()
        for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
            with self.subTest(signal=sig):
                launcher = self.root / f"launcher-{sig}"
                launcher.write_text(source.replace(capture, f"      kill -{sig} $$\n" + capture))
                process = self.start(launcher)
                self.assertEqual(process.wait(timeout=3), 128 + sig)
                self.assertFalse((self.root / "active").exists())
        self.assertEqual(self.calls(), (LAUNCH + END) * 3)

    def check_duplicate_gate(self, gate, entered):
        (self.root / gate).touch()
        owner = self.start()
        if gate == "hold-cleanup":
            self.ready()
            owner.send_signal(signal.SIGTERM)
        self.await_file(entered)
        calls = self.calls()
        duplicate = self.start()
        _, error = duplicate.communicate(timeout=3)
        self.assertEqual(duplicate.returncode, 1)
        self.assertIn(b"already running", error)
        self.assertIsNone(owner.poll())
        self.assertEqual(self.calls(), calls)
        (self.root / gate).unlink()
        if gate != "hold-cleanup":
            self.ready()
            (self.root / "active").unlink()
            self.assertEqual(owner.wait(timeout=3), 7)
        else:
            self.assertEqual(owner.wait(timeout=3), 143)

    def test_duplicate_before_start_submission(self):
        self.check_duplicate_gate("hold-start", "start-entered")

    def test_duplicate_before_compositor_readiness(self):
        self.check_duplicate_gate("hold-ready", "activating")

    def test_duplicate_during_cleanup(self):
        self.check_duplicate_gate("hold-cleanup", "cleanup-entered")

    def test_watchdog_restart_limit_still_ends_with_cleanup(self):
        self.env["TEST_RESULT"] = "watchdog"
        process = self.start()
        self.assertEqual(process.wait(timeout=3), 1)
        self.assertEqual(
            self.calls(),
            LAUNCH + ["start", "import", "start", "import", "start", "import", "start"] + END,
        )
        # aizome.service's ExecStopPost= unsets XDG_CURRENT_DESKTOP,
        # XDG_SESSION_DESKTOP and XDG_SESSION_TYPE when the compositor stops,
        # so each watchdog restart must re-import the launcher's environment
        # before starting the replacement.
        imports = self.lines("import-log")
        self.assertEqual(len(imports), 4)
        for line in imports:
            names = set(line.split())
            self.assertTrue(
                {"XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "XDG_SESSION_TYPE", "AIZOME_ENVIRONMENT_KEYS"} <= names,
                names,
            )

    def test_failed_watchdog_reimport_aborts_restart_cleanly(self):
        self.env["TEST_RESULT"] = "watchdog"
        self.env["TEST_FAIL_IMPORT_AT"] = "2"
        process = self.start()
        self.assertEqual(process.wait(timeout=3), 1)
        self.assertEqual(self.calls(), LAUNCH + ["start", "import"] + END)


if __name__ == "__main__":
    unittest.main()
