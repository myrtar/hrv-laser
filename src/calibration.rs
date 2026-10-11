//! Maps content space onto the physical scan field: axis swap, flips, per-axis scale
//! and offset, then keystone and pincushion correction for the projection geometry.
//! Applied to finished frames, so the optimizer works in content space.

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
    /// Vertical keystone, for projecting up or down at a surface: + narrows the top edge,
    /// − narrows the bottom. A perspective correction, so straight lines stay straight.
    pub keystone_v: f32,
    /// Horizontal keystone, for projecting at a surface from one side: + narrows the right
    /// edge, − narrows the left.
    pub keystone_h: f32,
    /// + widens the image towards its top and bottom (straightens left/right edges that bow
    /// in: pincushion); − narrows it there (edges that bow out: barrel).
    pub pincushion_x: f32,
    /// + makes the image taller towards its left and right sides; − shorter.
    pub pincushion_y: f32,
    /// Show size: everything, about the centre (1.0 = full), times each item's own size.
    /// Not part of the mapping above: it's applied before the path is planned.
    pub size: f32,
    /// Share of the time spent resting between playlist items: mirrors parked at centre,
    /// laser off. For a galvo driver (or laser) that runs hot. 0 = no rest.
    pub rest_percent: f32,
    /// Laser pin timing against the mirrors, µs (+ = later); None = `shift_us` from the
    /// config's `[laser_pin]`. Only matters with a laser pin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub laser_shift_us: Option<i64>,
}

/// Each keystone axis is limited to this, and the two together to `MAX_KEYSTONE_SUM`,
/// so the perspective divisor stays well away from zero.
pub const MAX_KEYSTONE: f32 = 0.4;
const MAX_KEYSTONE_SUM: f32 = 0.6;
pub const MAX_PINCUSHION: f32 = 0.3;
/// Laser timing limit either way, µs: well past any sound card's latency.
pub const MAX_LASER_SHIFT_US: i64 = 50_000;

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
            keystone_v: 0.0,
            keystone_h: 0.0,
            pincushion_x: 0.0,
            pincushion_y: 0.0,
            size: 1.0,
            rest_percent: 0.0,
            laser_shift_us: None,
        }
    }
}

/// The geometry corrections, for setting one at a time from the CLI or web UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Distortion {
    KeystoneV,
    KeystoneH,
    PincushionX,
    PincushionY,
}

impl Distortion {
    /// As typed in the terminal.
    pub fn name(self) -> &'static str {
        match self {
            Self::KeystoneV => "keystone v",
            Self::KeystoneH => "keystone h",
            Self::PincushionX => "pincushion x",
            Self::PincushionY => "pincushion y",
        }
    }
}

impl Calibration {
    pub fn apply(&self, p: Vec2) -> Vec2 {
        let p = if self.swap_xy { Vec2::new(p.y, p.x) } else { p };
        let x = if self.flip_x { -p.x } else { p.x };
        let y = if self.flip_y { -p.y } else { p.y };
        let p = Vec2::new(x * self.scale_x + self.offset_x, y * self.scale_y + self.offset_y);
        self.pincushion(self.keystone(p))
    }

    /// Perspective: divides by w = 1 + kh·x + kv·y, then shrinks by the smallest corner w
    /// so the widest edge stays where it was and nothing leaves the field.
    fn keystone(&self, p: Vec2) -> Vec2 {
        let (kh, kv) = (self.keystone_h, self.keystone_v);
        if kh == 0.0 && kv == 0.0 {
            return p;
        }
        let w = 1.0 + kh * p.x + kv * p.y;
        let m = 1.0 - kh.abs() - kv.abs();
        Vec2::new(p.x * m / w, p.y * m / w)
    }

    /// x scaled by (1 + px·y²), y by (1 + py·x²), normalized so the field's corners stay inside.
    fn pincushion(&self, p: Vec2) -> Vec2 {
        let (px, py) = (self.pincushion_x, self.pincushion_y);
        if px == 0.0 && py == 0.0 {
            return p;
        }
        Vec2::new(
            p.x * (1.0 + px * p.y * p.y) / (1.0 + px.max(0.0)),
            p.y * (1.0 + py * p.x * p.x) / (1.0 + py.max(0.0)),
        )
    }

    /// Sets one geometry correction, clamped to its safe range. Returns the value used.
    pub fn set_distortion(&mut self, which: Distortion, value: f32) -> f32 {
        let value = if value.is_finite() { value } else { 0.0 };
        match which {
            Distortion::KeystoneV | Distortion::KeystoneH => {
                let other = if which == Distortion::KeystoneV { self.keystone_h } else { self.keystone_v };
                // `other` may itself be out of range (hand-edited file): never let the limit go negative.
                let limit = MAX_KEYSTONE.min((MAX_KEYSTONE_SUM - other.abs()).max(0.0));
                let v = value.clamp(-limit, limit);
                *if which == Distortion::KeystoneV { &mut self.keystone_v } else { &mut self.keystone_h } = v;
                v
            }
            Distortion::PincushionX | Distortion::PincushionY => {
                let v = value.clamp(-MAX_PINCUSHION, MAX_PINCUSHION);
                *if which == Distortion::PincushionX { &mut self.pincushion_x } else { &mut self.pincushion_y } = v;
                v
            }
        }
    }

