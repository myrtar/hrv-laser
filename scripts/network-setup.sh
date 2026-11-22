#!/bin/sh
# Run ON the Pi (pi-helios-setup.sh calls it), as the show's account; asks for sudo. Safe to
# run again. Sets the Ethernet port up as a way in when Wi-Fi isn't there:
#
#  - It hands out an address to whatever plugs in (NetworkManager's "shared" mode: the Pi
#    is 10.42.0.1), and answers every DNS name with itself, so a laptop or phone that
#    plugs in finds a "captive portal" and opens the show's panel by itself (the show
#    listens on port 80 too and sends browsers on to :8080).
#  - The Setup tab can switch the port to join a venue's wired network instead, and join
#    Wi-Fi; the polkit rule (polkit-setup.sh) lets the show's account do both.
#
# Don't plug the port into a venue's network while it's sharing: it would hand out
# addresses there too. Switch it to "join" on the Setup tab first.
#   scripts/network-setup.sh
set -eu
cd "$(dirname "$0")/.."
profile=hrv-ethernet

if ! command -v nmcli >/dev/null 2>&1; then
    echo "network: no NetworkManager here (nmcli); skipped" >&2
    exit 0
fi
# Shared mode runs dnsmasq for DHCP and DNS, and a firewall rule for the sharing.
need=""
command -v dnsmasq >/dev/null 2>&1 || need="$need dnsmasq-base"
command -v nft >/dev/null 2>&1 || command -v iptables >/dev/null 2>&1 || need="$need nftables"
if [ -n "$need" ]; then
    echo "network: installing$need"
    # shellcheck disable=SC2086
    sudo apt-get install -y $need || { sudo apt-get update && sudo apt-get install -y $need; }
fi

port=$(nmcli --terse --fields DEVICE,TYPE device status | awk -F: '$2 == "ethernet" { print $1; exit }')
if [ -z "$port" ]; then
    echo "network: no Ethernet port found; skipped" >&2
    exit 0
fi

# Every name answers with the Pi (so a device's captive-portal check lands on the panel),
# and the DHCP answer names the panel as the portal outright (RFC 8910) for devices that
# look for that. Only for the shared port: it's the only place NetworkManager's dnsmasq runs.
sudo mkdir -p /etc/NetworkManager/dnsmasq-shared.d
sudo tee /etc/NetworkManager/dnsmasq-shared.d/hrv-laser.conf >/dev/null <<'CONF'
# HRV Laser: a device plugged into the Ethernet port is sent to the show's panel.
address=/#/10.42.0.1
dhcp-option=114,"http://10.42.0.1:8080/"
CONF

# Already on a network through this port (another profile is up on it)? Then it must not
# start handing out addresses there: set it to join, and leave the connection alone.
active=$(nmcli --get-values GENERAL.CONNECTION device show "$port" 2>/dev/null || true)
on_a_network=false
if [ -n "$active" ] && [ "$active" != "--" ] && [ "$active" != "$profile" ]; then on_a_network=true; fi

if nmcli --terse connection show "$profile" >/dev/null 2>&1; then
    echo "network: $profile already set up ($(nmcli --get-values ipv4.method connection show "$profile")); left as it is"
else
    if $on_a_network; then method=auto; else method=shared; fi
    # Higher priority than the Pi's own "Wired connection 1", so this one is used.
    if [ $method = shared ]; then addrs="10.42.0.1/24"; else addrs=""; fi
    sudo nmcli connection add type ethernet ifname "$port" con-name "$profile" \
        ipv4.method $method ipv4.addresses "$addrs" ipv6.method disabled \
        connection.autoconnect yes connection.autoconnect-priority 100 >/dev/null
    if [ $method = shared ]; then
        echo "network: $port now hands out addresses (the Pi is 10.42.0.1); switch it on the Setup tab"
    else
        echo "network: $port is on a network now ($active), so it's set to JOIN networks, not hand out addresses."
        echo "         Switch it to share on the Setup tab once it's unplugged from that network."
    fi
fi
# Picks up the DNS settings above, if a cable's in and nothing else has the port.
if ! $on_a_network; then sudo nmcli connection up "$profile" >/dev/null 2>&1 || true; fi
