//! Effects any playlist item can carry: glitch, a rolling blank-out stripe, CRT power
//! on/off, and drawing the picture as a trace or as a slow beam. They work on the drawing
//! (content space), so they combine with each other and with any content.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::anim::rand01;
use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

/// How the picture is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reveal {
    /// All at once.
    #[default]
    None,
    /// Drawn progressively over `reveal_seconds`, then held.
    Trace,
    /// Only a short streak of light crawls along the lines, one pass per `reveal_seconds`.
    Beam,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// Bands of the picture jump sideways now and then.
    pub glitch: bool,
    /// A blank stripe (a tenth of the picture's height) rolls down through it.
    pub scanline: bool,
    /// Comes on like a CRT (dot, line, picture) and goes off the same way.
    pub crt: bool,
    pub reveal: Reveal,
    /// Seconds per trace or beam pass; 0 = default (8 for a trace, 20 for a beam).
    pub reveal_seconds: f32,
}

impl Effects {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    fn pass_seconds(&self) -> f32 {
        if self.reveal_seconds > 0.0 {
            self.reveal_seconds.clamp(1.0, 300.0)
        } else if self.reveal == Reveal::Beam {
            20.0
        } else {
            8.0
        }
    }
}

const CRT_ON: f32 = 0.6;
const CRT_OFF: f32 = 0.5;
const TRACE_HOLD: f32 = 2.5;
const BEAM_TAIL: f32 = 0.12;

/// Wraps an item's source with its effects.
pub struct FxSource {
    inner: Box<dyn Source>,
    fx: Effects,
    /// How long the item stays up, if known, so the CRT can switch off at the end.
    ends: Option<f32>,
}

impl FxSource {
    /// `seconds`: the item's fixed time (0 = until its content is done); `fallback`: how
    /// long items without a natural end stay up.
    pub fn new(inner: Box<dyn Source>, fx: Effects, seconds: f32, fallback: f32) -> Self {
        let mut s = Self { inner, fx, ends: None };
        s.ends = Some(if seconds > 0.0 { seconds } else { s.duration().map_or(fallback, |d| d.as_secs_f32()) });
        s
    }

    /// For previews and takes: no end, so no switch-off.
    pub fn open_ended(inner: Box<dyn Source>, fx: Effects) -> Self {
        Self { inner, fx, ends: None }
    }
}

impl Source for FxSource {
    fn name(&self) -> String {
        format!("{}+fx", self.inner.name())
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let secs = t.as_secs_f32();
        let mut d = self.inner.drawing(t);
        match self.fx.reveal {
            Reveal::None => {}
            Reveal::Trace => {
                let pass = self.fx.pass_seconds();
                let total = ink(&d);
                d = slice(&d, 0.0, total * ((secs % (pass + TRACE_HOLD)) / pass).min(1.0));
            }
            Reveal::Beam => {
                let pass = self.fx.pass_seconds();
                let head = ink(&d) * ((secs % pass) / pass);
                d = slice(&d, head - BEAM_TAIL, head);
            }
        }
        if self.fx.glitch {
            d = glitch(d, secs);
        }
        if self.fx.scanline {
            d = scanline(d, secs);
        }
        if self.fx.crt {
            d = crt(d, secs, self.ends);
        }
        d
    }

    fn is_static(&self) -> bool {
        self.fx.is_none() && self.inner.is_static()
    }

    fn finished(&self, t: Duration) -> bool {
        self.duration().is_some_and(|d| t >= d)
    }

    /// A trace or beam on content that never ends by itself lasts one pass.
    fn duration(&self) -> Option<Duration> {
        self.inner.duration().or_else(|| {
            let pass = self.fx.pass_seconds();
            match self.fx.reveal {
                Reveal::None => None,
                Reveal::Trace => Some(Duration::from_secs_f32(pass + TRACE_HOLD)),
                Reveal::Beam => Some(Duration::from_secs_f32(pass)),
            }
        })
    }

    fn on_air(&mut self) {
        self.inner.on_air();
    }

    /// After the CRT has come on; a trace mostly drawn; a beam halfway round.
    fn preview_time(&self) -> Option<Duration> {
        let base = self.inner.preview_time().map_or(0.0, |d| d.as_secs_f32());
        let t = match self.fx.reveal {
            Reveal::None => base,
            Reveal::Trace => self.fx.pass_seconds() * 0.7,
            Reveal::Beam => self.fx.pass_seconds() * 0.5,
        };
        Some(Duration::from_secs_f32(if self.fx.crt { t.max(CRT_ON + 0.1) } else { t }))
    }
}

// ---------- geometry ----------

fn points(p: &Polyline) -> Vec<Vec2> {
    let mut pts = p.points.clone();
    if p.closed && pts.len() > 1 {
        pts.push(pts[0]);
    }
    pts
}

fn length(p: &Polyline) -> f32 {
    points(p).windows(2).map(|w| w[0].dist(w[1])).sum()
}

fn ink(d: &Drawing) -> f32 {
    d.paths.iter().map(length).sum()
}

