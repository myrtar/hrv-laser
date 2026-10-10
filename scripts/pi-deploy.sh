#!/bin/sh
# Copies the working tree to the Pi over ssh and builds it there.
#   scripts/pi-deploy.sh user@pi-host [remote-dir]     (remote-dir defaults to hrv-laser)
# Run configs (*.toml other than Cargo.toml) are only copied if the Pi doesn't have them
# yet, so settings tuned on the Pi survive a redeploy. Delete one on the Pi to get a fresh copy.
# The show data (show/: playlist, scores, uploaded SVGs) is never copied either way.
# One-time setup on the Pi: see "Raspberry Pi" in README.md.
set -eu
host=${1:?usage: $0 user@host [remote-dir]}
dir=${2:-hrv-laser}
cd "$(dirname "$0")/.."
configs=$(ls ./*.toml | grep -vx './Cargo.toml')
excludes=$(for f in $configs; do printf ' --exclude=%s' "$f"; done)
# shellcheck disable=SC2086  # $excludes is a list of options
tar --exclude=./target --exclude=./.git --exclude=./show $excludes -czf - . |
    ssh "$host" "mkdir -p '$dir' && tar -xzf - -C '$dir'"
# shellcheck disable=SC2086
tar -czf - $configs |
    ssh "$host" "tar -xzf - -C '$dir' --skip-old-files && cd '$dir' && . \"\$HOME/.cargo/env\" && cargo build --release"
echo "built on $host: ~/$dir/target/release/hrv-laser (configs already on the Pi left as they were)"
