//! A map with "pings": an SVG outline (a venue floorplan) with ripples popping up on it, one
//! every 1.5-2 s, like a fox that just transmitted. The map carries a list of marks: steady
//! ones (the booth's shield, a dot) and the ones that ping, which take turns: a fox at its
//! own spot, a decoy somewhere random inside the outline. Positions and timing come from the
//! clock, so the preview, the scope and the laser agree.
//!
//! Marks can be named, so something outside (the DC Dash scorekeeping, say) can find a fox
//! by name and move it or switch it off: `PUT /api/marks/{name}`.

use std::f32::consts::TAU;
use std::time::Duration;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use super::anim::rand01;
use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

/// A new ping every MIN_GAP to MIN_GAP + GAP_SPREAD seconds.
const MIN_GAP: f32 = 1.5;
const GAP_SPREAD: f32 = 0.5;
/// How long one ping's rings keep spreading.
const LIFE: f32 = 1.6;
/// The second ring starts this much later than the first.
const RING_LAG: f32 = 0.35;
const RING_SPEED: f32 = 0.12;
const FLASH: f32 = 0.3;
const MAP_SCALE: f32 = 0.85;

/// What a mark on the map is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Marker {
    /// The club shield, simplest outline: flat top, straight sides, pointed bottom. Steady.
    #[default]
    Shield,
    /// A small circle. Steady.
    Dot,
    /// Pings somewhere random inside the outline each time; its position isn't used.
    Decoy,
    /// Pings at its own spot.
    Fox,
}

/// The most marks one map takes.
pub const MAX_MARKS: usize = 16;

/// One mark on the map. `x`, `y`: fractions of the map's width (from the left) and height
/// (from the bottom), so it stays put on the floorplan whatever size the map is drawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    #[serde(default)]
    pub marker: Marker,
    #[serde(default = "half")]
    pub x: f32,
    #[serde(default = "half")]
    pub y: f32,
    /// A name to find it by ("Fox 3"), e.g. from the scorekeeping; optional, unique per map.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Off: not drawn and doesn't ping (a fox that's been found, or not on the air yet).
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub on: bool,
}

fn half() -> f32 {
    0.5
}
fn yes() -> bool {
    true
}
fn is_yes(b: &bool) -> bool {
    *b
}

impl Mark {
    pub fn new(marker: Marker, x: f32, y: f32) -> Self {
        Self { marker, x, y, name: String::new(), on: true }
    }

    /// Positions kept on the map (and a bad number put in the middle).
    pub fn clamp(&mut self) {
        let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 };
        (self.x, self.y) = (unit(self.x), unit(self.y));
    }
}

/// A map's single booth mark, as items without a list of marks have it. Those also ping at
/// random, as a decoy does.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Booth {
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub marker: Marker,
}

/// The marks an item without a list stands for: its booth, if it has one, and a decoy.
pub fn legacy_marks(booth: Option<Booth>) -> Vec<Mark> {
    let mut out: Vec<Mark> = booth.map(|b| Mark::new(b.marker, b.x, b.y)).into_iter().collect();
    out.push(Mark::new(Marker::Decoy, 0.5, 0.5));
    out
}

const SHIELD: f32 = 0.05;

/// A map as its marks see it: the outline as drawn, its closed shapes, and the box a mark's
/// `x` and `y` are fractions of (the closed shapes' bounds). The editor places marks on it.
pub struct MapPlan {
    pub outline: Drawing,
    pub areas: Vec<Vec<Vec2>>,
    pub lo: Vec2,
    pub hi: Vec2,
}

impl MapPlan {
    /// `outline`: the map, fitted to the field.
    pub fn new(name: &str, outline: Drawing) -> Result<Self> {
        let outline = outline.scaled(MAP_SCALE);
        let areas: Vec<Vec<Vec2>> = outline.paths.iter().filter(|p| p.closed && p.points.len() > 2).map(|p| p.points.clone()).collect();
        if areas.is_empty() {
            bail!("{name} has no closed outline for the pings to land inside");
        }
        let all = areas.iter().flatten();
        let lo = all.clone().fold(Vec2::new(f32::MAX, f32::MAX), |a, p| Vec2::new(a.x.min(p.x), a.y.min(p.y)));
        let hi = all.fold(Vec2::new(f32::MIN, f32::MIN), |a, p| Vec2::new(a.x.max(p.x), a.y.max(p.y)));
        Ok(Self { outline, areas, lo, hi })
    }
}

