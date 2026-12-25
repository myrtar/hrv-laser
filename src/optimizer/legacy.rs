//! The optimizer as it was before the frame-rate review (v0.5.0 before it), kept for
//! side-by-side measurements only.
#![allow(dead_code)]

use super::{blank_frame, OptimizerConfig};
use crate::frame::{Frame, LaserPoint};
use crate::geom::{Drawing, Polyline, Vec2};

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

/// Blanked move from `from` to `to`, eased so the mirrors accelerate and decelerate.
/// Empty if the points coincide (the stroke continues without blanking).
fn travel(from: Vec2, to: Vec2, cfg: &OptimizerConfig) -> Vec<LaserPoint> {
    let d = from.dist(to);
    if d < 1e-6 {
        return Vec::new();
    }
    // Smoothstep peaks at 1.5x the average speed; size the step count for that peak.
    let n = (1.5 * d / cfg.max_blank_step).ceil().max(1.0) as usize;
    let mut out = Vec::with_capacity(n + 2 * cfg.blank_dwell);
    out.extend(std::iter::repeat_n(LaserPoint::blank(from), cfg.blank_dwell));
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        out.push(LaserPoint::blank(from.lerp(to, eased)));
    }
    out.extend(std::iter::repeat_n(LaserPoint::blank(to), cfg.blank_dwell));
    out
}

fn draw(out: &mut Frame, path: &Polyline, cfg: &OptimizerConfig) {
    let mut pts = path.points.clone();
    if path.closed && pts.len() > 1 {
        pts.push(pts[0]);
    }
    let lit = |p: Vec2| LaserPoint::lit(p, path.intensity);
    let corner_cos = cfg.corner_angle_deg.to_radians().cos();

    out.extend(std::iter::repeat_n(lit(pts[0]), cfg.start_dwell));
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
                out.extend(std::iter::repeat_n(lit(b), cfg.corner_dwell));
            }
        }
    }
    out.extend(std::iter::repeat_n(lit(*pts.last().unwrap()), cfg.end_dwell));
}

fn is_corner(a: Vec2, b: Vec2, c: Vec2, corner_cos: f32) -> bool {
    let (u, v) = (b - a, c - b);
    let (lu, lv) = (u.len(), v.len());
    if lu < 1e-6 || lv < 1e-6 {
        return false;
    }
    (u.x * v.x + u.y * v.y) / (lu * lv) < corner_cos
}

