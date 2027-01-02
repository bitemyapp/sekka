# SHM buffer release costs in Aizome

We compared main (`ede121c1`), PR #600 (`a8c13206`) and the in-tree
Smithay implementation (`b7d6ee67`). We measured each optimized build
six times per renderer and workload. We repeated all 72 observations
with byte-for-byte copies to investigate an apparent memory increase.

## Fullscreen animation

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

## One buffer shared by 128 synchronized children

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

## Where the extra resident pages came from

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
fullscreen workload locates the difference. Two seconds after each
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

Measured on 1 January 2027 on an AMD Threadripper PRO 9985WX, Linux
7.3.1, Rust 1.100.1 and Pixman 0.46.4. GLES used the NVIDIA RTX PRO
6000 Blackwell Max-Q on `/dev/dri/renderD128` with driver 615.78.08.
All runs used Linux CPUs 24, 27, 29 and 31, four physical cores on one
L3 cache with amd-pstate-epp set to balance_performance. Unrelated Nix
builds and VMs shared the host. The four SMT siblings averaged 10.3%
busy in the [original run](data/shm/cpu.tsv) and 13.8% in the
[repeat](data/shm/copies-cpu.tsv).
These files give changes in the first eight CPU counters from
`/proc/stat` across each run. Busy excludes idle and I/O wait.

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

The [original observations](data/shm/results.tsv) and
[repeat](data/shm/copies.tsv) give both Linux process clocks in µs,
including all threads. Counting just time inside the draw
loop would miss the GLES upload at commit. Memory is proportional set
size (PSS) from `/proc/PID/smaps_rollup` immediately after timing.
Sum the two processes' PSS to count shared pages proportionally.
`Pss_Shmem` is already part of PSS. It includes other shared mappings
besides the client's buffer pool. These are end-of-run snapshots of host
memory. Peak allocations, VRAM, scanout and multi-GPU rendering are
outside this measurement.

## Reproducing

Start at the repository root on the successor revision with the two
baseline commits fetched. Use Bash in the root `nix develop .#aizome` shell
for all builds. Choose four available physical cores sharing a cache for
`taskset` and keep other builds and benchmarks off those cores.

```bash
scratch=$(mktemp -d)
mkdir "$scratch/main" "$scratch/pr600"
git archive ede121c1 | tar -x -C "$scratch/main"
git archive a8c13206 | tar -x -C "$scratch/pr600"
for tree in "$scratch/main" "$scratch/pr600" "$PWD"; do
  cargo build --locked --release -j 24 --manifest-path "$tree/desktop/aizome/Cargo.toml" \
    --target-dir "$tree/desktop/aizome/target" -p aizome-comp --bin aizome \
    --example sidestep_client --example frame_bench
done

release=desktop/aizome/target/release
originals=("$scratch/main/$release" "$scratch/pr600/$release" "$PWD/$release")
run=(tests/performance/lock-measure taskset --cpu-list "24,27,29,31" tests/performance/shm/run.sh)
"${run[@]}" "${originals[@]}" > "$scratch/results.tsv"

for i in 0 1 2; do
  mkdir "$scratch/copy-$i"
  cp --reflink=never "${originals[$i]}"/{aizome,libaizome_comp_core.so,libaizome_comp_logic.so} "$scratch/copy-$i/"
done
ln -s "${originals[0]}/examples" "$scratch/copy-0/examples"
"${run[@]}" "$scratch"/copy-{0,1,2} > "$scratch/copies.tsv"
```
