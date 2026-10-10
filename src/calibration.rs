//! Maps content space onto the physical scan field: axis swap, flips, per-axis scale
//! and offset. Applied to finished frames, so the optimizer works in content space.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::frame::Frame;
use crate::geom::Vec2;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Calibration {
    /// Exchange X and Y (galvo axes wired the other way round).
    pub swap_xy: bool,
    pub flip_x: bool,
    pub flip_y: bool,
    /// Fraction of DAC full scale; 1.0 = full range.
    pub scale_x: f32,
    pub scale_y: f32,
    /// Shift in normalized units, applied after scaling.
    pub offset_x: f32,
    pub offset_y: f32,
}

impl Default for Calibration {
    fn default() -> Self {
        Self {
            swap_xy: false,
            flip_x: false,
            flip_y: false,
            scale_x: 1.0,
            scale_y: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

impl Calibration {
    pub fn apply(&self, p: Vec2) -> Vec2 {
        let p = if self.swap_xy { Vec2::new(p.y, p.x) } else { p };
        let x = if self.flip_x { -p.x } else { p.x };
        let y = if self.flip_y { -p.y } else { p.y };
        Vec2::new(x * self.scale_x + self.offset_x, y * self.scale_y + self.offset_y)
    }

    pub fn apply_frame(&self, frame: &mut Frame) {
        for p in frame {
            p.pos = self.apply(p.pos);
        }
    }
}

/// Prints as a `[calibration]` TOML section, ready to paste into laser.toml.
impl fmt::Display for Calibration {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "[calibration]")?;
        writeln!(f, "swap_xy = {}", self.swap_xy)?;
        writeln!(f, "flip_x = {}", self.flip_x)?;
        writeln!(f, "flip_y = {}", self.flip_y)?;
        writeln!(f, "scale_x = {:.3}", self.scale_x)?;
        writeln!(f, "scale_y = {:.3}", self.scale_y)?;
        writeln!(f, "offset_x = {:.3}", self.offset_x)?;
        write!(f, "offset_y = {:.3}", self.offset_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_identity() {
        let p = Vec2::new(0.3, -0.7);
        assert_eq!(Calibration::default().apply(p), p);
    }

    #[test]
    fn swap_then_flip_then_scale_then_offset() {
        let c = Calibration {
            swap_xy: true,
            flip_x: true,
            scale_x: 0.5,
            scale_y: 2.0,
            offset_x: 0.1,
            ..Default::default()
        };
        // swap: (0.4, 0.2) -> flip x: (-0.4, 0.2) -> scale: (-0.2, 0.4) -> offset: (-0.1, 0.4)
        let q = c.apply(Vec2::new(0.2, 0.4));
        assert!((q.x + 0.1).abs() < 1e-6 && (q.y - 0.4).abs() < 1e-6, "{q:?}");
    }

    #[test]
    fn display_round_trips_through_toml() {
        let c = Calibration { flip_y: true, scale_x: 0.25, offset_y: -0.5, ..Default::default() };
        #[derive(Deserialize)]
        struct W {
            calibration: Calibration,
        }
        let w: W = toml::from_str(&c.to_string()).unwrap();
        assert_eq!(w.calibration, c);
    }
}
