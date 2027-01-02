#!/usr/bin/env bash
set -euo pipefail
area=/tmp/sekka-r7-tree-proposal
export CARGO_TARGET_DIR="$area/target"
features=backend_drm,backend_gbm,backend_egl,backend_libinput,backend_udev,backend_session_libseat,backend_winit,desktop,renderer_gl,renderer_pixman,renderer_multi,wayland_frontend
rustc -vV > "$area/compiler.txt"
cargo -V > "$area/cargo.txt"
for variant in baseline proposal; do
 for backend in rust system; do
  selected=$features
  if test "$backend" = system; then selected="$features,use_system_lib"; fi
  log="$area/$variant-$backend.log"
  status=0
  date -u --iso-8601=ns > "$area/$variant-$backend.started"
  cargo test --release --offline --locked --manifest-path "$area/source-$variant/desktop/aizome/smithay/Cargo.toml" --lib --no-default-features --features "$selected" topology_tests -- --nocapture --test-threads=1 > "$log" 2>&1 || status=$?
  printf '%s\n' "$status" > "$area/$variant-$backend.exit"
  date -u --iso-8601=ns > "$area/$variant-$backend.stopped"
  tail -25 "$log"
 done
done
