# SHM buffer release costs in Aizome

<a id="image-lifetimes"></a>

## Image lifetimes

This stage drops a Pixman image before its backing owner, preserving the
backing memory through image destruction. Its frozen source is
[3a52060ad518a055d60ce757430f9c48a2519004](https://github.com/bitemyapp/sekka/pull/604/commits/3a52060ad518a055d60ce757430f9c48a2519004).
These whole-workload observations do not isolate image destruction or certify
callback/backing lifetimes.
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify the exact payload after a squash merge without assuming topic ancestry.

Production and timing-driver ELFs were compiled from this exact measured source.
Every earlier observation retains its original source and actual compile origin.

The [72 observations](data/shm/image-lifetimes.tsv) ran on 2 January 2027 UTC
in all six balanced orders. Logical Main identifies updated-root-lock
e756c762; the reused Main ELFs retain original ede121c1 build origin. The
[baseline binding](data/shm/image-lifetimes-baseline-binding.txt) verifies the
relevant source/profile/ELF/compiler/native-library equivalence while keeping
their distinct full inventories. All seven immutable baseline/client hashes
passed the [reuse check](data/shm/image-lifetimes-baseline-reuse.tsv).
The production binary and separate timing driver used new private targets,
initialized by privately reflink-copying prior caches without changing them. All three
measured images and the common client were freshly copied with reflink disabled;
each image selected its own core/logic libraries. Coordinated builds/tests were
paused; [SMT siblings](data/shm/image-lifetimes-cpu.tsv) averaged 0.03% busy.

All 18 source/artifact identities, all 6,417 extracted files/symlinks, compiler
and configured environment hashes, and observed host/GPU/CPU metadata stayed
unchanged after timing. The [run record](data/shm/image-lifetimes-run.txt),
[compiler receipt](data/shm/image-lifetimes-compiler.txt) and
[identities](data/shm/image-lifetimes-identities.tsv) retain exact commands,
original build origins and the separate logical-Main archive. Workload and
order scripts were unchanged; all prior observations remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 850 (837–863) | 494 (463–505) | 252.0 (252.0–252.0) | 17.8 (17.8–17.8) | 19.8 |
| GLES | PR #600 | 59.2 | 844 (838–851) | 505 (494–515) | 251.6 (251.6–251.6) | 17.8 (17.7–17.8) | 19.8 |
| GLES | Image lifetimes | 59.2 | 841 (821–846) | 508 (496–512) | 251.7 (251.7–251.7) | 17.8 (17.8–17.8) | 19.8 |
| Pixman | Main snapshot | 57.0 | 922 (919–932) | 1800 (1789–1813) | 82.2 (82.2–82.2) | 27.6 (27.6–27.7) | 39.6 |
| Pixman | PR #600 | 57.0 | 927 (913–937) | 1798 (1786–1829) | 81.7 (81.7–81.7) | 27.6 (27.6–27.7) | 39.6 |
| Pixman | Image lifetimes | 57.0 | 924 (913–928) | 1799 (1785–1806) | 81.9 (81.9–81.9) | 27.7 (27.6–27.7) | 39.6 |

GLES compositor CPU medians were 1.1% below Main snapshot and
0.4% below PR #600. Pixman was 0.2% above Main snapshot and
0.3% below PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.282 (9.230–9.327) | 0.825 (0.818–0.829) | 218.1 (218.0–218.3) | 16.2 (16.2–16.2) | 234.3 |
| GLES | PR #600 | 262,144 | 9.582 (9.498–9.661) | 0.832 (0.820–0.836) | 217.5 (217.4–217.9) | 16.2 (16.2–16.2) | 233.7 |
| GLES | Image lifetimes | 2,048 | 8.899 (8.802–9.385) | 0.587 (0.581–0.607) | 218.9 (218.3–222.1) | 16.2 (16.2–16.2) | 235.1 |
| Pixman | Main snapshot | 0 | 2.371 (2.366–2.380) | 0.455 (0.452–0.457) | 58.8 (58.8–58.8) | 16.2 (16.2–16.2) | 75.0 |
| Pixman | PR #600 | 0 | 2.316 (2.314–2.321) | 0.452 (0.451–0.453) | 58.3 (58.3–58.3) | 16.2 (16.2–16.2) | 74.5 |
| Pixman | Image lifetimes | 0 | 2.095 (2.088–2.601) | 0.452 (0.451–0.558) | 58.9 (58.9–58.9) | 16.2 (16.2–16.2) | 75.1 |

Median compositor CPU per child was 4.1% below Main snapshot and
7.1% below PR #600 on GLES, and 11.7% below Main snapshot and
9.6% below PR #600 on Pixman. The current CPU range overlapped
Main snapshot on GLES and both baselines on Pixman.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting or tree traversal.
Current high-CPU observations were GLES 9.384819030761719 µs/child with 135 frames, and Pixman 2.6010780334472656 µs/child with 46 frames.
Both remain in the medians/ranges and raw record.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Image lifetimes |
|---|---:|---:|---:|
| GLES | 137 (137–137) | 137 (136–137) | 136 (135–137) |
| Pixman | 41 (41–41) | 40 (40–41) | 37 (37–46) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Image lifetimes |
|---|---:|---:|---:|
| GLES fullscreen | 269.77 (269.77–269.79) | 269.37 (269.36–269.38) | 269.41 (269.41–269.42) |
| GLES shared | 234.34 (234.19–234.50) | 233.71 (233.61–234.10) | 235.12 (234.49–238.26) |
| Pixman fullscreen | 109.81 (109.81–109.81) | 109.34 (109.32–109.34) | 109.52 (109.51–109.53) |
| Pixman shared | 75.03 (75.02–75.03) | 74.49 (74.48–74.52) | 75.13 (75.12–75.13) |

The largest current combined-PSS median difference from either baseline
was 1.4150390625 MiB (GLES shared, against PR #600).
GLES shared was 0.78 MiB above Main snapshot and
1.42 MiB above PR #600; its current range was
234.49–238.26 MiB; its exact high was 238.2626953125 MiB. Every observation remains in the raw table.
These snapshots include resident library and device mappings. No new mapping
or tree capture set was collected for this source. The historical ed9/f533
mapping and traversal records below retain their original sources and limits;
they do not identify this run's uncaptured mappings or cause. Peak memory,
VRAM, position-request costs and GPU-buffer throughput need separate measurements.

<a id="lifetime-cleanup"></a>

## Lifetime-cleanup stage (prior measurement)

This stage retires server-destroyed explicit-sync add-ons without clearing
replacement state, and wakes initial paced commits without primary scanout
metadata. Its
frozen source is [ed9d779be6df4165330cbcd6676218fb698a1b42](https://github.com/bitemyapp/sekka/pull/604/commits/ed9d779be6df4165330cbcd6676218fb698a1b42).
The ordinary SHM workloads do not exercise presentation timestamps or explicit-sync
add-on destruction and do not isolate these correctness changes.
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify the exact payload after a squash merge without assuming topic ancestry.

Production and timing-driver ELFs were compiled from this exact measured source.
Every earlier observation retains its original source and actual compile origin.

The [72 observations](data/shm/lifetime-cleanup.tsv) ran on 2 January 2027 UTC
in all six balanced orders. Logical Main identifies updated-root-lock
e756c762; the reused Main ELFs retain original ede121c1 build origin. The
[baseline binding](data/shm/lifetime-cleanup-baseline-binding.txt) verifies the
relevant source/profile/ELF/compiler/native-library equivalence while keeping
their distinct full inventories. All seven immutable baseline/client hashes
passed the [reuse check](data/shm/lifetime-cleanup-baseline-reuse.tsv).
The production binary and separate timing driver used new private targets,
initialized by privately reflink-copying prior caches without changing them. All three
measured images and the common client were freshly copied with reflink disabled;
each image selected its own core/logic libraries. Coordinated builds/tests were
paused; [SMT siblings](data/shm/lifetime-cleanup-cpu.tsv) averaged 0.03% busy.

All 18 source/artifact identities, all 6,122 extracted files/symlinks, compiler
and configured environment hashes, and observed host/GPU/CPU metadata stayed
unchanged after timing. The [run record](data/shm/lifetime-cleanup-run.txt),
[compiler receipt](data/shm/lifetime-cleanup-compiler.txt) and
[identities](data/shm/lifetime-cleanup-identities.tsv) retain exact commands,
original build origins and the separate logical-Main archive. Workload and
order scripts were unchanged; all prior observations remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 842 (840–846) | 491 (476–503) | 252.0 (252.0–252.0) | 17.7 (17.7–17.7) | 19.8 |
| GLES | PR #600 | 59.2 | 845 (831–862) | 492 (454–495) | 251.6 (251.6–251.6) | 17.7 (17.7–17.7) | 19.8 |
| GLES | Lifetime cleanup | 59.2 | 843 (825–854) | 495 (484–507) | 251.6 (251.6–251.6) | 17.7 (17.7–17.7) | 19.8 |
| Pixman | Main snapshot | 57.0 | 919 (916–926) | 1791 (1783–1802) | 82.1 (82.1–82.1) | 27.6 (27.6–27.6) | 39.6 |
| Pixman | PR #600 | 57.0 | 927 (919–937) | 1800 (1780–1827) | 81.7 (81.6–81.7) | 27.6 (27.6–27.6) | 39.6 |
| Pixman | Lifetime cleanup | 57.0 | 921 (913–923) | 1787 (1778–1801) | 81.8 (81.8–81.8) | 27.6 (27.6–27.6) | 39.6 |

GLES compositor CPU medians were 0.1% above Main snapshot and
0.2% below PR #600. Pixman was 0.1% above Main snapshot and
0.7% below PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.280 (9.269–10.001) | 0.832 (0.827–0.901) | 217.9 (217.8–221.3) | 16.2 (16.2–16.2) | 234.1 |
| GLES | PR #600 | 262,144 | 9.600 (9.549–9.696) | 0.840 (0.825–0.847) | 217.4 (217.4–217.6) | 16.2 (16.2–16.2) | 233.6 |
| GLES | Lifetime cleanup | 2,048 | 8.906 (8.835–9.454) | 0.596 (0.590–0.614) | 220.0 (218.1–221.8) | 16.2 (16.2–16.2) | 236.2 |
| Pixman | Main snapshot | 0 | 2.389 (2.382–2.393) | 0.459 (0.456–0.462) | 58.8 (58.8–58.8) | 16.2 (16.2–16.2) | 75.0 |
| Pixman | PR #600 | 0 | 2.350 (2.329–2.362) | 0.459 (0.458–0.463) | 58.3 (56.7–58.3) | 16.2 (16.2–16.2) | 74.4 |
| Pixman | Lifetime cleanup | 0 | 2.091 (2.088–2.095) | 0.460 (0.457–0.462) | 58.8 (58.8–58.8) | 16.2 (16.2–16.2) | 75.0 |

Median compositor CPU per child was 4.0% below Main snapshot and
7.2% below PR #600 on GLES, and 12.5% below Main snapshot and
11.0% below PR #600 on Pixman. The current CPU range overlapped
Main snapshot on GLES and neither baseline on Pixman. The current GLES high
was 9.45355224609375 µs/child with 137 rendered frames; all six current trials
drew 137 frames. Main's highest-frame trial drew 147.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting or tree traversal.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Lifetime cleanup |
|---|---:|---:|---:|
| GLES | 137 (137–147) | 137 (137–137) | 137 (137–137) |
| Pixman | 41 (41–41) | 41 (41–41) | 37 (37–37) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Lifetime cleanup |
|---|---:|---:|---:|
| GLES fullscreen | 269.73 (269.73–269.74) | 269.32 (269.31–269.32) | 269.30 (269.29–269.30) |
| GLES shared | 234.13 (234.03–237.49) | 233.64 (233.63–233.76) | 236.17 (234.23–237.96) |
| Pixman fullscreen | 109.76 (109.74–109.76) | 109.28 (109.27–109.29) | 109.41 (109.41–109.41) |
| Pixman shared | 74.96 (74.96–74.97) | 74.43 (72.91–74.43) | 75.00 (75.00–75.01) |

The largest current combined-PSS median difference from either baseline
was 2.529296875 MiB (GLES shared, against PR #600).
GLES shared was 2.04 MiB above Main snapshot and
2.53 MiB above PR #600; its current range was
234.23–237.96 MiB; its exact high was 237.9580078125 MiB. Every observation remains in the raw table.
These snapshots include resident library and device mappings. A separate
18-capture current-source follow-up below does not replace the primary rows,
median gaps or high. Historical f533 captures remain identified separately.
Peak memory, VRAM, position-request costs and GPU-buffer throughput need
separate measurements.

### Separate matched mapping follow-up

The [18 current ed9 diagnostic captures](data/shm/lifetime-cleanup-mappings.md)
use the same frozen production images and common client in all six balanced
orders, with a separate held driver. All 36 frozen rollup pairs were stable and
all ordinary/frozen PSS values matched. Diagnostic combined-PSS median gaps were
+0.2822265625 MiB against Main and +0.896484375 MiB against PR #600; these do not
replace the larger primary +2.529296875 MiB gap. The diagnostic current range
was 235.2470703125–238.8681640625 MiB, including a high above the primary high.

Current round 2's /dev/nvidiactl VMA cluster had 3,584 KiB more Size/RSS/PSS/
private-dirty accounting than the other five current captures. The lower current
cluster was 512 KiB above both baselines. Current compositor anonymous and heap
PSS medians lay between the baselines; baseline ranges included larger
anonymous/heap highs. These locate variation in this diagnostic set. They do
not identify an originating operation, prove avoidable Rust retention or its
absence, or identify the primary run's uncaptured mappings. All raw maps, smaps,
rollups, sample controls, code and source/artifact bindings are retained. No
primary samples were replaced and no CPU/frame claim uses the diagnostic set.

### Separate tree traversal control

The [current ed9 star-tree control](data/shm/lifetime-cleanup-tree/README.md)
contains 720 measured observations across 36 processes and 40 cells, separate
from the production SHM workloads. It uses all six balanced orders and binds
all six comparison/final ELFs and 315 final source files. At 128 children,
full-state walk medians were:

| Backend | Main µs | Original adeb µs | Current ed9 µs | Current/Main paired median |
|---|---:|---:|---:|---:|
| Rust | 2.552307 | 14.289446 | 6.0057135 | 2.352048906× |
| System | 6.4036405 | 16.839595 | 7.0812005 | 1.105557813× |

Current traversal improves on the original candidate but retains overhead
against Main, especially on Rust. CPU 5 was fully busy; SMT sibling 69 averaged
0.0572246% busy and sampled CPU 5 clocks were 5384.589–5413.351 MHz. This was a
separate exclusive window after primary timing, not concurrent with it. The
linked record retains all sizes/modes, ranges, paired data and source/artifact
bindings. It does not isolate the cause of any whole-workload SHM CPU/PSS result.
The earlier f533 traversal and mapping diagnostics remain historical below.

<a id="native-wakeups"></a>

## Native-wakeups stage (prior measurement)

This stage restores timed output eligibility for cursor, drag, lock and
not-yet-mapped surfaces and strengthens native buffer lifecycle guards. Its
frozen source is [006ae25535069dad3ca0fc553d44c7595586c170](https://github.com/bitemyapp/sekka/pull/604/commits/006ae25535069dad3ca0fc553d44c7595586c170).
The ordinary SHM workloads do not exercise presentation timestamps or the native
GPU-buffer path and do not isolate these correctness changes.
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify the exact payload after a squash merge without assuming topic ancestry.

The selected runtime ELFs were compiled at f8c5eda5 during unmeasured setup.
The exact 006ae source differs only in a Nix service-fixture inclusion; both
production and independent-driver Cargo commands were rerun and retained the
same ELFs on cache hits. ELF identity rows preserve f8c5 compile origin, with
separate 006ae source records. A later a4d310ab Nix dependency-closure correction
is an unmeasured packaging recipe; its direct replay entry is recorded in the
source chain. No f8c5 or a4d310ab timing observations are claimed.

The [72 observations](data/shm/native-wakeups.tsv) ran on 2 January 2027 UTC
in all six balanced orders. Logical Main identifies updated-root-lock
e756c762; the reused Main ELFs retain original ede121c1 build origin. The
[baseline binding](data/shm/native-wakeups-baseline-binding.txt) verifies the
relevant source/profile/ELF/compiler/native-library equivalence while keeping
their distinct full inventories. All seven immutable baseline/client hashes
passed the [reuse check](data/shm/native-wakeups-baseline-reuse.tsv).
The production binary and separate timing driver used new private targets,
warm-started by reflink-copying prior caches without mutating them. All three
measured images and the common client were freshly copied with reflink disabled;
each image selected its own core/logic libraries. Coordinated builds/tests were
paused; [SMT siblings](data/shm/native-wakeups-cpu.tsv) averaged 0.03% busy.

All 19 source/artifact identities, all 6,098 extracted files/symlinks, compiler
and configured environment hashes, and observed host/GPU/CPU metadata stayed
unchanged after timing. The [run record](data/shm/native-wakeups-run.txt),
[compiler receipt](data/shm/native-wakeups-compiler.txt) and
[identities](data/shm/native-wakeups-identities.tsv) retain exact commands,
original build origins and the separate logical-Main archive. Workload and
order scripts were unchanged; all prior observations remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 842 (833–847) | 490 (480–506) | 252.0 (252.0–252.0) | 17.8 (17.8–17.8) | 19.8 |
| GLES | PR #600 | 59.2 | 853 (838–859) | 493 (484–501) | 251.6 (251.6–251.6) | 17.8 (17.8–17.8) | 19.8 |
| GLES | Native wakeups | 59.2 | 840 (832–857) | 499 (483–507) | 251.9 (251.9–251.9) | 17.8 (17.8–17.8) | 19.8 |
| Pixman | Main snapshot | 57.0 | 924 (918–931) | 1802 (1795–1814) | 82.2 (82.2–82.2) | 27.7 (27.7–27.7) | 39.6 |
| Pixman | PR #600 | 57.0 | 922 (918–938) | 1792 (1778–1823) | 81.7 (81.7–81.7) | 27.7 (27.7–27.7) | 39.6 |
| Pixman | Native wakeups | 57.0 | 923 (913–926) | 1788 (1761–1800) | 82.0 (82.0–82.0) | 27.7 (27.7–27.7) | 39.6 |

GLES compositor CPU medians were 0.3% below Main snapshot and
1.5% below PR #600. Pixman was 0.1% below Main snapshot and
0.1% above PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.301 (9.200–9.354) | 0.839 (0.833–0.844) | 218.0 (217.8–218.1) | 16.2 (16.2–16.2) | 234.2 |
| GLES | PR #600 | 262,144 | 9.686 (9.676–9.979) | 0.824 (0.819–0.848) | 217.7 (217.5–218.6) | 16.2 (16.2–16.2) | 233.8 |
| GLES | Native wakeups | 2,048 | 8.903 (8.855–8.936) | 0.589 (0.588–0.597) | 218.1 (217.9–225.3) | 16.2 (16.2–16.2) | 234.3 |
| Pixman | Main snapshot | 0 | 2.356 (2.349–2.931) | 0.456 (0.452–0.563) | 58.9 (58.9–58.9) | 16.2 (16.2–16.2) | 75.0 |
| Pixman | PR #600 | 0 | 2.389 (2.368–2.937) | 0.457 (0.455–0.557) | 58.3 (58.3–58.3) | 16.2 (16.2–16.2) | 74.5 |
| Pixman | Native wakeups | 0 | 2.116 (2.112–2.576) | 0.455 (0.454–0.550) | 58.5 (58.5–58.5) | 16.2 (16.2–16.2) | 74.7 |

Median compositor CPU per child was 4.3% below Main snapshot and
8.1% below PR #600 on GLES, and 10.2% below Main snapshot and
11.4% below PR #600 on Pixman. The current CPU range overlapped
neither baseline on GLES and both baselines on Pixman.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting or tree traversal.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Native wakeups |
|---|---:|---:|---:|
| GLES | 137 (137–137) | 137 (137–143) | 137 (136–137) |
| Pixman | 41 (41–50) | 41 (41–51) | 37 (37–45) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Native wakeups |
|---|---:|---:|---:|
| GLES fullscreen | 269.82 (269.81–269.83) | 269.41 (269.41–269.42) | 269.67 (269.66–269.68) |
| GLES shared | 234.17 (233.97–234.30) | 233.84 (233.67–234.79) | 234.29 (234.08–241.47) |
| Pixman fullscreen | 109.87 (109.85–109.87) | 109.39 (109.38–109.39) | 109.69 (109.68–109.70) |
| Pixman shared | 75.04 (75.03–75.06) | 74.50 (74.50–74.50) | 74.72 (74.71–74.72) |

The largest current combined-PSS median difference from either baseline
was 0.4521484375 MiB (GLES shared, against PR #600).
GLES shared was 0.12 MiB above Main snapshot and
0.45 MiB above PR #600; its current range was
234.08–241.47 MiB; the exact current high was 241.46875 MiB.
Every observation remains in the raw table.
These snapshots include resident library and device mappings. No new mapping
capture set was collected. The f533 mapping captures and tree microbenchmark
below are historical observations of their own source/artifacts and were not
rerun for 006ae; they do not identify this run's uncaptured mappings. Peak memory,
VRAM, position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

<a id="lifecycle-traversal"></a>

## Lifecycle-and-traversal stage (prior measurement)

This stage combines protocol/helper lifecycle corrections, weak role handles resolved through one validating backend
lookup and FIFO capacity reclamation after quiet periods. Its frozen source is
[f5332e636ad0e9d11814053810def8e1fe85e10e](https://github.com/bitemyapp/sekka/pull/604/commits/f5332e636ad0e9d11814053810def8e1fe85e10e).
These whole-workload SHM observations do not isolate any one of those changes.
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify this payload after a squash merge without assuming main ancestry.

The [72 observations](data/shm/lifecycle-traversal.tsv) ran on 2 January 2027 UTC
in all six balanced orders. Current Main identifies updated-root-lock
e756c762, with original ede121c1 ELF build origin. The [baseline binding](data/shm/lifecycle-traversal-baseline-binding.txt)
verifies relevant source/profile/ELF/compiler/native-library equivalence while
keeping their distinct full inventories. All seven immutable baseline/client
hashes passed the [reuse check](data/shm/lifecycle-traversal-baseline-reuse.tsv).
The current production binary and separate timing driver were built in entirely
new targets under the current root flake shell. All three measured images were
freshly copied with reflink disabled and selected their own core/logic libraries.
Coordinated builds/tests were paused; [SMT siblings](data/shm/lifecycle-traversal-cpu.tsv)
averaged 0.03% busy.

All 18 source/artifact identities, all 5,989 extracted files/symlinks, compiler
and configured environment hashes, and ambient host/GPU/CPU metadata stayed
unchanged after timing. The [run record](data/shm/lifecycle-traversal-run.txt),
[compiler receipt](data/shm/lifecycle-traversal-compiler.txt) and [identities](data/shm/lifecycle-traversal-identities.tsv)
retain commands, original build origins and the logical updated-Main archive.
Workload and order scripts were unchanged; all prior observations remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 840 (823–850) | 497 (413–504) | 252.1 (252.1–252.1) | 17.8 (17.8–17.8) | 19.8 |
| GLES | PR #600 | 59.2 | 842 (830–852) | 497 (481–507) | 251.7 (251.7–251.7) | 17.8 (17.8–17.8) | 19.8 |
| GLES | Lifecycle and traversal | 59.2 | 841 (836–857) | 502 (494–506) | 252.2 (252.2–252.2) | 17.8 (17.8–17.8) | 19.8 |
| Pixman | Main snapshot | 57.0 | 922 (909–930) | 1802 (1794–1811) | 82.2 (82.2–82.2) | 27.7 (27.7–27.7) | 39.6 |
| Pixman | PR #600 | 57.0 | 923 (917–929) | 1801 (1788–1812) | 81.7 (81.7–81.7) | 27.7 (27.7–27.7) | 39.6 |
| Pixman | Lifecycle and traversal | 57.0 | 923 (916–932) | 1793 (1779–1814) | 82.4 (82.4–82.4) | 27.7 (27.7–27.7) | 39.6 |

GLES compositor CPU medians were 0.1% above Main snapshot and
0.1% below PR #600. Pixman was 0.1% above Main snapshot and
0.1% below PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.293 (9.278–9.383) | 0.827 (0.817–0.830) | 218.0 (217.8–218.3) | 16.1 (16.1–16.1) | 234.2 |
| GLES | PR #600 | 262,144 | 9.513 (9.483–9.617) | 0.826 (0.819–0.833) | 217.5 (217.5–218.7) | 16.1 (16.1–16.1) | 233.7 |
| GLES | Lifecycle and traversal | 2,048 | 8.900 (8.835–8.942) | 0.583 (0.583–0.595) | 218.8 (218.5–222.3) | 16.1 (16.1–16.1) | 234.8 |
| Pixman | Main snapshot | 0 | 2.433 (2.425–2.437) | 0.450 (0.449–0.452) | 58.9 (58.9–59.0) | 16.1 (16.1–16.1) | 75.0 |
| Pixman | PR #600 | 0 | 2.343 (2.340–2.828) | 0.451 (0.450–0.536) | 58.3 (58.3–58.4) | 16.1 (16.1–16.1) | 74.4 |
| Pixman | Lifecycle and traversal | 0 | 2.095 (2.091–2.101) | 0.452 (0.448–0.458) | 59.3 (59.3–59.3) | 16.1 (16.1–16.1) | 75.4 |

Median compositor CPU per child was 4.2% below Main snapshot and
6.4% below PR #600 on GLES, and 13.9% below Main snapshot and
10.6% below PR #600 on Pixman. The current CPU range overlapped
neither baseline on GLES and neither baseline on Pixman.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting or isolated tree traversal.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Lifecycle and traversal |
|---|---:|---:|---:|
| GLES | 137 (137–137) | 137 (137–137) | 137 (136–137) |
| Pixman | 42 (42–42) | 41 (41–48) | 37 (37–37) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Lifecycle and traversal |
|---|---:|---:|---:|
| GLES fullscreen | 269.87 (269.87–269.88) | 269.46 (269.46–269.47) | 270.00 (269.99–270.00) |
| GLES shared | 234.16 (233.96–234.47) | 233.68 (233.67–234.81) | 234.84 (234.57–238.34) |
| Pixman fullscreen | 109.89 (109.88–109.89) | 109.41 (109.40–109.43) | 110.09 (110.08–110.09) |
| Pixman shared | 75.01 (74.98–75.05) | 74.45 (74.45–74.46) | 75.38 (75.38–75.38) |

The largest current combined-PSS median difference from either baseline
was 1.158203125 MiB (about 1.16 MiB).
GLES shared was 0.68 MiB above Main snapshot and 1.16 MiB above
PR #600; its current range was 234.57–238.34 MiB. A separate 18-capture mapping follow-up is reported below; it does not replace these timing observations.
These resident snapshots include library and device mappings. Current and
historical mapping follow-ups identify their own samples, not the original
timing set's uncaptured mappings. Peak memory, VRAM,
position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

### Separate mapping follow-up

The [18 matched diagnostic captures](data/shm/lifecycle-traversal-mappings.md)
use these actual frozen production images, with all six balanced orders.
Their combined-PSS median gaps were larger: +2.2724609375 MiB against Main
and +2.501953125 MiB against PR #600. They do not replace the original 72
rows, +1.158203125 MiB maximum median gap, or 238.34375 MiB current high.
In this diagnostic set, current Nvidia device VMA clusters differed by
3,584 KiB of private-dirty PSS; server anonymous/heap medians lay between
the baselines. The captures locate this variation but do not identify its
origin, avoidable retention, or the original timing high's uncaptured mappings.
All raw captures, ordinary samples, categories, hashes and timing controls
are preserved separately.

### Separate tree traversal control

The [star-tree microbenchmark](data/shm/lifecycle-traversal-tree/README.md)
contains 720 measured observations in all six balanced orders, separate
from the production SHM commit workloads. At 128 children, full-state walk
medians were:

| Backend | Main µs | Prior adeb µs | Current f533 µs | Current/Main paired median |
|---|---:|---:|---:|---:|
| Rust | 2.546445 | 14.2722275 | 5.9744905 | 2.34493× |
| System | 6.402474 | 16.78533 | 7.071583 | 1.10483× |

Current traversal improves on the original candidate but retains overhead
against Main, especially on Rust. The final ObjectId + WeakHandle entry
resolves current typed resource data through one backend lookup; its
association checks reject stale/mismatched data. It adds no order-entry or
fixed-surface storage, per-role allocation or extra dead resource-data
backing relative to the pre-typed weak design. Existing system ObjectId
liveness backing remains. This structural memory comparison does not
attribute any whole-workload SHM change to tree traversal. The complete
raw CSVs, all-size/mode summary and actual compiled harness/source binding
are linked in the separate control record.

<a id="rejected-attachments"></a>

## Rejected-attachments stage (prior measurement)

This stage retires explicit points owned by a replaced attachment even
when the incoming commit is rejected, and uses Smithay's surface liveness
tracker during orphan cleanup. Its frozen production source is
[81a21f63af3372e9a844c29cde669a9d9090ece9](https://github.com/bitemyapp/sekka/pull/604/commits/81a21f63af3372e9a844c29cde669a9d9090ece9).
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify this payload after a squash merge without assuming main ancestry.

The [72 observations](data/shm/rejected-attachments.tsv) ran on 2 January 2027 UTC
in all six balanced orders. All six immutable bin-only baseline ELFs and
the main animation client passed the
[reuse checksum check](data/shm/rejected-attachments-baseline-reuse.tsv). The current
compositor and separate timing driver were rebuilt from this exact runtime
using separate production/driver caches. The preceding 09174ba1 selected
ELFs were archived and verified before reusing those caches. All three
measured compositor/core/logic sets were freshly copied with reflink
disabled. Coordinated builds/tests were paused;
[SMT siblings](data/shm/rejected-attachments-cpu.tsv) averaged 0.04% busy.

All 17 source/artifact identities, all 5,975 extracted source files and
symlinks, and compiler/environment hashes stayed unchanged after timing.
The [run record](data/shm/rejected-attachments-run.txt),
[compiler receipt](data/shm/rejected-attachments-compiler.txt) and
[artifact identities](data/shm/rejected-attachments-identities.tsv) retain the
commands and hashes. Workload and order scripts were unchanged. All prior
measurements, including Borrowed surface keys, remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 840 (834–854) | 493 (491–504) | 252.1 (252.0–252.3) | 17.9 (17.7–18.0) | 19.8 |
| GLES | PR #600 | 59.2 | 856 (850–864) | 489 (460–510) | 251.6 (251.6–251.7) | 17.8 (17.6–18.1) | 19.8 |
| GLES | Rejected attachments | 59.2 | 850 (842–856) | 492 (488–504) | 252.1 (252.0–252.3) | 17.9 (17.6–18.1) | 19.8 |
| Pixman | Main snapshot | 57.0 | 923 (917–933) | 1801 (1780–1819) | 82.2 (82.1–82.3) | 27.6 (27.5–27.8) | 39.6 |
| Pixman | PR #600 | 56.9 | 929 (909–937) | 1802 (1782–1815) | 81.7 (81.6–81.9) | 27.8 (27.5–28.0) | 39.6 |
| Pixman | Rejected attachments | 57.0 | 926 (921–931) | 1806 (1798–1820) | 82.4 (82.2–82.4) | 27.7 (27.5–28.0) | 39.6 |

GLES compositor CPU medians were 1.3% above Main snapshot and
0.7% below PR #600. Pixman was 0.3% above Main snapshot and
0.3% below PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.239 (9.137–9.887) | 0.833 (0.817–0.883) | 218.1 (217.7–218.2) | 16.0 (16.0–16.1) | 234.1 |
| GLES | PR #600 | 262,144 | 9.554 (9.485–9.670) | 0.829 (0.826–0.842) | 217.6 (217.4–218.0) | 16.0 (15.9–16.1) | 233.7 |
| GLES | Rejected attachments | 2,048 | 9.061 (9.026–9.117) | 0.563 (0.550–0.572) | 218.5 (217.8–218.7) | 16.0 (15.9–16.1) | 234.4 |
| Pixman | Main snapshot | 0 | 2.370 (2.359–2.890) | 0.450 (0.447–0.543) | 59.0 (58.8–59.1) | 16.0 (15.9–16.1) | 75.0 |
| Pixman | PR #600 | 0 | 2.330 (2.320–2.342) | 0.453 (0.451–0.455) | 58.5 (58.5–58.6) | 16.0 (15.9–16.1) | 74.5 |
| Pixman | Rejected attachments | 0 | 2.327 (2.302–2.865) | 0.454 (0.448–0.559) | 59.2 (59.2–59.3) | 16.0 (16.0–16.0) | 75.2 |

Median compositor CPU per child was 1.9% below Main snapshot and
5.2% below PR #600 on GLES, and 1.8% below Main snapshot and
0.2% below PR #600 on Pixman. The current CPU range overlapped
neither baseline on GLES and both baselines on Pixman.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting. These SHM workloads
do not exercise the rejected explicit-sync commit path.

The highest current Pixman observation was 2.865 µs/child with 49 rendered
frames; Main snapshot's high was 2.890 µs/child with 50 frames. Main
snapshot's GLES high was 9.887 µs/child with 146 frames. All observations
remain in the raw data and the medians and ranges above.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Rejected attachments |
|---|---:|---:|---:|
| GLES | 137 (137–146) | 137 (137–137) | 137 (137–137) |
| Pixman | 41 (41–50) | 41 (40–41) | 40 (40–49) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Rejected attachments |
|---|---:|---:|---:|
| GLES fullscreen | 269.92 (269.82–270.14) | 269.49 (269.22–269.69) | 269.94 (269.85–270.31) |
| GLES shared | 234.08 (233.82–234.21) | 233.65 (233.44–233.88) | 234.45 (233.82–234.71) |
| Pixman fullscreen | 109.78 (109.70–110.06) | 109.62 (109.18–109.82) | 110.11 (109.82–110.38) |
| Pixman shared | 74.96 (74.75–75.11) | 74.53 (74.48–74.67) | 75.17 (75.12–75.34) |

Current combined-PSS medians differed from either baseline by at most
0.795 MiB (the largest unrounded difference was 0.794921875 MiB).
GLES shared was 0.36 MiB above Main snapshot and 0.79 MiB above
PR #600; its current range was 233.82–234.71 MiB. There was no large median
gap warranting another mapping capture set.
These resident snapshots include library and device mappings; prior
matched mapping captures below belong to their own production sources and
do not identify this run's uncaptured mappings. Peak memory, VRAM,
position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

<a id="borrowed-surface-keys"></a>

## Borrowed-surface-keys stage (prior measurement)

This stage uses a temporary borrowed surface key to look up applied
descendant coverage, avoiding a weak backend clone/drop at each covered
node without adding stored metadata. It retains Applied trees' callback,
role-identity and transaction-wake behavior. Its frozen production source is
[09174ba15ba162aa5d3e0b9de654ac8b69f61045](https://github.com/bitemyapp/sekka/pull/604/commits/09174ba15ba162aa5d3e0b9de654ac8b69f61045).
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify this payload after a squash merge without assuming main ancestry.

The [72 observations](data/shm/surface-keys.tsv) ran on 2 January 2027 UTC
in all six balanced orders. All six immutable bin-only baseline ELFs and
the main animation client passed the
[reuse checksum check](data/shm/surface-keys-baseline-reuse.tsv). The current
compositor and separate timing driver were rebuilt from this exact runtime
using separate production/driver caches. The preceding 52e9a884 selected
ELFs were archived and verified before reusing those caches. All three
measured compositor/core/logic sets were freshly copied with reflink
disabled. Coordinated builds/tests were paused;
[SMT siblings](data/shm/surface-keys-cpu.tsv) averaged 0.03% busy.

All 17 source/artifact identities, all 5,949 extracted source files and
symlinks, and compiler/environment hashes stayed unchanged after timing.
The [run record](data/shm/surface-keys-run.txt),
[compiler receipt](data/shm/surface-keys-compiler.txt) and
[artifact identities](data/shm/surface-keys-identities.tsv) retain the
commands and hashes. Workload and order scripts were unchanged. All prior
measurements, including Applied trees and its modest CPU differences,
remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 851 (840–867) | 502 (495–513) | 252.1 (251.9–252.3) | 17.9 (17.7–18.0) | 19.8 |
| GLES | PR #600 | 59.2 | 851 (839–863) | 502 (486–512) | 251.7 (251.6–251.8) | 17.7 (17.4–17.9) | 19.8 |
| GLES | Borrowed surface keys | 59.2 | 847 (841–864) | 501 (490–505) | 252.2 (252.0–252.5) | 17.8 (17.6–18.2) | 19.8 |
| Pixman | Main snapshot | 57.0 | 923 (912–935) | 1803 (1773–1811) | 82.2 (82.1–82.3) | 27.6 (27.5–28.0) | 39.6 |
| Pixman | PR #600 | 56.9 | 929 (915–932) | 1815 (1797–1823) | 81.8 (81.7–81.9) | 27.7 (27.5–27.8) | 39.6 |
| Pixman | Borrowed surface keys | 57.0 | 924 (922–925) | 1797 (1776–1808) | 82.3 (82.2–82.5) | 27.7 (27.6–27.8) | 39.6 |

GLES compositor CPU medians were 0.5% below Main snapshot and
0.5% below PR #600. Pixman was 0.1% above Main snapshot and
0.5% below PR #600. The current CPU range overlapped
both baselines on GLES and both baselines on Pixman.
Shared pixel storage stayed at one 19.8 MiB image on GLES and two on
Pixman. Frame counts, timing and process clocks remain in the raw record.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.183 (9.141–9.250) | 0.824 (0.816–0.834) | 218.2 (218.0–219.1) | 16.1 (16.0–16.2) | 234.3 |
| GLES | PR #600 | 262,144 | 9.560 (9.495–9.660) | 0.828 (0.824–0.845) | 217.8 (217.6–218.8) | 16.1 (16.0–16.1) | 233.9 |
| GLES | Borrowed surface keys | 2,048 | 9.066 (8.987–9.128) | 0.554 (0.550–0.566) | 218.6 (217.8–221.6) | 16.0 (16.0–16.1) | 234.6 |
| Pixman | Main snapshot | 0 | 2.366 (2.347–2.394) | 0.454 (0.453–0.456) | 59.0 (58.8–59.1) | 16.1 (16.0–16.2) | 75.1 |
| Pixman | PR #600 | 0 | 2.323 (2.313–2.342) | 0.453 (0.452–0.454) | 58.5 (57.3–58.7) | 16.1 (16.0–16.2) | 74.6 |
| Pixman | Borrowed surface keys | 0 | 2.330 (2.321–2.333) | 0.453 (0.452–0.457) | 59.2 (59.0–59.3) | 16.1 (16.0–16.1) | 75.3 |

Median compositor CPU per child was 1.3% below Main snapshot and
5.2% below PR #600 on GLES, and 1.6% below Main snapshot and
0.3% above PR #600 on Pixman. The current CPU range overlapped
neither baseline on GLES and PR #600 on Pixman.
These are whole-workload observations, including parent commits, dispatch
and redraws; they do not isolate release accounting or borrowed lookups.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Rendered frames at the median and observed range were:

| Renderer | Main snapshot | PR #600 | Borrowed surface keys |
|---|---:|---:|---:|
| GLES | 137 (137–137) | 137 (137–137) | 137 (137–137) |
| Pixman | 41 (41–41) | 40.5 (40–41) | 40 (40–41) |

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Borrowed surface keys |
|---|---:|---:|---:|
| GLES fullscreen | 270.03 (269.85–270.08) | 269.47 (269.05–269.63) | 270.03 (269.76–270.42) |
| GLES shared | 234.32 (234.07–235.14) | 233.93 (233.68–234.85) | 234.62 (233.87–237.55) |
| Pixman fullscreen | 109.84 (109.63–110.22) | 109.56 (109.22–109.65) | 110.02 (109.88–110.24) |
| Pixman shared | 75.10 (74.93–75.15) | 74.59 (73.37–74.83) | 75.35 (75.08–75.48) |

Current combined-PSS medians differed from either baseline by at most
0.755 MiB (the largest unrounded difference was 0.75439453125 MiB).
GLES shared was 0.30 MiB above Main snapshot and 0.68 MiB above
PR #600; its current range was 233.87–237.55 MiB. One current GLES shared
trial reached the high end of that range, above both baseline maxima of
235.14 and 234.85 MiB; it remains explicit in the raw data. No mapping cause
is established. There was no large median gap warranting another mapping
capture set.
These resident snapshots include library and device mappings; prior
matched mapping captures below belong to their own production sources and
do not identify this run's uncaptured mappings. Peak memory, VRAM,
position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

<a id="applied-trees"></a>

## Applied-trees stage (prior measurement)

This stage records which descendant states were actually applied before
compositor callbacks, retains the live subsurface-role identity through
orphaning, and wakes blocked transactions through a lazy hook. Its frozen
production source is
[52e9a884f3baef1ae466f64700137c2f65ada745](https://github.com/bitemyapp/sekka/pull/604/commits/52e9a884f3baef1ae466f64700137c2f65ada745).
The [content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify this payload after a squash merge without assuming main ancestry.

The [72 observations](data/shm/applied-trees.tsv) ran on 2 January 2027 UTC
in all six balanced orders. All six immutable bin-only baseline ELFs and
the main animation client passed the
[reuse checksum check](data/shm/applied-trees-baseline-reuse.tsv). The current
compositor and separate timing driver were built from this exact runtime
in new targets; all three measured compositor/core/logic sets were freshly
copied with reflink disabled. Coordinated builds/tests were paused;
[SMT siblings](data/shm/applied-trees-cpu.tsv) averaged 0.03% busy.

All 17 source/artifact identities, all 5,949 extracted source files and
symlinks, and compiler/environment hashes stayed unchanged after timing.
The [run record](data/shm/applied-trees-run.txt),
[compiler receipt](data/shm/applied-trees-compiler.txt) and
[artifact identities](data/shm/applied-trees-identities.tsv) retain the
commands and hashes. The workload and order scripts were unchanged from
Validated commits. Prior measurements and their unfavorable observations
remain below.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 847 (842–861) | 499 (493–509) | 252.1 (252.0–252.2) | 17.9 (17.6–18.1) | 19.8 |
| GLES | PR #600 | 59.2 | 852 (842–859) | 492 (488–515) | 251.6 (251.6–251.8) | 17.8 (17.6–18.0) | 19.8 |
| GLES | Applied trees | 59.2 | 854 (849–866) | 493 (465–511) | 252.4 (252.2–252.5) | 17.9 (17.7–18.1) | 19.8 |
| Pixman | Main snapshot | 57.0 | 923 (920–935) | 1809 (1801–1828) | 82.2 (82.1–82.3) | 27.8 (27.8–27.9) | 39.6 |
| Pixman | PR #600 | 57.0 | 924 (912–936) | 1799 (1784–1826) | 81.7 (81.6–81.8) | 27.6 (27.5–28.1) | 39.6 |
| Pixman | Applied trees | 57.0 | 927 (922–938) | 1808 (1797–1820) | 82.5 (82.3–82.6) | 27.8 (27.6–27.8) | 39.6 |

GLES compositor CPU medians were 0.8% above Main snapshot and 0.2% above
PR #600. Pixman was 0.4% above each baseline. Observed CPU ranges overlapped
both baselines on each renderer. All frame-rate medians rounded to 59.2
frames/s on GLES and 57.0 on Pixman. Median rendered frames per four-second
interval were 237 on GLES and 228 on Pixman for every build. GLES ranges
were 237–238 for Main snapshot and Applied trees, and 237 for PR #600;
Pixman ranged from 227 to 228 for every build. Shared pixel storage stayed
at one 19.8 MiB image on GLES and two on Pixman.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.22 (9.11–9.29) | 0.83 (0.83–0.83) | 218.3 (218.0–221.9) | 16.0 (16.0–16.1) | 234.4 |
| GLES | PR #600 | 262,144 | 9.58 (9.55–9.89) | 0.84 (0.83–0.86) | 217.8 (217.4–218.0) | 16.1 (15.9–16.1) | 233.8 |
| GLES | Applied trees | 2,048 | 9.07 (8.98–9.14) | 0.57 (0.56–0.60) | 218.5 (218.0–219.6) | 16.1 (16.0–16.2) | 234.6 |
| Pixman | Main snapshot | 0 | 2.36 (2.36–2.38) | 0.46 (0.46–0.46) | 59.0 (58.9–59.1) | 16.1 (15.9–16.2) | 75.0 |
| Pixman | PR #600 | 0 | 2.33 (2.33–2.35) | 0.46 (0.45–0.46) | 58.5 (58.5–58.6) | 16.0 (16.0–16.3) | 74.6 |
| Pixman | Applied trees | 0 | 2.33 (2.32–2.34) | 0.46 (0.46–0.46) | 59.3 (59.2–59.3) | 16.1 (16.0–16.1) | 75.4 |

Median compositor CPU per child was 1.6% below Main snapshot and 5.3% below
PR #600 on GLES, and 1.5% and 0.3% below respectively on Pixman. The GLES
range overlapped Main snapshot; the Pixman range overlapped PR #600. The
current maximum was below PR #600's minimum on GLES and Main snapshot's
minimum on Pixman. These observations support smaller median gaps than
the preserved Validated commits run; they do not establish that release
accounting alone caused the differences.

GLES emitted one release per batch of 128 uses, against 128 on both
baselines; Pixman still needed the buffer and emitted none. These release
counts held in every trial. Each trial measured 262,144 child commits.
Median rendered frames were 137 on GLES for all builds: ranges were 137
for Main snapshot and Applied trees, and 137–141 for PR #600. Pixman drew
41 / 41 / 40 frames at the median for Main snapshot / PR #600 / Applied
trees, with ranges 41 / 40–41 / 40–41. CPU includes parent commits,
dispatch and redraws, so it cannot isolate release accounting alone.

### Combined resident memory

The processes are summed per trial before taking medians. Each entry is
combined PSS in MiB, with its observed range.

| Renderer / workload | Main snapshot | PR #600 | Applied trees |
|---|---:|---:|---:|
| GLES fullscreen | 269.96 (269.81–270.28) | 269.44 (269.22–269.77) | 270.27 (270.14–270.37) |
| GLES shared | 234.35 (233.95–237.82) | 233.84 (233.52–233.93) | 234.63 (234.13–235.63) |
| Pixman fullscreen | 110.08 (109.83–110.17) | 109.43 (109.08–109.76) | 110.25 (109.99–110.37) |
| Pixman shared | 74.99 (74.82–75.19) | 74.58 (74.47–74.74) | 75.36 (75.20–75.37) |

Current combined-PSS medians differed from either baseline by at most
0.833 MiB (the largest unrounded difference was 0.83203125 MiB). GLES
shared was 0.27 MiB above Main snapshot and 0.78 MiB above PR #600; its
current range was 234.13–235.63 MiB. A Main snapshot GLES shared observation
reached 237.82 MiB and remains in the data. There was no large unexplained
current-stage gap warranting another mapping capture set. These resident
snapshots include library and device mappings; prior matched mapping
captures below belong to their own production sources and do not identify
this run's uncaptured mappings. Peak memory, VRAM, position-request costs
and explicit-sync GPU-buffer throughput need separate measurements.

<a id="validated-commits"></a>

## Validated-commits stage (prior measurement)

This stage preserves early DMA import beneath copied-SHM parents, validates
explicit points before preparing ownership, and models retained readers and
destruction with aizome-typestate. Its frozen production source is
[`3fd2b2eff582662c68783b5719e46248a3ec31ce`](https://github.com/bitemyapp/sekka/pull/604/commits/3fd2b2eff582662c68783b5719e46248a3ec31ce),
including the test-diagnostic hygiene follow-up. The
[content inventory and verified direct reconstruction chain](data/shm/sources.md)
identify the payload after a squash merge without assuming main ancestry.

The [72 observations](data/shm/validated-commits.tsv) ran on 2 January
2027 UTC in all six balanced orders. The bin-only Main snapshot and PR #600
artifacts and immutable main animation client passed the
[reuse checksum check](data/shm/validated-commits-baseline-reuse.tsv).
The current compositor and separate protocol driver were rebuilt from this
exact source; all three measured compositor/core/logic sets were freshly
copied with reflink disabled. Coordinated builds/tests were paused;
[SMT siblings](data/shm/validated-commits-cpu.tsv) averaged 0.03% busy.
All recorded source and artifact identities stayed unchanged after timing.
The [run record](data/shm/validated-commits-run.txt),
[compiler receipt](data/shm/validated-commits-compiler.txt) and
[artifact identities](data/shm/validated-commits-identities.tsv) retain
the commands and hashes.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 850 (846–865) | 500 | 252.1 (252.1–252.2) | 17.8 | 19.8 |
| GLES | PR #600 | 59.2 | 860 (847–866) | 496 | 251.6 (251.6–251.9) | 17.8 | 19.8 |
| GLES | Validated commits | 59.2 | 846 (843–854) | 498 | 251.7 (251.6–251.7) | 17.9 | 19.8 |
| Pixman | Main snapshot | 57.0 | 926 (922–936) | 1801 | 82.2 (82.1–82.3) | 27.7 | 39.6 |
| Pixman | PR #600 | 57.0 | 923 (915–928) | 1799 | 81.7 (81.5–81.8) | 27.8 | 39.6 |
| Pixman | Validated commits | 57.0 | 925 (921–936) | 1805 | 81.8 (81.7–81.9) | 27.8 | 39.6 |

GLES compositor CPU medians were 0.5% below Main snapshot and 1.7% below
PR #600. Pixman was 0.1% below Main snapshot and 0.3% above PR #600.
Observed ranges overlapped both baselines on each renderer. All frame-rate
medians rounded to 59.2 frames/s on GLES and 57.0 on Pixman. SHM stayed
at one 19.8 MiB image on GLES and two on Pixman.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.24 (9.18–9.26) | 0.82 | 217.9 (217.7–218.3) | 16.1 | 234.1 |
| GLES | PR #600 | 262,144 | 9.54 (9.43–10.44) | 0.83 | 217.5 (217.3–218.0) | 16.2 | 233.7 |
| GLES | Validated commits | 2,048 | 8.95 (8.85–9.01) | 0.59 | 219.9 (217.9–225.3) | 16.2 | 236.0 |
| Pixman | Main snapshot | 0 | 2.37 (2.36–2.75) | 0.45 | 58.9 (58.8–59.0) | 16.1 | 75.1 |
| Pixman | PR #600 | 0 | 2.33 (2.31–2.86) | 0.45 | 58.4 (58.3–58.6) | 16.1 | 74.5 |
| Pixman | Validated commits | 0 | 2.19 (2.17–2.20) | 0.45 | 58.6 (58.5–58.7) | 16.1 | 74.7 |

Median compositor CPU per child fell 3.1% against Main snapshot and 6.1%
against PR #600 on GLES, and 7.8% and 6.1% respectively on Pixman. The
highest current-stage observation was below both baselines' lowest on each
renderer. Baseline Pixman ranges were wider: 2.36–2.75 µs/child on Main
snapshot and 2.31–2.86 on PR #600. GLES emitted one release per batch of
128 uses, against 128 on both baselines; Pixman still needed the buffer
and emitted none. Each trial measured 262,144 child commits. Median rendered
frames were 137 on GLES for all builds, and 41 / 40 / 38 on Pixman for
Main snapshot / PR #600 / Validated commits. CPU includes parent commits,
dispatch and redraws, so it cannot isolate release accounting alone.

The largest median combined-PSS increase was GLES shared: 1.91 MiB over
Main snapshot and 2.36 MiB over PR #600. Current-stage total PSS ranged
from 234.12 to 241.30 MiB. Other configurations' combined medians differed
from either baseline by at most 0.40 MiB. Processes are summed per trial
before taking medians. These resident snapshots include library and device
mappings. The matched mapping follow-ups below locate variation
in their own capture sets; they do not identify this timing run's uncaptured
mappings or prove a cause for its wider range. Peak memory, VRAM,
position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

### Matched mapping follow-up

The [18 exact-source captures](data/shm/validated-commits-mappings.md)
used the preserved held Parent snapshots driver, distinct from the current
timing driver. All 36 normal/frozen PSS pairs matched. The timed median gap
did not repeat at that size: diagnostic combined PSS was 0.154 MiB above
Main snapshot and 0.662 MiB above PR #600. Current round 2 had 3,584 KiB
more Size/RSS/PSS/private dirty in `/dev/nvidiactl` than the other five
current captures. Round 1 had higher anonymous/heap residency: 85,208 /
52,644 KiB versus 82,600–83,012 / 50,036–50,444 in the remaining current
captures. Anonymous and heap medians lay between the baselines. Both high
captures are retained; no responsible operation or avoidable retention
is established. These separate diagnostics do not identify the
timing run's uncaptured mappings.

The ownership stages below are retained prior measurements, including
their unfavorable observations and mapping follow-ups.

<a id="attachment-lifetimes"></a>

## Attachment-lifetimes stage (prior measurement)

This measured stage includes backend-aware weak identity, borrowed registry
lookup, the lazy explicit-sync cache and dev-crate split. Its frozen source is
[`c9cb7030073ef578fe8ebe5372202ba27ab19406`](https://github.com/bitemyapp/sekka/pull/604/commits/c9cb7030073ef578fe8ebe5372202ba27ab19406).
The [content records and verified reconstruction chain](data/shm/sources.md)
identify the payload independently of topic ancestry after a squash merge.

The [72 observations](data/shm/attachment-lifetimes.tsv) ran on 2 January
2027 UTC in all six balanced orders against the unchanged bin-only baselines.
They reused the immutable main animation client and a common protocol driver
rebuilt from this source in a separate target. The timed workload and order
scripts were unchanged from Leaf traversal. All three compositor/core/logic
sets were freshly copied with reflink disabled. Coordinated builds/tests were
paused; [SMT siblings](data/shm/attachment-lifetimes-cpu.tsv) averaged 0.03% busy.
All measured/client/driver hashes and source content stayed unchanged;
[identities](data/shm/attachment-lifetimes-identities.tsv) and the
[run record](data/shm/attachment-lifetimes-run.txt) retain the details.

Figures are medians of six trials, with observed ranges in parentheses.
Percentages use unrounded medians. CPU includes all threads; memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 59.2 | 849 (840–863) | 492 | 252.1 (251.9–252.2) | 17.9 | 19.8 |
| GLES | PR #600 | 59.2 | 852 (847–862) | 496 | 251.6 (251.4–251.8) | 17.8 | 19.8 |
| GLES | Attachment lifetimes | 59.2 | 844 (841–851) | 493 | 251.8 (251.6–252.0) | 17.8 | 19.8 |
| Pixman | Main snapshot | 57.0 | 925 (924–934) | 1799 | 82.2 (82.1–82.3) | 27.6 | 39.6 |
| Pixman | PR #600 | 57.0 | 924 (916–933) | 1798 | 81.7 (81.6–81.7) | 27.7 | 39.6 |
| Pixman | Attachment lifetimes | 57.0 | 926 (922–947) | 1808 | 81.9 (81.8–82.0) | 27.7 | 39.6 |

GLES compositor CPU medians were 0.6% below Main snapshot and 0.9% below
PR #600. Pixman was 0.1% and 0.2% above respectively. Observed ranges
overlapped both baselines on each renderer. Frame-rate medians rounded to
59.2 frames/s on GLES and 57.0 on Pixman for all builds. SHM stayed at one
19.8 MiB image on GLES and two on Pixman.

### One buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | Main snapshot | 262,144 | 9.27 (9.22–10.13) | 0.82 | 218.1 (217.9–219.4) | 16.1 | 234.2 |
| GLES | PR #600 | 262,144 | 9.51 (9.45–9.56) | 0.83 | 217.8 (217.5–218.8) | 16.1 | 233.9 |
| GLES | Attachment lifetimes | 2,048 | 8.90 (8.86–9.03) | 0.59 | 221.6 (218.1–221.7) | 16.1 | 237.6 |
| Pixman | Main snapshot | 0 | 2.36 (2.36–2.38) | 0.45 | 58.9 (58.7–59.0) | 16.1 | 75.0 |
| Pixman | PR #600 | 0 | 2.32 (2.31–2.36) | 0.46 | 58.4 (58.4–58.5) | 16.2 | 74.6 |
| Pixman | Attachment lifetimes | 0 | 2.20 (2.18–2.22) | 0.45 | 58.4 (58.2–58.6) | 16.1 | 74.5 |

Median compositor CPU per child fell 4.0% against Main snapshot and 6.4%
against PR #600 on GLES, and 6.9% and 5.3% respectively on Pixman. The
highest observed current value was below both baselines' lowest on each
renderer. GLES emitted one release per batch of 128 uses, against 128 on
the baselines; Pixman still needed the buffer and emitted none. Each trial
measured 262,144 child commits. Median rendered frames were 137 on GLES
for all builds, and 41 / 40.5 / 38 on Pixman for Main snapshot / PR #600 /
Attachment lifetimes. Costs include redraws, parent commits and dispatch,
so they cannot isolate release accounting alone.

The largest timed median combined-PSS increase was GLES shared: 3.40 MiB
over Main snapshot and 3.73 MiB over PR #600, with total PSS ranging from
234.10 to 237.72 MiB. Other configurations' combined medians differed by
at most 0.50 MiB. Processes are summed per trial before taking medians.
These snapshots include resident library and device mappings; peak memory,
VRAM, position-request costs and explicit-sync GPU-buffer throughput need
separate measurements.

### Attachment-lifetimes matched mapping follow-up

The [18 current-source captures](data/shm/attachment-lifetimes-mappings.md)
retained identical normal and frozen PSS in all 36 process snapshots.
The timed median gap did not repeat: diagnostic combined PSS was 0.124 MiB
below Main snapshot and 0.157 MiB above PR #600. Anonymous and heap medians
were below both baselines. The `/dev/nvidiactl` mapping had 25,104 KiB PSS
in five current captures and 28,688 KiB in round 2, against 24,592 KiB in
every baseline capture. The high snapshot added exactly 3,584 KiB to Size,
RSS, PSS and private dirty pages. This locates variation in that capture
set, without proving its originating operation or retrospectively assigning
the timing run's uncaptured mappings. Both datasets are retained.

The 2 January ownership stages below are retained prior measurements. Their
[source-content records](data/shm/sources.md) identify the measured
payloads independently of topic-branch ancestry and preserve their
historical revision IDs after a squash merge.

<a id="final-review-fix-comparison"></a>

## Leaf-traversal stage (prior measurement)

The **Leaf traversal** stage added the empty-child traversal fast path to
the parent-snapshot implementation. Its historical PR #604 revision was
[`af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0`](https://github.com/bitemyapp/sekka/pull/604/commits/af4dd3b81ecbfc3311d2158cd24ae00d2aed24b0).
It was compared with the same bin-only Main snapshot and PR #600 builds,
identified in the source record. The [72 observations](data/shm/leaf-traversal.tsv) ran on 2 January
2027 UTC in all six build orders, with the same immutable main animation
client, separate protocol-driver target and four physical cores. All three
measured images were freshly copied with reflink disabled. Coordinated
builds and tests were paused; their
[SMT siblings](data/shm/leaf-traversal-cpu.tsv) averaged 0.04% busy.

The [identities](data/shm/leaf-traversal-identities.tsv) and
[run record](data/shm/leaf-traversal-run.txt) distinguish measured production
from the later evidence/documentation commit. All measured/client/driver
hashes and source content stayed unchanged. The initial comparison and
mapping investigation remain below. Each figure is a median of six trials;
parentheses give ranges. CPU includes all threads. Memory is PSS in MiB;
SHM is the two processes' combined shared-memory PSS.

### Leaf-traversal fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 59.2 | 852 (848–855) | 493 | 252.0 (252.0–252.0) | 17.8 | 19.8 |
| GLES | #600 | 59.2 | 850 (845–866) | 495 | 251.7 (251.5–251.7) | 17.8 | 19.8 |
| GLES | Leaf traversal | 59.2 | 854 (839–868) | 496 | 251.9 (251.5–252.2) | 17.8 | 19.8 |
| Pixman | main | 57.0 | 925 (923–929) | 1800 | 82.1 (81.9–82.2) | 27.8 | 39.6 |
| Pixman | #600 | 57.0 | 925 (914–934) | 1798 | 81.8 (81.6–81.9) | 27.8 | 39.6 |
| Pixman | Leaf traversal | 57.0 | 927 (921–937) | 1800 | 81.9 (81.9–82.1) | 27.6 | 39.6 |

Fullscreen compositor CPU medians were within 0.5% of both baselines
on each renderer, with overlapping observed ranges. GLES was 0.3% above
main and 0.5% above #600; Pixman was 0.2% and 0.3% above respectively.
All frame-rate medians rounded to 59.2 frames/s on GLES and 57.0 on
Pixman. SHM stayed at one 19.8 MiB image on GLES and two on Pixman.
The initial small Pixman CPU regression did not repeat with disjoint
ranges in this comparison.

### Leaf-traversal shared buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 262,144 | 9.27 (9.19–9.35) | 0.83 | 218.1 (217.9–219.1) | 16.1 | 234.3 |
| GLES | #600 | 262,144 | 9.60 (9.53–9.77) | 0.83 | 217.7 (217.3–218.7) | 16.2 | 233.8 |
| GLES | Leaf traversal | 2,048 | 8.91 (8.87–8.95) | 0.58 | 219.0 (218.3–222.3) | 16.1 | 235.1 |
| Pixman | main | 0 | 2.36 (2.35–2.37) | 0.45 | 58.9 (58.7–59.0) | 16.1 | 75.0 |
| Pixman | #600 | 0 | 2.51 (2.34–2.93) | 0.48 | 58.5 (58.5–58.6) | 16.1 | 74.6 |
| Pixman | Leaf traversal | 0 | 2.09 (2.07–2.10) | 0.45 | 58.9 (58.8–58.9) | 16.2 | 75.0 |

Median compositor CPU per child fell 3.9% from main and 7.1% from #600
on GLES, and 11.6% and 16.9% respectively on Pixman. The highest leaf-stage
value was below both baselines' lowest on each renderer. The #600 Pixman
range was wider, at 2.34–2.93 µs/child. GLES emitted one release per batch
of 128 uses, against 128 on both baselines; Pixman still needed the buffer
at timing's end and emitted none.

Each trial measured 262,144 child commits. Median rendered frames were
137 for all three on GLES; on Pixman they were 41 for main, 43.5 for #600
and 37 for the Leaf traversal. CPU includes redraws, parent commits and
dispatch, so this does not isolate release accounting alone.

The largest median combined-PSS increase was GLES shared: 0.85 MiB over
main and 1.27 MiB over #600, with total PSS ranging from 234.36 to
238.41 MiB. Other configurations' combined medians differed from either
baseline by at most 0.40 MiB. We summed each trial's two processes before
taking medians. These resident snapshots include library and device
mappings. The initial follow-up below locates variation in that separate
capture set; it does not assign a cause to this run's uncaptured mappings.
Peak memory, VRAM, position-request costs and explicit-sync GPU-buffer
bookkeeping need separate measurements.

<a id="initial-review-fix-comparison"></a>

## Parent-snapshot stage (prior measurement)

The **Parent snapshots** stage applied child membership through parent
commits and retained discarded reads. Its historical PR #604 revision was
[`ffce3aab6cd99201e7821f6818707335644a25df`](https://github.com/bitemyapp/sekka/pull/604/commits/ffce3aab6cd99201e7821f6818707335644a25df).
It was compared with the Main snapshot and PR #600 on 2 January 2027 UTC.
All three were rebuilt with the same optimized, bin-only
production command. The protocol driver and immutable main animation
client used separate targets. Fresh byte-for-byte copies of each
compositor and its two libraries controlled library page residency.

The [72 observations](data/shm/review-initial.tsv) cover all six build
orders on the same four physical cores. Their
[SMT siblings](data/shm/review-initial-cpu.tsv) averaged 0.03% busy.
The [identities](data/shm/review-initial-identities.tsv) and
[run record](data/shm/review-initial-run.txt) identify the source,
clients and measured files. All measured/driver hashes and source content
were unchanged after timing. Each figure is a median of six trials;
parentheses give the range. CPU includes all threads and memory is PSS
in MiB. SHM is the two processes' combined shared-memory PSS.

### Initial fullscreen animation

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 59.2 | 852 (837–863) | 495 | 252.2 (251.8–252.3) | 17.9 | 19.8 |
| GLES | #600 | 59.2 | 859 (848–862) | 499 | 251.7 (251.5–251.7) | 17.8 | 19.8 |
| GLES | Parent snapshots | 59.2 | 855 (844–863) | 498 | 251.7 (251.5–251.9) | 17.6 | 19.8 |
| Pixman | main | 57.0 | 921 (918–925) | 1802 | 82.2 (82.1–82.3) | 27.7 | 39.6 |
| Pixman | #600 | 56.7 | 929 (912–935) | 1810 | 81.7 (81.6–81.8) | 27.6 | 39.6 |
| Pixman | Parent snapshots | 56.7 | 934 (926–940) | 1817 | 81.7 (81.5–81.9) | 27.7 | 39.6 |

GLES compositor CPU was 0.4% above main and 0.4% below #600, with
overlapping ranges. Pixman was 1.4% above main and 0.5% above #600.
Its lowest observed CPU time was above main's highest, while its range
overlapped #600's. This was a small fullscreen CPU regression against main.
Main rendered a median of 228 Pixman frames in four seconds, against 227
for both #600 and the Parent snapshots: 57.0 versus 56.7 frames/s.

### Initial shared buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 262,144 | 9.25 (9.17–9.64) | 0.83 | 217.9 (217.8–219.0) | 16.1 | 234.0 |
| GLES | #600 | 262,144 | 9.57 (9.53–9.62) | 0.83 | 217.8 (217.5–218.0) | 16.2 | 233.9 |
| GLES | Parent snapshots | 2,048 | 8.92 (8.88–9.66) | 0.59 | 220.2 (218.3–221.7) | 16.1 | 236.3 |
| Pixman | main | 0 | 2.37 (2.35–2.37) | 0.45 | 58.9 (58.9–59.0) | 16.1 | 75.0 |
| Pixman | #600 | 0 | 2.34 (2.33–2.36) | 0.45 | 58.4 (58.3–58.5) | 16.2 | 74.6 |
| Pixman | Parent snapshots | 0 | 2.10 (2.10–2.11) | 0.45 | 58.7 (58.6–58.8) | 16.2 | 74.9 |

Median compositor CPU per child commit fell 3.6% from main and 6.8%
from #600 on GLES, with overlapping ranges. On Pixman it fell 11.3%
and 10.2% respectively; the highest initial-fix value was below both
baselines' lowest values. GLES emitted one release per batch of 128 uses,
against 128 on the baselines. Pixman still needed the buffer at timing's end.

Each trial measured 262,144 child commits. GLES rendered a median of
137 frames on all three builds; Pixman rendered 41 on both baselines
and 37 with the Parent snapshots. CPU includes redraws, parent commits and
dispatch, so this cannot isolate release accounting alone.

The largest memory increase was GLES shared: median combined PSS rose
2.27 MiB over main and 2.37 MiB over #600, with total PSS ranging from
234.44 to 237.77 MiB. In the other three configurations, median combined
PSS differed from either baseline by between 0.61 MiB less and 0.25 MiB
more. We summed the two processes before taking each median. These
resident snapshots include library pages; peak memory, VRAM, position
request costs and explicit-sync GPU-buffer bookkeeping need separate measurements.

### Matched mapping captures for the initial memory increase

We repeated the initial GLES workload in all six build orders with
[18 matched mapping captures](data/shm/review-initial-mappings.md).
The ordinary post-timing PSS exactly matched the frozen rollup in all
36 process snapshots. The initial build's median combined PSS was then
0.240 MiB above main and 0.627 MiB above #600, so the original median
increase did not repeat at the same size. Anonymous and heap medians
were slightly below both baselines; unnamed anonymous PSS was identical
across all 18 compositors.

The variable region was the `/dev/nvidiactl` device mapping. Its PSS was
24,592 KiB in every baseline capture, 25,104 KiB in four initial captures,
and 28,688 KiB in initial rounds 4 and 6. Those two high captures had
exactly 3,584 KiB more RSS, PSS and private dirty pages than the other
initial captures. NVIDIA ELF library pages were essentially constant.
This locates the repeated device-mapping variation, without identifying
the compositor operation that caused it. The original six initial
snapshots had three lower and three higher values, with high rounds
2, 3 and 4; they lacked smaps, so this follow-up cannot prove their
allocation cause retrospectively. The linked record retains per-trial
categories, sample-to-freeze deltas, raw-capture hashes and instrumentation.

## Earlier production comparison

We compared main (`ede121c1`), PR #600 (`a8c13206`) and the in-tree
Smithay fork after the blocker cleanup and FIFO fix (`7316f580`).
For these [72 observations](data/shm/final.tsv), we used byte-for-byte
copies of all three optimized builds to control for [library page
residency](#where-the-extra-resident-pages-came-from). We kept the
client binary and four physical cores fixed and ran all six build
orders. Other jobs kept the four [SMT siblings](data/shm/final-cpu.tsv)
0.6% busy on average.

Each figure is a median of six trials. Parentheses give the range.
CPU time includes all threads. Memory is proportional set size (PSS)
in MiB. SHM is the shared-memory portion of the two processes combined.

<a id="fullscreen-animation-on-the-final-build"></a>

### Fullscreen animation on the earlier `7316f580` build

| Renderer | Build | Frames/s | Compositor µs/frame | Client µs/frame | Compositor MiB | Client MiB | SHM MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 59.2 | 875 (845–914) | 559 | 250.8 (250.3–251.4) | 16.6 | 19.8 |
| GLES | #600 | 59.2 | 859 (855–963) | 553 | 251.1 (250.5–251.4) | 16.6 | 19.8 |
| GLES | successor | 59.2 | 883 (845–924) | 559 | 251.5 (251.1–251.9) | 16.5 | 19.8 |
| Pixman | main | 57.0 | 932 (913–1031) | 1797 | 80.9 (80.3–81.1) | 26.3 | 39.6 |
| Pixman | #600 | 57.0 | 934 (921–970) | 1806 | 81.4 (80.6–81.6) | 26.5 | 39.6 |
| Pixman | successor | 57.0 | 929 (920–935) | 1807 | 81.7 (81.2–81.9) | 26.3 | 39.6 |

The successor's median compositor CPU on GLES was 0.9% above main and
2.8% above #600. On Pixman it was 0.3% below main and 0.5% below #600.
The ranges overlap. On each renderer the three median frame rates
agree to one decimal place. The SHM footprint stayed at one image on
GLES and two on Pixman.

### One SHM buffer on 128 synchronized children

| Renderer | Build | Releases | Compositor µs/child | Client µs/child | Compositor MiB | Client MiB | Total MiB |
|---|---|---:|---:|---:|---:|---:|---:|
| GLES | main | 262,144 | 9.38 (9.13–10.64) | 0.84 | 217.0 (215.9–220.4) | 13.6 | 230.5 |
| GLES | #600 | 262,144 | 9.62 (9.56–10.42) | 0.84 | 217.3 (215.9–220.7) | 13.7 | 231.1 |
| GLES | successor | 2,048 | 8.77 (8.65–8.83) | 0.60 | 217.7 (217.0–221.0) | 13.3 | 231.4 |
| Pixman | main | 0 | 2.37 (2.35–2.39) | 0.45 | 57.5 (57.0–57.9) | 13.5 | 71.0 |
| Pixman | #600 | 0 | 2.35 (2.32–2.58) | 0.46 | 57.5 (56.8–57.7) | 13.6 | 71.1 |
| Pixman | successor | 0 | 1.83 (1.80–1.84) | 0.46 | 58.1 (57.4–58.5) | 13.5 | 71.6 |

The successor's median compositor CPU per child commit fell 6.6% from
main and 8.8% from #600 on GLES, and 22.8% and 22.2% respectively on
Pixman. Its highest observed CPU time per child was below either
baseline's lowest on each renderer. Each GLES batch emitted one release
after 128 uses of the buffer. The baselines emitted 128. Pixman still
needed the buffer when timing ended.

Each trial measured 262,144 child commits. The median number of frames
rendered during them fell from 137 on both baselines to 130 on the
successor under GLES, and from 41 to 32 under Pixman. The CPU figures
include these redraws, so we cannot isolate the cost of release
accounting alone.

Across both workloads and renderers, median combined PSS increased by
0.60–0.95 MiB over main and 0.21–0.51 MiB over #600. We summed the two
processes' PSS before taking the median. These are resident memory
snapshots, including library pages.

## Earlier comparison and memory controls

The first comparison used the same two baselines and the in-tree
Smithay implementation at `b7d6ee67`. We measured each optimized build
six times per renderer and workload. We repeated all 72 observations
with byte-for-byte copies to investigate an apparent memory increase.

### Fullscreen animation

The compositor and client together used 19.8 MiB of shared memory on
GLES and 39.6 MiB on Pixman in all three builds. One 2880×1800 image
at four bytes per pixel occupies 19.8 MiB. GLES can return the buffer
after upload. Pixman still reads from the current buffer when the client
needs storage for the next frame.

CPU times are in µs per rendered frame. Each figure is a median.
Parentheses show the range. Paired values give the original run first
and the repeat second.

| Renderer | Build | Frames/s | Compositor, original | Compositor, copy | Client |
|---|---|---:|---:|---:|---:|
| GLES | main | 58.9 / 59.0 | 1029 (909–1571) | 1094 (921–1317) | 757 / 811 |
| GLES | #600 | 58.7 / 59.1 | 1185 (970–1430) | 979 (931–1285) | 931 / 555 |
| GLES | successor | 58.9 / 58.9 | 1108 (874–1330) | 1016 (919–1187) | 817 / 759 |
| Pixman | main | 56.6 / 56.9 | 1051 (933–1110) | 1025 (935–1084) | 1855 / 1786 |
| Pixman | #600 | 56.6 / 56.6 | 1019 (949–1109) | 1081 (943–1221) | 1839 / 1915 |
| Pixman | successor | 56.7 / 56.6 | 1023 (947–1055) | 1047 (933–1122) | 1832 / 1856 |

The fullscreen results show no consistent CPU advantage. On GLES the
successor was 7.7% above main and 6.5% below #600 in the first run,
then 7.1% below main and 3.8% above #600 in the repeat. Pixman's
differences also changed sign. The ranges overlap.

### One buffer shared by 128 synchronized children

The successor sent one release after the last use in each GLES batch.
Both baselines sent one per child. On Pixman the compositor still needed
the buffer at the end of the timed interval, so none sent a release.
The release counts below held in every trial. CPU times are in µs per
child commit.

| Renderer | Build | Releases | Compositor, original | Compositor, copy | Client |
|---|---|---:|---:|---:|---:|
| GLES | main | 262,144 | 10.23 (9.80–10.61) | 10.88 (9.47–11.20) | 0.89 / 0.94 |
| GLES | #600 | 262,144 | 10.93 (9.85–11.28) | 10.15 (9.91–11.08) | 0.93 / 0.88 |
| GLES | successor | 2,048 | 9.57 (8.80–10.71) | 10.33 (9.33–11.38) | 0.61 / 0.67 |
| Pixman | main | 0 | 2.61 (2.37–2.69) | 2.68 (2.39–2.97) | 0.52 / 0.55 |
| Pixman | #600 | 0 | 2.57 (2.49–2.67) | 2.63 (2.46–2.74) | 0.52 / 0.53 |
| Pixman | successor | 0 | 2.03 (1.87–2.21) | 2.12 (1.87–2.16) | 0.50 / 0.55 |

The strongest result is on Pixman. Median compositor CPU per child
commit fell 19.5–22.2% across both runs and both baselines. Even the
highest value for the successor was below both baselines' lowest values.

On GLES, median compositor CPU was 6.4% below main in the first run
and 5.1% below it on repeat. Against #600 it was 12.4% lower, then 1.8%
higher. The ranges overlap. The GLES client's median CPU fell in both
runs while it handled one event for every 128 in the baselines.
This stress case amplifies bookkeeping by keeping the pixel count small.

### Where the extra resident pages came from

The original builds showed 4–5 MiB more total proportional set size
(PSS) for the successor on both renderers. The difference was in clean,
file-backed pages of `libaizome_comp_core.so`. We ran the same test
again with byte-for-byte copies of all three builds. The two baselines
then mapped roughly as much of their core libraries as the successor.
On the copies, the median combined PSS of the successor differed from
either baseline by at most 0.2 MiB fullscreen and 1.1 MiB with the
shared buffer. These comparisons sum the two processes in each trial
before taking the median.

Each cell below gives the compositor and client PSS medians in MiB.

| Renderer | Build | Fullscreen, original | Fullscreen, copy | Shared, original | Shared, copy |
|---|---|---:|---:|---:|---:|
| GLES | main | 246.3 + 16.4 | 249.8 + 16.4 | 211.2 + 13.0 | 216.1 + 12.8 |
| GLES | #600 | 246.2 + 16.3 | 249.9 + 16.4 | 211.1 + 12.9 | 215.3 + 12.8 |
| GLES | successor | 250.5 + 16.4 | 249.7 + 16.4 | 215.9 + 12.8 | 215.1 + 12.7 |
| Pixman | main | 76.4 + 26.3 | 80.3 + 26.2 | 52.4 + 13.1 | 56.9 + 12.8 |
| Pixman | #600 | 76.3 + 26.3 | 80.0 + 26.2 | 52.1 + 12.9 | 56.3 + 12.9 |
| Pixman | successor | 80.7 + 26.3 | 80.1 + 26.2 | 57.2 + 13.1 | 56.7 + 12.8 |

A separate [mapping check](data/shm/mappings.tsv) during the Pixman
fullscreen workload locates the difference. The `fresh` rows in that
file refer to the copies in the tables. Two seconds after each
compositor started, we read `/proc/PID/smaps_rollup` for whole-process
figures and summed `Pss` and `Private_Clean` for the core library's
mappings in `/proc/PID/smaps`.

| Build | Original core PSS (KiB) | Copy core PSS (KiB) | Original anonymous PSS (KiB) | Copy anonymous PSS (KiB) |
|---|---:|---:|---:|---:|
| main | 22,824 | 27,296 | 25,912 | 25,912 |
| #600 | 23,064 | 27,344 | 25,912 | 25,912 |
| successor | 27,332 | 27,464 | 25,920 | 25,908 |

Changing only the files used to launch the same code moved main's core
PSS by 4,472 KiB. Its private clean pages rose by exactly that much.
Anonymous PSS across the six checks varied by 12 KiB. The compositor's
shared-memory PSS was 20,272 KiB in all six. We cannot attribute that
original 4–5 MiB difference to release bookkeeping.

## Method

The earlier comparisons were measured on 1 January 2027, and the ownership-stage
repeats on 2 January 2027 UTC, on an AMD Threadripper PRO 9985WX, Linux
7.3.1, Rust 1.100.1 and Pixman 0.46.4. GLES used the NVIDIA RTX PRO
6000 Blackwell Max-Q on `/dev/dri/renderD128` with driver 615.78.08.
All runs used Linux CPUs 24, 27, 29 and 31, four physical cores on one
L3 cache with amd-pstate-epp set to balance_performance. In the earlier
comparisons, unrelated Nix builds and VMs shared the host. For `b7d6ee67` the four SMT siblings
averaged 10.3% busy in the [original run](data/shm/cpu.tsv) and 13.8%
in the [repeat](data/shm/copies-cpu.tsv). The [final run](data/shm/final-cpu.tsv)
was quieter at 0.6%. The [Parent snapshots](data/shm/review-initial-cpu.tsv)
and [Leaf traversal](data/shm/leaf-traversal-cpu.tsv) runs averaged 0.03% and 0.04%.
[Attachment lifetimes](data/shm/attachment-lifetimes-cpu.tsv) and
[Validated commits](data/shm/validated-commits-cpu.tsv) each averaged 0.03%,
as did [Applied trees](data/shm/applied-trees-cpu.tsv) and
[Borrowed surface keys](data/shm/surface-keys-cpu.tsv).
[Rejected attachments](data/shm/rejected-attachments-cpu.tsv) averaged 0.04%,
with coordinated builds and tests paused. These files give changes in the first eight CPU
counters from `/proc/stat` across each run. Busy excludes idle and I/O
wait.

The [driver](../../tests/performance/shm/run.sh) runs all six orderings
of the three builds, one session at a time. Every sample starts a fresh
headless compositor with a private Wayland socket, austere effects and
no shell, Xwayland or login bus. The
[probe](../../desktop/aizome/crates/aizome-comp/tests/protocols/shm_bench.rs)
checks the renderer through IPC before and after the timed interval.
A separate target directory for the probe keeps it from sharing the
compositor library's resident pages with just one build.

- **Fullscreen.** The same `sidestep_client animate` binary from main
  draws into SHM on a 2880×1800 output at 2× scale. Its 16 ms timer
  changes the colour each tick. Wait one second after the window reaches
  fullscreen, then measure for four seconds. Divide each process's CPU
  time by the compositor's rendered frame count.
- **Shared.** A mapped toplevel has 128 synchronized children on a
  1280×800 output at 1×. Each batch attaches the same immutable 4×4
  ARGB buffer to every child, damages and commits each, commits the
  parent, then waits for a Wayland round trip. Warm up on 128 batches
  and measure 2,048 more. Divide CPU time by 262,144 child commits.
  This includes parent commits, event dispatch and any redraws.
  The client here is the protocol test process itself.

The [original observations](data/shm/results.tsv), [repeat](data/shm/copies.tsv)
and [final run](data/shm/final.tsv) give both Linux process clocks in µs,
including all threads. Counting just time inside the draw
loop would miss the GLES upload at commit. Memory is proportional set
size (PSS) from `/proc/PID/smaps_rollup` immediately after timing.
Sum the two processes' PSS to count shared pages proportionally.
`Pss_Shmem` is already part of PSS. It includes other shared mappings
besides the client's buffer pool. These are end-of-run snapshots of host
memory. Peak allocations, VRAM, scanout and multi-GPU rendering are
outside this measurement.

## Reproducing

### Fresh comparison

Project agents run these commands through `ssh wx-workstation`; other users
can use a comparable Linux build host. Start from a clean, committed checkout
in its root `nix develop .#aizome --no-update-lock-file` shell.
The Image lifetimes table measured exact 3a52060a source, with production and
driver ELFs compiled from the same payload. Restore its [source inventory and
reconstruction chain](data/shm/sources.md#image-lifetimes-reconstruction-anchor)
for an exact stage rebuild. A new comparison at `HEAD` retains its own source
identity and observations. The older a4 recipe remains a historical, unmeasured
replay entry.
These commands build a new comparison at `HEAD` against the pinned main
and #600 sources. They create independent source, production, client and
driver directories; no previous `/tmp` cache or outside bundle is required.
Fetch the pinned commit objects first if absent. Choose idle physical cores
on one L3 cache and pause other builds/tests while measuring. The example
core list belongs to the recorded workstation.

```bash
set -euo pipefail
repo=$(git rev-parse --show-toplevel)
scratch=$(mktemp -d)
cpus=24,27,29,31
{
  git -C "$repo" rev-parse HEAD HEAD^{tree}
  sha256sum "$repo/flake.nix" "$repo/flake.lock"
  rustc -vV
  cargo -vV
  printf "RUSTFLAGS=%s\nCC=%s\nCXX=%s\nRUSTC_WRAPPER=%s\nRUSTC_WORKSPACE_WRAPPER=%s\n" "${RUSTFLAGS:-}" "${CC:-}" "${CXX:-}" "${RUSTC_WRAPPER:-}" "${RUSTC_WORKSPACE_WRAPPER:-}"
  for tool in rustc cargo cc mold; do sha256sum "$(realpath "$(command -v "$tool")")"; done
} > "$scratch/compiler.txt"
declare -A revisions=(
  [main]=e756c762deaac48052273be633d3d324e5b658f4
  [pr600]=a8c13206c55c293cf244c5cdee22a4c1e914e0e3
  [current]=$(git -C "$repo" rev-parse HEAD)
)
for name in main pr600 current; do
  tree="$scratch/$name"
  mkdir -p "$tree" "$scratch/images/$name"
  printf "%s\t%s\t%s\n" "$name" "${revisions[$name]}" "$(git -C "$repo" rev-parse "${revisions[$name]}^{tree}")" >> "$scratch/source-identities.tsv"
  git -C "$repo" archive "${revisions[$name]}" | tee "$scratch/$name-source.tar" | tar -x -C "$tree"
  build=(cargo build --locked --release -j 24
    --manifest-path "$tree/desktop/aizome/Cargo.toml"
    --target-dir "$scratch/targets/$name-production"
    -p aizome-comp --bin aizome)
  "${build[@]}" > "$scratch/$name-build.log" 2>&1
  release="$scratch/targets/$name-production/release"
  for artifact in aizome libaizome_comp_core.so libaizome_comp_logic.so; do
    cp --reflink=never "$release/$artifact" "$scratch/images/$name/"
  done
done
client=(cargo build --locked --release -j 24
  --manifest-path "$scratch/main/desktop/aizome/Cargo.toml"
  --target-dir "$scratch/targets/main-client"
  -p aizome-comp --example sidestep_client)
"${client[@]}" > "$scratch/client-build.log" 2>&1
mkdir -p "$scratch/images/main/examples"
cp --reflink=never "$scratch/targets/main-client/release/examples/sidestep_client" "$scratch/images/main/examples/"
export SHM_BENCH_TARGET="$scratch/targets/driver"
cd "$scratch/current"
driver=(cargo test --locked --release -j 24
  --manifest-path desktop/aizome/Cargo.toml
  --target-dir "$SHM_BENCH_TARGET"
  -p aizome-comp --test protocols --no-run)
"${driver[@]}" > "$scratch/driver-build.log" 2>&1
{
  find "$scratch/images" -type f -exec sha256sum {} +
  find "$SHM_BENCH_TARGET/release" -type f -name "protocols-*" ! -name "*.d" -executable -exec sha256sum {} +
  sha256sum "$SHM_BENCH_TARGET/release/libaizome_comp_core.so" "$SHM_BENCH_TARGET/release/libaizome_comp_logic.so"
} > "$scratch/artifacts-before.sha256"
tests/performance/lock-measure bash -c '
  set -euo pipefail
  cp /proc/stat "$1/cpu-before.txt"
  taskset --cpu-list "$2" tests/performance/shm/run.sh "$1/images/main" "$1/images/pr600" "$1/images/current" > "$1/results.tsv" 2> "$1/measure.log"
  cp /proc/stat "$1/cpu-after.txt"
' _ "$scratch" "$cpus"
sha256sum --check "$scratch/artifacts-before.sha256" > "$scratch/artifacts-after-check.txt"
test "$(wc -l < "$scratch/results.tsv")" -eq 73
printf "New results: %s/results.tsv\n" "$scratch"
```

The source manifests supply the same release profile for all three builds.
One current root Aizome shell supplies the compiler, linker flags, wrapper and
libraries for every arm. PR #600's own historical `flake.lock` does not select
the compiler for this comparison. The receipt records selected flags and
wrapper variables, not the complete inherited environment.
Building only the production binary, then the common main client in another
target, avoids dev-dependency feature unification. The driver is built before
locking and stays separate from every measured image. The harness verifies
the renderer and emits both workloads in all six balanced orders (72 rows).

Keep the revisions, toolchain/build logs, artifact identities, CPU snapshots
and raw observations with a new report. Hardware, driver residency and
scheduling can change its results; preserve the original records below.

### Recorded comparisons

The current [Image lifetimes run record](data/shm/image-lifetimes-run.txt)
gives the exact bin-only production commands, separate driver/client targets,
compiler receipt, verified baseline reuse and artifact identities. Its
[source inventory and reconstruction chain](data/shm/sources.md) identify
the payload after a squash merge. The
[Lifetime cleanup](data/shm/lifetime-cleanup-run.txt),
[Native wakeups](data/shm/native-wakeups-run.txt),
[Lifecycle and traversal](data/shm/lifecycle-traversal-run.txt),
[Rejected attachments](data/shm/rejected-attachments-run.txt),
[Borrowed surface keys](data/shm/surface-keys-run.txt),
[Applied trees](data/shm/applied-trees-run.txt),
[Validated commits](data/shm/validated-commits-run.txt),
[Attachment lifetimes](data/shm/attachment-lifetimes-run.txt),
[Parent snapshots](data/shm/review-initial-run.txt) and
[Leaf traversal](data/shm/leaf-traversal-run.txt) records retain the earlier
commands. The block below reproduces only the historical 1 January comparisons.

Use Bash in the root `nix develop .#aizome` shell with all four commits
fetched. The block builds main (`ede121c1`) and PR #600 (`a8c13206`)
once. It runs both the original and copy comparisons for `b7d6ee67`
and the copy comparison for `7316f580`. Choose four physical cores
sharing an L3 cache and keep the same set for every invocation.

```bash
scratch=$(mktemp -d)
release=desktop/aizome/target/release
for rev in ede121c1 a8c13206 b7d6ee67 7316f580; do
  tree="$scratch/$rev"
  mkdir "$tree"
  git archive "$rev" | tar -x -C "$tree"
  cargo build --locked --release -j 24 --manifest-path "$tree/desktop/aizome/Cargo.toml" \
    --target-dir "$tree/desktop/aizome/target" -p aizome-comp --bin aizome \
    --example sidestep_client --example frame_bench
done

run=(tests/performance/lock-measure taskset --cpu-list "24,27,29,31" tests/performance/shm/run.sh)
for rev in b7d6ee67 7316f580; do
  (
    cd "$scratch/$rev" || exit 1
    originals=("$scratch/ede121c1/$release" "$scratch/a8c13206/$release" "$PWD/$release")
    if [[ $rev == b7d6ee67 ]]; then
      "${run[@]}" "${originals[@]}" > "$scratch/results.tsv"
      output=copies
    else
      output=final
    fi
    for i in 0 1 2; do
      mkdir "copy-$i"
      cp --reflink=never "${originals[$i]}"/{aizome,libaizome_comp_core.so,libaizome_comp_logic.so} "copy-$i/"
    done
    ln -s "${originals[0]}/examples" copy-0/examples
    "${run[@]}" copy-{0,1,2} > "$scratch/$output.tsv"
  )
done
```
