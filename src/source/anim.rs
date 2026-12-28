//! Animated scenes for the conference wall. Each redraws every engine tick from the time
//! since it started, and stays well under ~800 points so it doesn't flicker at 20K pps:
//! few strokes (each costs dwell and blanking), short ink.
//!
//! # Adding an animation
//!
//! An animation is a function from time to line drawings: the same approach as a
//! `draw()` loop in Processing or p5.js, or a frame of an ILDA file built on the fly. No
//! file format or framework of its own; it's plain code against two types from
//! `crate::geom`:
//!
//! - `Vec2`: a point. The field is −1..1 on both axes, centre (0, 0), **+y up**. Keep
//!   everything inside it (the tests check), ideally within ±0.95.
//! - `Polyline`: one stroke the beam draws lit, `Polyline::open(points)` or
//!   `Polyline::closed(points)` (back to its start). Moving between strokes is done dark,
//!   automatically. A `Vec<Polyline>` is one frame.
//!
//! ## 1. Write the scene
//!
//! For most animations, a plain function of the seconds since it came on air:
//!
//! ```rust,ignore
//! /// A dot orbiting a ring.
//! fn orbit(t: f32) -> Vec<Polyline> {
//!     let ring = arc(v(0.0, 0.0), 0.6, 0.0, 360.0);
//!     let a = t * 1.5; // radians a second
//!     let dot = v(a.cos(), a.sin()) * 0.6;
//!     vec![ring, line(dot - v(0.02, 0.0), dot + v(0.02, 0.0))]
//! }
//! ```
//!
//! Helpers in this file: `v(x, y)`; `line(a, b)`; `arc(centre, r, from_deg, to_deg)`
//! (degrees counterclockwise from +x; 0..360 is a full circle); `label(text, at, height)`
//! for text in the show's font, centred on `at`, capitals `height` tall; `rand01(seed)`
//! for a number in 0..1. `Vec2` has `+`, `-`, `* f32`, `lerp`, `rotate(radians)`, `dist`.
//!
//! **Randomness must come from the clock**, never a real random source: seed `rand01`
//! from whole time steps, e.g. `rand01((t * 4.0) as u64)` for a new value four times a
//! second. Then the web preview, the scope and the laser all show the same thing.
//!
//! An animation that has to remember things between frames (a game, a simulation) is a
//! struct implementing `Source` instead: see `Pong`, which steps its simulation in fixed
//! steps so it plays the same at any frame rate.
//!
//! ## 2. Register it
//!
//! Add its name to `NAMES` and a line to `build`:
//!
//! ```rust,ignore
//! "orbit" => Box::new(Scene { name: "orbit", draw: orbit }),
//! ```
//!
//! Optionally give it a one-line description in `ANIMATION_NOTES` in `src/web/app.js`,
//! shown in the item editor. Nothing else is needed: the panel lists every name in `NAMES`.
//!
//! ## 3. Keep it within the scan budget
//!
//! The mirrors trace every frame point by point, 20,000 points a second. A frame of 800
//! points redraws 25 times a second, the slowest that doesn't flicker; fewer is better.
//! What costs points, with the default `[optimizer]` settings:
//!
//! - lit lines: one point every 0.02, so a line across the whole field (2.0) is 100;
//! - each stroke: 4 points of pause at its ends, plus a dark move to the next one (3
//!   points of pause at each end of the move, and a point every 0.08 in between);
//! - each corner sharper than 35°: 3 points of pause. Curves drawn with vertices that
//!   turn less than that cost nothing extra (`arc` does this).
//!
//! So: few strokes, joined where you can; curves smooth; nothing drawn that can't be
//! seen. Ten strokes of half the field's width, close together, is about 600 points.
//!
//! ## 4. Try it
//!
//! ```text
//! cargo run --release -- preview --out p.svg --t 2 anim orbit   # one frame at t = 2 s, as an
//!                                                               # SVG, with its points and Hz
//! cargo test --release                                          # every animation: inside the field,
//!                                                               # moving, at most 800 points a frame
//! cargo run --release -- run anim orbit                         # live on the simulator; watch the
//!                                                               # scope at http://localhost:8080
//! ```
//!
//! Then bump the patch version in `Cargo.toml` and deploy (`scripts/pi-deploy.sh`). It
//! shows up in the panel's animation list, to add to the playlist or a group.
//!
//! ## Without writing code
//!
//! Two standard formats come in through the Media tab instead: an SVG (W3C vector
//! graphics; animate it with the item's effects: trace, beam, glitch, CRT and the rest),
//! or an ILDA file (`.ild`, the laser industry's frame interchange format, made with
//! other laser software; `super::ilda`).

use std::f32::consts::TAU;
use std::time::Duration;

use anyhow::{bail, Result};

use super::Source;
use crate::font::{StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};

/// How smoothed each animation is drawn unless its item says otherwise: the least (in steps
/// of 5 %) that keeps its heaviest frame at 30 Hz, at full size, 20K points a second and 5
/// points a corner. Measured: `animations_are_as_sharp_as_30_hz_allows` checks them, and
/// says when one needs changing.
pub fn smoothing(name: &str) -> f32 {
    match name {
        "tower" | "scope" | "fm" => 0.1,
        "spectrum" | "lightcycles" => 0.2,
        "dancer" => 0.05,
        "static" | "docking" => 0.25,
        "headroom" => 0.35,
        "rickroll" | "ft8" => 0.45,
        "smith" => 0.5,
        _ => 0.0,
    }
}

pub const NAMES: &[&str] =
    &["tower", "rain", "pong", "static", "snow", "scanlines", "lissajous", "spectrum", "docking", "dancer", "headroom", "lightcycles", "rickroll", "smith", "scope", "sine", "am", "fm", "bpsk", "two-tone", "keying", "fsk", "ft8"];

pub fn build(name: &str) -> Result<Box<dyn Source>> {
    Ok(match name {
        "tower" => Box::new(Scene { name: "tower", draw: tower }),
        "rain" => Box::new(Scene { name: "rain", draw: rain }),
        "pong" => Box::new(Pong::new()),
        "static" => Box::new(Scene { name: "static", draw: tv_static }),
        "snow" => Box::new(Scene { name: "snow", draw: snow }),
        "scanlines" => Box::new(Scene { name: "scanlines", draw: scanlines }),
        "lissajous" => Box::new(Scene { name: "lissajous", draw: lissajous }),
        "spectrum" => Box::new(Scene { name: "spectrum", draw: spectrum }),
        "docking" => Box::new(Scene { name: "docking", draw: docking }),
        "dancer" => Box::new(Scene { name: "dancer", draw: dancer }),
        "headroom" => Box::new(Scene { name: "headroom", draw: headroom }),
        "lightcycles" => Box::new(Scene { name: "lightcycles", draw: lightcycles }),
        "rickroll" => Box::new(Scene { name: "rickroll", draw: rickroll }),
        "smith" => Box::new(Scene { name: "smith", draw: smith }),
        "scope" => Box::new(Scene { name: "scope", draw: scope }),
        "sine" => Box::new(Scene { name: "sine", draw: wave_sine }),
        "am" => Box::new(Scene { name: "am", draw: wave_am }),
        "fm" => Box::new(Scene { name: "fm", draw: wave_fm }),
        "bpsk" => Box::new(Scene { name: "bpsk", draw: wave_bpsk }),
        "two-tone" => Box::new(Scene { name: "two-tone", draw: wave_two_tone }),
        "keying" => Box::new(Scene { name: "keying", draw: wave_keying }),
        "fsk" => Box::new(Scene { name: "fsk", draw: wave_fsk }),
        "ft8" => Box::new(Scene { name: "ft8", draw: ft8 }),
        _ => bail!("unknown animation {name:?} (expected one of {})", NAMES.join(", ")),
    })
}

/// A stateless scene: a pure function of time.
struct Scene {
    name: &'static str,
    draw: fn(f32) -> Vec<Polyline>,
}

impl Source for Scene {
    fn name(&self) -> String {
        format!("animation:{}", self.name)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        Drawing { paths: (self.draw)(t.as_secs_f32()) }
    }
}

// ---------- helpers ----------

fn v(x: f32, y: f32) -> Vec2 {
    Vec2::new(x, y)
}

fn line(a: Vec2, b: Vec2) -> Polyline {
    Polyline::open(vec![a, b])
}

/// Deterministic pseudo-random (splitmix64): the same inputs give the same "random"
/// picture, so a frame redrawn within the same time step doesn't change.
fn hash(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Uniform in [0, 1) from a seed.
pub(crate) fn rand01(seed: u64) -> f32 {
    (hash(seed) >> 40) as f32 / (1u64 << 24) as f32
}

/// Text centred on `at`, caps `height` tall, in the default font.
pub(crate) fn label(text: &str, at: Vec2, height: f32) -> Vec<Polyline> {
    label_in(StrokeFont::text(), text, at, height)
}

/// Text centred on `at`, caps `height` tall.
pub(crate) fn label_in(font: &StrokeFont, text: &str, at: Vec2, height: f32) -> Vec<Polyline> {
    let (strokes, width) = font.layout(text);
    let k = height / CAP_HEIGHT;
    strokes
        .into_iter()
        .map(|mut s| {
            for p in &mut s.points {
                *p = v(at.x + (p.x - width / 2.0) * k, at.y + (p.y - CAP_HEIGHT / 2.0) * k);
            }
            s
        })
        .collect()
}

fn arc(centre: Vec2, r: f32, from_deg: f32, to_deg: f32) -> Polyline {
    let steps = ((to_deg - from_deg).abs() / 8.0).ceil().max(2.0) as usize;
    Polyline::open(
        (0..=steps)
            .map(|i| {
                let a = (from_deg + (to_deg - from_deg) * i as f32 / steps as f32).to_radians();
                centre + v(a.cos(), a.sin()) * r
            })
            .collect(),
    )
}

// ---------- tower ----------

/// A lattice radio tower with concentric waves rippling out from the top.
fn tower(t: f32) -> Vec<Polyline> {
    const BASE: f32 = -0.95;
    const TOP: f32 = -0.1;
    const HALF: f32 = 0.2;
    let half_at = |y: f32| HALF * (TOP - y) / (TOP - BASE);
    let mut out = vec![
        // Legs as one stroke: up the left, down the right.
        Polyline::open(vec![v(-HALF, BASE), v(0.0, TOP), v(HALF, BASE)]),
        // Mast with a short cross-arm.
        line(v(0.0, TOP), v(0.0, 0.05)),
        line(v(-0.05, -0.02), v(0.05, -0.02)),
    ];
    // Cross bracing: a zigzag between the legs.
    let levels = 5;
    out.push(Polyline::open(
        (0..=levels)
            .map(|k| {
                let y = BASE + (TOP - BASE) * 0.85 * k as f32 / levels as f32;
                let side = if k % 2 == 0 { -1.0 } else { 1.0 };
                v(side * half_at(y), y)
            })
            .collect(),
    ));
    // Three waves on each side, expanding and restarting.
    let centre = v(0.0, 0.05);
    for i in 0..3 {
        let phase = (t * 0.35 + i as f32 / 3.0).fract();
        let r = 0.12 + phase * 0.8;
        out.push(arc(centre, r, -35.0, 55.0));
        out.push(arc(centre, r, 125.0, 215.0));
    }
    out
}

// ---------- digital rain ----------

const RAIN_GLYPHS: &[u8] = b"0123456789ABCDEF<>/=+*";

/// Columns of falling glyphs: a changing hex glyph at each head, a dashed trail above.
fn rain(t: f32) -> Vec<Polyline> {
    const COLUMNS: u64 = 7;
    let mut out = Vec::new();
    for c in 0..COLUMNS {
        let x = -0.84 + c as f32 * 0.28 + (rand01(c * 31 + 7) - 0.5) * 0.08;
        let speed = 0.45 + rand01(c * 17 + 3) * 0.5;
        let fall = 2.7;
        let head = 1.15 - (t * speed + rand01(c * 13 + 1) * fall) % fall;
        // Glyph flickers through characters a few times a second.
        let tick = (t * 6.0) as u64;
        let ch = RAIN_GLYPHS[(hash(c * 1000 + tick) % RAIN_GLYPHS.len() as u64) as usize] as char;
        if head.abs() < 0.93 {
            out.extend(label(&ch.to_string(), v(x, head), 0.1));
        }
        for k in 0..2 {
            let top = head + 0.12 + 0.2 * k as f32 + 0.12;
            let bottom = head + 0.12 + 0.2 * k as f32;
            let (bottom, top) = (bottom.max(-0.95), top.min(0.95));
            if top > bottom + 0.01 {
                out.push(line(v(x, bottom), v(x, top)));
            }
        }
    }
    out
}

// ---------- static ----------

/// A little TV with rabbit ears, full of snow.
fn tv_static(t: f32) -> Vec<Polyline> {
    const W: f32 = 0.75;
    const H: f32 = 0.55;
    let mut out = vec![
        Polyline::closed(vec![v(-W, -H), v(W, -H), v(W, H), v(-W, H)]),
        Polyline::open(vec![v(-0.28, 0.9), v(0.0, H), v(0.28, 0.9)]),
    ];
    specks(t, W - 0.08, H - 0.06, 20, &mut out);
    out
}

/// Static over the whole field, no TV.
fn snow(t: f32) -> Vec<Polyline> {
    let mut out = Vec::new();
    specks(t, 0.92, 0.92, 32, &mut out);
    out
}

/// `count` short horizontal specks of snow within ±w, ±h, new ones 24 times a second.
fn specks(t: f32, w: f32, h: f32, count: u64, out: &mut Vec<Polyline>) {
    let frame = (t * 24.0) as u64;
    for k in 0..count {
        let seed = frame * 64 + k;
        let x = (rand01(seed * 3) * 2.0 - 1.0) * w;
        let y = (rand01(seed * 3 + 1) * 2.0 - 1.0) * h;
        let len = 0.015 + rand01(seed * 3 + 2) * 0.05;
        out.push(line(v(x, y), v((x + len).min(w + 0.05), y)));
    }
}

// ---------- scanlines ----------

/// Rolling CRT scanlines; now and then one tears sideways.
fn scanlines(t: f32) -> Vec<Polyline> {
    const LINES: usize = 4;
    const X: f32 = 0.9;
    let window = (t * 1.5) as u64;
    let glitching = rand01(window * 7) < 0.4;
    let torn = (hash(window) % LINES as u64) as usize;
    let mut out = Vec::new();
    for k in 0..LINES {
        let y = 0.9 - ((t * 0.22 + k as f32 / LINES as f32).fract()) * 1.8;
        if glitching && k == torn {
            // Tear: the middle of the line jumps up a little and slides sideways.
            let a = -0.5 + rand01(window * 11) * 0.4;
            let b = a + 0.35 + rand01(window * 13) * 0.4;
            let dx = (rand01(window * 17) - 0.5) * 0.3;
            out.push(line(v(-X, y), v(a, y)));
            out.push(line(v(a + dx, y + 0.06), v((b + dx).min(X), y + 0.06)));
            out.push(line(v(b, y), v(X, y)));
        } else {
            out.push(line(v(-X, y), v(X, y)));
        }
    }
    out
}

// ---------- lissajous ----------

/// The 3:2 oscilloscope figure, its phase drifting so it seems to turn in 3D.
///
/// The sliding phase is what makes it turn: it's the flat view of a curve wound round a
/// spinning cylinder. The curve itself never breaks, but the view of it does: four times
/// a turn the beam's sideways motion stops, and if its up-and-down motion stops in the
/// same instant the figure has a cusp there, drawn as a stall and a reversal. Tilting the
/// cylinder towards the viewer (some of its depth showing as height) leaves 3*TILT of
/// vertical motion where the sideways motion dies, against 2*(SIZE - TILT) from the
/// figure itself, so the two cancel somewhere unless the tilt carries the larger term.
/// Hence the tilt has to be a good fraction of the size, not merely a hint of one.
fn lissajous(t: f32) -> Vec<Polyline> {
    vec![Polyline::closed(lissajous_points(t * LISSAJOUS_TURN))]
}

const LISSAJOUS_SAMPLES: usize = 160;
/// Phase speed, radians a second: a full turn every 10.5 s.
const LISSAJOUS_TURN: f32 = 0.6;
const LISSAJOUS_SIZE: f32 = 0.75;
/// How much of the cylinder's depth shows as height. Above two fifths of the size the beam
/// never stalls; 0.4 of 0.75 also keeps every turn under the optimizer's corner angle.
const LISSAJOUS_TILT: f32 = 0.4;

fn lissajous_points(phase: f32) -> Vec<Vec2> {
    (0..LISSAJOUS_SAMPLES)
        .map(|i| {
            let th = TAU * i as f32 / LISSAJOUS_SAMPLES as f32;
            let a = 3.0 * th + phase;
            v(LISSAJOUS_SIZE * a.sin(), (LISSAJOUS_SIZE - LISSAJOUS_TILT) * (2.0 * th).sin() + LISSAJOUS_TILT * a.cos())
        })
        .collect()
}

// ---------- spectrum analyzer ----------

/// Spectrum analyzer: noise floor, two steady carriers and one frequency hopper.
fn spectrum(t: f32) -> Vec<Polyline> {
    const LEFT: f32 = -0.88;
    const RIGHT: f32 = 0.88;
    const FLOOR: f32 = -0.6;
    // Each zigzag in the noise is a corner the optimizer pauses at: keep samples modest.
    const SAMPLES: usize = 60;
    let frame = (t * 15.0) as u64;
    // The hopper jumps to a new channel every 0.4 s.
    let hop = (t / 0.4) as u64;
    let hop_x = LEFT + 0.15 + rand01(hop * 5 + 99) * (RIGHT - LEFT - 0.3);
    let peaks = [(-0.45, 0.95, 0.035), (0.35, 0.6, 0.05), (hop_x, 0.75, 0.03)];
    let trace = (0..SAMPLES)
        .map(|i| {
            let x = LEFT + (RIGHT - LEFT) * i as f32 / (SAMPLES - 1) as f32;
            let noise = (rand01(frame * 1000 + i as u64) - 0.5) * 0.06;
            let signal: f32 =
                peaks.iter().map(|&(at, height, width)| height * (-((x - at) / width).powi(2)).exp()).sum();
            // Clipped at the top of the screen, as a real analyzer is.
            v(x, (FLOOR + 0.04 + noise + signal).min(0.9))
        })
        .collect();
    vec![
        // Axes: left edge and baseline, one stroke.
        Polyline::open(vec![v(LEFT - 0.04, 0.6), v(LEFT - 0.04, FLOOR - 0.06), v(RIGHT + 0.04, FLOOR - 0.06)]),
        Polyline::open(trace),
    ]
}

// ---------- docking ----------

/// A point in 3D: x right, y up, z away from the viewer.
#[derive(Clone, Copy, Debug)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    fn mul(self, k: f32) -> V3 {
        v3(self.x * k, self.y * k, self.z * k)
    }
    fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    fn rot_x(self, a: f32) -> V3 {
        let (s, c) = a.sin_cos();
        v3(self.x, self.y * c - self.z * s, self.y * s + self.z * c)
    }
    fn rot_y(self, a: f32) -> V3 {
        let (s, c) = a.sin_cos();
        v3(self.x * c + self.z * s, self.y, -self.x * s + self.z * c)
    }
    fn rot_z(self, a: f32) -> V3 {
        let (s, c) = a.sin_cos();
        v3(self.x * c - self.y * s, self.x * s + self.y * c, self.z)
    }
}

