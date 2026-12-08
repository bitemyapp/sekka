# Inkling 2 Mini on SGLang and llama.cpp

November 21, 2026 · wx-workstation · one NVIDIA RTX PRO 6000 Blackwell Max-Q · 300 W power limit

On the Tasuke systemd socket-activation prompt, the native SGLang checkpoint decoded at **147.0 tok/s**. Enabling its bundled DSpark head raised that to **182.3 tok/s**, a **24.0%** gain. Mainline llama.cpp delivered **80.8 tok/s** on the same prompt. SGLang also reduced time to first token (TTFT) on a cold 19,754-token journal from **12.382 s** with mainline llama.cpp to **1.315 s** with native weights and drafting off.

## Identical prompts, one request at a time

All rows are medians. The systemd prompt used 57 input tokens and generated 256 tokens on every trial. Five trials each started with an empty prefix cache and were followed by an immediate verbatim repeat. The journal had three cold runs and three follow-ups that appended “ Then say done.” and generated 16 tokens each. Models were resident and warmed at both prompt sizes. Greedy decoding used seed 29. The saved llama.cpp streams were reprocessed with the same client timer as both new SGLang runs.

| Inkling configuration | Short cold TTFT | Short decode (tok/s) | Short repeat TTFT | Journal cold TTFT | Journal reused TTFT |
|---|---:|---:|---:|---:|---:|
| SGLang native, DSpark on | 38.8 ms | 182.3 | 38.7 ms | 1.339 s | 47.2 ms |
| SGLang native, DSpark off | 40.3 ms | 147.0 | 40.4 ms | 1.315 s | 49.3 ms |
| llama.cpp mainline, IQ4_NL | 139.9 ms | 80.8 | 61.4 ms | 12.382 s | 146.3 ms |
| llama.cpp Unsloth, DSpark off | 149.5 ms | 81.7 | 64.6 ms | 11.230 s | 159.8 ms |
| llama.cpp Unsloth, DSpark on | 155.6 ms | 78.8 | 68.9 ms | 11.859 s | 168.9 ms |

TTFT runs from local request submission to the first nonempty reasoning or answer text. Every measured request began with reasoning. Decode uses the completion token count minus one divided by elapsed time from that first text event to the end of the stream. The earlier report used each server’s internal decode timer. On that clock the short cold results are 79.9 tok/s for mainline llama.cpp, 80.8 and 77.9 for Unsloth off and on, and 145.9 and 180.8 for SGLang off and on. The journal's 16-token cap and DSpark’s grouped streaming make it a latency probe. Across the five 256-token cold runs, native DSpark decode ranged from 182.30 to 182.38 tok/s. [Timing definitions](data/2026-11-21-inkling-sglang/method.md) · [Medians and per-condition ranges](data/2026-11-21-inkling-sglang/comparison.json)

The SGLang prefix cache uses 128-token pages. It reused zero tokens on every 57-token repeat and 19,712 tokens on the longer journal follow-up. llama.cpp reused 53 and 19,750 respectively. All cold requests recorded zero cache hits.

## What the target actually accepted

The native bundled head supplied seven draft candidates per verification round. The target verifies them and contributes one guaranteed token. Each request reported accepted and proposed drafts, an acceptance histogram and a verification-round count that matched the server’s metrics counter. Simulation was disabled. Strict acceptance below excludes the guaranteed token. Output tokens per round uses the completion count after trimming at end-of-sequence or the output limit. [Acceptance audit](data/2026-11-21-inkling-sglang/audit.json) · [Implementation and counter definitions](data/2026-11-21-inkling-sglang/sglang-metric-interpretation.md)

| Prompt | Accepted / proposed | Strict acceptance | Output tokens per round |
|---|---:|---:|---:|
| Short, cold | 680 / 4,200 | 16.19% | 2.13 |
| Short, repeat | 680 / 4,200 | 16.19% | 2.13 |
| Journal, cold | 33 / 84 | 39.29% | 4.00 |
| Journal, reused prefix | 45 / 84 | 53.57% | 4.00 |
| Unix permissions, cold | 282 / 777 | 36.29% | 3.57 |

