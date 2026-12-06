#!/usr/bin/env bash
# Build Norrlog for this machine: the release app and daemon in
# target/release, which the launcher (install-launcher.sh) runs.
#
#     packaging/build-local.sh [cargo build args...]
set -euo pipefail
ROOT=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
cd "$ROOT"
exec cargo build --release -p norrlog -p norrlogd "$@"
