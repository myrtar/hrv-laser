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
  next item (or `count` of them). Groups can't contain groups. The ⏯ on a group (Groups tab)
  or on its slot (Playlist tab) plays only that group's items, each for its own time, until
  you press it again. Drag a tile by its grip to reorder it, or into another group.
- **Events**: name, start, end, and a [beacon](#beacons) if it has one.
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

### Smoothed %

Each item's **Smoothed %** trades sharpness for refresh. At 0 the beam hits every vertex and
dwells fully at every corner (for as long as [Corner sharpness](#corner-sharpness) measured), and a heavy frame is never sped up, so it's drawn slow but
sharp. At 100 it gets an exact point only every 15° of bend, corners dwell less,
and heavy frames may run the beam up to `max_speedup`. That's fast, but corners round off.
A new item in the panel starts at the least smoothing that redraws at 30 Hz at its size, in
steps of 10: 0 % if it's light enough, 100 % if nothing gets there. It follows changes to the
content and size until you set Smoothed % yourself. Saved items keep what they have. Where
nothing is set (takes, items made through the API), SVG pictures and traces are drawn at 0,
marquees at 50, each animation at the least that keeps its heaviest frame at 30 Hz (0 to 50;
`smoothing` in `src/source/anim.rs`), and everything else at 100.
On the shield SVG, 0 % is 16 Hz and 100 % is 25 Hz.

In the item editor, Size % and Smoothed % share one square under the preview: size along
the bottom (10–200 %), smoothing up the side (0–100 %). Drag the dot (or use the arrow keys,
or type in the boxes on the axes). The square is colored by the refresh rate the item would
get at each spot: green 30 Hz and up, blue 25–30, amber 20–25, red under 20. A moving slide
is charted at the slowest of three moments. A dashed line marks 100 %, hatching marks sizes
that run off the field, and a notch on the left edge marks the kind's default smoothing.

### API

JSON over HTTP; with a password set, use HTTP Basic auth (any user name).

| | |
|---|---|
| `GET /api/state` | show, now playing, patterns, media |
| `GET /api/network` | interfaces, addresses, DHCP leases, SSID, connected panels |
| `POST /api/boards/{id}/entries` | `{"name": "K2ABC", "score": 5}` sets, `{"name": "K2ABC", "add": 1}` adds |
| `PUT /api/boards/{id}` | replace a whole board `{"title", "unit", "ascending", "entries": [{"name", "score"}, ...]}` |
| `PUT /api/marks/{name}` | a named mark on every map item: `{"on": false}` (a fox found), `{"x": 0.3, "y": 0.6}` (0–1 across, up); returns the items changed |
| `POST /api/take` | content, e.g. `{"kind": "text", "text": "QRV"}`; optional `"scale"` and `"smoothing"` (0–1) as an item's |
| `POST /api/control` | `{"action": "next"}`, `prev`, `release`, `{"action": "play", "id": ...}`, `{"action": "group", "id": ...}` (only that group's items, until `hold` is turned off), `{"action": "hold", "on": true}`, `{"action": "blackout", "on": true}`, `{"action": "rest", "percent": 25}`, `{"action": "size", "percent": 70}`, `{"action": "rotate", "degrees": -2.5}`, `{"action": "corner", "points": 7}`, `{"action": "zone", "left": -1, "right": 1, "bottom": -0.2, "top": 1}` |
| `POST /api/items`, `PUT`/`DELETE /api/items/{id}`, `PUT /api/order` | playlist; an item's `smoothing` is 0–1, unset = its kind's |
| `POST /api/groups`, `PUT`/`DELETE /api/groups/{id}`, `/api/groups/{id}/items…` | groups and their items |
| `POST /api/groups/{id}/items/{item}/move` | `{"to": group, "index": 0}`: into another group; answers its `id` there |
| `POST /api/events`, `PUT`/`DELETE /api/events/{id}` | events (`start`/`end` as `2026-10-17T09:00:00`); optional `"beacon": {"channel": "blue", "text": "MOE", "wpm": 6, "pause_seconds": 5, "when": "during"}` (or `"always"`), `null` = none, left out = as it was |
| `PUT /api/password` | `{"password": "..."}`; `""` turns it off |
| `PUT /api/network/ethernet` | `{"mode": "share"}` or `"join"` |
| `GET`/`POST /api/network/wifi` | networks in range; `{"ssid", "password"}` joins one |
| `PUT /api/signals` | spare color channels, e.g. `{"blue": {"mode": "morse", "text": "K0HRV", "wpm": 18}}`; modes `on`, `pwm` (`hz`, `duty`), `morse` (`text`, `wpm`), `data` (`text`, `baud`, `gap_ms`, `invert`), each with `level` 0–1; optional `"names": {"blue": "IR fox on blue"}` (`""` clears one, any left out stay) |
| `POST /api/preview` | content → SVG of the optimized frame (`X-Refresh-Hz` header) |
| `POST /api/preview/envelope` | content → refresh rates over item size × smoothing: `{"sizes", "smoothings", "hz": [smoothing][size], "clip_from", "default_smoothing", "moments"}` (sizes and smoothings in %) |
| `GET /ws` | binary scope points (5 bytes: x, y as i16 LE, drive u8) + JSON status; send `dac` or `floor` to pick the view |

```
curl -u dj:PASSWORD -H 'Content-Type: application/json' \
     -d '{"name":"TEAM A","add":1}' http://pi:8080/api/boards/foxhunt/entries
```

### Terminal

The program's stdin takes the same commands: content words take it (`text <words>`,
`marquee <words>`, `pattern <name>`, `anim pong`, `svg <file>`, `trace <file>`, `ild <file>`, `cw <text>`),
plus `release next prev play <item> group <id> hold auto blank unblank rest <pct> size <pct>`,
calibration (`scale <s> [<sy>]`, `offset <x> <y>`, `flip x|y`, `swap`, `rotate <deg>`,
`keystone v|h <k>`, `pincushion x|y <k>`, `zone <left> <right> <bottom> <top>|off`, `shift <us>`, `corner <points>|off`, `cal [save|revert|forget]`), `status` and `quit`.

## Configs

| | |
|---|---|
| `laser.toml` | dev box: simulator output |
| `sim.toml` | web-only: simulated LASER, reachable from this computer only |
| `helios.toml` | Pi with the Helios DAC (the show setup) |
| `pi.toml` | Pi driving the galvos from its headphone jack, LASER on GPIO 12 |
| `soundcard-test.toml` | a PC sound card driving the galvos (wiring notes inside) |

`--backend sim|audio|helios` overrides the config's output.

`hrv-laser helios` lists the Helioses plugged in. With more than one, they're numbered in
USB port order, so each keeps its number while it stays in the same socket; pick one with
`[helios] number = N` (or `name`, if they've been given different names).

## Simulator to go

`scripts/pack-sim.sh` packs the show with a simulated LASER into
`target/hrv-laser-sim-<version>-<cpu>-linux.tar.gz`: no hardware, Rust or libraries needed.
Unpack it, start `./run.sh` and open `http://localhost:8080/` (http, not https). It starts
with a demo show, never yours. To let other computers in, set `bind = "0.0.0.0:8080"` in its
`sim.toml`, and set a password.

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

From the dev machine, test, copy and build. The first build compiles every dependency (several
minutes on a Pi 4, 30–60 on a Pi 3); later deploys only rebuild the show. It logs in once
(`ssh-copy-id user@pi-host` makes that passwordless), and never touches `show/` or configs
already on the Pi:

```
scripts/pi-deploy.sh user@pi-host
```

Each deploy:

1. Runs the tests, and stops if any fail. `SKIP_TESTS=1 scripts/pi-deploy.sh …` skips them.
2. Backs up the Pi's `show/` to `backups/<user@host>/` on the dev machine and keeps the newest
   10. They hold the panel password and any API keys, so treat them as secrets.
3. Copies and builds, keeping the previous program.
4. Restarts the show and checks that it stays up and the panel answers. If not, it puts the
   previous program back and says so.

To restore a backup, stop the show and move the Pi's `show/` aside, then:

```
ssh user@pi-host 'tar -xzf - -C hrv-laser' < backups/user@pi-host/show-<date>.tar.gz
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
deploys back up but never replace. To move them (the new box's old show is kept beside it, as
`show.before-<date>`):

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


### Corner sharpness

Galvos differ in how long they need to reach a corner, and sales pages don't say. Measure
yours (Setup → Corner sharpness), after setting the show size and laser timing:

1. **Show corners** draws a comb of eight teeth, with a straight line where their tips belong.
   Each tip is held longer than the last: 1, 2, 3, 5, 7, 10, 14 and 20 points. One held too
   briefly stops short of the line.
2. Count from the end where the line sticks out, and tap the first tooth that touches it.
3. **Show sideways** does the same for the other mirror. Keep the higher number.
4. Save the calibration.

That's how long a corner is held at Smoothed 0 %. At 100 % it's about a third of that, and
less at gentle corners. Until it's measured, corners use the config's `corner_dwell` (3), and
smoothing hardly changes them. A higher number is sharper but slower to redraw, most of all
for pictures saved at 0 %: check their refresh rate afterwards. It's saved per
output, in points, so measure again after changing `pps` or making the show much bigger.

## Signal channels

The Helios' color channels that don't carry the LASER (everything but `[helios] channels`)
can each send a signal, set on the Setup tab: a steady level, PWM, Morse, or a text message
as serial data (8N1 UART framing, idle on, for a light sensor: LiFi-style). They're timed
to the point (50 µs at 20K pps) and run whatever is playing, rests included. **Stop
(blackout) turns them all off**, and beacons too, until the show resumes; Morse then starts from
the beginning. Even so, **never wire a serious LASER to one of those pins**.

## Beacons

An event can send a Morse message on one of those channels, for an **infrared emitter** with no
mirrors: a fox that only a camera sees. Name the channel on the Setup tab (`IR fox on blue`),
then tick **Beacon** on the event: message, speed (6 WPM; 5 to 8 reads well by eye), the pause
between repeats, and **Only during this event** or **Always**. It isn't a playlist item:
it runs alongside whatever is playing.

- It keeps sending through rests, takes and setup mode. **Stop (blackout) turns it off** until the
  show resumes, an **Always** one too. To turn off just the beacon, untick it and save.
- It takes the channel over from whatever Setup has it sending, which comes back afterwards. If
  two beacons want one channel, an event that's on beats an **Always**, then the first listed wins.
- The dot in the panel's top bar blinks with the code being sent to the DAC. It can't tell
  whether the emitter is lit: check with a camera. In a blackout it stays dark and says so.
- A sound card has no spare channels. The simulator has the ones `[helios] channels` leaves
  free, so `--config sim.toml` tries it without a Helios.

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
fox), live, in one of three styles:

- **S-meter**, drawn the way galvos like: one closed shape with no blanked jumps. Its
  corners count S-units: a dot below S1, a line at S2, a triangle at S3, up to nine
  corners at S9. The next corner grows out smoothly as the level rises, and over S9 the
  shape pinches into a star (deeper at +40). It grows with the level, from small at S1 to
  most of the field at S9+40, and its corners jitter more the stronger the signal (up to
  15% of its size). It turns while the channel is open. The
  channel's title, `SIMPLEX 146.520`, stays along the bottom so viewers can tune to it,
  with the reading (`S7`) above it while someone's on the air.
- **Spectrum:** a live trace of the band.
- **Keying:** the last 6 seconds of what's being sent, scrolling right to left. A fox's
  Morse ID (tone or keyed carrier) shows as dots and dashes, and voice as its syllables.
  It's drawn from the channel's FM audio, which is demodulated only for channels that
  need it. On a Pi 3 that costs about 4% of a core per channel at the lowest sample rate.

S-units here are 6 dB steps over the measured noise floor, not calibrated dBm. Squelch
opens at the item's **dB over the noise** (10 by default); the item editor shows the live
reading to set it by.

**Watch for SSTV** reads a picture's VIS header as it starts and puts its mode (`SSTV
ROBOT 36`, `MARTIN M1`, `SCOTTIE S1`, the PD modes and others) across the top of the slide
for 40 s.

**Break in** makes a Radio item cut in over the playlist when its channel comes alive:

- **When:** once the transmission has lasted **min_seconds** (1, so a kerchunk doesn't
  count), after at least **quiet_minutes** of quiet (5; 0 = every transmission).
  Openings under a second don't count against the quiet.
- **How long:** it stays up while the channel is open, ends **hang_seconds** (3) after the
  carrier drops or at **max_seconds** (60), and the item it covered carries on from where
  it was.
- **Rank:** it's one break-in per transmission, below self-check alerts (an alert takes
  over from a break-in, never the other way round). A take, a blackout or any DJ action
  dismisses it. A channel that's already on the wall doesn't break in over itself.

The panel shows `ON AIR: FOX 146.565` while it's up.

Setup, once: `scripts/sdr-setup.sh user@pi-host` (stock `rtl-sdr` tools, for an RTL-SDR
Blog V3 or another R820T dongle), then `[sdr] enabled = true` in the config.

**Strongest of a group:** set a Radio item's **Channel** to a group and each time it comes on
it shows whichever of that group's frequencies is strongest just then. The three it showed
last sit out, so the next-strongest gets a turn (with fewer than four, they rotate). The
list is the group's slides that are in the cycle: Radio items' channels, and any frequency
in MHz written in a text slide with a decimal point ("2m calling 146.52", "446.0"), whose
other words are its title on the wall. Tones ("PL 136.5") don't count.
Strength is dB over the noise, since the dongle's gain and the noise differ between bands.

**Scanning:** one dongle hears one slice of spectrum at a time. If a single tuning covers
every channel, the receiver stays on it at the lowest sample rate that does: 250k samples/s
(about 160 kHz across, e.g. 146.520 and 146.565 together) up to `[sdr] max_rate`. Otherwise
it scans at 1.024M (250k if `max_rate` is lower), about half a second for each stretch of
800 kHz, in turn. A Radio slide on the wall holds it on that channel until the slide is
done. While it's scanning or held, a break-in on another channel waits until it's next
listened to. **Mind the
USB:** on a Pi 3 the dongle (2 bytes a sample) shares one USB 2.0 link with the Helios and
Ethernet, so keep `max_rate` low and watch for Helios dropouts after adding it. The dongle
also draws about 280 mA; the self-check's power line will show a weak supply. Keep the
antenna on a coax run away from the Pi and the galvo amp, which are noisy on VHF.

With Radio items in the show, the self-check also reports **RADIO DOWN** when the
receiver has been out (unplugged, `rtl_sdr` or `rtl_tcp` missing) for 30 s.

## Web API values

A **Web API values** playlist item puts live values from any web API on the wall: the
temperature, the Kp index, a security headline. In the editor, give it a URL (http or https,
answering JSON or plain text) and any headers it needs (`X-Api-Key: …`), press **Fetch**,
and click the values you want in the answer. **Start from** has ready-made space weather,
weather, earthquake and security feeds that need no key.

A click fills in the marked value's **path**: `current.temperature_2m`, `data[0].name`,
`list[-1].score` (the last one), `items[*].title` (every one, up to 20). A path that ends on
a list shows how many it holds. A plain-text answer shows its first line. **+ Another value**
adds more from the same answer, up to eight.

The **text** goes around the values: `TEMP {1} F|WIND {2} MPH` is two lines. (`{}` is the
same as `{1}`.) With no `{1}`, the values get a line each under the text. **Decimals** rounds a
number. **Scroll across once** runs it as a marquee, for headlines and other long text.

The show fetches every enabled API item in the background, **every 300 s** by default
(15 s at the least), so the values are ready when the slide comes up. Items asking the same
URL with the same headers share one fetch. If a fetch fails, the slide keeps its last good
values and the editor shows the error under the URL. Until a first fetch succeeds, the
slide reads `LOADING`, then `NO DATA`; one value missing from a good answer reads `-`.
Answers over 256 KB are refused. Requests go through `curl`, which is already on
Raspberry Pi OS. The URL and headers reach curl on stdin, so API keys don't show in `ps`,
and the log leaves off the query string. They are still stored in the show file and backups
like any other setting, so treat those as secrets.

## Live scores

A board can fill itself from a scoreboard API, whatever that API's layout. On the Boards tab,
press **Live scores…**, give the URL and any headers, and press **Fetch**. The show finds the
lists in the answer and picks the likeliest team and points columns; change them if they're
wrong. The board as it would read is shown before anything is saved.

- Lists of rows, rows inside rows, and answers keyed by team name (`{"RED": {"points": 5}}`)
  all work. Points can be numbers, numbers as text, or a list (which counts its entries).
- Boards hold whole points from 0 to 9999. **Divide points by** brings bigger scores in range,
  or turns seconds into minutes. Fractions are rounded and negative scores read 0.
- **Add up rows with the same team** totals a log of finds or solves.
- If the API fails, answers with no teams, or has a score out of range, the board keeps its
  last scores and says why on the Boards tab.
- While it's on, scores changed by hand or by a script are replaced at the next check. Each
  good answer counts as a score-feed post for the self-check.
- Team names and points must be in the same list. A scoreboard that lists points by team id,
  with the names in a different list or at another URL, isn't supported.

API: `PUT /api/boards/{id}/feed` with `{"url", "headers", "every_seconds", "rows", "name",
"score", "divide", "sum", "on"}` (`rows`, `name` and `score` are paths; `@key` as the name is
the row's own key), or `null` to stop. `POST /api/feed/preview` with `{"feed": {...},
"guess": true}` tries one without saving.

## Roadmap

- 1.0: An API for the club's "DC Dash" scorekeeping stack, e.g. foxes on the map (named marks,
  `PUT /api/marks/{name}`) following its fox status.
- 0.5: API handling added
- 0.4: pi3 migration, SDR added
- 0.3: bsides deployed
- 0.2: DAC and TTL added
- 0.1: software only, running of audio port, no DAC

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
[its NOTICE](assets/hershey/NOTICE), which asks that its acknowledgements travel with it. The
script (cursive) font is built from that data (Hershey Script Simplex) when the show
starts, so the same notice covers it.
