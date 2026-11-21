# HRV Laser

Galvanometer laser controller for the club's show: cycles through callsigns, event
countdowns, leaderboards and drawings, DJ'd from a phone or laptop over the network.
Rust; prototyped on x86 Linux, deployed to a Raspberry Pi.

```
cargo run --release -- run                        # play the show; web UI on http://<host>:8080
cargo run --release -- run pattern ilda           # same, starting with a take
cargo run --release -- preview --out p.svg text HRV LASER        # inspect one optimized frame
cargo test
cargo build --no-default-features                 # without ALSA/GPIO
```

## The show

`show/show.json` (created with a demo show on first run) holds:

- **Items**: the cycle. Each is some content plus how long it stays up (`seconds`; 0 =
  until done: one marquee pass, all leaderboard pages) and whether it's in the cycle.
- **Events**: name, start, end (the Pi's local time). A **countdown** item shows
  `NAME / IN 1:02:03` before, `NAME LIVE / ENDS 12:34` during, and its after-text after.
- **Boards**: leaderboards/team scores. A **leaderboard** item shows the title, then the
  ranking. For big contests it shows **places per visit** (default 5) and the next visit
  carries on from there (FOX HUNT 1-5, then 6-10, ...; back to the top after the last),
  so with 40 teams everyone comes round every 8 visits. Style **auto** shows short names
  as pages (1 per page; 2 lines of small text flicker) and switches to a **ticker** when
  a line would be too small to read still (`[text] min_height`): the visit's places
  scroll by once, like a sports ticker, fixed at the start of the visit so score updates
  can't make it jump. 5 long names take about a minute; the editor shows the visit's
  length. The rotation restarts from the top when the program restarts.

- **Groups**: sub-playlists. A `group` item is a slot in the main cycle: each time
  round it plays the group's next item (or `count` of them), in order or shuffled
  (never the same twice running), then the cycle carries on. Put extras (silly ads,
  drawings) in a group so they add variety without showing as often as status info.
  Groups can't contain groups. The starter show's VARIETY group works this way.

Content kinds: `text` (`|` or newline = new line), `marquee`, `countdown`, `leaderboard`,
`svg` (from `show/media`), `trace` (draws an SVG slowly, then holds it), `animation`,
`pattern` (`ilda` is the scanner-tuning frame), `group`.

Animations (each kept under ~800 points a frame, 25–55 Hz at 20K pps):

| | |
|---|---|
| `tower` | lattice radio tower, concentric waves rippling from the top |
| `rain` | digital rain: falling hex glyphs with dashed trails |
| `pong` | computer vs computer, imperfect enough to miss; scores to 9 |
| `static` | a TV with rabbit ears full of snow |
| `scanlines` | rolling CRT scanlines that tear now and then |
| `lissajous` | the 3:2 oscilloscope figure, turning |
| `spectrum` | spectrum analyzer: noise floor, two carriers, a frequency hopper |

The starter show's shuffled ANIMATIONS group plays one each time round, including a
`trace` of the club shield.

## Web UI (DJ console)

- **Status light** (top left): green when all is well; red when the page has lost the
  laser; pulsing red while the output isn't reaching the mirrors; **amber** when a
  Raspberry Pi's supply or temperature was, is, or looks likely to be a problem. A Pi can't
  measure its own volts or amps, so this reads the firmware's flags (`vcgencmd
  get_throttled`: under-voltage below about 4.63 V, throttling, soft temperature limit,
  each "now" and "since boot") every second. An under-voltage in the last 10 minutes is
  taken as a marginal supply that will dip again, and a temperature heading for the 80 °C
  throttle point is projected. Hover for the details; tap or click for them as a panel.
  Off a Pi it says power isn't monitored.
- **Live scope**: the points as they're sent, in two views. Normally **on the wall**: the
  content as the audience sees it, rectified (calibration taken out). On the **Setup**
  tab, **to the mirrors**: exactly what the DAC gets, with scale, offset, flips, keystone
  and pincushion applied, and the mirror range dashed. Shows points per frame and refresh
  rate (amber under 30 Hz = visible flicker).
- **Transport**: Prev / Hold / Next, **Blackout** (laser off, mirrors parked), Release take.
- **Size**: show size (10–100 %, deck slider, `size <pct>`, API `{"action": "size",
  "percent": 70}`, saved with the show) × each item's own size (10–200 %, in the item
  editor). In a group, the slot's size multiplies its members'. Takes use the show size.
  Size is applied before the path is planned, so smaller draws less ink and redraws a bit
  faster, but only a bit (the HRV shield: 16 Hz at 100 %, 21 Hz at 60 %), since the
  pauses and jumps between strokes don't shrink. Over 100 % content can run off the
  field; the editor preview warns.
- **Rest between slides** (0–75 % in the UI, `rest <pct>` in the terminal, saved with the
  show): after each item the mirrors park at centre with the laser off, for a share of the
  time, e.g. 25 % = 3 s after a 9 s slide. For a galvo driver or laser that runs hot. A
  held item repeats with rests too; DJ actions (next, prev, play, take) cut a rest short.
- **Playlist**: add/edit/reorder/skip items with a live preview and its refresh rate;
  ▶ jumps to an item. **Groups**: build sub-playlists the same way, then "+ Slot in cycle". **Take**: fire quick text, a pattern, drawing, clock or board now
  (it holds until released). **Events**, **Boards** (+1/−1 buttons for scoring),
  **Media** (upload SVGs), **Setup** (network, ILDA pattern, live calibration).
- **Network** (Setup tab): each interface with its addresses, MAC, gateway, the Wi-Fi
  network it's joined to, and the DHCP lease behind its address (server, length, expiry);
  the host name and resolvers; and the browsers on the panel right now, with their
  addresses and how long they've been on. The addresses, MACs, gateways and SSID come
  from the kernel, so they show on any host; the lease needs NetworkManager (the Pi has
  it) and says so when there's none.

Set `[web] password` before the event: without one, anyone on the network can drive the laser.

### API (for score feeds and scripts)

JSON over HTTP; with a password set, use HTTP Basic auth (any user name).

| | |
|---|---|
| `GET /api/state` | show, now playing, patterns, media |
| `GET /api/network` | interfaces, addresses, MACs, DHCP leases, SSID, and the live panel sessions |
| `POST /api/boards/{id}/entries` | `{"name": "K2ABC", "score": 5}` sets, `{"name": "K2ABC", "add": 1}` adds |
| `PUT /api/boards/{id}` | replace a whole board `{"title", "unit", "ascending", "entries": [{"name", "score"}, ...]}` |
| `POST /api/take` | content, e.g. `{"kind": "text", "text": "QRV"}` |
| `POST /api/control` | `{"action": "next"}`, `prev`, `release`, `{"action": "play", "id": ...}`, `{"action": "hold", "on": true}`, `{"action": "blackout", "on": true}`, `{"action": "rest", "percent": 25}` |
| `POST /api/items`, `PUT`/`DELETE /api/items/{id}`, `PUT /api/order` | playlist |
| `POST /api/groups` `{"name", "shuffle"}`, `PUT`/`DELETE /api/groups/{id}` | groups |
| `POST /api/groups/{id}/items`, `PUT`/`DELETE /api/groups/{id}/items/{item}`, `PUT /api/groups/{id}/order` | a group's points/items |
| `POST /api/events`, `PUT`/`DELETE /api/events/{id}` | events (`start`/`end` as `2026-10-17T09:00:00`) |
| `POST /api/preview` | content → SVG of the optimized frame (`X-Refresh-Hz` header) |
| `GET /ws` | binary scope points (5 bytes: x, y as i16 LE, drive u8) + JSON status; send text `dac` or `floor` to pick the view |

```
curl -u dj:PASSWORD -H 'Content-Type: application/json' \
     -d '{"name":"TEAM A","add":1}' http://pi:8080/api/boards/foxhunt/entries
```

Configuration lives in `laser.toml`; `soundcard-test.toml` is set up for driving the
galvo from a PC sound card (wiring notes inside), `pi.toml` for the Raspberry Pi.
`--backend sim|audio` overrides the config's output backend.

Content (same words on the command line and live): `pattern <name>`, `svg <file>`,
`text <words>` (static, centred, shrunk to fit), `marquee <words>` (scrolls right to left).
Test patterns: `ilda grid square circle star dots spin xline yline hold`.
The terminal takes the same commands as the web UI: content words take it
(`anim pong`, `trace hrv-shield.svg`, ...),
`release next prev play <item> hold auto blank unblank rest <pct>`, plus `scale <s> [<sy>]`,
`offset <x> <y>`, `flip x|y`, `swap`, `keystone v|h <k>`, `pincushion x|y <k>`, `shift <us>` (laser timing), `cal` (prints
`[calibration]` TOML; `cal save|revert|forget`), `status`, `quit`.

## Pipeline

```
 inputs ──Command──▶ engine ──▶ source ──Drawing──▶ optimizer ──Frame──▶ output thread ──DacPoint──▶ dac backend
 (stdin, web…)        │          (svg, text,         (strokes →           (loops frame,      (quantize to N bits)  (sim, spi…)
                      │           test pattern)       timed points)        swaps at end)
```

Everything left of `dac` works in normalized floats ([-1, 1], +y up) and knows nothing
about bit depth or hardware. Bit depth is a single number applied in `dac::quantize`.

| Module | Role |
|---|---|
| `show` | Show model (items, events, boards) and its store, persisted to `show.json` |
| `program` | Playlist runner: cycle, hold, take, blackout; follows show edits live |
| `web` | axum server: embedded UI (`index.html`, `app.js`, `style.css`), JSON API, `/ws` |
| `scope` | Ring buffer tapping the output stream for the live view |
| `geom` | `Vec2`, `Polyline`, `Drawing` — device-independent strokes |
| `source` | `Source` trait + `Content`; test patterns, `svg`, `text` (multi-line block, marquee), `live` (countdown, leaderboard), `anim` (animations, trace) |
| `font` | Hershey single-stroke font (data + NOTICE in `assets/hershey`) |
| `optimizer` | Stroke ordering (nearest-neighbour + 2-opt), resample to max step, blanked eased travel, dwell |
| `frame` | `LaserPoint`, `Frame` — one entry per DAC sample |
| `output` | Real-time thread: never stops scanning, applies calibration per point, blanked transition between frames, parks beam on exit |
| `laser` | Intensity → drive: `ttl` (on/off) or `analog` (dimmable, with lasing threshold) |
| `gate` | Laser on/off on a GPIO pin, timed against DAC latency; off on exit, watchdog off on stall |
| `calibration` | Content space → scan field: swap, flip, scale, offset, then keystone (perspective) and pincushion correction; all live-adjustable |
| `dac` | `Dac` trait, quantization, `Pacer` (software scan clock), backends: `sim`, `audio` (ALSA) |
| `control` | `Command` + input adapters; all inputs funnel into one channel |
| `engine` | Applies commands, renders active source, submits frames |
| `config` | `laser.toml` |
| `preview` | Frame → SVG for tuning without hardware |

## Raspberry Pi

One-time setup on the Pi (Raspberry Pi OS):

```
sudo apt install -y build-essential pkg-config libasound2-dev
curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- -y
```

Then from the dev machine, copy and build (first build takes several minutes):

```
scripts/pi-deploy.sh user@pi-host
```

On the Pi (`cd hrv-laser`):

```
./target/release/hrv-laser --config pi.toml --backend sim run pattern dots   # laser pin only
./target/release/hrv-laser --config pi.toml run pattern circle               # galvo + laser
```

- **Start at boot**: `sudo cp scripts/hrv-laser@.service /etc/systemd/system/ && sudo systemctl enable --now hrv-laser@<user>`
  (logs: `journalctl -u hrv-laser@<user> -f`). Then the DJ only needs the web UI.
- Deploys never touch `show/` (playlist, scores, uploads) or configs already on the Pi.
- Galvo X/Y come from the 3.5 mm jack (`plughw:CARD=Headphones`), laser on/off from
  GPIO 12 (`[laser_pin]`). The user needs to be in the `gpio` and `audio` groups (default user is),
  plus `input` and `netdev` for Wi-Fi setup (below); the service unit asks for all four.
- The laser pin goes low on `quit`, Ctrl-C, `kill`, and SSH disconnect, and the watchdog
  turns it off if output stalls. A hard kill (`kill -9`, power loss of the Pi but not the
  laser supply) can leave it on: `pinctrl 12 dl` turns it off by hand.
- **Laser timing** (`shift_us`, or live with `shift <us>`; `status` shows the current value
  and the DAC latency it's measured against). Find which way it's off:
  - **Laser late** — starts of strokes missing, lit lines trailing *out of* a stroke into
    the jump that follows → make it more negative (`shift -500`, `shift -1000`, …).
  - **Laser early** — ends of strokes cut short, lit lines leading *into* a stroke from
    the jump before it → make it more positive.
  `pattern dots` (two circles, two jumps per frame) shows it clearly. When it's clean,
  put the value in `pi.toml`; redeploys keep configs already on the Pi.

## x86 laptop (standing in for the Pi)

Any Debian-ish laptop can run the show instead of the Pi — useful when the Pi's USB is the
thing under suspicion. The Helios is the whole output, so nothing is lost but the GPIO
laser pin, which the Helios's ILDA pin 6 replaces anyway. Config: `thinkpad.toml`.

From the dev machine (`pi-deploy.sh` is host-agnostic; it just copies and builds over ssh):

```
scripts/pi-deploy.sh user@laptop-host                              # copies; says it can't build yet
ssh -t user@laptop-host 'cd hrv-laser && scripts/laptop-setup.sh'  # installs Rust, builds, sets up
scripts/pi-deploy.sh user@laptop-host                              # again, for the build stamp
```

The first deploy copies the files and then stops, because a fresh host has no Rust to build
with and `laptop-setup.sh` is what installs it — so the setup script builds as well, and a
second deploy is only to stamp the build with its git version. Later deploys are the usual
one command.

`laptop-setup.sh` runs on the laptop and is safe to run again. It installs the build
dependencies and Rust, builds, installs the Helios udev rule, and then does the parts a
laptop needs that a Pi doesn't:

- **Stops it sleeping.** `HandleLidSwitch=ignore` and `IdleAction=ignore` in
  `/etc/systemd/logind.conf.d/hrv-laser.conf`, and the four sleep targets masked. Without
  this the show dies when the lid shuts.
- **Stops the kernel autosuspending the DAC** (`scripts/70-helios.rules` sets
  `power/control=on`). On battery, or under `tlp`, a suspended DAC looks exactly like the
  device going deaf mid-show.
- **Installs the service with only the groups that exist.** A laptop has no `gpio` group,
  and systemd refuses to start a unit that asks for a group that isn't there.
- Writes `output.env` so the service runs `thinkpad.toml`.

Then move the show across. Deploys never touch `show/`, and the playlist, the boards, the
uploaded SVGs **and the dialled-in Helios calibration** all live in `show/show.json`:

```
sudo systemctl stop hrv-laser@<user>        # on both boxes first
scripts/show-copy.sh user@pi-host user@laptop-host
sudo systemctl start hrv-laser@<user>       # on the laptop
```

It keeps the destination's old `show/` as `show.before-<timestamp>`, so a wrong-way copy
is recoverable. Without it the laptop starts with an empty playlist and
`thinkpad.toml`'s cautious `scale_x`/`scale_y` of 0.4.

- `[setup]` is **off** in `thinkpad.toml`: setup mode grabs every keyboard the kernel knows,
  which on a laptop means the built-in one. Join Wi-Fi with `nmcli` or the desktop instead.
- If `ufw` is active, the web UI needs `sudo ufw allow 8080/tcp`; the setup script says so
  rather than opening the port itself.
- The laptop's own headphone jack still works as a fallback output if the Helios is the
  problem: copy `pi.toml`'s `[audio]` block, with the device from `aplay -L`.

## Wi-Fi setup from the laser

The Pi has no screen, so getting it onto a new network used to mean a monitor or a serial
cable. Plug a USB keyboard into the Pi instead: the laser becomes the screen.

- It starts by itself the moment a keyboard appears, pauses the show where it is, and lists
  the networks the radio can see — strongest first, the one it's already on at the top.
- **Up/Down** picks a network, **Enter** takes it, **R** scans again, **Esc** hands the laser
  back to the show. Then type the password and **Enter** to join; **Tab** shows what you
  typed (it's stars by default — the wall is a public place), **Esc** goes back to the list.
- It shows the address it got, which is where the web UI now is (`http://<address>:8080`).
- Open networks join with no password. Enterprise (802.1X) networks are turned down: they
  want a user name and usually a certificate, which is more than this screen can ask for.
- The show comes back on its own if the screen is left alone (20 s once joined, 90 s
  otherwise), and the moment the keyboard is unplugged. **Esc** brings setup back again
  without re-plugging anything; while the show has the laser the keyboard is the host's
  again, so the Pi's console still works.
- While it's up, the web UI's mode badge reads SETUP and says what it's doing; `status`
  on the console says the same.

The networks are joined through NetworkManager (`nmcli`), which keeps the password and
rejoins the network at boot, so this is a one-time thing per network. Requirements:

- `[setup] enabled = true` (set in `pi.toml` and `helios.toml`; off in the dev-box configs,
  which always have a keyboard attached).
- The show's user in `input` (read `/dev/input/event*`) and `netdev` (let `nmcli` add a
  connection without a password prompt). Without `input` no keyboard is ever found; without
  `netdev` the join fails with NetworkManager's own refusal on the wall.