pub struct Pings {
    name: String,
    /// The steady marks, drawn every frame.
    steady: Vec<Polyline>,
    /// The marks that take turns pinging: `Some(spot)` for a fox, `None` for a decoy.
    pingers: Vec<Option<Vec2>>,
    outline: Drawing,
    /// The closed shapes pings must land inside (even-odd, so holes stay empty).
    areas: Vec<Vec<Vec2>>,
    lo: Vec2,
    hi: Vec2,
    /// Mixed into each decoy's spot: new each time the map goes on air, so a visit doesn't
    /// replay the last one's spots (the clock starts at 0 every visit).
    visit: u64,
}

/// A fresh seed for a visit.
fn visit_seed() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
}

impl Pings {
    /// `outline`: the map, already fitted to the field. It's drawn at MAP_SCALE so ripples
    /// near its edge have room to spread. `marks`: what's on it; those switched off are left out.
    pub fn new(name: String, outline: Drawing, marks: &[Mark]) -> Result<Self> {
        let MapPlan { outline, areas, lo, hi } = MapPlan::new(&name, outline)?;
        let at = |m: &Mark| Vec2::new(lo.x + m.x.clamp(0.0, 1.0) * (hi.x - lo.x), lo.y + m.y.clamp(0.0, 1.0) * (hi.y - lo.y));
        let (mut steady, mut pingers) = (Vec::new(), Vec::new());
        for m in marks.iter().filter(|m| m.on) {
            match m.marker {
                Marker::Shield | Marker::Dot => steady.push(marker(at(m), m.marker)),
                Marker::Fox => pingers.push(Some(at(m))),
                Marker::Decoy => pingers.push(None),
            }
        }
        Ok(Self { name, steady, pingers, outline, areas, lo, hi, visit: visit_seed() })
    }

    fn inside(&self, p: Vec2) -> bool {
        let mut inside = false;
        for poly in &self.areas {
            let n = poly.len();
            for i in 0..n {
                let (a, b) = (poly[i], poly[(i + n - 1) % n]);
                if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                    inside = !inside;
                }
            }
        }
        inside
    }

    /// Where ping `k` lands, if anything pings: the marks that ping take turns, in order.
    fn ping_at(&self, k: u64) -> Option<Vec2> {
        if self.pingers.is_empty() {
            return None;
        }
        Some(self.pingers[(k % self.pingers.len() as u64) as usize].unwrap_or_else(|| self.spot(k)))
    }

    /// A random spot for ping `k`: a point of the bounding box, tried until one is inside.
    pub fn spot(&self, k: u64) -> Vec2 {
        for attempt in 0..200 {
            let seed = (self.visit ^ k.wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_mul(1000).wrapping_add(attempt);
            let p = Vec2::new(self.lo.x + rand01(seed.wrapping_mul(2)) * (self.hi.x - self.lo.x), self.lo.y + rand01(seed.wrapping_mul(2).wrapping_add(1)) * (self.hi.y - self.lo.y));
            if self.inside(p) {
                return p;
            }
        }
        self.areas[0][0]
    }

    /// Start times of the pings still showing at `t`.
    fn live(t: f32) -> Vec<(u64, f32)> {
        let mut out = Vec::new();
        let (mut k, mut start) = (0u64, 0.3);
        while start <= t {
            if t - start < LIFE {
                out.push((k, start));
            }
            start += MIN_GAP + rand01(k * 7 + 3) * GAP_SPREAD;
            k += 1;
        }
        out
    }
}

/// A steady mark's outline, centred on `at`.
fn marker(at: Vec2, kind: Marker) -> Polyline {
    let s = SHIELD;
    let pts = match kind {
        // Five sides: top, two straight sides, two edges meeting at the point.
        Marker::Shield => vec![Vec2::new(-s, s), Vec2::new(s, s), Vec2::new(s, -0.2 * s), Vec2::new(0.0, -1.2 * s), Vec2::new(-s, -0.2 * s)],
        Marker::Dot | Marker::Decoy | Marker::Fox => (0..8).map(|i| Vec2::new(0.012, 0.0).rotate(TAU * i as f32 / 8.0)).collect(),
    };
    Polyline::closed(pts.into_iter().map(|p| at + p).collect())
}

