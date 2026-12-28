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
    /// Extra lit points at sharp corners. Until the corners are calibrated, that is
    /// (`calibrated_dwell`).
    pub corner_dwell: usize,
    /// Direction change (degrees) above which a vertex counts as a corner.
    pub corner_angle_deg: f32,
    /// Length of the frame emitted when there is nothing to draw.
    pub empty_frame_points: usize,
    /// Reorder strokes (and reverse or rotate them) to shorten travel between them.
    pub reorder: bool,
    /// Scale each corner's dwell with how sharply it turns: a hairpin gets `corner_dwell`,
    /// a gentler corner fewer (the mirrors' change of speed grows with the sine of half the
    /// turn). False: every corner gets `corner_dwell`.
    pub corner_by_angle: bool,
    /// A frame that would refresh slower than this (at the output's points a second) is
    /// drawn with a faster beam, just enough to make it, up to `max_speedup` times the
    /// usual lit step: a dimmer frame rather than a flickering one. 0 = off.
    pub min_refresh_hz: f32,
    /// The most a frame's lit step may be stretched to make `min_refresh_hz`.
    pub max_speedup: f32,
    /// The corner dwell measured on these galvos (the calibration's `corner_points`): what it
    /// takes to come out sharp. Smoothing then runs every corner from this at 0 down to
    /// `SOFT_CORNER` of it at 1. None: `corner_dwell` throughout. Not a config setting here.
    #[serde(skip)]
    pub calibrated_dwell: Option<usize>,
}

impl OptimizerConfig {
    /// With the corner dwell the calibration measured, if it has.
    pub fn calibrated(&self, cal: &crate::calibration::Calibration) -> Self {
        Self { calibrated_dwell: cal.corner_points.map(usize::from), ..self.clone() }
    }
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
            corner_by_angle: true,
            min_refresh_hz: 30.0,
            max_speedup: 2.0,
            calibrated_dwell: None,
        }
    }
}

pub fn blank_frame(cfg: &OptimizerConfig) -> Frame {
    vec![LaserPoint::blank(Vec2::ZERO); cfg.empty_frame_points.max(1)]
}

/// How much the beam may round a drawing off to draw it faster, 0 to 1 (an item's
/// "Smoothed %"). 0 = slow and sharp, as the show drew before v0.5: every vertex hit
/// exactly, the full corner dwell at every corner, never sped up. 1 = smooth and fast: an
/// exact point only every `MAX_TURN_DEG` of bend, gentle corners dwelling less (with
/// `corner_by_angle`; on calibrated galvos every corner, see `SOFT_CORNER`), and heavy frames
/// sped up as far as `max_speedup`. Between, each of the three goes part way.
pub const SMOOTHEST: f32 = 1.0;

/// A fully smoothed corner's dwell, as a share of the calibrated (sharp) one. A share, so
/// 100 % rounds off about as much on quick galvos as on slow ones.
const SOFT_CORNER: f32 = 0.3;

/// How a frame is drawn: its lit step, and how far `smoothing` lets it round things off.
#[derive(Clone, Copy)]
struct Style {
    step: f32,
    smoothing: f32,
}

/// The frame for a drawing, at the configured beam speed (no refresh floor), fully smoothed.
/// The show uses `optimize_for`; tests and cost measurements use this.
#[cfg_attr(not(test), allow(dead_code))]
pub fn optimize(drawing: &Drawing, cfg: &OptimizerConfig) -> Frame {
    render(&plan(drawing, cfg), cfg, Style { step: cfg.max_lit_step, smoothing: SMOOTHEST })
}

/// The frame for a drawing sent at `pps`, smoothed by `smoothing` (0 to 1, see `SMOOTHEST`).
/// A frame that would refresh slower than `min_refresh_hz` gets a faster beam, up to
/// `max_speedup` when fully smoothed (none at 0).
pub fn optimize_for(drawing: &Drawing, cfg: &OptimizerConfig, pps: u32, smoothing: f32) -> Frame {
    optimize_planned(&plan(drawing, cfg), cfg, pps, smoothing)
}

