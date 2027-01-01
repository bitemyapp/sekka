#!/bin/sh
# Render the mocks of one direction into a contact sheet, six to a row.
#   nix shell nixpkgs#librsvg nixpkgs#imagemagick -c docs/icon-mocks/sheet.sh DIRECTION SIZE GROUND OUT.png [NAME...]
#   e.g. ... sheet.sh B 128 '#1a1b26' /tmp/b.png hotaru hako
set -e
svg=$(dirname "$0")/svg/$1; size=$2; ground=$3; out=$4; shift 4
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
[ $# -gt 0 ] || set -- $(ls "$svg" | sed 's/\.svg$//')
for name in "$@"; do
  rsvg-convert -w "$size" -h "$size" "$svg/$name.svg" -o "$tmp/$name.png"
  set -- "$@" "$tmp/$name.png"; shift
done
magick montage "$@" -tile 6x -geometry "${size}x${size}+6+6" -background "$ground" "$out"
