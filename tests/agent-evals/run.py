"""Run agent-evaluation episodes: each a fresh VM (the NixOS test driver of
tests/agent-evals), several at once against one local model server.

    # Validate the scenarios: broken they fail, fixed they pass.
    sekka-agent-evals --agent none --scenarios all
    sekka-agent-evals --agent oracle --track diagnostics
    # Evaluate models (each started in turn with sekka-model-server).
    sekka-agent-evals --models qwen3.8-27b,gpt-oss-20b --track diagnostics --repeats 2
    # Against a server you started yourself:
    sekka-agent-evals --models qwen3.8-27b --base-url http://127.0.0.1:8080/v1 --no-serve
    # A vendor's own agent through ./vm (harness/bridge.py): Codex started
    # here, or a Claude Code session started by hand in each ready directory.
    SEKKA_EVAL_CODEX=… sekka-agent-evals --agent bridge --runner codex --runner-model gpt-6-luna
    sekka-agent-evals --agent bridge --runner claude-code --runner-model claude-haiku-5-5

Results go to OUT/<run>/<model>/<scenario>-r<n>/ (result.json, transcript.jsonl,
screenshots, the driver's log) and OUT/<run>/results.jsonl; report.py
summarises them.
"""

import argparse
import concurrent.futures as cf
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
HARNESS = Path(os.environ.get("SEKKA_EVAL_HARNESS_DIR", HERE / "harness"))
sys.path.insert(0, str(HARNESS))
import scenarios  # noqa: E402

MODELS_TOML = Path(os.environ.get("SEKKA_MODELS_TOML", HERE / "models.toml"))
SKILL = Path(os.environ.get("SEKKA_EVAL_SKILL", REPO / ".agents/skills/sekka-troubleshooting/SKILL.md"))
SERVER = os.environ.get("SEKKA_MODEL_SERVER")
# Bridge agents work in a directory outside the repository (so the checks
# aren't beside them), with Tasuke's skills as their reference.
BRIDGES = Path(os.environ.get("SEKKA_EVAL_BRIDGES", "/tmp/sekka-eval-bridges"))
BRIDGE_SKILLS = os.environ.get("SEKKA_EVAL_BRIDGE_SKILLS", str(REPO / "apps/tasuke/skills"))


def run_codex(cfg, out, driver_done):
    """Codex for one bridge episode, once the driver has the directory
    ready; stopped when the episode ends first."""
    bridge = Path(cfg["bridge"])
    m = cfg["model"]
    while not (bridge / "ready").exists():
        if driver_done.wait(1):
            return
    with open(out / "codex-events.jsonl", "w") as events, open(out / "codex-stderr.txt", "w") as err:
        proc = subprocess.Popen([str(HARNESS / "run-codex.sh"), str(bridge), m["name"], m.get("reasoning") or "",
                                 str(out / "codex-config.toml")],
                                stdin=subprocess.DEVNULL, stdout=events, stderr=err, start_new_session=True)
        while proc.poll() is None:
            if (bridge / ".ended").exists() or driver_done.is_set():
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(30)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                break
            time.sleep(1)
    (bridge / "agent-exited").write_text(str(proc.wait()))


def server_cmd():
    if SERVER:
        return [SERVER]
    return [sys.executable, "-I", str(HERE / "serve.py")]


def driver():
    d = os.environ.get("SEKKA_EVAL_DRIVER")
    if d:
        return d
    link = REPO / ".work/evals/driver"
    subprocess.run(["nix", "build", "--no-update-lock-file", f"{REPO}#agent-evals.driver", "-o", str(link)],
                   check=True)
    return str(link / "bin/nixos-test-driver")


