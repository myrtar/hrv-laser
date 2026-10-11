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
# Stamped into the program and shown in the web UI, to tell which build is running.
build="$(git describe --always --dirty 2>/dev/null || echo unknown) $(date +%Y-%m-%d_%H:%M)"
configs=$(ls ./*.toml | grep -vx './Cargo.toml')
excludes=$(for f in $configs; do printf ' --exclude=%s' "$f"; done)
# shellcheck disable=SC2086  # $excludes is a list of options
tar --exclude=./target --exclude=./.git --exclude=./show $excludes -czf - . |
    ssh "$host" "mkdir -p '$dir' && tar -xzf - -C '$dir'"
# shellcheck disable=SC2086
tar -czf - $configs |
    ssh "$host" "tar -xzf - -C '$dir' --skip-old-files && cd '$dir' && . \"\$HOME/.cargo/env\" && HRV_BUILD='$build' cargo build --release"
echo "built $build on $host: ~/$dir/target/release/hrv-laser (configs already on the Pi left as they were)"
# A running show keeps the old program until it restarts.
ssh "$host" 'svc="hrv-laser@$(id -un)"
if systemctl is-active --quiet "$svc"; then
    if sudo -n systemctl restart "$svc" 2>/dev/null; then echo "restarted $svc"
    else echo "the show is still running the OLD build: sudo systemctl restart $svc"; fi
else echo "(no show service running; start it, or run the program, to use the new build)"; fi'
