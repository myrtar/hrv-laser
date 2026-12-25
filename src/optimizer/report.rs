//! Measuring sticks for the optimizer, on real show content (all `#[ignore]`d; run with
//! `cargo test --release <name> -- --ignored --nocapture`):
//! - `frame_report`: where each frame's points go (lit move/dwell, blank move/dwell).
//! - `legacy_vs_new`: points and accuracy against the optimizer before the frame-rate
//!   review (`legacy.rs`), accuracy measured through a model galvo (`galvo_error`).
//! - `knob_costs`: what the `[optimizer]` settings buy in points and cost in accuracy.
//! - `frame_pictures`: a few frames as SVGs, as the show would send them.
//! - `smoothing_costs`: points, refresh and accuracy at each smoothing level.
//! - `envelope_time`: how long the editor's Size × Smoothing chart takes (run it on the Pi).

use std::time::Duration;

use super::*;
use crate::font::{FontName, StrokeFont};
use crate::source::{anim, block, Source, SvgConfig, SvgSource, Text, TextConfig};

/// A frame's points by what they do.
#[derive(Default, Clone, Copy)]
pub struct Budget {
    pub lit_move: usize,
    pub lit_dwell: usize,
    pub blank_move: usize,
    pub blank_dwell: usize,
}

impl Budget {
    pub fn of(frame: &Frame) -> Self {
        let mut b = Budget::default();
        for (i, p) in frame.iter().enumerate() {
            let prev = frame[(i + frame.len() - 1) % frame.len()];
            let still = prev.pos.dist(p.pos) < 1e-6;
            match (p.is_lit(), still) {
                (true, false) => b.lit_move += 1,
                (true, true) => b.lit_dwell += 1,
                (false, false) => b.blank_move += 1,
                (false, true) => b.blank_dwell += 1,
            }
        }
        b
    }

    pub fn total(&self) -> usize {
        self.lit_move + self.lit_dwell + self.blank_move + self.blank_dwell
    }
}

/// Representative drawings from the show: (name, drawing).
pub fn samples() -> Vec<(String, Drawing)> {
    let mut out = Vec::new();
    let hershey = TextConfig::default();
    let laser = TextConfig { font: FontName::Laser, ..TextConfig::default() };
    for (font, cfg) in [("hershey", &hershey), ("laser", &laser)] {
        let mut text = |name: &str, s: &str| {
            out.push((format!("text {name} ({font})"), Text::new(s, false, cfg).drawing(Duration::ZERO)));
        };
        text("K0HRV", "K0HRV");
        text("countdown", "FOX HUNT|IN 1:02:03");
        text("board page", "1 W2FOX 120");
        let mut marquee = Text::new("FOX HUNT AND ANTENNA BUILDING CONTEST TODAY", true, cfg);
        out.push((format!("marquee ({font})"), marquee.drawing(Duration::from_secs(4))));
        let small = TextConfig { height: 0.14, ..cfg.clone() };
        out.push((format!("small 3 lines ({font})"), Drawing { paths: block(&["1 W2FOX 120", "2 K2XYZ 95", "3 N2ABC 80"], &small) }));
    }
    let shield = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("show/media/hrv-shield.svg");
    if let Ok(svg) = SvgSource::load(&shield, &SvgConfig::default()) {
        out.push(("svg hrv-shield".into(), svg.into_drawing()));
    }
    let font = StrokeFont::named(FontName::Laser);
    let mut meter = vec![crate::source::radio::s_shape(42.0, Vec2::new(0.0, 0.12), 0.3, 5)];
    meter.extend(anim::label_in(font, "SIMPLEX S7", Vec2::new(0.0, -0.84), 0.14));
    out.push(("radio meter S7".into(), Drawing { paths: meter }));
    for name in anim::NAMES {
        if let Ok(mut a) = anim::build(name) {
            out.push((format!("anim {name}"), a.drawing(Duration::from_millis(2300))));
        }
    }
    out
}

/// Where each sample frame's points go.
#[test]
#[ignore]
fn frame_report() {
    let cfg = OptimizerConfig { min_refresh_hz: 0.0, ..OptimizerConfig::default() };
    let pps = 20_000.0;
    println!("{:<30} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}", "content", "paths", "points", "Hz", "litmv", "litdw", "blkmv", "blkdw");
    let mut sum = Budget::default();
    for (name, d) in samples() {
        let f = optimize(&d, &cfg);
        let b = Budget::of(&f);
        sum = Budget { lit_move: sum.lit_move + b.lit_move, lit_dwell: sum.lit_dwell + b.lit_dwell, blank_move: sum.blank_move + b.blank_move, blank_dwell: sum.blank_dwell + b.blank_dwell };
        println!("{:<30} {:>6} {:>6} {:>6.0} {:>6} {:>6} {:>6} {:>6}", name, d.paths.len(), f.len(), pps / f.len() as f32, b.lit_move, b.lit_dwell, b.blank_move, b.blank_dwell);
    }
    let t = sum.total() as f32 / 100.0;
    println!("share of all points: lit move {:.0}%, lit dwell {:.0}%, blank move {:.0}%, blank dwell {:.0}%", sum.lit_move as f32 / t, sum.lit_dwell as f32 / t, sum.blank_move as f32 / t, sum.blank_dwell as f32 / t);
}

