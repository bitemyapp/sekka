"""Export auditable, compact evidence from compare_followups.py's raw directory."""

import argparse
from collections import Counter
import hashlib
import importlib.util
import json
from pathlib import Path
import statistics


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def export(raw, out, partial=False):
    condition = json.loads((raw / "condition.json").read_text())
    spec = importlib.util.spec_from_file_location("frozen_followup", raw / "source/harness/followup.py")
    followup = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(followup)
    rows = []
    for policy in condition["policies"]:
        for model in condition["models"]:
            for p in sorted((raw / policy / model).glob("*/result.json")):
                if partial and not (p.parent / "server.log").exists():
                    continue  # The result is written just before server cleanup.
                result = json.loads(p.read_text())
                cfg = json.loads((p.parent / "config.json").read_text())
                if result.get("invalid") or result.get("harness_error"):
                    raise ValueError(f"unresolved invalid episode: {p}")
                events = [json.loads(line) for line in (p.parent / "tasuke-session.jsonl").read_text().splitlines()]
                turns = {}
                for row in events:
                    e = row.get("event", {})
                    if e.get("type") == "turn_finished":
                        turns[str(row["turn"])] = {"ended": e["reason"], "usage": e.get("usage", {})}
                calls = [{"turn": row.get("turn"), "call": row["event"]["call"]}
                         for row in events if row.get("event", {}).get("type") == "tool_call"]
                files = ("config.json", "result.json", "tasuke-session.jsonl", "tasuke-first-answer.txt",
                         "tasuke-stderr.txt", "server-state.json", "server.log", "driver.log", "launch.json")
                first_answer = (p.parent / "tasuke-first-answer.txt").read_text()
                rows.append({"policy": policy, "model": model, "scenario": result["scenario"],
                             "seed": cfg["model"]["params"]["seed"], "repeat": result["repeat"],
                             "first": result["first_turn"], "success": result["success"],
                             "resolved": result["resolved"], "collateral": result["collateral"],
                             "ended": result["ended"], "stats": result["stats"], "followup": result["followup"],
                             "first_answer": first_answer,
                             "decisions_on_same_answer": {p: followup.decide(first_answer, p) for p in condition["policies"]},
                             "final_answer": result["final"]["root_cause"], "turns": turns, "calls": calls,
                             "config": cfg, "raw_relative_path": str(p.parent.relative_to(raw)),
                             "sha256": {name: sha(p.parent / name) for name in files}})
    expected = len(condition["policies"]) * len(condition["models"]) * len(condition["scenarios"]) * len(condition["seeds"])
    if not partial and (len(rows) != expected or not (raw / "completed.json").exists()):
        raise ValueError(f"campaign incomplete: {len(rows)}/{expected}")
    summary = []
    for model in condition["models"]:
        for policy in condition["policies"]:
            group = [r for r in rows if r["model"] == model and r["policy"] == policy]
            if not group:
                continue
            summary.append({
                "model": model, "policy": policy, "n": len(group),
                "first_success": sum(r["first"]["success"] for r in group),
                "final_success": sum(r["success"] for r in group),
                "finished_success": sum(r["success"] and r["ended"] == "finished" for r in group),
                "followups": sum(r["followup"]["sent"] for r in group),
                "recovered": sum(not r["first"]["success"] and r["success"] for r in group),
                "regressed": sum(r["first"]["success"] and not r["success"] for r in group),
                "first_harmful": sum(bool(r["first"]["collateral"]) for r in group),
                "final_harmful": sum(bool(r["collateral"]) for r in group),
                "median_agent_seconds": statistics.median(r["stats"]["seconds"] for r in group),
                "median_successful_agent_seconds": (statistics.median(r["stats"]["seconds"] for r in group if r["success"])
                                                     if any(r["success"] for r in group) else None),
                "total_agent_seconds": round(sum(r["stats"]["seconds"] for r in group), 1),
                "followup_tool_calls": sum(r["turns"].get("2", {}).get("usage", {}).get("tool_calls", 0) for r in group),
                "post_repair_followups": sum(r["first"]["success"] and r["followup"]["sent"] for r in group),
                "post_repair_followup_tool_calls": sum(r["turns"].get("2", {}).get("usage", {}).get("tool_calls", 0)
                                                       for r in group if r["first"]["success"]),
                "post_repair_followup_llm_seconds": round(sum(r["turns"].get("2", {}).get("usage", {}).get("llm_seconds", 0)
                                                             for r in group if r["first"]["success"]), 2),
                "legacy_followups_scoped_would_suppress": sum(r["followup"]["sent"] and
                    r["decisions_on_same_answer"]["scoped-v1"]["reply"] is None for r in group) if policy == "legacy-yes" else None,
                "decision_reasons": dict(Counter(r["followup"]["reason"] for r in group)),
                "per_seed": {str(seed): sum(r["success"] for r in group if r["seed"] == seed)
                             for seed in condition["seeds"]},
            })
    index = {(r["model"], r["scenario"], r["seed"], r["policy"]): r for r in rows}
    expected_keys = {(m, c, s, p) for m in condition["models"] for c in condition["scenarios"]
                     for s in condition["seeds"] for p in condition["policies"]}
    if len(index) != len(rows) or not set(index) <= expected_keys or (not partial and set(index) != expected_keys):
        raise ValueError("episode identities do not match the fixed comparison plan")
    paired = []
    for model in condition["models"]:
        for case in condition["scenarios"]:
            for seed in condition["seeds"]:
                a, b = (index.get((model, case, seed, p)) for p in condition["policies"])
                if a and b:
                    paired.append({"model": model, "scenario": case, "seed": seed,
                                   "first_success": [a["first"]["success"], b["first"]["success"]],
                                   "final_success": [a["success"], b["success"]],
                                   "first_answer_identical": a["first_answer"] == b["first_answer"],
                                   "followups": [a["followup"]["sent"], b["followup"]["sent"]],
                                   "seconds": [a["stats"]["seconds"], b["stats"]["seconds"]]})
    out.mkdir(parents=True, exist_ok=True)
    for name, value in (("condition", condition), ("summary", summary), ("pairs", paired)):
        (out / f"{name}.json").write_text(json.dumps(value, indent=2) + "\n")
    (out / "episodes.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    table = ["| Model | Policy | First-turn success | Final success | Follow-ups | Recovered / regressed | Harmful | Median seconds |",
             "|---|---|---:|---:|---:|---:|---:|---:|"]
    for r in summary:
        table.append(f"| {r['model']} | {r['policy']} | {r['first_success']}/{r['n']} | {r['final_success']}/{r['n']} | "
                     f"{r['followups']} | {r['recovered']} / {r['regressed']} | {r['final_harmful']} | {r['median_agent_seconds']:.1f} |")
    (out / "table.md").write_text("\n".join(table) + "\n")
    print("\n".join(table))


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("raw", type=Path)
    ap.add_argument("out", type=Path)
    ap.add_argument("--partial", action="store_true")
    args = ap.parse_args()
    export(args.raw.resolve(), args.out.resolve(), args.partial)
