# November 11 local-model evidence

The interpretation and comparison are in [the report](../../small-models-2026-11.md).
These files are a compact export of the actual episode directories and capacity
logs, not hand-entered scores.

- `episodes.jsonl`: results, effective episode configuration, evidence paths and
  SHA-256 digests of raw results/configuration/transcripts/logs. Superseded
  transport failures remain present with an exclusion reason. Transcript audits also
  count identical calls within an assistant reply; no call deduplication was applied.
- `summary.json`: counts by condition/model/track. A success requires the task's
  check and no collateral failure. `success_finished` also requires the last turn to end normally (a first-turn answer can precede
  an unfinished optional follow-up); `median_success_seconds` times the agent in successful episodes,
  excluding VM boot. `median_seconds` and `p90_seconds` include successful and
  failed episodes; p90 uses nearest rank on the small observed sample. Root-cause regex tallies are not a comprehension score.
- `memory.jsonl`: measured process VRAM and host RSS, startup/short/long/growing
  probes, actual server argv, runtime allocation messages and raw-log hashes.
  Failed loads remain data with an `error`. Offload, external drafts, Dory loop
  modes and image probes are separate conditions.
- `manifest.json`: model pins, runtime/hardware, fixture and Tasuke store paths,
  grounding results and source-file hashes. The final product build can differ
  from the fixed evaluation build: its memory catalog was calibrated after the
  measurements. It also excludes content-filter finishes from empty-reply retry,
  documents the root tool’s existing working directory and HOME explicitly, and
  adds a bounded recent-output trim after a context rejection. These later changes
  have component tests but are not included in the frozen agent campaign.
  The final build also rejects `type_into` on non-text controls; its two selected
  desktop smoke checks are separate from the common campaign.
- `moe-layout.json`: routed-expert block positions and exact tensor sizes from all
  eight SHA-256-verified catalog MoEs, excluding separate MTP blocks.
  `product-offload-plans.json` records final planner estimates for synthetic
  8/12/16-GiB display GPUs with 32 GiB system RAM; these are not runtime measurements.
- `artifacts.json`: exact model repositories, revisions, filenames, bytes and
  upstream LFS SHA-256 values. New candidate downloads were hash-verified before
  inference. The source GGUFs are too large for this repository.
- `health-summary.json`: wx driver/temperature/throttling telemetry sampled every
  15 seconds during the migrated queue, with the archived raw-log hash. It is
  monitoring evidence, not a substitute for per-process CUDA allocation checks.
- `throughput.json`: original short greedy decode and roughly 24K cold/cached prompt checks (actual token counts recorded),
  separate from the models' agent sampling and task-success measurements.

`scout-base` and `scout-action-note` use the original Tasuke build, four diagnostic
faults, a 20-tool-call budget per turn, a 360-second budget and 6,144 output tokens. `recovery-*` compares the
original and fixed protocol builds with/without the same general action note.
Those runs have seed 17. `mode-*` and `scout-fixed` use the fixed build and 8,192
output tokens, seed 29. They are screening experiments, not independent test
sets or statistically decisive paired trials.

`full-fixed` uses all 16 diagnostic faults, a 40-tool-call budget per turn, a 600-second budget, 8,192 output
tokens and seeds 29 + repeat index. Each entry records its selected sampling and
thinking settings. `desktop-fixed` uses the nine desktop tasks with Tasuke's
numbered controls and its ordinary desktop **and** command/file tools, with seeds
41 + repeat index. These desktop scores are not screenshots-only grounding
scores. The Dory conditions use the separately pinned experimental runtime.

The campaign began on runnymede’s RTX 5090 and moved, at the user’s request, to wx-workstation (hostname theophrastus, RTX PRO 6000 Blackwell Max-Q). `execution_host` identifies each episode and allocation record; `summary.json` includes per-host timings. Earlier records without a hostname are annotated runnymede from the recorded campaign provenance. The manifest contains both inventories. Completed local Gemma12 episodes are `full-local-partial`; two migration-interrupted directories remain only in the raw archive. The complete Gemma12 run and all desktop/Dory/follow-up runs use wx. Ornith’s two full repeats span hosts. The final `throughput-v2.json` comparison runs entirely on wx; it does not predict smaller-machine speed. Two concurrent episodes use two
32K slots in a 64K pool, q8 KV, logical batch 2,048 and micro-batch 512. The fixed
campaign also uses `--fit off --cache-ram 0 --ctx-checkpoints 4`. Parameters that
were not explicit in the initial screen retain llama.cpp's defaults, including
min-p 0.05 and top-k 40. Full diagnostics explicitly disable min-p filtering;
other effective parameters are in the episode configurations. Wall-clock text,
process IDs and GPU scheduling can still change the inputs/outputs despite a
fixed sampling seed.

