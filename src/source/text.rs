//! Text in a stroke font: static lines, centred and shrunk to fit, or a marquee scrolling
//! right to left.

use std::time::Duration;

use serde::Deserialize;

use super::Source;
use crate::font::{StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(default)]
pub struct TextConfig {
    /// Capital-letter height, normalized units (full field = 2.0).
    pub height: f32,
    /// Marquee scroll speed, normalized units per second.
    pub speed: f32,
    /// Leaderboard ticker scroll speed; separate so long standings can move faster than
    /// other marquees.
    pub ticker_speed: f32,
    /// Half-width of the visible window; strokes outside it are clipped off.
    pub window: f32,
    /// Smallest capital height still readable on the wall. Leaderboard lines that would
    /// have to shrink below this to fit scroll instead.
    pub min_height: f32,
    /// "hershey" (default), "laser" (capitals only, quicker to scan) or "script" (cursive:
    /// a word to a stroke, so hardly any blanking).
    pub font: crate::font::FontName,
}

impl Default for TextConfig {
    fn default() -> Self {
        // 1.0 units/s is about 2.7 letters a second at the default height.
        Self { height: 0.4, speed: 1.0, ticker_speed: 1.0, window: 1.0, min_height: 0.12, font: Default::default() }
    }
}

/// Distance between baselines, in cap heights.
const LINE_PITCH: f32 = 1.6;
/// A text block never fills more than this fraction of the field's height.
const MAX_FILL: f32 = 0.95;

/// Splits user text into lines: newline or `|` breaks a line; blank lines are dropped.
pub fn lines(text: &str) -> Vec<&str> {
    text.split(['\n', '|']).map(str::trim).filter(|l| !l.is_empty()).collect()
}

/// Lines of text centred in the field, each line centred on its own, shrunk to fit.
/// Normalized units.
pub fn block(lines: &[&str], cfg: &TextConfig) -> Vec<Polyline> {
    let font = StrokeFont::named(cfg.font);
    let laid: Vec<(Vec<Polyline>, f32)> = lines.iter().map(|l| font.layout(l)).collect();
    let Some(widest) = laid.iter().map(|(_, w)| *w).reduce(f32::max) else { return Vec::new() };
    let pitch = CAP_HEIGHT * LINE_PITCH;
    let height = CAP_HEIGHT + pitch * (laid.len() - 1) as f32;

    let mut scale = cfg.height / CAP_HEIGHT;
    if widest > 0.0 {
        scale = scale.min(2.0 * cfg.window / widest);
    }
    scale = scale.min(2.0 * MAX_FILL / height);

    let mut out = Vec::new();
    for (i, (strokes, width)) in laid.into_iter().enumerate() {
        let baseline = height / 2.0 - CAP_HEIGHT - pitch * i as f32;
        for mut s in strokes {
            for p in &mut s.points {
                *p = Vec2::new((p.x - width / 2.0) * scale, (p.y + baseline) * scale);
            }
            out.push(s);
        }
    }
    out
}

/// Static text (one or more lines, centred, shrunk to fit) or a right-to-left marquee.
pub struct Text {
    text: String,
    scroll: bool,
    cfg: TextConfig,
    /// Marquee: strokes in normalized units, caps vertically centred, starting at x = 0.
    /// Static: the finished block.
    strokes: Vec<Polyline>,
    width: f32,
    /// Marquee: the span it scrolls through (enters at `right`, leaves past `left`).
    left: f32,
    right: f32,
}

impl Text {
    pub fn new(text: &str, scroll: bool, cfg: &TextConfig) -> Self {
        if !scroll {
            let strokes = block(&lines(text), cfg);
            return Self { text: text.to_string(), scroll, cfg: cfg.clone(), strokes, width: 0.0, left: 0.0, right: 0.0 };
        }
        Self::marquee_between(text, cfg, -cfg.window, cfg.window)
    }

    /// A marquee scrolling through `left..right` only, e.g. beside a fixed label.
    pub fn marquee_between(text: &str, cfg: &TextConfig, left: f32, right: f32) -> Self {
        // A marquee is one line; line breaks become spaces.
        let one_line = lines(text).join("   ");
        let (mut strokes, units) = StrokeFont::named(cfg.font).layout(&one_line);
        let scale = cfg.height / CAP_HEIGHT;
        for s in &mut strokes {
            for p in &mut s.points {
                *p = Vec2::new(p.x * scale, (p.y - CAP_HEIGHT / 2.0) * scale);
            }
        }
        Self { text: text.to_string(), scroll: true, cfg: cfg.clone(), strokes, width: units * scale, left, right }
    }

