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
    /// Back-and-forth sweep on one axis only, for checking each axis's wiring.
    XLine,
    YLine,
    /// Beam parked off-centre at (0.5, -0.5), laser off. With a multimeter on the
    /// outputs, X and Y should read steady opposite-polarity DC; if they decay to 0 V
    /// the outputs are AC-coupled.
    Hold,
}

impl TestPattern {
    pub const NAMES: &'static [&'static str] = &["ilda", "grid", "square", "circle", "star", "dots", "spin", "xline", "yline", "hold"];

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "ilda" => Self::Ilda,
            "grid" => Self::Grid,
            "square" => Self::Square,
            "circle" => Self::Circle,
            "star" => Self::Star,
            "dots" => Self::Dots,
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
            Self::XLine => vec![Polyline::closed(vec![Vec2::new(-0.8, 0.0), Vec2::new(0.8, 0.0)])],
            Self::YLine => vec![Polyline::closed(vec![Vec2::new(0.0, -0.8), Vec2::new(0.0, 0.8)])],
            Self::Hold => vec![Polyline { points: vec![Vec2::new(0.5, -0.5)], closed: false, intensity: 0.0, holds: Vec::new() }],
        };
        Drawing { paths }
    }

    fn is_static(&self) -> bool {
        !matches!(self, Self::Spin)
    }
}
