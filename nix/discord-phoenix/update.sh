#!/usr/bin/env bash
set -euo pipefail

for tool in curl jq; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    printf 'update.sh: %s is required on PATH (try: nix shell nixpkgs#curl nixpkgs#jq -c %s)\n' "$tool" "$0" >&2
    exit 1
  fi
done

sources=$(dirname -- "$0")/sources.json
work=$(mktemp -d "${sources}.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

fetch() {
  local system=$1 platform=$2 arch=$3 channel=$4
  local key="$system-$channel"
  local status
  status=$(curl --silent --show-error --max-time 30 --get \
    --output "$work/manifest" --write-out '%{http_code}' \
    --data-urlencode "channel=$channel" --data-urlencode "platform=$platform" \
    --data-urlencode "arch=$arch" https://updates.discord.com/distributions/phoenix/manifests/latest)
  if [[ $status != 200 ]]; then
    printf '%s: manifest request returned HTTP %s\n' "$key" "$status" >&2
    return 1
  fi

  jq -e --arg key "$key" --arg system "$system" --arg target "$platform/$arch" --arg channel "$channel" '
      if .required_modules == [] then .full
      else error("\($key): standalone host cannot supply required_modules=\(.required_modules)")
      end
      | (.host_version | map(tostring) | join(".")) as $version
      | select($version | test("^[0-9]+(\\.[0-9]+)+$"))
      | select(.url == "https://\($channel).dl2.discordapp.net/distro/phoenix/\($channel)/\($target)/\($version)/full.distro")
      | select(.package_sha256 | test("^[0-9a-f]{64}$"))
      | {($channel): {($system): {version: $version, url, hash: ("sha256:" + .package_sha256)}}}' "$work/manifest" > "$work/$key.json"
}

fetch x86_64-linux linux x64 stable
jq -s 'reduce .[] as $entry ({}; . * $entry)' "$work"/*.json > "$work/sources.json"

if ! cmp -s "$sources" "$work/sources.json"; then
  mv -- "$work/sources.json" "$sources"
  echo "Updated $sources"
else
  echo "Already up to date"
fi
