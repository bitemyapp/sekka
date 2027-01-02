# Final f533 tree-walk control

Final SubsurfaceHandle stores ObjectId + WeakHandle and resolves current typed ResourceData with one backend lookup; current association checks reject stale/mismatched data. It adds no order-entry or fixed-surface storage, per-role allocation, or extra dead ResourceData backing relative to the original pre-typed Weak design. Lookup memory controls are retained in the durable tree-direct-lookup evidence bundle. Existing system ObjectId liveness backing remains; this does not imply that all traversal cost is removed.

| 128 children, full-state median | Main (µs) | Prior adeb (µs) | Final f533 (µs) | Final/Main paired median |
| --- | ---: | ---: | ---: | ---: |
| Rust backend | 2.546445 | 14.2722275 | 5.9744905 | 2.34493× |
| System backend | 6.402474 | 16.78533 | 7.071583 | 1.10483× |

The controlled run contains 720 measured observations over 40 backend/size/mode cells, six samples per variant and all six balanced variant permutations. These are separate time medians; ratio columns are medians of six paired round ratios. CPU5 was 99.885551% busy and its SMT sibling CPU69 0.028620% busy; sampled CPU5 clocks were 5398.225–5416.175 MHz. Exit was 0 and all raw source/binary pre/post checks passed. This is a star-tree microbenchmark under opt-level3, LTO disabled, four codegen units and line-table debug information, separate from production whole-workload measurements.

[All-cell summary](controlled-summary.tsv), [JSON summary](controlled-summary.json), [raw samples and host/command controls](controlled-final-f533-20270102/), [actual compiled harness](lookup/src/main.rs), [runner](run-controlled.sh), [source/binary binding](source-binding.json), and [independent recomputation](execution-verification.json) are retained. All 314 selected committed files match Git f533 raw bytes/modes/symlinks and all six frozen ELFs match the binding. Main images retain ede code, which is unchanged by new-base e756's flake.lock-only change. The harness SHA256 is abcb971d045cabf60e9efb6e67015f145c5e6b319a68808df050e6a38a137d5d.

Prepared READY.md and source-binding.json are preserved verbatim; their NOT RUN text predates this completed run and is superseded by execution-verification.json. The top-level analyzer and raw runner are retained. PUBLIC-SUMMARY.md is coordinator interpretation and must be excluded from a future neutral raw review packet.

Complete durable tree archive: tree-final-f533-complete.tar.gz, SHA-256 `2e0fea55678317e510dea16408c71cac297fde57b8774df1311710b714053e57`. Its full 575-file index, baseline sources/binaries, final sources and original controls remain in the tree evidence bundle.
