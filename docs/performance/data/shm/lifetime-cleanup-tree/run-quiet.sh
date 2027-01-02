#!/usr/bin/env bash
set -euo pipefail
exec flock --nonblock /tmp/sekka-tree-walk-final.lock taskset -c 5 /tmp/sekka-tree-r7-final-refresh/run-controlled.sh "${1:?provide a new result directory}"
