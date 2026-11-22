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
    ssh "$h" "systemctl is-active --quiet 'hrv-laser@\$(id -un)'" &&
        { echo "the show is still running on $h: stop it first (sudo systemctl stop hrv-laser@<user>)" >&2; exit 1; }
done
ssh "$from" "test -d '$dir/show'" || { echo "no $dir/show on $from" >&2; exit 1; }
# Keep whatever is there now: a wrong-way copy is otherwise unrecoverable.
stamp=$(date +%Y%m%d-%H%M%S)
ssh "$to" "cd '$dir' && if [ -d show ]; then cp -a show 'show.before-$stamp' && echo 'kept the old show as $dir/show.before-$stamp'; fi"
ssh "$from" "cd '$dir' && tar -czf - show" | ssh "$to" "cd '$dir' && tar -xzf -"
ssh "$to" "cd '$dir' && ls show && echo && grep -o '\"helios\":{[^}]*}' show/show.json || echo '(no saved helios calibration in it)'"
echo "copied $from:$dir/show -> $to:$dir/show"
