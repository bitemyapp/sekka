# Lifecycle and traversal: separate matched mapping captures

These **18 diagnostic captures** followed the original [72 timing observations](lifecycle-traversal.tsv).
They use the same frozen production images and common animation client in all
six balanced orders. They do not replace original medians, ranges or highs.
Current source is f5332e636ad0e9d11814053810def8e1fe85e10e. Original combined-PSS
median gaps were +0.6826171875 MiB versus Main and **+1.158203125 MiB versus
PR #600**; the current GLES shared range was 234.57421875–**238.34375 MiB**.

The shared workload and snapshot timing use preserved Parent-snapshots
post-sample instrumentation ([patch](review-initial-mapping-driver.patch)).
The SHM workload file is byte-identical between that source and f533.
The separately compiled held driver SHA-256 is
`06d3025f8e78a463be240931954450bf536a00005843612c2cf8aa1674fa345b`;
it is distinct from the timing driver. The actual
[capture program](lifecycle-traversal-mapping-capture.py) and
[13 artifact hashes](lifecycle-traversal-mapping-identities.json) identify all
selected production/client/held-driver ELFs. These are the actual f533 production
libraries, not older mapping-stage images.

After the ordinary sample and client stop, the observer stops the compositor,
checks all threads are stopped, reads rollup/smaps/rollup for both processes,
then resumes them. All **36** frozen rollup pairs were stable. Normal and frozen
PSS matched for **35/36** process observations; round 6 current client increased
by 4 KiB of anonymous PSS. Individual VMA rounding means their PSS sum need not
equal rollup PSS. All 18 captures exited successfully.

[Process categories](lifecycle-traversal-mappings.tsv),
[selected mapping paths](lifecycle-traversal-mapping-paths.tsv),
[anonymous regions](lifecycle-traversal-mapping-regions.tsv),
[ordinary workload samples](lifecycle-traversal-mapping-samples.tsv),
[raw-capture manifest](lifecycle-traversal-mapping-raw-sha256.tsv) and the
[summarizer](lifecycle-traversal-mapping-summarize.py) preserve all observations.
Every one of the 216 raw files passed manifest hash/size checks after transfer.

UTC interval: 2027-01-02T12:15:21.139859+00:00–2027-01-02T12:17:51.171158+00:00.
All other workers remained paused through this extended locked window.
[SMT siblings](lifecycle-traversal-mapping-cpu.tsv) averaged 0.0249935573% busy.
The 13 diagnostic ELF hashes matched before/after; all 18 normal source/artifact
identities, all 5,989 source files/symlinks, compiler/configured environment
hashes and observed host/GPU/CPU metadata matched after it.

## Process and mapping categories

Values are KiB, median (minimum–maximum), across six captures per arm.
Rollup Pss_Anon, Pss_File and Pss_Shmem are physical page categories.

| Role / category | Main | PR #600 | Lifecycle and traversal |
|---|---:|---:|---:|
| server PSS | 224,003 (223,843–224,159) | 223,760 (223,548–224,696) | 226,366 (224,386–228,382) |
| server anonymous PSS | 82,680 (82,520–82,836) | 82,920 (82,708–83,856) | 82,772 (82,584–82,996) |
| server file PSS | 141,075 (141,075–141,075) | 140,592 (140,592–140,592) | 143,346 (141,554–145,138) |
| server shmem PSS | 248 (248–248) | 248 (248–248) | 248 (248–248) |
| server private clean | 112,680 (112,680–112,680) | 112,196 (112,196–112,196) | 112,652 (112,652–112,652) |
| server private dirty | 107,512 (107,352–107,668) | 107,752 (107,540–108,688) | 109,908 (107,928–111,924) |
| server shared clean | 9,344 (9,344–9,344) | 9,340 (9,340–9,340) | 9,324 (9,324–9,324) |
| server shared dirty | 16 (16–16) | 16 (16–16) | 16 (16–16) |
| client PSS | 17,136 (17,136–17,136) | 17,144 (17,140–17,144) | 17,100 (17,100–17,104) |
| client anonymous PSS | 2,244 (2,244–2,244) | 2,252 (2,248–2,252) | 2,200 (2,200–2,204) |
| client file PSS | 14,892 (14,892–14,892) | 14,892 (14,892–14,892) | 14,900 (14,900–14,900) |
| client shmem PSS | 0 (0–0) | 0 (0–0) | 0 (0–0) |
| client private clean | 11,316 (11,316–11,316) | 11,316 (11,316–11,316) | 11,332 (11,332–11,332) |
| client private dirty | 2,244 (2,244–2,244) | 2,252 (2,248–2,252) | 2,200 (2,200–2,204) |
| client shared clean | 7,168 (7,168–7,168) | 7,168 (7,168–7,168) | 7,152 (7,152–7,152) |
| client shared dirty | 0 (0–0) | 0 (0–0) | 0 (0–0) |

