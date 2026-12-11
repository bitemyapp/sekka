"""Retention boundaries, the wrapper itself, and real Git object reuse with
private candidate state."""
import fcntl
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
spec = importlib.util.spec_from_file_location("retain", SCRIPTS / "ci-retain.py")
retain = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retain)
PLENTY = retain.MIN_FREE * 2


class Retention(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.now = 2000000000

    def tearDown(self):
        self.tmp.cleanup()

    def generation(self, group, age, success=True):
        path = self.root / group / f"{self.now - age}-fixture"
        path.mkdir(parents=True)
        if success:
            (path / "success").touch()
        return path

    def test_success_failure_age_and_count_bounds(self):
        main = [self.generation("main-checks", age) for age in (1, 2, 3, 8 * retain.DAY)]
        prs = [self.generation("pr-checks", age) for age in (1, 2, 3, 4, 5, 8 * retain.DAY)]
        failed = [self.generation("main-checks", age, False) for age in (10, 11, 2 * retain.DAY)]
        failed_prs = [self.generation("pr-checks", age, False) for age in (10, 11, 12, 2 * retain.DAY)]
        old_main = self.generation("main-uta", 30 * retain.DAY)
        old_pr = self.generation("pr-uta", 30 * retain.DAY)
        aizome = [self.generation("main-aizome", age) for age in (1, 2, 3)]
        unrelated = self.generation("unrelated", 30 * retain.DAY)
        retain.prune(self.root, self.now, PLENTY)
        self.assertEqual([p.exists() for p in aizome], [True, True, False])
        self.assertEqual([p.exists() for p in main], [True, True, False, False])
        self.assertEqual([p.exists() for p in prs], [True, True, True, True, False, False])
        self.assertEqual([p.exists() for p in failed], [True, False, False])
        self.assertEqual([p.exists() for p in failed_prs], [True, True, False, False])
        self.assertTrue(old_main.exists())
        self.assertFalse(old_pr.exists())
        self.assertTrue(unrelated.exists())

    def test_low_free_space_keeps_only_the_newest_main_success(self):
        main = [self.generation("main-checks", age) for age in (1, 2)]
        failed = self.generation("main-checks", 0, False)
        prs = [self.generation("pr-checks", age) for age in (1, 2)]
        retain.prune(self.root, self.now, retain.MIN_FREE - 1)
        self.assertEqual([p.exists() for p in main], [True, False])
        self.assertFalse(failed.exists())
        self.assertEqual([p.exists() for p in prs], [False, False])

    def test_a_generation_being_built_is_left_alone(self):
        older = [self.generation("pr-checks", age) for age in (1, 2, 3, 4)]
        running = self.generation("pr-checks", 30 * retain.DAY, False)
        fd = retain.open_lock(running / ".building")
        fcntl.flock(fd, fcntl.LOCK_EX)
        try:
            retain.prune(self.root, self.now, 0)
            self.assertTrue(running.exists())
            self.assertEqual([p.exists() for p in older], [False] * 4)
        finally:
            os.close(fd)
        retain.prune(self.root, self.now, PLENTY)
        self.assertFalse(running.exists())

    def test_both_slots_keep_active_generations_when_space_is_low(self):
        # Two PR jobs may share the pr-checks group. A different job's prune
        # must preserve both, even when it drops every completed PR result.
        active = [self.generation("pr-checks", age, False) for age in (1, 2)]
        completed = self.generation("pr-checks", 3)
        locks = [retain.open_lock(p / ".building") for p in active]
        try:
            for fd in locks:
                fcntl.flock(fd, fcntl.LOCK_EX)
            retain.prune(self.root, self.now, 0)
            self.assertTrue(all(p.exists() for p in active))
            self.assertFalse(completed.exists())
        finally:
            for fd in locks:
                os.close(fd)

    def test_pruning_does_not_follow_symlink_directories(self):
        root = self.root / "roots"
        outside = self.root / "outside"
        root.mkdir()
        (outside / "1-old").mkdir(parents=True)
        (root / "main-checks").symlink_to(outside, target_is_directory=True)
        (root / "pr-checks").mkdir()
        (root / "pr-checks/1-old").symlink_to(outside, target_is_directory=True)
        retain.prune(root, self.now, 0)
        self.assertTrue((outside / "1-old").exists())

    def test_input_records_expire_after_a_week_unused(self):
        closures = self.root / retain.CLOSURES
        closures.mkdir()
        old, recent = closures / "old.drv", closures / "recent.drv"
        for record, age in ((old, 8 * retain.DAY), (recent, retain.DAY)):
            record.touch()
            os.utime(record, (self.now - age, self.now - age))
        (closures / "link.drv").symlink_to(self.root / "elsewhere")
        retain.prune(self.root, self.now, PLENTY)
        self.assertEqual((old.exists(), recent.exists()), (False, True))
        self.assertTrue((closures / "link.drv").is_symlink())

    def test_locks_refuse_fifos_and_links_without_blocking(self):
        os.mkfifo(self.root / "fifo")
        with self.assertRaises(OSError):
            retain.open_lock(self.root / "fifo")
        (self.root / "link").symlink_to(self.root / "target")
        with self.assertRaises(OSError):
            retain.open_lock(self.root / "link")
        self.assertFalse((self.root / "target").exists())


class Wrapper(unittest.TestCase):
    """The wrapper with stand-ins for `nix` and `nix-store` on PATH."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name)
        self.roots = base / "roots"
        self.roots.mkdir()
        self.args = base / "nix-args"
        # Any real store path stands in for a build result and its input.
        self.store_path = str(Path(sys.executable).resolve().parents[1])
        if not retain.STORE_PATH.fullmatch(self.store_path):
            self.skipTest("needs Python from the Nix store")
        bin_dir = base / "bin"
        bin_dir.mkdir()
        bash = shutil.which("bash")
        # Every call, one per line, beside the last call's arguments. `eval`
        # answers with the flake's checks; a `build` may have a status of its
        # own, as the second attempt of a retry does.
        self.calls = base / "nix-calls"
        self.checks = {name: {"derivation": f"/nix/store/{drv * 32}-{name}.drv", "output": f"/nix/store/{out * 32}-{name}"}
                       for name, drv, out in (("alpha", "a", "c"), ("beta", "b", "d"))}
        (base / "checks.json").write_text(json.dumps(self.checks))
        (bin_dir / "nix").write_text(f"""#!{bash}
echo "$*" >> {self.calls}
if [[ $1 == eval ]]; then
  [[ -z ${{FAKE_EVAL_FAILS:-}} ]] || exit 1
  exec cat {base / "checks.json"}
fi
printf '%s\\n' "$@" > {self.args}
status=${{FAKE_STATUS:-0}}
[[ $1 == build ]] && status=${{FAKE_BUILD_STATUS:-$status}}
while (($#)); do [[ $1 == --out-link ]] && ln -s {self.store_path} "$2"; shift; done
exit "$status"
""")
        (bin_dir / "nix-fast-build").write_text(f"""#!{bash}
printf '%s\\n' "$@" > {self.args}
echo "$TMPDIR" > {base / "fast-build-tmpdir"}
echo "$GC_INITIAL_HEAP_SIZE" > {base / "fast-build-heap"}
while (($#)); do
  [[ $1 == --out-link ]] && for attr in alpha beta; do ln -s {self.store_path} "$2-$attr"; done
  shift
done
exit "${{FAKE_STATUS:-0}}"
""")
        self.queries = base / "nix-store-queries"
        (bin_dir / "nix-store").write_text(f"""#!{bash}
echo "$*" >> {self.queries}
[[ -z ${{FAKE_QUERY_FAILS:-}} ]] || exit 1
if [[ $1 == --check-validity ]]; then
  for path in ${{FAKE_INVALID:-}}; do echo "$path"; done
  exit
fi
echo {self.store_path}
""")
        for tool in ("nix", "nix-store", "nix-fast-build"):
            (bin_dir / tool).chmod(0o755)
        self.env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}",
                        SEKKA_CI_ROOTS=str(self.roots), SEKKA_CI_MIN_FREE_BYTES="0")

    def tearDown(self):
        self.tmp.cleanup()

    def run_retain(self, *args, **env):
        return subprocess.run([sys.executable, str(SCRIPTS / "ci-retain.py"), *args],
                              env=dict(self.env, **env), capture_output=True, text=True)

    def generations(self, group):
        return sorted((self.roots / group).iterdir())

    def test_success_roots_results_and_inputs(self):
        result = self.run_retain("pr", "checks", "flake", "check", "--keep-going")
        self.assertEqual(result.returncode, 0, result.stderr)
        [generation] = self.generations("pr-checks")
        self.assertTrue((generation / "success").is_file())
        self.assertEqual(os.readlink(generation / "result"), self.store_path)
        name = Path(self.store_path).name
        self.assertEqual(os.readlink(generation / "dependencies" / name), self.store_path)
        self.assertFalse(retain.building(generation))
        self.assertEqual(self.args.read_text().split("\n")[:3], ["flake", "check", "--keep-going"])

    def test_a_rerun_reuses_recorded_build_inputs(self):
        for _ in range(2):
            result = self.run_retain("pr", "checks", "flake", "check", "--keep-going")
            self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("(queried 0 of 1 derivations)", result.stderr)
        queries = self.queries.read_text().splitlines()
        self.assertEqual(sum("--requisites" in q for q in queries), 1)
        name = Path(self.store_path).name
        for generation in self.generations("pr-checks"):
            self.assertEqual(os.readlink(generation / "dependencies" / name), self.store_path)
        # Another group building the same derivation reuses the record too.
        result = self.run_retain("main", "checks", "flake", "check", "--keep-going")
        self.assertIn("(queried 0 of 1 derivations)", result.stderr)

    def test_indirect_mode_uses_host_visible_result_links_only(self):
        result = self.run_retain("main", "iso", "build", ".#iso", SEKKA_CI_ROOT_MODE="indirect")
        self.assertEqual(result.returncode, 0, result.stderr)
        [generation] = self.generations("main-iso")
        self.assertIn(str(generation / "result"), self.args.read_text().splitlines())
        self.assertEqual(os.readlink(generation / "result"), self.store_path)
        self.assertFalse((generation / "dependencies").exists())
        self.assertFalse(self.queries.exists())

    def test_fast_build_links_each_check_and_roots_its_evaluation(self):
        result = self.run_retain("pr", "checks", "fast-build", "--flake", ".#checks.x86_64-linux", FAKE_STATUS="1")
        self.assertEqual(result.returncode, 1)
        [generation] = self.generations("pr-checks")
        self.assertEqual(sorted(p.name for p in generation.glob("result*")), ["result-alpha", "result-beta"])
        self.assertTrue((generation / "dependencies" / Path(self.store_path).name).is_symlink())
        self.assertFalse((generation / "success").exists())
        nix = str(self.args.parent / "bin" / "nix")
        argv = self.args.read_text().split()
        self.assertEqual(argv[:2], ["--nix", nix])
        self.assertEqual(argv[argv.index("--flake"):], ["--flake", ".#checks.x86_64-linux", "--no-nom",
                                                       "--out-link", str(generation / "result")])
        tmpdir = (self.args.parent / "fast-build-tmpdir").read_text().strip()
        self.assertEqual(tmpdir, str(generation))

    def test_fast_build_budgets_for_both_native_runners(self):
        for machine, workers, worker_mib, jobs, heap_mib in [
            ("x86_64", "12", "4096", "16", 2048),
            ("aarch64", "2", "2048", "2", 512),
        ]:
            with self.subTest(machine=machine), mock.patch.dict(os.environ, self.env), \
                    mock.patch.object(retain.platform, "machine", return_value=machine):
                flake = f".?shallow=1#checks.{machine}-linux"
                self.assertEqual(retain.run(["fast-build", "--flake", flake]), 0)
                self.assertEqual(self.args.read_text().split()[2:], [
                    "--eval-workers", workers, "--eval-max-memory-size", worker_mib,
                    "-j", jobs, "--option", "max-jobs", "1", "--flake", flake, "--no-nom"])
                self.assertEqual((self.args.parent / "fast-build-heap").read_text().strip(),
                                 str(heap_mib * 2**20))

    def test_fast_build_falls_back_to_flake_check_on_an_older_runner(self):
        (self.args.parent / "bin" / "nix-fast-build").unlink()
        result = self.run_retain("pr", "checks", "fast-build", "--flake", "path:/src#checks.x86_64-linux", "-j", "8")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("nix-fast-build is missing", result.stderr)
        [generation] = self.generations("pr-checks")
        self.assertEqual(self.args.read_text().split(), [
            "flake", "check", "path:/src", "--keep-going", "--print-build-logs", "--out-link", str(generation / "result")])

    def test_failure_keeps_its_status_and_passing_results(self):
        result = self.run_retain("main", "uta", "build", ".#uta", FAKE_STATUS="23")
        self.assertEqual(result.returncode, 23)
        [generation] = self.generations("main-uta")
        self.assertFalse((generation / "success").exists())
        self.assertTrue((generation / "result").is_symlink())

    def test_aizomes_vm_checks_have_a_group_of_their_own(self):
        result = self.run_retain("main", "aizome", "build", "/nix/store/example.drv^out")
        self.assertEqual(result.returncode, 0, result.stderr)
        [generation] = self.generations("main-aizome")
        self.assertTrue((generation / "success").is_file())
        self.assertTrue((generation / "result").is_symlink())

    def test_an_input_query_failure_does_not_fail_a_passing_build(self):
        result = self.run_retain("main", "packages", "build", ".#tools", FAKE_QUERY_FAILS="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("::warning::", result.stderr)
        [generation] = self.generations("main-packages")
        self.assertTrue((generation / "success").is_file())

    def test_without_mounted_roots_it_runs_plain_nix(self):
        env = dict(self.env)
        del env["SEKKA_CI_ROOTS"]
        self.env = env
        result = self.run_retain("pr", "uta", "build", ".#uta")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.args.read_text().split(), ["build", ".#uta", "--no-link"])
        result = self.run_retain("pr", "checks", "flake", "check")
        self.assertEqual(self.args.read_text().split(), ["flake", "check"])
        result = self.run_retain("pr", "checks", "fast-build", "--flake", ".#checks.x86_64-linux")
        self.assertEqual(result.returncode, 0, result.stderr)
        argv = self.args.read_text().split()
        self.assertEqual(argv[argv.index("--flake"):], ["--flake", ".#checks.x86_64-linux", "--no-nom"])
        self.assertEqual(self.run_retain("prune").returncode, 0)
        self.assertEqual(list(self.roots.iterdir()), [])

    def test_it_owns_the_out_link(self):
        result = self.run_retain("pr", "uta", "build", ".#uta", "--out-link", "elsewhere")
        self.assertEqual(result.returncode, 2)
        self.assertFalse(self.args.exists())

    # The nightly's second attempt. The first attempt fails; `nix eval` then
    # names alpha and beta, and the store says which of them has no result.

    def retry(self, **env):
        return self.run_retain("--retry-failed", "main", "checks", "fast-build",
                               "--flake", ".#checks.x86_64-linux", **env)

    def nix_calls(self):
        return [line.split() for line in self.calls.read_text().splitlines()] if self.calls.exists() else []

    def without_nix_fast_build(self):
        (self.args.parent / "bin" / "nix-fast-build").unlink()

    def one_failed_check_runs_once_more(self):
        beta = self.checks["beta"]
        result = self.retry(FAKE_STATUS="1", FAKE_BUILD_STATUS="0", FAKE_INVALID=beta["output"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("::warning::Running failed checks once more: beta. One that passes now is flaky", result.stderr)
        generations = self.generations("main-checks")
        [second] = [g for g in generations if (g / "success").is_file()]
        self.assertEqual(len(generations), 2)
        evaluation, build = self.nix_calls()[-2:]
        self.assertEqual(evaluation, ["eval", "--json", "--no-update-lock-file", ".#checks.x86_64-linux",
                                      "--apply", *retain.CHECKS.split()])
        self.assertEqual(build, ["build", "--keep-going", "--print-build-logs", beta["derivation"] + "^*",
                                 "--out-link", str(second / "result")])
        self.assertIn(f"--check-validity --print-invalid {self.checks['alpha']['output']} {beta['output']}",
                      self.queries.read_text().splitlines())
        return result

    def test_one_failed_check_runs_once_more(self):
        self.one_failed_check_runs_once_more()
        self.assertEqual(len(self.nix_calls()), 2)

    def test_one_failed_check_runs_once_more_without_nix_fast_build(self):
        self.without_nix_fast_build()
        result = self.one_failed_check_runs_once_more()
        self.assertIn("nix-fast-build is missing", result.stderr)
        self.assertEqual(self.nix_calls()[0][:2], ["flake", "check"])
        self.assertEqual(len(self.nix_calls()), 3)

    def test_a_retry_needs_no_mounted_roots(self):
        del self.env["SEKKA_CI_ROOTS"]
        beta = self.checks["beta"]
        result = self.retry(FAKE_STATUS="1", FAKE_BUILD_STATUS="0", FAKE_INVALID=beta["output"])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.nix_calls()[-1],
                         ["build", "--keep-going", "--print-build-logs", beta["derivation"] + "^*", "--no-link"])

    def test_a_check_that_fails_twice_fails(self):
        for missing in (False, True):
            with self.subTest(nix_fast_build_missing=missing):
                if missing:
                    self.without_nix_fast_build()
                result = self.retry(FAKE_STATUS="1", FAKE_BUILD_STATUS="7",
                                    FAKE_INVALID=" ".join(c["output"] for c in self.checks.values()))
                self.assertEqual(result.returncode, 7)
                self.assertIn("once more: alpha beta.", result.stderr)
                self.assertEqual([c["derivation"] + "^*" for c in self.checks.values()], self.nix_calls()[-1][3:5])
                self.assertFalse(any((g / "success").exists() for g in self.generations("main-checks")))

    def test_a_check_that_does_not_evaluate_is_not_run_again(self):
        for missing in (False, True):
            with self.subTest(nix_fast_build_missing=missing):
                if missing:
                    self.without_nix_fast_build()
                self.calls.unlink(missing_ok=True)
                result = self.retry(FAKE_STATUS="3", FAKE_EVAL_FAILS="1", FAKE_INVALID=self.checks["beta"]["output"])
                self.assertEqual(result.returncode, 3)
                self.assertIn("::error::A check failed to evaluate; running it again cannot help.", result.stderr)
                self.assertEqual([call[0] for call in self.nix_calls()], ["flake", "eval"] if missing else ["eval"])

    def test_a_pass_stays_a_pass_and_asks_nothing(self):
        for missing in (False, True):
            with self.subTest(nix_fast_build_missing=missing):
                if missing:
                    self.without_nix_fast_build()
                self.calls.unlink(missing_ok=True)
                result = self.retry(FAKE_INVALID=self.checks["beta"]["output"])
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertNotIn("once more", result.stderr)
                self.assertEqual([call[0] for call in self.nix_calls()], ["flake"] if missing else [])
                self.assertNotIn("--check-validity", self.queries.read_text())
        self.assertTrue(all((g / "success").is_file() for g in self.generations("main-checks")))

    def test_a_failure_with_every_check_built_is_not_retried(self):
        self.without_nix_fast_build()
        result = self.retry(FAKE_STATUS="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Every check has its result", result.stderr)
        self.assertEqual([call[0] for call in self.nix_calls()], ["flake", "eval"])

    def test_no_retry_when_the_store_cannot_say_what_failed(self):
        self.without_nix_fast_build()
        result = self.retry(FAKE_STATUS="1", FAKE_QUERY_FAILS="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Cannot tell which checks failed", result.stderr)
        self.assertEqual([call[0] for call in self.nix_calls()], ["flake", "eval"])

    def test_only_fast_build_of_named_checks_can_retry(self):
        for command in (["build", ".#uta"], ["flake", "check"], ["fast-build"], ["fast-build", "--flake", "."]):
            with self.subTest(command=command):
                result = self.run_retain("--retry-failed", "main", "checks", *command)
                self.assertEqual(result.returncode, 2)
                self.assertIn("--retry-failed needs fast-build", result.stderr)
        self.assertEqual(self.nix_calls(), [])


class GitCache(unittest.TestCase):
    def test_refreshing_one_slot_does_not_change_another_slots_alternates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = dict(os.environ, HOME=str(root), GIT_CONFIG_NOSYSTEM="1")
            def run(*args, cwd=root, **extra):
                return subprocess.check_output(args, cwd=cwd, env=dict(env, **extra), text=True).strip()
            upstream = root / "upstream"
            run("git", "init", "--initial-branch=main", str(upstream))
            run("git", "config", "--global", "user.email", "ci@example.invalid")
            run("git", "config", "--global", "user.name", "CI test")
            run("git", "config", "--global", f"url.{upstream}.insteadOf", "https://github.com/bitemyapp/sekka")
            (upstream / "scripts").mkdir()
            payload = upstream / "scripts/check-pr-trust.py"
            payload.write_text("first revision\n")
            run("git", "add", ".", cwd=upstream)
            run("git", "commit", "-m", "first", cwd=upstream)
            for slot in ("1", "2"):
                run("bash", str(SCRIPTS / "runner-git-cache.sh"), "refresh",
                    SEKKA_CI_GIT_CACHE=str(root / slot))
            workspace = root / "active-pr"
            run("bash", str(SCRIPTS / "runner-git-cache.sh"), "seed",
                SEKKA_CI_GIT_CACHE=str(root / "2"), GITHUB_WORKSPACE=str(workspace))
            # Replace main and force collection in slot 1 while the other checkout
            # still uses its own cache's old objects, without copying them.
            payload.write_text("replacement revision\n")
            run("git", "commit", "-am", "replacement", "--amend", cwd=upstream)
            run("bash", str(SCRIPTS / "runner-git-cache.sh"), "refresh",
                SEKKA_CI_GIT_CACHE=str(root / "1"))
            run("git", "--git-dir", str(root / "1/repository.git"),
                "reflog", "expire", "--expire=now", "--all")
            run("git", "--git-dir", str(root / "1/repository.git"), "gc", "--prune=now")
            self.assertEqual(run("git", "show", "HEAD:scripts/check-pr-trust.py", cwd=workspace),
                             "first revision")
            self.assertEqual(run("git", "--git-dir", str(root / "1/repository.git"),
                                 "show", "main:scripts/check-pr-trust.py"), "replacement revision")

    def test_clean_candidates_reuse_objects_without_sharing_writable_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = dict(os.environ, HOME=str(root), GIT_CONFIG_NOSYSTEM="1",
                       SEKKA_CI_GIT_CACHE=str(root / "cache"))

            def run(*args, cwd=root):
                return subprocess.check_output(args, cwd=cwd, env=env, text=True).strip()

            upstream = root / "upstream"
            run("git", "init", "--initial-branch=main", str(upstream))
            run("git", "config", "--global", "user.email", "ci@example.invalid")
            run("git", "config", "--global", "user.name", "CI test")
            run("git", "config", "--global", f"url.{upstream}.insteadOf", "https://github.com/bitemyapp/sekka")
            (upstream / "scripts").mkdir()
            (upstream / "scripts/check-pr-trust.py").write_text("trusted main gate\n")
            (upstream / "payload").write_text("main payload\n")
            (upstream / "flake.nix").write_text("{}\n")
            (upstream / "nested/source").mkdir(parents=True)
            (upstream / "nested/source/file").write_text("nested payload\n")
            run("git", "add", ".", cwd=upstream)
            run("git", "commit", "-m", "main", cwd=upstream)
            main = run("git", "rev-parse", "HEAD", cwd=upstream)
            run("bash", str(SCRIPTS / "runner-git-cache.sh"), "refresh")
            cache = root / "cache/repository.git"
            run("git", "checkout", "-b", "candidate", cwd=upstream)
            (upstream / "payload").write_text("candidate payload\n")
            (upstream / "scripts/check-pr-trust.py").write_text("candidate gate must not run\n")
            run("git", "commit", "-am", "candidate", cwd=upstream)
            candidate = run("git", "rev-parse", "HEAD", cwd=upstream)
            for number in range(2):
                workspace = root / f"job-{number}"
                env["GITHUB_WORKSPACE"] = str(workspace)
                run("bash", str(SCRIPTS / "runner-git-cache.sh"), "seed")
                self.assertIn(str(cache / "objects"), (workspace / ".git/objects/info/alternates").read_text())
                # The sequence checkout uses before fetching the immutable ref.
                run("git", "checkout", "--detach", cwd=workspace)
                run("git", "clean", "-ffdx", cwd=workspace)
                run("git", "reset", "--hard", "HEAD", cwd=workspace)
                self.assertFalse((workspace / "payload").exists())
                self.assertEqual((workspace / "scripts/check-pr-trust.py").read_text(), "trusted main gate\n")
                # checkout v6's non-cone sparse setup writes the repository
                # config, unlike the seed's sparse-checkout CLI, which uses
                # config.worktree. Exercise both scopes, as the PR job does.
                run("git", "config", "core.sparseCheckout", "true", cwd=workspace)
                # Only after the immutable gate admits this exact SHA does
                # checkout fetch and expand the candidate's source.
                run("git", "fetch", "--no-tags", "--depth=1", "origin", candidate, cwd=workspace)
                # The second checkout explicitly selects every path. Its
                # default sparse-disable path instead unsets worktreeConfig,
                # exposing the first action's core.sparseCheckout=true and
                # applying the old narrow patterns again at checkout.
                (workspace / ".git/info/sparse-checkout").write_text("/*\n")
                run("git", "checkout", "--detach", "--force", candidate, cwd=workspace)
                self.assertEqual(run("git", "rev-parse", "HEAD", cwd=workspace), candidate)
                self.assertEqual((workspace / "payload").read_text(), "candidate payload\n")
                self.assertEqual((workspace / "flake.nix").read_text(), "{}\n")
                self.assertEqual((workspace / "nested/source/file").read_text(), "nested payload\n")
                (workspace / "payload").write_text("candidate mutation\n")
                (workspace / "untracked").touch()
                run("git", "add", ".", cwd=workspace)
                run("git", "commit", "-m", "private job state", cwd=workspace)
            self.assertEqual(run("git", "--git-dir", str(cache), "rev-parse", "main"), main)
            self.assertEqual(run("git", "--git-dir", str(cache), "show", "main:payload"), "main payload")


if __name__ == "__main__":
    unittest.main()
