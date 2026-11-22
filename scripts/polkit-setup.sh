#!/bin/sh
# Run ON the show host (pi-helios-setup.sh calls it), as the account that runs the show;
# asks for sudo. Installs the polkit rule that lets this account start, stop and restart
# its own hrv-laser@ service, and use the network controls (scan for and join Wi-Fi,
# switch the Ethernet port), without sudo (see hrv-laser.polkit.rules).
#   scripts/polkit-setup.sh
set -eu
cd "$(dirname "$0")/.."
me=$(id -un)
case $me in
    root) echo "polkit: run this as the show's account, not root" >&2; exit 1 ;;
    *[!a-z0-9_-]*) echo "polkit: unexpected characters in user name '$me'; skipped" >&2; exit 1 ;;
esac
# Lite images can lack the polkit daemon; systemctl needs it to ask polkit at all.
if ! command -v pkaction >/dev/null 2>&1; then
    echo "polkit: installing polkitd"
    sudo apt-get install -y polkitd || { sudo apt-get update && sudo apt-get install -y polkitd; }
fi
sudo mkdir -p /etc/polkit-1/rules.d
sed "s/@USER@/$me/g" scripts/hrv-laser.polkit.rules |
    sudo tee /etc/polkit-1/rules.d/50-hrv-laser.rules >/dev/null
sudo chmod 644 /etc/polkit-1/rules.d/50-hrv-laser.rules
echo "polkit: $me may now start/stop/restart hrv-laser@$me and use the network controls, without sudo"