/// A closed wireframe solid. Faces list vertex indices around each face; edges come from
/// the faces. `details` are extra outlines drawn on a face (docking slot, engine vents).
struct Mesh {
    verts: &'static [V3],
    faces: &'static [&'static [usize]],
    details: &'static [(usize, &'static [V3])],
}

/// The Coriolis station: a cuboctahedron, docking slot on the -z square face.
const CORIOLIS: Mesh = Mesh {
    verts: &[
        v3(1.0, 1.0, 0.0),
        v3(1.0, -1.0, 0.0),
        v3(-1.0, 1.0, 0.0),
        v3(-1.0, -1.0, 0.0),
        v3(1.0, 0.0, 1.0),
        v3(1.0, 0.0, -1.0),
        v3(-1.0, 0.0, 1.0),
        v3(-1.0, 0.0, -1.0),
        v3(0.0, 1.0, 1.0),
        v3(0.0, 1.0, -1.0),
        v3(0.0, -1.0, 1.0),
        v3(0.0, -1.0, -1.0),
    ],
    faces: &[
        &[0, 4, 1, 5],
        &[2, 6, 3, 7],
        &[0, 8, 2, 9],
        &[1, 10, 3, 11],
        &[4, 8, 6, 10],
        &[5, 9, 7, 11], // docking face
        &[0, 4, 8],
        &[0, 5, 9],
        &[1, 4, 10],
        &[1, 5, 11],
        &[2, 6, 8],
        &[2, 7, 9],
        &[3, 6, 10],
        &[3, 7, 11],
    ],
    details: &[(5, &[v3(-0.32, -0.09, -1.0), v3(0.32, -0.09, -1.0), v3(0.32, 0.09, -1.0), v3(-0.32, 0.09, -1.0)])],
};

/// A Cobra Mk III-style trader: wide flat wedge, dorsal ridge, swept wingtips, nose at +z.
/// (An original model of the silhouette, not the game's ship data.)
const COBRA: Mesh = Mesh {
    verts: &[
        v3(-0.25, 0.0, 0.6),   // 0 nose, left
        v3(0.25, 0.0, 0.6),    // 1 nose, right
        v3(0.0, 0.18, 0.15),   // 2 ridge, front
        v3(-1.0, -0.02, -0.1), // 3 wingtip, left
        v3(1.0, -0.02, -0.1),  // 4 wingtip, right
        v3(-0.65, 0.12, -0.35), // 5 rear, upper left
        v3(0.65, 0.12, -0.35), // 6 rear, upper right
        v3(0.0, 0.18, -0.35),  // 7 rear, ridge
        v3(-0.3, -0.16, -0.35), // 8 rear, lower left
        v3(0.3, -0.16, -0.35), // 9 rear, lower right
        v3(-0.95, -0.04, -0.35), // 10 rear, outer left
        v3(0.95, -0.04, -0.35), // 11 rear, outer right
    ],
    faces: &[
        &[0, 1, 2],
        &[0, 2, 7, 5],
        &[1, 6, 7, 2],
        &[0, 5, 3],
        &[1, 4, 6],
        &[10, 5, 7, 6, 11, 9, 8], // rear
        &[3, 5, 10],
        &[4, 11, 6],
        &[0, 8, 9, 1],
        &[0, 3, 10, 8],
        &[1, 9, 11, 4],
    ],
    details: &[
        (5, &[v3(-0.32, -0.07, -0.35), v3(-0.1, -0.07, -0.35), v3(-0.1, 0.06, -0.35), v3(-0.32, 0.06, -0.35)]),
        (5, &[v3(0.1, -0.07, -0.35), v3(0.32, -0.07, -0.35), v3(0.32, 0.06, -0.35), v3(0.1, 0.06, -0.35)]),
    ],
};

/// Perspective: focal length (field units at distance 1), and the near clip distance.
const FOCAL: f32 = 1.6;
const NEAR: f32 = 0.6;

fn project(p: V3) -> Option<Vec2> {
    let s = v(FOCAL * p.x / p.z, FOCAL * p.y / p.z);
    (p.z > NEAR && s.x.abs() <= 0.98 && s.y.abs() <= 0.98).then_some(s)
}

/// Screen-space edges of a mesh placed by `place`, with hidden lines removed: an edge is
/// drawn when either face it borders faces the camera (at the origin).
fn wireframe(mesh: &Mesh, place: impl Fn(V3) -> V3, out: &mut Vec<(Vec2, Vec2)>) {
    let world: Vec<V3> = mesh.verts.iter().map(|&p| place(p)).collect();
    let centroid = world.iter().fold(v3(0.0, 0.0, 0.0), |a, &p| a.add(p)).mul(1.0 / world.len() as f32);
    let facing: Vec<bool> = mesh
        .faces
        .iter()
        .map(|f| {
            let pts: Vec<V3> = f.iter().map(|&i| world[i]).collect();
            let centre = pts.iter().fold(v3(0.0, 0.0, 0.0), |a, &p| a.add(p)).mul(1.0 / pts.len() as f32);
            // Newell's normal, turned to point out of the solid.
            let mut n = v3(0.0, 0.0, 0.0);
            for (k, a) in pts.iter().enumerate() {
                let b = pts[(k + 1) % pts.len()];
                n = n.add(v3((a.y - b.y) * (a.z + b.z), (a.z - b.z) * (a.x + b.x), (a.x - b.x) * (a.y + b.y)));
            }
            if n.dot(centre.sub(centroid)) < 0.0 {
                n = n.mul(-1.0);
            }
            n.dot(centre.mul(-1.0)) > 0.0
        })
        .collect();
    let mut drawn = std::collections::HashSet::new();
    let edge = |a: V3, b: V3, out: &mut Vec<(Vec2, Vec2)>| {
        if let (Some(pa), Some(pb)) = (project(a), project(b)) {
            out.push((pa, pb));
        }
    };
    for (f, face) in mesh.faces.iter().enumerate() {
        if !facing[f] {
            continue;
        }
        for k in 0..face.len() {
            let (i, j) = (face[k], face[(k + 1) % face.len()]);
            if drawn.insert((i.min(j), i.max(j))) {
                edge(world[i], world[j], out);
            }
        }
    }
    for &(f, outline) in mesh.details {
        if facing[f] {
            for k in 0..outline.len() {
                edge(place(outline[k]), place(outline[(k + 1) % outline.len()]), out);
            }
        }
    }
}