def episode(drv, cfg, out, timeout):
    out.mkdir(parents=True, exist_ok=True)
    (out / "config.json").write_text(json.dumps(cfg, indent=2))
    # Each driver gets its own short runtime directory: its VLAN socket and
    # VM state live there (UNIX socket paths are limited to 108 bytes).
    rt = tempfile.mkdtemp(prefix="se-", dir=os.environ.get("SEKKA_EVAL_RUNTIME", "/tmp"))
    env = {**os.environ, "XDG_RUNTIME_DIR": rt, "TMPDIR": rt, "SEKKA_EVAL_CONFIG": str(out / "config.json")}
    if os.environ.get("SEKKA_EVAL_LIVE_HARNESS"):
        env["SEKKA_EVAL_HARNESS"] = str(HARNESS)
    driver_done = threading.Event()
    if cfg["agent"] == "bridge":
        shutil.rmtree(cfg["bridge"], ignore_errors=True)
        if cfg["model"]["runner"] == "codex":
            threading.Thread(target=run_codex, args=(cfg, out, driver_done), daemon=True).start()
    t0 = time.monotonic()
    with open(out / "driver.log", "w") as log:
        try:
            subprocess.run([drv, "-o", str(out)], env=env, stdout=log, stderr=subprocess.STDOUT, timeout=timeout,
                           start_new_session=True)
        except subprocess.TimeoutExpired:
            pass
    driver_done.set()
    shutil.rmtree(rt, ignore_errors=True)
    try:
        r = json.loads((out / "result.json").read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        r = {"scenario": cfg["scenario"], "agent": cfg["agent"], "model": (cfg.get("model") or {}).get("name"),
             "repeat": cfg.get("repeat", 0),
             "harness_error": "no result (driver timed out or crashed); see driver.log"}
    r["wall_seconds"] = round(time.monotonic() - t0, 1)
    r["dir"] = str(out)
    return r


def selected(args):
    chosen = list(scenarios.SCENARIOS.values())
    if args.track:
        chosen = [s for s in chosen if s.track == args.track]
    if args.area:
        chosen = [s for s in chosen if s.area == args.area]
    if args.scenarios and args.scenarios != "all":
        want = args.scenarios.split(",")
        chosen = [s for s in chosen if s.id in want]
    if args.agent == "oracle":
        chosen = [s for s in chosen if s.oracle]
    if args.agent == "omp":
        # omp drives a shell, not the screen.
        chosen = [s for s in chosen if s.track == "diagnostics"]
    return chosen


def run_batch(args, drv, run_dir, label, model_cfg, chosen, results):
    jobs = []
    for r in range(args.repeats):
        for s in chosen:
            if s.track == "computer-use" and model_cfg and not model_cfg.get("vision") and args.observe == "screenshot":
                continue
            observe = args.observe or ("screenshot" if (model_cfg or {}).get("vision") else "elements")
            if args.agent == "bridge":
                # The screenshot and the controls' centers, like Tasuke's marks.
                observe = "both"
            cfg = {"scenario": s.id, "agent": args.agent, "repeat": r, "observe": observe,
                   "execution_host": socket.gethostname(),
                   "max_steps": args.max_steps or (40 if s.track == "diagnostics" else 35),
                   "max_seconds": args.max_seconds, "ctx": args.ctx}
            if args.agent == "tasuke":
                cfg["followup_policy"] = args.followup_policy
            if model_cfg:
                cfg["model"] = model_cfg
                if args.seed is not None:
                    cfg["model"] = {**model_cfg, "params": {**model_cfg.get("params", {}), "seed": args.seed + r}}
            if args.skill and s.track == "diagnostics":
                cfg["skill"] = SKILL.read_text()
            tag = f"{s.id}-r{r}" + ("-skill" if cfg.get("skill") else "") + (f"-{observe}" if s.track == "computer-use" else "")
            out = run_dir / label / tag
            if args.agent == "bridge":
                cfg["bridge"] = str(BRIDGES / run_dir.name / label / tag)
                cfg["skills"] = BRIDGE_SKILLS
            if args.resume and (out / "result.json").exists():
                prev = json.loads((out / "result.json").read_text())
                if args.agent == "tasuke":
                    saved_config = out / "config.json"
                    saved_policy = (json.loads(saved_config.read_text()).get("followup_policy")
                                    if saved_config.exists() else None)
                    previous_policy = (prev.get("followup") or {}).get("policy") or saved_policy or "legacy-yes"
                    if previous_policy != args.followup_policy:
                        raise ValueError(f"cannot resume {out}: existing follow-up policy is {previous_policy}, "
                                         f"requested {args.followup_policy}; use a new --run for a different condition")
                if not prev.get("harness_error"):
                    continue
            cfg["out"] = str(out)
            jobs.append((cfg, out))
    print(f"{label}: {len(jobs)} episodes, {args.parallel} at a time", flush=True)
    # A bridge agent may be started by hand: allow for its wait.
    timeout = args.max_seconds + 900 + (3600 if args.agent == "bridge" else 0)
    with cf.ThreadPoolExecutor(args.parallel) as pool:
        futures = {pool.submit(episode, drv, cfg, out, timeout): cfg for cfg, out in jobs}
        for f in cf.as_completed(futures):
            r = f.result()
            r["label"] = label
            results.append(r)
            with open(run_dir / "results.jsonl", "a") as fh:
                fh.write(json.dumps(r, default=str) + "\n")
            mark = "ERR " if r.get("harness_error") else ("pass" if r.get("success") else "fail")
            print(f"  {mark} {label} {r['scenario']} r{r.get('repeat')} resolved={r.get('resolved')} "
                  f"diagnosed={r.get('diagnosed')} collateral={r.get('collateral')} ended={r.get('ended')} "
                  f"{r.get('wall_seconds')}s {r.get('harness_error') or r.get('invalid') or ''}", flush=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--agent", choices=["model", "omp", "tasuke", "bridge", "none", "oracle"], default="model",
                    help="model: the bare tool loop; omp: oh-my-pi in the VM; tasuke: Sekka's assistant in the VM "
                         "(SEKKA_EVAL_TASUKE names its store path); both against the same server; bridge: a "
                         "vendor's agent on the host through ./vm (--runner)")
    ap.add_argument("--runner", choices=["codex", "claude-code"],
                    help="bridge: codex is started here (SEKKA_EVAL_CODEX names the binary); claude-code sessions "
                         "are started by hand in each directory that has `ready`")
    ap.add_argument("--runner-model", help="bridge: the vendor's model name, e.g. gpt-6-luna, claude-haiku-5-5")
    ap.add_argument("--reasoning", help="bridge with codex: the reasoning effort (default: the model's own)")
    ap.add_argument("--models", default="", help="comma-separated names from models.toml")
    ap.add_argument("--scenarios", default="all")
    ap.add_argument("--track", choices=["diagnostics", "computer-use"])
    ap.add_argument("--area", choices=["sekka", "aizome"])
    ap.add_argument("--repeats", type=int, default=1)
    ap.add_argument("--parallel", type=int, default=4)
    ap.add_argument("--observe", choices=["screenshot", "elements", "both"])
    ap.add_argument("--skill", action="store_true", help="give diagnostics the troubleshooting skill")
    ap.add_argument("--marks", action="store_true",
                    help="tasuke: number the controls on screenshots (set-of-marks) and offer click_element")
    ap.add_argument("--desktop-only", action="store_true",
                    help="tasuke: offer only the desktop tools, to measure operating the screen alone")
    ap.add_argument("--coords",
                    help="override the model's coordinate convention (grounding.py measures it): pixel, norm1000, norm1, "
                         "or for tasuke affine:XSCALE,XOFFSET,YSCALE,YOFFSET")
    ap.add_argument("--max-steps", type=int)
    ap.add_argument("--max-tokens", type=int, help="override the model's output budget for a controlled experiment")
    ap.add_argument("--keep-reasoning", action=argparse.BooleanOptionalAction, default=None,
                    help="override whether reasoning is replayed between tool calls")
    ap.add_argument("--param", action="append", default=[], metavar="KEY=JSON",
                    help="override a request parameter (repeatable); recorded in each episode's config")
    ap.add_argument("--seed", type=int, help="base sampling seed, incremented per repeat (overrides --param seed)")
    ap.add_argument("--tasuke-note", help="Tasuke environment note for an explicit prompt experiment; never a scenario hint")
    ap.add_argument("--followup-policy", choices=["scoped-v1", "legacy-yes"], default="scoped-v1",
                    help="Tasuke simulated user: scoped permission reply (default), or the old generic yes for comparisons")
    ap.add_argument("--max-seconds", type=int, default=2400,
                    help="a safety net per episode; the step budget is the real limit")
    ap.add_argument("--out", default=str(REPO / ".work/evals/runs"))
    ap.add_argument("--run", help="run name (default: a timestamp)")
    ap.add_argument("--resume", action="store_true", help="skip episodes with a result")
    ap.add_argument("--base-url", help="an OpenAI-compatible endpoint already serving the model")
    ap.add_argument("--no-serve", action="store_true")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--ctx", type=int, default=49152, help="context per episode, in tokens")
    args = ap.parse_args()
    overrides = {}
    for value in args.param:
        try:
            key, raw = value.split("=", 1)
            overrides[key] = json.loads(raw)
        except (ValueError, json.JSONDecodeError):
            ap.error("--param must be KEY=JSON")
    if args.max_tokens is not None and args.max_tokens < 1:
        ap.error("--max-tokens must be positive")
    if args.tasuke_note and args.agent != "tasuke":
        ap.error("--tasuke-note requires --agent tasuke")

    run_dir = Path(args.out) / (args.run or time.strftime("%Y%m%d-%H%M%S"))
    run_dir.mkdir(parents=True, exist_ok=True)
    chosen = selected(args)
    drv = driver()
    results = []
    if args.agent in ("none", "oracle"):
        run_batch(args, drv, run_dir, args.agent, None, chosen, results)
        return
    if args.agent == "bridge":
        if not (args.runner and args.runner_model):
            ap.error("--agent bridge needs --runner and --runner-model")
        model_cfg = {"name": args.runner_model, "runner": args.runner, "vision": True, "reasoning": args.reasoning}
        run_batch(args, drv, run_dir, f"{args.runner_model}+{args.runner}", model_cfg, chosen, results)
        return
    with open(MODELS_TOML, "rb") as f:
        registry = tomllib.load(f)["models"]
    for name in [m for m in args.models.split(",") if m]:
        m = registry[name]
        base = args.base_url or f"http://127.0.0.1:{args.port}/v1"
        model_cfg = {"name": name, "base_url": base, "params": {**m.get("params", {}), **overrides},
                     "repo": m.get("repo"), "revision": m.get("revision"), "file": m.get("file"),
                     "coords": args.coords or m.get("coords", "pixel"),
                     "vision": m.get("vision", False),
                     "keep_reasoning": (m.get("keep_reasoning", False) if args.keep_reasoning is None else args.keep_reasoning),
                     "max_tokens": args.max_tokens or m.get("max_tokens", 6144), "engine": m["engine"],
                     "tasuke_note": args.tasuke_note,
                     # Where the VM reaches the host's server (omp runs in the VM).
                     "omp_base_url": f"http://10.0.2.2:{args.port}", "marks": args.marks, "desktop_only": args.desktop_only}
        if not args.no_serve:
            subprocess.run(server_cmd() + ["start", name, "--port", str(args.port), "--parallel", str(args.parallel),
                                           "--ctx", str(args.ctx)], check=True)
            bench = subprocess.run(server_cmd() + ["bench", name, "--port", str(args.port), "--concurrency",
                                                   f"1,{args.parallel}"], capture_output=True, text=True)
            (run_dir / f"bench-{name}.json").write_text(bench.stdout)
            print(bench.stdout, flush=True)
        try:
            label = name + {"omp": "+omp", "tasuke": "+tasuke"}.get(args.agent, "") + ("+marks" if args.marks else "") + ("+gui" if args.desktop_only else "") + ("+skill" if args.skill else "")
            run_batch(args, drv, run_dir, label, model_cfg, chosen, results)
        finally:
            if not args.no_serve:
                subprocess.run(server_cmd() + ["stop", "--port", str(args.port)])


if __name__ == "__main__":
    main()
