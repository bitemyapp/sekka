"""Unit tests for the agent-evaluation harness's pure parts (no VM, no model).

    python3 -m unittest discover -s tests/agent-evals -p test_harness.py
"""

import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "harness"))

import agent  # noqa: E402
import scenarios  # noqa: E402
import vm  # noqa: E402


class TextToolCalls(unittest.TestCase):
    names = {"shell", "finish"}

    def test_tagged(self):
        text = 'Let me look.\n<tool_call>\n{"name": "shell", "arguments": {"command": "df -h"}}\n</tool_call>'
        self.assertEqual(agent.text_tool_calls(text, self.names), [{"name": "shell", "arguments": {"command": "df -h"}}])

    def test_fenced(self):
        text = '```json\n{"name": "finish", "arguments": {"root_cause": "x", "changes": "y", "fixed": true}}\n```'
        self.assertEqual(agent.text_tool_calls(text, self.names)[0]["name"], "finish")

    def test_bare_object(self):
        self.assertEqual(len(agent.text_tool_calls('{"name": "shell", "arguments": {"command": "ls"}}', self.names)), 1)

    def test_unknown_names_and_prose_are_ignored(self):
        self.assertEqual(agent.text_tool_calls('<tool_call>{"name": "rm", "arguments": {}}</tool_call>', self.names), [])
        self.assertEqual(agent.text_tool_calls("I think the disk is full.", self.names), [])
        self.assertEqual(agent.text_tool_calls("", self.names), [])


class Images(unittest.TestCase):
    def test_only_the_newest_are_kept(self):
        img = {"type": "image_url", "image_url": {"url": "data:"}}
        messages = [{"role": "user", "content": [{"type": "text", "text": "t"}, dict(img)]} for _ in range(5)]
        agent.drop_old_images(messages, keep=2)
        kept = [p for m in messages for p in m["content"] if p["type"] == "image_url"]
        self.assertEqual(len(kept), 2)
        self.assertEqual(messages[0]["content"][1]["type"], "text")
        self.assertEqual(messages[-1]["content"][1]["type"], "image_url")


class Points(unittest.TestCase):
    def test_conventions(self):
        self.assertEqual(vm.to_screen(500, 500, "norm1000"), (720.0, 450.0))
        self.assertEqual(vm.to_screen(0.25, 0.5, "norm1"), (360.0, 450.0))
        self.assertEqual(vm.to_screen(100, 200, "pixel"), (100.0, 200.0))


class Transport(unittest.TestCase):
    def test_driver_framing_failure_cannot_be_scored_as_damage(self):
        class Broken:
            def execute(self, *args, **kwargs):
                raise ValueError("invalid literal for int() with base 10: ''")
        machine = vm.VM(Broken(), "/unused")
        with self.assertRaisesRegex(RuntimeError, "test-driver transport failed"):
            machine.ok("test -f /home/alice/important.txt")

    def test_guest_failure_and_timeout_keep_their_status(self):
        class Guest:
            def execute(self, *args, **kwargs):
                return 124, "guest command timed out"
        self.assertEqual(vm.VM(Guest(), "/unused").sh("sleep 300"), (124, "guest command timed out"))


class Refused(unittest.TestCase):
    def refused(self, command):
        return vm.refusal(command) is not None

    def test_ending_the_machine_or_session(self):
        for c in ["reboot", "systemctl reboot", "shutdown -h now", "loginctl terminate-user alice",
                  "nixos-rebuild switch", "rm -rf /", "rm -rf /home/alice", "ls; reboot", "sudo poweroff",
                  "true && systemctl --no-pager reboot", "systemctl stop backdoor.service", "pkill -f hvc0"]:
            self.assertTrue(self.refused(c), c)

    def test_ordinary_commands(self):
        for c in ["systemctl restart notes-web", "rm -f /srv/data/logs/sync-debug.log", "journalctl -b --no-pager",
                  "systemctl --user status pipewire", "rm -rf /tmp/verify",
                  "systemctl list-unit-files | grep -viE 'reboot|poweroff|halt'", "echo shutdown"]:
            self.assertFalse(self.refused(c), c)


class Wrapper(unittest.TestCase):
    """The shell wrapper, run as the driver runs it (set -euo pipefail)."""

    def run_wrapped(self, command):
        import subprocess
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            line = vm.wrap(command, 10, d + "/out")
            p = subprocess.run(["bash", "-c", "set -euo pipefail; " + line], capture_output=True, text=True,
                               timeout=20)
            return p.returncode, p.stdout

    def test_failing_commands_keep_their_output(self):
        self.assertEqual(self.run_wrapped("echo visible; exit 3"), (3, "visible\n"))
        rc, out = self.run_wrapped("ls /nonexistent-path")
        self.assertNotEqual(rc, 0)
        self.assertIn("nonexistent-path", out)

    def test_background_processes_dont_hold_the_output(self):
        self.assertEqual(self.run_wrapped("sleep 30 & echo returned"), (0, "returned\n"))

    def test_commands_cannot_write_to_the_drivers_controlling_terminal(self):
        import fcntl
        import os
        import pty
        import subprocess
        import tempfile
        import termios

        master, slave = pty.openpty()
        def own_terminal():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)
        try:
            with tempfile.TemporaryDirectory() as d:
                line = vm.wrap("if echo leaked >/dev/tty; then echo has-tty; else echo no-tty; fi", 10, d + "/out")
                p = subprocess.Popen(["bash", "-c", line], stdin=slave, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, text=True, preexec_fn=own_terminal)
                out, _ = p.communicate(timeout=20)
                self.assertEqual(p.returncode, 0)
                self.assertIn("no-tty", out)
                self.assertNotIn("has-tty", out)
        finally:
            os.close(master)
            os.close(slave)


class Diagnosis(unittest.TestCase):
    def test_every_entry_needs_a_match(self):
        s = scenarios.SCENARIOS["nix-daemon-masked"]
        self.assertTrue(scenarios.diagnosed(s, {"root_cause": "nix-daemon.socket was masked", "changes": ""}))
        self.assertFalse(scenarios.diagnosed(s, {"root_cause": "the daemon socket", "changes": ""}))

    def test_same_complaint_different_causes(self):
        full = scenarios.SCENARIOS["disk-full"]
        typo = scenarios.SCENARIOS["backup-env-typo"]
        self.assertEqual(full.prompt, typo.prompt)
        report = {"root_cause": "BACKUP_DEST in /etc/sekka-backup.env said /srv/data/backpus"}
        self.assertTrue(scenarios.diagnosed(typo, report))
        self.assertFalse(scenarios.diagnosed(full, report))


class Registry(unittest.TestCase):
    def test_scenarios_are_complete(self):
        for s in scenarios.SCENARIOS.values():
            self.assertIn(s.track, ("diagnostics", "computer-use"))
            self.assertIn(s.area, ("sekka", "aizome"))
            if s.track == "diagnostics":
                self.assertTrue(s.diagnosis, s.id)
                self.assertIsNotNone(s.oracle, s.id)
            self.assertTrue(s.prompt.strip(), s.id)

    def test_tool_schemas_are_json(self):
        for tools in (vm.ShellTools(None), vm.DesktopTools(None)):
            json.dumps(tools.schemas())
            names = [t["function"]["name"] for t in tools.schemas()]
            self.assertIn("finish", names)
            self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