/// Writes a few frames, as the show would send them (30 Hz floor), to $FRAMES/<n>.svg.
#[test]
#[ignore]
fn frame_pictures() {
    let dir = std::path::PathBuf::from(std::env::var("FRAMES").unwrap());
    let cfg = OptimizerConfig::default();
    for (i, (name, d)) in samples().into_iter().enumerate() {
        if ["countdown (hershey)", "small 3 lines (hershey)", "shield", "meter", "lissajous"].iter().any(|k| name.contains(k)) {
            let f = optimize_for(&d, &cfg, 20_000, SMOOTHEST);
            std::fs::write(dir.join(format!("{i:02}.svg")), crate::preview::frame_to_svg(&f)).unwrap();
            println!("{i:02} {name}: {} points", f.len());
        }
    }
}

/// How far the light lands from the drawing, through a model galvo: a damped second-order
/// mirror (about 120 µs of lag, a little overshoot) followed by the show's laser timing
/// (+3 points at 20K pps). Returns (mean, 95th percentile, worst) distance of lit points
/// from the nearest stroke, as a % of the field's width.
pub fn galvo_error(frame: &Frame, drawing: &Drawing) -> (f32, f32, f32) {
    let (w, zeta, dt, shift) = (13_333.0f32, 0.8f32, 1.0 / 20_000.0f32, 3usize);
    let segs: Vec<(Vec2, Vec2)> = drawing
        .paths
        .iter()
        .flat_map(|p| {
            let mut pts = p.points.clone();
            if p.closed && pts.len() > 2 {
                pts.push(pts[0]);
            }
            if pts.len() == 1 {
                pts.push(pts[0]);
            }
            pts.windows(2).map(|s| (s[0], s[1])).collect::<Vec<_>>()
        })
        .collect();
    let near = |p: Vec2| {
        segs.iter()
            .map(|&(a, b)| {
                let ab = b - a;
                let l2 = ab.x * ab.x + ab.y * ab.y;
                let t = if l2 < 1e-12 { 0.0 } else { (((p - a).x * ab.x + (p - a).y * ab.y) / l2).clamp(0.0, 1.0) };
                p.dist(a + ab * t)
            })
            .fold(f32::MAX, f32::min)
    };
    let (mut y, mut v) = (frame[0].pos, Vec2::ZERO);
    let mut errs = Vec::new();
    let n = frame.len();
    for lap in 0..3 {
        for i in 0..n {
            let x = frame[i].pos;
            for _ in 0..10 {
                let h = dt / 10.0;
                let a = (x - y) * (w * w) - v * (2.0 * zeta * w);
                v = v + a * h;
                y = y + v * h;
            }
            if lap == 2 && frame[(i + n - shift) % n].is_lit() {
                errs.push(near(y) / 2.0 * 100.0);
            }
        }
    }
    if errs.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    errs.sort_by(f32::total_cmp);
    let mean = errs.iter().sum::<f32>() / errs.len() as f32;
    (mean, errs[errs.len() * 95 / 100], *errs.last().unwrap())
}

/// Old optimizer against new, points and how true the light falls.
#[test]
#[ignore]
fn legacy_vs_new() {
    let new = OptimizerConfig::default();
    let mut samples = samples();
    let face = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("show/media/one-line-face.svg");
    if let Ok(svg) = SvgSource::load(&face, &SvgConfig::default()) {
        samples.push(("svg one-line-face".into(), svg.into_drawing()));
    }
    println!("{:<26} {:>6} {:>6} {:>6} {:>6} | error % of field: mean / p95 / worst, old -> new -> new at 0 %", "content", "old", "new", "new30", "new0");
    let (mut so, mut sn, mut sf) = (0, 0, 0);
    let (mut eo, mut en) = (0.0, 0.0);
    for (name, d) in &samples {
        let old = super::legacy::optimize(d, &new);
        let now = optimize(d, &new);
        let floor = optimize_for(d, &new, 20_000, SMOOTHEST);
        let sharp = optimize_for(d, &new, 20_000, 0.0);
        let (a, b, c) = (galvo_error(&old, d), galvo_error(&now, d), galvo_error(&sharp, d));
        (so, sn, sf) = (so + old.len(), sn + now.len(), sf + floor.len());
        (eo, en) = (eo + a.1, en + b.1);
        println!(
            "{name:<26} {:>6} {:>6} {:>6} {:>6} | {:.2}/{:.2}/{:.2} -> {:.2}/{:.2}/{:.2} -> {:.2}/{:.2}/{:.2}",
            old.len(), now.len(), floor.len(), sharp.len(), a.0, a.1, a.2, b.0, b.1, b.2, c.0, c.1, c.2
        );
    }
    let k = samples.len() as f32;
    println!("points: old {so}, new {sn} ({:.1}% fewer), new + 30 Hz floor {sf} ({:.1}% fewer)", 100.0 * (1.0 - sn as f32 / so as f32), 100.0 * (1.0 - sf as f32 / so as f32));
    println!("mean p95 error: old {:.2}%, new {:.2}% of the field", eo / k, en / k);
}