/// As `optimize_for`, for strokes already put in order by `plan`.
fn optimize_planned(paths: &[Polyline], cfg: &OptimizerConfig, pps: u32, smoothing: f32) -> Frame {
    let smoothing = if smoothing.is_finite() { smoothing.clamp(0.0, SMOOTHEST) } else { SMOOTHEST };
    let style = |speedup: f32| Style { step: cfg.max_lit_step * speedup, smoothing };
    let frame = render(paths, cfg, style(1.0));
    let max_speedup = 1.0 + (cfg.max_speedup - 1.0) * smoothing;
    if cfg.min_refresh_hz <= 0.0 || max_speedup <= 1.0 {
        return frame;
    }
    let budget = (pps as f32 / cfg.min_refresh_hz) as usize;
    if frame.len() <= budget {
        return frame;
    }
    // Only the lit movement scales with the step; dwell and travel stay as they are. Each
    // run rounds its point count up, so it can take another pass or two to get under.
    let mut speedup = 1.0f32;
    let mut best = frame;
    for _ in 0..6 {
        let moving = best.windows(2).filter(|w| w[1].is_lit() && w[0].pos.dist(w[1].pos) >= 1e-6).count().max(1);
        let fixed = best.len().saturating_sub(moving);
        let need = if budget > fixed { moving as f32 / (budget - fixed) as f32 } else { f32::MAX };
        speedup = (speedup * need.max(1.02)).min(max_speedup);
        best = render(paths, cfg, style(speedup));
        if best.len() <= budget || speedup >= max_speedup {
            break;
        }
    }
    best
}

/// The refresh rate (pps ÷ frame points) each drawing would get at every size in `sizes`
/// (× its own size) and smoothing in `smoothings`: `[smoothing][size]`, the slowest of the
/// drawings (moments of a moving slide) in each cell. Exact, not modelled: every cell is
/// the frame the show would send. Scaling doesn't change the stroke order, so each drawing
/// is planned once; rows are shared among the cores, leaving one for the show.
pub fn refresh_grid(drawings: &[Drawing], cfg: &OptimizerConfig, pps: u32, sizes: &[f32], smoothings: &[f32]) -> Vec<Vec<f32>> {
    let planned: Vec<Vec<Polyline>> = drawings.iter().map(|d| plan(d, cfg)).collect();
    let row = |smoothing: f32| -> Vec<f32> {
        sizes
            .iter()
            .map(|&k| {
                planned
                    .iter()
                    .map(|paths| {
                        let scaled: Vec<Polyline> = if k == 1.0 { paths.clone() } else { Drawing { paths: paths.clone() }.scaled(k).paths };
                        pps as f32 / optimize_planned(&scaled, cfg, pps, smoothing).len().max(1) as f32
                    })
                    .fold(f32::INFINITY, f32::min)
            })
            .collect()
    };
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1)).min(smoothings.len().max(1));
    let mut rows: Vec<Vec<f32>> = vec![Vec::new(); smoothings.len()];
    std::thread::scope(|scope| {
        for (w, chunk) in rows.chunks_mut(smoothings.len().div_ceil(workers).max(1)).enumerate() {
            let first = w * smoothings.len().div_ceil(workers).max(1);
            let row = &row;
            scope.spawn(move || {
                for (i, out) in chunk.iter_mut().enumerate() {
                    *out = row(smoothings[first + i]);
                }
            });
        }
    });
    rows
}

/// Where a frame's drawing starts: its first lit point (0 if it has none). Before it is
/// the travel from the frame's own end, for when it loops; a fresh frame can skip it.
pub fn entry(frame: &Frame) -> usize {
    frame.iter().position(LaserPoint::is_lit).unwrap_or(0)
}

/// The strokes in the order they'll be drawn.
fn plan(drawing: &Drawing, cfg: &OptimizerConfig) -> Vec<Polyline> {
    let paths: Vec<Polyline> = drawing.paths.iter().filter(|p| !p.points.is_empty()).cloned().collect();
    if cfg.reorder { reorder(paths) } else { paths }
}

/// Draws the planned strokes with lit points at most `style.step` apart.
fn render(paths: &[Polyline], cfg: &OptimizerConfig, style: Style) -> Frame {
    let Some(last) = paths.last() else {
        return blank_frame(cfg);
    };

    // The frame loops, so it begins by travelling from where the previous cycle ended.
    let mut cursor = last.end().unwrap();
    let mut out = Frame::new();
    // The direction the beam was last moving lit, while it hasn't blanked since. At the
    // top of the frame that's the last stroke's, when the loop closes without a jump (a
    // lone circle, the meter's polygon): its seam is then a corner like any other.
    let mut heading: Option<Vec2> = if cursor.dist(paths[0].points[0]) < JOIN_EPS { exit_dir(last) } else { None };
    let n = paths.len();
    for (i, path) in paths.iter().enumerate() {
        if cursor.dist(path.points[0]) >= JOIN_EPS {
            out.extend(travel(cursor, path.points[0], cfg));
            heading = None;
        }
        let next_start = paths[(i + 1) % n].points[0];
        let ends = Ends {
            blank_before: heading.is_none(),
            blank_after: path.end().unwrap().dist(next_start) >= JOIN_EPS,
            heading,
        };
        heading = draw(&mut out, path, cfg, style, ends);
        cursor = path.end().unwrap();
    }
    out
}

