//! Turns a `Drawing` (strokes) into a `Frame` (timed points) the galvo can follow:
//! resamples segments to a maximum step, adds blanked travel between strokes,
//! and adds dwell points where the mirrors need time to settle.

use serde::Deserialize;

use crate::frame::{Frame, LaserPoint};
use crate::geom::{Drawing, Polyline, Vec2};

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct OptimizerConfig {
    /// Max distance between consecutive points while lit (normalized units; full width = 2.0).
    pub max_lit_step: f32,
    /// Max distance between consecutive points during blanked travel.
    pub max_blank_step: f32,
    /// Blanked points held at each end of a travel move (laser switching lag / mirror settle).
    pub blank_dwell: usize,
    /// Lit points held at the start of a stroke.
    pub start_dwell: usize,
    /// Lit points held at the end of a stroke.
    pub end_dwell: usize,
    /// Extra lit points at sharp corners.
    pub corner_dwell: usize,
    /// Direction change (degrees) above which a vertex counts as a corner.
    pub corner_angle_deg: f32,
    /// Length of the frame emitted when there is nothing to draw.
    pub empty_frame_points: usize,
}

impl Default for OptimizerConfig {
    fn default() -> Self {
        Self {
            max_lit_step: 0.02,
            max_blank_step: 0.08,
            blank_dwell: 3,
            start_dwell: 2,
            end_dwell: 2,
            corner_dwell: 3,
            corner_angle_deg: 35.0,
            empty_frame_points: 64,
        }
    }
}

pub fn blank_frame(cfg: &OptimizerConfig) -> Frame {
    vec![LaserPoint::blank(Vec2::ZERO); cfg.empty_frame_points.max(1)]
}

pub fn optimize(drawing: &Drawing, cfg: &OptimizerConfig) -> Frame {
    let paths: Vec<&Polyline> = drawing.paths.iter().filter(|p| !p.points.is_empty()).collect();
    let Some(last) = paths.last() else {
        return blank_frame(cfg);
    };

    // The frame loops, so it begins by travelling from where the previous cycle ended.
    let mut cursor = last.end().unwrap();
    let mut out = Frame::new();
    for path in paths {
        out.extend(travel(cursor, path.points[0], cfg));
        draw(&mut out, path, cfg);
        cursor = path.end().unwrap();
    }
    out
}

/// Blanked move from `from` to `to`, eased so the mirrors accelerate and decelerate.
/// Empty if the points coincide (the stroke continues without blanking).
pub fn travel(from: Vec2, to: Vec2, cfg: &OptimizerConfig) -> Vec<LaserPoint> {
    let d = from.dist(to);
    if d < 1e-6 {
        return Vec::new();
    }
    // Smoothstep peaks at 1.5x the average speed; size the step count for that peak.
    let n = (1.5 * d / cfg.max_blank_step).ceil().max(1.0) as usize;
    let mut out = Vec::with_capacity(n + 2 * cfg.blank_dwell);
    out.extend(std::iter::repeat(LaserPoint::blank(from)).take(cfg.blank_dwell));
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        out.push(LaserPoint::blank(from.lerp(to, eased)));
    }
    out.extend(std::iter::repeat(LaserPoint::blank(to)).take(cfg.blank_dwell));
    out
}

fn draw(out: &mut Frame, path: &Polyline, cfg: &OptimizerConfig) {
    let mut pts = path.points.clone();
    if path.closed && pts.len() > 1 {
        pts.push(pts[0]);
    }
    let lit = |p: Vec2| LaserPoint::lit(p, path.intensity);
    let corner_cos = cfg.corner_angle_deg.to_radians().cos();

    out.extend(std::iter::repeat(lit(pts[0])).take(cfg.start_dwell));
    for w in 1..pts.len() {
        let (a, b) = (pts[w - 1], pts[w]);
        let n = (a.dist(b) / cfg.max_lit_step).ceil().max(1.0) as usize;
        for k in 1..=n {
            out.push(lit(a.lerp(b, k as f32 / n as f32)));
        }

        let next = if w + 1 < pts.len() {
            Some(pts[w + 1])
        } else if path.closed {
            pts.get(1).copied()
        } else {
            None
        };
        if let Some(c) = next {
            if is_corner(a, b, c, corner_cos) {
                out.extend(std::iter::repeat(lit(b)).take(cfg.corner_dwell));
            }
        }
    }
    out.extend(std::iter::repeat(lit(*pts.last().unwrap())).take(cfg.end_dwell));
}

fn is_corner(a: Vec2, b: Vec2, c: Vec2, corner_cos: f32) -> bool {
    let (u, v) = (b - a, c - b);
    let (lu, lv) = (u.len(), v.len());
    if lu < 1e-6 || lv < 1e-6 {
        return false;
    }
    (u.x * v.x + u.y * v.y) / (lu * lv) < corner_cos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Polyline {
        Polyline::closed(vec![
            Vec2::new(-0.5, -0.5),
            Vec2::new(0.5, -0.5),
            Vec2::new(0.5, 0.5),
            Vec2::new(-0.5, 0.5),
        ])
    }

    #[test]
    fn empty_drawing_yields_blank_frame() {
        let cfg = OptimizerConfig::default();
        let f = optimize(&Drawing::default(), &cfg);
        assert_eq!(f.len(), cfg.empty_frame_points);
        assert!(f.iter().all(|p| !p.is_lit()));
    }

    #[test]
    fn lit_steps_respect_max_step() {
        let cfg = OptimizerConfig::default();
        let f = optimize(&Drawing { paths: vec![square()] }, &cfg);
        for w in f.windows(2) {
            if w[0].is_lit() && w[1].is_lit() {
                assert!(w[0].pos.dist(w[1].pos) <= cfg.max_lit_step + 1e-5);
            }
        }
    }

    #[test]
    fn single_closed_path_loops_without_blanking() {
        let cfg = OptimizerConfig::default();
        let f = optimize(&Drawing { paths: vec![square()] }, &cfg);
        assert!(f.iter().all(|p| p.is_lit()));
    }

    #[test]
    fn separate_paths_are_joined_by_blanked_travel() {
        let cfg = OptimizerConfig::default();
        let a = Polyline::open(vec![Vec2::new(-0.9, 0.0), Vec2::new(-0.5, 0.0)]);
        let b = Polyline::open(vec![Vec2::new(0.5, 0.0), Vec2::new(0.9, 0.0)]);
        let f = optimize(&Drawing { paths: vec![a, b] }, &cfg);
        assert!(f.iter().any(|p| !p.is_lit()));
        for w in f.windows(2) {
            assert!(w[0].pos.dist(w[1].pos) <= cfg.max_blank_step + 1e-5);
        }
    }
}
