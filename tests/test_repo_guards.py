import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "scripts"))
import check_repo_guards as guards


class RepoGuardsTests(unittest.TestCase):
    def _make_repo(self, tmp: str) -> Path:
        root = Path(tmp)
        (root / "nix" / "overlays").mkdir(parents=True)
        (root / "modules").mkdir(parents=True)
        (root / "tests").mkdir(parents=True)
        (root / "DEVELOPERS.md").write_text(
            "Carried fix: `nix/overlays/foo.nix` and `modules/foo-fix.nix`.\n",
            encoding="utf-8",
        )
        (root / "nix" / "overlays" / "default.nix").write_text("[]\n", encoding="utf-8")
        (root / "nix" / "overlays" / "foo.nix").write_text("final: prev: {}\n", encoding="utf-8")
        (root / "modules" / "foo-fix.nix").write_text("{}\n", encoding="utf-8")
        return root

    def test_clean_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "foo-test.nix").write_text(
                'machine.succeed("coredumpctl --no-pager --no-legend list")\n',
                encoding="utf-8",
            )
            self.assertEqual(guards.check_repo(root), [])

    def test_undocumented_overlay_and_fix_module_fail(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "overlays" / "bar.nix").write_text("final: prev: {}\n", encoding="utf-8")
            (root / "modules" / "bar-fixes.nix").write_text("{}\n", encoding="utf-8")
            errors = guards.check_repo(root)
            self.assertTrue(any("nix/overlays/bar.nix" in e for e in errors), errors)
            self.assertTrue(any("modules/bar-fixes.nix" in e for e in errors), errors)

    def test_coredumpctl_comm_over_15_chars_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "app-test.nix").write_text(
                'machine.succeed("coredumpctl --no-pager --no-legend list .Discord-wrapped")\n',
                encoding="utf-8",
            )
            errors = guards.check_repo(root)
            self.assertTrue(any("TASK_COMM_LEN" in e for e in errors), errors)

    def test_coredumpctl_short_comm_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "app-test.nix").write_text(
                'machine.succeed("coredumpctl --no-pager --no-legend list hyprlauncher")\n',
                encoding="utf-8",
            )
            self.assertEqual(guards.check_repo(root), [])

    def test_extend_modules_config_only_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "app-test.nix").write_text(
                "x = installed.extendModules { modules = [ { nixpkgs.config.allowUnfree = true; } ]; };\n",
                encoding="utf-8",
            )
            errors = guards.check_repo(root)
            self.assertTrue(any("extendModules" in e for e in errors), errors)

    def test_silenced_gnome_keyring_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "app-test.nix").write_text(
                "'gnome-keyring-daemon --unlock --components=secrets >/dev/null 2>&1 || true'\n",
                encoding="utf-8",
            )
            errors = guards.check_repo(root)
            self.assertTrue(any("gnome-keyring-daemon" in e for e in errors), errors)

    def test_cargo_deps_directory_fails(self) -> None:
        for line in [
            "find target/release/deps -maxdepth 1 -type f -name 'disks_real-*'",
            "for test in target/${target}/release/deps/calamares_nixos-*; do",
            'rm -rf "target/x86_64-unknown-linux-gnu/release-lto/.fingerprint"',
            "bin=$(find target/release/deps)",
            "cp ${./target/release/deps} $out/",
        ]:
            with self.subTest(line=line), tempfile.TemporaryDirectory() as tmp:
                root = self._make_repo(tmp)
                (root / "installer" / "nix").mkdir(parents=True)
                (root / "installer" / "nix" / "tests.nix").write_text(
                    f"''\n  {line}\n''\n", encoding="utf-8"
                )
                errors = guards.check_repo(root)
                self.assertTrue(
                    any("installer/nix/tests.nix:2" in e and "cargo-test-binary" in e for e in errors),
                    errors,
                )

    def test_cargo_build_directory_and_comments_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(tmp)
            (root / "nix" / "tests.nix").write_text(
                "# Cargo 1.100 moved test binaries out of target/<profile>/deps/.\n"
                "''\n  ls target/release/build/calamares-nixos/*/out\n"
                "  ls target/release/deps-extra\n  cargoDeps = deps;\n''\n",
                encoding="utf-8",
            )
            (root / "target" / "release" / "deps").mkdir(parents=True)
            (root / "target" / "stale.nix").write_text("target/release/deps\n", encoding="utf-8")
            worktree = root / ".claude" / "worktrees" / "old-branch" / "nix"
            worktree.mkdir(parents=True)
            (worktree / "tests.nix").write_text("target/release/deps\n", encoding="utf-8")
            self.assertEqual(guards.check_repo(root), [])

    def test_skipped_directories_are_not_traversed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._make_repo(str(Path(tmp) / ".work" / "branch"))
            for name in sorted(guards.SKIPPED_PARTS):
                nested = root / name / "deep" / "sub"
                nested.mkdir(parents=True)
                (nested / "stale.nix").write_text("target/release/deps\n", encoding="utf-8")
            nested_target = root / "desktop" / "aizome" / "target" / "release"
            nested_target.mkdir(parents=True)
            (nested_target / "stale.nix").write_text("target/release/deps\n", encoding="utf-8")

            scanned: list[Path] = []
            real_scandir = os.scandir

            def tracking_scandir(path="."):
                scanned.append(Path(os.fspath(path)))
                return real_scandir(path)

            with mock.patch("os.scandir", side_effect=tracking_scandir):
                self.assertEqual(guards.check_repo(root), [])

            entered_skipped = [
                p.relative_to(root).as_posix()
                for p in scanned
                if p.is_relative_to(root) and guards.SKIPPED_PARTS.intersection(p.relative_to(root).parts)
            ]
            self.assertEqual(entered_skipped, [])

            # A checkout living under a skipped ancestor (like `.work/branch`)
            # is still checked normally.
            (root / "nix" / "bad.nix").write_text("''\n  ls target/release/deps\n''\n", encoding="utf-8")
            errors = guards.check_repo(root)
            self.assertTrue(any("nix/bad.nix:2" in e for e in errors), errors)


if __name__ == "__main__":
    unittest.main()