/// The direction a stroke leaves its end in (for a closed one, round into its start).
fn exit_dir(p: &Polyline) -> Option<Vec2> {
    let end = p.end()?;
    let before = if p.closed { p.points.iter().rev().find(|q| q.dist(end) >= 1e-6) } else { p.points.iter().rev().skip(1).find(|q| q.dist(end) >= 1e-6) };
    before.map(|&b| (end - b) * (1.0 / b.dist(end)))
}

/// Strokes meeting closer than this are drawn as one: no blanking, no dwell between.
const JOIN_EPS: f32 = 1e-4;
/// Gentle bends add up: past this much turning since the last exact point, the next
/// vertex is drawn exactly (without a dwell), so a tight curve keeps its shape. Fully
/// smoothed, that is; less smoothing scales it down, to every vertex at 0. (30°
/// measurably rounded tight curves through a model galvo; 15° tracks like the old
/// point-per-vertex drawing did.)
const MAX_TURN_DEG: f32 = 15.0;

/// How a stroke meets what's around it.
#[derive(Clone, Copy)]
struct Ends {
    /// It starts after blanked travel (else it carries on from the last stroke's end).
    blank_before: bool,
    /// It's followed by blanked travel.
    blank_after: bool,
    /// The direction the beam arrives in, when it carries on from the last stroke.
    heading: Option<Vec2>,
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
            Entry::Reverse => path.reverse(),
            Entry::Rotate(k) => path.rotate_left(k),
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
    p.reverse();
    if p.closed {
        p.rotate_right(1);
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
    out.extend(std::iter::repeat_n(LaserPoint::blank(from), cfg.blank_dwell));
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        out.push(LaserPoint::blank(from.lerp(to, eased)));
    }
    out.extend(std::iter::repeat_n(LaserPoint::blank(to), cfg.blank_dwell));
    out
}

