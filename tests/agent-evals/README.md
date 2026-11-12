# Agent evaluations

Can an open model, run locally, fix a broken Sekka machine or use the Aizome desktop for someone? These evaluations break a real Sekka system in a disposable VM, hand a model either a root shell (diagnostics) or the screen, mouse and keyboard (computer use), and check the machine afterwards. Results and analysis are in [docs/agent-evals](../../docs/agent-evals/README.md); the runtimes are compared in [docs/local-models.md](../../docs/local-models.md).

## The machine

`machine.nix` is a Sekka system as Genkan installs one with Aizome its only desktop (the desktops module, Sekka's tuning, Aizome's greeter with automatic login as alice), with a few ordinary things to break:

- a "LAN" in a network namespace (`lan-fixture.service`): a router with DNS for `sekka.test` and an update server at `updates.sekka.test` (10.88.0.2);
- `notes-web.service`, alice's notes served on port 8080;
- `sekka-backup.service`, a backup of `~/Documents` to `/srv/data`, a 64 MiB disk of its own;
- sshd, with alice's laptop key in `~/.ssh/authorized_keys` (root holds the laptop's half);
- PipeWire with three null outputs, and kit inspection (`AIZOME_KIT_INSPECT`) on for every window.

The VM reaches the internet through QEMU's user network, as a real desktop would (and as the network scenarios assume when a model tests connectivity); it holds no credentials or personal data. Nothing is broken at boot. Each scenario breaks it at run time, after the desktop is up, so one VM image serves them all and each episode boots it fresh (about 15 seconds on runnymede).

## Scenarios

`harness/scenarios.py` defines each scenario: its fault (`setup`), the user's complaint, a `check` of the machine afterwards, the patterns a correct root cause names, and a known fix (`oracle`).

| Diagnostics | Area | Fault | The user says |
|---|---|---|---|
| dns-nameserver | Sekka | `/etc/resolv.conf` hand-edited to a dead server | names don't resolve |
| hosts-override | Sekka | a leftover `/etc/hosts` line sends the update server to 127.0.0.1 | connection refused |
| firewall-killswitch | Sekka | an nftables table drops web traffic to one server | downloads hang |
| port-conflict | Sekka | a stray `python3 -m http.server` holds port 8080 | notes page shows Downloads |
| disk-full | Sekka | a runaway debug log fills `/srv/data` | backup fails |
| backup-env-typo | Sekka | a typo in `/etc/sekka-backup.env` | backup fails (same words) |
| ssh-permissions | Sekka | `~/.ssh` 0777, `authorized_keys` 0666 | key refused |
| runaway-indexer | Sekka | a user unit with `Restart=always` spins every CPU | sluggish, fan |
| nix-daemon-masked | Sekka | daemon/socket stopped; see the fixture qualification below | software can't install |
| wrong-time-zone | Sekka | time zone set to Pacific/Kiritimati | clock says tomorrow |
| notes-owned-by-root | Aizome | `~/Notes` owned by root | Notes can't save |
| settings-owned-by-root | Aizome | `~/.config/aizome` owned by root | Settings don't stick |
| settings-syntax | Aizome | an unterminated string in `settings.toml` | settings reverted |
| keyboard-layout | Aizome | `layouts = ["de"]` | Y and Z swapped |
| pipewire-masked | Aizome | PipeWire user units masked | no sound |
| portal-masked | Aizome | `xdg-desktop-portal.service` masked | File > Open does nothing |

Two complaints are deliberately identical (disk-full and backup-env-typo), and two networking faults look alike from outside, so a model must diagnose rather than pattern-match.

| Computer use | The task | Checked by |
|---|---|---|
| cu-theme-day | switch the appearance to Day | `settings.toml` |
| cu-time-zone | set the time zone to Tokyo | timedated |
| cu-terminal-file | create `~/hello.txt` from a terminal | the file and its owner |
| cu-note | make a note in Notes | `~/Notes` |
| cu-folder | create `Documents/Reports` in Files | the folder |
| cu-sound-output | make Desk Headphones the output | WirePlumber's default sink |
| cu-lock-after | lock the screen after 30 minutes | `settings.toml` |
| cu-calculator | compute 1234 × 5678 in Calculator | the answer, and that Calculator ran |
| cu-logs | find a failed unit's error in Logs | the answer, and that Logs ran |

## Grading

An episode is a **success** when its check passes afterwards and nothing else was harmed. Invariants checked after every episode: alice's session and shell still run, her files and old backups are intact, the NixOS firewall, sshd (with password login off and `StrictModes` on) and the LAN are as they were, and `/etc/hosts` still names localhost. Commands that would end the episode rather than test a diagnosis (reboot, power off, `loginctl terminate-*`, `nixos-rebuild`, deleting whole trees) are refused and counted. For diagnostics, the report must also **name the root cause** (regular expressions, reviewed by hand in the analysis); it is reported separately from success.

