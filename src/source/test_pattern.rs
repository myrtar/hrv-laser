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
    /// Back-and-forth sweep on one axis only, for checking each axis's wiring.
    XLine,
    YLine,
    /// Beam parked off-centre at (0.5, -0.5), laser off. With a multimeter on the
    /// outputs, X and Y should read steady opposite-polarity DC; if they decay to 0 V
    /// the outputs are AC-coupled.
    Hold,
}

impl TestPattern {
    pub const NAMES: &'static [&'static str] = &["square", "circle", "star", "dots", "spin", "xline", "yline", "hold"];

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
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
            Self::XLine => vec![Polyline::closed(vec![Vec2::new(-0.8, 0.0), Vec2::new(0.8, 0.0)])],
            Self::YLine => vec![Polyline::closed(vec![Vec2::new(0.0, -0.8), Vec2::new(0.0, 0.8)])],
            Self::Hold => vec![Polyline { points: vec![Vec2::new(0.5, -0.5)], closed: false, intensity: 0.0 }],
        };
        Drawing { paths }
    }

    fn is_static(&self) -> bool {
        !matches!(self, Self::Spin)
    }
}
