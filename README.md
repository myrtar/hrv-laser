# HRV Laser

Galvanometer laser controller. Rust; prototyped on x86 Linux, deployed to Raspberry Pi.

```
cargo run --release -- run pattern star                         # live, commands on stdin
cargo run --release -- run svg examples/one-line-face.svg
cargo run --release -- run marquee HELLO WORLD
cargo run --release -- preview --out p.svg text HRV LASER        # inspect one optimized frame
cargo test
cargo build --no-default-features                 # without ALSA (no libasound needed)
```

Configuration lives in `laser.toml`; `soundcard-test.toml` is set up for driving the
galvo from a PC sound card (wiring notes inside), `pi.toml` for the Raspberry Pi.
`--backend sim|audio` overrides the config's output backend.

Content (same words on the command line and live): `pattern <name>`, `svg <file>`,
`text <words>` (static, centred, shrunk to fit), `marquee <words>` (scrolls right to left).
Test patterns: `square circle star dots spin xline yline hold`.
Live commands also: `blank`, `scale <s> [<sy>]`, `offset <x> <y>`,
`flip x|y`, `swap`, `shift <us>` (laser timing), `cal` (prints `[calibration]` TOML), `status`, `quit`.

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
| `geom` | `Vec2`, `Polyline`, `Drawing` — device-independent strokes |
| `source` | `Source` trait + `SourceSpec`; test patterns, `svg` (usvg, curves flattened, fit to field), `text` (static + marquee, clipped to window) |
| `font` | Hershey single-stroke font (data + NOTICE in `assets/hershey`) |
| `optimizer` | Stroke ordering (nearest-neighbour + 2-opt), resample to max step, blanked eased travel, dwell |
| `frame` | `LaserPoint`, `Frame` — one entry per DAC sample |
| `output` | Real-time thread: never stops scanning, blanked transition between frames, parks beam on exit |
| `laser` | Intensity → drive: `ttl` (on/off) or `analog` (dimmable, with lasing threshold) |
| `gate` | Laser on/off on a GPIO pin, timed against DAC latency; off on exit, watchdog off on stall |
| `calibration` | Content space → scan field: swap, flip, scale, offset (live-adjustable) |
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

- Galvo X/Y come from the 3.5 mm jack (`plughw:CARD=Headphones`), laser on/off from
  GPIO 12 (`[laser_pin]`). The user needs to be in the `gpio` and `audio` groups (default user is).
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
3. **Playlist**: alternates sources, advancing on `finished()` or a timeout.
4. **Web input**: `axum` HTTP endpoint producing the same `Command`s; JSON form of `Command`.
5. **Pi deployment extras**: systemd unit, RT priority / CPU isolation for the output thread.

## Scan budget

Refresh rate = pps / points per frame; below ~30 Hz the image visibly flickers.
`preview` prints it. Long static text is the usual offender (a 43-character line is
~1200 points ≈ 17 Hz at 20K pps); marquees only draw what's inside the window.
Raising `optimizer.max_lit_step` or lowering dwell counts trades sharpness for rate.

## Safety

Software can't guarantee the beam moves. The laser enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding).