/// Joins edges that share endpoints into as few strokes as possible: each stroke costs
/// dwell and a blanked jump, a corner within one costs much less.
fn chain(edges: Vec<(Vec2, Vec2)>) -> Vec<Polyline> {
    let key = |p: Vec2| (p.x.to_bits(), p.y.to_bits());
    let mut at: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
    for (i, (a, b)) in edges.iter().enumerate() {
        at.entry(key(*a)).or_default().push(i);
        at.entry(key(*b)).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    // Start at odd-degree vertices first: that's where open chains have to end.
    let mut starts: Vec<usize> = (0..edges.len()).collect();
    starts.sort_by_key(|&i| at[&key(edges[i].0)].len() % 2 == 0);
    let mut out = Vec::new();
    for first in starts {
        if used[first] {
            continue;
        }
        used[first] = true;
        let (a, b) = edges[first];
        let mut pts = vec![a, b];
        let mut here = b;
        while let Some(&next) = at[&key(here)].iter().find(|&&i| !used[i]) {
            used[next] = true;
            let (p, q) = edges[next];
            here = if key(p) == key(here) { q } else { p };
            pts.push(here);
        }
        out.push(Polyline::open(pts));
    }
    out
}

/// A Cobra flies in, matches the station's spin and slips into the docking slot; then the
/// station turns alone for a while and the next ship comes in.
fn docking(t: f32) -> Vec<Polyline> {
    const PERIOD: f32 = 15.0;
    const APPROACH: f32 = 11.5;
    const STATION: f32 = 1.25;
    /// Ship size at the start of the approach, and the share of it left at the slot: it
    /// shrinks steadily on top of perspective, so it seems to rush in, and arrives with a
    /// wingspan (0.2) well inside the 0.8-wide docking slot.
    const SHIP: f32 = 0.5;
    const SHIP_AT_SLOT: f32 = 0.2;
    let spin = t * 0.35;
    // Slot turned a little up and right: 3D enough to read, axis close enough to the
    // camera that a ship flying down it stays on screen.
    let tilt = |p: V3| p.rot_x(0.15).rot_y(-0.22);
    let centre = v3(0.0, 0.0, 6.0);
    let mut edges = Vec::new();
    wireframe(&CORIOLIS, |p| centre.add(tilt(p.mul(STATION).rot_z(spin))), &mut edges);

    let u = t % PERIOD;
    if u < APPROACH {
        // From near the camera down the docking axis, slowing all the way in; drifting
        // up onto the axis from below (so we look down on its back) and banking to match
        // the station's spin. It reaches the slot just as the approach ends.
        let s = 1.0 - (1.0 - u / APPROACH).powi(2);
        let axis = tilt(v3(0.0, 0.0, -1.0));
        let distance = 4.3 + (1.1 - 4.3) * s;
        // Past the slot (the docking face is STATION from the centre) it's inside.
        if distance > STATION * 0.97 {
            let drift = v3(-0.35, -1.15, 0.0).mul((1.0 - s).powi(2));
            let at = centre.add(axis.mul(distance)).add(drift);
            let roll = spin + (1.0 - s) * 0.45;
            let size = SHIP * (1.0 + (SHIP_AT_SLOT - 1.0) * s);
            wireframe(&COBRA, |p| at.add(tilt(p.mul(size).rot_z(roll))), &mut edges);
        }
    }
    chain(edges)
}

// ---------- spinning dancer ----------

/// A body part: a rounded segment between two joints (x right, y up, z toward the viewer).
struct Limb {
    a: V3,
    b: V3,
    r: f32,
}

const fn limb(a: V3, b: V3, r: f32) -> Limb {
    Limb { a, b, r }
}

/// On tiptoe on one leg, the other bent with the foot back, arms out: the pose of the
/// spinning dancer illusion. She turns about the standing leg.
const DANCER: [Limb; 17] = [
    // standing leg, on tiptoe
    limb(v3(0.03, -0.93, 0.03), v3(0.03, -0.8, 0.0), 0.028),
    limb(v3(0.03, -0.8, 0.0), v3(0.02, -0.42, 0.0), 0.045),
    limb(v3(0.02, -0.42, 0.0), v3(0.06, -0.02, 0.0), 0.068),
    // raised leg: knee forward, foot back
    limb(v3(-0.08, -0.02, 0.0), v3(-0.16, -0.26, 0.26), 0.07),
    limb(v3(-0.16, -0.26, 0.26), v3(-0.36, -0.5, -0.02), 0.046),
    limb(v3(-0.36, -0.5, -0.02), v3(-0.47, -0.56, -0.08), 0.028),
    // hips, waist, chest
    limb(v3(-0.07, 0.02, 0.0), v3(0.07, 0.02, 0.0), 0.12),
    limb(v3(0.0, 0.06, 0.0), v3(0.0, 0.26, 0.0), 0.095),
    limb(v3(-0.05, 0.36, 0.01), v3(0.05, 0.36, 0.01), 0.11),
    limb(v3(-0.13, 0.52, 0.0), v3(0.13, 0.52, 0.0), 0.06),
    // neck and head
    limb(v3(0.0, 0.52, 0.0), v3(0.0, 0.66, 0.01), 0.04),
    limb(v3(0.0, 0.74, 0.01), v3(0.0, 0.82, 0.0), 0.085),
    // arms: one out and down to the side, one bent low
    limb(v3(0.15, 0.53, 0.0), v3(0.33, 0.33, 0.06), 0.04),
    limb(v3(0.33, 0.33, 0.06), v3(0.52, 0.2, 0.12), 0.031),
    limb(v3(-0.15, 0.53, 0.0), v3(-0.27, 0.3, -0.06), 0.04),
    limb(v3(-0.27, 0.3, -0.06), v3(-0.33, 0.07, 0.04), 0.031),
    // bust
    limb(v3(-0.05, 0.4, 0.07), v3(0.05, 0.4, 0.07), 0.07),
];

fn seg_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let (ab, ap) = (b - a, p - a);
    let t = ((ap.x * ab.x + ap.y * ab.y) / (ab.x * ab.x + ab.y * ab.y).max(1e-9)).clamp(0.0, 1.0);
    p.dist(a + ab * t)
}

/// The outline of the body seen straight on (no perspective, which would give the turn
/// away) after turning it by `turn` about the vertical axis. Only the outer silhouette:
/// no inner edges, no overlaps, so nothing says which way she's facing.
fn silhouette(body: &[Limb], turn: f32) -> Vec<Polyline> {
    let flat = |p: V3| {
        let q = p.rot_y(turn);
        v(q.x, q.y)
    };
    let parts: Vec<(Vec2, Vec2, f32)> = body.iter().map(|l| (flat(l.a), flat(l.b), l.r)).collect();
    // Inside where any part is within its radius; > 0 inside, < 0 outside.
    let inside = |p: Vec2| parts.iter().map(|&(a, b, r)| r - seg_dist(p, a, b)).fold(f32::MIN, f32::max);
    contours(inside, v(-0.75, -1.0), v(0.75, 1.0), 0.02).into_iter().map(|l| Polyline::closed(simplify_loop(&l, 0.004))).collect()
}

/// Closed outlines where `f` crosses zero, by marching squares over a grid of `cell`-sized
/// squares (the box must leave `f` negative all round its edge).
fn contours(f: impl Fn(Vec2) -> f32, lo: Vec2, hi: Vec2, cell: f32) -> Vec<Vec<Vec2>> {
    let (nx, ny) = (((hi.x - lo.x) / cell) as usize, ((hi.y - lo.y) / cell) as usize);
    let at = |i: usize, j: usize| v(lo.x + i as f32 * cell, lo.y + j as f32 * cell);
    let vals: Vec<f32> = (0..=ny).flat_map(|j| (0..=nx).map(move |i| (i, j))).map(|(i, j)| f(at(i, j))).collect();
    let val = |i: usize, j: usize| vals[j * (nx + 1) + i];
    // Edges: (0, i, j) runs from grid point (i, j) to (i+1, j); (1, i, j) to (i, j+1).
    let cross = |e: (u8, usize, usize)| {
        let (p, q) = if e.0 == 0 { ((e.1, e.2), (e.1 + 1, e.2)) } else { ((e.1, e.2), (e.1, e.2 + 1)) };
        let (vp, vq) = (val(p.0, p.1), val(q.0, q.1));
        at(p.0, p.1).lerp(at(q.0, q.1), vp / (vp - vq))
    };
    let mut segs: Vec<[(u8, usize, usize); 2]> = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let corners = [val(i, j) > 0.0, val(i + 1, j) > 0.0, val(i + 1, j + 1) > 0.0, val(i, j + 1) > 0.0];
            let (bottom, right, top, left) = ((0, i, j), (1, i + 1, j), (0, i, j + 1), (1, i, j));
            let crossed: Vec<_> = [(bottom, 0, 1), (right, 1, 2), (top, 2, 3), (left, 3, 0)]
                .into_iter()
                .filter(|&(_, a, b)| corners[a] != corners[b])
                .map(|(e, _, _)| e)
                .collect();
            match crossed.len() {
                2 => segs.push([crossed[0], crossed[1]]),
                4 => {
                    // Saddle: decide by the centre which diagonal corners connect.
                    let centre = f(v(lo.x + (i as f32 + 0.5) * cell, lo.y + (j as f32 + 0.5) * cell)) > 0.0;
                    if centre == corners[0] {
                        segs.push([bottom, right]);
                        segs.push([top, left]);
                    } else {
                        segs.push([left, bottom]);
                        segs.push([right, top]);
                    }
                }
                _ => {}
            }
        }
    }
    let mut by_edge: std::collections::HashMap<(u8, usize, usize), Vec<usize>> = std::collections::HashMap::new();
    for (k, s) in segs.iter().enumerate() {
        by_edge.entry(s[0]).or_default().push(k);
        by_edge.entry(s[1]).or_default().push(k);
    }
    let mut used = vec![false; segs.len()];
    let mut loops = Vec::new();
    for first in 0..segs.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let start = segs[first][0];
        let mut here = segs[first][1];
        let mut pts = vec![cross(start)];
        while here != start {
            pts.push(cross(here));
            let Some(&next) = by_edge[&here].iter().find(|&&k| !used[k]) else { break };
            used[next] = true;
            here = if segs[next][0] == here { segs[next][1] } else { segs[next][0] };
        }
        if pts.len() > 2 {
            loops.push(pts);
        }
    }
    loops
}

/// Douglas-Peucker on a closed loop: drops points within `tol` of the line through
/// their neighbours, keeping the shape with far fewer vertices.
fn simplify_loop(pts: &[Vec2], tol: f32) -> Vec<Vec2> {
    fn dp(pts: &[Vec2], tol: f32, out: &mut Vec<Vec2>) {
        let (a, b) = (pts[0], pts[pts.len() - 1]);
        let (k, d) = pts[1..pts.len() - 1].iter().enumerate().map(|(k, &p)| (k + 1, seg_dist(p, a, b))).fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m });
        if d > tol {
            dp(&pts[..=k], tol, out);
            out.pop();
            dp(&pts[k..], tol, out);
        } else {
            out.push(a);
            out.push(b);
        }
    }
    if pts.len() < 4 {
        return pts.to_vec();
    }
    // Split the loop at its two most distant-ish points so both halves simplify well.
    let half = pts.len() / 2;
    let mut out = Vec::new();
    dp(&pts[..=half], tol, &mut out);
    out.pop();
    let mut rest = pts[half..].to_vec();
    rest.push(pts[0]);
    dp(&rest, tol, &mut out);
    out.pop();
    out
}

/// The spinning dancer illusion: watch long enough and she seems to switch direction.
fn dancer(t: f32) -> Vec<Polyline> {
    const TURN_SECONDS: f32 = 2.4;
    silhouette(&DANCER, t / TURN_SECONDS * TAU)
}

// ---------- headroom ----------

/// A point on the head: x, y on the face, z out of it (for turning).
const fn p3(x: f32, y: f32, z: f32) -> V3 {
    v3(x, y, z)
}

/// The angular head outline, front view.
const HEAD: [V3; 12] = [
    p3(-0.42, 0.55, 0.0),
    p3(-0.2, 0.69, 0.0),
    p3(0.2, 0.69, 0.0),
    p3(0.42, 0.55, 0.0),
    p3(0.47, 0.3, 0.0),
    p3(0.45, 0.0, 0.0),
    p3(0.35, -0.3, 0.0),
    p3(0.12, -0.48, 0.0),
    p3(-0.12, -0.48, 0.0),
    p3(-0.35, -0.3, 0.0),
    p3(-0.45, 0.0, 0.0),
    p3(-0.47, 0.3, 0.0),
];

/// An 80s computer-generated TV host, in homage (original geometry): angular head, slicked
/// hair, wraparound shades, a grin that talks, a suit collar, a rotating line background,
/// and the famous stutter.
fn headroom(t: f32) -> Vec<Polyline> {
    // Stutter: once every few seconds, a fraction of a second plays over and over with a
    // sideways jitter.
    let window = (t / 2.6) as u64;
    let start = window as f32 * 2.6 + 0.6 + rand01(window * 13 + 5) * 1.2;
    let stuttering = t >= start && t < start + 0.5;
    let tt = if stuttering { start + (t - start) % 0.12 } else { t };
    let jitter = if stuttering { if (t * 25.0) as u64 % 2 == 0 { 0.035 } else { -0.035 } } else { 0.0 };

    let yaw = 0.32 * (tt * 0.9).sin() + 0.1 * (tt * 2.3).sin();
    let nod = 0.05 * (tt * 1.7).sin();
    let roll = 0.07 * (tt * 1.1).sin();
    let (centre, size) = (v(jitter, 0.2), 0.85);
    let place = |p: V3| {
        let q = p.rot_y(yaw).rot_x(nod);
        let r = v(q.x, q.y).rotate(roll);
        centre + r * size
    };
    let path = |pts: &[V3]| pts.iter().map(|&p| place(p)).collect::<Vec<_>>();

    // The mouth opens and closes as if talking, in bursts.
    let talk = ((tt * 9.0).sin() * 0.5 + 0.5) * ((tt * 0.7).sin() * 0.5 + 0.5).powi(2);
    let open = 0.08 * talk;

    let outline = path(&HEAD);
    let mut out = vec![
        Polyline::closed(outline.clone()),
        // hairline, swept back
        Polyline::open(path(&[p3(-0.42, 0.42, 0.25), p3(-0.15, 0.5, 0.4), p3(0.15, 0.5, 0.4), p3(0.42, 0.42, 0.25)])),
        Polyline::open(path(&[p3(-0.15, 0.5, 0.4), p3(-0.02, 0.6, 0.2), p3(0.12, 0.64, -0.05)])),
        Polyline::open(path(&[p3(0.15, 0.5, 0.4), p3(0.24, 0.57, 0.2), p3(0.34, 0.56, 0.0)])),
        // shades: two angular lenses and the bridge, as one stroke
        Polyline::open(path(&[
            p3(-0.06, 0.17, 0.46),
            p3(-0.4, 0.2, 0.42),
            p3(-0.37, 0.05, 0.42),
            p3(-0.09, 0.04, 0.46),
            p3(-0.06, 0.17, 0.46),
            p3(0.06, 0.17, 0.46),
            p3(0.4, 0.2, 0.42),
            p3(0.37, 0.05, 0.42),
            p3(0.09, 0.04, 0.46),
            p3(0.06, 0.17, 0.46),
        ])),
        // nose
        Polyline::open(path(&[p3(0.0, 0.08, 0.5), p3(0.03, -0.1, 0.58), p3(-0.06, -0.13, 0.52)])),
        // the grin
        Polyline::open(path(&[p3(-0.2, -0.23, 0.45), p3(0.0, -0.27 - open * 0.3, 0.5), p3(0.2, -0.23, 0.45)])),
    ];
    if open > 0.01 {
        out.push(Polyline::open(path(&[p3(-0.13, -0.26, 0.47), p3(0.0, -0.27 - open, 0.5), p3(0.13, -0.26, 0.47)])));
    }
    // Shoulders and the collar V, as one stroke.
    let collar = path(&[p3(-0.85, -0.8, 0.0), p3(-0.45, -0.6, 0.0), p3(-0.12, -0.66, 0.2), p3(0.0, -0.88, 0.2), p3(0.12, -0.66, 0.2), p3(0.45, -0.6, 0.0), p3(0.85, -0.8, 0.0)]);
    out.push(Polyline::open(collar.iter().map(|p| v(p.x.clamp(-0.97, 0.97), p.y.max(-0.97))).collect()));

    // Background: a line sweeping round behind him, hidden by the head and shoulders.
    let mut body = collar.clone();
    body.extend([v(1.0, -1.0), v(-1.0, -1.0)]);
    let a = t * 0.6;
    let d = v(a.cos(), a.sin());
    out.extend(outside((d * -1.4, d * 1.4), &[&outline, &body]));
    out
}

