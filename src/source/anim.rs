//! Animated scenes for the conference wall. Each redraws every engine tick from the time
//! since it started, and stays well under ~800 points so it doesn't flicker at 20K pps:
//! few strokes (each costs dwell and blanking), short ink.

use std::f32::consts::TAU;
use std::time::Duration;

use anyhow::{bail, Result};

use super::Source;
use crate::font::{StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};

pub const NAMES: &[&str] = &["tower", "rain", "pong", "static", "scanlines", "lissajous", "spectrum", "docking"];

pub fn build(name: &str) -> Result<Box<dyn Source>> {
    Ok(match name {
        "tower" => Box::new(Scene { name: "tower", draw: tower }),
        "rain" => Box::new(Scene { name: "rain", draw: rain }),
        "pong" => Box::new(Pong::new()),
        "static" => Box::new(Scene { name: "static", draw: snow }),
        "scanlines" => Box::new(Scene { name: "scanlines", draw: scanlines }),
        "lissajous" => Box::new(Scene { name: "lissajous", draw: lissajous }),
        "spectrum" => Box::new(Scene { name: "spectrum", draw: spectrum }),
        "docking" => Box::new(Scene { name: "docking", draw: docking }),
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
fn rand01(seed: u64) -> f32 {
    (hash(seed) >> 40) as f32 / (1u64 << 24) as f32
}

/// Text centred on `at`, caps `height` tall.
fn label(text: &str, at: Vec2, height: f32) -> Vec<Polyline> {
    let (strokes, width) = StrokeFont::roman_simplex().layout(text);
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
fn snow(t: f32) -> Vec<Polyline> {
    const W: f32 = 0.75;
    const H: f32 = 0.55;
    let mut out = vec![
        Polyline::closed(vec![v(-W, -H), v(W, -H), v(W, H), v(-W, H)]),
        Polyline::open(vec![v(-0.28, 0.9), v(0.0, H), v(0.28, 0.9)]),
    ];
    let frame = (t * 24.0) as u64;
    for k in 0..20 {
        let seed = frame * 64 + k;
        let x = (rand01(seed * 3) * 2.0 - 1.0) * (W - 0.08);
        let y = (rand01(seed * 3 + 1) * 2.0 - 1.0) * (H - 0.06);
        let len = 0.015 + rand01(seed * 3 + 2) * 0.05;
        out.push(line(v(x, y), v(x + len, y)));
    }
    out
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
fn lissajous(t: f32) -> Vec<Polyline> {
    const SAMPLES: usize = 160;
    let phase = t * 0.6;
    vec![Polyline::closed(
        (0..SAMPLES)
            .map(|i| {
                let th = TAU * i as f32 / SAMPLES as f32;
                v(0.75 * (3.0 * th + phase).sin(), 0.75 * (2.0 * th).sin())
            })
            .collect(),
    )]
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
            paths.push(Polyline { points: partial, closed: false, intensity: p.intensity });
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
