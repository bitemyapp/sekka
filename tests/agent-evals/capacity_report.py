"""Conservative memory-only projections from capacity.py JSONL records.

Prints Markdown; keep the input JSONL alongside the report. No speed claims for
unmeasured hardware. A ceiling marked >= reached --context-cap, not a measured
architectural limit. Unified estimates use CUDA allocations as a proxy and need
validation on the target backend and its GPU mapping limit.
"""
import argparse
import collections
import json
import math
from pathlib import Path
import re


def envelope(points):
    """A monotone line at or above every observed allocation (MiB)."""
    points = sorted(points)
    slope = max([0] + [(y1 - y0) / (x1 - x0) for (x0, y0), (x1, y1) in zip(points, points[1:])])
    intercept = max(y - slope * x for x, y in points)
    return intercept, slope


def host_envelope(points_by_host, images_by_host):
    """Cover every host without treating a host offset as context growth."""
    curves = {host: envelope(points.items()) for host, points in points_by_host.items()
              if len(points) >= 2}
    if not curves:
        raise ValueError("context growth needs two points on the same host")
    slope = max(s for _, s in curves.values())
    intercept = max(peak - slope * ctx for points in points_by_host.values()
                    for ctx, peak in points.items())
    extra = 0
    for host, images in images_by_host.items():
        points = points_by_host.get(host, {})
        for ctx, peak in images.items():
            if ctx in points:
                baseline = points[ctx]
            elif host in curves:
                a, b = curves[host]
                baseline = a + b * ctx
            else:
                continue
            extra = max(extra, peak - baseline)
    return intercept, slope, extra


