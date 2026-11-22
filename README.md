# HRV LASER

Galvanometer LASER controller for the club's show: cycles through callsigns, event
countdowns, leaderboards and drawings, DJ'd from a phone or laptop over the network.
Rust; runs on a Raspberry Pi with a Helios USB DAC (or a sound card, for testing). All code is Claude slop.

```
cargo run --release -- run                        # play the show; web UI on http://<host>:8080
cargo run --release -- run pattern ilda           # same, starting with a take
cargo run --release -- preview --out p.svg text HRV LASER        # inspect one optimized frame
cargo test
cargo build --no-default-features                 # without ALSA/GPIO/Helios
```

## The show

`show/show.json` (created with a demo show on first run) holds:

- **Items**: the cycle. Each is some content, how long it stays up (`seconds`; 0 = until
  done, e.g. one marquee pass) and whether it's in the cycle.
- **Groups**: sub-playlists. A `group` item is a slot in the cycle that plays the group's
  next item (or `count` of them). Groups can't contain groups.
- **Events**: name, start, end.
- **Boards**: leaderboards. A **leaderboard** item shows a few **places per visit**
  (default 5) and carries on from there next visit. Style **auto** switches from pages to a scrolling **ticker** when a line
  would be too small or long.
- **Settings**: show size, rest, and a saved calibration per output.

## Hardware

- **Emitter**: a TTL diode laser.
- **Galvos**: 20kppm does fine.
- **DAC**: I bought a Helios.
- **Computer**: This is build for Pi3.
See: [Hardware Bill of Materials]

## Web UI

Set a password on the Setup tab before the event: without one, anyone on the network can drive the LASER.
(`[web] password` in the config applies until one is set there.)

### API

JSON over HTTP; with a password set, use HTTP Basic auth (any user name).

| | |
|---|---|
| `GET /api/state` | show, now playing, patterns, media |
| `GET /api/network` | interfaces, addresses, DHCP leases, SSID, connected panels |
| `POST /api/boards/{id}/entries` | `{"name": "K2ABC", "score": 5}` sets, `{"name": "K2ABC", "add": 1}` adds |
| `PUT /api/boards/{id}` | replace a whole board `{"title", "unit", "ascending", "entries": [{"name", "score"}, ...]}` |
| `PUT /api/marks/{name}` | a named mark on every map item: `{"on": false}` (a fox found), `{"x": 0.3, "y": 0.6}` (0–1 across, up); returns the items changed |
| `POST /api/take` | content, e.g. `{"kind": "text", "text": "QRV"}` |
| `POST /api/control` | `{"action": "next"}`, `prev`, `release`, `{"action": "play", "id": ...}`, `{"action": "hold", "on": true}`, `{"action": "blackout", "on": true}`, `{"action": "rest", "percent": 25}`, `{"action": "size", "percent": 70}`, `{"action": "rotate", "degrees": -2.5}`, `{"action": "zone", "left": -1, "right": 1, "bottom": -0.2, "top": 1}` |
| `POST /api/items`, `PUT`/`DELETE /api/items/{id}`, `PUT /api/order` | playlist |
| `POST /api/groups`, `PUT`/`DELETE /api/groups/{id}`, `/api/groups/{id}/items…` | groups and their items |
| `POST /api/events`, `PUT`/`DELETE /api/events/{id}` | events (`start`/`end` as `2026-10-17T09:00:00`) |
| `PUT /api/password` | `{"password": "..."}`; `""` turns it off |
| `PUT /api/network/ethernet` | `{"mode": "share"}` or `"join"` |
| `GET`/`POST /api/network/wifi` | networks in range; `{"ssid", "password"}` joins one |
| `PUT /api/signals` | spare color channels, e.g. `{"blue": {"mode": "morse", "text": "K0HRV", "wpm": 18}}`; modes `on`, `pwm` (`hz`, `duty`), `morse` (`text`, `wpm`), `data` (`text`, `baud`, `gap_ms`, `invert`), each with `level` 0–1 |
| `POST /api/preview` | content → SVG of the optimized frame (`X-Refresh-Hz` header) |
| `GET /ws` | binary scope points (5 bytes: x, y as i16 LE, drive u8) + JSON status; send `dac` or `floor` to pick the view |

```
curl -u dj:PASSWORD -H 'Content-Type: application/json' \
     -d '{"name":"TEAM A","add":1}' http://pi:8080/api/boards/foxhunt/entries
```

### Terminal

The program's stdin takes the same commands: content words take it (`text <words>`,
`marquee <words>`, `pattern <name>`, `anim pong`, `svg <file>`, `trace <file>`, `ild <file>`, `cw <text>`),
plus `release next prev play <item> hold auto blank unblank rest <pct> size <pct>`,
calibration (`scale <s> [<sy>]`, `offset <x> <y>`, `flip x|y`, `swap`, `rotate <deg>`,
`keystone v|h <k>`, `pincushion x|y <k>`, `zone <left> <right> <bottom> <top>|off`, `shift <us>`, `cal [save|revert|forget]`), `status` and `quit`.

