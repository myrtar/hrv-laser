#!/bin/sh
# Copies the show itself -- playlist, events, boards, uploaded media and the saved
# calibrations (show/show.json) -- from one show box to another.
#   scripts/show-copy.sh user@from-host user@to-host [remote-dir]
# Deploys never touch show/, so this is the step that moves an event from the Pi to the
# other box (or back). The destination's show/ is REPLACED. Both must have the show stopped,
# or the running program will write its own copy back over it:
#   sudo systemctl stop hrv-laser@<user>      # on both
# The Helios calibration travels with it, under the "helios" key, so the mirrors keep the
# size and centring they were dialled in to.
set -eu
from=${1:?usage: $0 user@from-host user@to-host [remote-dir]}
to=${2:?usage: $0 user@from-host user@to-host [remote-dir]}
dir=${3:-hrv-laser}
for h in "$from" "$to"; do
    # (is-active fails for a stopped show, which is fine; ssh failing to connect isn't, and
    # stops here.)
    state=$(ssh "$h" 'systemctl is-active "hrv-laser@$(id -un)" || true')
    case $state in
        active|activating|reloading|deactivating)
            echo "the show is still running on $h: stop it first (sudo systemctl stop hrv-laser@<user>)" >&2
            exit 1 ;;
    esac
done
ssh "$from" "test -f '$dir/show/show.json'" || { echo "no $dir/show/show.json on $from" >&2; exit 1; }

# By way of a file here (readable only by you: it can hold API keys and the panel password),
# so a copy cut short is noticed before anything changes on the destination.
tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT
ssh "$from" "cd '$dir' && tar -czf - show" >"$tmp"

# Unpacked beside the old show, then swapped in whole, so none of the old one's files are left
# among the new. The old one is kept: a wrong-way copy is otherwise unrecoverable.
stamp=$(date +%Y%m%d-%H%M%S)
ssh "$to" "set -eu; cd '$dir'
rm -rf show.incoming; mkdir -m 700 show.incoming
tar -xzf - -C show.incoming
test -f show.incoming/show/show.json
if [ -d show ]; then
    # Never leave a panel that had a password open to anyone.
    if [ -f show/web-password ] && [ ! -f show.incoming/show/web-password ]; then
        cp -p show/web-password show.incoming/show/
        echo 'the copied show has no panel password: kept the one already here'
    fi
    mv show 'show.before-$stamp'
    echo 'kept the old show as $dir/show.before-$stamp'
fi
mv show.incoming/show show; rmdir show.incoming" <"$tmp"
ssh "$to" "cd '$dir' && ls show && echo && grep -o '\"helios\":{[^}]*}' show/show.json || echo '(no saved helios calibration in it)'"
echo "copied $from:$dir/show -> $to:$dir/show"