/// The part of the drawing between `from` and `to`, measured along its lines in order.
pub fn slice(d: &Drawing, from: f32, to: f32) -> Drawing {
    let mut out = Vec::new();
    let mut at = 0.0;
    for p in &d.paths {
        let pts = points(p);
        let len = length(p);
        if at + len > from && at < to {
            let mut piece = Vec::new();
            let mut walked = at;
            for w in pts.windows(2) {
                let seg = w[0].dist(w[1]);
                let (a, b) = ((from - walked).max(0.0), (to - walked).min(seg));
                if a < b || (seg == 0.0 && a <= 0.0 && b >= 0.0) {
                    let k = |s: f32| if seg > 0.0 { w[0].lerp(w[1], s / seg) } else { w[0] };
                    if piece.is_empty() {
                        piece.push(k(a));
                    }
                    piece.push(k(b));
                }
                walked += seg;
            }
            if !piece.is_empty() {
                out.push(Polyline { points: piece, closed: false, intensity: p.intensity });
            }
        }
        at += len;
        if at >= to {
            break;
        }
    }
    Drawing { paths: out }
}

fn bounds(d: &Drawing) -> Option<(Vec2, Vec2)> {
    let mut it = d.paths.iter().flat_map(|p| &p.points);
    let first = *it.next()?;
    Some(it.fold((first, first), |(lo, hi), p| (Vec2::new(lo.x.min(p.x), lo.y.min(p.y)), Vec2::new(hi.x.max(p.x), hi.y.max(p.y)))))
}

/// Splits a line into the pieces inside and outside the band y0 <= y <= y1.
fn split_band(p: &Polyline, y0: f32, y1: f32) -> Vec<(bool, Vec<Vec2>)> {
    let pts = points(p);
    let inside = |q: Vec2| q.y >= y0 && q.y <= y1;
    if pts.len() == 1 {
        return vec![(inside(pts[0]), pts)];
    }
    let mut out: Vec<(bool, Vec<Vec2>)> = Vec::new();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut cuts = vec![0.0, 1.0];
        for y in [y0, y1] {
            if (a.y - y) * (b.y - y) < 0.0 {
                cuts.push((y - a.y) / (b.y - a.y));
            }
        }
        cuts.sort_by(f32::total_cmp);
        for c in cuts.windows(2) {
            let (s, e) = (a.lerp(b, c[0]), a.lerp(b, c[1]));
            let flag = inside(s.lerp(e, 0.5));
            match out.last_mut() {
                Some((f, piece)) if *f == flag && piece.last() == Some(&s) => piece.push(e),
                _ => out.push((flag, vec![s, e])),
            }
        }
    }
    out
}

/// Rebuilds the drawing from band-split pieces, moving or dropping the inside ones.
fn band(d: Drawing, y0: f32, y1: f32, inside: impl Fn(Vec<Vec2>) -> Option<Vec<Vec2>>) -> Drawing {
    let mut paths = Vec::new();
    for p in &d.paths {
        for (flag, pts) in split_band(p, y0, y1) {
            let kept = if flag { inside(pts) } else { Some(pts) };
            if let Some(pts) = kept {
                paths.push(Polyline { points: pts, closed: false, intensity: p.intensity });
            }
        }
    }
    Drawing { paths }
}

// ---------- effects ----------

/// Every ~1.7 s, sometimes, for a fraction of a second: one or two horizontal bands slide
/// sideways, jumping to new offsets 20 times a second.
fn glitch(d: Drawing, t: f32) -> Drawing {
    let window = (t / 1.7) as u64;
    let start = window as f32 * 1.7 + rand01(window * 7) * 1.2;
    let length = 0.12 + rand01(window * 7 + 1) * 0.25;
    if t < start || t >= start + length || rand01(window * 7 + 2) > 0.75 {
        return d;
    }
    let Some((lo, hi)) = bounds(&d) else { return d };
    let height = (hi.y - lo.y).max(0.2);
    let tick = (t * 20.0) as u64;
    let bands = 1 + u64::from(rand01(tick * 11) > 0.5);
    let mut d = d;
    for b in 0..bands {
        let seed = tick * 31 + b * 7;
        let centre = lo.y + rand01(seed) * height;
        let half = height * (0.04 + rand01(seed + 1) * 0.08);
        let sign = if rand01(seed + 2) > 0.5 { 1.0 } else { -1.0 };
        let dx = sign * (0.04 + rand01(seed + 3) * 0.18);
        d = band(d, centre - half, centre + half, |pts| Some(pts.into_iter().map(|p| Vec2::new((p.x + dx).clamp(-1.0, 1.0), p.y)).collect()));
    }
    d
}

/// A blank stripe a tenth of the picture tall, rolling top to bottom every 3 s.
fn scanline(d: Drawing, t: f32) -> Drawing {
    let Some((lo, hi)) = bounds(&d) else { return d };
    let stripe = ((hi.y - lo.y) * 0.1).max(0.04);
    let travel = hi.y - lo.y + stripe;
    let top = hi.y + stripe - (t / 3.0).fract() * travel;
    band(d, top - stripe, top, |_| None)
}