/// Draws one stroke lit. Points are spaced evenly along it, at most `style.step` apart,
/// whatever its vertices: dense vertices (small text, flattened curves) cost no extra
/// points. Corners (turns past `corner_angle_deg`) are hit exactly and dwelt on; gentle
/// bends are hit exactly once they add up to `MAX_TURN_DEG` (scaled by the smoothing), so
/// curves stay curves. Start
/// and end dwell only where the beam blanks. Returns the direction it leaves in.
fn draw(out: &mut Frame, path: &Polyline, cfg: &OptimizerConfig, style: Style, ends: Ends) -> Option<Vec2> {
    // The vertices (repeats dropped), and the extra points to hold at each (`holds`).
    let mut pts: Vec<Vec2> = Vec::with_capacity(path.points.len() + 1);
    let mut held: Vec<usize> = Vec::with_capacity(path.points.len() + 1);
    for (i, &p) in path.points.iter().enumerate() {
        if pts.last().is_none_or(|q: &Vec2| q.dist(p) >= 1e-6) {
            pts.push(p);
            held.push(0);
        }
        let extra: usize = path.holds.iter().filter(|h| h.0 == i).map(|h| h.1 as usize).sum();
        *held.last_mut().unwrap() += extra;
    }
    if path.closed && pts.len() > 1 {
        if pts[0].dist(*pts.last().unwrap()) < 1e-6 {
            pts.pop();
            let extra = held.pop().unwrap_or(0);
            held[0] += extra;
        }
        if pts.len() > 1 {
            // Round to the start again; its hold was had on the way out.
            pts.push(pts[0]);
            held.push(0);
        }
    }
    let lit = |p: Vec2| LaserPoint::lit(p, path.intensity);
    if pts.len() == 1 {
        // A dot: held, so it shows.
        out.extend(std::iter::repeat_n(lit(pts[0]), (cfg.start_dwell + cfg.end_dwell).max(1) + held[0]));
        return None;
    }
    // A stroke with its own dwells has no corners as far as `corner` goes (no turn is this
    // sharp); its held vertices are still hit exactly.
    let corner_cos = if path.own_dwell { -2.0 } else { cfg.corner_angle_deg.to_radians().cos() };
    // Unsmoothed, any bend at all (beyond rounding error) makes the next vertex exact.
    let soft_cos = if style.smoothing > 0.0 { (MAX_TURN_DEG * style.smoothing).to_radians().cos() } else { 1.0 - 1e-6 };
    let dir = |a: Vec2, b: Vec2| (b - a) * (1.0 / a.dist(b));

    if ends.blank_before {
        out.extend(std::iter::repeat_n(lit(pts[0]), cfg.start_dwell));
    } else if let Some(h) = ends.heading {
        // Carrying on from the last stroke: its end is a corner like any other.
        corner(out, h, dir(pts[0], pts[1]), corner_cos, cfg, style, lit(pts[0]));
    }
    out.extend(std::iter::repeat_n(lit(pts[0]), held[0]));

    // Runs between exact points; each is spaced evenly. A run ends at a corner, or where
    // the path has turned `MAX_TURN_DEG` from the direction the run set out in.
    let mut run: Vec<Vec2> = vec![pts[0]];
    let mut run_dir = dir(pts[0], pts[1]);
    for w in 1..pts.len() {
        let (a, b) = (pts[w - 1], pts[w]);
        run.push(b);
        // A closed stroke's seam is the next stroke's business: a corner with whatever
        // carries on from it, or the end dwell before blanking.
        let next = pts.get(w + 1).copied();
        let in_dir = dir(a, b);
        let (hard, soft) = match next {
            Some(c) => {
                let out_dir = dir(b, c);
                let cos = in_dir.x * out_dir.x + in_dir.y * out_dir.y;
                (cos < corner_cos, run_dir.x * out_dir.x + run_dir.y * out_dir.y < soft_cos)
            }
            None => (false, false),
        };
        let last = w + 1 == pts.len();
        if hard || soft || last || held[w] > 0 {
            spaced(out, &run, style.step, lit);
            if hard {
                corner(out, in_dir, dir(b, next.unwrap()), corner_cos, cfg, style, lit(b));
            }
            out.extend(std::iter::repeat_n(lit(b), held[w]));
            run.clear();
            run.push(b);
            if let Some(c) = next {
                run_dir = dir(b, c);
            }
        }
    }
    let leave = dir(pts[pts.len() - 2], pts[pts.len() - 1]);
    if ends.blank_after {
        // A closed stroke's seam is a corner too, though the beam leaves it blanked: the
        // mirrors need its dwell to get round it before the laser goes off.
        if path.closed {
            corner(out, leave, dir(pts[0], pts[1]), corner_cos, cfg, style, lit(pts[0]));
        }
        out.extend(std::iter::repeat_n(lit(*pts.last().unwrap()), cfg.end_dwell));
    }
    Some(leave)
}

/// Points along `run` (its first point already drawn), evenly spaced at most `step` apart,
/// the last exactly on its end.
fn spaced(out: &mut Frame, run: &[Vec2], step: f32, lit: impl Fn(Vec2) -> LaserPoint) {
    let length: f32 = run.windows(2).map(|w| w[0].dist(w[1])).sum();
    let n = (length / step).ceil().max(1.0) as usize;
    let gap = length / n as f32;
    let (mut seg, mut at) = (0usize, 0.0f32); // segment, and distance along it
    for _ in 1..n {
        let mut want = gap;
        // Walk `want` further along the run.
        loop {
            let len = run[seg].dist(run[seg + 1]);
            if at + want <= len || seg + 2 == run.len() {
                at = (at + want).min(len);
                break;
            }
            want -= len - at;
            at = 0.0;
            seg += 1;
        }
        let len = run[seg].dist(run[seg + 1]).max(1e-9);
        out.push(lit(run[seg].lerp(run[seg + 1], at / len)));
    }
    out.push(lit(*run.last().unwrap()));
}

