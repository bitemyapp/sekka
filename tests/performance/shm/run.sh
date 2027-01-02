#!/usr/bin/env bash
# From the repository root in the aizome dev shell. Pass three release
# directories. Keep the test driver on its own target directory so it
# doesn't share text pages with just one of the measured compositors.
set -euo pipefail
if (( $# != 3 )); then
    echo "usage: $0 MAIN_RELEASE PR600_RELEASE SUCCESSOR_RELEASE" >&2
    exit 2
fi
export CARGO_TARGET_DIR="${SHM_BENCH_TARGET:-$PWD/desktop/aizome/target/shm-driver}"
# Do not activate desktop services or use an existing login's bus.
export DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null
unset WAYLAND_DEBUG
declare -A builds=([main]="$1" [pr600]="$2" [successor]="$3")
export SHM_BENCH_CLIENT SHM_BENCH_EXE
SHM_BENCH_CLIENT=$(realpath -e "$1/examples/sidestep_client")
test_cmd=(cargo test --locked --release --quiet --manifest-path desktop/aizome/Cargo.toml -p aizome-comp --test protocols)
"${test_cmd[@]}" --no-run
printf 'round\trenderer\tbuild\tworkload\twall_us\tframes\tserver_us\tclient_us\tserver_pss_kib\tclient_pss_kib\tserver_shmem_kib\tclient_shmem_kib\treleases\n'
round=0
for order in 'main pr600 successor' 'pr600 successor main' 'successor main pr600' \
             'successor pr600 main' 'pr600 main successor' 'main successor pr600'; do
    ((round+=1))
    for renderer in gles pixman; do
        export SHM_BENCH_RENDERER="$renderer"
        for build in $order; do
            SHM_BENCH_EXE=$(realpath -e "${builds[$build]}/aizome")
            "${test_cmd[@]}" -- --ignored --exact shm_bench::process_costs --nocapture |
                awk -v r="$round" -v g="$renderer" -v b="$build" 'BEGIN {FS=OFS="\t"}
                    $1 == "sample" {$1=r OFS g OFS b; print; n++}
                    END {if (n != 2) exit 1}'
        done
    done
done
