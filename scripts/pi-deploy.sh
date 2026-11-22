#!/bin/sh
# Copies the working tree to the Pi over ssh and builds it there.
#   scripts/pi-deploy.sh user@pi-host [remote-dir]     (remote-dir defaults to hrv-laser)
# Run configs (*.toml other than Cargo.toml) are only copied if the Pi doesn't have them
# yet, so settings tuned on the Pi survive a redeploy. Delete one on the Pi to get a fresh copy.
# The show data (show/: playlist, scores, uploaded media) is never copied either way.
# One-time setup on the Pi: see "Raspberry Pi" in README.md.
#
# It logs in once, at the start: every later step reuses that connection, so a password is
# asked for (at most) once, up front, and never again mid-build. With an ssh key
# (ssh-copy-id user@pi-host) it isn't asked at all.
set -eu
host=${1:?usage: $0 user@host [remote-dir]}
dir=${2:-hrv-laser}
cd "$(dirname "$0")/.."

# One shared connection for every step (%C: a hash of host, port and user, so it's short).
ctl="${TMPDIR:-/tmp}/hrv-deploy-%C"
on() { ssh -o ControlMaster=auto -o "ControlPath=$ctl" -o ControlPersist=120 "$@"; }
trap 'ssh -o "ControlPath=$ctl" -O exit "$host" >/dev/null 2>&1 || true' EXIT
step() { printf '\n== %s\n' "$*"; }

step "connecting to $host"
on "$host" true
echo "connected; no more passwords from here"

# Stamped into the program and shown in the web UI, to tell which build is running: the
# version from Cargo.toml (what cargo prints as it compiles), the commit, and when.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
if [ -n "$(git status --porcelain --untracked-files=no 2>/dev/null)" ]; then commit="$commit-dirty"; fi
build="v$version $commit $(date +%Y-%m-%d_%H:%M)"
configs=$(ls ./*.toml | grep -vx './Cargo.toml')
excludes=$(for f in $configs; do printf ' --exclude=%s' "$f"; done)

step "copying the source"
# shellcheck disable=SC2086  # $excludes is a list of options
tar --exclude=./target --exclude=./.git --exclude=./show $excludes -czf - . |
    on "$host" "mkdir -p '$dir' && tar -xzf - -C '$dir'"
# shellcheck disable=SC2086
# build.env keeps the stamp on the host, so a build run there later (a first setup, which
# is what installs Rust) still says which source it came from.
tar -czf - $configs |
    on "$host" "set -eu; tar -xzf - -C '$dir' --skip-old-files; echo \"HRV_BUILD='$build'\" > '$dir/build.env'"
echo "copied (configs already there left as they were)"

step "building $build on $host"
echo "a first build takes a while (30-60 min on a Pi 3); an update only rebuilds the show itself"
start=$(date +%s)
# -t: a terminal, so cargo shows its live progress bar.
on -t "$host" "set -eu; cd '$dir'
if [ -f \"\$HOME/.cargo/env\" ]; then . \"\$HOME/.cargo/env\"; fi
if ! command -v cargo >/dev/null; then
    echo 'the files are copied, but this host has no Rust yet, so nothing was built.'
    echo 'Run its one-time setup there first (see \"Raspberry Pi\" in README.md), then this deploy again.'
    exit 1
fi
HRV_BUILD='$build' cargo build --release"
secs=$(( $(date +%s) - start ))
echo "built in $((secs / 60)) min $((secs % 60)) s: ~/$dir/target/release/hrv-laser"

step "restarting the show"
# A running show keeps the old program until it restarts. The service is named for whoever
# the deploy logs in as (id -un runs on the host), never a fixed user. It's a system service,
# so restarting it takes root unless polkit lets this user do it (scripts/polkit-setup.sh):
# try without sudo first, then passwordless sudo (Raspberry Pi OS's first user has it),
# never prompting.
on "$host" 'svc="hrv-laser@$(id -un)"
if systemctl is-active --quiet "$svc"; then
    if systemctl --no-ask-password restart "$svc" 2>/dev/null || sudo -n systemctl restart "$svc" 2>/dev/null; then echo "restarted $svc"
    else echo "the show is still running the OLD build: sudo systemctl restart $svc"; fi
else echo "(no show service running; start it, or run the program, to use the new build)"; fi'
