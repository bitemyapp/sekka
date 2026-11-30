#!/usr/bin/env bash
# Build the native ARM image on an x86_64 Linux workstation with user
# namespaces and namespaced binfmt_misc. Run from the checked-out Sekka root.
set -euo pipefail
if [[ $# == 0 || ! -f flake.lock || $(uname -sm) != 'Linux x86_64' ]]; then
  echo 'Usage (from the Sekka checkout on x86_64 Linux): build-aarch64-iso.sh BUILD_DIRECTORY [NIX_BUILD_FLAGS...]' >&2
  exit 2
fi
flake=.
if [[ $(git rev-parse --is-shallow-repository 2>/dev/null) == true ]]; then
  flake='.?shallow=1'
fi
umask 077
mkdir -p -- "$1"
work=$(realpath -- "$1")
shift
mkdir -p "$work/registry" "$work/store"
# Root the interpreter for the whole run. Using an immutable store path also
# keeps the registered interpreter name independent of the build directory.
nix build --no-update-lock-file --inputs-from "$flake" nixpkgs#pkgsStatic.qemu-user --out-link "$work/qemu-user"
# Chanoma's PlayStation firmware contains MIPS code on every Sekka host.
# Build its fixed-output package with the workstation's native toolchain so
# an empty ARM store needn't compile a MIPS cross compiler under QEMU.
nix build --no-update-lock-file --accept-flake-config "$flake#psx-openbios" --out-link "$work/psx-openbios"
emulator=$(realpath "$work/qemu-user/bin/qemu-aarch64")
unshare --user --map-root-user --mount --fork bash -s -- "$work" "$emulator" "$flake" "$@" <<'BUILD'
set -euo pipefail
work=$1
emulator=$2
flake=$3
shift 3
mount --make-rprivate /
mount -t binfmt_misc binfmt_misc "$work/registry"
# ELF64 little-endian AArch64 executables and PIEs. P preserves argv[0]
# for wrapped Nix programs, F keeps the static emulator open across chroots.
magic='\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\xb7\x00'
mask='\xff\xff\xff\xff\xff\xff\xff\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff'
printf '%s' ":sekka-aa64:M::$magic:$mask:$emulator:PF" > "$work/registry/register"
nix --option build-users-group "" copy --to "local?root=$work/store" "$(readlink "$work/psx-openbios")"
nix --store "local?root=$work/store" --option build-users-group "" \
  --option require-drop-supplementary-groups false --option sandbox true \
  --option extra-platforms aarch64-linux build --max-jobs 4 --cores 4 \
  --no-update-lock-file --accept-flake-config --out-link "$work/iso-root" \
  "$flake#packages.aarch64-linux.iso" "$@"
BUILD

# Nix records logical /nix/store paths in its GC roots. Expose the bytes at
# their physical location in the private store for Kakehashi and sha256sum.
output="$work/store$(readlink "$work/iso-root")"
ln -sfnT "$output/iso" "$work/iso"
ls -lh "$work/iso/"*.iso
(cd "$work/iso" && sha256sum ./*.iso) | tee "$work/SHA256SUMS"