fn point_in(poly: &[Vec2], p: Vec2) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + n - 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

/// The parts of a line inside the field and outside every polygon.
fn outside((a, b): (Vec2, Vec2), polys: &[&[Vec2]]) -> Vec<Polyline> {
    const STEP: f32 = 0.02;
    let n = (a.dist(b) / STEP).ceil() as usize;
    let mut out = Vec::new();
    let mut run: Vec<Vec2> = Vec::new();
    for k in 0..=n {
        let p = a.lerp(b, k as f32 / n as f32);
        let free = p.x.abs() <= 0.95 && p.y.abs() <= 0.95 && !polys.iter().any(|poly| point_in(poly, p));
        if free {
            run.push(p);
        } else if run.len() > 1 {
            out.push(Polyline::open(std::mem::take(&mut run)));
        } else {
            run.clear();
        }
    }
    if run.len() > 1 {
        out.push(Polyline::open(run));
    }
    // Long straight runs: keep just the ends (the optimizer resamples).
    out.into_iter().map(|p| Polyline::open(vec![p.points[0], *p.points.last().unwrap()])).collect()
}

// ---------- light cycles ----------

/// Arena cells: x from -ARENA_X to ARENA_X, z (away from the viewer) over ARENA_Z.
const ARENA_X: i32 = 3;
const ARENA_Z: (i32, i32) = (1, 12);
/// Cells per second.
const CYCLE_SPEED: f32 = 6.0;
/// A new race this often (at this speed one rider is usually boxed in well before).
const ROUND: f32 = 10.0;
/// Height of the light walls.
const WALL: f32 = 0.35;
/// Cells of wall behind each bike (the oldest fade from view).
const TRAIL: usize = 12;
const DEREZ: f32 = 1.2;

/// Camera high above and behind the arena, off to one side, looking down at its middle.
/// Off-centre so no wall ever runs straight away from the camera (riders keep to whole
/// grid lines; the camera sits between them): such a wall would collapse onto one screen
/// line and the bike would vanish into it.
fn arena_view(p: V3) -> V3 {
    const CAMERA: V3 = v3(-2.5, 4.0, -3.0);
    // Turned to face the arena's middle (0, 0, 6.5), then tipped down to it.
    p.sub(CAMERA).rot_y(-0.257).rot_x(-0.387)
}

/// Draws a 3D line through the camera, split where it leaves the field.
fn line3(pts: &[V3], out: &mut Vec<Polyline>) {
    let mut run: Vec<Vec2> = Vec::new();
    let flush = |run: &mut Vec<Vec2>, out: &mut Vec<Polyline>| {
        if run.len() > 1 {
            out.push(Polyline::open(std::mem::take(run)));
        }
        run.clear();
    };
    for w in pts.windows(2) {
        let steps = (w[0].sub(w[1]).dot(w[0].sub(w[1])).sqrt() / 0.5).ceil().max(1.0) as usize;
        for k in 0..=steps {
            if k == 0 && !run.is_empty() {
                continue;
            }
            let p = w[0].add(w[1].sub(w[0]).mul(k as f32 / steps as f32));
            // Projected, then enlarged and lifted so the arena fills the field.
            let c = arena_view(p);
            let s = (c.z > NEAR).then(|| v(FOCAL * c.x / c.z * 1.1, FOCAL * c.y / c.z * 1.1 + 0.18));
            match s.filter(|s| s.x.abs() <= 0.98 && s.y.abs() <= 0.98) {
                Some(s) => run.push(s),
                None => flush(&mut run, out),
            }
        }
    }
    flush(&mut run, out);
}

struct Rider {
    at: (i32, i32),
    dir: (i32, i32),
    /// Cells where it turned, oldest first, starting with where it set off.
    path: Vec<(i32, i32)>,
    crashed: Option<f32>,
}

/// Light cycles: two riders on a glowing grid, turning at right angles and leaving walls of
/// light, until one has nowhere to go and derezzes. A new race every 16 s.
fn lightcycles(t: f32) -> Vec<Polyline> {
    let round = (t / ROUND) as u64;
    let u = t % ROUND;
    let inside = |c: (i32, i32)| c.0.abs() <= ARENA_X && c.1 >= ARENA_Z.0 && c.1 <= ARENA_Z.1;
    let mut taken = std::collections::HashSet::new();
    let mut riders = [
        Rider { at: (-2, 2), dir: (0, 1), path: vec![(-2, 2)], crashed: None },
        Rider { at: (2, 11), dir: (0, -1), path: vec![(2, 11)], crashed: None },
    ];
    for r in &riders {
        taken.insert(r.at);
    }
    let steps = (u * CYCLE_SPEED) as u64;
    for step in 0..steps {
        for (i, r) in riders.iter_mut().enumerate() {
            if r.crashed.is_some() {
                continue;
            }
            let ahead = |d: (i32, i32)| (r.at.0 + d.0, r.at.1 + d.1);
            let (left, right) = ((-r.dir.1, r.dir.0), (r.dir.1, -r.dir.0));
            let safe = |d: (i32, i32)| inside(ahead(d)) && !taken.contains(&ahead(d));
            let seed = round * 1_000_000 + step * 10 + i as u64;
            let turns: Vec<(i32, i32)> = [left, right].into_iter().filter(|&d| safe(d)).collect();
            let dir = if safe(r.dir) && (rand01(seed) < 0.78 || turns.is_empty()) {
                r.dir
            } else if !turns.is_empty() {
                turns[(rand01(seed + 5) * turns.len() as f32) as usize % turns.len()]
            } else {
                r.crashed = Some(step as f32 / CYCLE_SPEED);
                continue;
            };
            if dir != r.dir {
                r.path.push(r.at);
            }
            r.dir = dir;
            r.at = ahead(dir);
            taken.insert(r.at);
        }
    }

    let mut out = Vec::new();
    // The grid floor: sparse, since every line costs scan time.
    for x in (-ARENA_X..=ARENA_X).step_by(3) {
        line3(&[v3(x as f32, 0.0, ARENA_Z.0 as f32), v3(x as f32, 0.0, ARENA_Z.1 as f32)], &mut out);
    }
    for z in (ARENA_Z.0..=ARENA_Z.1).step_by(5) {
        line3(&[v3(-ARENA_X as f32, 0.0, z as f32), v3(ARENA_X as f32, 0.0, z as f32)], &mut out);
    }
    let frac = u * CYCLE_SPEED - steps as f32;
    for r in &riders {
        let cell = |c: (i32, i32)| v3(c.0 as f32, 0.0, c.1 as f32);
        if let Some(when) = r.crashed {
            // Derez: rays bursting out from where it hit, then gone, wall and all.
            let age = u - when;
            if age < DEREZ {
                let c = cell(r.at).add(v3(0.0, 0.2, 0.0));
                let reach = 0.3 + age * 1.6;
                for k in 0..8 {
                    let a = TAU * k as f32 / 8.0;
                    let d = v3(a.cos(), 0.6 * (a * 2.0).sin(), a.sin());
                    line3(&[c.add(d.mul(reach * 0.6)), c.add(d.mul(reach))], &mut out);
                }
            }
            continue;
        }
        // Wall from the newest TRAIL cells of the path to the bike: its glowing top edge,
        // down to the floor at the bike.
        let next = (r.at.0 + r.dir.0, r.at.1 + r.dir.1);
        let head = if inside(next) && !taken.contains(&next) {
            cell(r.at).add(v3(r.dir.0 as f32, 0.0, r.dir.1 as f32).mul(frac))
        } else {
            cell(r.at)
        };
        let mut base: Vec<V3> = r.path.iter().map(|&c| cell(c)).collect();
        base.push(head);
        trim_back(&mut base, TRAIL as f32);
        let mut wall: Vec<V3> = base.iter().map(|p| p.add(v3(0.0, WALL, 0.0))).collect();
        wall.push(head);
        line3(&wall, &mut out);
        // The bike: an arrowhead with width, so it shows from any angle, even head-on.
        let ahead = v3(r.dir.0 as f32, 0.0, r.dir.1 as f32);
        let side = v3(-ahead.z, 0.0, ahead.x).mul(0.22);
        let back = head.sub(ahead.mul(0.6)).add(v3(0.0, 0.3, 0.0));
        let tip = head.add(v3(0.0, 0.12, 0.0));
        line3(&[tip, back.add(side), back.sub(side), tip], &mut out);
    }
    out
}

/// Shortens a path from its start so it's at most `keep` long.
fn trim_back(pts: &mut Vec<V3>, keep: f32) {
    let mut total = 0.0;
    for i in (1..pts.len()).rev() {
        let seg = pts[i].sub(pts[i - 1]);
        let len = seg.dot(seg).sqrt();
        if total + len >= keep {
            let cut = pts[i].sub(seg.mul((keep - total) / len));
            pts.drain(..i);
            pts.insert(0, cut);
            return;
        }
        total += len;
    }
}

// ---------- rickroll ----------

/// One loop of the dance; everything in it repeats exactly, so it plays seamlessly.
const ROLL: f32 = 5.0;
/// Seconds per beat (a touch quicker than the record, so ten beats fill the loop).
const BEAT: f32 = 0.5;
const SCALE: f32 = 0.9;

fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A limb with width: an outline round the path through its joints, `w` either side, open
/// at the first joint (where it goes into the body).
fn sleeve(pts: &[Vec2], w: f32) -> Polyline {
    let n = pts.len();
    let normal = |i: usize| {
        let d = |a: Vec2, b: Vec2| {
            let e = b - a;
            let l = (e.x * e.x + e.y * e.y).sqrt().max(1e-6);
            v(-e.y / l, e.x / l)
        };
        let k = match i {
            0 => d(pts[0], pts[1]),
            _ if i == n - 1 => d(pts[n - 2], pts[n - 1]),
            _ => d(pts[i - 1], pts[i]) + d(pts[i], pts[i + 1]),
        };
        let l = (k.x * k.x + k.y * k.y).sqrt().max(1e-6);
        k * (w / l)
    };
    let mut out: Vec<Vec2> = (0..n).map(|i| pts[i] + normal(i)).collect();
    out.extend((0..n).rev().map(|i| pts[i] - normal(i)));
    Polyline::open(out)
}

fn ring_at(c: Vec2, rx: f32, ry: f32, n: usize) -> Polyline {
    Polyline::closed((0..n).map(|i| c + v(rx * (TAU * i as f32 / n as f32).cos(), ry * (TAU * i as f32 / n as f32).sin())).collect())
}

/// The face and pompadour as a loop from the chin (head space: origin at the neck). Drawn
/// from the left temple (index 12) so the hairline carries on in the same stroke.
const HEAD_LOOP: [(f32, f32); 15] = [
    (0.0, 0.02),
    (0.075, 0.05),
    (0.1, 0.11),
    (0.105, 0.18),
    (0.105, 0.24),
    (0.125, 0.3),
    (0.12, 0.36),
    (0.07, 0.42),
    (-0.01, 0.46),
    (-0.09, 0.44),
    (-0.125, 0.38),
    (-0.12, 0.3),
    (-0.105, 0.24),
    (-0.105, 0.18),
    (-0.075, 0.05),
];
/// Where the hair meets the forehead, swept up into the quiff.
const HAIRLINE: [(f32, f32); 4] = [(-0.105, 0.25), (-0.02, 0.29), (0.06, 0.285), (0.105, 0.26)];
/// Wayfarers: left lens, bridge, right lens, in one stroke.
const SHADES: [(f32, f32); 9] = [
    (-0.012, 0.2),
    (-0.095, 0.21),
    (-0.08, 0.15),
    (-0.02, 0.155),
    (-0.012, 0.2),
    (0.012, 0.2),
    (0.02, 0.155),
    (0.08, 0.15),
    (0.095, 0.21),
];

