# HRV Laser

Galvanometer laser controller. Rust; prototyped on x86 Linux, deployed to Raspberry Pi.

```
cargo run --release -- run --pattern star     # live (sim backend), commands on stdin
cargo run --release -- preview dots --out p.svg   # inspect one optimized frame
cargo test
cargo build --no-default-features                 # without ALSA (no libasound needed)
```

Configuration lives in `laser.toml`; `soundcard-test.toml` is set up for driving the
galvo from a PC sound card (wiring notes inside).

Test patterns: `square circle star dots spin xline yline hold`.
Live commands: `pattern <name>`, `blank`, `scale <s> [<sy>]`, `offset <x> <y>`,
`flip x|y`, `swap`, `cal` (prints `[calibration]` TOML), `status`, `quit`.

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
| `source` | `Source` trait + implementations. Produces `Drawing`s; no timing/hardware |
| `optimizer` | Resample to max step, blanked eased travel, start/end/corner dwell |
| `frame` | `LaserPoint`, `Frame` — one entry per DAC sample |
| `output` | Real-time thread: never stops scanning, blanked transition between frames, parks beam on exit |
| `laser` | Intensity → drive: `ttl` (on/off) or `analog` (dimmable, with lasing threshold) |
| `calibration` | Content space → scan field: swap, flip, scale, offset (live-adjustable) |
| `dac` | `Dac` trait, quantization, `Pacer` (software scan clock), backends: `sim`, `audio` (ALSA) |
| `control` | `Command` + input adapters; all inputs funnel into one channel |
| `engine` | Applies commands, renders active source, submits frames |
| `config` | `laser.toml` |
| `preview` | Frame → SVG for tuning without hardware |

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
3. **SVG source**: `usvg` parse → flatten curves to polylines → fit to [-1, 1]; nearest-neighbour path ordering in the optimizer.
4. **Text marquee source**: single-stroke (Hershey) font, scrolling window, `finished()` after one pass.
5. **Playlist**: alternates sources, advancing on `finished()` or a timeout.
6. **Web input**: `axum` HTTP endpoint producing the same `Command`s; JSON form of `Command`.
7. **Pi deployment**: cross-compile `aarch64-unknown-linux-gnu`, systemd unit, RT priority / CPU isolation for the output thread.

## Safety

Software can't guarantee the beam moves. The laser enable must be gated by a hardware
scan-fail interlock (or at least a watchdog the output thread has to keep feeding).
