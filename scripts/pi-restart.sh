#!/bin/sh
# Run ON the Pi (pi-deploy.sh calls it), as the account that runs the show. Restarts the show
# on the build in target/release and checks it comes up: the program stays running and its
# panel answers. If it doesn't, puts the previous build (target/hrv-laser.prev, which the
# deploy keeps) back and restarts that. Fails unless the new build is the one running, or
# there's no show service to restart.
#   scripts/pi-restart.sh
set -eu
cd "$(dirname "$0")/.."
bin=target/release/hrv-laser
prev=target/hrv-laser.prev
# The service is named for whoever runs this, never a fixed user.
svc="hrv-laser@$(id -un)"

UP_WITHIN=45  # seconds for the panel to answer
SETTLE=8      # seconds it must then stay up (a crashing show is restarted after 3)

prop() { systemctl show -p "$1" --value "$svc"; }

# "activating" is a show that keeps crashing, between tries: a new build may be its cure.
case $(prop ActiveState) in
    active|activating|reloading) ;;
    *) echo "(no show service running; start it, or run the program, to use the new build)"; exit 0 ;;
esac
home=$(prop WorkingDirectory)
if [ "$(cd "$home" 2>/dev/null && pwd -P)" != "$(pwd -P)" ]; then
    echo "($svc runs from $home, not this folder, so it was left alone)"
    exit 0
fi

# Where the panel listens, from the config the service runs. Empty: no panel to ask.
config=$(sed -n 's/^HRV_CONFIG=//p' output.env 2>/dev/null | tail -n 1)
web=$(sed -n '/^\[web\]/,/^\[/p' "${config:-pi.toml}")
bind=$(printf '%s\n' "$web" | sed -n 's/^bind *= *"\([^"]*\)".*/\1/p')
bind=${bind:-0.0.0.0:8080}
case $bind in
    0.0.0.0:*|"[::]":*) bind="127.0.0.1:${bind##*:}" ;;
esac
if printf '%s\n' "$web" | grep -q '^enabled *= *false'; then bind=""; fi
if ! command -v curl >/dev/null 2>&1; then
    echo "(no curl here: checking only that the program stays up)"
    bind=""
fi

# It's a system service, so restarting it takes root unless polkit lets this user do it
# (polkit-setup.sh): try without sudo first, then passwordless sudo (Raspberry Pi OS's first
# user has it), never prompting.
restart() {
    systemctl --no-ask-password restart "$svc" 2>/dev/null || sudo -n systemctl restart "$svc" 2>/dev/null
}

# Any answer will do: with a password set, it's a 401.
answers() { [ -z "$bind" ] || curl -s -o /dev/null --max-time 3 "http://$bind/"; }

healthy() {
    end=$(($(date +%s) + UP_WITHIN))
    while [ "$(date +%s)" -lt "$end" ]; do
        pid=$(prop MainPID)
        if [ "$pid" != 0 ] && answers; then
            sleep "$SETTLE"
            if [ "$(prop MainPID)" = "$pid" ] && answers; then return 0; fi
        fi
        sleep 1
    done
    return 1
}

if ! restart; then
    echo "the show is still running the OLD build: sudo systemctl restart $svc" >&2
    exit 1
fi
echo "restarted $svc; checking it stays up"
if healthy; then
    echo "healthy: the new build is running"
    exit 0
fi

echo "the new build did NOT come up. Its last log lines:" >&2
journalctl --no-pager -u "$svc" -n 15 >&2 || true
if [ ! -x "$prev" ]; then
    echo "there's no previous build to go back to" >&2
    exit 1
fi
# Moved into place, not written over: cargo hard-links this file to its own copy.
cp -p "$prev" "$bin.back" && mv "$bin.back" "$bin"
if restart && healthy; then
    echo "ROLLED BACK: the previous build is running. Fix the new one and deploy again." >&2
else
    echo "put the previous build back, but it isn't healthy either, so the cause may not be the build: journalctl -u $svc" >&2
fi
exit 1
