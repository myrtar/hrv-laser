#!/bin/sh
# Switches the Pi's show between the Helios DAC and the headphone jack, and restarts it.
#   scripts/pi-output.sh user@pi-host helios|jack [remote-dir]
# Each output keeps its own saved calibration, so switching back needs no re-tuning.
set -eu
host=${1:?usage: $0 user@host helios|jack [remote-dir]}
case ${2:-} in
    helios) config=helios.toml ;;
    jack) config=pi.toml ;;
    *) echo "usage: $0 user@host helios|jack [remote-dir]" >&2; exit 2 ;;
esac
dir=${3:-hrv-laser}
ssh -t "$host" "set -eu; cd '$dir'
test -f '$config' || { echo 'no $config on the Pi: deploy first'; exit 1; }
if [ '$config' = helios.toml ]; then ./target/release/hrv-laser helios || { echo 'not switching: fix the Helios first'; exit 1; }; fi
echo 'HRV_CONFIG=$config' > output.env
svc=\"hrv-laser@\$(id -un)\"
{ systemctl --no-ask-password restart \"\$svc\" 2>/dev/null || sudo systemctl restart \"\$svc\"; } && sleep 2 && systemctl --no-pager --lines=8 status \"\$svc\""
