#!/bin/sh
# One-time setup of an x86 laptop (Debian/Parrot/Ubuntu) as the show box, in place of the
# Pi. Safe to run again. Unlike the Pi scripts this runs ON the laptop, which has its own
# screen and keyboard:
#   cd ~/hrv-laser && scripts/laptop-setup.sh
# or from the dev box:  ssh -t user@laptop 'cd hrv-laser && scripts/laptop-setup.sh'
# Deploy first (scripts/pi-deploy.sh is host-agnostic) so the files are here. Asks for sudo.
# Does the Pi's Helios setup plus the laptop-only parts: stops the lid and the idle timer
# suspending a running show, and keeps the kernel from autosuspending the Helios.
set -eu
cd "$(dirname "$0")/.."
test -f scripts/70-helios.rules || { echo "run this from the deployed tree (~/hrv-laser)" >&2; exit 1; }
me=$(id -un)

echo "== build dependencies"
deps="build-essential pkg-config libasound2-dev network-manager"
sudo apt-get install -y $deps || { sudo apt-get update && sudo apt-get install -y $deps; }
if ! command -v cargo >/dev/null && ! [ -x "$HOME/.cargo/bin/cargo" ]; then
    echo "== rust (rustup)"
    curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y
fi
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi

# The deploy builds too, but it can't on the first pass: Rust is only here now. The stamp
# it left in build.env says which source this is.
if [ ! -x target/release/hrv-laser ]; then
    echo "== build (several minutes the first time)"
    if [ -f build.env ]; then
        # shellcheck disable=SC1091
        . ./build.env
    fi
    HRV_BUILD="${HRV_BUILD:-}" cargo build --release
fi

echo "== Helios USB permissions"
sudo rm -f /etc/udev/rules.d/99-helios.rules
sudo cp scripts/70-helios.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=usb
id -nG | grep -qw plugdev || {
    sudo usermod -aG plugdev "$me"
    echo "added $me to plugdev; it takes effect at the next login (the service picks it up on reboot)"
}

echo "== no suspending a running show"
# A laptop shuts its lid and sleeps; the show must not. The service survives a reboot, so
# this is system-wide rather than an inhibitor held by the program.
sudo mkdir -p /etc/systemd/logind.conf.d
sudo tee /etc/systemd/logind.conf.d/hrv-laser.conf >/dev/null <<'CONF'
# Installed by scripts/laptop-setup.sh: this laptop runs a laser show with the lid shut.
[Login]
HandleLidSwitch=ignore
HandleLidSwitchDocked=ignore
HandleLidSwitchExternalPower=ignore
IdleAction=ignore
CONF
sudo systemctl restart systemd-logind
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target >/dev/null

echo "== show service"
# Only the groups this box actually has: systemd refuses to start a unit that asks for a
# group that doesn't exist, and a laptop has no "gpio".
groups=""
for g in gpio audio plugdev input netdev video; do
    getent group "$g" >/dev/null 2>&1 && groups="$groups $g"
done
test -n "$groups" || echo "WARNING: none of gpio/audio/plugdev/input/netdev/video exist here; the service will ask for no extra groups"
sed "s/^SupplementaryGroups=.*/SupplementaryGroups=${groups# }/" scripts/hrv-laser@.service |
    sudo tee /etc/systemd/system/hrv-laser@.service >/dev/null
echo "HRV_CONFIG=thinkpad.toml" > output.env
sudo systemctl daemon-reload
sudo systemctl enable "hrv-laser@$me"

echo
echo "groups the service asks for:$groups"
echo "config it will run: $(cat output.env)"
if command -v ufw >/dev/null && sudo ufw status 2>/dev/null | grep -q "^Status: active"; then
    echo "NOTE: ufw is active, so the web UI isn't reachable until:  sudo ufw allow 8080/tcp"
fi
./target/release/hrv-laser helios || echo "(no Helios found: plug it in, then run this again)"
echo
echo "Next, from the dev box:  scripts/pi-deploy.sh $me@$(hostname)      # again, for the build stamp"
echo "                         scripts/show-copy.sh <pi-host> $me@$(hostname)"
echo "Then here:               sudo systemctl start hrv-laser@$me"