On the short cold prompt, native DSpark emitted 2.13 tokens per round and finished in **1.438 s**, down from **1.775 s** without drafting. The earlier Unsloth llama.cpp run verified up to three candidates and accepted 660 of 1,830 on that prompt. Its decode speed fell from 81.7 to 78.8 tok/s with drafting. The two implementations used different draft weights, verification widths and kernels.

On a separate three-digit Unix permissions question, both SGLang modes and mainline llama.cpp answered exactly `644` on all three trials each. Median time to the first visible answer was **465 ms** with native DSpark, **895 ms** without it and **1,424 ms** on mainline llama.cpp. Native reasoning text differed between the two modes at temperature zero. Each also passed a plain-chat and a parsed tool-call check. The earlier 50 Tasuke VM episode grades apply to llama.cpp IQ4_NL. [Tasuke quality results](inkling-2-mini-2026-11-21.md)

## Other tested local models

These are the three models selected in the original Tasuke comparison. The same prompt strings and client timer apply here. Token counts for the journal vary by tokenizer. All three used llama.cpp b12602 without drafting. [Comparison data](data/2026-11-21-inkling-sglang/other-models.json)

| Model | Short cold TTFT | Short decode (tok/s) | Journal tokens | Journal cold TTFT | Journal reused TTFT |
|---|---:|---:|---:|---:|---:|
| Gemma 4 31B QAT Q4_0 | 128.3 ms | 65.1 | 23,909 | 9.976 s | 242.4 ms |
| Arete 27B Q4_K_M | 128.8 ms | 62.7 | 23,945 | 8.618 s | 307.2 ms |
| gpt-oss 20B MXFP4 | 51.0 ms | 308.8 | 18,739 | 1.302 s | 55.3 ms |

## Checkpoint, runtime and evidence

Both SGLang runs used Thinking Machines’ hash-verified native NVFP4/MXFP8 target at revision `ed40e7da625f594fc9c4990f5f66be24873c22d7`, three loop passes, FA4, BF16 KV, a 32,768-token context and one GPU. The DSpark run loaded the checkpoint’s own BF16 MTP head. The official image digest was `sha256:efac853b46811ccb760545b7b29e7119bdf907537ccf6e863fac3011fe8b98de`. The llama.cpp runs used IQ4_NL or Unsloth UD-Q4_K_XL GGUF and q8_0 KV. Comparing runtimes therefore also compares their weight and cache formats. [Native checkpoint](https://huggingface.co/thinkingmachines/Inkling-2-Mini/tree/ed40e7da625f594fc9c4990f5f66be24873c22d7) · [Weight manifest](data/2026-11-21-inkling-sglang/manifest.json) · [SGLang launch without DSpark](data/2026-11-21-inkling-sglang/off.argv) · [SGLang launch with DSpark](data/2026-11-21-inkling-sglang/on.argv)

EXO’s post reports 210 decode tok/s on an M5 Ultra and 125 on an M5 Max using its Apple implementation. SGLang’s own RTX PRO 6000 figure of 287 tok/s used random 8K-token inputs, 1K-token outputs and simulated acceptance of 3.5 tokens per step. The 182.3 tok/s here measures actual target verification on the Tasuke systemd prompt. [EXO measurements](https://x.com/exolabs/status/2123953913342935486) · [SGLang measurements and conditions](https://www.sglang.io/blog/inkling-2-small-day0-support)

The archive contains the original prompt scripts, raw timed streams, server-side counters, launch configuration, logs and analysis scripts. The receipt records its workstation path and SHA-256. [Per-request timings and content fingerprints](data/2026-11-21-inkling-sglang/samples.jsonl) · [Evidence archive receipt](data/2026-11-21-inkling-sglang/archive.json)
