# Matched memory snapshots for Validated commits

The 18 GLES shared-buffer captures used exact frozen production source
[`3fd2b2eff582662c68783b5719e46248a3ec31ce`](https://github.com/bitemyapp/sekka/pull/604/commits/3fd2b2eff582662c68783b5719e46248a3ec31ce),
both unchanged baselines, all six balanced orders and fresh nonreflink
copies. They ran on 2 January 2027 UTC, 07:04:08.034–07:06:37.206.
All 36 normal/frozen PSS pairs matched exactly, as did both frozen rollups.
The 72 timing observations remain unchanged.

Combined diagnostic PSS medians were 241,367.5 KiB for Main snapshot,
240,847.5 for PR #600 and 241,525 for Validated commits: +0.154 MiB and
+0.662 MiB relative to the baselines. The timing run's +1.91/+2.36 MiB
median gap did not recur at that size. These are separate diagnostic
trials using a different held driver, not replacement timing observations.
Component medians below need not sum to total.

| Compositor measurement, median KiB | Main snapshot | PR #600 | Validated commits |
|---|---:|---:|---:|
| PSS | 224,291.5 | 223,731.5 | 224,418 |
| Pss_Anon | 82,950 | 82,828 | 82,918 |
| Pss_File | 141,093.5 | 140,636 | 141,196 |
| Heap PSS | 50,396 | 50,270 | 50,350 |
| Core-library PSS | 27,672 | 27,224 | 27,244 |
| NVIDIA-named PSS | 77,980 | 77,982 | 78,500 |

The [pathname table](validated-commits-mapping-paths.tsv) shows all 12
baseline `/dev/nvidiactl` aggregates at Size/RSS 24,596 KiB and PSS/private
dirty 24,592 KiB. Five current captures had Size/RSS 25,108 and PSS/private
dirty 25,104. Current round 2 had 28,692 and 28,688 respectively: exactly
3,584 KiB more Size, RSS, PSS and private dirty pages than the other five
current captures. Shared clean was 4 KiB; anonymous, private clean and
shared dirty were zero in all these device aggregates.

Current round 1 was also high, in a different category: Pss_Anon was
85,208 KiB and heap PSS was 52,644 KiB, against 82,600–83,012 and
50,036–50,444 respectively in the remaining current captures. Core-library
PSS was constant per build. Current anonymous and heap medians fell
between the baselines. Both high observations remain explicit in the
[36-row categories](validated-commits-mappings.tsv) and
[anonymous-region table](validated-commits-mapping-regions.tsv).
These records locate variation without proving its originating operation,
an avoidable retained allocation, or this timing run's uncaptured mappings.

## Capture provenance

The [capture program](validated-commits-mapping-capture.py) and
[parser](validated-commits-mapping-summarize.py) reused the preserved held
Parent snapshots driver from
[`ffce3aab6cd99201e7821f6818707335644a25df`](https://github.com/bitemyapp/sekka/pull/604/commits/ffce3aab6cd99201e7821f6818707335644a25df)
with the [post-timing hold patch](review-initial-mapping-driver.patch).
That patch has SHA-256
`2e085a3a067e90183bbb7dcd918805153d7928ec18a90741475345e7b63f8b90`;
the held driver ELF has SHA-256
`06d3025f8e78a463be240931954450bf536a00005843612c2cf8aa1674fa345b`.
This is not the 3fd timing driver. No driver or production rebuild was
performed during this diagnostic. The timed workload source is unchanged
across these stages. Diagnostic absolute client PSS is kept distinct from
timing; the driver libraries were independent of every selected production
core/logic set.

The observer ran under `tests/performance/lock-measure`, pinned with
`taskset --cpu-list 24,27,29,31`; coordinated builds/tests were paused.
It blocked on stdout during timing, confirmed the client's post-timing stop,
stopped the compositor and confirmed all threads stopped, then read each
rollup/smaps/rollup and resumed both processes. The
[normal samples](validated-commits-mapping-samples.tsv),
[CPU counters](validated-commits-mapping-cpu.tsv) and
[13 unchanged ELF identities](validated-commits-mapping-identities.tsv)
retain the evidence. SMT siblings averaged 0.0285% busy. All selected
production copies and the animation client matched their timing identities.

## Durable raw archive

The [raw manifest](validated-commits-mapping-raw-sha256.tsv) covers all
216 measured files, including full smaps with mapping Size, both rollups,
PID metadata and protocol output. The durable archive
`pr604-validated-commits-shm-mappings.tar.gz` is 431,631 bytes, SHA-256
`6401483c3e19ee983f7ce06ba25321bbaa08a95e766d2b0707a9df1e75747916`.
All member names, byte lengths and hashes were verified before transfer;
the complete archive hash was verified afterward. Archive, manifest and
checksum sidecar are preserved with PR #604 measured artifacts outside
scratch storage. Request them by archive name and hash from the maintainer.
The archive contains no model streams or unrelated process mappings.
