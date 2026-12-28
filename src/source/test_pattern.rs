use std::f32::consts::TAU;
use std::time::Duration;

use anyhow::{bail, Result};

use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

/// Built-in shapes for calibrating and exercising the pipeline without real content.
#[derive(Clone, Copy, Debug)]
pub enum TestPattern {
    Square,
    Circle,
    Star,
    /// Two disjoint shapes, to exercise blanked travel.
    Dots,
    /// Rotating square, to exercise frame swapping.
    Spin,
    /// Scanner tuning frame in the style of the ILDA test pattern: a full-size square with
    /// its inscribed circle, a centre crosshair and a diamond. With the scanners tuned,
    /// the circle just touches the square's sides, corners are sharp, and lines are straight.
    Ilda,
    /// Evenly spaced grid over the field, for keystone and pincushion correction: adjust
    /// until the lines are straight, parallel and evenly spaced on the surface.
    Grid,
    /// A comb for measuring how long these galvos need at a corner: each tooth's tip is held
    /// longer than the last (`CORNER_TEETH`), and a straight line runs where the tips belong.
    /// Too short a hold and the tip falls short of the line; the first tooth to reach it is
    /// the hold to use. The line sticks out past the first tooth, to count from.
    Corners,
    /// The same on its side, for the other mirror.
    CornersSide,
    /// Back-and-forth sweep on one axis only, for checking each axis's wiring.
    XLine,
    YLine,
    /// Beam parked off-centre at (0.5, -0.5), laser off. With a multimeter on the
    /// outputs, X and Y should read steady opposite-polarity DC; if they decay to 0 V
    /// the outputs are AC-coupled.
    Hold,
}

impl TestPattern {
    pub const NAMES: &'static [&'static str] = &["ilda", "grid", "square", "circle", "star", "dots", "corners", "corners-side", "spin", "xline", "yline", "hold"];

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "ilda" => Self::Ilda,
            "grid" => Self::Grid,
            "square" => Self::Square,
            "circle" => Self::Circle,
            "star" => Self::Star,
            "dots" => Self::Dots,
            "corners" => Self::Corners,
            "corners-side" => Self::CornersSide,
            "spin" => Self::Spin,
            "xline" => Self::XLine,
            "yline" => Self::YLine,
            "hold" => Self::Hold,
            _ => bail!("unknown pattern {name:?} (expected one of {})", Self::NAMES.join(", ")),
        })
    }
}

fn square(size: f32, angle: f32) -> Polyline {
    Polyline::closed(
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .iter()
            .map(|&(x, y)| Vec2::new(x * size, y * size).rotate(angle))
            .collect(),
    )
}

fn circle(center: Vec2, r: f32, segments: usize) -> Polyline {
    Polyline::closed(
        (0..segments)
            .map(|i| center + Vec2::new(r, 0.0).rotate(TAU * i as f32 / segments as f32))
            .collect(),
    )
}

/// Points each tooth of the corners pattern is held at its tip, first tooth to last: steps
/// of about 1.5×, from a very quick galvo to a slow one.
pub const CORNER_TEETH: [u16; 8] = [1, 2, 3, 5, 7, 10, 14, 20];

fn corners(turn: f32) -> Vec<Polyline> {
    const PITCH: f32 = 0.2;
    const TIP: f32 = 0.2;
    let left = -PITCH * CORNER_TEETH.len() as f32 / 2.0;
    let last = *CORNER_TEETH.last().unwrap();
    let mut points = vec![Vec2::new(left, -TIP)];
    let mut holds = Vec::new();
    for (i, &hold) in CORNER_TEETH.iter().enumerate() {
        let x = left + PITCH * i as f32;
        holds.push((points.len(), hold));
        points.push(Vec2::new(x + PITCH / 2.0, TIP));
        // Settled at the foot, so each tooth starts afresh.
        holds.push((points.len(), last));
        points.push(Vec2::new(x + PITCH, -TIP));
    }
    let comb = Polyline { points, closed: false, intensity: 1.0, holds, own_dwell: true };
    // Well past the first tooth, to count from, and just past the last, so the pause at the
    // line's end doesn't light up that tooth's tip.
    let line = Polyline::open(vec![Vec2::new(left - PITCH / 2.0, TIP), Vec2::new(-left - PITCH * 0.3, TIP)]);
    let mut paths = vec![comb, line];
    paths.iter_mut().flat_map(|p| &mut p.points).for_each(|p| *p = p.rotate(turn));
    paths
}

fn grid() -> Vec<Polyline> {
    // Four lines each way (border plus two inner): enough to see bending, few enough points.
    const AT: [f32; 4] = [-0.9, -0.3, 0.3, 0.9];
    let mut lines = Vec::new();
    for &a in &AT {
        lines.push(Polyline::open(vec![Vec2::new(-0.9, a), Vec2::new(0.9, a)]));
        lines.push(Polyline::open(vec![Vec2::new(a, -0.9), Vec2::new(a, 0.9)]));
    }
    lines
}

fn ilda() -> Vec<Polyline> {
    const R: f32 = 0.9;
    let line = |a: (f32, f32), b: (f32, f32)| Polyline::open(vec![Vec2::new(a.0, a.1), Vec2::new(b.0, b.1)]);
    vec![
        square(R, 0.0),
        circle(Vec2::ZERO, R, 96),
        line((-R, 0.0), (R, 0.0)),
        line((0.0, -R), (0.0, R)),
        Polyline::closed(vec![Vec2::new(0.0, 0.3), Vec2::new(0.3, 0.0), Vec2::new(0.0, -0.3), Vec2::new(-0.3, 0.0)]),
    ]
}

fn star(r: f32) -> Polyline {
    // Pentagram: visit every second vertex of a pentagon.
    Polyline::closed(
        (0..5)
            .map(|i| Vec2::new(0.0, r).rotate(TAU * (i * 2) as f32 / 5.0))
            .collect(),
    )
}

impl Source for TestPattern {
    fn name(&self) -> String {
        format!("pattern:{self:?}").to_lowercase()
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let paths = match self {
            Self::Square => vec![square(0.8, 0.0)],
            Self::Circle => vec![circle(Vec2::ZERO, 0.8, 64)],
            Self::Star => vec![star(0.8)],
            Self::Dots => vec![
                circle(Vec2::new(-0.5, 0.0), 0.25, 32),
                circle(Vec2::new(0.5, 0.0), 0.25, 32),
            ],
            Self::Spin => vec![square(0.6, t.as_secs_f32() * TAU / 4.0)],
            Self::Ilda => ilda(),
            Self::Grid => grid(),
            Self::Corners => corners(0.0),
            // Tips to the right, first tooth at the top.
            Self::CornersSide => corners(-TAU / 4.0),
            Self::XLine => vec![Polyline::closed(vec![Vec2::new(-0.8, 0.0), Vec2::new(0.8, 0.0)])],
            Self::YLine => vec![Polyline::closed(vec![Vec2::new(0.0, -0.8), Vec2::new(0.0, 0.8)])],
            Self::Hold => vec![Polyline { points: vec![Vec2::new(0.5, -0.5)], closed: false, intensity: 0.0, holds: Vec::new(), own_dwell: false }],
        };
        Drawing { paths }
    }

    fn is_static(&self) -> bool {
        !matches!(self, Self::Spin)
    }
}
