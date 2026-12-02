#!/usr/bin/env bash
# Build Norrlog for this machine: the release app and daemon in
# target/release, which the launcher (install-launcher.sh) runs.
#
#     packaging/build-local.sh [cargo build args...]
#
# Unlike the published releases, this build includes packet collection (the
# daemon's `collect` feature). Collection also needs the capture helper,
# norrlog-sniff, installed with its capability: packaging/install-sniffer.sh.
set -euo pipefail
ROOT=$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)
cd "$ROOT"
exec cargo build --release -p norrlog -p norrlogd --features norrlogd/collect "$@"
