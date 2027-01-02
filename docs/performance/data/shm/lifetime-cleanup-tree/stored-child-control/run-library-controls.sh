#!/usr/bin/env bash
set -euo pipefail
area=/tmp/sekka-r7-tree-proposal
export CARGO_TARGET_DIR="$area/target"
features=backend_drm,backend_gbm,backend_egl,backend_libinput,backend_udev,backend_session_libseat,backend_winit,desktop,renderer_gl,renderer_pixman,renderer_multi,wayland_frontend
for backend in rust system; do
 selected=$features
 if test "$backend" = system; then selected="$features,use_system_lib"; fi
 log="$area/proposal-library-$backend.log"
 status=0
 date -u --iso-8601=ns > "$area/proposal-library-$backend.started"
 cargo build --release --offline --locked --manifest-path "$area/source-proposal/desktop/aizome/smithay/Cargo.toml" --lib --no-default-features --features "$selected" > "$log" 2>&1 || status=$?
 printf '%s\n' "$status" > "$area/proposal-library-$backend.exit"
 date -u --iso-8601=ns > "$area/proposal-library-$backend.stopped"
 tail -15 "$log"
done
