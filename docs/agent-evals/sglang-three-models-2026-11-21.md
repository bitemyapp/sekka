# Native SGLang drafting on three Tasuke models

November 21, 2026 · wx-workstation · one NVIDIA RTX PRO 6000 Blackwell Max-Q · one active request

Gemma 4 31B with DSpark went from 25.1 to 52.9 tok/s (+110.5%). Arete 27B with DSpark went from 29.7 to 60.1 tok/s (+102.6%). gpt-oss 20B with DFlash went from 257.4 to 277.8 tok/s (+7.9%). Each pair uses identical native target weights. A direct DSpark launch for gpt-oss failed because the target has no bundled DSpark head. The checkpoint search found a published DFlash drafter for gpt-oss.

## Time to first token and decode speed

The same socket-activation prompt generated 256 tokens per trial. Each of five cold requests followed a cache flush and had a verbatim repeat. The journal used three cold requests and three follow-ups with a shared prefix and a 16-token cap. All numbers are per-condition medians. The llama.cpp rows use the retained timing streams from the original campaign.

| Model | Runtime and drafting | Short cold TTFT | Short decode (tok/s) | Short repeat TTFT | Journal cold TTFT | Journal reused TTFT |
|---|---|---:|---:|---:|---:|---:|
| Gemma 4 31B | llama.cpp, off | 128.3 ms | 65.1 | 90.9 ms | 9.976 s | 242.4 ms |
| Gemma 4 31B | llama.cpp, MTP | 123.1 ms | 99.6 | 86.2 ms | 10.030 s | 262.4 ms |
| Gemma 4 31B | SGLang, off | 171.1 ms | 25.1 | 167.3 ms | 10.228 s | 2,158.3 ms |
| Gemma 4 31B | SGLang, DSpark | 103.6 ms | 52.9 | 138.4 ms | 10.281 s | 2,162.5 ms |
| Arete 27B | llama.cpp, off | 128.8 ms | 62.7 | 54.2 ms | 8.618 s | 307.2 ms |
| Arete 27B | SGLang, off | 53.4 ms | 29.7 | 54.0 ms | 5.753 s | 44.1 ms |
| Arete 27B | SGLang, DSpark | 58.4 ms | 60.1 | 81.9 ms | 5.782 s | 72.1 ms |
| gpt-oss 20B | llama.cpp, off | 51.0 ms | 308.8 | 27.2 ms | 1.302 s | 55.3 ms |
| gpt-oss 20B | SGLang, off | 26.1 ms | 257.4 | 21.4 ms | 0.657 s | 137.3 ms |
| gpt-oss 20B | SGLang, DFlash | 24.3 ms | 277.8 | 19.8 ms | 0.709 s | 170.2 ms |

All three drafted SGLang configurations delivered their first text sooner on the short cold prompt than their respective undrafted llama.cpp baselines. All three llama.cpp baselines decoded the 256-token output faster. Gemma’s previous llama.cpp MTP run reached 99.6 tok/s using the same client timer.

TTFT measures elapsed time from localhost request submission to the first nonempty reasoning or answer text. Decode uses the number of completion tokens minus one divided by the interval from that first text event to the end of the stream. This applies the same clock to every backend and allows reasoning tokens. The 256-token runs supply the sustained decode numbers. All cold requests recorded zero cached tokens. [Per-condition ranges, server rates and cache hits](data/2026-11-21-sglang-three/comparison.json) · [Per-request timings](data/2026-11-21-sglang-three/samples.jsonl)

## Real acceptance and time to a visible answer

Strict acceptance counts only draft candidates accepted by the target. Tokens per verification round includes the target token and uses the actual emitted count after stop or output-cap trimming. Acceptance simulation was disabled. Each native drafted request was audited against its own server-reported speculative counters and acceptance histogram. The permissions prompt asked for a three-digit Unix mode. Its answer-time column starts at request submission and ends at the first nonwhitespace final-answer text.

