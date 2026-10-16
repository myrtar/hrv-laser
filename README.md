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
- **Events**: name, start, end, in **UTC** (24-hour entry: `1400`, `14:00` or `1400Z`).
  Shows saved before times were UTC hold Pi-local times; they're converted once on load. A **countdown** item shows
  `NAME / IN 1:02:03` before, `NAME LIVE / ENDS 12:34` during, and its after-text after.
- **Boards**: leaderboards/team scores, shown two ways:
  - **Leaders** (`leaders`) shows the title (FOX HUNT LEADERS), then the top places
    (**top**, default 3, up to 10), the same ones every visit.
  - **Participants rank** (`leaderboard`) shows everyone's place, **by rank** or
    **alphabetically** (`"order": "alpha"`, each team with its place, so teams can find
    themselves). It shows **places per visit** (default 5; 0 counts as 5) and the next visit
    carries on from there (FOX HUNT 1-5, then 6-10, ...; alphabetically FOX HUNT A-E, F-J,
    ...; back to the top after the last), so with 40 teams everyone comes round every 8
    visits. The two orders keep separate rotations.

  Both kinds share the following. Style **auto** shows short names
  as pages (1 per page; 2 lines of small text flicker) and switches to a **ticker** when
  a line would be too small to read still (`[text] min_height`): the visit's places
  scroll by one at a time, each place on its own row (first at the top of the field,
  the last of the visit at the bottom), the place number fixed flush left (no period, so
  1 and 40 start at the same edge) while the team
  name and score scroll beside it; the title is at the top; fixed at the start of the visit so score updates can't make it
  jump. 5 long names take about a minute; the editor shows the visit's
  length; `[text] ticker_speed` speeds up board tickers without touching other marquees
  (worst case, 5 places like `40 TEAM TRASH(L)PANDA 40  9959 POINTS`: about 1:36 at the
  default speed). The rotation restarts from the top when the program restarts.
  Scores are whole points, 0 to 9999; anything else is refused. Ties share a rank and
  stay in sign-up order, so a sign-up rush (everyone on 0, all ranked 1) still brings
  every team round once.

- **Groups**: sub-playlists. A `group` item is a slot in the main cycle: each time
  round it plays the group's next item (or `count` of them), in order or shuffled
  (never the same twice running), then the cycle carries on. Put extras (silly ads,
  drawings) in a group so they add variety without showing as often as status info.
  Groups can't contain groups. The starter show's VARIETY group works this way.

**Effects** (any playlist or group item, and takes from the editor; combine freely):

| | |
|---|---|
| Glitch | every ~1.7 s, sometimes, one or two bands of the picture jump sideways for a moment |
| Scanline | a blank stripe a tenth of the picture tall rolls down through it (cutting lines costs a little refresh rate) |
| CRT on / off | comes on as a dot, a line, then the picture; at the item's end goes off the same way |
| Draw as trace | the picture draws itself over *seconds per pass*, then holds |
| Draw as beam | only a short streak crawls along the lines: you can follow the dot (very cheap to draw) |

A take has no end, so a CRT take comes on but doesn't switch off. In show.json:
`"effects": {"glitch": true, "crt": true, "reveal": "beam", "reveal_seconds": 20}`.

Text, marquee and leaderboard items can override the `[text]` defaults in the editor:
**letter height** (25–250 %) for text and marquees, **scroll speed** (25–400 %, shown as
letters per second) for marquees and board tickers. Defaults: capital height 0.4 of the
half-field, 1.0 field units per second ≈ 2.7 letters/s. Unchanged sliders keep following
`laser.toml`.

**CW** items send their text as International Morse code at a chosen speed (default
15 WPM, standard PARIS timing): the keying signal scrolls right to left as a clean square
wave, key down high, with each letter under its dits and dahs. One pass per showing.
Terminal: `cw CQ CQ DE K0HRV`.