/// A ring, cut where it leaves the field (whole if it's all inside).
fn ring(at: Vec2, r: f32, out: &mut Vec<Polyline>) {
    const EDGE: f32 = 0.98;
    let pts: Vec<Vec2> = (0..=32).map(|i| at + Vec2::new(r, 0.0).rotate(TAU * i as f32 / 32.0)).collect();
    let inside = |p: &Vec2| p.x.abs() <= EDGE && p.y.abs() <= EDGE;
    if pts.iter().all(inside) {
        out.push(Polyline::closed(pts[..32].to_vec()));
        return;
    }
    // Start the walk at a point outside, so runs across the wrap-around join up.
    let first_out = pts.iter().position(|p| !inside(p)).unwrap();
    let mut run = Vec::new();
    for k in 0..=32 {
        let p = pts[(first_out + k) % 32];
        if inside(&p) {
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
}

impl Source for Pings {
    fn name(&self) -> String {
        format!("pings:{}", self.name)
    }

    fn on_air(&mut self) {
        self.visit = visit_seed();
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let t = t.as_secs_f32();
        let mut paths = self.outline.paths.clone();
        paths.extend(self.steady.iter().cloned());
        for (k, start) in Self::live(t) {
            let Some(at) = self.ping_at(k) else { break };
            let age = t - start;
            // A brief flash at the spot, then two rings spreading out.
            if age < FLASH {
                let s = 0.015;
                paths.push(Polyline::open(vec![at + Vec2::new(-s, 0.0), at + Vec2::new(s, 0.0)]));
                paths.push(Polyline::open(vec![at + Vec2::new(0.0, -s), at + Vec2::new(0.0, s)]));
            }
            for lag in [0.0, RING_LAG] {
                let a = age - lag;
                if a > 0.0 && a < LIFE - lag {
                    ring(at, 0.02 + a * RING_SPEED, &mut paths);
                }
            }
        }
        Drawing { paths }
    }

    /// The first ping well under way.
    fn preview_time(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(0.3 + 0.7))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::{optimize, OptimizerConfig};
    use crate::source::{SvgConfig, SvgSource};

    fn venue() -> Pings {
        let svg = SvgSource::from_data(include_bytes!("../../examples/lvcc.svg"), "lvcc.svg".into(), &SvgConfig::default()).unwrap();
        Pings::new("lvcc.svg".into(), svg.into_drawing(), &legacy_marks(None)).unwrap()
    }

    fn map(marks: &[Mark]) -> Pings {
        let svg = SvgSource::from_data(include_bytes!("../../examples/lvcc.svg"), "lvcc.svg".into(), &SvgConfig::default()).unwrap();
        Pings::new("lvcc.svg".into(), svg.into_drawing(), marks).unwrap()
    }

    #[test]
    fn decoys_land_somewhere_new_each_visit() {
        let square = Drawing { paths: vec![Polyline::closed(vec![Vec2::new(-0.5, -0.5), Vec2::new(0.5, -0.5), Vec2::new(0.5, 0.5), Vec2::new(-0.5, 0.5)])] };
        let mut p = Pings::new("sq".into(), square, &[Mark::new(Marker::Decoy, 0.5, 0.5)]).unwrap();
        let first: Vec<Vec2> = (0..4).map(|k| p.spot(k)).collect();
        p.on_air();
        let second: Vec<Vec2> = (0..4).map(|k| p.spot(k)).collect();
        assert!(first.iter().zip(&second).all(|(a, b)| a.dist(*b) > 1e-6), "{first:?} {second:?}");
        // Within a visit, each ping has its own spot, all inside.
        assert!(first.windows(2).all(|w| w[0].dist(w[1]) > 1e-6));
        assert!(first.iter().chain(&second).all(|q| p.inside(*q)));
    }

    #[test]
    fn pings_land_inside_the_floorplan_not_just_its_box() {
        let p = venue();
        for k in 0..300 {
            let at = p.spot(k);
            assert!(p.inside(at), "ping {k} at {at:?} is outside the venue");
        }
        // The venue isn't a rectangle: some of its bounding box really is outside it.
        let corner = Vec2::new(p.hi.x - 0.02, p.hi.y - 0.02);
        assert!(!p.inside(corner), "top-right corner of the box is outside the building");
    }

    #[test]
    fn a_new_ping_every_one_and_a_half_to_two_seconds() {
        let mut starts = Vec::new();
        let (mut k, mut start) = (0u64, 0.3f32);
        while start < 120.0 {
            starts.push(start);
            start += MIN_GAP + rand01(k * 7 + 3) * GAP_SPREAD;
            k += 1;
        }
        for w in starts.windows(2) {
            let gap = w[1] - w[0];
            assert!((1.5..=2.0).contains(&gap), "gap {gap}");
        }
        assert!(Pings::live(0.1).is_empty(), "nothing before the first");
        assert_eq!(Pings::live(0.5).len(), 1);
    }

    #[test]
    fn booth_marker_sits_where_set_on_the_map() {
        let mut p = map(&legacy_marks(Some(Booth { x: 0.25, y: 0.75, marker: Marker::Shield })));
        let shield = p.steady[0].clone();
        assert!(shield.closed && shield.points.len() == 5, "five-sided shield");
        let centre_x = shield.points.iter().map(|q| q.x).sum::<f32>() / 5.0;
        let expect = Vec2::new(p.lo.x + 0.25 * (p.hi.x - p.lo.x), p.lo.y + 0.75 * (p.hi.y - p.lo.y));
        assert!((centre_x - expect.x).abs() < 1e-4);
        assert!(shield.points.iter().any(|q| q.y < expect.y - SHIELD), "pointed bottom below the middle");
        for t in [0.5, 3.0, 9.0] {
            assert!(p.drawing(Duration::from_secs_f32(t)).paths.contains(&shield), "steady at {t} s");
        }
    }

    #[test]
    fn foxes_ping_at_their_spots_and_decoys_anywhere_taking_turns() {
        let fox = Mark::new(Marker::Fox, 0.3, 0.6);
        let p = map(&[fox.clone(), Mark::new(Marker::Decoy, 0.0, 0.0)]);
        let spot = Vec2::new(p.lo.x + 0.3 * (p.hi.x - p.lo.x), p.lo.y + 0.6 * (p.hi.y - p.lo.y));
        for k in (0..40).step_by(2) {
            assert_eq!(p.ping_at(k), Some(spot), "fox's turn {k}");
            let d = p.ping_at(k + 1).unwrap();
            assert!(p.inside(d) && d != spot, "decoy's turn {k}");
        }
        // Switched off (found, say): no pings from it, and none at all with nothing else.
        let off = Mark { on: false, ..fox };
        assert_eq!(map(&[off.clone()]).ping_at(0), None);
        assert_eq!(map(&[off]).drawing(Duration::from_secs(3)).paths.len(), venue().outline.paths.len());
    }

    #[test]
    fn marks_saved_without_name_or_on_read_back_on() {
        let m: Mark = serde_json::from_str(r#"{"marker":"fox","x":0.2,"y":0.4}"#).unwrap();
        assert!(m.on && m.name.is_empty());
        assert_eq!(serde_json::to_string(&m).unwrap(), r#"{"marker":"fox","x":0.2,"y":0.4}"#);
    }

    #[test]
    fn rings_at_the_edge_are_cut_not_flattened() {
        let mut out = Vec::new();
        ring(Vec2::new(0.0, -0.95), 0.2, &mut out);
        assert!(!out.is_empty() && out.iter().all(|p| !p.closed), "cut into open arcs");
        assert!(out.iter().flat_map(|p| &p.points).all(|p| p.y >= -0.98));
        let flat = out.iter().flat_map(|p| &p.points).filter(|p| (p.y + 0.98).abs() < 1e-3).count();
        assert!(flat <= 2, "no flattened run along the edge");
        let mut whole = Vec::new();
        ring(Vec2::ZERO, 0.2, &mut whole);
        assert!(whole.len() == 1 && whole[0].closed);
    }

    #[test]
    fn stays_in_the_scan_budget_and_keeps_changing() {
        let mut p = venue();
        let cfg = OptimizerConfig::default();
        let worst = (0..300).map(|k| optimize(&p.drawing(Duration::from_secs_f32(k as f32 * 0.1)), &cfg).len()).max().unwrap();
        assert!(worst <= 800, "{worst} points");
        assert_ne!(p.drawing(Duration::from_secs(1)), p.drawing(Duration::from_secs_f32(1.4)));
    }
}

