# Lifetime cleanup: separate matched mapping captures

These **18 GLES shared-workload diagnostic captures** followed the original
[72 primary observations](lifetime-cleanup.tsv), using the **same frozen three
production images and common animation client** in all six balanced orders.
Measured production source remains `ed9d779be6df4165330cbcd6676218fb698a1b42`.
This set does not replace the primary current median 236.1689453125 MiB,
range **234.2275390625–237.9580078125 MiB**, or median gaps **+2.0380859375 MiB**
against Main and **+2.529296875 MiB** against PR #600.

The new independent held driver was compiled in its own private target from
the exact ed9 source plus the [post-sample hold patch](lifetime-cleanup-mapping-driver.patch).
This is the preserved historical hold method, not production instrumentation.
The ordinary SHM workload file is byte-identical at ed9 and f533 (SHA256
`3a40d1dc7be436235621f2956b9e5350c6b997ee7a04d14a9b2f517a41b1efc0`).
Only the post-sample stop is added; the held driver is distinct from the primary
timing driver. Actual [capture code](lifetime-cleanup-mapping-capture.py) and
[13 selected ELF hashes](lifetime-cleanup-mapping-identities.json) bind the
frozen production images, common client and new held driver/libraries.

After the ordinary shared sample, the client stops itself; the observer stops
the compositor, verifies every thread is stopped, and reads maps plus
rollup/smaps/rollup for both processes before resuming them. All **36 frozen
rollup pairs were stable**; all **36/36** ordinary/frozen PSS values matched.
The ordinary sample file is retained for PSS controls, not for new CPU/frame
claims. Individual VMA PSS sums can differ from rollup PSS through rounding.
All 18 capture processes exited successfully. [Validation](lifetime-cleanup-mapping-validation.json)
retains affinity, stopped-thread, image/core-path and ordinary/frozen controls.

UTC interval: 2027-01-02T15:22:33.418984+00:00–2027-01-02T15:25:02.464123+00:00.
Root authorized a separate exclusive window with other workers paused.
[SMT siblings](lifetime-cleanup-mapping-cpu.tsv) averaged 0.0234819405% busy.
All 13 diagnostic ELF hashes, all 18 primary source/artifact identities, all
6,122 original source entries, the held source's one-file patch, compiler hashes
and observed host/GPU/CPU metadata matched after capture. The new source shell
derivation and allowlisted exports matched primary; old targets were not mutated.

The core maps directly from each selected image. Logic maps from the compositor's
per-process private cache, as its loader specifies; cache-copy bytes were not
separately captured. The selected logic input hashes are retained before/after.
An additional post-validator initially expected a direct logic pathname; that
assertion was corrected to the documented cache-path pattern. Its failed
receipt/code and the corrected verifier are preserved. No capture was rerun,
filtered or replaced because of that validator correction.

## Combined diagnostic PSS

Processes are summed per capture before medians. Values are MiB, median (range).

| Main | PR #600 | Lifetime cleanup |
|---:|---:|---:|
| 235.267578 (235.146484–239.138672) | 234.653320 (234.565430–238.116211) | 235.549805 (235.247070–238.868164) |

Diagnostic median gaps are **+0.2822265625 MiB** against Main and
**+0.896484375 MiB** against PR #600. These are separate observations with a
different held driver, not replacements for the larger primary +2.529296875 MiB
gap. The diagnostic current high is **238.8681640625 MiB**, above the primary
237.9580078125 MiB high. Every capture is retained.

## Process and VMA categories

Values are KiB, median (range), six captures per arm. Pss_Anon/Pss_File/Pss_Shmem
are physical page categories. Medians of categories need not sum to median total.

