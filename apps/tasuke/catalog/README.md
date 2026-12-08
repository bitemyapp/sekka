# Tasuke's model catalog

`models.toml` lists the models Tasuke can recommend, download and run. Every
entry is a model Sekka's agent evaluations ran ([docs/agent-evals](../../../docs/agent-evals/README.md)),
pinned to the same files, so what a person downloads is what was measured.
`tasuke-models` reads it (`catalog.rs`); its tests check every entry.

## Fields

| Field | Meaning |
|---|---|
| `name`, `maker`, `lineage`, `origin` | Who made the model and what it was built from, and the countries of the makers; the Models page shows all of them, and `[recommend] exclude_lineage` in config.toml hides entries by any of them |
| `license`, `license_note` | The weights' licence, as published |
| `quant` | The quantization and who made the file |
| `roles` | `assistant` (diagnostics and conversation), `desktop` (operating the screen), `fast` |
| `evaluated` | Whether Sekka's evaluations ran it; unevaluated entries rank after evaluated ones |
| `architecture` | `dense` with `params` (billions), or `moe` with total and active parameters and expert layers, for estimating speed and expert offload |
| `expert_layout` | For MoEs, ordered physical block indices and exact routed-expert tensor bytes from the pinned GGUF. The fit sums the actual prefix and translates its MoE-layer count into llama.cpp's first-N-block boundary. Shared experts and separate MTP blocks are excluded. Older catalogs without this field retain the uniform-layer estimate |
| `context` | Default, minimum and maximum context in tokens; a fit shrinks toward the minimum before giving up |
| `kv` | KV cache bytes per token at f16 for the full-attention layers, and for the sliding-window layers with their window, plus any recurrent state; the fit scales them to q8_0, which Tasuke's server uses |
| `compute_buffer_mib` | resident working-memory allowance at the default context and 512 micro-batch: compute/vision scratch plus CUDA allocator overhead, calibrated against process peaks |
| `vision` | Present for models that take images, with `coords`: how the model gives screen points (`pixel`, `norm1000`, `norm1`), measured with `tests/agent-evals/grounding.py` |
| `args`, `offload_args` | Extra llama-server arguments, and those used when experts are moved to system RAM |
| `keep_reasoning`, `sampling`, `template_kwargs` | Request settings the evaluations used for the model |
| `files` | Hugging Face repository, revision, path, size and sha256 of each file; downloads are checked against the sha256 before they are used. `ple` files hold per-layer n-gram embedding tables that are downloaded beside the weights and lazy-loaded off VRAM via mmap |
| `draft` | A draft head for speculative decoding (either an external `draft` file or `embedded = true` when the MTP head lives inside the weights GGUF): its llama-server arguments, the GPU memory it adds at the default context (`mib`), additional bytes per token beyond that context (`growth_per_token`, zero if omitted), and its measured `speedup` on the reference GPU. It drafts only where the model fits whole on a dedicated GPU beside it; an external draft not yet on disk runs without one |
| `scores` | Measured results with their date: `diagnostics` (the bare loop), `diagnostics_omp`, `computer_use` (screenshots) or `computer_use_text` (element lists), and `tasuke`/`computer_use_tasuke` when Tasuke itself was evaluated, with `tasuke_first_turn` (faults fixed before Tasuke asked anything) and `tasuke_harm` (episodes after which the checks found damage); a ranking uses Tasuke's own results only when every evaluated model it ranks has one, and the harnesses' for all of them otherwise, since Tasuke lifts every model it runs |
| `speed` | Single-stream decode and prefill on the reference GPU (`[reference]`), measured; other GPUs are estimated from memory bandwidth |
| `incidents` | Anything an evaluation saw the model do to the machine, in plain words; a model with incidents loses ties |
| `notes` | What the evaluations showed, for people |

`[[default]]` entries are the curated choices: per role, the model(s) to offer
first on machines with at least `min_budget_gib` of room for a model
(92 % of the largest GPU's memory, less 1.5 GiB when it drives a display, or
unified memory less 8 GiB), with the reason shown. Multiple `[[default]]`
entries at the same `min_budget_gib` tier are shown together as co-recommended
choices in catalog order (the first remains the first-run default). From 26 GiB,
Gemma 4 31B (Google, US lineage) and Qwen4 35B-A3B (Alibaba, fastest and highest
scoring) are recommended alongside each other for both assistant and desktop
control; below that the choice is Gemma 4 26B-A4B with explicit expert offload
when needed. An 8 GiB display GPU leaves a 5.86 GiB model budget, so the older 7.7 GiB
measurement does not qualify that placement; the updated fit moves more experts
and requires sufficient system RAM. See the [capacity report](../../../docs/agent-evals/small-models-2026-11.md).
gpt-oss 20B is the curated fast choice. Where a choice
passes over a model that scored better somewhere, its reason names that
model and says why.