def ceiling(intercept, slope, budget, cap):
    tokens = cap if slope == 0 else min(cap, math.floor((budget - intercept) / slope))
    tokens = max(0, tokens // 4096 * 4096)
    if tokens < 8192 or intercept > budget:
        return "—"
    return (">=" if tokens == cap else "") + str(tokens // 1024) + "K"


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("inputs", type=Path, nargs="+")
    ap.add_argument("--context-cap", type=int, default=131072)
    a = ap.parse_args()
    if a.context_cap < 8192 or a.context_cap % 4096:
        ap.error("context-cap must be a multiple of 4096, at least 8192")
    grouped = collections.defaultdict(dict)
    images = collections.defaultdict(dict)
    host_points = collections.defaultdict(lambda: collections.defaultdict(dict))
    host_images = collections.defaultdict(lambda: collections.defaultdict(dict))
    metadata = collections.defaultdict(lambda: {"cpu_mib": None, "checkpoint_mib": 0, "native": a.context_cap})
    for path in a.inputs:
        files = sorted(path.glob("**/measurements.jsonl")) if path.is_dir() else [path]
        for file in files:
            hardware_file = file.parent / "hardware.json"
            fallback_host = (json.loads(hardware_file.read_text()).get("hostname", "unrecorded")
                             if hardware_file.is_file() else "unrecorded")
            for line in file.read_text().splitlines():
                r = json.loads(line)
                if r.get("error"):
                    continue
                model = r["model"]
                argv = r.get("argv", [])
                arg_names = {arg.split("=", 1)[0] for arg in argv}
                if arg_names & {"--n-cpu-moe", "-ncmoe", "--cpu-moe", "-cmoe", "--spec-draft-model"}:
                    continue
                # The alternative Dory cache modes are a separate experiment;
                # never pool distinct per-token cache costs into one curve.
                if any("recurrent_kv_cache_mode=str:last_loop" in x for x in argv):
                    continue
                log = "\n".join(r.get("allocation_log", []))
                log_path = Path(r.get("log", ""))
                if log_path.is_file():
                    log = log_path.read_text(errors="replace")
                cpu = re.findall(r"CPU_Mapped model buffer size\s*=\s*([\d.]+) MiB", log)
                if cpu:
                    metadata[model]["cpu_mib"] = max(metadata[model]["cpu_mib"] or 0, sum(map(float, cpu)))
                partial = re.findall(r"created context checkpoint.*size = ([\d.]+) MiB", log)
                if partial and r["slots"] == 1 and r["kv"] == "q8_0":
                    metadata[model]["checkpoint_mib"] = max(metadata[model]["checkpoint_mib"], max(map(float, partial)))
                native = re.search(r"n_ctx_train\s*=\s*(\d+)", log)
                if native:
                    metadata[model]["native"] = min(metadata[model]["native"], int(native[1]))
                if r.get("context_limit"):
                    metadata[model]["native"] = min(metadata[model]["native"], r["context_limit"])
                if r["slots"] != 1 or r["ubatch"] != 512 or r["kv"] != "q8_0" or r["batch"] != 2048:
                    continue
                ctx = r["total_context"]
                target = images if r.get("image_probe") else grouped
                target[model][ctx] = max(target[model].get(ctx, 0), r["peak_mib"])
                hosts = host_images if r.get("image_probe") else host_points
                points = hosts[model][r.get("execution_host", fallback_host)]
                points[ctx] = max(points.get(ctx, 0), r["peak_mib"])
    def model_envelope(model, points):
        intercept, slope, image_extra = host_envelope(host_points[model], host_images[model])
        return intercept + image_extra, slope
    print("q8 KV; one chat; logical batch 2048, micro-batch 512. GiB are binary. "
          "No automatic expert offload. K means 1024 tokens. ≥ is a projection cap, not proof of long-context quality.\n")
    print("| Model | Measured hosts | 8K GPU GiB | 32K GPU GiB | 64K GPU GiB | KV + workspace growth (KiB/token) | Host weights + 4 partial checkpoints (GiB) |")
    print("|---|---|---:|---:|---:|---:|---:|")
    for model, points in sorted(grouped.items()):
        if not any(len(p) >= 2 for p in host_points[model].values()):
            continue
        intercept, slope, _ = host_envelope(host_points[model], host_images[model])
        measured = [(f"{max(points[c], images[model].get(c, 0))/1024:.2f}"
                     + ("*" if c > metadata[model]["native"] else "")) if c in points else "—"
                    for c in [8192, 32768, 65536]]
        meta = metadata[model]
        host = "—" if meta["cpu_mib"] is None else f"{(meta['cpu_mib'] + 4 * (meta['checkpoint_mib'] + 1))/1024:.2f}"
        print(f"| {model} | " + ", ".join(sorted(host_points[model])) + " | " + " | ".join(measured) + f" | {slope*1024:.1f} | {host} |")
    for unified, sizes in [(False, [8, 10, 12, 16, 24, 32]), (True, [16, 24, 32, 48, 64])]:
        print("\n" + ("Unified/system RAM projections" if unified else "Dedicated VRAM projections") + ":\n")
        print("| Model | " + " | ".join(str(n) + " GiB" for n in sizes) + " |")
        print("|---|" + "---:|" * len(sizes))
        for model, points in sorted(grouped.items()):
            if not any(len(p) >= 2 for p in host_points[model].values()):
                continue
            intercept, slope = model_envelope(model, points)
            meta = metadata[model]
            if unified:
                if meta["cpu_mib"] is None:
                    continue
                # Host-side weights plus four partial snapshots. The reserve
                # below also leaves room for unmodelled host scratch buffers.
                intercept += meta["cpu_mib"] + 4 * (meta["checkpoint_mib"] + 1)
            values = []
            for size in sizes:
                budget = ((size - 8) if unified else (size * .92 - 1.5)) * 1024
                values.append(ceiling(intercept, slope, budget, meta["native"]))
            print(f"| {model} | " + " | ".join(values) + " |")
    print("\nDedicated: 92% of VRAM minus 1.5 GiB for the display. Unified: RAM minus 8 GiB for the system; "
          "also cap this at the GPU's actual mapping limit. Unified adds host-mapped model buffers and four "
          "partial checkpoints to the CUDA process footprint, a conservative proxy rather than a target-backend "
          "measurement. OS memory compression, swap, other applications, image sizes and backend changes can lower "
          "these ceilings. No row estimates a smaller GPU's speed. Extrapolations use the steepest measured "
          "text allocation slope within a host and an intercept that covers every measured host's points, "
          "plus the largest image-encoding overhead relative to a matching host's text baseline. "
          "Displayed allocations are the maximum observed across the named hosts. Image checks used one 1440×900 screenshot; other "
          "image workloads remain unmeasured. All eligible model layers are on the GPU, but the runtime can "
          "still retain host-mapped embeddings. The host column is not total RAM usage: allow additional "
          "tokenizer/runtime scratch and OS memory; explicit expert offload needs more RAM still. An allocation "
          "marked * is above that row's projection cap; it does not extend the supported context limit.")


if __name__ == "__main__":
    main()
