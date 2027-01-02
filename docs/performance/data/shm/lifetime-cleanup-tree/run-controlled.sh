#!/usr/bin/env bash
set -euo pipefail
cd /tmp/sekka-tree-r7-final-refresh
run_dir=${1:?provide a new result directory}
mkdir "$run_dir"
trap 'status=$?; date -u --iso-8601=ns > "$run_dir/stopped.utc"; printf "%s\n" "$status" > "$run_dir/exit-code.txt"' EXIT
export TREE_SAMPLES=1 TREE_BUDGET_NS=40000000 TREE_WARMUPS=256 TREE_MIN_ITERS=128
allowed=$(awk '/^Cpus_allowed_list:/{print $2}' /proc/self/status)
if test "$allowed" != 5; then printf 'Use run-quiet.sh: outer CPU5 affinity is required.\n' >&2; exit 2; fi
snapshot() {
 local stem=$1
 date -u --iso-8601=ns > "$stem.utc"
 cat /proc/stat > "$stem.proc-stat"
 awk '/^processor/{p=$3} (p==5 || p==69) && /^(processor|model name|cpu MHz|physical id|core id|siblings|cpu cores)/{print}' /proc/cpuinfo > "$stem.cpuinfo"
 ps -eLo pid,tid,psr,pcpu,comm > "$stem.threads"
 for item in scaling_governor scaling_cur_freq cpuinfo_cur_freq cpuinfo_max_freq cpuinfo_min_freq; do
  file=/sys/devices/system/cpu/cpu5/cpufreq/$item
  if test -r "$file"; then printf '%s ' "$item" >> "$stem.cpufreq"; cat "$file" >> "$stem.cpufreq"; fi
 done
}
sha256sum -c EXPECTED-BINARIES.sha256 > "$run_dir/binary-check-before.txt"
sha256sum -c SOURCES.sha256 > "$run_dir/source-check-before.txt"
sha256sum -c INPUTS.sha256 > "$run_dir/input-check-before.txt"
cp EXPECTED-BINARIES.sha256 "$run_dir/binaries.sha256"
cp INPUTS.sha256 "$run_dir/inputs.sha256"
cp source-binding.json "$run_dir/source-binding.json"
uname -a > "$run_dir/host.txt"
lscpu -e=CPU,CORE,SOCKET,NODE,ONLINE > "$run_dir/topology.txt"
cat /sys/devices/system/cpu/cpu5/topology/thread_siblings_list > "$run_dir/cpu5-smt-siblings.txt"
cat /proc/self/status > "$run_dir/runner-status.txt"
snapshot "$run_dir/before"
for backend in rust system; do
 for variant in main candidate lookup; do
  TREE_BUDGET_NS=10000000 TREE_WARMUPS=128 TREE_MIN_ITERS=64 taskset -c 5 "./$variant-$backend-final" 0 128 512 2048 > "$run_dir/warm-$variant-$backend.csv" 2> "$run_dir/warm-$variant-$backend.stderr"
 done
done
orders=('main candidate lookup' 'lookup candidate main' 'candidate main lookup' 'lookup main candidate' 'main lookup candidate' 'candidate lookup main')
for round in 0 1 2 3 4 5; do
 backends='rust system'
 if ((round % 2)); then backends='system rust'; fi
 for backend in $backends; do
  snapshot "$run_dir/round$round-$backend-before"
  for variant in ${orders[$round]}; do
   printf 'round=%s backend=%s env TREE_SAMPLES=1 TREE_BUDGET_NS=40000000 TREE_WARMUPS=256 TREE_MIN_ITERS=128 taskset -c 5 ./%s-%s-final 0 128 512 2048\n' "$round" "$backend" "$variant" "$backend" >> "$run_dir/commands.txt"
   taskset -c 5 "./$variant-$backend-final" 0 128 512 2048 > "$run_dir/round$round-$variant-$backend.csv" 2> "$run_dir/round$round-$variant-$backend.stderr"
  done
  snapshot "$run_dir/round$round-$backend-after"
 done
done
snapshot "$run_dir/after"
sha256sum -c EXPECTED-BINARIES.sha256 > "$run_dir/binary-check-after.txt"
sha256sum -c SOURCES.sha256 > "$run_dir/source-check-after.txt"
sha256sum -c INPUTS.sha256 > "$run_dir/input-check-after.txt"
awk 'FNR==NR { if ($1=="cpu5" || $1=="cpu69") { for (i=2;i<=9;i++) total[$1]+=$i; idle[$1]=$5+$6 } next } $1=="cpu5" || $1=="cpu69" { t=0; for(i=2;i<=9;i++)t+=$i; delta=t-total[$1]; idle_delta=$5+$6-idle[$1]; printf "%s total_jiffies=%d idle_jiffies=%d busy_percent=%.6f\n",$1,delta,idle_delta,100*(delta-idle_delta)/delta }' "$run_dir/before.proc-stat" "$run_dir/after.proc-stat" > "$run_dir/cpu-deltas.txt"
date -u --iso-8601=ns > "$run_dir/complete.utc"
printf 'TREE QUIET RUN COMPLETE: %s\n' "$run_dir"
