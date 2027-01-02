# Matched memory snapshots for the Parent snapshots stage

The Parent snapshots comparison had 2.27 MiB more median combined PSS
than main and 2.37 MiB more than #600 in the GLES shared-buffer workload.
The [initial 72 observations](review-initial.tsv) are unchanged. They did
not include full mapping captures, so their additional pages cannot be
identified retrospectively.
The [source record](sources.md) identifies this measured implementation
with its full PR-linked revision, exported content manifests and inventory.
The raw capture label `initial` continues to denote that prior stage.
Its six compositor snapshots split into three lower values,
223,529–224,272 KiB, and three higher values, 226,602–227,022 KiB.
The higher values were rounds 2, 3 and 4.

We repeated that workload with matched full mapping captures on
`wx-workstation`, 2 January 2027, **03:46:32.214–03:49:02.129 UTC**.
The three builds ran in all six orders, for 18 GLES shared-buffer captures.
Every trial still ran the original fullscreen workload first and then the
original shared workload. The initial build's median combined PSS was
236.108 MiB, against 235.868 MiB for main and 235.481 MiB for #600:
differences of **0.240 MiB** and **0.627 MiB**. The original median excess
did not recur at the same size.

The table gives independent medians of six compositor snapshots, in KiB.
Column medians need not sum to the median total. The
[per-trial table](review-initial-mappings.tsv) includes both processes.

| Compositor measurement | main | #600 | initial `ffce3aab` |
|---|---:|---:|---:|
| PSS | 224,211.5 | 223,803.5 | 224,511 |
| Pss_Anon | 82,836 | 83,034 | 82,826 |
| Pss_File | 141,084.5 | 140,603.5 | 141,301 |
| Pss_Shmem | 248 | 248 | 248 |
| Core-library mappings, PSS | 27,672 | 27,224 | 27,244 |
| Logic-library mappings, PSS | 1,056 | 1,054 | 1,140 |
| `[heap]`, PSS | 50,282 | 50,478 | 50,260 |
| Mappings with no pathname, PSS and Anonymous | 21,544 | 21,544 | 21,544 |
| All NVIDIA-named mappings, PSS | 77,998 | 78,006 | 78,540 |
| `/dev/nvidiactl` mappings, PSS | 24,592 | 24,592 | 25,104 |

The [pathname table](review-initial-mapping-paths.tsv) records the selected
core, logic, heap and NVIDIA-named mappings separately. The
`/dev/nvidiactl` mapping had 24,592 KiB PSS in every baseline capture.
The initial build had 25,104 KiB in four captures and 28,688 KiB in rounds
4 and 6. Those two higher snapshots account for its larger file-mapping
values in those rounds: compositor Pss_File was 144,645 and 144,860 KiB,
against 141,121–141,318 KiB in its other four captures. NVIDIA library
mapping PSS stayed essentially constant; the larger named mapping was
the device mapping, whose pages Linux included in Pss_File. This locates
the repeated variation, but does not identify which compositor operation
caused the resident device pages to increase.

The named device mapping's detailed resident categories were:

| Captures | Size KiB | Rss KiB | Pss KiB | Private_Dirty KiB | Shared_Clean KiB |
|---|---:|---:|---:|---:|---:|
| All 12 baseline captures | 24,596 | 24,596 | 24,592 | 24,592 | 4 |
| Initial rounds 1, 2, 3 and 5 | 25,108 | 25,108 | 25,104 | 25,104 | 4 |
| Initial rounds 4 and 6 | 28,692 | 28,692 | 28,688 | 28,688 | 4 |

Private_Clean, Shared_Dirty and Anonymous were zero in all those device
mapping aggregates. The higher initial captures therefore had 3,584 KiB
more resident private dirty pages than the other initial captures;
the change was not merely a different PSS sharing fraction. Size, read
from the archived full smaps, equaled Rss in all 18 device-mapping
aggregates. The reduced pathname table omits Size.

The initial compositor's median Pss_Anon and `[heap]` PSS were slightly
below both baselines. Its unnamed mappings had the same total resident
anonymous memory as the baselines in all 18 captures. The
[region table](review-initial-mapping-regions.tsv) groups unnamed and
explicitly named anonymous VMAs by pathname, permissions and region
size. For example, all 18 servers had three 65,404 KiB inaccessible
regions with zero PSS and one 16,952 KiB writable private region with
14,844 KiB anonymous PSS. Such region shapes do not establish which
allocator or library owns their allocations. These captures do not show
a persistent anonymous-memory increase in the initial build, and cannot
rule out behavior outside this workload or identify the original run's
unrecorded mappings.

