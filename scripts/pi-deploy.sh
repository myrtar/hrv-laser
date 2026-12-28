#!/bin/sh
# Tests the working tree, copies it to the Pi over ssh, builds it there and restarts the show.
#   scripts/pi-deploy.sh user@pi-host [remote-dir]     (remote-dir defaults to hrv-laser)
# Run configs (*.toml other than Cargo.toml) are only copied if the Pi doesn't have them
# yet, so settings tuned on the Pi survive a redeploy. Delete one on the Pi to get a fresh copy.
# The show data (show/: playlist, scores, uploaded media) is never copied to the Pi. The Pi's
# is backed up here first, to backups/<user@host>/ (the newest 10 are kept). Those files hold
# whatever the show does, API keys and the panel password included.
# If the new build doesn't come up healthy, the previous one is put back (scripts/pi-restart.sh).
# In a hurry at a venue: SKIP_TESTS=1 scripts/pi-deploy.sh user@pi-host
# One-time setup on the Pi: see "Raspberry Pi" in README.md.
#
# It logs in once, after the tests: every later step reuses that connection, so a password is
# asked for (at most) once, before anything is copied, and never again mid-build. With an ssh key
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

if [ -n "${SKIP_TESTS:-}" ]; then
    step "skipping the tests (SKIP_TESTS is set)"
else
    step "testing"
    # Without the ALSA headers here, everything but the headphone-jack output is tested.
    if pkg-config --exists alsa 2>/dev/null; then features=""
    else
        features="--no-default-features --features gpio,helios"
        echo "(no ALSA headers on this machine: testing without the headphone-jack output)"
    fi
    # shellcheck disable=SC2086  # $features is a list of options
    cargo test --quiet --locked $features || { echo "tests failed: nothing was copied to $host" >&2; exit 1; }
fi

step "connecting to $host"
on "$host" true
echo "connected, authenticated"

# Stamped into the program and shown in the web UI, to tell which build is running: the
# version from Cargo.toml (what cargo prints as it compiles), the commit, and when.
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
commit=$(git rev-parse --short HEAD 2>/dev/null || echo unknown)
if [ -n "$(git status --porcelain --untracked-files=no 2>/dev/null)" ]; then commit="$commit-dirty"; fi
build="v$version $commit $(date +%Y-%m-%d_%H:%M)"
configs=$(ls ./*.toml | grep -vx './Cargo.toml')
excludes=$(for f in $configs; do printf ' --exclude=%s' "$f"; done)

step "backing up the show"
if on "$host" "test -d '$dir/show'"; then
    backups="backups/$(printf '%s' "$host" | tr -c 'A-Za-z0-9@._-' '_')"
    backup="$backups/show-$(date +%Y%m%d-%H%M%S).tar.gz"
    (umask 077 && mkdir -p "$backups" && : >"$backup.part")
    # tar's 1 is "a file changed as I read it", which a running show may do; the listing below
    # is what says the archive is whole.
    on "$host" "cd '$dir' && { tar -czf - show || [ \$? -eq 1 ]; }" >"$backup.part" &&
        tar -tzf "$backup.part" >/dev/null || {
            rm -f "$backup.part"
            echo "couldn't back up the show: nothing was copied to $host" >&2
            exit 1
        }
    mv "$backup.part" "$backup"
    echo "saved $backup ($(du -h "$backup" | cut -f1))"
    # The names sort by date.
    ls -r "$backups"/show-*.tar.gz | tail -n +11 | while IFS= read -r old; do rm -f "$old"; done
else
    echo "(no show on $host yet)"
fi

step "copying the source"
# shellcheck disable=SC2086  # $excludes is a list of options
tar --exclude=./target --exclude=./.git --exclude=./show --exclude=./backups $excludes -czf - . |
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
# Kept to go back to if the new build doesn't come up.
if [ -x target/release/hrv-laser ]; then
    cp -p target/release/hrv-laser target/hrv-laser.new-prev && mv target/hrv-laser.new-prev target/hrv-laser.prev
fi
HRV_BUILD='$build' cargo build --release --locked"
secs=$(( $(date +%s) - start ))
echo "built in $((secs / 60)) min $((secs % 60)) s: ~/$dir/target/release/hrv-laser"

step "restarting the show"
on "$host" "cd '$dir' && sh scripts/pi-restart.sh"
