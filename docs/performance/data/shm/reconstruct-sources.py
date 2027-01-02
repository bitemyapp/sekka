#!/usr/bin/env python3
"""Replay recorded source bridges without historical Git commit objects.

Usage: reconstruct-sources.py SOURCE_GIT_ARCHIVE_TAR
The archive is extracted into a new temporary repository; no commit is made.
"""
import gzip
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

records = Path(__file__).resolve().parent / "sources"
verified = set()
git_env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
git_env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
               GIT_CONFIG_SYSTEM="/dev/null", GIT_ATTR_NOSYSTEM="1")


def git(*args, input=None):
    return subprocess.run(["git", "-c", "core.hooksPath=/dev/null",
                           "-c", "core.attributesFile=/dev/null", *args],
                          cwd=work, env=git_env, input=input,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          check=True).stdout


def inventory():
    inventory = git("-c", "core.quotePath=true", "ls-tree", "-r", "--full-tree",
                    git("write-tree").decode().strip())
    inventory = b"".join(line for line in inventory.splitlines(keepends=True)
                         if not line.split(b"\t", 1)[1].startswith(b"docs/performance/")
                         and line.split(b"\t", 1)[1].rstrip(b"\n") != b"aizome-site/src/performance.rs")
    return inventory


def verify(stage):
    expected = gzip.decompress((records / f"{stage}-tree.txt.gz").read_bytes())
    if inventory() != expected:
        raise RuntimeError(f"{stage}: tree inventory differs")
    manifest = records / f"{stage}-aizome.sha256"
    if manifest.exists():
        checked = subprocess.run(["sha256sum", "--check", str(manifest)], cwd=work,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 check=True)
        print(f"{stage}: inventory and {len(checked.stdout.splitlines())} regular files match")
    else:
        print(f"{stage}: inventory matches")
    verified.add(stage)


def apply(name):
    path = records / name
    payload = gzip.decompress(path.read_bytes()) if name.endswith(".gz") else path.read_bytes()
    git("apply", "--index", "--binary", input=payload)


if len(sys.argv) != 2:
    raise SystemExit(__doc__)
archive = Path(sys.argv[1]).resolve(strict=True)
for line in (records / "SHA256SUMS").read_text().splitlines():
    expected, name = line.split("  ", 1)
    actual = hashlib.sha256((records / name).read_bytes()).hexdigest()
    if actual != expected:
        raise RuntimeError(f"record hash differs: {name}")
print("all source-record SHA-256 hashes match")
with tempfile.TemporaryDirectory(prefix="sekka-shm-replay.") as temporary:
    work = Path(temporary)
    subprocess.run(["tar", "-xf", str(archive), "-C", str(work)], check=True)
    git("init", "--quiet", "--object-format=sha1", "--template=")
    git("add", "--force", ".")
    newest = records / "image-lifetimes-tree.txt.gz"
    if newest.exists() and inventory() == gzip.decompress(newest.read_bytes()):
        verify("image-lifetimes")
        apply("image-to-lifetime.patch.gz")
    newest = records / "lifetime-cleanup-tree.txt.gz"
    if newest.exists() and inventory() == gzip.decompress(newest.read_bytes()):
        verify("lifetime-cleanup")
        apply("lifetime-to-native.patch.gz")
    recipe = records / "native-wakeups-final-recipe-tree.txt.gz"
    if recipe.exists() and inventory() == gzip.decompress(recipe.read_bytes()):
        apply("final-recipe-to-native.patch.gz")
        print("unmeasured final packaging recipe restored to measured Native wakeups source")
    newest = records / "native-wakeups-tree.txt.gz"
    starts_with_native = newest.exists() and inventory() == gzip.decompress(newest.read_bytes())
    if starts_with_native:
        verify("native-wakeups")
        apply("native-to-lifecycle.patch.gz")
    lifecycle_tree = git("write-tree").decode().strip()
    newest = records / "lifecycle-traversal-tree.txt.gz"
    starts_with_lifecycle = newest.exists() and inventory() == gzip.decompress(newest.read_bytes())
    if starts_with_lifecycle:
        verify("lifecycle-traversal")
        apply("lifecycle-to-rejected.patch.gz")
    newest = records / "rejected-attachments-tree.txt.gz"
    starts_with_rejected = newest.exists() and inventory() == gzip.decompress(newest.read_bytes())
    if starts_with_rejected:
        verify("rejected-attachments")
        apply("rejected-to-surface-keys.patch.gz")
    newest = records / "surface-keys-tree.txt.gz"
    starts_with_keys = newest.exists() and inventory() == gzip.decompress(newest.read_bytes())
    if starts_with_keys:
        verify("surface-keys")
        apply("surface-keys-to-applied.patch.gz")
    verify("applied-trees")
    apply("applied-to-validated.patch.gz")
    verify("validated-commits")
    apply("validated-to-lifetimes.patch.gz")
    verify("attachment-lifetimes")
    apply("lifetimes-to-leaf.patch.gz")
    verify("leaf-traversal")
    leaf = git("write-tree").decode().strip()
    for target, patch in [
        ("parent-snapshots", "leaf-to-parent-snapshots.patch"),
        ("main-snapshot", "leaf-to-main.patch.gz"),
        ("pr600", "leaf-to-pr600.patch.gz"),
    ]:
        git("read-tree", "--reset", "-u", leaf)
        apply(patch)
        verify(target)
    if starts_with_lifecycle:
        git("read-tree", "--reset", "-u", lifecycle_tree)
        apply("lifecycle-to-main-e756.patch.gz")
        verify("main-e756")
    if git("rev-list", "--all").strip():
        raise RuntimeError("replay unexpectedly contains commits")
count = {7: "seven", 8: "eight", 9: "nine", 10: "ten", 11: "eleven", 12: "twelve", 13: "thirteen", 14: "fourteen"}.get(len(verified), str(len(verified)))
print(f"all {count} measured/baseline payloads restored; no historical objects or commits used")
