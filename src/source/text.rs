use std::time::Duration;

use serde::Deserialize;

use super::Source;
use crate::font::{StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct TextConfig {
    /// Capital-letter height, normalized units (full field = 2.0).
    pub height: f32,
    /// Marquee scroll speed, normalized units per second.
    pub speed: f32,
    /// Half-width of the visible window; strokes outside it are clipped off.
    pub window: f32,
}

impl Default for TextConfig {
    fn default() -> Self {
        Self { height: 0.4, speed: 0.6, window: 1.0 }
    }
}

/// Static text (centred, shrunk to fit if needed) or a right-to-left marquee.
pub struct Text {
    text: String,
    scroll: bool,
    cfg: TextConfig,
    /// Strokes scaled to normalized units, caps vertically centred, starting at x = 0.
    strokes: Vec<Polyline>,
    width: f32,
}

impl Text {
    pub fn new(text: &str, scroll: bool, cfg: &TextConfig) -> Self {
        let (mut strokes, units) = StrokeFont::roman_simplex().layout(text);
        let mut scale = cfg.height / CAP_HEIGHT;
        if !scroll && units * scale > 2.0 * cfg.window {
            scale = 2.0 * cfg.window / units;
        }
        for s in &mut strokes {
            for p in &mut s.points {
                *p = Vec2::new(p.x * scale, (p.y - CAP_HEIGHT / 2.0) * scale);
            }
        }
        Self { text: text.to_string(), scroll, cfg: cfg.clone(), strokes, width: units * scale }
    }

    /// Distance the text travels from first entering on the right to fully leaving on the left.
    fn pass_length(&self) -> f32 {
        self.width + 2.0 * self.cfg.window
    }
}

impl Source for Text {
    fn name(&self) -> String {
        format!("{}:{:?}", if self.scroll { "marquee" } else { "text" }, self.text)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let x0 = if self.scroll {
            let travelled = (self.cfg.speed * t.as_secs_f32()) % self.pass_length();
            self.cfg.window - travelled
        } else {
            -self.width / 2.0
        };
        let w = self.cfg.window;
        let paths = self
            .strokes
            .iter()
            .flat_map(|s| {
                let moved: Vec<Vec2> = s.points.iter().map(|p| Vec2::new(p.x + x0, p.y)).collect();
                clip_x(&moved, -w, w)
            })
            .map(Polyline::open)
            .collect();
        Drawing { paths }
    }

    fn is_static(&self) -> bool {
        !self.scroll
    }

    fn finished(&self, t: Duration) -> bool {
        self.scroll && self.cfg.speed * t.as_secs_f32() >= self.pass_length()
    }
}

/// Splits an open polyline into the pieces that lie within lo <= x <= hi.
fn clip_x(points: &[Vec2], lo: f32, hi: f32) -> Vec<Vec<Vec2>> {
    let mut out = Vec::new();
    let mut cur: Vec<Vec2> = Vec::new();
    if let [p] = points {
        if (lo..=hi).contains(&p.x) {
            out.push(vec![*p]);
        }
        return out;
    }
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        match clip_segment(a, b, lo, hi) {
            Some((t0, t1)) => {
                if cur.is_empty() || t0 > 0.0 {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur.push(a.lerp(b, t0));
                }
                cur.push(a.lerp(b, t1));
                if t1 < 1.0 {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parameter range [t0, t1] of segment a->b inside lo <= x <= hi.
fn clip_segment(a: Vec2, b: Vec2, lo: f32, hi: f32) -> Option<(f32, f32)> {
    let dx = b.x - a.x;
    if dx.abs() < 1e-9 {
        return (lo..=hi).contains(&a.x).then_some((0.0, 1.0));
    }
    let (mut t0, mut t1) = ((lo - a.x) / dx, (hi - a.x) / dx);
    if t0 > t1 {
        std::mem::swap(&mut t0, &mut t1);
    }
    let (t0, t1) = (t0.max(0.0), t1.min(1.0));
    (t0 <= t1).then_some((t0, t1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_points(d: &Drawing) -> impl Iterator<Item = Vec2> + '_ {
        d.paths.iter().flat_map(|p| p.points.iter().copied())
    }

    #[test]
    fn clip_splits_line_crossing_window_twice() {
        let pts = [Vec2::new(-2.0, 0.0), Vec2::new(0.0, 1.0), Vec2::new(2.0, 0.0), Vec2::new(0.0, -1.0), Vec2::new(-2.0, 0.0)];
        let pieces = clip_x(&pts, -1.0, 1.0);
        assert_eq!(pieces.len(), 2);
        for piece in &pieces {
            assert!(piece.iter().all(|p| (-1.0..=1.0).contains(&p.x)));
            assert_eq!(piece.len(), 3);
        }
    }

    #[test]
    fn clip_drops_fully_outside() {
        assert!(clip_x(&[Vec2::new(1.5, 0.0), Vec2::new(3.0, 1.0)], -1.0, 1.0).is_empty());
    }

    #[test]
    fn static_text_is_centred_and_fits() {
        let cfg = TextConfig::default();
        let mut t = Text::new("A VERY LONG STATIC LINE OF TEXT", false, &cfg);
        let d = t.drawing(Duration::ZERO);
        let xs: Vec<f32> = all_points(&d).map(|p| p.x).collect();
        let (lo, hi) = xs.iter().fold((f32::MAX, f32::MIN), |(l, h), &x| (l.min(x), h.max(x)));
        assert!(lo >= -1.0 - 1e-4 && hi <= 1.0 + 1e-4);
        assert!((lo + hi).abs() < 0.1, "not centred: {lo}..{hi}");
    }

    #[test]
    fn marquee_enters_from_right_and_stays_in_window() {
        let cfg = TextConfig::default();
        let mut t = Text::new("HELLO", true, &cfg);
        assert!(t.drawing(Duration::ZERO).paths.is_empty());
        let d = t.drawing(Duration::from_secs(1));
        assert!(!d.paths.is_empty());
        assert!(all_points(&d).all(|p| p.x.abs() <= cfg.window + 1e-4));
        assert!(!t.finished(Duration::from_secs(1)));
        assert!(t.finished(Duration::from_secs(60)));
    }
}