/// The dwell at a corner from direction `u` to `v` (unit vectors), if it is one.
fn corner(out: &mut Frame, u: Vec2, v: Vec2, corner_cos: f32, cfg: &OptimizerConfig, style: Style, at: LaserPoint) {
    let cos = (u.x * v.x + u.y * v.y).clamp(-1.0, 1.0);
    if cos >= corner_cos {
        return;
    }
    let full = match cfg.calibrated_dwell {
        Some(sharp) => sharp as f32 * (1.0 - (1.0 - SOFT_CORNER) * style.smoothing),
        None => cfg.corner_dwell as f32,
    };
    let n = if cfg.corner_by_angle {
        // sin(θ/2) = √((1 − cos θ) / 2): 1 for a hairpin, 0.71 at 90°, 0.3 at 35°. Rounded
        // up: measured through a model galvo, rounding to nearest cost too much accuracy.
        // Less smoothing moves every corner towards the full dwell.
        let half_sin = ((1.0 - cos) / 2.0).sqrt();
        let share = half_sin + (1.0 - style.smoothing) * (1.0 - half_sin);
        // (Less a hair: 10 × 0.3 is 3, not a rounding error over it.)
        ((full * share - 1e-3).ceil() as usize).max(1)
    } else {
        (full - 1e-3).ceil() as usize
    };
    out.extend(std::iter::repeat_n(at, n));
}