/// An 80s pop video homage (original drawing): a crooner with a pompadour, shades and a
/// trench coat sings and dances in front of a stone archway, the side-to-side shuffle then
/// the point at you, with the title along the bottom. One 5 s loop.
fn rickroll(t: f32) -> Vec<Polyline> {
    let u = t % ROLL;
    let b = u / BEAT;
    let swing = (std::f32::consts::PI * b).sin();
    // Knees dip on every beat.
    let dip = 0.5 - 0.5 * (TAU * b).cos();
    // 0 for the shuffle, 1 for the point; eased between the two.
    let point = smoothstep((u - 2.0) / 0.8) - smoothstep((u - 4.2) / 0.8);
    let cx = 0.06 * swing * (1.0 - 0.6 * point);
    let cy = -0.03 * dip;
    let body = |x: f32, y: f32| v(cx + x, cy + y);
    let mut out = Vec::new();

    // The archway behind, its stones, and the ground.
    const GROUND: f32 = -0.72;
    const PILLAR: f32 = -0.05;
    let (spring, r) = (0.15, 0.74);
    let mut arch = vec![v(-r, PILLAR)];
    arch.extend(arc(v(0.0, spring), r, 180.0, 0.0).points);
    arch.push(v(r, PILLAR));
    out.push(Polyline::open(arch));

    // Legs below the coat, stepping side to side, and the shoes.
    for side in [-1.0f32, 1.0] {
        let lift = 0.04 * (-side * swing).max(0.0) * (1.0 - point);
        let foot = v(side * 0.11 + 0.5 * cx, GROUND + lift);
        let knee = v(side * (0.09 + 0.03 * dip) + cx, -0.34 + cy);
        out.push(Polyline::open(vec![knee, foot, foot + v(side * 0.06, 0.0)]));
    }

    // The trench coat in one stroke: padded shoulders, a deep V at the neck, belted at the
    // waist and open below, its hem swinging a little behind the body.
    let flare = -0.03 * (std::f32::consts::PI * b - 0.8).sin();
    let half = |side: f32| {
        let s = |x: f32, y: f32| body(side * x, y);
        [s(0.035, -0.34) + v(flare * 0.5, 0.0), s(0.24, -0.34) + v(flare, 0.0), s(0.2, -0.02), s(0.21, 0.31), s(0.06, 0.36)]
    };
    let mut coat = half(-1.0).to_vec();
    coat.push(body(0.0, 0.12));
    coat.extend(half(1.0).into_iter().rev());
    coat.push(body(0.0, -0.02));
    out.push(Polyline::closed(coat));

    // Arms: the shuffle (fists at the waist swinging together) blending into the point
    // (one arm up and out at you, punching on the beat, the other hand on the hip).
    let pump = (TAU * b).sin().max(0.0);
    for side in [-1.0f32, 1.0] {
        let shoulder = body(side * 0.19, 0.28);
        let shuffle = [body(side * 0.26, 0.06), body(side * 0.07 + 0.1 * swing, 0.0)];
        let pose = if side > 0.0 {
            let elbow = shoulder + v(0.15, 0.02 + 0.02 * pump);
            [elbow, elbow + v(0.13, 0.12 + 0.05 * pump)]
        } else {
            let elbow = shoulder + v(-0.12, -0.15);
            [elbow, body(-0.14, -0.05)]
        };
        // Blended as joint angles and lengths: the upper arm swings round, and the elbow's bend
        // opens or closes (through straight, never folding back on itself).
        let polar = |d: Vec2| (d.y.atan2(d.x), (d.x * d.x + d.y * d.y).sqrt());
        let wrap = |a: f32| (a + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI;
        let joints = |[e, h]: [Vec2; 2]| {
            let ((ua, ul), (fa, fl)) = (polar(e - shoulder), polar(h - e));
            (ua, ul, wrap(fa - ua), fl)
        };
        let ((ua, ul, bend, fl), (ub, ulb, bendb, flb)) = (joints(shuffle), joints(pose));
        let mix = |a: f32, b: f32| a + (b - a) * point;
        let upper = ua + wrap(ub - ua) * point;
        let elbow = shoulder + v(1.0, 0.0).rotate(upper) * mix(ul, ulb);
        let hand = elbow + v(1.0, 0.0).rotate(upper + mix(bend, bendb)) * mix(fl, flb);
        out.push(sleeve(&[shoulder, elbow, hand], 0.04));
    }

    // The head, bobbing to the beat, singing.
    let neck = body(0.0, 0.36);
    let tilt = 0.07 * (std::f32::consts::PI * b + 0.5).sin();
    let head = |p: (f32, f32)| neck + v(p.0, p.1).rotate(tilt);
    out.push(Polyline::open(HEAD_LOOP[12..].iter().chain(&HEAD_LOOP[..=12]).chain(&HAIRLINE).map(|&p| head(p)).collect()));
    out.push(Polyline::open(SHADES.iter().map(|&p| head(p)).collect()));
    let open = (0.5 - 0.5 * (TAU * 4.0 * u / 2.0).cos()) * (0.6 + 0.4 * swing.abs());
    let mouth = ring_at(v(0.0, 0.0), 0.03, 0.004 + 0.022 * open, 12);
    out.push(Polyline::closed(mouth.points.iter().map(|&p| head((p.x, p.y + 0.075))).collect()));
    for p in &mut out {
        for q in &mut p.points {
            *q = *q * SCALE;
        }
    }
    out
}

// ---------- smith chart ----------

/// A complex number, for impedances and reflection coefficients.
#[derive(Clone, Copy, Debug, PartialEq)]
struct C {
    re: f32,
    im: f32,
}

const fn c(re: f32, im: f32) -> C {
    C { re, im }
}

impl C {
    fn add(self, o: C) -> C {
        c(self.re + o.re, self.im + o.im)
    }
    fn sub(self, o: C) -> C {
        c(self.re - o.re, self.im - o.im)
    }
    fn mul(self, o: C) -> C {
        c(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }
    fn div(self, o: C) -> C {
        let d = o.re * o.re + o.im * o.im;
        c((self.re * o.re + self.im * o.im) / d, (self.im * o.re - self.re * o.im) / d)
    }
    fn abs(self) -> f32 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
    fn polar(r: f32, a: f32) -> C {
        c(r * a.cos(), r * a.sin())
    }
}

/// Where the chart sits: its centre (Γ = 0) and radius (|Γ| = 1).
const SMITH_CENTRE: Vec2 = Vec2::new(0.0, 0.0);
const SMITH_R: f32 = 0.54;
/// Reference impedance, ohms.
const Z0: f32 = 50.0;

fn gamma_at(g: C) -> Vec2 {
    SMITH_CENTRE + v(g.re, g.im) * SMITH_R
}

/// Reflection coefficient of an impedance in ohms.
fn gamma(z: C) -> C {
    let z = c(z.re / Z0, z.im / Z0);
    z.sub(c(1.0, 0.0)).div(z.add(c(1.0, 0.0)))
}

/// An antenna as the analyzer sees it: the sweep either side of the centre frequency as a
/// fraction, and its impedance across the sweep (`f` = frequency / centre).
struct Antenna {
    span: f32,
    z: fn(f32) -> C,
}

/// A resonant antenna near resonance: series RLC, `r` ohms at resonance, quality `q`.
fn series_rlc(r: f32, q: f32, f: f32) -> C {
    c(r, r * q * (f - 1.0 / f))
}

const ANTENNAS: [Antenna; 4] = [
    // Half-wave dipole: about 73 ohms at resonance, an arc round the r = 1.46 circle.
    Antenna { span: 0.05, z: |f| series_rlc(73.0, 9.0, f) },
    // Quarter-wave ground plane: about 36 ohms, an arc inside the r = 1 circle.
    Antenna { span: 0.05, z: |f| series_rlc(36.0, 7.0, f) },
    // A 25-ohm yagi brought to 50 through an L-network (series L, shunt C): the trace
    // loops through the middle of the chart, a perfect match at the design frequency.
    Antenna {
        span: 0.06,
        z: |f| {
            let z1 = series_rlc(25.0, 10.0, f).add(c(0.0, 25.0 * f));
            let y = c(1.0, 0.0).div(z1).add(c(0.0, f / Z0));
            c(1.0, 0.0).div(y)
        },
    },
    // An 80 m dipole swept wide through about 30 m of coax: the line turns the trace round
    // the chart as frequency rises, and its loss pulls it in, a spiral towards the middle.
    Antenna {
        span: 0.3,
        z: |f| {
            let g = gamma(series_rlc(60.0, 12.0, f));
            let turns = 1.7 * f;
            let loss = (-0.6 * f.sqrt()).exp();
            let g = g.mul(C::polar(loss, -TAU * turns));
            let one = c(1.0, 0.0);
            let z = one.add(g).div(one.sub(g));
            c(z.re * Z0, z.im * Z0)
        },
    },
];

/// The chart: the edge (|Γ| = 1), the real axis, the r = 1 circle and the ±j1 reactance
/// arcs. Only the main lines: each costs scan time.
fn smith_grid(out: &mut Vec<Polyline>) {
    out.push(arc(SMITH_CENTRE, SMITH_R, 0.0, 360.0));
    out.push(line(gamma_at(c(-1.0, 0.0)), gamma_at(c(1.0, 0.0))));
    out.push(arc(gamma_at(c(0.5, 0.0)), SMITH_R * 0.5, 0.0, 360.0));
    // x = ±1: circles centred on (1, ±1), radius 1, inside the chart from Γ = 1 to ±j.
    out.push(arc(gamma_at(c(1.0, 1.0)), SMITH_R, 180.0, 270.0));
    out.push(arc(gamma_at(c(1.0, -1.0)), SMITH_R, 90.0, 180.0));
}

const SMITH_DRAW: f32 = 3.5;
const SMITH_HOLD: f32 = 1.5;
const SMITH_SAMPLES: usize = 120;

/// A Smith chart, with antennas' impedance sweeps drawing in one after another, as on an
/// antenna analyzer: a marker runs along each, then the SWR circle through its best match
/// shows for a moment. No text: it's there for the look.
fn smith(t: f32) -> Vec<Polyline> {
    let per = SMITH_DRAW + SMITH_HOLD;
    let k = (t / per) as usize % ANTENNAS.len();
    let u = t % per;
    let ant = &ANTENNAS[k];
    let sweep: Vec<C> = (0..=SMITH_SAMPLES)
        .map(|i| gamma((ant.z)(1.0 - ant.span + 2.0 * ant.span * i as f32 / SMITH_SAMPLES as f32)))
        .collect();
    let best = *sweep.iter().min_by(|a, b| a.abs().total_cmp(&b.abs())).unwrap();
    let mut out = Vec::new();
    smith_grid(&mut out);
    let shown = (smoothstep(u / SMITH_DRAW) * SMITH_SAMPLES as f32).round() as usize;
    if shown > 0 {
        out.push(Polyline::open(sweep[..=shown].iter().map(|&g| gamma_at(g)).collect()));
    }
    let marker = |g: C| ring_at(gamma_at(g), 0.025, 0.025, 8);
    if u < SMITH_DRAW {
        out.push(marker(sweep[shown]));
    } else if best.abs() > 0.04 {
        // The SWR circle through the best match: every impedance with that SWR lies on it.
        out.push(arc(SMITH_CENTRE, SMITH_R * best.abs(), 0.0, 360.0));
    } else {
        // A perfect match: the marker sits in the middle.
        out.push(marker(best));
    }
    out
}

// ---------- oscilloscope ----------

/// Half the trace's width and its peak height.
const SCOPE_W: f32 = 0.9;
const SCOPE_A: f32 = 0.4;
const SCOPE_MODE: f32 = 3.0;
/// Plenty a cycle at the fastest carrier; points on straight stretches are dropped after.
const SCOPE_SAMPLES: usize = 240;
/// How fast modulated signals move across the screen, screens a second.
const SCOPE_SCROLL: f32 = 0.25;
/// Every waveform repeats exactly after this many screens (all its frequencies are whole
/// cycles over it, and its symbol patterns repeat), so a trace that's been scrolling for
/// hours wraps round seamlessly instead of losing precision.
const SCOPE_PERIOD: f32 = 100.0;

/// One waveform: y (−1..1) at `q`, a position along the signal in screen widths; the
/// screen shows `q` from `scroll` to `scroll + 1`.
type Wave = fn(f32) -> f32;

/// On/off for symbol `k` of a pseudo-random message sent `per_screen` symbols a screen,
/// repeating every `SCOPE_PERIOD` screens.
fn bit(k: i64, per_screen: i64) -> bool {
    rand01(k.rem_euclid(SCOPE_PERIOD as i64 * per_screen) as u64 ^ 0x5eed) < 0.5
}

/// The waveforms, in the order shown: a clean carrier, then modulations of it.
const WAVES: [Wave; 7] = [
    // Clean: three cycles.
    |q| (TAU * 3.0 * q).sin(),
    // AM, 80 %: the carrier's height follows a slower tone.
    |q| (1.0 + 0.8 * (TAU * 1.2 * q).sin()) / 1.8 * (TAU * 6.0 * q).sin(),
    // FM: the cycles bunch up and spread out as the frequency swings, from 1 to 12 cycles a
    // screen. The swing stays under the carrier's 6.5: past it the phase would run backwards,
    // turning the wave round before it reached full height.
    |q| (TAU * 6.5 * q + 5.5 * (TAU * q).sin()).sin(),
    // BPSK: the carrier flips half a cycle at most symbol boundaries.
    |q| {
        let k = (q * 4.0).floor() as i64;
        // Alternating, with about one symbol in three inverted at random: a flip at most
        // boundaries, so nearly every screen shows one, but not a regular pattern.
        let flipped = (k.rem_euclid(2) == 1) != (rand01(k.rem_euclid(SCOPE_PERIOD as i64 * 4) as u64 ^ 0xb95c) < 0.3);
        (TAU * 4.5 * q + if flipped { std::f32::consts::PI } else { 0.0 }).sin()
    },
    // SSB two-tone test: two close tones beating, the envelope pinching to nothing.
    |q| 0.5 * ((TAU * 5.5 * q).sin() + (TAU * 7.0 * q).sin()),
    // CW: the carrier keyed on and off, with shaped edges (no key clicks).
    |q| {
        let (k, f) = ((q * 6.0).floor() as i64, (q * 6.0).fract());
        let edge = |x: f32| smoothstep(x / 0.15);
        let on = |k| bit(k, 6);
        let env = match (on(k - 1), on(k), on(k + 1)) {
            (_, false, _) => 0.0,
            (before, true, after) => (if before { 1.0 } else { edge(f) }) * (if after { 1.0 } else { edge(1.0 - f) }),
        };
        env * (TAU * 5.5 * q).sin()
    },
    // FSK: two frequencies, switching without a jump in phase. Each symbol holds exactly
    // one cycle of the low tone or two of the high, so every symbol starts at zero phase.
    |q| {
        const SYMBOL: f32 = 1.0 / 3.0;
        let k = (q / SYMBOL).floor() as i64;
        let freq = if bit(k, 3) { 6.0 } else { 3.0 };
        (TAU * freq * (q - k as f32 * SYMBOL)).sin()
    },
];

/// Douglas-Peucker on an open line: drops points within `tol` of the line through their
/// neighbours, so straight stretches cost two points and curves keep their detail.
fn simplify_line(pts: &[Vec2], tol: f32) -> Vec<Vec2> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let (k, d) = pts[1..pts.len() - 1].iter().enumerate().map(|(k, &p)| (k + 1, seg_dist(p, a, b))).fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m });
    if d <= tol {
        return vec![a, b];
    }
    let mut out = simplify_line(&pts[..=k], tol);
    out.pop();
    out.extend(simplify_line(&pts[k..], tol));
    out
}

