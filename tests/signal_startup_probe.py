"""Run Signal inside a disposable VM with a real unlocked GNOME Keyring."""
from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import sys


def load_vm_helpers(path: str):
    spec = importlib.util.spec_from_file_location("vm_helpers", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def read_text_if_exists(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""


def main(argv: list[str]) -> int:
    vm_helpers_path, binary, mode, home, desktop = argv[1:6]
    vm_helpers = load_vm_helpers(vm_helpers_path)

    home_path = Path(home)
    runtime_dir = home_path / ".run"
    runtime_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    os.chmod(runtime_dir, 0o700)

    profile = home_path / ".config" / "Signal"
    config_file = profile / "config.json"
    db_file = profile / "sql" / "db.sqlite"
    main_log = profile / "logs" / "main.log"
    # Truncate previous log so readiness assertions reflect only this launch.
    if main_log.exists():
        main_log.unlink()

    env = os.environ.copy()
    env.update(
        {
            "HOME": home,
            "XDG_CONFIG_HOME": str(home_path / ".config"),
            "XDG_CACHE_HOME": str(home_path / ".cache"),
            "XDG_DATA_HOME": str(home_path / ".local" / "share"),
            "XDG_RUNTIME_DIR": str(runtime_dir),
            "XDG_CURRENT_DESKTOP": desktop,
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
        vm_helpers.keyring_session_shell_command(),
        "sh",
        binary,
    ]

    if mode == "expect-backend-mismatch":
        def ready_pred(text: str) -> bool:
            return "Detected change in safeStorage backend" in text

        def fatal_pred(text: str) -> bool:
            log = read_text_if_exists(main_log)
            return (
                "SEKKA_KEYRING_ERROR:" in text
                or "Can't decrypt database key" in text
                or "Can't decrypt database key" in log
            )

        res = vm_helpers.run_logged_probe(
            cmd,
            env=env,
            ready_predicate=ready_pred,
            fatal_predicate=fatal_pred,
            expect_fail=False,
            timeout_s=vm_helpers.DEFAULT_READINESS_TIMEOUT_S,
            grace_s=1.0,
        )
    else:
        def ready_pred(text: str) -> bool:
            log = read_text_if_exists(main_log)
            return (
                "showing main window" in log
                and "sql.initialize was unsuccessful" not in log
                and config_file.is_file()
                and db_file.is_file()
            )

        def fatal_pred(text: str) -> bool:
            log = read_text_if_exists(main_log)
            return (
                "SEKKA_KEYRING_ERROR:" in text
                or "Detected change in safeStorage backend" in text
                or "Can't decrypt database key" in text
                or "sql.initialize was unsuccessful" in log
                or "Database startup error" in log
            )

        res = vm_helpers.run_logged_probe(
            cmd,
            env=env,
            ready_predicate=ready_pred,
            fatal_predicate=fatal_pred,
            expect_fail=False,
            timeout_s=vm_helpers.DEFAULT_READINESS_TIMEOUT_S,
            grace_s=2.0,
        )

    full = str(res.pop("full_text"))
    log_text = read_text_if_exists(main_log)
    config_meta: dict[str, object] = {}
    if config_file.is_file():
        try:
            raw_cfg = json.loads(config_file.read_text(encoding="utf-8"))
            if isinstance(raw_cfg, dict):
                enc = raw_cfg.get("encryptedKey")
                plain = raw_cfg.get("key")
                config_meta = {
                    "safeStorageBackend": raw_cfg.get("safeStorageBackend"),
                    "has_plaintext_key": isinstance(plain, str) and len(plain) > 0,
                    "has_encryptedKey": isinstance(enc, str) and len(enc) > 0,
                    "encryptedKey_prefix": (
                        bytes.fromhex(enc[:6]).decode("ascii", errors="replace")
                        if isinstance(enc, str) and len(enc) >= 6
                        else None
                    ),
                }
        except (OSError, ValueError):
            config_meta = {"parse_error": True}

    res["saw_keyring_error"] = "SEKKA_KEYRING_ERROR:" in full
    res["saw_backend_mismatch"] = "Detected change in safeStorage backend" in full
    res["saw_cant_decrypt"] = (
        "Can't decrypt database key" in full
        or "Can't decrypt database key" in log_text
    )
    res["saw_decrypting_key"] = "getSQLKey: decrypting key" in log_text
    res["saw_showing_main_window"] = "showing main window" in log_text
    res["saw_sql_init_failed"] = "sql.initialize was unsuccessful" in log_text
    res["db_exists"] = db_file.is_file()
    res["config_meta"] = config_meta
    res["main_log_tail"] = log_text[-4000:]
    print(json.dumps(res))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
