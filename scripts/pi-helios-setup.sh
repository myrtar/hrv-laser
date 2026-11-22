#!/bin/sh
# One-time Pi setup for the Helios DAC; safe to run before it arrives, and again.
#   scripts/pi-helios-setup.sh user@pi-host [remote-dir]
# Deploy first (scripts/pi-deploy.sh) so the files are on the Pi. Asks for sudo there.
# Installs the USB permission rule, the show service that can switch outputs, the polkit
# rule that lets this account restart it and manage the network without sudo, and the
# Ethernet port's fallback (hands out addresses, opens the panel: network-setup.sh).
set -eu
host=${1:?usage: $0 user@host [remote-dir]}
dir=${2:-hrv-laser}
ssh -t "$host" "set -eu; cd '$dir'
sudo rm -f /etc/udev/rules.d/99-helios.rules
sudo cp scripts/70-helios.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb
sudo cp scripts/hrv-laser@.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable \"hrv-laser@\$(id -un)\"
sh scripts/polkit-setup.sh
sh scripts/network-setup.sh
id -nG | grep -qw plugdev || echo 'WARNING: this user is not in plugdev: sudo usermod -aG plugdev \$(id -un)'
echo 'Done. Show output now: '\$(cat output.env 2>/dev/null || echo 'HRV_CONFIG=pi.toml (default)')
./target/release/hrv-laser helios || echo '(no Helios found yet; that is fine before it arrives)'"