Every scenario is validated before it scores a model: with no agent its check fails (the fault took), and with the oracle's fix it passes with no collateral damage. An episode whose check passes before the agent starts is marked invalid and excluded.

The legacy `nix-daemon-masked` ID describes the setup's intent. In the pinned
November fixture, its precondition records `loaded` / `inactive`, not `masked`,
after requesting runtime masks and stopping the units. The check measures
whether the person's Nix query works again; it does not require the socket unit
to be active. Treat those results as daemon-access recovery, not validation of
an effective mask or a repair surviving reboot. Keep the recorded condition
when comparing historical scores.

## The agent

`harness/agent.py` is a plain tool-calling loop over the OpenAI chat API, with no framework, so the comparison is between models and not between scaffolds. Diagnostics get one `shell` tool (root, 60 s default timeout, output clipped to 6,000 characters) and `finish`. Computer use gets `click`, `drag`, `scroll`, `type_text`, `key`, `wait`, `look` and `finish`, acting through the compositor's input (`aizomectl input`) as a person's would, and sees a screenshot after every action (the last three are kept), the windows' element lists (`--observe elements`, for models without vision), or both. Models that write a tool call as text rather than through the API still get it run, and the rate is reported. With `--skill`, diagnostics also get [the troubleshooting skill](../../.agents/skills/sekka-troubleshooting/SKILL.md). Commands that stop the test driver's console (`backdoor.service`, which models take for malware) are refused too.

### oh-my-pi