Combined diagnostic PSS medians were 241,139 KiB Main (240,979–241,295),
240,904 KiB PR #600 (240,692–241,840), and 243,466 KiB current
(241,486–245,482). Diagnostic median gaps are **+2.2724609375 MiB** and
**+2.501953125 MiB**, larger than original timing-set median gaps.
They remain additional variability, not selected replacement observations.

These *file-backed VMA* groups use MAP_PRIVATE/MAP_SHARED. Their PSS includes
COW anonymous pages within those mappings; it is not physical file-only PSS.
Ordinary file VMAs exclude device mappings. Detailed file-VMA anonymous/private/
shared clean/dirty fields remain in the process-category TSV.

| Server mapping group | Main | PR #600 | Lifecycle and traversal |
|---|---:|---:|---:|
| Private file VMA PSS | 68,073 (68,073–68,073) | 67,641 (67,641–67,641) | 68,200 (68,200–68,200) |
| Shared file VMA PSS | 5,844 (5,844–5,844) | 5,808 (5,808–5,808) | 5,728 (5,728–5,728) |
| Device VMA PSS | 24,592 (24,592–24,592) | 24,592 (24,592–24,592) | 26,896 (25,104–28,688) |
| Selected core library PSS | 27,672 (27,672–27,672) | 27,224 (27,224–27,224) | 27,832 (27,832–27,832) |
| Selected logic library PSS | 1,056 (1,056–1,056) | 1,056 (1,056–1,056) | 1,072 (1,072–1,072) |
| Heap PSS | 50,128 (49,968–50,284) | 50,368 (50,156–51,304) | 50,216 (50,028–50,440) |
| Nvidia-named VMA PSS | 77,984 (77,984–77,984) | 77,968 (77,968–77,968) | 80,248 (78,456–82,040) |

All twelve baseline server /dev/nvidiactl aggregates have Size/RSS 24,596 KiB,
PSS/private-dirty 24,592 KiB, shared-clean 4 KiB and zero anonymous,
private-clean or shared-dirty pages. Current rounds 3/4/5 have Size/RSS
25,108 KiB and PSS/private-dirty 25,104 KiB; rounds 1/2/6 have Size/RSS
28,692 KiB and PSS/private-dirty 28,688 KiB. Current clusters differ by exactly
**3,584 KiB** in Size, RSS, PSS and private-dirty accounting. The lower cluster
is already 512 KiB above the baselines here. Current server anonymous and heap
PSS medians lie between the two baselines.

This locates a major cluster difference in the **diagnostic set** in Nvidia
VMAs/private-dirty pages. It does not establish the originating operation,
avoidable retention, a structural allocation bound, or mappings behind the
original timing set's uncaptured high. No causal origin is attributed.

Durable raw archive: pr604-lifecycle-traversal-shm-mappings.tar.gz, SHA-256
`566d3efccacab40e96f4a635aa4b4e98be3776b3adb0c588c467799ce1fa4ce7`.
All original and unfavorable observations remain intact.