## Configs

| | |
|---|---|
| `laser.toml` | dev box: simulator output |
| `helios.toml` | Pi with the Helios DAC (the show setup) |
| `pi.toml` | Pi driving the galvos from its headphone jack, LASER on GPIO 12 |
| `soundcard-test.toml` | a PC sound card driving the galvos (wiring notes inside) |

`--backend sim|audio|helios` overrides the config's output.

`hrv-laser helios` lists the Helioses plugged in. With more than one, they're numbered in
USB port order, so each keeps its number while it stays in the same socket; pick one with
`[helios] number = N` (or `name`, if they've been given different names).

## Raspberry Pi

The Helios will work but periodically disconnect from the USB-A controller on a Pi 4, unless you see otherwise here: https://github.com/Grix/helios_dac/issues/40

This is therefore presuming a Pi 3.

One-time setup on the Pi (Raspberry Pi OS):

```
sudo apt install -y build-essential pkg-config libasound2-dev
curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y
```

On a 1 GB Pi (a Pi 3), add swap for the first build, or it can run out of memory:

```
sudo fallocate -l 2G /swapfile-build && sudo chmod 600 /swapfile-build
sudo mkswap /swapfile-build && sudo swapon /swapfile-build    # gone at the next reboot
```

From the dev machine, copy and build. The first build compiles every dependency (several
minutes on a Pi 4, 30–60 on a Pi 3); later deploys only rebuild the show. It logs in once
(`ssh-copy-id user@pi-host` makes that passwordless), and never touches `show/` or configs
already on the Pi:

```
scripts/pi-deploy.sh user@pi-host
```

Once (asks for sudo on the Pi): the Helios USB rule, the show service, and a polkit rule
that lets this account restart its own show without sudo. Then point the show at the Helios:

```
scripts/pi-helios-setup.sh user@pi-host
scripts/pi-output.sh user@pi-host helios        # or: jack
```

Logs: `journalctl -u hrv-LASER@<user> -f`.

## Moving the show to another box

The playlist, boards, uploaded SVGs and ILDA files, and saved calibrations all live in `show/`, which
deploys never copy. To move them:

```
sudo systemctl stop hrv-laser@<user>        # on both boxes first
scripts/show-copy.sh user@old-host user@new-host
sudo systemctl start hrv-laser@<user>       # on the new one
```

## Getting in at a venue

**Ethernet**: by default the port hands out an address to a laptop or phone plugged straight
in, and its browser opens the panel by itself (a captive portal; the Pi is `10.42.0.1`).
Before plugging into a venue's wired network, switch the port to **Join** on the Setup tab,
or it will hand out addresses there too. Set up once by `scripts/network-setup.sh`
(`pi-helios-setup.sh` runs it).

**Wi-Fi**: join networks from the Setup tab, or plug a USB keyboard into the Pi to pause the
show and list available networks on the wall.

Networks are joined through NetworkManager, which remembers them. Needs `[setup] enabled
= true` (on in `pi.toml` and `helios.toml`) and the show's user in `input` and `netdev` (the
service grants both). Enterprise (802.1X) networks aren't supported.

## Calibration

For projecting at an angle, straighten `pattern grid` (Setup → Show grid) on the venue
surface. **Rotation** turns the picture for a head mounted at a tilt.

The **safety zone** (Setup tab) is a box in the scan field: the LASER is off outside it,
whatever is playing, so the beam stays out of the audience. It's the whole field by
default, which also blanks anything pushed past the field's edge.


## Signal channels

The Helios' color channels that don't carry the LASER (everything but `[helios] channels`)
can each send a signal, set on the Setup tab: a steady level, PWM, Morse, or a text message
as serial data (8N1 UART framing, idle on, for a light sensor: LiFi-style). They're timed
to the point (50 µs at 20K pps) and run all the time, blackout included, so **never wire a
serious LASER to one of those pins**.

## Self-check

A **Self-check** playlist item puts the show's own health on the wall. For its first
minutes after startup (30 by default), it's in the cycle like any other item, showing the
version, the panel's address and every check it watches. After that it stays out of the
cycle until a check crosses its line. Then it **cuts in** for one pass with just what
fired, and the item it interrupted carries on where it was. It doesn't cut in over a
blackout or a take; it waits until they end. A check still failing reminds again every
10 minutes (setting), and one that clears and fails again alerts at once.

| Check | Fires when | Default |
|---|---|---|
| CPU | temperature at or above | 75 °C |
| Power | under-voltage now, or a dip in the last 10 min (Pi only) | on |
| Network | no wired/Wi-Fi address (any, wired or Wi-Fi) for 30 s | any |
| Score feed | no board or mark post from a script for this long | off |
| Passwords | wrong panel passwords in a row | 5 |
| Disk | show folder's filesystem this full | 90 % |
| Memory | this much in use | 90 % |

The settings live on the item, so each deployment's show carries its own; 0 turns a check
off. Only the first enabled self-check item in the main playlist drives alerts. A score-feed
post is any POST or PUT to `/api/boards/…` or `/api/marks/…` without an `Origin` header,
i.e. from a script rather than the panel.