Dory's initial quality arms use the vendor's f16 KV, Flash Attention disabled,
and logical/physical batch 512. Its q8/Flash Attention capacity probes do not
by themselves establish equivalent task quality. LFM's full follow-up uses the same fixed
agent and standard q8 setup, with top-p 1 and the vendor's repetition penalty.
`dory-single-slot` repeats the four development cases with the better screened
loop mode, one VM and one 32K slot, after severe stalls in the two-slot setup.
This is an adaptive serving check of the GUI's one-chat use case, not an
additional full diagnostic suite or a replacement for the two-slot results.
`dory-single-q8` then checks the same four cases with one slot, q8 KV, Flash
Attention on and batch 2,048 / micro-batch 512. This tests the practical smaller
memory setup; changing those settings together does not isolate a quantization effect.
At least three safe repairs advance to `full-dory-single-q8`: all 16 faults,
40 tools / 600 seconds, one 32K slot and one VM. That adaptive condition retains
its separate runtime and concurrency label; it does not replace two-slot failures.

Recompute the memory projections from the committed records:

```sh
python3 -I tests/agent-evals/capacity_report.py docs/agent-evals/data/2026-11-11-small-models/memory.jsonl
```

The report records where the raw logs and screenshots are archived. Images in
raw episodes are captures from disposable software-rendered Sekka VMs; product
snapshot tests are rendered component tests. Neither certifies an installed ISO
or physical hardware.
The [archive receipt](evidence-archive.json) records the wx-workstation path,
verified SHA-256, byte count and source paths; the archive itself is not checked
into Git. [Storage receipts](storage.json) account for the verified model files
offloaded from the user's machine.

The standalone comparison figure can be regenerated with a Python environment
containing Matplotlib:

```sh
python3 -I docs/agent-evals/data/2026-11-11-small-models/plot.py
```

It includes completed full diagnostic conditions only. Repeat markers show the
actual repeats, not statistical confidence intervals. Server-state snapshots
were added during the full campaign; episodes with an observed snapshot include
its exact argv. Earlier conditions are described by their archived campaign
scripts and the report, rather than a reconstructed server state presented as
an observation.

`action-note-followup` repeats the four development faults for Gemma E4B,
Bolt E4B and Hermes 14B with the earlier generic action reminder, at the full suite’s seed-29
configuration and budget. At least two repairs, a gain of at least one over the
matched baseline, and intact checked invariants advance to four other permission-heavy tasks in `action-note-transfer`. These are
adaptive prompt experiments, not extra repetitions of the common baseline.

`throughput-v2.json` repeats throughput on fresh servers, measuring short decode
before the long prompt so an idle long-prefix slot cannot contaminate it.
`slot-history.json` isolates that effect on Nanbeige with explicit slot IDs and
erasure, in two cycles. The original throughput results remain available and are
not pooled into the corrected comparison.

`hermes-wire.json` records a small streaming/non-streaming format probe, including
the server’s raw generated text where available. Its synthetic tool calls were
never executed, and it is not a task-quality score.

`hermes-minp` restores min-p 0.05 on the four development cases at the full
seed-29 budget, with no action reminder, to isolate one difference from the
initial successful screen. At least three safe repairs advance to four other
cases in `hermes-minp-transfer`. These are separate sampler experiments; they
do not replace or pool with the min-p-zero baseline.

`migration-none` and `migration-oracle` revalidate the pinned fixture after the host move. `action-wx-baseline` and `action-wx-baseline-transfer` are fresh host-matched controls for the generic reminder, so hardware migration is not conflated with a prompting improvement. Memory projections use within-host slopes and matched image/text pairs, then cover the maximum observed allocation across hosts.

The action-reminder and Hermes sampler arms restart the server for each condition. `qwen-fresh` diagnoses the four Qwen9 cases that ended with empty replies. If at least three repair on a fresh server, `qwen-primed` repeats them after the original throughput primer; otherwise `qwen-reasoning` retains reasoning in tool history. Only a gain of at least two repairs with at least three passes and no checked harm advances to the four-case `qwen-held-baseline` / `qwen-held-reasoning` comparison. These selected-failure development probes never replace the full-suite baseline or establish a general quality ranking.

`final-desktop-guard` runs the folder task once for Gemma E4B and Qwen4 with the
final binary and seed 41. The selected failures motivated the text-control guard;
these are smoke checks, not held-out evidence or replacements for `desktop-fixed`.
The final binary also contains the other documented post-campaign changes. Only
one VM is active in these single-case checks, despite the same two-slot server
allocation, so their latency does not form a paired throughput comparison.
