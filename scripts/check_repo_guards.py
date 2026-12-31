#!/usr/bin/env python3
"""Static structural guards for Sekka's carried overlays and VM tests.

Catches recurring review defects mechanically before a human or agent review:
1. Carried overlays (`nix/overlays/*.nix`) and fix modules (`modules/*-fix*.nix`)
   must be documented by exact relative path in `DEVELOPERS.md`.
2. `coredumpctl list <comm>` fails silently on Linux when `<comm>` exceeds 15
   bytes (`TASK_COMM_LEN - 1`); reject any comm filter longer than 15 chars.
3. VM checks in `nix/*-test.nix` must not call `.extendModules` solely to change
   `nixpkgs.config` (e.g. `allowUnfree`), which pays a full extra NixOS eval.
4. VM checks and test scripts must not silence `gnome-keyring-daemon` with
   `|| true`, which hides Secret Service startup/unlock failures.
5. Nix files must not name Cargo's `deps/` or `.fingerprint/` target
   directories, which Cargo 1.100 replaced with
   `<profile>/build/<package>/<hash>/`: take a test binary's path from
   Cargo's messages (`nix/cargo-test-binary.nix`).
"""
from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import shlex
import sys


COREDUMPCTL_RE = re.compile(r"coredumpctl\b([^\"'\n;|&`)]*)")
EXTEND_MODULES_CONFIG_ONLY_RE = re.compile(
    r"\.extendModules\s*\{\s*modules\s*=\s*\[\s*\{\s*nixpkgs\.config\b[^}]*\}\s*;?\s*\]\s*;?\s*\}",
    re.DOTALL,
)
KEYRING_SILENCED_RE = re.compile(r"gnome-keyring-daemon[^\n]*\|\|\s*true")
CARGO_OLD_TARGET_LAYOUT_RE = re.compile(r"\btarget/[^\s'\"]*?/(?:deps|\.fingerprint)(?![A-Za-z0-9_.-])")
# Directories of a checkout that hold none of this branch's source.
SKIPPED_PARTS = {".claude", ".git", ".work", "node_modules", "result", "target"}


def check_carried_override_docs(root: Path) -> list[str]:
    errors: list[str] = []
    developers = (root / "DEVELOPERS.md").read_text(encoding="utf-8")

    overlays_dir = root / "nix" / "overlays"
    if overlays_dir.is_dir():
        for path in sorted(overlays_dir.glob("*.nix")):
            if path.name == "default.nix":
                continue
            rel = path.relative_to(root).as_posix()
            if rel not in developers:
                errors.append(
                    f"DEVELOPERS.md: missing documentation reference for carried overlay `{rel}`"
                )

    modules_dir = root / "modules"
    if modules_dir.is_dir():
        for path in sorted(modules_dir.glob("*fix*.nix")):
            rel = path.relative_to(root).as_posix()
            if rel not in developers:
                errors.append(
                    f"DEVELOPERS.md: missing documentation reference for fix module `{rel}`"
                )

    return errors


def check_coredumpctl_comm_length(path: Path, rel: str, text: str) -> list[str]:
    errors: list[str] = []
    for lineno, line in enumerate(text.splitlines(), 1):
        for match in COREDUMPCTL_RE.finditer(line):
            raw_args = match.group(1).strip()
            try:
                tokens = shlex.split(raw_args)
            except ValueError:
                tokens = raw_args.split()
            if "list" not in tokens:
                continue
            after_list = tokens[tokens.index("list") + 1 :]
            for token in after_list:
                if token.startswith("-") or "=" in token or "/" in token:
                    continue
                if token.startswith("$") or token.startswith("2>"):
                    continue
                if len(token) > 15:
                    errors.append(
                        f"{rel}:{lineno}: `coredumpctl list {token}` exceeds Linux's 15-byte "
                        f"TASK_COMM_LEN limit ({len(token)} chars) and will never match; use "
                        f"unfiltered `coredumpctl list` or match executable path instead"
                    )
    return errors


def check_extend_modules_config_only(path: Path, rel: str, text: str) -> list[str]:
    errors: list[str] = []
    for match in EXTEND_MODULES_CONFIG_ONLY_RE.finditer(text):
        lineno = text.count("\n", 0, match.start()) + 1
        errors.append(
            f"{rel}:{lineno}: `extendModules` used only to change `nixpkgs.config` "
            f"(pays a full extra NixOS evaluation); reuse a shared overlaid pkgs set instead"
        )
    return errors


def check_silenced_keyring(path: Path, rel: str, text: str) -> list[str]:
    errors: list[str] = []
    for lineno, line in enumerate(text.splitlines(), 1):
        if KEYRING_SILENCED_RE.search(line):
            errors.append(
                f"{rel}:{lineno}: `gnome-keyring-daemon` failure is silenced with `|| true`; "
                f"fail on unlock error and assert `org.freedesktop.secrets` ownership instead"
            )
    return errors


def check_cargo_target_layout(path: Path, rel: str, text: str) -> list[str]:
    errors: list[str] = []
    for lineno, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("#"):
            continue
        if CARGO_OLD_TARGET_LAYOUT_RE.search(line):
            errors.append(
                f"{rel}:{lineno}: names Cargo's `deps/` or `.fingerprint/` target directory, "
                f"which Cargo 1.100 replaced with `<profile>/build/<package>/<hash>/`; take a "
                f"test binary's path from Cargo's messages (`nix/cargo-test-binary.nix`)"
            )
    return errors


def iter_nix_files(root: Path) -> list[Path]:
    nix_files: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIPPED_PARTS)
        for filename in sorted(filenames):
            if not filename.endswith(".nix"):
                continue
            path = Path(dirpath) / filename
            if path.is_file():
                nix_files.append(path)
    return sorted(nix_files)


def check_repo(root: Path) -> list[str]:
    errors: list[str] = []
    errors.extend(check_carried_override_docs(root))

    for path in iter_nix_files(root):
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8")
        errors.extend(check_cargo_target_layout(path, rel, text))

    nix_dir = root / "nix"
    if nix_dir.is_dir():
        for path in sorted(nix_dir.rglob("*.nix")):
            rel = path.relative_to(root).as_posix()
            text = path.read_text(encoding="utf-8")
            errors.extend(check_coredumpctl_comm_length(path, rel, text))
            if path.name.endswith("-test.nix"):
                errors.extend(check_extend_modules_config_only(path, rel, text))
                errors.extend(check_silenced_keyring(path, rel, text))

    tests_dir = root / "tests"
    if tests_dir.is_dir():
        for path in sorted(tests_dir.rglob("*.py")):
            if path.name == "test_repo_guards.py":
                continue
            rel = path.relative_to(root).as_posix()
            text = path.read_text(encoding="utf-8")
            errors.extend(check_coredumpctl_comm_length(path, rel, text))
            errors.extend(check_silenced_keyring(path, rel, text))

    return errors


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", nargs="?", default=".", type=Path)
    args = parser.parse_args(argv)
    errors = check_repo(args.root.resolve())
    if errors:
        print("Repository structural guard violations:", file=sys.stderr)
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1
    print("All repository structural guards passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
