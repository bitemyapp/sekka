import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "agent_workloads", Path(__file__).resolve().parents[1] / "nix/scheduling/agent-workloads.py"
)
policy = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = policy
spec.loader.exec_module(policy)


class WorkloadPolicyTest(unittest.TestCase):
    def groups(self, *processes):
        return {
            (name, kind): {p.pid for p in members}
            for (name, kind), members in policy.scopes({p.pid: p for p in processes}).items()
        }

    def test_interactive_roots_background_descendants_and_nested_harness(self):
        p = policy.Process
        groups = self.groups(
            p(1, 0, 1, False), p(10, 1, 10, True),
            p(11, 10, 11, False), p(12, 11, 12, False),
            p(13, 11, 13, True), p(14, 13, 14, False),
            p(20, 1, 20, False), p(21, 20, 21, False),
        )
        self.assertEqual(groups, {
            ("app-sekka-agent-10-10.scope", "agent"): {10},
            ("app-sekka-work-11-11.scope", "work"): {11, 12},
            ("app-sekka-agent-13-13.scope", "agent"): {13},
            ("app-sekka-work-14-14.scope", "work"): {14},
        })

    def snapshot(self, *processes):
        """Read (pid, parent, comm, argv) records through a stand-in /proc."""
        with tempfile.TemporaryDirectory() as root:
            for pid, parent, comm, argv in processes:
                path = Path(root, str(pid))
                path.mkdir()
                # Fields 3 to 22 of proc_pid_stat(5): state, parent, ..., start.
                fields = ["S", str(parent), *["0"] * 17, str(pid)]
                (path / "stat").write_text(f"{pid} ({comm}) {' '.join(fields)}\n")
                (path / "cmdline").write_bytes("".join(a + "\0" for a in argv).encode())
            with patch.object(policy, "Path", return_value=Path(root)):
                return policy.snapshot()

    def test_antigravity_agent_commands_are_jobs_and_its_windows_are_not(self):
        # The tree of antigravity-hub 2.42.0 while its agent runs a command.
        share = "/nix/store/package/share/antigravity"
        app = share + "/antigravity-app"
        sdk = "file:///home/demo/.gemini/antigravity/lib/node_modules/sidecar_sdk"
        processes = self.snapshot(
            (10, 1, "antigravity-app", [app]),
            (11, 10, "antigravity-app", [app, "--type=zygote", "--no-zygote-sandbox"]),
            (12, 11, "antigravity-app", [app, "--type=gpu-process", "--ozone-platform=wayland"]),
            (13, 10, "antigravity-app", [app, "--type=zygote"]),
            (14, 13, "antigravity-app", [app, "--type=renderer"]),
            (20, 10, "language_server", [share + "/resources/bin/language_server", "--standalone",
                                         "--override_ide_name", "antigravity", "--subclient_type", "hub"]),
            (21, 20, "antigravity-app", [app, f"--import={sdk}/register_loader.js", "main.mjs"]),
            (30, 20, "bash", ["bash", "-c", "nix build | tail"]),
            (31, 30, "nix", ["nix", "build"]),
            (40, 20, "cargo", ["cargo", "test"]),
        )
        self.assertEqual({p.pid for p in processes.values() if p.agent}, {20, 21})
        self.assertEqual(self.groups(*processes.values()), {
            ("app-sekka-agent-20-20.scope", "agent"): {20},
            ("app-sekka-agent-21-21.scope", "agent"): {21},
            ("app-sekka-work-30-30.scope", "work"): {30, 31},
            ("app-sekka-work-40-40.scope", "work"): {40},
        })

    def test_other_language_servers_are_not_harnesses(self):
        processes = self.snapshot(
            (10, 1, "language_server", ["/opt/editor/language_server"]),
            (11, 1, "language_server", ["/opt/editor/language_server", "--override_ide_name", "editor"]),
            (12, 1, "language_server", ["/opt/editor/language_server", "antigravity"]),
        )
        self.assertFalse(any(p.agent for p in processes.values()))

    def test_reused_pid_has_a_different_unit_identity(self):
        p = policy.Process
        before = self.groups(p(10, 1, 1, True), p(11, 10, 2, False))
        after = self.groups(p(10, 1, 1, True), p(11, 10, 3, False))
        self.assertNotEqual(before.keys(), after.keys())

    def test_do_not_move_the_harness_out_of_its_launcher(self):
        with patch.object(policy, "group", return_value=policy.MANAGER + "app.slice/terminal.scope"), \
             patch.object(policy.subprocess, "run") as run:
            policy.attach("busctl", "app-sekka-agent-10-1.scope", "agent", [policy.Process(10, 1, 1, True)])
            run.assert_not_called()

    def test_leave_foreign_managers_and_delegated_subgroups_alone(self):
        for group in ("/system.slice/session-1.scope", policy.MANAGER + "app.slice/container.service/delegated"):
            with patch.object(policy, "group", return_value=group), \
                 patch.object(policy.subprocess, "run") as run:
                policy.attach("busctl", "app-sekka-work-10-1.scope", "work", [policy.Process(10, 1, 1, False)])
                run.assert_not_called()

    def test_nixos_wrapper_names(self):
        self.assertEqual(policy.basename("/nix/store/package/bin/.claude-wrapped"), "claude")
        self.assertEqual(policy.basename("codex"), "codex")


if __name__ == "__main__":
    unittest.main()
