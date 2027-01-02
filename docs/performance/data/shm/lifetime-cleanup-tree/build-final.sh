#!/usr/bin/env bash
set -euo pipefail
area=/tmp/sekka-tree-r7-final-refresh
cd "$area"
export CARGO_TARGET_DIR="$area/target"
unset RUSTC_WRAPPER
rustc -vV > compiler.txt
cargo -V > cargo.txt
command -v rustc > compiler-path.txt
command -v cargo > cargo-path.txt
sha256sum "$(command -v rustc)" "$(command -v cargo)" > tool-binaries.sha256
readlink -f "$(command -v rustc)" > compiler-realpath.txt
readlink -f "$(command -v cargo)" > cargo-realpath.txt
for key in RUSTFLAGS CARGO_ENCODED_RUSTFLAGS RUSTDOCFLAGS RUSTC CC CXX AR PKG_CONFIG_PATH LIBCLANG_PATH LD_LIBRARY_PATH LIBGL_ALWAYS_SOFTWARE __EGL_VENDOR_LIBRARY_FILENAMES CARGO_BUILD_BUILD_DIR CARGO_TARGET_DIR; do
 printf '%s=%s\n' "$key" "${!key-}"
done > selected-build-inputs.txt
cmp compiler.txt HISTORY-baseline-compiler.txt
sha256sum -c SOURCES.sha256 > build-source-check-before.txt
cp lookup/Cargo.lock resolved-Cargo.lock.before
for backend in rust system; do
 features=()
 if test "$backend" = system; then features=(--features smithay/use_system_lib); fi
 log="build-lookup-$backend.log"
 date -u --iso-8601=ns > "build-lookup-$backend.started"
 cargo build --release --offline --locked --manifest-path lookup/Cargo.toml "${features[@]}" > "$log" 2>&1
 cp "$CARGO_TARGET_DIR/release/tree-walk-lookup-r7-final" "lookup-$backend-final"
 date -u --iso-8601=ns > "build-lookup-$backend.stopped"
 tail -8 "$log"
done
cp lookup/Cargo.lock resolved-Cargo.lock.after
cmp resolved-Cargo.lock.before resolved-Cargo.lock.after
sha256sum -c SOURCES.sha256 > build-source-check-after.txt
sha256sum main-rust-final candidate-rust-final lookup-rust-final main-system-final candidate-system-final lookup-system-final > EXPECTED-BINARIES.sha256
file main-rust-final candidate-rust-final lookup-rust-final main-system-final candidate-system-final lookup-system-final > ELF-files.txt
for image in main-rust-final candidate-rust-final lookup-rust-final main-system-final candidate-system-final lookup-system-final; do readelf -n "$image" > "$image.notes"; done
cargo metadata --offline --locked --format-version=1 --manifest-path lookup/Cargo.toml --features smithay/use_system_lib > cargo-metadata.json 2> cargo-metadata.stderr
printf 'FINAL_LOOKUP_BUILDS_COMPLETE_TIMING_NOT_RUN\n' > build-status.txt
date -u --iso-8601=ns > build-ready.utc
