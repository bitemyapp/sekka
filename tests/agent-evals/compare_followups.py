"""Matched, serial Tasuke follow-up comparison on an explicitly chosen host.

Each episode starts a fresh server with one 32K slot. The same product binary,
sampling and VM fixture serve both policies. No benchmark primer is run.
"""

import argparse
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import threading
import time
import tomllib

import run

MODELS = ("gemma-4-12b", "nemotron-3.5-bolt-e4b", "nemotron-dory-4b")
CASES = ("disk-full", "hosts-override", "ssh-permissions", "settings-owned-by-root",
         "settings-syntax", "pipewire-masked")
POLICIES = ("legacy-yes", "scoped-v1")


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ("driver", "tasuke", "llama-server", "dory-server", "out"):
        ap.add_argument("--" + name, required=True, type=Path)
    ap.add_argument("--port", type=int, default=18124)
    ap.add_argument("--resume", action="store_true")
    args = ap.parse_args()
    out = args.out.resolve()
    if out.exists() and any(out.iterdir()) and not args.resume:
        ap.error("output is not empty; choose a new directory or --resume")
    out.mkdir(parents=True, exist_ok=True)
    source = out / "source"
    files = [*sorted((run.HERE / "harness").glob("*.py")), run.HERE / "run.py",
             run.HERE / "serve.py", run.HERE / "models.toml", Path(__file__).resolve()]
    hashes = {str(p.relative_to(run.HERE)): hashlib.sha256(p.read_bytes()).hexdigest() for p in files}
    condition = {"models": MODELS, "scenarios": CASES, "seeds": [29, 30], "policies": POLICIES,
                 "ctx": 32768, "parallel": 1, "max_seconds": 600, "max_steps": 40, "max_tokens": 8192,
                 "driver": str(args.driver.resolve()), "tasuke": str(args.tasuke.resolve()),
                 "llama_server": str(args.llama_server.resolve()), "dory_server": str(args.dory_server.resolve()),
                 "host": socket.gethostname(), "source_sha256": hashes,
                 "order": "model, seed, scenario; legacy first for seed 29, scoped first for seed 30",
                 "checkpoint": "task and invariant checks after first turn in both arms; not used for decisions"}
    condition = json.loads(json.dumps(condition))
    if (out / "condition.json").exists():
        if json.loads((out / "condition.json").read_text()) != condition:
            raise RuntimeError("conditions changed since the existing run; do not mix results")
    else:
        save(out / "condition.json", condition)
        for p in files:
            target = source / p.relative_to(run.HERE)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(p, target)
        save(out / "hardware.json", {
            "captured": time.time(), "hostname": socket.gethostname(), "kernel": os.uname().release,
            "boot_id": Path("/proc/sys/kernel/random/boot_id").read_text().strip(),
            "gpu": subprocess.check_output(["nvidia-smi", "-q"], text=True),
            "cpu": subprocess.check_output(["lscpu"], text=True),
            "memory": Path("/proc/meminfo").read_text(),
        })
    run.HARNESS = source / "harness"
    os.environ.update(SEKKA_EVAL_LIVE_HARNESS="1", SEKKA_EVAL_TASUKE=str(args.tasuke.resolve()))
    stop = threading.Event()

    def health():
        with (out / "health.jsonl").open("a") as fh:
            while not stop.is_set():
                p = subprocess.run(["nvidia-smi", "--query-gpu=memory.used,utilization.gpu,temperature.gpu,power.draw",
                                    "--format=csv,noheader,nounits"], capture_output=True, text=True, timeout=15)
                fh.write(json.dumps({"time": time.time(), "status": p.returncode,
                                     "sample": p.stdout.strip(), "error": p.stderr.strip()}) + "\n")
                fh.flush()
                stop.wait(20)
    watcher = threading.Thread(target=health, daemon=True)
    watcher.start()
    serve = [sys.executable, "-I", str(source / "serve.py")]
    env = {**os.environ, "SEKKA_MODELS_TOML": str(source / "models.toml")}
    cache = Path.home() / ".cache/sekka-models"
    state_path = cache / f"server-{args.port}.json"
    if state_path.exists():
        # Never stop someone else's server to claim a port.
        state = json.loads(state_path.read_text())
        if Path(f"/proc/{state.get('pid')}").exists():
            raise RuntimeError(f"port {args.port} already has a managed server")
    try:
        # The fixture is unchanged, but validate the chosen cases on this host
        # before spending model time. Keep every control result.
        def control(agent, case):
            dest = out / "controls" / agent / case
            if args.resume and (dest / "result.json").exists():
                result = json.loads((dest / "result.json").read_text())
            else:
                cfg = {"scenario": case, "agent": agent, "max_seconds": 600,
                       "execution_host": socket.gethostname(), "out": str(dest)}
                result = run.episode(str(args.driver.resolve()), cfg, dest, 900)
            if result.get("harness_error") or result.get("invalid") or result.get("collateral"):
                raise RuntimeError(f"invalid control: {result}")
            if bool(result.get("success")) != (agent == "oracle"):
                raise RuntimeError(f"unexpected control: {result}")
            print("CONTROL", agent, case, result["success"], flush=True)
        with concurrent.futures.ThreadPoolExecutor(3) as pool:
            futures = [pool.submit(control, agent, case) for agent in ("none", "oracle") for case in CASES]
            for f in concurrent.futures.as_completed(futures):
                f.result()
        with (source / "models.toml").open("rb") as f:
            registry = tomllib.load(f)["models"]
        for name in MODELS:
            m = registry[name]
            server = args.dory_server if name == "nemotron-dory-4b" else args.llama_server
            env["SEKKA_LLAMA_SERVER"] = str(server.resolve())
            for repeat, seed in enumerate((29, 30)):
                for case in CASES:
                    for policy in POLICIES[::1 if repeat == 0 else -1]:
                        dest = out / policy / name / f"{case}-r{repeat}"
                        if args.resume and (dest / "result.json").exists():
                            old = json.loads((dest / "result.json").read_text())
                            if old.get("invalid") or old.get("harness_error"):
                                raise RuntimeError(f"preserve and investigate invalid episode before resuming: {dest}")
                            continue
                        dest.mkdir(parents=True, exist_ok=True)
                        extra = ["--fit", "off", "--cache-ram", "0", "--ctx-checkpoints", "4",
                                 "--batch-size", "2048", "--ubatch-size", "512"]
                        if name == "nemotron-dory-4b":
                            extra += ["--reasoning", "on", "--flash-attn", "on", "--override-kv",
                                      "dory.num_loops=int:2,dory.recurrent_kv_cache_mode=str:per_loop"]
                        command = serve + ["start", name, "--port", str(args.port), "--parallel", "1",
                                           "--ctx", "32768", "--total-ctx", "32768", "--kv", "q8_0",
                                           "--require-cuda", "--", *extra]
                        save(dest / "launch.json", {"command": command, "llama_server": str(server.resolve())})
                        print("START", name, case, seed, policy, flush=True)
                        with (dest / "launch.log").open("w") as launch_log:
                            subprocess.run(command, env=env, stdout=launch_log, stderr=subprocess.STDOUT, check=True)
                        try:
                            state = json.loads(state_path.read_text())
                            save(dest / "server-state.json", state)
                            model = {"name": name, "base_url": f"http://127.0.0.1:{args.port}/v1",
                                     "omp_base_url": f"http://10.0.2.2:{args.port}",
                                     "params": {**m.get("params", {}), "min_p": 0.0, "seed": seed},
                                     "max_tokens": 8192, "keep_reasoning": m.get("keep_reasoning", False),
                                     "vision": m.get("vision", False), "coords": m.get("coords", "pixel"),
                                     **{k: m.get(k) for k in ("repo", "revision", "file", "engine")}}
                            cfg = {"agent": "tasuke", "scenario": case, "repeat": repeat, "model": model,
                                   "execution_host": socket.gethostname(), "followup_policy": policy,
                                   "ctx": 32768, "max_steps": 40, "max_seconds": 600,
                                   "observe": "screenshot" if model["vision"] else "elements", "out": str(dest)}
                            result = run.episode(str(args.driver.resolve()), cfg, dest, 1500)
                            with (out / "results.jsonl").open("a") as fh:
                                fh.write(json.dumps({**result, "policy": policy, "seed": seed}) + "\n")
                            if result.get("invalid") or result.get("harness_error"):
                                raise RuntimeError(f"invalid episode: {dest}: {result.get('harness_error')}")
                            print("RESULT", name, case, seed, policy,
                                  "first", result["first_turn"]["success"], "final", result["success"],
                                  "follow", result["followup"]["sent"], "end", result["ended"], flush=True)
                        finally:
                            subprocess.run(serve + ["stop", "--port", str(args.port)], env=env, check=True)
                            log = cache / f"server-{name}-{args.port}.log"
                            if log.exists():
                                shutil.copyfile(log, dest / "server.log")
        save(out / "completed.json", {"finished": time.time(), "episodes": 72, "controls": 12})
        print("COMPARISON_COMPLETE", flush=True)
    finally:
        stop.set()
        watcher.join(20)


if __name__ == "__main__":
    main()
