#!/usr/bin/env bash
# Run as the QN10 user who owns the rootless Docker daemon.
set -euo pipefail
if [[ $# -lt 1 || $# -gt 2 || $(uname -sm) != 'Linux aarch64' || $EUID == 0 ]]; then
  echo "Usage on the QN10: $0 RUNNER_PACKAGE [STATE_DIRECTORY]" >&2
  exit 2
fi
package=$(realpath "$1")
state=$(realpath -m "${2:-$HOME/sekka-build/runner}")
socket=${XDG_RUNTIME_DIR:?Run this in the build operator session}/docker.sock
docker=(docker --host "unix://$socket")
if ! "${docker[@]}" info --format '{{json .SecurityOptions}}' | grep -q '"name=rootless"'; then
  echo "Expected the operator's rootless Docker daemon at $socket." >&2
  exit 1
fi
test -f "$package/job-image.tar.gz"
test -f "$package/supervisor-image.tar.gz"
umask 077
mkdir -p "$state"/{cache,roots,secrets}
exec 9>"$state/setup.lock"
flock -n 9 || { echo "Another setup is using $state." >&2; exit 1; }

name=sekka-runner-supervisor
if "${docker[@]}" container inspect "$name" >/dev/null 2>&1; then
  installed=$("${docker[@]}" inspect -f '{{index .Config.Labels "computer.sekka.runner.package"}}' "$name")
  secrets=$("${docker[@]}" inspect -f '{{range .Mounts}}{{if eq .Destination "/run/secrets"}}{{.Source}}{{end}}{{end}}' "$name")
  if [[ $installed == "$package" && $secrets == "$state/secrets" ]]; then
    "${docker[@]}" start "$name"
    exit 0
  fi
  echo "A different supervisor exists. Drain and remove it before installing this revision (DEVELOPERS.md)." >&2
  exit 1
fi
if "${docker[@]}" container inspect sekka-runner-job >/dev/null 2>&1; then
  echo "Wait for the active job to finish before installing this revision." >&2
  exit 1
fi

nix-store --realise "$package" --add-root "$state/current" >/dev/null
"${docker[@]}" load -i "$package/job-image.tar.gz"
"${docker[@]}" load -i "$package/supervisor-image.tar.gz"
# Docker translates the isolated job identity to the operator's subordinate
# UIDs/GIDs. Only the job's own output directory needs this ownership.
"${docker[@]}" run --rm --network none --read-only --cap-drop ALL --cap-add CHOWN \
  --security-opt no-new-privileges --volume /nix/store:/nix/store:ro \
  --mount "type=bind,src=$state/roots,dst=/roots" \
  --entrypoint chown sekka-runner-supervisor:latest 30500:30500 /roots
"${docker[@]}" run -d --name "$name" --restart unless-stopped \
  --label "computer.sekka.runner.package=$package" \
  --env "SEKKA_CI_GIT_CACHE_BASE=$state/cache" \
  --env "SEKKA_CI_ROOTS=$state/roots" --env SEKKA_CI_ROOT_MODE=indirect \
  --read-only --tmpfs /tmp:rw,nosuid,nodev --cap-drop ALL --security-opt no-new-privileges \
  --volume "$socket:/var/run/docker.sock" --volume /nix/store:/nix/store:ro \
  --volume "$state/cache:$state/cache" --volume "$state/secrets:/run/secrets:ro" \
  sekka-runner-supervisor:latest