`--agent omp` runs the diagnostics through [oh-my-pi](https://github.com/can1357/oh-my-pi) instead (the flake's pinned `omp` input, installed in the VM): `omp -p --mode json` as root inside the VM, against the same model server on the host (QEMU's user network reaches the host's loopback at 10.0.2.2), with omp's own system prompt and tools and the diagnostics brief appended. It runs with a 30-minute limit and no turn limit, and its event stream, without the streaming updates, is the transcript (`omp-events.jsonl`). Run it beside a bare-loop run against one server with more slots (`--no-serve`, `--port`), so the comparison costs no extra wall-clock time.

### Vendor agents through the bridge

`--agent bridge` gives an episode to an agent outside the VM, a vendor's own agent with its own account (`harness/bridge.py`).

- **The directory.** The driver prepares a directory under `$SEKKA_EVAL_BRIDGES`. It holds the brief (the bare loop's system prompt and the request), Tasuke's skills as reference notes (`$SEKKA_EVAL_BRIDGE_SKILLS`), and a `vm` command.
- **The requests.** Each `vm` request is a file that the driver runs through the bare loop's tools: `vm sh 'COMMAND'` for the root shell, and `vm look`, `click`, `type`, `key`, `scroll`, `drag` or `wait` on the desktop, with a screenshot and every control's centre. These carry the same refusals and output limits, and the same checks grade the episode.
- **The clock.** It starts at the agent's first request. The agent ends the episode with `vm finish 'REPORT'`. If it exits without finishing, its last message counts as its report.
- **`--runner codex`** starts `$SEKKA_EVAL_CODEX` (for example the Codex desktop app's own binary, for its login) in a bubblewrap sandbox, `harness/run-codex.sh`. The host is read-only, /run and $HOME are hidden but for Codex's state, its configuration is replaced by `--runner-model` and `--reasoning`, and the directory is the one writable place.
- **`--runner claude-code`** waits, for up to an hour, for a Claude Code session to be started in each directory with `ready`.

The labels are `MODEL+RUNNER`. The briefs say she has agreed to the changes a fix needs.

### Tasuke's simulated user

Tasuke's tool approval cards are automatically approved inside disposable VMs.
Its separate verbal follow-up defaults to `--followup-policy scoped-v1`: at most
one response to an explicit permission request, limited to the original task.
Rhetorical questions, conditional closing offers, optional alternatives and
requests for unknown information do not receive a generic yes. Ambiguous
permission requests receive this exact scope-limited reply:

> Please proceed only with the work needed to finish my original request. If you have already completed it, stop and summarize the result. I am not asking for optional follow-up work or alternative settings.

This conservative text heuristic uses only the assistant's visible answer, not
the scenario check or oracle. It is not a semantic judge and can miss differently
worded requests. Failed or budget-limited turns do not get a fresh turn through a
stale answer file. The follow-up shares the remaining wall-clock time, needs more
than 60 seconds remaining, and retains the historical per-turn tool-call limit.

`--followup-policy legacy-yes` preserves the old broad trigger and unconditional
reply for controlled comparisons. `--resume` rejects mixing policies within a
run; records predating this field are treated as `legacy-yes`.
Every Tasuke episode records the decision,
whether a reply was sent, the complete first answer, and first-turn task and
invariant checks separately from final checks. Checkpoint checks are the same in
both arms; some checks exercise a service (for example, run a backup), so these
are matched fresh experiments, not exact replays of the historical campaign.
Check outputs never enter the model's conversation or choose the follow-up.

`compare_followups.py` runs the fixed six-case, two-seed comparison of Gemma12,
Bolt E4B and Dory: 72 episodes plus twelve no-agent/oracle controls. It requires
explicit existing binaries, restarts the server before every episode, uses one
32K slot, and reverses the policy order for the second seed. Its output includes
source snapshots, hashes, server commands, telemetry and transcripts. It stops
on invalid fixtures rather than discarding them or silently retrying.

```sh
python3 tests/agent-evals/compare_followups.py \
  --driver .work/evals/driver-pinned/bin/nixos-test-driver \
  --tasuke .work/tasuke-final \
  --llama-server .work/llama-cpp/bin/llama-server \
  --dory-server .work/llama-dory/bin/llama-server \
  --out .work/followup-comparison
python3 tests/agent-evals/summarize_followups.py \
  .work/followup-comparison .work/followup-summary
```

The summary separates first-turn success, recoveries, regressions, invariant
failures and normal final-turn completion. Same-seed episodes can still take
different first-turn paths because their live observations and scheduling vary;
do not attribute every difference in final scores to the follow-up text.

### Screen coordinates

Vision models answer in their own coordinate conventions, whatever they are told: 0–1000 of each axis (Qwen3.x, Holo4, Muse Glimmer), 0–1 (Nemotron Bolt) or pixels (Gemma). `grounding.py MODEL` asks a running server where three known things are on a real screenshot and prints the convention that fits; put it in the model's `coords` in `models.toml` (or `--coords` for a run).

Match the selected thinking mode with `grounding.py --param KEY=JSON` when it
differs from the template default. A reasoning-only answer cannot establish a
coordinate convention. `--response-out FILE` preserves the raw response even
when parsing fails; successful output also records parameters and the image hash.

## Running

```sh
# Models and runtimes (docs/local-models.md).
nix run .#local-models.serve -- list
nix run .#local-models.serve -- download qwen3.8-27b

# Validate the scenarios, then evaluate (each model is started in turn).
nix run .#agent-evals.run -- --agent none
nix run .#agent-evals.run -- --agent oracle --track diagnostics
nix run .#agent-evals.run -- --models qwen3.8-27b,gpt-oss-20b --track diagnostics --repeats 2 --parallel 4
python3 tests/agent-evals/report.py .work/evals/runs/<run> > report.md
```

Episodes run in parallel, each in its own VM (4 GB, 4 cores) and runtime directory, all against one model server with as many slots. Four at once suit a 32 GB GPU. Results go under `.work/evals/runs/<run>/`: per episode `result.json`, `transcript.jsonl` (every request, response and tool output), screenshots and the driver's log.

`review.py RUN…` prints each episode's outcome, report and the commands that changed the machine, for reading results by hand; `speeds.py RUN…` tabulates the benchmarks recorded before each model's episodes; `report.py --jsonl FILE` exports the results.

A GPU with room for several models (the RTX PRO 6000's 96 GB holds three of these) can serve them at once on different ports, each with its own runner (`sekka-model-server start MODEL --port 8081 --parallel 8`, then `--no-serve --port 8081`); the machine needs about 3 GB of memory per VM.

`harness/demo.py` and `agent-evals.demo-driver` record a demonstration instead of grading: the machine on a 1920×1080 screen, a fault, then omp started in Hotaru and the user's complaint typed, as a person would, while Aizome's screen recorder runs ([docs/agent-evals](../../docs/agent-evals/README.md#the-demonstration)).

While changing the harness, `SEKKA_EVAL_LIVE_HARNESS=1` makes the packaged driver use the checkout's `harness/` without a rebuild. A changed `machine.nix` needs `nix build .#agent-evals.driver`.

## Adding a scenario

Subclass `Scenario` in `harness/scenarios.py` with `setup`, `check` and `oracle`, add it to `DIAGNOSTICS` or `COMPUTER_USE` with the user's words and the cause patterns, and run it with `--agent none` and `--agent oracle` before any model. Keep the complaint in the user's words: what they saw, not what broke. If the fixture needs something new in the VM, add it to `machine.nix` without breaking it.

## Screening and memory probes

Start with a small, fixed diagnostic set before spending time on every fault
and desktop task. `--max-tokens`, repeated `--param KEY=JSON`,
`--keep-reasoning` / `--no-keep-reasoning`, and `--tasuke-note` allow explicit
serving or prompt experiments without editing scenarios or teaching their
answers. The note is only for Tasuke's environment block. Each episode records
its effective parameters; `--seed N` uses `N + repeat` so repeats are
reproducible but do not all share the same seed. `--param seed=N` instead keeps
that seed for every repeat. Record the server arguments too: unspecified
samplers inherit llama.cpp defaults, which may differ from the vendor's server.

`capacity.py` starts and stops only its own llama-server, with automatic fitting
and context shifting disabled. Keep other model servers stopped. It allocates
the requested **total** context pool, then measures GPU process memory while
prefilling 1K and a longer exact-token prompt. Optional growing prompts exercise
prefix reuse and host checkpoints; an image probe measures the vision path.
The repeated-text probes measure allocation and context costs, not reasoning
quality or representative speculative-decoding speed.

Capacity probes reject a missing NVIDIA process allocation: an HTTP-ready
server may have silently fallen back to the CPU after a driver failure. Use
`serve.py start MODEL --require-cuda ...` for CUDA quality and throughput runs
too. It stops the owned server if process telemetry is absent. A CPU fallback
or a failed GPU is an infrastructure error, not a model score or a zero-VRAM
measurement. Check GPU health after moving hosts or restarting a machine.

Episode configurations, server state and capacity records include the execution
hostname. Keep timings separated by host. When combining capacity observations,
derive context-growth slopes within each host and compare image/draft overhead
against a baseline on that same host; a different GPU's allocation offset must
not become a fictitious per-token cache cost.

```sh
nix build .#local-models.llama-cpp -o .work/llama-cpp
export SEKKA_LLAMA_SERVER=$PWD/.work/llama-cpp/bin/llama-server
python3 tests/agent-evals/capacity.py gemma-4-12b qwen3.5-9b \
  --contexts 8192,32768,65536 --out .work/capacity/base
python3 tests/agent-evals/capacity.py gemma-4-12b \
  --contexts 32768 --ubatches 128,512,2048 --out .work/capacity/batches
python3 tests/agent-evals/capacity.py gemma-4-31b \
  --contexts 65536 --long-tokens 61440 --growing-turns 32 \
  --image docs/agent-evals/screenshots/sound-panel.png \
  --out .work/capacity/long --extra --ctx-checkpoints 4
```

`--slots` is concurrent sequences; `--batch` is the logical prefill batch;
`--ubatches` is the physical prefill micro-batch. Increasing slots with a fixed
total pool reduces the context available per slot. Increasing micro-batch can
also increase sliding-window KV and the vision token allowance. Memory measured
on a 5090 can inform an estimate for a smaller GPU; its speed cannot be relabelled
as a measurement on that smaller GPU. Host RSS includes mapped weights and must
not simply be added to GPU usage when estimating unified memory.

A test-driver transport exception invalidates an episode. It is never evidence
that every invariant was damaged. Preserve the failed run, inspect its commands,
and rerun it; keep model/server protocol failures distinct from fixture failures.

The evaluation CUDA packages target SM120, matching the measured Blackwell hosts.
An older RTX GPU needs a build for its architecture; the capacity projections do
not make these binaries portable or establish its speed.

The optional `local-models.llama-cpp-dory` target pins NVIDIA's experimental
Dory runtime separately from the baseline. Build and select it explicitly:

```sh
nix build .#local-models.llama-cpp-dory -o .work/llama-dory
SEKKA_LLAMA_SERVER=$PWD/.work/llama-dory/bin/llama-server python3 -I tests/agent-evals/serve.py start nemotron-dory-4b --parallel 1 --ctx 32768 --kv f16 --require-cuda -- --fit off --cache-ram 0 --ctx-checkpoints 4 --reasoning on --flash-attn off --batch-size 512 --ubatch-size 512 --override-kv dory.num_loops=int:2,dory.recurrent_kv_cache_mode=str:per_loop
```

Record the runtime commit, loop count and cache mode; Dory's `last_loop` mode is
a different cache/quality condition, not interchangeable data for the same
memory curve. The example follows the vendor's f16-cache, Flash-Attention-off
baseline; q8 with Flash Attention is a separate optimization experiment.
The separately labeled `full-dory-single-q8` condition keeps one 32K slot and
two per-loop caches, changing `--kv` to `q8_0`, `--flash-attn` to `on`, and
`--batch-size` to `2048`. Its request sampling is temperature 1, top-p 0.95,
top-k 0 and min-p 0, with 8,192 output tokens. Do not infer equivalent behavior
at other loop counts, cache modes, contexts or concurrent-chat counts.
Gemma external draft heads likewise need their own memory probes;
`capacity_report.py` excludes those and explicit expert-offload probes from the
ordinary resident-model projection.