**Pings** items draw an uploaded SVG outline (e.g. the venue floorplan,
`examples/lvcc.svg`) at 85 % size with a ping popping up at a random spot *inside* the
outline every 1.5–2 s, a flash and two spreading rings, as clues to where a fox just
transmitted. They keep coming as long as the item is up (20 s by default). The outline
needs to be a closed shape. Terminal: `pings lvcc.svg`.
Tick **Contest booth** in the editor to mark your booth on the map with a steady marker,
the five-sided club shield outline or a small dot, placed with the **Across** / **Up**
sliders (percent of the map's width from the left and height from the bottom). In the API
it's `"booth": {"x": 0.62, "y": 0.3, "marker": "shield"}` (or `"dot"`).

Content kinds: `text` (`|` or newline = new line), `marquee`, `cw`, `pings`, `countdown`, `leaders`, `leaderboard`,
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
| `docking` | Elite-style: a Cobra matches a spinning Coriolis station's roll and docks; hidden lines removed (15 s) |
| `dancer` | the spinning dancer illusion: a silhouette turning with no depth cues, so either direction fits |
| `headroom` | an 80s CG talking-head homage: angular head, shades, talking grin, the stutter, a sweeping background |
| `snow` | static over the whole field (`static` has the TV around it) |
| `lightcycles` | TRON homage: two light cycles race on a perspective grid, walls of light behind them, until one is boxed in and derezzes; a new race every 10 s; seen from off to one side so no rider ever heads straight at the camera |
| `smith` | a Smith chart (edge, real axis, r = 1 circle, ±j1 arcs) where four antennas' impedance sweeps draw in as on an analyzer: a 2 m dipole, a ground plane, an L-matched yagi looping through the centre, and an 80 m dipole seen through coax spiralling inward; each holds with its SWR circle (5 s each, 20 s for all four); no text |
| `scope` | oscilloscope medley: the seven waveforms below, 3 s each (21 s) |
| `sine` | oscilloscope: a clean sine, three cycles, drifting slowly as an untriggered trace does |
| `am` | AM at 80 %: the carrier swelling and shrinking under a slower tone, scrolling by |
| `fm` | FM: the cycles bunching up and spreading out as the frequency swings |
| `bpsk` | BPSK: the carrier flipping half a cycle at most symbol boundaries |
| `two-tone` | SSB two-tone test: two close tones beating, the envelope pinching to nothing |
| `keying` | CW keying: carrier bursts with shaped (click-free) edges and flat gaps |
| `fsk` | FSK: hopping between two tones, one or two cycles a symbol, no phase jumps |
| `ft8` | FT8 contacts around the world: a low-poly map (Americas, Afro-Eurasia, Australia, Greenland, Britain), and for each contact two DX stations (picked from ham-dense places, far apart) trading four transmissions, A to B, B to A, A to B, B to A; each is a great-circle arc that grows from the sender and is wiped away from the sender's end, so the direction shows; then the next pair (5.4 s a contact) |
| `rickroll` | 80s pop video homage (original drawing): a crooner with a pompadour, shades and a trench coat under a stone archway, singing, doing the side-to-side shuffle, then pointing at you; a seamless 5 s loop |

The waveforms are just the trace, no graticule (a frame would cost scan time), and scroll
on indefinitely: each repeats exactly every 100 screens, so they wrap round seamlessly.

The starter show's shuffled ANIMATIONS group plays one each time round, including a
`trace` of the club shield. The docking models are original wireframes of the classic
shapes (a cuboctahedron station, a Cobra-style trader), not the game's data.

## Web UI (DJ console)

- **Live scope**: the points as they're sent, in two views. Normally **on the wall**: the
  content as the audience sees it, rectified (calibration and laser timing taken out). On
  the **Setup** tab, **to the mirrors**: exactly what the DAC gets, with scale, offset,
  flips, keystone, pincushion and laser timing applied, and the mirror range dashed. It stays in view while the lists
  scroll: on a wide screen the whole left column (scope and transport) is pinned; on a
  phone, once you scroll past it, a small scope floats in the corner (tap it to go back
  up). The scope shows what the program sends, so it keeps moving even if nothing reaches
  the mirrors: see Status.
- **Transport**: Prev / Hold / Next, **Blackout** (laser off, mirrors parked), Release take.
- **Status** (under Blackout): the output and whether it's reaching the mirrors (red while
  a Helios isn't responding and is being reconnected, then a count of dropouts since the
  start), points per frame and refresh rate (amber under 30 Hz = visible flicker), and the
  scope's blanked-moves switch. The header dot is green when the page is connected to the
  laser, red when it isn't, and pulses red while the output isn't responding.
- **Size**: show size (10–100 %, Setup tab slider, `size <pct>`, API `{"action": "size",
  "percent": 70}`, part of the calibration) × each item's own size (10–200 %, in the item
  editor). In a group, the slot's size multiplies its members'. Taking an item (a group
  member's ▶, or the editor's Take now) keeps its size; other takes are at 100 %. The API
  takes `"scale": 0.5` alongside the content.
  Size is applied before the path is planned, so smaller draws less ink and redraws a bit
  faster, but only a bit (the HRV shield: 16 Hz at 100 %, 21 Hz at 60 %), since the
  pauses and jumps between strokes don't shrink. Over 100 % content can run off the
  field; the editor preview warns.
