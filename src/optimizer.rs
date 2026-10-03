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
    /// Reorder strokes (and reverse or rotate them) to shorten travel between them.
    pub reorder: bool,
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
            reorder: true,
        }
    }
}

pub fn blank_frame(cfg: &OptimizerConfig) -> Frame {
    vec![LaserPoint::blank(Vec2::ZERO); cfg.empty_frame_points.max(1)]
}

pub fn optimize(drawing: &Drawing, cfg: &OptimizerConfig) -> Frame {
    let mut paths: Vec<Polyline> = drawing.paths.iter().filter(|p| !p.points.is_empty()).cloned().collect();
    if cfg.reorder {
        paths = reorder(paths);
    }
    let Some(last) = paths.last() else {
        return blank_frame(cfg);
    };

    // The frame loops, so it begins by travelling from where the previous cycle ended.
    let mut cursor = last.end().unwrap();
    let mut out = Frame::new();
    for path in &paths {
        out.extend(travel(cursor, path.points[0], cfg));
        draw(&mut out, path, cfg);
        cursor = path.end().unwrap();
    }
    out
}

/// Shortens travel between strokes: greedy nearest-neighbour, then 2-opt.
fn reorder(paths: Vec<Polyline>) -> Vec<Polyline> {
    let mut paths = nearest_neighbour(paths);
    two_opt(&mut paths);
    paths
}

/// Greedy ordering starting from the first path. Open paths may be reversed;
/// closed paths may start at any vertex.
fn nearest_neighbour(mut remaining: Vec<Polyline>) -> Vec<Polyline> {
    enum Entry {
        Forward,
        Reverse,
        Rotate(usize),
    }
    let mut out = Vec::with_capacity(remaining.len());
    let Some(first) = remaining.first() else { return out };
    let mut cursor = first.points[0];
    while !remaining.is_empty() {
        let d2 = |p: Vec2| (p.x - cursor.x).powi(2) + (p.y - cursor.y).powi(2);
        let mut best = (0, f32::MAX, Entry::Forward);
        for (i, path) in remaining.iter().enumerate() {
            if path.closed {
                for (k, &v) in path.points.iter().enumerate() {
                    if d2(v) < best.1 {
                        best = (i, d2(v), Entry::Rotate(k));
                    }
                }
            } else {
                if d2(path.points[0]) < best.1 {
                    best = (i, d2(path.points[0]), Entry::Forward);
                }
                if d2(*path.points.last().unwrap()) < best.1 {
                    best = (i, d2(*path.points.last().unwrap()), Entry::Reverse);
                }
            }
        }
        let mut path = remaining.swap_remove(best.0);
        match best.2 {
            Entry::Forward => {}
            Entry::Reverse => path.points.reverse(),
            Entry::Rotate(k) => path.points.rotate_left(k),
        }
        cursor = path.end().unwrap();
        out.push(path);
    }
    out
}

/// Repeatedly reverses runs of strokes (and each stroke's direction) wherever that
/// shortens the cyclic tour. Fixes the long jumps greedy ordering leaves at the end.
fn two_opt(paths: &mut [Polyline]) {
    let n = paths.len();
    if n < 3 {
        return;
    }
    let entry = |p: &Polyline| p.points[0];
    let exit = |p: &Polyline| p.end().unwrap();
    for _ in 0..50 {
        let mut improved = false;
        for i in 0..n {
            for j in i + 1..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let before = exit(&paths[(i + n - 1) % n]);
                let after = entry(&paths[(j + 1) % n]);
                let old = before.dist(entry(&paths[i])) + exit(&paths[j]).dist(after);
                let new = before.dist(exit(&paths[j])) + entry(&paths[i]).dist(after);
                if new < old - 1e-6 {
                    paths[i..=j].reverse();
                    for p in &mut paths[i..=j] {
                        reverse_direction(p);
                    }
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
}

/// Traces the same stroke backwards. A closed stroke keeps its starting vertex.
fn reverse_direction(p: &mut Polyline) {
    p.points.reverse();
    if p.closed {
        p.points.rotate_right(1);
    }
}

/// Total blanked travel distance through a frame, including the wrap back to the start.
#[cfg(test)]
fn travel_length(paths: &[Polyline]) -> f32 {
    let mut cursor = paths.last().unwrap().end().unwrap();
    let mut total = 0.0;
    for p in paths {
        total += cursor.dist(p.points[0]);
        cursor = p.end().unwrap();
    }
    total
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
    fn reorder_reverses_and_interleaves_to_cut_travel() {
        let row = |y: f32, rev: bool| {
            let (a, b) = (Vec2::new(-0.8, y), Vec2::new(0.8, y));
            Polyline::open(if rev { vec![b, a] } else { vec![a, b] })
        };
        // Scrambled order, all drawn left-to-right: lots of travel.
        let paths = vec![row(0.6, false), row(-0.6, false), row(0.2, false), row(-0.2, false)];
        let before = travel_length(&paths);
        let after = reorder(paths);
        assert_eq!(after.len(), 4);
        assert!(travel_length(&after) < before / 2.0, "{} -> {}", before, travel_length(&after));
    }

    #[test]
    fn two_opt_never_lengthens_and_keeps_every_stroke() {
        use crate::source::Source;
        let drawing = crate::source::Text::new("HRV LASER", false, &Default::default())
            .drawing(std::time::Duration::ZERO);
        let greedy = nearest_neighbour(drawing.paths.clone());
        let mut improved = greedy.clone();
        two_opt(&mut improved);
        assert_eq!(improved.len(), drawing.paths.len());
        assert!(travel_length(&improved) <= travel_length(&greedy) + 1e-4);
        let lit = |ps: &[Polyline]| -> f32 {
            ps.iter().map(|p| p.points.windows(2).map(|w| w[0].dist(w[1])).sum::<f32>()).sum()
        };
        assert!((lit(&improved) - lit(&drawing.paths)).abs() < 1e-3);
    }

    #[test]
    fn reverse_direction_keeps_closed_start() {
        let mut sq = square();
        let start = sq.points[0];
        reverse_direction(&mut sq);
        assert_eq!(sq.points[0], start);
        assert_eq!(sq.points[1], Vec2::new(-0.5, 0.5));
    }

    #[test]
    fn reorder_rotates_closed_paths_to_nearest_vertex() {
        let a = Polyline::open(vec![Vec2::new(-0.9, 0.0), Vec2::new(0.4, 0.5)]);
        let sq = square();
        let out = reorder(vec![a, sq]);
        assert_eq!(out[1].points[0], Vec2::new(0.5, 0.5));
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
