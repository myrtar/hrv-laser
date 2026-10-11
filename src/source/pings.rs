//! A map with "pings": an SVG outline (a venue floorplan) with ripples popping up at random
//! places inside it, one every 1.5-2 s, like clues to where a fox just transmitted.
//! Positions and timing come from the clock, so the preview, the scope and the laser agree.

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

/// What marks the contest booth on the map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Marker {
    /// The club shield, simplest outline: flat top, straight sides, pointed bottom.
    #[default]
    Shield,
    Dot,
}

/// Where the contest booth is, as fractions of the map's width (from the left) and height
/// (from the bottom), so it stays put on the floorplan whatever size the map is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Booth {
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub marker: Marker,
}

const SHIELD: f32 = 0.05;

pub struct Pings {
    name: String,
    booth: Option<Polyline>,
    outline: Drawing,
    /// The closed shapes pings must land inside (even-odd, so holes stay empty).
    areas: Vec<Vec<Vec2>>,
    lo: Vec2,
    hi: Vec2,
}

impl Pings {
    /// `outline`: the map, already fitted to the field. It's drawn at MAP_SCALE so ripples
    /// near its edge have room to spread. `booth`: an optional marker, steady on the map.
    pub fn new(name: String, outline: Drawing, booth: Option<Booth>) -> Result<Self> {
        let outline = outline.scaled(MAP_SCALE);
        let areas: Vec<Vec<Vec2>> = outline.paths.iter().filter(|p| p.closed && p.points.len() > 2).map(|p| p.points.clone()).collect();
        if areas.is_empty() {
            bail!("{name} has no closed outline for the pings to land inside");
        }
        let all = areas.iter().flatten();
        let lo = all.clone().fold(Vec2::new(f32::MAX, f32::MAX), |a, p| Vec2::new(a.x.min(p.x), a.y.min(p.y)));
        let hi = all.fold(Vec2::new(f32::MIN, f32::MIN), |a, p| Vec2::new(a.x.max(p.x), a.y.max(p.y)));
        let booth = booth.map(|b| {
            let at = Vec2::new(lo.x + b.x.clamp(0.0, 1.0) * (hi.x - lo.x), lo.y + b.y.clamp(0.0, 1.0) * (hi.y - lo.y));
            marker(at, b.marker)
        });
        Ok(Self { name, booth, outline, areas, lo, hi })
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

    /// Where ping `k` lands: a random point of the bounding box, tried until one is inside.
    pub fn spot(&self, k: u64) -> Vec2 {
        for attempt in 0..200 {
            let seed = k * 1000 + attempt;
            let p = Vec2::new(self.lo.x + rand01(seed * 2) * (self.hi.x - self.lo.x), self.lo.y + rand01(seed * 2 + 1) * (self.hi.y - self.lo.y));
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

/// The booth marker centred on `at`.
fn marker(at: Vec2, kind: Marker) -> Polyline {
    let s = SHIELD;
    let pts = match kind {
        // Five sides: top, two straight sides, two edges meeting at the point.
        Marker::Shield => vec![Vec2::new(-s, s), Vec2::new(s, s), Vec2::new(s, -0.2 * s), Vec2::new(0.0, -1.2 * s), Vec2::new(-s, -0.2 * s)],
        Marker::Dot => (0..8).map(|i| Vec2::new(0.012, 0.0).rotate(TAU * i as f32 / 8.0)).collect(),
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

    fn drawing(&mut self, t: Duration) -> Drawing {
        let t = t.as_secs_f32();
        let mut paths = self.outline.paths.clone();
        paths.extend(self.booth.clone());
        for (k, start) in Self::live(t) {
            let at = self.spot(k);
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
        Pings::new("lvcc.svg".into(), svg.into_drawing(), None).unwrap()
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
        let svg = SvgSource::from_data(include_bytes!("../../examples/lvcc.svg"), "lvcc.svg".into(), &SvgConfig::default()).unwrap();
        let booth = Booth { x: 0.25, y: 0.75, marker: Marker::Shield };
        let mut p = Pings::new("lvcc.svg".into(), svg.into_drawing(), Some(booth)).unwrap();
        let shield = p.booth.clone().unwrap();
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