| Role / category | Main | PR #600 | Lifetime cleanup |
|---|---:|---:|---:|
| server PSS | 223853 (223729–227817) | 223224 (223134–226770) | 224178 (223872–227576) |
| server anonymous PSS | 82852 (82728–86816) | 82706 (82616–86252) | 82822 (82604–82996) |
| server file PSS | 140753 (140753–140753) | 140270 (140270–140270) | 141020 (141020–144604) |
| server shmem PSS | 248 (248–248) | 248 (248–248) | 248 (248–248) |
| server private clean | 112680 (112680–112680) | 112196 (112196–112196) | 112440 (112440–112440) |
| server private dirty | 107684 (107560–111648) | 107538 (107448–111084) | 108254 (107948–111652) |
| server shared clean | 9344 (9344–9344) | 9340 (9340–9340) | 9324 (9324–9324) |
| server shared dirty | 16 (16–16) | 16 (16–16) | 16 (16–16) |
| client PSS | 17061 (17061–17061) | 17061 (17061–17061) | 17025 (17021–17025) |
| client anonymous PSS | 2248 (2248–2248) | 2248 (2248–2248) | 2204 (2200–2204) |
| client file PSS | 14813 (14813–14813) | 14813 (14813–14813) | 14821 (14821–14821) |
| client shmem PSS | 0 (0–0) | 0 (0–0) | 0 (0–0) |
| client private clean | 11548 (11548–11548) | 11548 (11548–11548) | 11564 (11564–11564) |
| client private dirty | 2248 (2248–2248) | 2248 (2248–2248) | 2204 (2200–2204) |
| client shared clean | 7168 (7168–7168) | 7168 (7168–7168) | 7152 (7152–7152) |
| client shared dirty | 0 (0–0) | 0 (0–0) | 0 (0–0) |

The following file-backed VMA groups use MAP_PRIVATE/MAP_SHARED, include COW
anonymous pages within those mappings, and are not physical file-only PSS.
Ordinary file groups exclude device/memfd/SYSV and Nvidia-named paths; detailed fields remain in the TSV.

| Server mapping group | Main | PR #600 | Lifetime cleanup |
|---|---:|---:|---:|
| Private file VMA PSS | 67746 (67746–67746) | 67314 (67314–67314) | 67545 (67545–67545) |
| Shared file VMA PSS | 5844 (5844–5844) | 5808 (5808–5808) | 5848 (5848–5848) |
| Device VMA PSS | 24592 (24592–24592) | 24592 (24592–24592) | 25104 (25104–28688) |
| Selected core PSS | 27672 (27672–27672) | 27224 (27224–27224) | 27452 (27452–27452) |
| Private logic-copy PSS | 1056 (1056–1056) | 1056 (1056–1056) | 1136 (1136–1136) |
| Heap PSS | 50300 (50176–54264) | 50154 (50064–53700) | 50266 (50048–50440) |
| Nvidia-named VMA PSS | 77984 (77984–77984) | 77968 (77968–77968) | 78452 (78452–82036) |

All twelve baseline server /dev/nvidiactl aggregates have Size/RSS 24,596 KiB,
PSS/private-dirty 24,592 KiB, shared-clean 4 KiB and zero anonymous/private-clean/
shared-dirty. Current rounds 1/3/4/5/6 have Size/RSS 25,108 and PSS/private-dirty
25,104 KiB; current round 2 has Size/RSS 28,692 and PSS/private-dirty 28,688 KiB.
The current clusters differ by **3,584 KiB** in Size/RSS/PSS/private-dirty; the
lower cluster is already 512 KiB above the baselines. Current compositor anonymous
and heap PSS medians lie between the baselines, while baseline anonymous/heap
ranges include larger highs. All named paths and anonymous regions are retained.

This locates variation in this diagnostic set's VMA/private-dirty categories.
It does **not** identify an originating operation, prove avoidable Rust retention
or its absence, establish a structural bound, or identify mappings behind the
primary run's uncaptured gap/high. No new CPU/frame-cost claim is made. Historical
f533 mapping captures remain a separate source and execution.

Links: [process categories](lifetime-cleanup-mappings.tsv), [selected paths](lifetime-cleanup-mapping-paths.tsv),
[anonymous regions](lifetime-cleanup-mapping-regions.tsv), [ordinary PSS samples](lifetime-cleanup-mapping-samples.tsv),
[raw manifest](lifetime-cleanup-mapping-raw-sha256.tsv), [summarizer](lifetime-cleanup-mapping-summarize.py).

Durable raw archive SHA256:
`c9d6e0df5e841e5ac02b57b2d21d913719e629dad954ba4332bc6a639f0d4e60  pr604-lifetime-cleanup-shm-mappings.tar.gz`

On the capture workstation, raw/control/source receipts and the held ELF archive
are retained at `/home/callen/.codex/visualizations/2027/01/01/01a2d35a-5bd9-7360-8c0a-412c2f0c4d62/pr604-fixed/final-performance/lifetime-cleanup/mapping-diagnostic`.
That path records provenance; reproduction uses the linked capture and
summarizer scripts with locally selected images.