- The keyboard is taken over exclusively while setup has it, so a typed password can't also
  land in the Pi's console login prompt. That only happens when the show has no terminal of
  its own (how the service runs): started from a shell it shares the keyboard instead, so
  that shell keeps its Ctrl-C. If the kernel refuses the grab it says so in the log and
  carries on.

## Hardware: IQaudio DAC+ (PCM5122)

The `audio` backend drives it over ALSA: left = X, right = Y, 16-bit, point stream
resampled from `pps` to the card rate. Things to know:

- **No blanking channel.** It's stereo, so laser on/off has nowhere to go. Options:
  a GPIO driven in step with the audio stream (latency-compensated; edges will be
  approximate), or a 3+ channel DC-coupled interface with `audio.channels = 3`.
- **Check DC coupling** with `run --pattern hold` and a multimeter on L/R: both should
  hold steady DC (opposite polarity). If the voltage decays to 0 V, there are coupling
  capacitors in the path and static positions will drift to centre.
- **Levels.** Line out is 2.1 Vrms (≈ ±3 V). Galvo drivers usually expect ±5 V or ±10 V
  (ILDA, differential), so an amplifier/level stage goes in between.
- **Volume must be fixed at 0 dB** (`alsamixer`, card's Digital control). The mixer
  scales the image.
- If the card exposes a `DSP Program` mixer control, pick a low-latency / ringing-less
  filter; the default audio filter rings on sharp steps.
- Testing on a PC: don't connect speakers or headphones at volume. XY signals are loud.

## Roadmap

1. **Helios DAC backend** (USB, ILDA levels, has a blanking channel) once the galvo checks out on a sound card.
2. **Calibration extras**: rotation, keystone, safety clip zone.
3. **Show extras**: ILDA (.ild) file import (the official ILDA test frame), transitions, per-item position.
4. **Pi extras**: RT priority / CPU isolation for the output thread.

## Keystone and distortion

Projecting at a surface from an angle turns the image into a trapezoid; two-mirror
galvo heads also bow its edges. Correct both on the venue surface with `pattern grid`
(web: Setup → Show grid) until the lines are straight, parallel and evenly spaced:

| Setting | Range | Effect |
|---|---|---|
| `keystone_v` | ±0.4 | + narrows the top, − the bottom (projecting up/down) |
| `keystone_h` | ±0.4 | + narrows the right, − the left (projecting from the side) |
| `pincushion_x` | ±0.3 | + widens towards top/bottom (side edges bowing in), − narrows (bowing out) |
| `pincushion_y` | ±0.3 | + taller towards the sides (top/bottom bowing in), − shorter (bowing out) |

Keystone is a true perspective correction (straight lines stay straight); the two
keystones together are limited to 0.6. The widest edge keeps its size and everything
stays inside the scan field. Web: Setup tab sliders apply live; terminal:
`keystone v 0.1`, `pincushion x -0.05`; API: `{"action": "distort", "which":
"keystone_v", "value": 0.1}`.

### Keeping calibration

All calibration (scale, offset, flips, keystone, pincushion) is adjusted live. To keep it:

- **Save calibration** (Setup tab, `cal save`, API `{"action": "calibration", "op": "save"}`)
  stores it in `show/show.json`. Every start then uses it, *instead of* the config
  file's `[calibration]`; the startup log says so.
- **Revert** (`cal revert`) drops unsaved changes. **Use config file** (`cal forget`)
  deletes the saved copy so the config's `[calibration]` applies again.
- The Setup tab shows **Unsaved changes** whenever the live values differ from what a
  restart would load. `cal` prints the current values as a `[calibration]` block.

## Scan budget

Refresh rate = pps / points per frame; below ~30 Hz the image visibly flickers.
`preview` prints it. Long static text is the usual offender (a 43-character line is
~1200 points ≈ 17 Hz at 20K pps); marquees only draw what's inside the window.
Raising `optimizer.max_lit_step` or lowering dwell counts trades sharpness for rate.

## Safety

Software can't guarantee the beam moves. The laser enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding).
