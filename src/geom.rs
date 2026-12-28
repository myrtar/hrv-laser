//! Device-independent vector geometry.
//!
//! All coordinates live in normalized space: x and y in [-1, 1], +y up.
//! Nothing upstream of the DAC knows about bit depth or scan rate.

use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub fn len(self) -> f32 {
        self.x.hypot(self.y)
    }

    pub fn dist(self, other: Vec2) -> f32 {
        (other - self).len()
    }

    pub fn lerp(self, other: Vec2, t: f32) -> Vec2 {
        self + (other - self) * t
    }

    pub fn rotate(self, radians: f32) -> Vec2 {
        let (s, c) = radians.sin_cos();
        Vec2::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, o: Vec2) -> Vec2 {
        Vec2::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, k: f32) -> Vec2 {
        Vec2::new(self.x * k, self.y * k)
    }
}

/// One continuous lit stroke.
#[derive(Clone, Debug, PartialEq)]
pub struct Polyline {
    pub points: Vec<Vec2>,
    pub closed: bool,
    /// 0.0 = off, 1.0 = full power.
    pub intensity: f32,
    /// Where the beam rests on its way round: (vertex index, extra points held there). The
    /// optimizer hits these vertices exactly and dwells; the sparkle effect sets them.
    pub holds: Vec<(usize, u16)>,
    /// Its corners rest for `holds` and nothing else, whatever the corner settings and
    /// smoothing: for the pattern that measures what those should be.
    pub own_dwell: bool,
}

impl Polyline {
    pub fn open(points: Vec<Vec2>) -> Self {
        Self { points, closed: false, intensity: 1.0, holds: Vec::new(), own_dwell: false }
    }

    pub fn closed(points: Vec<Vec2>) -> Self {
        Self { points, closed: true, intensity: 1.0, holds: Vec::new(), own_dwell: false }
    }

    /// The same stroke traced the other way; holds stay on their vertices.
    pub fn reverse(&mut self) {
        let n = self.points.len();
        self.points.reverse();
        for h in &mut self.holds {
            h.0 = n - 1 - h.0.min(n.saturating_sub(1));
        }
    }

    /// Starts `k` vertices later (for a closed stroke); holds stay on their vertices.
    pub fn rotate_left(&mut self, k: usize) {
        let n = self.points.len();
        if n == 0 {
            return;
        }
        let k = k % n;
        self.points.rotate_left(k);
        for h in &mut self.holds {
            h.0 = (h.0 + n - k) % n;
        }
    }

    /// Starts `k` vertices earlier (for a closed stroke); holds stay on their vertices.
    pub fn rotate_right(&mut self, k: usize) {
        let n = self.points.len();
        if n > 0 {
            self.rotate_left(n - k % n);
        }
    }

    /// Where the beam ends up after drawing this stroke.
    pub fn end(&self) -> Option<Vec2> {
        if self.closed {
            self.points.first().copied()
        } else {
            self.points.last().copied()
        }
    }
}

/// What every input source produces: a set of strokes, no timing information.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawing {
    pub paths: Vec<Polyline>,
}

impl Drawing {
    /// Scaled about the centre of the field.
    pub fn scaled(mut self, k: f32) -> Self {
        if k != 1.0 {
            for p in self.paths.iter_mut().flat_map(|p| &mut p.points) {
                *p = *p * k;
            }
        }
        self
    }
}