/// Faster beams (bigger steps) and leaner dwells, by error: what the knobs cost.
#[test]
#[ignore]
fn knob_costs() {
    let base = OptimizerConfig { min_refresh_hz: 0.0, ..OptimizerConfig::default() };
    let samples = samples();
    let k = samples.len() as f32;
    for (name, cfg) in [
        ("defaults", base.clone()),
        ("max_lit_step 0.025", OptimizerConfig { max_lit_step: 0.025, ..base.clone() }),
        ("max_lit_step 0.03", OptimizerConfig { max_lit_step: 0.03, ..base.clone() }),
        ("lit .05 blank .2", OptimizerConfig { max_lit_step: 0.05, max_blank_step: 0.2, ..base.clone() }),
        ("blank_dwell 2", OptimizerConfig { blank_dwell: 2, ..base.clone() }),
        ("start/end dwell 1", OptimizerConfig { start_dwell: 1, end_dwell: 1, ..base.clone() }),
        ("max_blank_step 0.12", OptimizerConfig { max_blank_step: 0.12, ..base.clone() }),
        ("both nearly-free ones", OptimizerConfig { start_dwell: 1, end_dwell: 1, max_blank_step: 0.12, ..base.clone() }),
    ] {
        let (n, e) = samples.iter().fold((0, 0.0), |(n, e), (_, d)| {
            let f = optimize(d, &cfg);
            (n + f.len(), e + galvo_error(&f, d).1 / k)
        });
        println!("{name:<22} points {n:>6}  mean p95 error {e:.3}%");
    }
}

/// The three fonts on the same text: points, refresh, pen lifts (blanked jumps: what a
/// stuck-on laser shows as stray lines), and how true the light falls.
#[test]
#[ignore]
fn fonts_report() {
    let cfg = OptimizerConfig::default();
    let texts = ["Fox hunt today", "Ham Radio Village", "antenna contest|starts at noon", "minimum"];
    println!("{:<34} {:>8} {:>6} {:>6} {:>8} {:>7}", "text / font", "points", "Hz", "lifts", "lit ink", "p95 %");
    for t in texts {
        for font in [FontName::Hershey, FontName::Laser, FontName::Script] {
            let tc = TextConfig { font, ..TextConfig::default() };
            let d = Text::new(t, false, &tc).drawing(Duration::ZERO);
            let f = optimize_for(&d, &cfg, 20_000, SMOOTHEST);
            let lifts = f.windows(2).filter(|w| w[0].is_lit() && !w[1].is_lit()).count();
            let ink: f32 = d.paths.iter().map(|p| p.points.windows(2).map(|w| w[0].dist(w[1])).sum::<f32>()).sum();
            println!("{:<34} {:>8} {:>6.0} {:>6} {:>8.2} {:>7.2}", format!("{t} / {font:?}"), f.len(), 20_000.0 / f.len() as f32, lifts, ink, galvo_error(&f, &d).1);
        }
    }
}

/// An item's "Smoothed %": points (Hz at 20K pps) and how true the light falls, by level.
#[test]
#[ignore]
fn smoothing_costs() {
    let cfg = OptimizerConfig::default();
    let mut samples = samples();
    let face = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("show/media/one-line-face.svg");
    if let Ok(svg) = SvgSource::load(&face, &SvgConfig::default()) {
        samples.push(("svg one-line-face".into(), svg.into_drawing()));
    }
    let levels = [0.0, 0.25, 0.5, 0.75, 1.0];
    println!("{:<26} {}", "content", levels.map(|s| format!("{:>22}", format!("{:.0}%: pts Hz p95/worst", s * 100.0))).join(""));
    for (name, d) in &samples {
        let cells: Vec<String> = levels
            .iter()
            .map(|&s| {
                let f = optimize_for(d, &cfg, 20_000, s);
                let e = galvo_error(&f, d);
                format!("{:>22}", format!("{} {:.0} {:.2}/{:.2}", f.len(), 20_000.0 / f.len() as f32, e.1, e.2))
            })
            .collect();
        println!("{name:<26} {}", cells.join(""));
    }
}

/// How long `/api/preview/envelope` spends on its grid (20 sizes × 11 smoothings) for each
/// sample, still (one moment) and moving (three), on this machine's cores.
#[test]
#[ignore]
fn envelope_time() {
    let cfg = OptimizerConfig::default();
    let sizes: Vec<f32> = (1..=20).map(|i| i as f32 / 10.0).collect();
    let smoothings: Vec<f32> = (0..=10).map(|i| i as f32 / 10.0).collect();
    for (name, d) in samples() {
        let time = |moments: usize| {
            let drawings = vec![d.clone(); moments];
            let start = std::time::Instant::now();
            refresh_grid(&drawings, &cfg, 20_000, &sizes, &smoothings);
            start.elapsed().as_secs_f32() * 1000.0
        };
        println!("{name:<26} still {:>6.0} ms   moving {:>6.0} ms", time(1), time(3));
    }
}
