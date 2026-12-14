"""Measure a pinned model's resident memory and short/long-context speed.

One server at a time; only processes started here are stopped. Context is the
TOTAL KV pool; slots are concurrent sequences, batch/ubatch are prefill tokens.
No automatic fit/offload or context shifting: a failed configuration is data.
Use --contexts 8192,32768,65536 first, then vary --ubatches for one context.
Requires NVIDIA's nvidia-smi. This measures allocations on this GPU, not
performance on a smaller card or on a unified-memory backend.
"""
import argparse
import base64
import concurrent.futures
import json
import hashlib
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(Path(__file__).resolve().parent))
import serve


def post(port, path, body):
    req = urllib.request.Request(f"http://127.0.0.1:{port}/{path}",
                                 data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(req, timeout=300) as r:
            return json.load(r)
    except urllib.error.HTTPError as e:
        raise RuntimeError(f"HTTP {e.code}: {e.read(4096).decode(errors='replace')}") from e


def memory(pid):
    return serve.cuda_memory(pid) or 0


def rss(pid):
    """Host RSS includes mapped weights; it is not additive to GPU usage on UMA."""
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1]) / 1024
    except FileNotFoundError:
        pass
    return 0


def measure(m, a, ctx, ubatch):
    if serve.health(a.port):
        raise RuntimeError(f"port {a.port} already has a healthy server; refusing to replace it")
    tag = f"{m['name']}-c{ctx}-u{ubatch}-s{a.slots}-{a.kv}"
    log = a.out / (tag + ".log")
    if log.exists():
        log = a.out / (tag + f"-{time.time_ns()}.log")
    extra = ["--fit", "off", "--verbosity", "4", "--batch-size", str(a.batch), "--ubatch-size", str(ubatch),
             "--cache-ram", "0", "--no-context-shift", *a.extra]
    argv = serve.llama_command(m, a.port, a.slots, ctx // a.slots, extra, total=ctx, kv=a.kv)
    record = {"model": m["name"], "revision": m["revision"], "file": m["file"], "started": time.time(),
              "execution_host": socket.gethostname(),
              "total_context": ctx, "slots": a.slots, "batch": a.batch, "ubatch": ubatch,
              "kv": a.kv, "argv": argv, "log": str(log), "probes": []}
    if m.get("context_limit"):
        record["context_limit"] = m["context_limit"]
    peak = [0, 0]
    done = threading.Event()
    with log.open("w") as f:
        proc = subprocess.Popen(argv, stdout=f, stderr=subprocess.STDOUT)
        def poll():
            while not done.wait(.2):
                peak[0] = max(peak[0], memory(proc.pid))
                peak[1] = max(peak[1], rss(proc.pid))
        thread = threading.Thread(target=poll, daemon=True)
        thread.start()
        try:
            deadline = time.monotonic() + 180
            while not serve.health(a.port):
                if proc.poll() is not None:
                    raise RuntimeError(f"server exited {proc.returncode}")
                if time.monotonic() > deadline:
                    raise RuntimeError("server startup timed out")
                time.sleep(.5)
            record["loaded_mib"] = memory(proc.pid)
            if not record["loaded_mib"]:
                raise RuntimeError("no NVIDIA process allocation; CPU fallback or unavailable telemetry")
            record["loaded_host_rss_mib"] = rss(proc.pid)
            # Exact token counts, no tokenizer-dependent approximation. Native
            # completion measures allocation/latency, not chat correctness.
            seed = post(a.port, "tokenize", {"content": "systemd service log entry: state active; result success.\n"})["tokens"]
            for count in (1024, min(a.long_tokens, ctx // a.slots - 512)):
                prompt = (seed * (count // len(seed) + 1))[:count]
                def complete(_):
                    return post(a.port, "completion", {"prompt": prompt, "n_predict": 128,
                                "temperature": 0, "ignore_eos": True, "cache_prompt": False})
                with concurrent.futures.ThreadPoolExecutor(a.slots) as pool:
                    replies = list(pool.map(complete, range(a.slots)))
                record["probes"].append({"input_tokens": count,
                    "timings": [r.get("timings") for r in replies], "resident_mib": memory(proc.pid),
                    "host_rss_mib": rss(proc.pid)})
            if a.growing_turns:
                record["growing_turns"] = []
                for turn in range(a.growing_turns):
                    count = min(1024 + turn * 2048, ctx // a.slots - 512)
                    prompt = (seed * (count // len(seed) + 1))[:count]
                    reply = post(a.port, "completion", {"prompt": prompt, "n_predict": 16,
                        "temperature": 0, "ignore_eos": True, "cache_prompt": True})
                    record["growing_turns"].append({"input_tokens": count, "timings": reply.get("timings"),
                        "resident_mib": memory(proc.pid), "host_rss_mib": rss(proc.pid)})
            if a.image:
                png = a.image.read_bytes()
                reply = post(a.port, "v1/chat/completions", {"model": m["name"], "max_tokens": 64,
                    "temperature": 0, "messages": [{"role": "user", "content": [
                        {"type": "text", "text": "Describe the visible desktop controls."},
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64," + base64.b64encode(png).decode()}}
                    ]}]})
                record["image_probe"] = {"path": str(a.image), "sha256": hashlib.sha256(png).hexdigest(),
                    "usage": reply.get("usage"), "resident_mib": memory(proc.pid), "host_rss_mib": rss(proc.pid)}
        except Exception as e:
            record["error"] = str(e)
        finally:
            done.set()
            thread.join()
            proc.terminate()
            try:
                proc.wait(15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    record["peak_mib"] = peak[0]
    record["peak_host_rss_mib"] = peak[1]
    record["allocation_log"] = [line for line in log.read_text(errors="replace").splitlines()
        if re.search(r"buffer size|size =.*MiB|offloaded .* layers|n_ctx |n_ctx_train|n_ctx_per_seq|n_batch|n_ubatch|n_swa|context checkpoint", line)]
    return record


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("models", nargs="+")
    ap.add_argument("--contexts", default="8192,32768,65536")
    ap.add_argument("--ubatches", default="512")
    ap.add_argument("--batch", type=int, default=2048)
    ap.add_argument("--slots", type=int, default=1)
    ap.add_argument("--long-tokens", type=int, default=24576)
    ap.add_argument("--growing-turns", type=int, default=0, help="also grow one cached prompt by 2048 tokens each turn")
    ap.add_argument("--image", type=Path, help="also encode this PNG screenshot (vision models only)")
    ap.add_argument("--kv", default="q8_0", choices=["f16", "q8_0", "q4_0"])
    ap.add_argument("--port", type=int, default=18119)
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("--extra", nargs=argparse.REMAINDER, default=[], help="remaining arguments go to llama-server")
    a = ap.parse_args()
    if a.slots < 1 or a.batch < 1 or a.long_tokens < 1 or a.growing_turns < 0:
        ap.error("slots, batch and long-tokens must be positive")
    contexts = [int(x) for x in a.contexts.split(",")]
    ubatches = [int(x) for x in a.ubatches.split(",")]
    if any(c // a.slots < 2048 or c % a.slots for c in contexts):
        ap.error("context must divide evenly into slots, with at least 2048 tokens per slot")
    if any(u < 1 or u > a.batch for u in ubatches):
        ap.error("ubatch must be positive and no larger than batch")
    a.out.mkdir(parents=True, exist_ok=True)
    version = subprocess.run([os.environ.get("SEKKA_LLAMA_SERVER", "llama-server"), "--version"], capture_output=True, text=True)
    metadata = {"runtime": version.stdout + version.stderr, "hostname": os.uname().nodename,
                "gpu": subprocess.run(["nvidia-smi", "--query-gpu=name,memory.total,driver_version",
                    "--format=csv"], capture_output=True, text=True).stdout}
    (a.out / "hardware.json").write_text(json.dumps(metadata, indent=2))
    for name in a.models:
        m = serve.model(name)
        for ctx in contexts:
            for ubatch in ubatches:
                r = measure(m, a, ctx, ubatch)
                with (a.out / "measurements.jsonl").open("a") as f:
                    f.write(json.dumps(r) + "\n")
                print(json.dumps({k: v for k, v in r.items() if k not in ("argv", "allocation_log")}), flush=True)


if __name__ == "__main__":
    main()