/// One waveform across the screen, `scroll` screens along the signal.
fn scope_trace(wave: Wave, scroll: f32) -> Vec<Polyline> {
    let step = 1.0 / SCOPE_SAMPLES as f32;
    let trace: Vec<Vec2> = (0..=SCOPE_SAMPLES)
        .map(|i| {
            let mut s = i as f32 * step;
            // A crest between samples moves this one onto it, so fast cycles reach as high as
            // slow ones and the beam turns at the very top.
            if (1..SCOPE_SAMPLES).contains(&i) {
                let (a, b, c) = (wave(scroll + s - step), wave(scroll + s), wave(scroll + s + step));
                let bend = a - 2.0 * b + c;
                if (b - a) * (b - c) > 0.0 && bend.abs() > 1e-6 {
                    s += step * (0.5 * (a - c) / bend).clamp(-0.5, 0.5);
                }
            }
            v(-SCOPE_W + 2.0 * SCOPE_W * s, SCOPE_A * wave(scroll + s))
        })
        .collect();
    vec![Polyline::open(simplify_line(&trace, 0.002))]
}

/// How far along a waveform shown on its own is: the clean carrier drifts slowly, as an
/// untriggered trace does; modulated ones scroll by like a live signal.
fn scope_scroll(k: usize, t: f32) -> f32 {
    (t * if k == 0 { 0.05 } else { SCOPE_SCROLL }) % SCOPE_PERIOD
}

/// An oscilloscope: a clean sine, then the same carrier modulated as AM, FM, BPSK, an SSB
/// two-tone test, keyed CW and FSK, 3 s each, each from the start of its own signal.
fn scope(t: f32) -> Vec<Polyline> {
    let k = (t / SCOPE_MODE) as usize % WAVES.len();
    scope_trace(WAVES[k], scope_scroll(k, t % SCOPE_MODE))
}

/// Each waveform on its own, running on.
fn wave_sine(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[0], scope_scroll(0, t))
}
fn wave_am(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[1], scope_scroll(1, t))
}
fn wave_fm(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[2], scope_scroll(2, t))
}
fn wave_bpsk(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[3], scope_scroll(3, t))
}
fn wave_two_tone(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[4], scope_scroll(4, t))
}
fn wave_keying(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[5], scope_scroll(5, t))
}
fn wave_fsk(t: f32) -> Vec<Polyline> {
    scope_trace(WAVES[6], scope_scroll(6, t))
}

// ---------- ft8 ----------

/// Low-poly coastlines, (longitude, latitude) in degrees, drawn by hand from a rough look
/// at the continents' shapes: just enough to read as the world, cheap to scan. Land that
/// touches is one outline (the Americas at Panama; Africa and Asia at Suez and the Bab el
/// Mandeb, which drops the Red Sea): every separate shape costs a jump and its pauses.
const LANDS: [&[(f32, f32)]; 5] = [
    // The Americas: Alaska round North America to Panama, round South America, then up
    // Central America's Pacific side and the west coast.
    &[
        (-168.0, 66.0), (-156.0, 71.0), (-128.0, 70.0), (-95.0, 72.0), (-82.0, 66.0), (-64.0, 60.0), (-56.0, 52.0),
        (-67.0, 44.0), (-76.0, 38.0), (-81.0, 31.0), (-80.0, 25.0), (-83.0, 29.0), (-97.0, 27.0), (-96.0, 19.0),
        (-87.0, 21.0), (-84.0, 15.0), (-79.0, 9.0), (-62.0, 11.0), (-50.0, 0.0), (-35.0, -6.0), (-40.0, -22.0),
        (-48.0, -28.0), (-58.0, -36.0), (-65.0, -42.0), (-68.0, -55.0), (-74.0, -48.0), (-71.0, -20.0),
        (-81.0, -5.0), (-80.0, 7.0), (-85.0, 10.0), (-105.0, 20.0), (-110.0, 23.0), (-118.0, 34.0),
        (-124.0, 41.0), (-124.0, 48.0), (-134.0, 57.0), (-147.0, 61.0), (-158.0, 57.0), (-165.0, 60.0),
    ],
    // Greenland
    &[(-44.0, 60.0), (-22.0, 70.0), (-18.0, 79.0), (-35.0, 83.0), (-62.0, 81.0), (-56.0, 70.0)],
    // Europe, Asia and Africa: from Portugal north and east round Asia to Arabia, across to
    // the Horn and round Africa, then along the Mediterranean back to Portugal.
    &[
        (-9.0, 37.0), (-9.0, 43.0), (-2.0, 47.0), (4.0, 52.0), (9.0, 57.0), (5.0, 60.0), (15.0, 69.0), (28.0, 71.0),
        (42.0, 67.0), (70.0, 73.0), (100.0, 77.0), (140.0, 72.0), (180.0, 68.0), (180.0, 65.0), (162.0, 58.0),
        (156.0, 51.0), (140.0, 54.0), (130.0, 42.0), (126.0, 35.0), (121.0, 31.0), (110.0, 20.0), (106.0, 9.0),
        (103.0, 1.0), (98.0, 10.0), (92.0, 22.0), (80.0, 13.0), (77.0, 8.0), (72.0, 21.0), (57.0, 25.0),
        (52.0, 16.0), (43.0, 13.0), (51.0, 11.0), (40.0, -5.0), (40.0, -15.0), (32.0, -29.0), (20.0, -35.0),
        (12.0, -18.0), (9.0, 0.0), (-8.0, 5.0), (-17.0, 14.0), (-17.0, 21.0), (-6.0, 35.0), (10.0, 37.0),
        (20.0, 32.0), (32.0, 31.0), (35.0, 36.0), (27.0, 37.0), (22.0, 40.0), (16.0, 38.0), (12.0, 44.0),
        (3.0, 43.0), (0.0, 39.0),
    ],
    // Australia
    &[
        (114.0, -22.0), (115.0, -34.0), (129.0, -32.0), (140.0, -38.0), (150.0, -37.0), (153.0, -27.0),
        (143.0, -11.0), (136.0, -12.0), (130.0, -12.0), (122.0, -17.0),
    ],
    // Britain
    &[(-5.0, 50.0), (1.0, 51.0), (-2.0, 57.0), (-6.0, 58.0), (-5.0, 54.0)],
];

/// Places with plenty of hams, (longitude, latitude), spread round the world so contacts
/// don't keep to the same few paths. Each station is scattered a little about its city.
const STATIONS: [(f32, f32); 46] = [
    // North America
    (-115.1, 36.2), // Las Vegas
    (-78.9, 42.9),  // Buffalo
    (-122.3, 47.6), // Seattle
    (-118.2, 34.1), // Los Angeles
    (-87.6, 41.9),  // Chicago
    (-97.7, 30.3),  // Austin
    (-104.9, 39.7), // Denver
    (-80.2, 25.8),  // Miami
    (-71.1, 42.4),  // Boston
    (-79.4, 43.7),  // Toronto
    (-114.1, 51.0), // Calgary
    (-99.1, 19.4),  // Mexico City
    (-149.9, 61.2), // Anchorage
    (-157.9, 21.3), // Honolulu
    // South America
    (-46.6, -23.5), // São Paulo
    (-58.4, -34.6), // Buenos Aires
    (-70.7, -33.4), // Santiago
    (-77.0, -12.0), // Lima
    (-74.1, 4.7),   // Bogotá
    // Europe
    (-0.1, 51.5),   // London
    (13.4, 52.5),   // Berlin
    (-3.7, 40.4),   // Madrid
    (12.5, 41.9),   // Rome
    (2.4, 48.9),    // Paris
    (18.1, 59.3),   // Stockholm
    (21.0, 52.2),   // Warsaw
    (37.6, 55.8),   // Moscow
    (-21.9, 64.1),  // Reykjavik
    // Africa and the Middle East
    (31.2, 30.0),   // Cairo
    (28.0, -26.2),  // Johannesburg
    (18.4, -33.9),  // Cape Town
    (36.8, -1.3),   // Nairobi
    (3.4, 6.5),     // Lagos
    (55.3, 25.3),   // Dubai
    // Asia
    (72.9, 19.1),   // Mumbai
    (77.6, 13.0),   // Bangalore
    (103.8, 1.4),   // Singapore
    (100.5, 13.8),  // Bangkok
    (121.0, 14.6),  // Manila
    (139.7, 35.7),  // Tokyo
    (127.0, 37.6),  // Seoul
    (121.5, 25.0),  // Taipei
    (82.9, 55.0),   // Novosibirsk
    // Oceania
    (151.2, -33.9), // Sydney
    (115.9, -32.0), // Perth
    (174.8, -36.8), // Auckland
];

/// Map position of a place: longitude across the field, latitude up it (2:1, as maps are).
fn map_at(lon: f32, lat: f32) -> Vec2 {
    v(lon / 180.0 * 0.88, lat / 90.0 * 0.5)
}

/// The coastlines on the map, simplified further: every corner costs a pause of the beam.
fn world() -> Vec<Polyline> {
    LANDS.iter().map(|land| Polyline::closed(simplify_loop(&land.iter().map(|&(lon, lat)| map_at(lon, lat)).collect::<Vec<_>>(), 0.016))).collect()
}

/// A point on the unit sphere.
fn sphere(lon: f32, lat: f32) -> V3 {
    let (lo, la) = (lon.to_radians(), lat.to_radians());
    v3(la.cos() * lo.cos(), la.cos() * lo.sin(), la.sin())
}

/// The great-circle path between two places, as map points. A long path already curves on
/// the map, the way radio paths do (north of a straight line in the north, south of it in
/// the south); one that would run nearly straight gets a gentle bow the same way, so every
/// contact still reads as an arc.
fn path(a: (f32, f32), b: (f32, f32)) -> Vec<Vec2> {
    const STEPS: usize = 32;
    /// The least an arc bows, as a share of its length on the map.
    const BOW: f32 = 0.08;
    let (pa, pb) = (sphere(a.0, a.1), sphere(b.0, b.1));
    let angle = pa.dot(pb).clamp(-1.0, 1.0).acos();
    let (ma, mb) = (map_at(a.0, a.1), map_at(b.0, b.1));
    let chord = mb - ma;
    let len = (chord.x * chord.x + chord.y * chord.y).sqrt().max(1e-6);
    let n = v(-chord.y / len, chord.x / len);
    let great: Vec<Vec2> = (0..=STEPS)
        .map(|i| {
            let s = i as f32 / STEPS as f32;
            // Slerp along the great circle.
            let (wa, wb) = (((1.0 - s) * angle).sin() / angle.sin(), (s * angle).sin() / angle.sin());
            let p = pa.mul(wa).add(pb.mul(wb));
            map_at(p.y.atan2(p.x).to_degrees(), p.z.clamp(-1.0, 1.0).asin().to_degrees())
        })
        .collect();
    // How far, and which way, the path already bows off the straight line at its middle.
    let mid = great[STEPS / 2] - (ma + mb) * 0.5;
    let off = mid.x * n.x + mid.y * n.y;
    // Nearly straight: bow it poleward (north in the north, south in the south).
    let side = if off.abs() > 1e-3 { off.signum() } else if (a.1 + b.1) >= 0.0 { n.y.signum() } else { -n.y.signum() };
    let extra = (BOW * len - off.abs()).max(0.0) * side;
    great
        .into_iter()
        .enumerate()
        .map(|(i, p)| p + n * (extra * (std::f32::consts::PI * i as f32 / STEPS as f32).sin()))
        .collect()
}

/// The part of `pts` from fraction `from` to `to` along it.
fn stretch(pts: &[Vec2], from: f32, to: f32) -> Vec<Vec2> {
    let n = (pts.len() - 1) as f32;
    let (a, b) = (from * n, to * n);
    let at = |x: f32| {
        let i = (x.floor() as usize).min(pts.len() - 2);
        pts[i].lerp(pts[i + 1], x - i as f32)
    };
    let mut out = vec![at(a)];
    out.extend(((a.floor() as usize + 1)..=(b.ceil() as usize).min(pts.len() - 1)).filter(|&i| (i as f32) < b).map(|i| pts[i]));
    out.push(at(b));
    out
}

/// Station `which` (0 or 1) of contact `k`: a city, scattered up to 2° about it.
fn ft8_station(k: u64, which: u64, attempt: u64) -> ((f32, f32), usize) {
    let seed = hash(k.wrapping_mul(0x51_7CC1) ^ (attempt << 32) ^ which.wrapping_mul(0x9E37));
    let i = (rand01(seed) * STATIONS.len() as f32) as usize % STATIONS.len();
    let (lon, lat) = STATIONS[i];
    let (dx, dy) = (rand01(seed ^ 0xA5A5) - 0.5, rand01(seed ^ 0x5A5A) - 0.5);
    ((lon + 4.0 * dx, lat + 4.0 * dy), i)
}

/// Try `attempt` at contact `k`: two different cities a DX contact apart (over ~1,500 km,
/// short of the antipode), on a path that doesn't cross the map's left and right edge.
fn ft8_try(k: u64, attempt: u64) -> Option<([usize; 2], ((f32, f32), (f32, f32)))> {
    let ((a, ia), (b, ib)) = (ft8_station(k, 0, attempt), ft8_station(k, 1, attempt));
    let apart = sphere(a.0, a.1).dot(sphere(b.0, b.1)).clamp(-1.0, 1.0).acos();
    (ia != ib && (a.0 - b.0).abs() < 170.0 && apart > 0.25 && apart < 2.8).then_some(([ia, ib], (a, b)))
}