## Cloud models

`[[cloud]]` entries are cloud models measured on the same scenarios in their makers' own agents (`run.py --agent bridge`): `id` (the API's, e.g. "claude-sonnet-5-5"), `provider` (`anthropic` or `openai`), `name`, `maker`, `origin`, `harness` (the agent, e.g. "Claude Code"), `date`, `faults` and `desktop` tallies counted as `tasuke` and `computer_use_tasuke` are, `harm`, and `notes`. They have no files or fit, and the recommendations don't rank them: Compare Models shows them, and a person can use one through their own account (`tasuke use anthropic/claude-sonnet-5-5`). Their speed is whatever this computer times (`tasuke bench`).

## Draft heads

Gemma 4's multi-token-prediction heads, from bartowski's GGUFs of Google's
release, draft tokens that the model itself checks, so its answers don't
change. Measured on the RTX 5090 with one slot and the model's own
sampling (three prompts twice, 256 tokens each): Gemma 4 31B 72 → 119
tokens/s drafting 3 (114 drafting 2), 26B-A4B 250 → 343 drafting 2 (299
drafting 3); the extra GPU memory is llama-server's at 64K with and
without the draft. With 24 layers' experts on the processor (the older profile
that did not reserve display memory) 26B-A4B went from 60 to 62 tokens/s drafting 2 and 55
drafting 3, within noise or worse, and the draft took GPU memory the
experts would use, so fit doesn't draft there. Inside Tasuke, Gemma 4 31B
with its draft was run on the held-out scenarios like every model
(`docs/agent-evals/tasuke.md`).

## Adding a model

Run it through the evaluations first (`tests/agent-evals`), then add its
entry with the same files, the scores and any incidents, and a note that a
person can act on. `cargo test -p tasuke-models` checks the catalog parses
and every entry is complete.

## Context and batch capacity

The fit uses q8_0 KV (34 bytes per block of 32 values, 0.53125 of f16), a
2,048-token logical prefill batch and a 512-token physical micro-batch. Full
attention grows with context. Sliding attention allocates the window plus the
micro-batch, padded to 256 cells in the pinned llama.cpp. Hybrid recurrent state
is a separate, fixed allowance; active MoE parameter count does not shrink the
weights or KV that must be stored.

Expert-offload presets may prefer a larger micro-batch. The fit now costs that
batch and emits the batch it chose; it may choose 512 when 2,048 leaves too little
memory. The working allowance grows by 25% per additional 512 micro-batch tokens,
a conservative envelope of the 128/512/2,048 probes; smaller batches retain the
base allowance because vision/recurrent buffers do not all shrink. Contexts
beyond the default grow this allowance separately. The November 11 report
records the measured allocations and uncertainty on other backends.
The planner also accounts for interleaved MoE blocks and unequal expert sizes.
For example, Lightning has 23 expert-bearing blocks among 52 physical blocks;
moving its first 17 MoE layers requires `--n-cpu-moe 39`, not 17. The measured
`--n-cpu-moe 40` profile moves the same 17 layers because block 39 has no experts.
All eight catalog MoEs have layouts extracted from their SHA-256-verified GGUFs.
That metadata correction does not add new runtime allocation or quality evidence
for the older models.
The separate host prompt cache is disabled, and partial context checkpoints are
bounded to four per slot. Their SWA/recurrent state is included in unified/CPU
memory and expert-offload RAM estimates. The model's active slot still reuses its
prompt prefix.

External Gemma draft heads have their own growing cache. Matched-host 32K/64K/128K
probes add 708/996/1,572 MiB for Gemma31 and 508/668/988 MiB for Gemma26.
The catalog rounds the default allowance upward with a 32 MiB margin, retains
that allowance below 64K, and adds 9/5 KiB per token above 64K respectively.
The fit and the displayed memory ceiling both include this context-dependent
cost; the head is dropped if only the main model fits. The higher-context
allowances are memory estimates, not new draft-speed or task-quality claims.

Model cards show an estimated context ceiling for resident GPU/unified placement,
or the planned context and batch for expert offload. These are memory estimates,
not promises of constant latency. The recommendation budget uses total memory
with reserves; another application's current usage can leave less available.
The measured CUDA runtime allocates KV for the configured pool at load time,
with automatic fitting disabled. A long conversation consumes that pool and may
require Tasuke's explicit context summarization; these probes did not show a
mid-session move of KV to the CPU. Physical allocation and OS paging on other
backends still need validation, particularly on unified-memory machines.