## Radio

A **Radio** playlist item shows a channel an RTL-SDR dongle is listening to (simplex, the
fox), live: an **S-meter** (needle, channel name and frequency, S-reading), or a
**spectrum** trace of the band with each channel marked. S-units here are 6 dB steps over
the measured noise floor, not calibrated dBm. Squelch opens at the item's **dB over the
noise** (10 by default); the item editor shows the live reading to set it by.

Setup, once: `scripts/sdr-setup.sh user@pi-host` (stock `rtl-sdr` tools, for an RTL-SDR
Blog V3 or another R820T dongle), then `[sdr] enabled = true` in the config.

One dongle hears one slice of spectrum, so every enabled Radio item's channel has to fit
in a single tuning. The receiver picks the lowest sample rate that covers them: 250k
samples/s (about 160 kHz across, e.g. 146.520 and 146.565 together) up to `[sdr]
max_rate`. A channel too far from the rest is left out, and its slide says so. **Mind the
USB:** on a Pi 3 the dongle (2 bytes a sample) shares one USB 2.0 link with the Helios and
Ethernet, so keep `max_rate` low and watch for Helios dropouts after adding it. The dongle
also draws about 280 mA; the self-check's power line will show a weak supply. Keep the
antenna on a coax run away from the Pi and the galvo amp, which are noisy on VHF.

With Radio items in the show, the self-check also reports **RADIO DOWN** when the
receiver has been out (unplugged, `rtl_sdr` missing) for 30 s.

## Web API values

An **API** playlist item puts one value from a web API on the wall: the temperature, a
count of foxes found, a contest's score. In the editor, give it a URL (http or https,
answering JSON or plain text) and any headers it needs (`X-Api-Key: …`), press **Fetch**,
and click the value you want in the answer. That fills in its **path**:
`current.temperature_2m`, `data[0].name`, `list[-1].score` (the last one). A path that
ends on a list shows how many it holds. A plain-text answer shows its first line.

The **text** goes around the value: `TEMP {} F`, or `OUTSIDE|{} C` for two lines. With no
`{}`, the value gets a line of its own under the text. **Decimals** rounds a number.

The show fetches every enabled API item in the background, **every 300 s** by default
(15 s at the least), so the value is ready when the slide comes up. Items asking the same
URL with the same headers share one fetch. If a fetch fails, the slide keeps its last good
value and the editor shows the error under the URL. Until a first fetch succeeds, the
slide reads `LOADING`, then `NO DATA`. Requests go through `curl`, which is already on
Raspberry Pi OS. The URL and headers reach curl on stdin, so API keys don't show in `ps`,
and the log leaves off the query string. They are still stored in the show file and backups
like any other setting, so treat those as secrets.

## Roadmap

- An API for the club's "DC Dash" scorekeeping stack, e.g. foxes on the map (named marks,
  `PUT /api/marks/{name}`) following its fox status.

## Safety

Software can't guarantee the beam moves, and the TTL failed on my first emitter after 30h of run time. A LASER >5mW enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding). Wear eyepro.

## Hardware Bill of Materials

| Part | Qty | What we used | Notes | Source | Approx. cost |
|---|---|---|---|---|---|
| Computer | 1 | Raspberry Pi 3B or 5 | (see [Raspberry Pi](#raspberry-pi)) | https://www.microcenter.com/product/673712/raspberry-pi-5 | $110 |
| DC PSU | 1 | | | https://www.amazon.com/dp/B0D6Y1GYMP | $15 |
| microSD card | 1 | | Raspberry Pi OS | https://www.microcenter.com/product/651045/sandisk-32-gb-max-endurance-microsdhc-class-10-uhs-3-flash-memory-card-with-adapter | $40 |
| LASER DAC | 1 | Helios USB DAC (firmware 5) | | https://github.com/Grix/helios_dac | $170 |
| Galvonometer set | 1 | 20K pps ILDA galvos + driver amp | | https://www.ebay.com/itm/366547924786 | $95 |
| Galvo power supply | 1 | ±15 VDC | Often bundled with the galvos | | |
| ILDA adapter (DB25) | 1 | | X/Y wired differentially | https://www.digikey.com/en/products/detail/amphenol-cs-commercial-products/L717SDB25P/1930965 | $2 |
| LASER module | 1 | Diode, TTL-modulated | On ILDA pin 6 | https://www.amazon.com/dp/B0DQXXLQZZ | $65 |
| Scan-fail interlock | 1 | | See [Safety](#safety) | | |
| Enclosure / mount | 1 | | | | |

## License

[0BSD](LICENSE) (Zero-Clause BSD): use, copy, change and share it for any purpose, with
no conditions, not even keeping the copyright notice. That includes the LASER font in
`assets/laser/`.

The Hershey font data in `assets/hershey/` is not ours and keeps its own terms: see
[its NOTICE](assets/hershey/NOTICE), which asks that its acknowledgements travel with it.