#[cfg(test)]
mod legacy;
#[cfg(test)]
mod report;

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

    /// Extra points held at `at`.
    fn held(f: &Frame, at: Vec2) -> usize {
        f.windows(2).filter(|w| w.iter().all(|p| p.is_lit() && p.pos.dist(at) < 1e-4)).count()
    }

    /// Up and over: turns by `deg` at the origin.
    fn bend(deg: f32) -> Drawing {
        let out = Vec2::new(0.5, 0.0).rotate(deg.to_radians());
        Drawing { paths: vec![Polyline::open(vec![Vec2::new(-0.5, 0.0), Vec2::ZERO, out])] }
    }

    #[test]
    fn smoothing_runs_calibrated_corners_from_sharp_to_round() {
        let cal = |n| OptimizerConfig { calibrated_dwell: Some(n), ..OptimizerConfig::default() };
        let at = |cfg: &OptimizerConfig, deg: f32| [0.0, 0.25, 0.5, 0.75, 1.0].map(|s| held(&optimize_for(&bend(deg), cfg, 20_000, s), Vec2::ZERO));
        assert_eq!(at(&cal(10), 90.0), [10, 8, 6, 4, 3], "every step of the slider shows on a right angle");
        assert_eq!(at(&cal(10), 180.0 - 1.0), [10, 9, 7, 5, 3]);
        assert_eq!(at(&cal(10), 40.0)[0], 10, "sharp is sharp, whatever the angle");
        assert_eq!(at(&cal(4), 90.0), [4, 4, 3, 2, 1], "quick galvos: the same idea, fewer points");
        assert_eq!(at(&cal(1), 90.0), [1; 5], "never none");
        // Not measured: as it was before there was anything to measure.
        assert_eq!(at(&OptimizerConfig::default(), 90.0), [3; 5]);
    }

    /// The corners pattern through model galvos: how far each tooth's tip falls short of the
    /// line, in % of the field's width.
    fn shortfalls(w: f32) -> Vec<f32> {
        use crate::source::{test_pattern::{TestPattern, CORNER_TEETH}, Source};
        let d = TestPattern::parse("corners").unwrap().drawing(std::time::Duration::ZERO);
        // Whatever the settings say, the pattern's own dwells are used.
        let cfg = OptimizerConfig { corner_dwell: 9, calibrated_dwell: Some(33), ..OptimizerConfig::default() };
        let f = optimize_for(&d, &cfg, 20_000, 0.0);
        let mut best = [f32::MAX; CORNER_TEETH.len()];
        let line = f.iter().filter(|p| p.is_lit() && (p.pos.y - 0.2).abs() < 1e-4 && p.pos.x < -0.71).count();
        assert!(line > 0, "the line sticks out past the first tooth");
        for (i, &n) in CORNER_TEETH.iter().enumerate() {
            let tip = Vec2::new(-0.7 + 0.2 * i as f32, 0.2);
            assert_eq!(held(&f, tip), usize::from(n), "tooth {i}");
        }
        // The comb alone, so the line's own light doesn't count.
        let comb = Drawing { paths: vec![d.paths[0].clone()] };
        let f = optimize_for(&comb, &cfg, 20_000, 0.0);
        let (mut y, mut v) = (f[0].pos, Vec2::ZERO);
        for _ in 0..3 {
            for p in &f {
                for _ in 0..20 {
                    let h = 1.0 / 20_000.0 / 20.0;
                    v = v + ((p.pos - y) * (w * w) - v * (1.6 * w)) * h;
                    y = y + v * h;
                    for (i, b) in best.iter_mut().enumerate() {
                        *b = b.min(y.dist(Vec2::new(-0.7 + 0.2 * i as f32, 0.2)) * 50.0);
                    }
                }
            }
        }
        best.to_vec()
    }

    #[test]
    fn the_corners_pattern_tells_quick_galvos_from_slow_ones() {
        // The first tooth whose tip comes within half a percent of the field of the line:
        // about what the eye can't tell from touching.
        let first = |w: f32| {
            let s = shortfalls(w);
            assert!(s.windows(2).all(|p| p[1] <= p[0] + 0.02), "each tooth reaches at least as far as the last: {s:?}");
            println!("w {w}: {s:.2?}");
            s.iter().position(|&m| m < 0.5)
        };
        let (quick, middling, slow) = (first(13_333.0), first(5_000.0), first(3_000.0));
        assert!(quick < middling && middling < slow && slow.is_some(), "{quick:?} {middling:?} {slow:?}");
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

    fn circle(r: f32, n: usize) -> Polyline {
        Polyline::closed((0..n).map(|i| Vec2::new(r, 0.0).rotate(std::f32::consts::TAU * i as f32 / n as f32)).collect())
    }

    #[test]
    fn dense_vertices_cost_no_extra_points() {
        let cfg = OptimizerConfig::default();
        // The same circle with 40 and 2000 vertices: points by length, not by vertex.
        let coarse = optimize(&Drawing { paths: vec![circle(0.3, 40)] }, &cfg);
        let fine = optimize(&Drawing { paths: vec![circle(0.3, 2000)] }, &cfg);
        let around = (std::f32::consts::TAU * 0.3 / cfg.max_lit_step).ceil() as usize;
        assert!(fine.len() <= around + 12, "{} points for a circle needing ~{around}", fine.len());
        assert!(fine.len().abs_diff(coarse.len()) <= 12, "{} vs {}", fine.len(), coarse.len());
        // Even spacing, never over the step.
        for w in fine.windows(2) {
            assert!(w[0].pos.dist(w[1].pos) <= cfg.max_lit_step + 1e-5);
        }
    }

    #[test]
    fn a_tight_curve_keeps_its_shape() {
        // A tiny circle shorter than a few steps still gets a point every 30 degrees.
        let cfg = OptimizerConfig::default();
        let f = optimize(&Drawing { paths: vec![circle(0.02, 64)] }, &cfg);
        // Consecutive points never more than about MAX_TURN_DEG (and a vertex) apart round it.
        for w in f.windows(2) {
            let (a, b) = (w[0].pos, w[1].pos);
            let turn = (a.x * b.x + a.y * b.y) / (a.len() * b.len());
            assert!(turn.clamp(-1.0, 1.0).acos().to_degrees() <= MAX_TURN_DEG + 6.0, "{:?}", f);
        }
        assert!(f.len() >= 10, "{} points", f.len());
    }

    #[test]
    fn strokes_that_meet_carry_on_without_stopping() {
        let cfg = OptimizerConfig::default();
        // Two halves of a straight line, and of a right angle.
        let (a, m, b, c) = (Vec2::new(-0.5, 0.0), Vec2::new(0.0, 0.0), Vec2::new(0.5, 0.0), Vec2::new(0.0, 0.5));
        let held_at = |f: &Frame, p: Vec2| f.iter().filter(|q| q.is_lit() && q.pos.dist(p) < 1e-6).count();
        let straight = optimize(&Drawing { paths: vec![Polyline::open(vec![a, m]), Polyline::open(vec![m, b])] }, &cfg);
        assert_eq!(held_at(&straight, m), 1, "no stop where a line continues");
        let bent = optimize(&Drawing { paths: vec![Polyline::open(vec![a, m]), Polyline::open(vec![m, c])] }, &cfg);
        assert_eq!(held_at(&bent, m), 1 + 3, "a right angle where they meet gets its corner dwell, no more");
        // No blanking between them either: one lit run.
        let lit_run = straight.iter().skip_while(|p| !p.is_lit()).take_while(|p| p.is_lit()).count();
        assert_eq!(lit_run, straight.iter().filter(|p| p.is_lit()).count());
    }

    #[test]
    fn corners_dwell_by_how_sharply_they_turn() {
        let cfg = OptimizerConfig::default();
        let held = |deg: f32, cfg: &OptimizerConfig| {
            let turn = Vec2::new(0.5, 0.0).rotate(deg.to_radians()); // the beam turns by `deg`
            let f = optimize(&Drawing { paths: vec![Polyline::open(vec![Vec2::new(-0.5, 0.0), Vec2::ZERO, turn])] }, cfg);
            f.iter().filter(|q| q.is_lit() && q.pos.dist(Vec2::ZERO) < 1e-6).count() - 1
        };
        assert_eq!(held(20.0, &cfg), 0, "under the corner angle: none");
        assert_eq!(held(38.0, &cfg), 1);
        assert_eq!(held(60.0, &cfg), 2);
        assert_eq!(held(90.0, &cfg), 3, "rounded up: a right angle keeps the full dwell");
        assert_eq!(held(180.0, &cfg), 3, "a hairpin: the full corner_dwell");
        let flat = OptimizerConfig { corner_by_angle: false, ..cfg.clone() };
        assert_eq!(held(38.0, &flat), 3);
    }

    #[test]
    fn a_heavy_frame_speeds_up_to_the_refresh_floor_and_no_further() {
        let cfg = OptimizerConfig::default();
        let pps = 20_000;
        // Light: untouched.
        let light = Drawing { paths: vec![circle(0.3, 64)] };
        assert_eq!(optimize_for(&light, &cfg, pps, SMOOTHEST), optimize(&light, &cfg));
        // Heavy (about 20 Hz as drawn): brought to the 30 Hz floor.
        let heavy = Drawing { paths: (0..6).map(|i| circle(0.15 + 0.12 * i as f32, 64)).collect() };
        let slow = optimize(&heavy, &cfg).len();
        let budget = (pps as f32 / cfg.min_refresh_hz) as usize;
        assert!(slow > budget, "{slow}");
        let fast = optimize_for(&heavy, &cfg, pps, SMOOTHEST);
        assert!(fast.len() <= budget, "{} > {budget}", fast.len());
        for w in fast.windows(2) {
            assert!(!w[1].is_lit() || w[0].pos.dist(w[1].pos) <= cfg.max_lit_step * cfg.max_speedup + 1e-5);
        }
        // Far too heavy: capped at max_speedup, however slow it stays.
        let huge = Drawing { paths: (0..40).map(|i| circle(0.05 + 0.02 * i as f32, 64)).collect() };
        let capped = optimize_for(&huge, &cfg, pps, SMOOTHEST);
        let cap = optimize(&huge, &OptimizerConfig { max_lit_step: cfg.max_lit_step * cfg.max_speedup, ..cfg.clone() });
        assert_eq!(capped.len(), cap.len());
        // Off.
        let off = OptimizerConfig { min_refresh_hz: 0.0, ..cfg.clone() };
        assert_eq!(optimize_for(&heavy, &off, pps, SMOOTHEST).len(), slow);
    }

    #[test]
    fn smoothing_trades_sharpness_for_points() {
        let cfg = OptimizerConfig::default();
        let pps = 20_000;
        let lit_at = |f: &Frame, p: Vec2| f.iter().filter(|q| q.is_lit() && q.pos.dist(p) < 1e-6).count();
        // A gentle zig-zag: each vertex bends 8°, under the corner angle and under 15°.
        let zig: Vec<Vec2> = (0..=20).map(|i| Vec2::new(-0.8 + 0.08 * i as f32, if i % 2 == 0 { 0.0 } else { 0.0028 })).collect();
        let line = Drawing { paths: vec![Polyline::open(zig.clone())] };
        let sharp = optimize_for(&line, &cfg, pps, 0.0);
        let smooth = optimize_for(&line, &cfg, pps, SMOOTHEST);
        assert!(zig[1..20].iter().all(|&v| lit_at(&sharp, v) >= 1), "unsmoothed: every vertex hit exactly");
        assert!(zig[1..20].iter().any(|&v| lit_at(&smooth, v) == 0), "smoothed: gentle vertices passed between points");
        assert_eq!(smooth, optimize(&line, &cfg), "fully smoothed is the default drawing");

        // Corners: unsmoothed, every one gets the full dwell; half way, half way there.
        let held = |deg: f32, s: f32| {
            let turn = Vec2::new(0.5, 0.0).rotate(deg.to_radians());
            let f = optimize_for(&Drawing { paths: vec![Polyline::open(vec![Vec2::new(-0.5, 0.0), Vec2::ZERO, turn])] }, &cfg, pps, s);
            lit_at(&f, Vec2::ZERO) - 1
        };
        assert_eq!((held(38.0, 0.0), held(38.0, 0.5), held(38.0, 1.0)), (3, 2, 1));
        assert_eq!((held(180.0, 0.0), held(180.0, 1.0)), (3, 3));

        // Heavy frames: sped up only as far as the smoothing allows.
        let heavy = Drawing { paths: (0..40).map(|i| circle(0.05 + 0.02 * i as f32, 64)).collect() };
        let max_step = |f: &Frame| f.windows(2).filter(|w| w[0].is_lit() && w[1].is_lit()).map(|w| w[0].pos.dist(w[1].pos)).fold(0.0, f32::max);
        assert!(max_step(&optimize_for(&heavy, &cfg, pps, 0.0)) <= cfg.max_lit_step + 1e-5, "unsmoothed: never sped up");
        let half = max_step(&optimize_for(&heavy, &cfg, pps, 0.5));
        assert!(half > cfg.max_lit_step * 1.2 && half <= cfg.max_lit_step * 1.5 + 1e-5, "{half}");
        let (s0, s5, s1) = (optimize_for(&heavy, &cfg, pps, 0.0).len(), optimize_for(&heavy, &cfg, pps, 0.5).len(), optimize_for(&heavy, &cfg, pps, 1.0).len());
        assert!(s0 > s5 && s5 > s1, "{s0} {s5} {s1}");
    }

    #[test]
    fn refresh_grid_cells_are_the_frames_the_show_would_send() {
        let cfg = OptimizerConfig::default();
        let pps = 20_000;
        // Two moments of a slide: the grid keeps the slower one in each cell.
        let light = Drawing { paths: vec![square(), circle(0.2, 48)] };
        let heavy = Drawing { paths: (0..30).map(|i| circle(0.05 + 0.02 * i as f32, 64)).collect() };
        let (sizes, smoothings) = ([0.5, 1.0, 1.5], [0.0, 0.5, 1.0]);
        let grid = refresh_grid(&[light.clone(), heavy.clone()], &cfg, pps, &sizes, &smoothings);
        assert_eq!((grid.len(), grid[0].len()), (3, 3));
        for (r, &s) in smoothings.iter().enumerate() {
            for (c, &k) in sizes.iter().enumerate() {
                let hz = |d: &Drawing| pps as f32 / optimize_for(&d.clone().scaled(k), &cfg, pps, s).len() as f32;
                assert_eq!(grid[r][c], hz(&light).min(hz(&heavy)), "size {k}, smoothing {s}");
            }
        }
        // Bigger is slower; smoother is faster.
        assert!(grid[1][0] > grid[1][2] && grid[2][1] > grid[0][1], "{grid:?}");
    }

    #[test]
    fn holds_rest_the_beam_on_their_vertex_wherever_the_stroke_is_turned() {
        let cfg = OptimizerConfig::default();
        let mid = Vec2::new(0.013, 0.0); // not where even spacing would put a point
        let mut line = Polyline::open(vec![Vec2::new(-0.5, 0.0), mid, Vec2::new(0.5, 0.0)]);
        line.holds.push((1, 9));
        let at_mid = |f: &Frame| f.iter().filter(|p| p.is_lit() && p.pos.dist(mid) < 1e-6).count();
        let f = optimize(&Drawing { paths: vec![line.clone()] }, &cfg);
        assert_eq!(at_mid(&f), 1 + 9, "hit exactly, then held");
        // Reversed, or in a closed loop rotated to start elsewhere, the hold stays put.
        line.reverse();
        assert_eq!(line.holds, [(1, 9)]);
        let mut sq = square();
        sq.holds.push((2, 5));
        let corner = sq.points[2];
        sq.rotate_left(3);
        assert_eq!(sq.points[sq.holds[0].0], corner);
        let f = optimize(&Drawing { paths: vec![sq] }, &cfg);
        let held = f.iter().filter(|p| p.pos.dist(corner) < 1e-6).count();
        assert!(held > 5, "hit, then held 5 more: {held}");
    }

    #[test]
    fn a_frame_enters_at_its_first_lit_point() {
        let cfg = OptimizerConfig::default();
        let a = Polyline::open(vec![Vec2::new(-0.9, 0.0), Vec2::new(-0.5, 0.0)]);
        let b = Polyline::open(vec![Vec2::new(0.5, 0.0), Vec2::new(0.9, 0.0)]);
        let f = optimize(&Drawing { paths: vec![a, b] }, &cfg);
        let e = entry(&f);
        assert!(e > 0 && f[e].is_lit() && f[..e].iter().all(|p| !p.is_lit()));
        assert_eq!(entry(&blank_frame(&cfg)), 0);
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