    /// Moves the text up or down: `None` puts its top at the top of the field, `Some(y)`
    /// puts its middle at y (kept inside the field).
    pub fn placed(mut self, y: Option<f32>) -> Self {
        const TOP: f32 = 0.95;
        let mut ys = self.strokes.iter().flat_map(|s| &s.points).map(|p| p.y);
        let Some(first) = ys.next() else { return self };
        let (lo, hi) = ys.fold((first, first), |(lo, hi), y| (lo.min(y), hi.max(y)));
        let dy = match y {
            None => TOP - hi,
            Some(c) => (c - (lo + hi) / 2.0).clamp(-TOP - lo, TOP - hi),
        };
        for p in self.strokes.iter_mut().flat_map(|s| &mut s.points) {
            p.y += dy;
        }
        self
    }

    /// Moves the text up (+) or down by `dy`.
    pub fn shifted(mut self, dy: f32) -> Self {
        for p in self.strokes.iter_mut().flat_map(|s| &mut s.points) {
            p.y += dy;
        }
        self
    }

    /// Distance the text travels from first entering on the right to fully leaving on the left.
    fn pass_length(&self) -> f32 {
        self.width + (self.right - self.left)
    }

    /// How long one pass of a marquee takes.
    pub fn pass_seconds(&self) -> f32 {
        self.pass_length() / self.cfg.speed.max(0.01)
    }
}

impl Source for Text {
    fn name(&self) -> String {
        format!("{}:{:?}", if self.scroll { "marquee" } else { "text" }, self.text)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        if !self.scroll {
            return Drawing { paths: self.strokes.clone() };
        }
        let travelled = (self.cfg.speed * t.as_secs_f32()) % self.pass_length();
        let x0 = self.right - travelled;
        let (lo, hi) = (self.left, self.right);
        let paths = self
            .strokes
            .iter()
            .flat_map(|s| {
                let moved: Vec<Vec2> = s.points.iter().map(|p| Vec2::new(p.x + x0, p.y)).collect();
                clip_x(&moved, lo, hi)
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

    fn duration(&self) -> Option<Duration> {
        self.scroll.then(|| Duration::from_secs_f32(self.pass_seconds()))
    }
}

/// Splits an open polyline into the pieces that lie within lo <= x <= hi.
pub(crate) fn clip_x(points: &[Vec2], lo: f32, hi: f32) -> Vec<Vec<Vec2>> {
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
    fn multi_line_block_stacks_lines_inside_the_field() {
        let cfg = TextConfig::default();
        let one = block(&["HI"], &cfg);
        let three = block(&lines("FOX HUNT|IN 1:02:03\nWIDE THIRD LINE OF TEXT"), &cfg);
        let ys = |ps: &[Polyline]| -> (f32, f32) {
            ps.iter().flat_map(|p| &p.points).fold((f32::MAX, f32::MIN), |(l, h), p| (l.min(p.y), h.max(p.y)))
        };
        let (lo, hi) = ys(&three);
        assert!(hi - lo > ys(&one).1 - ys(&one).0, "three lines are taller than one");
        assert!(lo >= -1.0 && hi <= 1.0);
        assert!((lo + hi).abs() < 0.15, "block roughly centred vertically: {lo}..{hi}");
        assert!(three.iter().flat_map(|p| &p.points).all(|p| p.x.abs() <= cfg.window + 1e-4));
    }

    #[test]
    fn text_sits_at_the_top_unless_placed() {
        let cfg = TextConfig::default();
        let top = |t: &mut Text| t.drawing(Duration::from_secs(1)).paths.iter().flat_map(|p| p.points.clone()).map(|p| p.y).fold(f32::MIN, f32::max);
        let mid = |t: &mut Text| {
            let ys: Vec<f32> = t.drawing(Duration::from_secs(1)).paths.iter().flat_map(|p| p.points.clone()).map(|p| p.y).collect();
            (ys.iter().cloned().fold(f32::MIN, f32::max) + ys.iter().cloned().fold(f32::MAX, f32::min)) / 2.0
        };
        assert!((top(&mut Text::new("HI", false, &cfg).placed(None)) - 0.95).abs() < 1e-4);
        assert!((top(&mut Text::new("SCROLLING", true, &cfg).placed(None)) - 0.95).abs() < 1e-4);
        assert!((mid(&mut Text::new("HI", false, &cfg).placed(Some(-0.3))) + 0.3).abs() < 1e-3);
        // Asked to sit lower than it fits: kept inside the field.
        let low = Text::new("HI|THERE", false, &cfg).placed(Some(-1.0));
        assert!(low.strokes.iter().flat_map(|s| &s.points).all(|p| p.y >= -0.95 - 1e-4));
    }

    #[test]
    fn line_splitting() {
        assert_eq!(lines(" A | B\n\nC "), ["A", "B", "C"]);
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