- **Rest between slides** (0–75 % on the Setup tab, `rest <pct>` in the terminal, part of
  the calibration): after each item the mirrors park at centre with the laser off, for a share of the
  time, e.g. 25 % = 3 s after a 9 s slide. For a galvo driver or laser that runs hot. A
  held item repeats with rests too; DJ actions (next, prev, play, take) cut a rest short.
- **Playlist**: add/edit/reorder/skip items with a live preview and its refresh rate;
  ▶ jumps to an item. Reorder by dragging a row's ⠿ grip (mouse or touch; the page
  scrolls near the edges), or focus the grip and press ↑/↓. **Groups**: build
  sub-playlists the same way, then "+ Slot in cycle"; click a group's title to fold it
  away (remembered in that browser), or Collapse all / Expand all. **Take**: fire quick text, a pattern, drawing, clock or board now
  (it holds until released). **Events**, **Boards** (+1/−1 buttons for scoring),
  **Media** (upload SVGs), **Setup** (show size and rest, ILDA pattern and grid, live calibration).

- **Backup**: *Download backup* saves the whole show (playlist, groups, events, boards and
  scores, settings, and the SVGs) as one `.json` file. *Snapshots* keep named copies on the
  laser (`show/snapshots/`, which deploys never touch). *Restore* from a snapshot or a file,
  choosing which parts come back (e.g. last year's playlist without last year's scores);
  the current show is saved as a `before-restore-…` snapshot first, so a restore can be
  undone. Restored files get the same checks as live edits. Without the web UI, copying
  the Pi's `show/` folder (`scp -r pi:~/hrv-laser/show ./backup`) backs up everything too.

Set `[web] password` before the event: without one, anyone on the network can drive the laser.

### API (for score feeds and scripts)

JSON over HTTP; with a password set, use HTTP Basic auth (any user name).

| | |
|---|---|
| `GET /api/state` | show, now playing, patterns, media |
| `POST /api/boards/{id}/entries` | `{"name": "K2ABC", "score": 5}` sets, `{"name": "K2ABC", "add": 1}` adds |
| `PUT /api/boards/{id}` | replace a whole board `{"title", "unit", "ascending", "entries": [{"name", "score"}, ...]}` |
| `POST /api/take` | content, e.g. `{"kind": "text", "text": "QRV"}` |
| `POST /api/control` | `{"action": "next"}`, `prev`, `release`, `{"action": "play", "id": ...}`, `{"action": "hold", "on": true}`, `{"action": "blackout", "on": true}`, `{"action": "rest", "percent": 25}` |
| `POST /api/items`, `PUT`/`DELETE /api/items/{id}`, `PUT /api/order` | playlist |
| `POST /api/groups` `{"name", "shuffle"}`, `PUT`/`DELETE /api/groups/{id}` | groups |
| `POST /api/groups/{id}/items`, `PUT`/`DELETE /api/groups/{id}/items/{item}`, `PUT /api/groups/{id}/order` | a group's items |
| `POST /api/events`, `PUT`/`DELETE /api/events/{id}` | events (`start`/`end` in UTC, e.g. `2026-10-17T14:00:00`) |
| `POST /api/preview` | content → SVG of the optimized frame (`X-Refresh-Hz` header) |
| `GET /api/backup`, `POST /api/restore` `{"bundle", "parts"}` | whole-show backup file / restore (parts: `playlist`, `events`, `boards`, `settings`) |
| `GET`/`POST /api/snapshots`, `GET`/`DELETE /api/snapshots/{name}`, `POST /api/snapshots/{name}/restore` | snapshots on the laser |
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

- **Start at boot**: `scripts/pi-helios-setup.sh user@pi-host` installs the show service
  (and the Helios USB rule), or by hand: `sudo cp scripts/hrv-laser@.service
  /etc/systemd/system/ && sudo systemctl daemon-reload && sudo systemctl enable --now
  hrv-laser@<user>` (logs: `journalctl -u hrv-laser@<user> -f`). Then the DJ only needs
  the web UI. It runs `pi.toml` unless `~/hrv-laser/output.env` says otherwise
  (`scripts/pi-output.sh`, see Helios DAC).
- Deploys never touch `show/` (playlist, scores, uploads) or configs already on the Pi.
  Each deploy stamps a build (git commit + time); the web UI header and the startup log
  show which build is running, and the UI asks you to reload a page from an older one.
  The deploy restarts the show service if it's running (or prints the command, if sudo
  needs a password); until then the old program keeps running.