/// CRT power: on = dot, then a line widening out, then the line opening up into the
/// picture; off = the reverse, ending on a dot that blinks out.
fn crt(d: Drawing, t: f32, ends: Option<f32>) -> Drawing {
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    let (sx, sy, dot) = if t < CRT_ON {
        let p = t / CRT_ON;
        if p < 0.2 {
            (0.0, 0.0, true)
        } else if p < 0.5 {
            (ease((p - 0.2) / 0.3), 0.01, false)
        } else {
            (1.0, 0.01 + 0.99 * ease((p - 0.5) / 0.5), false)
        }
    } else if let Some(left) = ends.map(|e| e - t).filter(|&l| l < CRT_OFF) {
        let q = 1.0 - left.max(0.0) / CRT_OFF;
        if q < 0.5 {
            (1.0, 1.0 - 0.99 * ease(q / 0.5), false)
        } else if q < 0.8 {
            (1.0 - ease((q - 0.5) / 0.3), 0.01, false)
        } else {
            (0.0, 0.0, true)
        }
    } else {
        return d;
    };
    if dot {
        let ring = (0..10).map(|k| Vec2::new(0.012, 0.0).rotate(std::f32::consts::TAU * k as f32 / 10.0)).collect();
        return Drawing { paths: vec![Polyline::closed(ring)] };
    }
    let mut d = d;
    for p in d.paths.iter_mut().flat_map(|p| &mut p.points) {
        *p = Vec2::new(p.x * sx, p.y * sy);
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::TestPattern;

    fn square() -> Drawing {
        let s = 0.5;
        Drawing { paths: vec![Polyline::closed(vec![Vec2::new(-s, -s), Vec2::new(s, -s), Vec2::new(s, s), Vec2::new(-s, s)])] }
    }

    fn wrap(fx: Effects) -> FxSource {
        FxSource::new(Box::new(TestPattern::parse("square").unwrap()), fx, 10.0, 10.0)
    }

    #[test]
    fn slice_measures_along_the_lines() {
        let s = slice(&square(), 0.0, 1.5);
        assert!((ink(&s) - 1.5).abs() < 1e-4);
        let s = slice(&square(), 3.9, 4.1);
        assert!((ink(&s) - 0.1).abs() < 1e-4, "up to the end of the loop");
    }

    #[test]
    fn beam_is_a_short_streak_that_goes_round() {
        let mut b = wrap(Effects { reveal: Reveal::Beam, reveal_seconds: 10.0, ..Default::default() });
        let a = b.drawing(Duration::from_secs(2));
        let c = b.drawing(Duration::from_secs(6));
        assert!(ink(&a) <= BEAM_TAIL + 1e-4 && ink(&a) > 0.05);
        assert_ne!(a, c, "it moves");
        assert!(b.finished(Duration::from_secs(10)) || b.duration().is_none());
    }

    #[test]
    fn scanline_blanks_a_stripe_and_rolls() {
        let mut s = wrap(Effects { scanline: true, ..Default::default() });
        let full = ink(&TestPattern::parse("square").unwrap().drawing(Duration::ZERO));
        let a = s.drawing(Duration::from_secs_f32(0.5));
        assert!(ink(&a) < full, "something blanked");
        assert_ne!(a, s.drawing(Duration::from_secs_f32(1.5)), "the stripe moves");
    }

    #[test]
    fn crt_starts_as_a_dot_opens_up_and_switches_off_at_the_end() {
        let mut c = wrap(Effects { crt: true, ..Default::default() });
        let size = |d: &Drawing| bounds(d).map_or(0.0, |(lo, hi)| (hi.x - lo.x).max(hi.y - lo.y));
        assert!(size(&c.drawing(Duration::from_secs_f32(0.05))) < 0.03, "dot");
        let line = c.drawing(Duration::from_secs_f32(0.25));
        let (lo, hi) = bounds(&line).unwrap();
        assert!(hi.y - lo.y < 0.05 && hi.x - lo.x > 0.1, "a horizontal line");
        assert!(size(&c.drawing(Duration::from_secs(5))) > 1.5, "the picture");
        assert!(size(&c.drawing(Duration::from_secs_f32(9.95))) < 0.03, "back to a dot at the end");
    }

    #[test]
    fn glitch_moves_a_band_some_of_the_time() {
        let mut g = wrap(Effects { glitch: true, ..Default::default() });
        let plain = TestPattern::parse("square").unwrap().drawing(Duration::ZERO);
        let changed = (0..400).filter(|k| g.drawing(Duration::from_secs_f32(*k as f32 * 0.05)) != plain).count();
        assert!(changed > 5 && changed < 300, "glitches in {changed} of 400 frames");
    }

    #[test]
    fn effects_json_is_compact_and_defaults() {
        assert!(Effects::default().is_none());
        let fx: Effects = serde_json::from_str(r#"{"crt":true,"reveal":"beam"}"#).unwrap();
        assert!(fx.crt && fx.reveal == Reveal::Beam && !fx.glitch);
    }
}