    /// Clamps values read from a config file the same way the live controls do.
    pub fn sanitized(mut self) -> Self {
        for d in [Distortion::KeystoneV, Distortion::KeystoneH, Distortion::PincushionX, Distortion::PincushionY] {
            let v = match d {
                Distortion::KeystoneV => self.keystone_v,
                Distortion::KeystoneH => self.keystone_h,
                Distortion::PincushionX => self.pincushion_x,
                Distortion::PincushionY => self.pincushion_y,
            };
            self.set_distortion(d, v);
        }
        let size = crate::show::SHOW_SCALE;
        self.size = if self.size.is_finite() { self.size.clamp(*size.start(), *size.end()) } else { 1.0 };
        self.rest_percent = if self.rest_percent.is_finite() { self.rest_percent.clamp(0.0, crate::show::MAX_REST_PERCENT) } else { 0.0 };
        self.laser_shift_us = self.laser_shift_us.map(|us| us.clamp(-MAX_LASER_SHIFT_US, MAX_LASER_SHIFT_US));
        self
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
        writeln!(f, "offset_y = {:.3}", self.offset_y)?;
        writeln!(f, "keystone_v = {:.3}", self.keystone_v)?;
        writeln!(f, "keystone_h = {:.3}", self.keystone_h)?;
        writeln!(f, "pincushion_x = {:.3}", self.pincushion_x)?;
        writeln!(f, "pincushion_y = {:.3}", self.pincushion_y)?;
        writeln!(f, "size = {:.2}", self.size)?;
        write!(f, "rest_percent = {:.0}", self.rest_percent)?;
        if let Some(us) = self.laser_shift_us {
            write!(f, "\nlaser_shift_us = {us}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn laser_timing_is_optional_clamped_and_printed_only_when_set() {
        let old: Calibration = serde_json::from_str(r#"{"scale_x": 0.5}"#).unwrap();
        assert_eq!(old.laser_shift_us, None, "a calibration from before uses the config's");
        assert!(!old.to_string().contains("laser_shift_us"));
        assert!(!serde_json::to_string(&old).unwrap().contains("laser_shift_us"));
        let set = Calibration { laser_shift_us: Some(-900_000), ..Default::default() }.sanitized();
        assert_eq!(set.laser_shift_us, Some(-MAX_LASER_SHIFT_US));
        assert!(set.to_string().ends_with(&format!("laser_shift_us = -{MAX_LASER_SHIFT_US}")));
    }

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

    fn corners(c: &Calibration) -> [Vec2; 4] {
        [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].map(|(x, y)| c.apply(Vec2::new(x, y)))
    }

    fn in_field(p: Vec2) -> bool {
        p.x.abs() <= 1.0 + 1e-5 && p.y.abs() <= 1.0 + 1e-5
    }

    #[test]
    fn vertical_keystone_narrows_one_edge_and_keeps_lines_straight() {
        let mut c = Calibration::default();
        c.set_distortion(Distortion::KeystoneV, 0.2);
        let [tl, tr, br, bl] = corners(&c);
        assert!(tr.x - tl.x < br.x - bl.x, "top narrower than bottom");
        assert!((br.x - 1.0).abs() < 1e-5 && (bl.x + 1.0).abs() < 1e-5, "wide edge stays full width");
        assert!([tl, tr, br, bl].into_iter().all(in_field));
        // Perspective keeps lines straight: three points on a slanted line stay collinear.
        let (a, b, m) = (c.apply(Vec2::new(-0.8, -0.6)), c.apply(Vec2::new(0.8, 0.6)), c.apply(Vec2::new(0.0, 0.0)));
        let cross = (b.x - a.x) * (m.y - a.y) - (b.y - a.y) * (m.x - a.x);
        assert!(cross.abs() < 1e-5, "collinear: {cross}");
    }

    #[test]
    fn horizontal_keystone_narrows_the_right_edge() {
        let mut c = Calibration::default();
        c.set_distortion(Distortion::KeystoneH, 0.25);
        let [tl, tr, br, bl] = corners(&c);
        assert!(tr.y - br.y < tl.y - bl.y);
        assert!([tl, tr, br, bl].into_iter().all(in_field));
    }

    #[test]
    fn pincushion_bends_edges_and_stays_in_field() {
        let mut c = Calibration::default();
        c.set_distortion(Distortion::PincushionX, 0.2);
        c.set_distortion(Distortion::PincushionY, -0.2);
        assert_eq!(c.apply(Vec2::ZERO), Vec2::ZERO);
        let corner = c.apply(Vec2::new(1.0, 1.0));
        let edge_mid = c.apply(Vec2::new(1.0, 0.0));
        assert!(corner.x > edge_mid.x, "right edge bows outward at the corners");
        assert!(corners(&c).into_iter().all(in_field));
    }

    #[test]
    fn distortion_is_clamped_to_safe_ranges() {
        let mut c = Calibration::default();
        assert_eq!(c.set_distortion(Distortion::KeystoneV, 2.0), MAX_KEYSTONE);
        assert!((c.set_distortion(Distortion::KeystoneH, -0.5) + 0.2).abs() < 1e-6, "sum limit");
        assert_eq!(c.set_distortion(Distortion::PincushionY, f32::NAN), 0.0);
        let wild = Calibration { keystone_v: 5.0, pincushion_x: -9.0, ..Default::default() }.sanitized();
        assert_eq!((wild.keystone_v, wild.pincushion_x), (MAX_KEYSTONE, -MAX_PINCUSHION));
        let both = Calibration { keystone_v: 5.0, keystone_h: -5.0, ..Default::default() }.sanitized();
        assert!(both.keystone_v.abs() + both.keystone_h.abs() <= MAX_KEYSTONE_SUM + 1e-6, "{both:?}");
    }

    #[test]
    fn display_round_trips_through_toml() {
        let c = Calibration { flip_y: true, scale_x: 0.25, offset_y: -0.5, keystone_v: 0.125, pincushion_x: -0.05, ..Default::default() };
        #[derive(Deserialize)]
        struct W {
            calibration: Calibration,
        }
        let w: W = toml::from_str(&c.to_string()).unwrap();
        assert_eq!(w.calibration, c);
    }
}
