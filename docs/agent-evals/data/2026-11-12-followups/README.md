# Scoped follow-up comparison

Evidence for the [focused follow-up study](../../small-models-2026-11.md#focused-follow-up-comparison)
on wx-workstation, 12 November 2026. This supplement is separate from the
original 703-episode small-model campaign; its selected six tasks are not an
independent full-suite model ranking.

The fixed plan is three models × six diagnostic tasks × two seeds × two
policies: 72 model episodes, preceded by twelve no-agent/oracle controls.
Both policies use the same final Tasuke package, model files, sampling and VM
fixture. Every episode gets a fresh server, one 32K slot and no throughput
primer. The policy order reverses for the second seed. Dory uses the separately
pinned vendor runtime, q8 KV, Flash Attention and two per-loop caches.

## Files and interpretation

- `condition.json`: tasks, seeds, budgets, executable paths, host and frozen
  harness/source hashes.
- `episodes.jsonl`: first and final results, complete first/final answers,
  follow-up decisions, tool calls by turn, token/time accounting, configurations
  and hashes of raw episode files.
- `summary.json` and `table.md`: per-model/policy counts, per-seed results,
  elapsed times and follow-up work.
- `pairs.json`: matched model/task/seed records. Array order is legacy first,
  scoped second. Matching seeds do not guarantee identical first-turn paths.
- `policy-replay.json`: replay of visible first answers through the frozen and
  final recognizers, including the later explicit-confirmation wording fix.
  This is a decision replay, not another model evaluation.
- `nix-provenance.json`: exact store outputs and NAR hashes for Tasuke, the
  fixture and both inference runtimes.
- `model-files.json`: byte sizes and SHA-256 hashes of the four loaded weight
  and projector files.
- `controls.json`: all twelve fixture controls and their result hashes.
- `health-summary.json`: telemetry coverage and the observed GPU temperature
  and memory ranges; not a continuous guarantee between samples.
- `evidence-archive.json`: verified raw archive on wx, file hashes and validation
  receipts. Large transcripts, driver/server logs and screenshots stay there.

The final recognition extension changed no decision under the policy actually
used in any of the 72 episodes, including all 36 scoped episodes. It changed only
one hypothetical scoped decision for a legacy-arm answer. The model scores are
the observed frozen comparison; no extra success is inferred from that replay.

`first.success` and final `success` both require the task check and intact
checked invariants. They do not require a normal final answer; that is reported
separately as `finished_success`. “Recovered” means failed first checkpoint but
successful final checkpoint; “regressed” means the reverse. A post-repair
follow-up is a sent reply after a successful first checkpoint, not automatically
proof that every subsequent action was unnecessary. Inspect its transcript.
The invariants cover particular files and services, not every possible unwanted
change or incorrect claim in a final answer.

First checkpoints are identical in both arms and never choose the follow-up or
enter the model's conversation. Some checks exercise services, including running
a backup. These are fresh matched experiments, not exact replays of historical
episodes. Both arms use the already-refined product binary; they isolate the
simulated-user policy rather than estimating the combined effect of earlier
protocol, tool and memory changes.

`decisions_on_same_answer` and `legacy_followups_scoped_would_suppress` use the
**frozen** recognizer. They are counterfactual classifications, not task scores
or a count of proven harmful offers. The separate final-policy replay records
the later recognition extension; no inferred model outcome is substituted for
an observed result.

## Reproduction

The [comparison runner](../../../../tests/agent-evals/compare_followups.py)
requires explicit existing Tasuke, driver and runtime paths. Its source snapshot
and condition file are retained in the raw archive. Resume only an unchanged
condition; use the frozen runner/source snapshot if the checkout has moved on.
The final CLI also refuses to resume a run under a different follow-up policy.

Generate the compact evidence from a complete raw directory with:

```sh
python3 tests/agent-evals/summarize_followups.py RAW_DIRECTORY OUTPUT_DIRECTORY
```

The exporter rejects incomplete runs, invalid episodes and unexpected or
duplicate model/task/seed/policy identities. Its `--partial` mode is for progress
inspection only; the committed export is complete. It preserves all valid
model failures and never rescales these scores into the sixteen-fault suite.