- Galvo X/Y come from the 3.5 mm jack (`plughw:CARD=Headphones`), laser on/off from
  GPIO 12 (`[laser_pin]`). The user needs to be in the `gpio` and `audio` groups (default user is).
- The laser pin goes low on `quit`, Ctrl-C, `kill`, and SSH disconnect, and the watchdog
  turns it off if output stalls. A hard kill (`kill -9`, power loss of the Pi but not the
  laser supply) can leave it on: `pinctrl 12 dl` turns it off by hand.
- **Laser timing**: the Setup tab's Laser timing slider (with a Show dots button), `shift <us>`
  in the terminal, or API `{"action": "shift", "us": -500}`; `status` shows the current
  value. It's part of the calibration (Save calibration keeps it, as `laser_shift_us`);
  until one is saved, `shift_us` under `[laser_pin]` applies. With a GPIO laser pin it
  lines the pin up with the mirror signal from the sound card, to the microsecond. Without
  one (the Helios), the laser drive is moved against the positions in the stream itself,
  a whole point at a time (50 µs at 20K pps): the galvos still lag their input while the
  laser doesn't, so expect a small positive value, typically +100 to +300 µs. Find which
  way it's off:
  - **Laser late** — starts of strokes missing, lit lines trailing *out of* a stroke into
    the jump that follows → make it more negative (`shift -500`, `shift -1000`, …).
  - **Laser early** — ends of strokes cut short, lit lines leading *into* a stroke from
    the jump before it → make it more positive.
  `pattern dots` (two circles, two jumps per frame) shows it clearly. When it's clean,
  Save calibration.

## Helios DAC

The `helios` backend (`helios.toml`) drives a Helios USB laser DAC: 12-bit X/Y at ILDA
levels and the laser on its colour channels, in the same stream as the mirror positions.
The GPIO laser pin is then unneeded. Laser timing still matters, since the galvos lag
their input and the laser doesn't: tune it on the Setup tab as usual (see Laser timing
under Raspberry Pi); it moves in whole points here.

**Before it arrives** (done once, safe to repeat):

1. `scripts/pi-deploy.sh user@pi-host`
2. `scripts/pi-helios-setup.sh user@pi-host` — installs the USB permission rule
   (`scripts/70-helios.rules`: the show's user, in `plugdev`, may open it) and the show
   service that can switch outputs. It ends by looking for a Helios; none yet is fine.

**When it arrives:**

1. Plug it into the Pi. On the Pi, `./target/release/hrv-laser helios` should list it with
   its name and firmware. "No permission" means the USB rule isn't in place (step 2 above,
   then unplug and replug).
2. Power off the galvo and laser supplies, then **rewire to the ILDA connector** (DB-25):

   | Signal | ILDA pins | To |
   |---|---|---|
   | X | 1 (+), 14 (−) | galvo driver X+ / X− |
   | Y | 2 (+), 15 (−) | galvo driver Y+ / Y− |
   | Green (laser drive) | 6 (+), 19 (−) | green TTL module signal / signal ground |
   | Ground | 25 | driver ground |
   | Interlock | 4 ↔ 17 | bridge them if anything in the chain checks the interlock |

   The sound card wiring grounds X− and Y−. **Undo that**: with the Helios, those pins are
   driven, and grounding them shorts its outputs.

   Levels, from the Helios schematic (open hardware, `hardware/Kicad_PCB_helios` in its
   repo): each X/Y pin swings about ±5 V against ground, so a + / − pair is ±10 V; every
   colour pin is 0 V off to 5 V on. `helios.toml` drives only green (`[helios] channels`);
   the other colour pins stay at 0 V. All go through 150 Ω at the connector.
   - A galvo driver with a single-ended ±5 V input (one signal wire and ground, as on the
     jack) takes pins 1 and 2 against pin 25, with 14 and 15 left unconnected; full scale
     is then exactly ±5 V.
   - A differential driver takes both pins of each pair: ±10 V at full scale, which is
     ILDA, but twice the range of one rated ±5 V differential (keep scale ≤ 0.5 for that).
   - A TTL laser module sees 5 V for on. Made for 5 V logic, that's fine; for one rated
     3.3 V at most, set `[laser] modulation = "analog"`, `min = 0.66`, `max = 0.66` (on ≈ 3.3 V).
3. `scripts/pi-output.sh user@pi-host helios` — checks the Helios answers, then switches the
   show service to `helios.toml` and restarts it.