/// The cities of contact `k`'s two stations, and where they are: neither city at either
/// end of the contact before, so each one goes somewhere new.
fn ft8_contact(k: u64) -> ([usize; 2], ((f32, f32), (f32, f32))) {
    // Each contact looks at the one before, which looks at the one before that, and so on;
    // rebuilt every frame, so the chain is cut a few contacts back (where it takes the first
    // fitting pair). Being right about a contact 4 back almost never matters to this one.
    ft8_contact_from(k, 4)
}

fn ft8_contact_from(k: u64, depth: u32) -> ([usize; 2], ((f32, f32), (f32, f32))) {
    let prev = if depth == 0 { None } else { k.checked_sub(1).map(|j| ft8_contact_from(j, depth - 1).0) };
    (0..)
        .filter_map(|n| ft8_try(k, n).filter(|(c, _)| n > 40 || prev.is_none_or(|p| !p.contains(&c[0]) && !p.contains(&c[1]))))
        .next()
        .unwrap()
}

/// Contact `k`'s two stations, sender first.
fn ft8_pair(k: u64) -> ((f32, f32), (f32, f32)) {
    ft8_contact(k).1
}

/// Seconds for a contact's arc: drawn in from the sender, then wiped away behind it.
const FT8_TX: f32 = 0.7;
/// Map alone between contacts.
const FT8_PAUSE: f32 = 0.3;

/// FT8 contacts around the world: a low-poly map, and one contact after another between
/// random stations, each a single arc that grows from the sender to the receiver and is
/// wiped away from the sender's end as it lands.
fn ft8(t: f32) -> Vec<Polyline> {
    let per = FT8_TX + FT8_PAUSE;
    let k = (t / per) as u64;
    let u = t % per;
    let mut out = world();
    if u >= FT8_TX {
        return out;
    }
    let (a, b) = ft8_pair(k);
    // The stations: bright dots (a tiny stroke), much cheaper than drawn rings.
    for &(lon, lat) in [a, b].iter() {
        let at = map_at(lon, lat);
        out.push(line(at - v(0.005, 0.0), at + v(0.005, 0.0)));
    }
    let arc = path(a, b);
    let p = u / FT8_TX;
    // The front races ahead, the back follows: drawn in, then wiped from the sender.
    let head = smoothstep(p / 0.6);
    let tail = smoothstep((p - 0.4) / 0.6);
    if head - tail > 0.01 {
        out.push(Polyline::open(stretch(&arc, tail, head)));
    }
    out
}

// ---------- pong ----------

/// Two imperfect computer players. Simulated in fixed steps so play is the same at any
/// frame rate; restarts with the item.
pub struct Pong {
    sim_t: f32,
    ball: Vec2,
    vel: Vec2,
    paddles: [f32; 2],
    /// Where each player aims on the paddle, re-picked whenever the ball heads their way:
    /// beyond the paddle's reach they miss, so rallies end.
    aim: [f32; 2],
    score: [u32; 2],
    /// Counts serves and returns, seeding the players' choices.
    plays: u64,
}

const COURT_X: f32 = 0.85;
const COURT_Y: f32 = 0.75;
const PADDLE_HALF: f32 = 0.14;
const PADDLE_SPEED: f32 = 1.0;
const BALL: f32 = 0.025;
const STEP: f32 = 1.0 / 240.0;

impl Pong {
    fn new() -> Self {
        let mut p = Self {
            sim_t: 0.0,
            ball: Vec2::ZERO,
            vel: Vec2::ZERO,
            paddles: [0.0; 2],
            aim: [0.0; 2],
            score: [0; 2],
            plays: 0,
        };
        p.serve(1.0);
        p
    }

    fn serve(&mut self, towards: f32) {
        self.plays += 1;
        let angle = (rand01(self.plays * 7) - 0.5) * 0.9;
        self.ball = Vec2::ZERO;
        self.vel = v(angle.cos() * towards, angle.sin()) * 0.9;
        self.pick_aim(usize::from(towards > 0.0));
    }

    /// About one approach in six is aimed past the paddle's edge.
    fn pick_aim(&mut self, side: usize) {
        self.plays += 1;
        self.aim[side] = (rand01(self.plays * 11) - 0.5) * 0.4;
    }

    fn step(&mut self) {
        // Players chase the ball's height, at limited speed.
        for side in 0..2 {
            let coming = (side == 0) == (self.vel.x < 0.0);
            let target = if coming { self.ball.y + self.aim[side] } else { 0.0 };
            let d = (target - self.paddles[side]).clamp(-PADDLE_SPEED * STEP, PADDLE_SPEED * STEP);
            self.paddles[side] = (self.paddles[side] + d).clamp(-COURT_Y + PADDLE_HALF, COURT_Y - PADDLE_HALF);
        }
        self.ball = self.ball + self.vel * STEP;
        if self.ball.y.abs() > COURT_Y - BALL {
            self.ball.y = self.ball.y.signum() * (COURT_Y - BALL);
            self.vel.y = -self.vel.y;
        }
        // The side the ball is heading for; it can only be returned at that paddle's face.
        let side = usize::from(self.vel.x > 0.0);
        let reach = self.ball.x.abs();
        if reach >= COURT_X - BALL {
            let offset = self.ball.y - self.paddles[side];
            if reach <= COURT_X + BALL && offset.abs() <= PADDLE_HALF + BALL {
                // Return: speed up a touch, angle depends on where it hit the paddle.
                let speed = (self.vel.len() * 1.04).min(1.8);
                let angle = (offset / PADDLE_HALF) * 0.9;
                let dir = if side == 0 { 1.0 } else { -1.0 };
                self.vel = v(angle.cos() * dir, angle.sin()) * speed;
                self.ball.x = (COURT_X - BALL) * -dir;
                self.pick_aim(1 - side);
            } else if self.ball.x.abs() > COURT_X + 0.12 {
                // Missed: point to the other side, serve towards the loser.
                self.score[1 - side] += 1;
                if self.score.iter().any(|&s| s > 9) {
                    self.score = [0, 0];
                }
                self.serve(if side == 0 { -1.0 } else { 1.0 });
            }
        }
    }
}

impl Source for Pong {
    fn name(&self) -> String {
        "animation:pong".into()
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let t = t.as_secs_f32();
        if t < self.sim_t {
            *self = Self::new();
        }
        while self.sim_t + STEP <= t {
            self.step();
            self.sim_t += STEP;
        }
        let mut paths = Vec::new();
        for (side, &y) in self.paddles.iter().enumerate() {
            let x = if side == 0 { -COURT_X - 0.02 } else { COURT_X + 0.02 };
            paths.push(line(v(x, y - PADDLE_HALF), v(x, y + PADDLE_HALF)));
        }
        let b = self.ball;
        paths.push(Polyline::closed(vec![
            b + v(-BALL, -BALL),
            b + v(BALL, -BALL),
            b + v(BALL, BALL),
            b + v(-BALL, BALL),
        ]));
        // Net: a few dashes.
        for k in 0..5 {
            let y = -COURT_Y + 0.1 + k as f32 * (2.0 * COURT_Y - 0.2) / 4.0;
            paths.push(line(v(0.0, y - 0.05), v(0.0, y + 0.05)));
        }
        paths.extend(label(&self.score[0].to_string(), v(-0.3, 0.88), 0.13));
        paths.extend(label(&self.score[1].to_string(), v(0.3, 0.88), 0.13));
        Drawing { paths }
    }
}

// ---------- trace ----------

/// Draws a drawing progressively, as if being traced, then holds the finished picture.
pub struct Trace {
    name: String,
    paths: Vec<Polyline>,
    total: f32,
    draw_seconds: f32,
}

/// How long the finished drawing stays up before the trace restarts.
const TRACE_HOLD: f32 = 2.5;

fn length(p: &Polyline) -> f32 {
    let mut pts = p.points.clone();
    if p.closed && pts.len() > 1 {
        pts.push(pts[0]);
    }
    pts.windows(2).map(|w| w[0].dist(w[1])).sum()
}

impl Trace {
    pub fn new(name: String, drawing: Drawing, draw_seconds: f32) -> Self {
        let total = drawing.paths.iter().map(length).sum();
        Self { name, paths: drawing.paths, total, draw_seconds: draw_seconds.max(0.5) }
    }
}

impl Source for Trace {
    fn name(&self) -> String {
        format!("trace:{}", self.name)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let u = t.as_secs_f32() % (self.draw_seconds + TRACE_HOLD);
        let mut budget = self.total * (u / self.draw_seconds).min(1.0);
        let mut paths = Vec::new();
        for p in &self.paths {
            if budget <= 0.0 {
                break;
            }
            let len = length(p);
            if len <= budget {
                paths.push(p.clone());
                budget -= len;
                continue;
            }
            // The stroke being traced right now: up to the pen.
            let mut pts = p.points.clone();
            if p.closed {
                pts.push(pts[0]);
            }
            let mut partial = vec![pts[0]];
            for w in pts.windows(2) {
                let d = w[0].dist(w[1]);
                if d >= budget {
                    partial.push(w[0].lerp(w[1], budget / d.max(1e-6)));
                    break;
                }
                partial.push(w[1]);
                budget -= d;
            }
            paths.push(Polyline { points: partial, closed: false, intensity: p.intensity, holds: Vec::new(), own_dwell: false });
            break;
        }
        Drawing { paths }
    }