The ordinary post-timing PSS sample exactly matched the frozen rollup in
all 36 process captures. PSS, Pss_Anon, Pss_File and Pss_Shmem also stayed
unchanged between the frozen rollups immediately before and after reading
smaps. Summing per-VMA integer PSS was 10–12 KiB below compositor rollup
PSS because the individual mapping values are rounded; totals use the
rollups. Combined totals sum server and client in each trial before
taking the median. The client medians were 17,263, 17,313 and 17,271 KiB
for main, #600 and initial respectively.

## Capture provenance

The source revisions, production build method, environment and immutable
fullscreen client are those in [the initial run record](review-initial-run.txt).
We extracted its preserved `final-source.tar` into the scratch directory
`/tmp/sekka-604-perf.UHAMincb/source-mapping`. Of the 2,327 files in the
initial Aizome content manifest, only `tests/protocols/shm_bench.rs`
changed. Its [nine-line patch](review-initial-mapping-driver.patch) runs
after the normal shared measurement, before the local Wayland objects
are dropped: print server/client PIDs, flush stdout and stop the driver
with SIGSTOP. No measured compositor source or binary changed.

The scratch driver target was independently seeded from
`initial-driver-target`, then rebuilt in the root flake's Aizome shell:

```sh
cargo test --locked --release --manifest-path desktop/aizome/Cargo.toml \
  --target-dir /tmp/sekka-604-perf.UHAMincb/mapping-driver-target \
  -j 12 -p aizome-comp --test protocols --no-run
```

We copied all three production executables and their core/logic libraries
together into private `mapping-main`, `mapping-pr600` and `mapping-initial`
directories with `cp --reflink=never`. Each copied byte matched the
corresponding [initial artifact identity](review-initial-identities.tsv).
All three used the original immutable main fullscreen client. The
scratch driver's own rebuilt libraries remained separate from those of
every measured compositor; this diagnostic's absolute client PSS should
not be treated as the original driver's absolute PSS.

The [capture program](review-initial-mapping-capture.py) ran under
`tests/performance/lock-measure`, pinned with `taskset --cpu-list
24,27,29,31`. Coordinated builds, tests and other measurements were held
throughout the interval. The four SMT siblings were **0.030% busy** on
average, excluding idle and I/O wait; the
[CPU counter changes](review-initial-mapping-cpu.tsv) use the first eight
`/proc/stat` counters.

The observer blocked on the driver's stdout during timing. After its
capture marker, it confirmed that all driver threads had stopped,
stopped the compositor and confirmed all its threads had stopped, then
read each process's smaps_rollup, smaps and smaps_rollup again. It saved
the executable path, command line and capture metadata, then resumed
both processes. The [normal sample lines](review-initial-mapping-samples.tsv)
retain all measurements taken before the hold. These additional CPU
observations are diagnostic, not the final performance comparison.

The [parser](review-initial-mapping-summarize.py) produced the mapping
tables from those captures. Categories refer to mapping pathnames, not
allocation call sites: “NVIDIA-named” includes both NVIDIA libraries and
`/dev/nvidiactl`; “unnamed” means the pathname field was empty.
The [13 artifact identities](review-initial-mapping-identities.tsv)
were identical before and after all 18 captures. The initial raw data,
CPU counters and identity file also retained their original hashes.
Raw smaps and rollups remain on `wx-workstation` under
`/tmp/sekka-604-perf.UHAMincb/mapping-evidence/{round-build}/`;
their [SHA-256 manifest](review-initial-mapping-raw-sha256.tsv) records
each capture and its metadata. Manifest names are relative to that remote
directory; the capture and parser scripts are copied here under the
longer evidence filenames linked above.

A durable artifact copy preserves exactly the 234 files covered by that
manifest, including full smaps/rollups and mapping Size, in
`pr604-initial-shm-mappings.tar.gz`.
The archive is 481,945 bytes with SHA-256
`cb62d00095bd6e27cd124af575dbadb828a320e082fe1ae74a43877565009c86`.
Its member list and every extracted file's byte length and SHA-256 were
verified against the manifest after transfer. A copy of the manifest
and an archive checksum sidecar are stored beside it. The archive is retained
with the PR #604 measured artifacts, outside workstation scratch storage;
request it by archive name and content hash from the repository maintainer.
No personal machine path is needed to identify or verify the archive.
