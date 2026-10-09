#!/bin/sh
# Copies the working tree to the Pi over ssh and builds it there.
#   scripts/pi-deploy.sh user@pi-host [remote-dir]     (remote-dir defaults to hrv-laser)
# One-time setup on the Pi: see "Raspberry Pi" in README.md.
set -eu
host=${1:?usage: $0 user@host [remote-dir]}
dir=${2:-hrv-laser}
cd "$(dirname "$0")/.."
tar --exclude=./target --exclude=./.git -czf - . |
    ssh "$host" "mkdir -p '$dir' && tar -xzf - -C '$dir' && cd '$dir' && . \"\$HOME/.cargo/env\" && cargo build --release"
echo "built on $host: ~/$dir/target/release/hrv-laser"