| Model and method | Short cold accepted / proposed | Acceptance | Emitted tokens per round | Journal cold acceptance | First answer off → on | Exact 644 off → on |
|---|---:|---:|---:|---:|---:|---:|
| Gemma 4 31B, DSpark | 845 / 3,600 | 23.5% | 2.84 | 37.5% | 5,662.1 ms → 1,396.4 ms | 3/3 → 3/3 |
| Arete 27B, DSpark | 765 / 3,605 | 21.2% | 2.49 | 100.0% | 3,534.6 ms → 884.1 ms | 3/3 → 3/3 |
| gpt-oss 20B, DFlash | 775 / 3,605 | 21.5% | 2.49 | 8.6% | 449.5 ms → 235.6 ms | 3/3 → 3/3 |

GPT-oss changed direction on the repeated 256-token prompt. DFlash decode went from 257.5 to 242.8 tok/s and accepted 680 of 4,165 proposals. The greedy reasoning traces can differ between conditions. Each speed applies to the outputs the model generated on that workload.

## Weights and interpretation

Gemma used the native BF16 export of Google’s QAT 31B target. Red Hat trained its DSpark head on the regular instruction-tuned Gemma 31B. A configuration adapter selects the corresponding SGLang hidden-state positions and loads the original draft tensors. Stock SGLang failed on Gemma’s tied output embedding. The measured DSpark arm uses a local patch for the tied embedding. The draft projection receives the missing vocabulary and quantization metadata, and the draft input looks up raw embedding rows as in its training code. It retains the original output weights and target verifier. The earlier llama.cpp run used the Q4_0 GGUF. Arete used the original Nous checkpoint and a draft trained for its Qwen3.8-27B parent. Its earlier llama.cpp target used Q4_K_M. GPT-oss used OpenAI’s native MXFP4 target in both SGLang arms and a matching Z Lab DFlash drafter in its drafted arm. The earlier MXFP4 GGUF ran on llama.cpp. The within-SGLang pairs compare drafting with each target held fixed. Cross-runtime comparisons also include checkpoint representation, KV precision, prompt rendering and serving kernels. [Gemma runtime patch](data/2026-11-21-sglang-three/gemma-compat.patch) · [Projection and embedding validation](data/2026-11-21-sglang-three/gemma-projection-check.json) · [Arete compatibility checks](data/2026-11-21-sglang-three/arete-compatibility.json) · [gpt-oss drafter search](data/2026-11-21-sglang-three/dspark-discovery.json) · [Hash-verified native weights](data/2026-11-21-sglang-three/checkpoints.json) · [Gemma DSpark head](https://huggingface.co/RedHatAI/gemma-4-31B-it-speculator.dspark/tree/63e2877348caa03a2c58ab3c47224f4164af08c4) · [Qwen-parent DSpark head](https://huggingface.co/RadixArk/Qwen3.8-27B-DSpark/tree/b9a5dbdf03bc999c6c73c426b19c2d9041cea393) · [gpt-oss DFlash head](https://huggingface.co/z-lab/gpt-oss-20b-DFlash/tree/d53f6551543204c859e8bbaaddbd15d11b447af9)

The runner used one loopback client, greedy decoding, seed 29, warmed prompt shapes and actual cache accounting. The same user messages and output caps apply across runtimes. Each native pair verifies matching prompt lengths and the available input token ID hashes. The previous Tasuke agent-quality grades were measured with the GGUF targets. This run measured serving speed and the exact answer on the permissions prompt. [Previous Tasuke results](inkling-2-mini-2026-11-21.md) · [Inkling 2 Mini SGLang comparison](inkling-2-mini-sglang-2026-11-21.md)

There are 114 newly timed requests across the six native conditions. The raw archive includes the launch settings, checkpoint manifests, evidence for the gpt-oss DSpark startup failure, raw responses and scripts to recalculate the tables. [Paired configuration and count checks](data/2026-11-21-sglang-three/validation.json) · [Evidence archive receipt](data/2026-11-21-sglang-three/archive.json)
