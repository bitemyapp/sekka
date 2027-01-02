# Final ed9 tree-walk control

The current ObjectId + WeakHandle representation resolves typed role data through the backend and checks the child's current parent/role identity. This record contains fresh final-source lookup ELFs built from `ed9d779be6df4165330cbcd6676218fb698a1b42`; the preserved main and original candidate comparison images keep their original ede121c1 and adeb7630 source identities. Historical [f533 timing](../lifecycle-traversal-tree/) is a separate execution.

| 128 children, full-state median | Main (µs) | Prior adeb (µs) | Final ed9 (µs) | Final/Main paired median |
| --- | ---: | ---: | ---: | ---: |
| Rust backend | 2.552307 | 14.289446 | 6.0057135 | 2.352049× |
| System backend | 6.4036405 | 16.839595 | 7.0812005 | 1.105558× |

Execution completed 2027-01-02T15:10:45,552317462+00:00, exit 0. CPU5 was 100.000000% busy and SMT sibling CPU69 0.057225% busy; sampled CPU5 clocks were 5384.589–5413.351 MHz. Source, six ELF and harness/runner/binding/tool/analyzer checks passed before and after execution. Independent recomputation rehashed all six measured ELFs and all 315 committed final source files. Actual compiler backend ELF, rustc wrapper and cargo bytes were rechecked after execution.

This star-tree microbenchmark uses opt-level 3, no LTO, four codegen units, line-table debug data, minimal wayland_frontend and the additional system-backend feature in the system arm. It uses std::time::Instant elapsed durations and is separate from the production Lifetime cleanup workload. Six balanced variant permutations, alternating backend order, four sizes (0/128/512/2048) and five traversal modes produce 720 measured observations from 36 processes; six warm-up processes are separate. Time columns are separate medians; ratio columns are medians of six paired round ratios. All raw rows, including outliers, are retained.

[Raw samples and host controls](controlled-final-ed9-20270102/), [All-cell summary](controlled-summary.tsv), [JSON summary](controlled-summary.json), [execution verification](execution-verification.json), [actual pumped harness](lookup/src/main.rs), [runner](run-controlled.sh), [source/image binding](source-binding.json) and [independent analyzer](final9-tree-summary.mjs) accompany the raw rows. All 315 selected committed files match frozen ed9 Git bytes/modes and canonical source; all six frozen ELFs are byte-bound. Root tree: `ad560a09655f15cad3d1771e5ece92972de5a40d`; Aizome tree: `df75ef1f7109bdc583cf3c3ff6ed72da980e6216`. The compiler receipt and rustc/cargo executable hashes match the historical comparison receipt. Harness SHA256: `abcb971d045cabf60e9efb6e67015f145c5e6b319a68808df050e6a38a137d5d`.

The separate [stored-child proposal control](stored-child-control/) classifies the tested valid-client behavior, server/backend API robustness differences, entry size and queued-snapshot allocation retention. It does not claim proposal throughput or a universal protocol equivalence result.

Full raw proof, all six ELF bytes, final and preserved historical comparison sources, build logs, host/thread snapshots and source/input indices are retained in the durable `tree-final-ed9-complete.tar.gz` archive. Its external receipt is recorded in the public README after archive generation.

READY.md, WAITING-FOR-FREEZE.md and the prepared source-binding state are preserved preparation records. Their statements that timing had not run predate, and are superseded by, execution-verification.json and the completed raw run. The separate prototype control retains its e36 identity and original archive receipt.

The final archive SHA256 is `16b6e054e59e9b621d564d8c4319795df03f9bf4507a7aa70e636322cfbffa83`. [Archive verification](archive-verification.json) confirms its extracted 1,240-file index passed. [Full proof file index](complete-proof-SHA256SUMS) records all archived file bytes; [public omissions](PUBLIC-OMISSIONS.md) identifies the larger inputs retained only in the complete proof.