    fn finished(&self, t: Duration) -> bool {
        t.as_secs_f32() >= self.draw_seconds + TRACE_HOLD
    }

    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(self.draw_seconds + TRACE_HOLD))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::{optimize, OptimizerConfig};

    /// Every animation stays drawable at 20K pps without flicker (> 25 Hz) over time.
    #[test]
    fn animations_stay_within_the_scan_budget() {
        let cfg = OptimizerConfig::default();
        for name in NAMES {
            let mut src = build(name).unwrap();
            let mut worst = 0;
            for k in 0..120 {
                let t = Duration::from_secs_f32(k as f32 * 0.137);
                let frame = optimize(&src.drawing(t), &cfg);
                assert!(frame.iter().all(|p| p.pos.x.abs() <= 1.0 && p.pos.y.abs() <= 1.0), "{name} leaves the field");
                worst = worst.max(frame.len());
            }
            eprintln!("{name:10} worst {worst} points ({:.0} Hz)", 20_000.0 / worst as f32);
            assert!(worst <= 800, "{name}: up to {worst} points per frame ({:.0} Hz)", 20_000.0 / worst as f32);
        }
    }

    #[test]
    fn animations_are_as_sharp_as_30_hz_allows() {
        let cfg = OptimizerConfig { calibrated_dwell: Some(5), ..Default::default() };
        std::thread::scope(|s| {
            for name in NAMES {
                let cfg = &cfg;
                s.spawn(move || {
                    let mut src = build(name).unwrap();
                    let set = smoothing(name);
                    let less = (set - 0.05).max(0.0);
                    let (mut hz, mut hz_less) = (f32::MAX, f32::MAX);
                    for k in 0..300 {
                        let d = src.drawing(Duration::from_secs_f32(k as f32 * 0.137));
                        let at = |s: f32| 20_000.0 / crate::optimizer::optimize_for(&d, cfg, 20_000, s).len() as f32;
                        hz = hz.min(at(set));
                        hz_less = hz_less.min(at(less));
                    }
                    assert!(hz >= 30.0, "{name}: {hz:.1} Hz at {set}: needs more smoothing");
                    assert!(set == 0.0 || hz_less < 30.0, "{name}: {hz_less:.1} Hz at {less}: could be sharper");
                });
            }
        });
    }

    #[test]
    fn animations_move() {
        for name in NAMES {
            let mut src = build(name).unwrap();
            let a = src.drawing(Duration::from_secs_f32(1.0));
            let b = src.drawing(Duration::from_secs_f32(1.7));
            assert_ne!(a, b, "{name} is frozen");
        }
    }

    #[test]
    fn docking_hides_back_faces_and_the_cobra_comes_and_goes() {
        // Hidden lines removed: the station shows fewer than all 24 edges (+ slot).
        let mut station = Vec::new();
        wireframe(&CORIOLIS, |p| v3(0.0, 0.0, 6.0).add(p.mul(1.25)), &mut station);
        assert!(station.len() < 24, "{} edges", station.len());
        let ink = |t: f32| -> usize { docking(t).iter().map(|p| p.points.len()).sum() };
        assert!(ink(2.0) > ink(14.0), "ship in view during the approach, gone after docking");
        // Chaining: far fewer strokes than edges.
        let mut all = Vec::new();
        wireframe(&CORIOLIS, |p| v3(0.0, 0.0, 6.0).add(p.mul(1.25)), &mut all);
        let n = all.len();
        assert!(chain(all).len() * 2 <= n, "edges joined into strokes");
    }

    /// The heart of the spinning dancer illusion: seen straight on, her outline turning one
    /// way is exactly the outline of her mirror image turning the other way.
    #[test]
    fn dancer_outline_is_the_same_for_either_direction() {
        let mirrored: Vec<Limb> = DANCER.iter().map(|l| limb(v3(l.a.x, l.a.y, -l.a.z), v3(l.b.x, l.b.y, -l.b.z), l.r)).collect();
        for turn in [0.3_f32, 1.1, 2.0, 2.9, 4.4] {
            assert_eq!(silhouette(&DANCER, turn), silhouette(&mirrored, -turn), "turn {turn}");
        }
        // One outline (two where the bent arm leaves a gap), and she really turns.
        let lines = silhouette(&DANCER, 0.7);
        assert!((1..=3).contains(&lines.len()), "{} outlines", lines.len());
        assert_ne!(silhouette(&DANCER, 0.7), silhouette(&DANCER, 1.4));
    }

    #[test]
    fn headroom_stutters_and_hides_the_background_behind_him() {
        // Inside a stutter the same short slice repeats.
        let starts: Vec<f32> = (0..4).map(|w| w as f32 * 2.6 + 0.6 + rand01(w * 13 + 5) * 1.2).collect();
        let s = starts[1];
        let face = |t: f32| headroom(t).into_iter().take(7).collect::<Vec<_>>();
        let strip = |ps: Vec<Polyline>| -> Vec<Vec<(i32, i32)>> {
            // Ignore the jitter offset: compare shapes relative to their first point.
            ps.iter().map(|p| p.points.iter().map(|q| (((q.x - p.points[0].x) * 1e4) as i32, ((q.y - p.points[0].y) * 1e4) as i32)).collect()).collect()
        };
        assert_eq!(strip(face(s + 0.02)), strip(face(s + 0.14)), "the slice repeats");
        // The background line never crosses the face.
        let outline = headroom(1.0)[0].points.clone();
        for p in headroom(1.0).iter().skip(8).flat_map(|p| p.points.iter()) {
            assert!(!point_in(&outline, *p), "background behind the head");
        }
    }

    #[test]
    fn light_cycles_race_turn_and_someone_derezzes() {
        // Over many rounds: riders turn, and at least sometimes one crashes.
        let mut crashes = 0;
        for round in 0..20 {
            let start = round as f32 * ROUND;
            let ink = |t: f32| -> usize { lightcycles(start + t).iter().map(|p| p.points.len()).sum() };
            let late = ink(ROUND - 0.1);
            let early = ink(1.0);
            assert!(early > 0);
            if late < early {
                crashes += 1;
            }
        }
        assert!(crashes > 0, "nobody ever crashed");
    }

    #[test]
    fn rickroll_loops_every_five_seconds_shuffling_then_pointing() {
        let close = |a: &[Polyline], b: &[Polyline]| {
            a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.points.iter().zip(&q.points).all(|(x, y)| x.dist(*y) < 1e-3))
        };
        for t in [0.3f32, 1.7, 3.2, 4.9] {
            assert!(close(&rickroll(t), &rickroll(t + ROLL)), "same picture {t} s and one loop later");
        }
        // Nothing jumps, not even where the loop wraps or the moves change over: sampled finely
        // enough that the fastest real motion (the arm swinging up, ~2.5 per second) moves
        // far less than this between samples, while a snap wouldn't shrink.
        let step = 1.0 / 240.0;
        for k in 0..(ROLL / step) as usize + 1 {
            let (a, b) = (rickroll(k as f32 * step), rickroll((k + 1) as f32 * step));
            let jump = a.iter().zip(&b).flat_map(|(p, q)| p.points.iter().zip(&q.points).map(|(x, y)| x.dist(*y))).fold(0.0, f32::max);
            assert!(jump < 0.02, "{jump} at sample {k}");
        }
        // Arms are the 5th and 6th strokes, outlines round shoulder, elbow, hand and back; the
        // pointing hand ends up high and out to the side.
        let hand_y = |t: f32| {
            let arm = &rickroll(t)[5].points;
            (arm[2].y + arm[3].y) / 2.0
        };
        assert!(hand_y(3.5) > hand_y(1.0) + 0.2, "arm up for the point");
    }

    #[test]
    fn smith_chart_maths_and_each_antennas_best_match() {
        let near = |a: C, b: C| (a.re - b.re).abs() < 1e-4 && (a.im - b.im).abs() < 1e-4;
        assert!(near(gamma(c(50.0, 0.0)), c(0.0, 0.0)), "matched: the centre");
        assert!(near(gamma(c(25.0, 0.0)), c(-1.0 / 3.0, 0.0)));
        assert!(near(gamma(c(50.0, 50.0)), c(0.2, 0.4)), "inductive: the top half");
        assert!(gamma(c(1e6, 0.0)).re > 0.999, "open circuit: the right edge");
        let swr = |a: &Antenna| {
            let best = (0..=SMITH_SAMPLES)
                .map(|i| gamma((a.z)(1.0 - a.span + 2.0 * a.span * i as f32 / SMITH_SAMPLES as f32)).abs())
                .fold(f32::MAX, f32::min);
            (1.0 + best) / (1.0 - best)
        };
        let got: Vec<f32> = ANTENNAS.iter().map(swr).collect();
        assert!((got[0] - 73.0 / 50.0).abs() < 0.02, "dipole {}", got[0]);
        assert!((got[1] - 50.0 / 36.0).abs() < 0.02, "ground plane {}", got[1]);
        assert!(got[2] < 1.05, "matched yagi {}", got[2]);
        // Every trace stays on the chart (|Γ| <= 1 for any passive load).
        for a in &ANTENNAS {
            for i in 0..=SMITH_SAMPLES {
                assert!(gamma((a.z)(1.0 - a.span + 2.0 * a.span * i as f32 / SMITH_SAMPLES as f32)).abs() <= 1.0);
            }
        }
    }

    #[test]
    fn scope_waveforms_stay_on_screen_and_modulate() {
        for (k, w) in WAVES.iter().enumerate() {
            for i in 0..=1000 {
                let y = w(i as f32 / 250.0);
                assert!(y.abs() <= 1.0 + 1e-4, "wave {k} at {i}: {y}");
            }
        }
        // AM's peaks rise and fall; CW goes quiet between elements; BPSK flips phase.
        let peak = |w: Wave, from: f32| (0..60).map(|i| w(from + i as f32 / 600.0).abs()).fold(0.0, f32::max);
        let am: Vec<f32> = (0..10).map(|j| peak(WAVES[1], j as f32 * 0.1)).collect();
        assert!(am.iter().cloned().fold(0.0, f32::max) - am.iter().cloned().fold(1.0, f32::min) > 0.5, "AM envelope {am:?}");
        assert!((0..30).any(|j| peak(WAVES[5], j as f32 / 6.0 + 0.04) < 1e-3), "CW has gaps");
        let flips = (1..40).filter(|&k| {
            let at = |q: f32| WAVES[3](q);
            let edge = k as f32 / 4.0;
            // Just either side of a boundary: same carrier phase unless the symbol flipped.
            (at(edge - 1e-3) - at(edge + 1e-3)).abs() > 0.1
        });
        assert!(flips.count() >= 10, "BPSK flips at most boundaries");
        // FM: every crest at full height, wherever it's scrolled to, from slow cycles to fast.
        let mut swing = 0.0f32;
        for j in 0..40 {
            let trace = &wave_fm(j as f32 * 0.1)[0].points;
            let crests: Vec<Vec2> = trace.windows(3).filter(|w| (w[1].y - w[0].y) * (w[1].y - w[2].y) > 0.0).map(|w| w[1]).collect();
            assert!(crests.iter().all(|p| p.y.abs() > 0.99 * SCOPE_A), "{j}: {crests:?}");
            // (With the slow part split across the screen's edges, only its ends show.)
            let gaps: Vec<f32> = crests.windows(2).map(|w| w[1].x - w[0].x).collect();
            let (lo, hi) = gaps.iter().fold((9.0f32, 0.0f32), |(l, h), &g| (l.min(g), h.max(g)));
            swing = swing.max(hi / lo);
        }
        assert!(swing > 4.0, "cycles bunch and spread: {swing}");
        // Clean, simplified: few points on straight runs, but a smooth sine.
        assert!(scope(0.5)[0].points.len() < 200);
        assert_eq!(scope(0.5).len(), 1, "just the trace: no frame");
        // Wraps round seamlessly: the same picture one period on.
        for (k, w) in WAVES.iter().enumerate() {
            for i in 0..=100 {
                let q = i as f32 / 37.0;
                assert!((w(q) - w(q + SCOPE_PERIOD)).abs() < 2e-3, "wave {k} at {q}");
            }
        }
    }

    #[test]
    fn ft8_contacts_run_once_from_sender_to_receiver_then_move_on() {
        let per = FT8_TX + FT8_PAUSE;
        let near = |p: Vec2, q: Vec2| p.dist(q) < 0.03;
        for k in 0..40u64 {
            let (cities, (a, b)) = ft8_contact(k);
            assert_ne!(cities[0], cities[1]);
            assert!((a.0 - b.0).abs() < 170.0, "no path across the map's edge");
            let (ma, mb) = (map_at(a.0, a.1), map_at(b.0, b.1));
            let t0 = k as f32 * per;
            // Early on, the arc starts at the sender and hasn't reached the receiver.
            let arc = ft8(t0 + 0.3 * FT8_TX).pop().unwrap();
            assert!(near(arc.points[0], ma) && !near(*arc.points.last().unwrap(), mb), "contact {k}: growing from the sender");
            // Later, its start has left the sender and its end is at the receiver.
            let arc = ft8(t0 + 0.8 * FT8_TX).pop().unwrap();
            assert!(!near(arc.points[0], ma) && near(*arc.points.last().unwrap(), mb), "contact {k}: wiped from the sender");
            // Then just the map: one way only, no reply.
            assert_eq!(ft8(t0 + FT8_TX + 0.05).len(), LANDS.len());
            // No city at either end of the contact before.
            if k > 0 {
                let prev = ft8_contact(k - 1).0;
                assert!(!prev.contains(&cities[0]) && !prev.contains(&cities[1]), "contact {k} reuses a city");
            }
        }
        // Spread round the world: most of the cities turn up, none hogs the contacts, and
        // the arcs bow both ways (north in the north, south in the south).
        let mut seen = vec![0; STATIONS.len()];
        let (mut up, mut down) = (0, 0);
        for k in 0..400 {
            let (cities, (a, b)) = ft8_contact(k);
            cities.iter().for_each(|&c| seen[c] += 1);
            let arc = path(a, b);
            let mid = arc[arc.len() / 2] - (map_at(a.0, a.1) + map_at(b.0, b.1)) * 0.5;
            if mid.y > 0.0 { up += 1 } else { down += 1 }
        }
        assert!(seen.iter().filter(|&&n| n > 0).count() >= STATIONS.len() - 2, "cities used: {seen:?}");
        assert!(*seen.iter().max().unwrap() < 800 / 10, "no city in over a tenth of the ends: {seen:?}");
        let reykjavik = STATIONS.iter().position(|s| s.0 == -21.9).unwrap();
        assert!(seen[reykjavik] < 800 / 20, "Iceland no more than its share: {}", seen[reykjavik]);
        assert!(down > 400 / 10, "some arcs bow south: {up} up, {down} down");
        let repeats = (1..2000).filter(|&k| { let (p, c) = (ft8_contact(k - 1).0, ft8_contact(k).0); p.contains(&c[0]) || p.contains(&c[1]) }).count();
        assert_eq!(repeats, 0, "a city at both ends of back-to-back contacts");
        for i in 0..600 {
            assert!(ft8(i as f32 * 0.05).iter().flat_map(|p| &p.points).all(|p| p.x.abs() <= 1.0 && p.y.abs() <= 1.0));
        }
    }

    #[test]
    fn lissajous_never_stalls_or_reverses() {
        // Drawn in one unbroken stroke, so a visible break can only be the beam stopping and
        // turning back. Measured on the points actually emitted: at every phase of the turn
        // each step keeps a useful share of the longest step, and each heading change stays
        // under the 35° the optimizer calls a corner.
        assert!(LISSAJOUS_TILT > 0.4 * LISSAJOUS_SIZE, "below this the beam still stalls");
        for deg in (0..360).step_by(5) {
            let pts = lissajous_points((deg as f32).to_radians());
            let seg = |k: usize| pts[(k + 1) % pts.len()] - pts[k];
            let steps = (0..pts.len()).map(|k| seg(k).len());
            let (short, long) = steps.fold((f32::MAX, 0.0f32), |(lo, hi), l| (lo.min(l), hi.max(l)));
            assert!(short > 0.15 * long, "at {deg}° the beam nearly stalls ({short} against {long})");
            for k in 0..pts.len() {
                let (u, w) = (seg(k), seg((k + 1) % pts.len()));
                let cos = (u.x * w.x + u.y * w.y) / (u.len() * w.len());
                assert!(cos > 35f32.to_radians().cos(), "at {deg}° the beam turns back on itself");
            }
        }
        // A seamless loop: one full turn later, the same picture.
        let turn = TAU / LISSAJOUS_TURN;
        for (a, b) in lissajous(1.3)[0].points.iter().zip(&lissajous(1.3 + turn)[0].points) {
            assert!(a.dist(*b) < 1e-3);
        }
    }

    #[test]
    fn pong_keeps_score_and_stays_in_court() {
        let mut p = Pong::new();
        for k in 0..2400 {
            p.drawing(Duration::from_secs_f32(k as f32 / 30.0));
            assert!(p.ball.y.abs() <= COURT_Y + 1e-4);
        }
        let points: u32 = p.score.iter().sum();
        assert!((1..=40).contains(&points), "80 s of play: {points} points; rallies should end, but not instantly");
    }

    #[test]
    fn trace_reveals_progressively_then_holds_and_finishes() {
        let drawing = Drawing { paths: vec![line(v(0.0, 0.0), v(1.0, 0.0)), line(v(0.0, 0.5), v(1.0, 0.5))] };
        let mut tr = Trace::new("t".into(), drawing.clone(), 4.0);
        let ink = |d: &Drawing| -> f32 { d.paths.iter().map(length).sum() };
        assert!(ink(&tr.drawing(Duration::ZERO)) < 1e-3);
        assert!((ink(&tr.drawing(Duration::from_secs(1))) - 0.5).abs() < 1e-3, "a quarter of 2.0 after 1 of 4 s");
        assert!((ink(&tr.drawing(Duration::from_secs(3))) - 1.5).abs() < 1e-3);
        assert_eq!(tr.drawing(Duration::from_secs(5)), drawing, "held complete");
        assert!(!tr.finished(Duration::from_secs(6)));
        assert!(tr.finished(Duration::from_secs(7)));
    }
}
