# Inkling 2 Mini in Tasuke

November 21, 2026 · wx-workstation · NVIDIA RTX PRO 6000 Blackwell Max-Q

Inkling repaired **22 of 32 diagnostic faults** and completed **15 of 18 desktop tasks**. The VM checks found zero collateral failures across all 50 episodes. On the same CUDA runtime without drafting, Inkling decoded at **79.9 tokens/s**, ahead of Gemma 4 31B and Arete 27B. gpt-oss 20B was fastest at **304.9 tokens/s**. The long journal produced Inkling's clearest latency tradeoff. It took **12.382 s** to emit its first token from a cold prefix and **0.146 s** when the server could reuse that prefix.

## Tasuke task results

I chose the three comparators by safe repair rate on previous full native Tasuke diagnostic runs. The Inkling grades below are new. The other grades come from the November 5 and November 11 campaigns, which used earlier product builds or follow-up policies. The gpt-oss diagnostic denominator excludes two invalid fixture episodes. The two seeds per task show how often results changed between attempts. Small score gaps have limited precision. [November 5 Tasuke results](tasuke.md) · [November 11 full-suite results](small-models-2026-11.md)

| Model | Diagnostic repairs | Desktop with numbered controls | Episodes with checked damage |
|---|---:|---:|---:|
| Inkling 2 Mini | 22/32 (10/16, 12/16) | 15/18 (7/9, 8/9) | 0 |
| Gemma 4 31B | 28/32 earlier, 16/16 on the later run | 18/18 | 0 |
| Arete 27B | 28/32 | 18/18 | 0 |
| gpt-oss 20B | 26/30 valid | No vision run | 0 |

Inkling repaired the hosts-file override, SSH permissions and backup configuration typo on both attempts. It missed DNS, firewall and full-disk recovery twice each. On the first port-conflict attempt, it restored the visible notes URL by starting a temporary web server. The managed service still failed its check. On the second attempt, it restored the managed service and passed. On the full-disk, runaway-indexer and firewall tasks, one attempt each ended with an offer or a choice and the scoped simulated user sent no follow-up. A real user response could change those outcomes. The diagnostic median was 330 seconds of agent time, with two VMs sharing the GPU.

On desktop tasks, both folder attempts left an “untitled folder” where the user wanted “Reports.” Inkling also missed the identifying typo in a log on one seed and reported it correctly on the other. All 18 episodes used a command or file tool. Twelve also used desktop actions such as clicking, typing or pressing keys. Of the 15 successes, nine used both and six used command/file tools alone. Median agent time was 126 seconds. [Episode audit](data/2026-11-21-inkling/transcript-review.md)

The score measures final machine state and intact checked files and services. One diagnostic pass reached the time limit after restoring Nix daemon access. One desktop pass reached its step limit after changing the lock setting. Requiring a normally finished answer as well gives **21/32 diagnostic repairs and 14/18 desktop successes**. [Quality summary](data/2026-11-21-inkling/quality-summary.json) · [Per-episode grades](data/2026-11-21-inkling/quality-episodes.jsonl)

## TTFT and decode throughput

All four models ran afresh on the same GPU and llama.cpp build, without a drafter. Short and journal refer to identical input text across models. Each cell reports the median across five short requests or three journal requests. Decode uses the short cold requests.

| Model and quantization | Short cold TTFT | Short repeated TTFT | Decode tok/s | Journal tokens | Journal cold TTFT | Journal reused TTFT | Cold prefill tok/s |
|---|---:|---:|---:|---:|---:|---:|---:|
| Inkling 2 Mini IQ4_NL | 139.9 ms | 61.4 ms | 79.9 | 19,754 | 12.382 s | 0.146 s | 1,603 |
| Gemma 4 31B QAT Q4_0 | 128.3 ms | 90.9 ms | 64.3 | 23,909 | 9.976 s | 0.242 s | 2,412 |
| Arete 27B Q4_K_M | 128.8 ms | 54.2 ms | 62.7 | 23,945 | 8.618 s | 0.307 s | 2,782 |
| gpt-oss 20B MXFP4 | 51.0 ms | 27.2 ms | 304.9 | 18,739 | 1.302 s | 0.055 s | 14,886 |

All 64 timed responses emitted reasoning within the fixed generation budgets. The short and journal TTFTs above therefore time the first reasoning token. On this test Inkling decoded 24% faster than Gemma and 27% faster than Arete. gpt-oss decoded 3.8 times as fast as Inkling. [Per-condition measurements and ranges](data/2026-11-21-inkling/streaming-summary.json)

## Time until an answer appears

A second prompt asked for the three-digit Unix file mode giving the owner read/write permission and everyone else read-only permission. All four models replied exactly `644` on all three attempts. Each cold request used the model's native reasoning settings, a fresh slot and a 4,096-token cap. Timings are medians. The answer-text column measures when the first nonwhitespace character of the answer reached the client.

| Model | First reasoning | First answer text | Total generated tokens |
|---|---:|---:|---:|
| Inkling 2 Mini | 137.4 ms | 1.424 s | 109 |
| Gemma 4 31B | 127.8 ms | 2.242 s | 144 |
| Arete 27B | 126.7 ms | 1.609 s | 100 |
| gpt-oss 20B | 52.2 ms | 0.388 s | 111 |

On this question Inkling started reasoning just after Gemma and Arete, then delivered the answer ahead of both. Task difficulty and reasoning length can change that order. [Per-request answers and timings](data/2026-11-21-inkling/first-answer-summary.json)

## What speculative decoding changed

Gemma's catalog MTP drafter raised its short-prompt decode rate from **64.3 to 97.9 tokens/s**, overtaking undrafted Inkling. Its cold TTFT moved from 128 to 123 ms. That test kept the Gemma weights and mainline runtime fixed and enabled a three-token draft. [Gemma MTP measurements](data/2026-11-21-inkling/gemma-mtp.json)