4. Setup tab: show the grid. `helios.toml` starts at 40 % scale, because the Helios swings far
   wider than the jack did. Set scale, offset and flips (the jack's `swap_xy` is likely
   wrong here), then keystone, then **Save calibration**. It's saved for the Helios on its
   own: the jack's calibration stays as it was.

**Fallback**: `scripts/pi-output.sh user@pi-host jack` puts the show back on the headphone
jack and GPIO laser pin, with the jack's own calibration, if the Helios fails mid-event
(the wiring has to go back too).

The program asks the Helios whether it's ready only when it's due (once or twice a frame).
On the Pi, firmware 5 sometimes stops taking commands; the program then resets its USB
interface in place (back in about 0.1 s) and only reopens it if that fails.
If the Helios stops taking frames (stuck, or the USB cable pulled), the show freezes:
the item on air, any rest and the playlist all wait, and pick up from the same point once
it's reconnected (within about a second of it coming back). The log says why it stopped:
how long it waited, how often it answered "busy", how many status checks failed. Each frame sent to the Helios plays once, so
if the program hangs or the Pi crashes the laser goes off within a frame rather than
looping a fragment. The protocol follows the official SDK (github.com/Grix/helios_dac),
including its workaround for frame sizes the firmware mis-receives. The USB Helios is
12-bit X/Y and 8-bit colour, all of which is used; the SDK's 16-bit point formats only
help its network models (HeliosPRO). `[helios] frame_points` trades how soon
changes reach the mirrors (500 = 25 ms frames) against USB round trips; `channels` picks
which colours carry the laser drive (all four by default).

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

1. **Helios DAC**: written and tested against a pretend device; needs its first run on the real one.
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

All calibration (scale, offset, flips, keystone, pincushion, the show size and rest
between slides, and laser timing) is adjusted live. To keep it:

- **Save calibration** (Setup tab, `cal save`, API `{"action": "calibration", "op": "save"}`)
  stores it in `show/show.json`, for the output in use (headphone jack, Helios, ...): each
  has its own, as levels and wiring differ. Every start with that output then uses it,
  *instead of* the config file's `[calibration]`; the startup log says so. A calibration
  saved before they were per output counts as the jack's.
- **Revert** (`cal revert`) drops unsaved changes. **Use config file** (`cal forget`)
  deletes the saved copy so the config's `[calibration]` applies again.
- The Setup tab shows **Unsaved changes** whenever the live values differ from what a
  restart would load. `cal` prints the current values as a `[calibration]` block
  (`size = 0.80`, `rest_percent = 25` included), ready to paste into the config file.
- Shows saved by v0.2.0 and earlier kept size and rest on their own; those values still
  apply until the calibration is next saved, which folds them in.

## Scan budget

Refresh rate = pps / points per frame; below ~30 Hz the image visibly flickers.
`preview` prints it. Long static text is the usual offender (a 43-character line is
~1200 points ≈ 17 Hz at 20K pps); marquees only draw what's inside the window.
Raising `optimizer.max_lit_step` or lowering dwell counts trades sharpness for rate.

## Hostile input (DEF CON-proof)

There's no database: the show is `show/show.json`, written by a JSON serializer, and no
user text is ever put into a query, a shell command, a file path or HTML. Team names like
`ROBERT'); DROP TABLE TEAMS;--` or `<SCRIPT>…` are stored and drawn as plain text.

- Text from outside is cleaned: control characters (terminal escape sequences, NUL) and
  invisible formatting characters (zero-width, right-to-left overrides) are removed, so
  look-alike names collapse into one. Names (teams, boards, events, groups) are at most
  40 characters, item text 300, units 12; a board holds at most 500 teams; scores are
  whole points 0–9999. Characters the laser font lacks (emoji, accents) draw as `?`.
- Two sign-ups with the same name are the same team (the entry API sets a team's score).
- The web UI shows user text only as text (never as HTML) and server previews only as
  images. Requests from other web sites (`Origin` not this host) are refused: no
  cross-site requests or websocket hijacking from a page open in the DJ's browser.
- SVG uploads: file names are reduced to safe names in `show/media`; entity bombs and
  drawings over 20,000 points are refused. Uploads are never served back.
- **Network**: the password is HTTP Basic over plain HTTP, readable by anyone sniffing a
  shared network. At a conference, put the Pi on its own Wi-Fi access point (WPA2) or
  Ethernet, not the venue Wi-Fi, and set `[web] password`.

## Safety

Software can't guarantee the beam moves. The laser enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding).
