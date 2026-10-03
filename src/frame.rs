//! Point-level output: what the galvo actually traces, one entry per DAC sample.

use crate::geom::Vec2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaserPoint {
    pub pos: Vec2,
    /// 0.0 = blanked.
    pub intensity: f32,
}

impl LaserPoint {
    pub fn blank(pos: Vec2) -> Self {
        Self { pos, intensity: 0.0 }
    }

    pub fn lit(pos: Vec2, intensity: f32) -> Self {
        Self { pos, intensity }
    }

    pub fn is_lit(&self) -> bool {
        self.intensity > 0.0
    }
}

/// One full scan cycle. The output stage loops it until a new one arrives,
/// so the last point must lead back to the first (the optimizer ensures this).
pub type Frame = Vec<LaserPoint>;
