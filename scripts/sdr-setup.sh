#!/bin/sh
# One-time Pi setup for an RTL-SDR dongle (Radio items); safe to run again.
#   scripts/sdr-setup.sh user@pi-host [remote-dir]
# Asks for sudo there. Installs the stock rtl-sdr tools (an RTL-SDR Blog V3 or another
# R820T dongle; a V4 needs the rtl-sdr-blog fork instead), keeps the kernel's DVB-T TV
# driver off the dongle so rtl_sdr can open it, and checks the dongle answers. Then set
# [sdr] enabled = true in the show's config (helios.toml) and restart the show.
set -eu
host=${1:?usage: $0 user@host [remote-dir]}
dir=${2:-hrv-laser}
ssh -t "$host" "set -eu; cd '$dir'
sudo apt-get install -y rtl-sdr
if ! grep -qs '^blacklist dvb_usb_rtl28xxu' /etc/modprobe.d/*.conf; then
  echo 'blacklist dvb_usb_rtl28xxu' | sudo tee /etc/modprobe.d/hrv-rtl-sdr.conf >/dev/null
fi
if lsmod | grep -q '^dvb_usb_rtl28xxu'; then
  sudo modprobe -r dvb_usb_rtl28xxu || echo 'The TV driver is still in use: unplug the dongle and plug it back in.'
fi
id -nG | grep -qw plugdev || echo 'WARNING: this user is not in plugdev: sudo usermod -aG plugdev \$(id -un)'
echo 'Checking the dongle (a few seconds):'
timeout 4 rtl_test 2>&1 | head -n 8 || true
echo 'Done. Next: [sdr] enabled = true in the config, then restart the show.'"
