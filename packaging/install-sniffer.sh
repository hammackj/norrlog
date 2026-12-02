#!/usr/bin/env bash
# Install norrlog-sniff, the capture helper behind norrlogd's live packet
# reader (the collect feature), with the one privilege it needs
# (CAP_NET_RAW) and no other. Asks for sudo once, for
# setcap.
#
# It goes to ~/.local/libexec/norrlog-collector/ rather than being run from
# target/: a rebuilt binary loses its capability, so the installed copy is
# one that only changes when this script runs again. Run it again after
# norrlog-sniff itself changes. The directory keeps the name the standalone
# collector gave it, so an installed copy carries on working.
#
#   packaging/install-sniffer.sh            build, install, grant
#   packaging/install-sniffer.sh --remove   take it away again
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
dest="$(realpath -m "$HOME/.local/libexec/norrlog-collector")"
bin="$dest/norrlog-sniff"

if [[ "${1:-}" == "--remove" ]]; then
    rm -f "$bin"
    rmdir "$dest" 2>/dev/null || true
    echo "removed $bin"
    exit 0
fi

if [[ "$(uname -s)" != Linux ]]; then
    echo "live capture is Linux only so far" >&2
    exit 2
fi
command -v setcap >/dev/null || { echo "setcap not found (package: libcap)" >&2; exit 1; }

cargo build --release --manifest-path "$here/Cargo.toml" -p norrlog-wire --bin norrlog-sniff
mkdir -p "$dest"
install -m 755 "${CARGO_TARGET_DIR:-$here/target}/release/norrlog-sniff" "$bin"

# A file capability is ignored on a filesystem mounted nosuid; say so
# rather than leave norrlogd reporting "permission denied".
if findmnt -no OPTIONS --target "$dest" 2>/dev/null | tr ',' '\n' | grep -qx nosuid; then
    echo "warning: $dest is on a nosuid mount, where the capability will not take effect" >&2
fi

# sudo needs a terminal to ask for the password. Run without one (from an
# editor, or `!` in Claude Code), ask through the desktop with pkexec.
if [[ -t 0 ]] || ! command -v pkexec >/dev/null; then
    echo "granting CAP_NET_RAW to $bin (sudo setcap)"
    sudo setcap cap_net_raw+ep "$bin" || {
        echo "could not run sudo; in a terminal, run:" >&2
        echo "  sudo setcap cap_net_raw+ep $bin" >&2
        exit 1
    }
else
    echo "granting CAP_NET_RAW to $bin (pkexec setcap: answer the desktop's password prompt)"
    pkexec "$(command -v setcap)" cap_net_raw+ep "$bin"
fi
getcap "$bin"
echo "installed; norrlogd starts it by itself"
