# HRV Laser

Galvanometer laser controller for the club's show: cycles through callsigns, event
countdowns, leaderboards and drawings, DJ'd from a phone or laptop over the network.
Rust; runs on a Raspberry Pi with a Helios USB DAC (or a sound card, for testing).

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

## Web UI

Set a password on the Setup tab before the event: without one, anyone on the network can drive the laser.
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
| `PUT /api/signals` | spare colour channels, e.g. `{"blue": {"mode": "morse", "text": "K0HRV", "wpm": 18}}`; modes `on`, `pwm` (`hz`, `duty`), `morse` (`text`, `wpm`), `data` (`text`, `baud`, `gap_ms`, `invert`), each with `level` 0–1 |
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
| `pi.toml` | Pi driving the galvos from its headphone jack, laser on GPIO 12 |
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

Logs: `journalctl -u hrv-laser@<user> -f`.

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

The **safety zone** (Setup tab) is a box in the scan field: the laser is off outside it,
whatever is playing, so the beam stays out of the audience. It's the whole field by
default, which also blanks anything pushed past the field's edge.


## Signal channels

The Helios's colour channels that don't carry the laser (everything but `[helios] channels`)
can each send a signal, set on the Setup tab: a steady level, PWM, Morse, or a text message
as serial data (8N1 UART framing, idle on, for a light sensor: LiFi-style). They're timed
to the point (50 µs at 20K pps) and run all the time, blackout included, so **never wire a
laser to one of those pins**.

## Roadmap

- An API for the club's "DC Dash" scorekeeping stack, e.g. foxes on the map (named marks,
  `PUT /api/marks/{name}`) following its fox status.

## Safety

Software can't guarantee the beam moves. The laser enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding).

## License

[0BSD](LICENSE) (Zero-Clause BSD): use, copy, change and share it for any purpose, with
no conditions, not even keeping the copyright notice. That includes the laser font in
`assets/laser/`.

The Hershey font data in `assets/hershey/` is not ours and keeps its own terms: see
[its NOTICE](assets/hershey/NOTICE), which asks that its acknowledgements travel with it.