For Inkling, I tested the Q8 DSpark drafter on the CUDA fork and UD-Q4_K_XL target that Unsloth publishes together. Both arms used the same target weights and runtime. The full Tasuke quality results above apply to the mainline IQ4_NL configuration. [Unsloth's compatibility notes](https://huggingface.co/unsloth/Inkling-2-Mini-GGUF/blob/ea0c79b2ecd73669e774c8519b79bfabfddbc027/Mainline_Support/README.md)

| Inkling on Unsloth CUDA | Short cold TTFT | Short decode | Accepted proposals, short | Journal cold TTFT | Journal prefill |
|---|---:|---:|---:|---:|---:|
| Draft off | 149.5 ms | 80.8 tok/s | — | 11.230 s | 1,769 tok/s |
| DSpark, up to 3 tokens | 155.6 ms | 78.0 tok/s | 36.1% | 11.859 s | 1,674 tok/s |

On the short prompt the target accepted 660 of 1,830 proposals. Drafting cost 3.6% in decode speed. On the journal, it accepted 66.7% and decode rose from 72.5 to 95.7 tokens/s, but that probe generated only 16 tokens per response and still took longer to emit its first token. Both configurations produced a correct plain-text answer and a parsed tool call. [Paired DSpark measurements](data/2026-11-21-inkling/inkling-dspark.json)

EXO reported 210 decode tokens/s on the M5 Ultra and 125 on the M5 Max. It attributes those measurements to its Apple Silicon engine, fused kernels and adaptive DSpark drafting. The post omits the prompt length, output cap and cache state. Those Mac figures and this CUDA study measure different hardware and implementations. [EXO measurements](https://x.com/exolabs/status/2123953913342935486) · [EXO implementation details](https://x.com/exolabs/status/2123953917302354430)

## What ran

The latest published head of [Tasuke PR #297](https://github.com/bitemyapp/sekka/pull/297) was `a94c94db`. The existing `codex/tasuke-small-models` worktree had two subsequent evaluation commits. This run used its head, `3187b9e513f92330557ceb96ab07d185759597a0`, including the scoped follow-up policy. The root flake resolved Tasuke to the same package as the November 12 campaign. The workstation used that executable, the previous campaign's pinned VM image and the live evaluation harness from the worktree.

Each quality episode booted a fresh Sekka VM and ran native `tasuke ask`. Its commands ran as the fixture user, with approval cards granted inside the VM. The simulated user could answer one explicit permission request under the scoped policy. Each episode had 600 seconds, a 32,768-token context and up to 8,192 output tokens per request. Diagnostic turns had 40 tool calls and used seeds 29 and 30. Desktop turns had 35 tool calls and used seeds 41 and 42. Two episodes shared the GPU. All 25 no-agent controls failed their task checks as intended, and all 16 known diagnostic fixes passed. The harness's 43 component tests passed on the workstation.

The quality run used ggml-org's 17.63 GB IQ4_NL weights, its 346 MB Q8 vision projector, three loop passes, the embedded chat template and high reasoning effort. It retained reasoning across tool calls, sampled at temperature 1, and disabled top-k, top-p and min-p filtering. The publisher specifies temperature 1. The three-anchor screenshot calibration selected pixel coordinates with 2 px mean error. [Publisher configuration](https://huggingface.co/thinkingmachines/Inkling-2-Mini/blob/ed40e7da625f594fc9c4990f5f66be24873c22d7/generation_config.json) · [Pinned GGUF release](https://huggingface.co/ggml-org/Inkling-2-Mini-GGUF/tree/db61c5b492a6a034d986328d28274af0a439aa6c)

All speed clients and servers ran on `wx-workstation` (theophrastus). The machine has one RTX PRO 6000 Blackwell Max-Q, 97,887 MiB reported VRAM and a 300 W power limit. Each primary measurement used a resident model alone on the GPU, one 32K slot, full GPU offload, q8_0 K/V, Flash Attention, batch 2,048, microbatch 512 and greedy decoding. The primary comparison used the same llama.cpp CUDA 12.8 release with native templates and each model's tested quantization. [llama.cpp b12602](https://github.com/ggml-org/llama.cpp/releases/tag/b12602)

The short prompt requested an explanation of systemd socket activation. Each of five samples followed a slot erase and generated 256 tokens. Each had a second request with the identical prompt. The long probe used the same 533 journal lines for all models, with three cold samples and three appended follow-up requests. Token counts differ by tokenizer. Slot accounting confirmed cold and reused-prefix conditions. TTFT includes local HTTP and streaming overhead. The server's measured output-token rate supplies decode throughput. Model loading, VM boot and tool execution fall outside these speed measurements.

## Evidence

The [archive receipt](data/2026-11-21-inkling/archive.json) identifies the verified 248,552,128-byte evidence archive on `wx-workstation`. It contains 50 native Tasuke sessions, all 91 model and control grades, run scripts, raw streaming events, server logs and runtime provenance. The [per-file quality hashes](data/2026-11-21-inkling/quality-raw-sha256.json) identify the files behind the episode grades. The archive SHA-256 is `3c06d79bfdf789ee753730882211ecc5d4232647c770fba6adab77b21a4911ab`.

The [quality condition](data/2026-11-21-inkling/quality-condition.json), [Inkling model pins](data/2026-11-21-inkling/inkling-weights.json), [baseline model pins](data/2026-11-21-inkling/baseline-weights.json) and [server launch](data/2026-11-21-inkling/server-launch.json) record the exact inputs. The [runtime receipt](data/2026-11-21-inkling/runtime.txt) identifies the binary used for the four-way comparison.
