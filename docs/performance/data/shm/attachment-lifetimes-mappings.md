# Matched memory snapshots for Attachment lifetimes

The 18 GLES shared-buffer captures used the unchanged current production
binaries in [the timing identities](attachment-lifetimes-identities.tsv),
all six build orders, and fresh nonreflink copies. They ran on 2 January
2027 UTC, 05:45:19.711–05:47:49.244. The normal sample and frozen rollup
matched in all 36 server/client snapshots; before/after frozen rollups also
matched. The 72 timing observations remain unchanged.

Combined PSS medians were 241,303 KiB for Main snapshot, 241,015 for PR #600
and 241,176 for Attachment lifetimes: −0.124 MiB and +0.157 MiB relative
to the baselines. The timing run's +3.40/+3.73 MiB median gap did not recur
at that size. These are separate matched diagnostic trials, not replacement
performance observations. Component medians below need not sum to total.

| Compositor measurement, median KiB | Main snapshot | PR #600 | Attachment lifetimes |
|---|---:|---:|---:|
| PSS | 224,226 | 223,964 | 224,110 |
| Pss_Anon | 82,836 | 82,974 | 82,730 |
| Pss_File | 141,118 | 140,619 | 141,108 |
| Heap PSS | 50,276 | 50,416 | 50,166 |
| Core-library PSS | 27,672 | 27,224 | 27,168 |
| NVIDIA-named PSS | 77,994 | 77,988 | 78,510 |

The [pathname table](attachment-lifetimes-mapping-paths.tsv) locates a
variable `/dev/nvidiactl` mapping. All 12 baselines had Size/RSS 24,596 KiB,
PSS/private dirty 24,592 KiB and shared clean 4 KiB. Five current captures
had Size/RSS 25,108 and PSS/private dirty 25,104 KiB. Current round 2 had
28,692 and 28,688 KiB respectively. Anonymous, private clean and shared
dirty were zero in these device aggregates. The high current capture thus
added exactly 3,584 KiB in mapped size, resident memory and private dirty
pages, not merely a changed PSS sharing fraction. Core-library PSS was
constant per build. Anonymous and heap medians were below both baselines.
This locates diagnostic mapping variation without identifying its API or
allocation cause, or retrospectively assigning the timing run's mappings.

## Capture provenance

The [capture program](attachment-lifetimes-mapping-capture.py) and
[parser](attachment-lifetimes-mapping-summarize.py) reused the already-built
Parent snapshots driver with its original
[post-timing hold patch](review-initial-mapping-driver.patch). No production
or driver rebuild was performed for this diagnostic. The timed workload
source is unchanged across stages. The capture driver's absolute client
PSS should not be equated to the timing run's differently built driver.
Its libraries remained independent of all selected production core/logic sets.

The observer ran under `tests/performance/lock-measure`, pinned with
`taskset --cpu-list 24,27,29,31`; coordinated builds/tests were stopped.
It blocked on stdout during timing, confirmed the post-timing client stop,
stopped the compositor and confirmed all threads stopped, then read each
rollup/smaps/rollup and resumed both processes. Retained evidence includes
[normal samples](attachment-lifetimes-mapping-samples.tsv),
[36-row categories](attachment-lifetimes-mappings.tsv),
[anonymous regions](attachment-lifetimes-mapping-regions.tsv),
[CPU counters](attachment-lifetimes-mapping-cpu.tsv) and
[13 unchanged ELF identities](attachment-lifetimes-mapping-identities.tsv).
Current production copies, both baselines and the animation client matched
their timing identities. The original 72-row timing files were not modified.

## Durable raw archive

The [raw manifest](attachment-lifetimes-mapping-raw-sha256.tsv) covers all
216 measured files, including full smaps with mapping Size, both rollups,
PID metadata and protocol output. The durable archive
`pr604-attachment-lifetimes-shm-mappings.tar.gz` is 431,755 bytes, SHA-256
`06cde93640517dba4624b6fd6398db2ccadc770c566a5fd4272a3275fb5ab12b`.
Every member name, byte length and hash was verified before transfer; the
complete archive hash was verified afterward. The archive, manifest and
checksum sidecar are retained with PR #604 measured artifacts outside
scratch storage. Request them by archive name and hash from the maintainer.
The archive contains no model streams or unrelated process mappings.
