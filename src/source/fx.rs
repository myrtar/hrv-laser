//! Effects any playlist item can carry: glitch, rolling tear rows, rolling ripples, a
//! rolling blank-out stripe, CRT power on/off, sparkle, one of those picked at random each
//! run, and drawing the picture as a trace or as a slow beam. They work on the drawing (content space), so they combine with each other
//! and with any content.

use std::f32::consts::TAU;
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
    /// Two rows roll down the picture a picture apart, so one at a time, each sliding
    /// sideways what it crosses.
    pub tear: bool,
    /// Rows roll up and down the picture on a sine wave, half a picture apart, so two at a
    /// time, pulling what they cross into a sharp squiggle; every other one swings 1.2× as far.
    pub ripple: bool,
    /// A blank stripe (a tenth of the picture's height) rolls down through it.
    pub scanline: bool,
    /// Comes on like a CRT (dot, line, picture) and goes off the same way.
    pub crt: bool,
    /// Random points twinkle: the beam rests a moment on a few vertices at a time, each
    /// brightening and fading over a few tenths of a second.
    pub sparkle: bool,
    /// One more of the above, picked at random each time the item comes on (from those not
    /// already set).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub random: bool,
    pub reveal: Reveal,
    /// Seconds per trace or beam pass; 0 = default (8 for a trace, 20 for a beam).
    pub reveal_seconds: f32,
}

impl Effects {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }

    /// As set, with `random` made into one more effect (from those not already set) by
    /// `seed`. Trace and beam are never picked: they change how long the item runs.
    pub fn resolved(&self, seed: u64) -> Effects {
        let mut fx = self.clone();
        if !fx.random {
            return fx;
        }
        fx.random = false;
        let mut pool: Vec<&mut bool> = [&mut fx.glitch, &mut fx.tear, &mut fx.ripple, &mut fx.scanline, &mut fx.crt, &mut fx.sparkle]
            .into_iter()
            .filter(|on| !**on)
            .collect();
        if !pool.is_empty() {
            let k = (seed % pool.len() as u64) as usize;
            *pool[k] = true;
        }
        fx
    }

    /// Without the random pick: how previews show it.
    pub fn without_random(&self) -> Effects {
        Effects { random: false, ..self.clone() }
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
    /// As the item has them (`random` included).
    set: Effects,
    /// As this run draws them: `set` with its random pick made.
    fx: Effects,
    /// Advances for each random pick.
    seed: u64,
    /// The last time drawn: earlier again means the item has started over (a held item's
    /// repeat), which gets a new random pick.
    last: f32,
    /// How long the item stays up, if known, so the CRT can switch off at the end.
    ends: Option<f32>,
}

impl FxSource {
    /// `seconds`: the item's fixed time (0 = until its content is done); `fallback`: how
    /// long items without a natural end stay up; `cap`: the longest an item that ends by
    /// itself is left up (the CRT switches off by then).
    pub fn new(inner: Box<dyn Source>, fx: Effects, seconds: f32, fallback: f32, cap: f32) -> Self {
        let mut s = Self::open_ended(inner, fx);
        s.ends = Some(if seconds > 0.0 { seconds } else { s.duration().map_or(fallback, |d| d.as_secs_f32().min(cap)) });
        s
    }

    /// For previews and takes: no end, so no switch-off.
    pub fn open_ended(inner: Box<dyn Source>, fx: Effects) -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
        let mut s = Self { inner, fx: fx.clone(), set: fx, seed, last: 0.0, ends: None };
        s.pick();
        s
    }

    /// Makes this run's random pick (if the item has Random).
    fn pick(&mut self) {
        // SplitMix64: consecutive seeds give unrelated picks.
        self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        self.fx = self.set.resolved(z ^ (z >> 31));
    }
}

impl Source for FxSource {
    fn name(&self) -> String {
        format!("{}+fx", self.inner.name())
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        let secs = t.as_secs_f32();
        if self.set.random && secs + 0.25 < self.last {
            self.pick();
        }
        self.last = secs;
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
        if self.fx.tear {
            d = tear(d, secs);
        }
        if self.fx.ripple {
            d = ripple(d, secs);
        }
        if self.fx.scanline {
            d = scanline(d, secs);
        }
        if self.fx.crt {
            d = crt(d, secs, self.ends);
        }
        // Last, so it twinkles on the picture as the other effects have left it.
        if self.fx.sparkle {
            d = sparkle(d, secs);
        }
        d
    }

    fn is_static(&self) -> bool {
        self.set.is_none() && self.inner.is_static()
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
                out.push(Polyline { points: piece, closed: false, intensity: p.intensity, holds: Vec::new(), own_dwell: false });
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
                paths.push(Polyline { points: pts, closed: false, intensity: p.intensity, holds: Vec::new(), own_dwell: false });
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

/// Two rows rolling top to bottom a whole picture apart, sliding what they cross to opposite
/// sides: the glitch's sideways jump held steady, so the picture always carries a tear. That
/// far apart they can't both be on the picture, so they take it in turns: one row crosses,
/// then the other, leaning the other way.
fn tear(d: Drawing, t: f32) -> Drawing {
    /// Seconds for a row to roll from the top of the picture to the bottom.
    const CROSS: f32 = 2.6;
    /// Row height, as a share of the picture's height.
    const THICK: f32 = 0.09;
    /// How far a row slides, in normalized units.
    const SHIFT: f32 = 0.12;
    const ROWS: usize = 2;
    let Some((lo, hi)) = bounds(&d) else { return d };
    let row = ((hi.y - lo.y) * THICK).max(0.04);
    // The rows share the cycle evenly, so stretching it to ROWS pictures' worth of roll
    // spaces them a picture apart, each off the picture while the other crosses it.
    let travel = ROWS as f32 * (hi.y - lo.y + row);
    let mut d = d;
    for k in 0..ROWS {
        let rolled = (t / (CROSS * ROWS as f32) + k as f32 / ROWS as f32).fract();
        let top = hi.y + row - rolled * travel;
        let dx = if k % 2 == 0 { SHIFT } else { -SHIFT };
        d = band(d, top - row, top, |pts| Some(pts.into_iter().map(|p| Vec2::new((p.x + dx).clamp(-1.0, 1.0), p.y)).collect()));
    }
    d
}

/// Rows rolling up the picture, slowing, then down it and back, their speed a sine wave: at
/// its fastest a row would cross the picture in 5.2 s. Each pulls what it crosses into a sharp squiggle: right in its lower half, left in its upper half, straight
/// again at its edges and middle. They follow each other half a picture apart, so there are
/// always two: as one is halfway off the top, the next is halfway on at the bottom. Every
/// other row swings 1.2× as far.
fn ripple(d: Drawing, t: f32) -> Drawing {
    /// Seconds a row would take across the picture at its top speed.
    const ROLL: f32 = 5.2;
    /// Seconds from top speed upward, through top speed downward, to top speed upward again.
    const PERIOD: f32 = 10.0;
    /// Row height, as a share of the picture's height.
    const THICK: f32 = 0.12;
    /// How far the squiggle's points swing, in normalized units. Well under a quarter of the
    /// row's height per side, so each zig comes out taller than it is wide: sharp, not wavy.
    const SHIFT: f32 = 0.08;
    /// From one row to the next, as a share of the picture's height.
    const SPACING: f32 = 0.5;
    /// Rows in the loop: enough that one is well off the top before it comes round again, and
    /// even, so the bigger ones keep alternating.
    const ROWS: usize = 4;
    /// Every other row's swing, against the first's.
    const BIGGER: f32 = 1.2;
    let Some((lo, hi)) = bounds(&d) else { return d };
    let row = ((hi.y - lo.y) * THICK).max(0.05);
    let travel = hi.y - lo.y + row;
    // (At least a row, so they don't overlap on a very flat picture.)
    let spacing = ((hi.y - lo.y) * SPACING).max(row);
    let cycle = ROWS as f32 * spacing;
    // How far the rows have rolled up since the start: the speed, a cosine, summed.
    let climb = travel / ROLL * PERIOD / TAU * (TAU * t / PERIOD).sin();
    let mut d = d;
    for k in 0..ROWS {
        let rolled = (climb + k as f32 * spacing).rem_euclid(cycle);
        if rolled >= travel {
            continue; // off the picture, waiting to come round
        }
        let bottom = lo.y - row + rolled;
        let swing = SHIFT * if k % 2 == 1 { BIGGER } else { 1.0 };
        // Cut the lines where the squiggle turns: a band only cuts them at its own edges, so
        // without these a line crossing the row would come out leaning, with no points to it.
        for cut in [0.25, 0.5, 0.75] {
            d = band(d, bottom, bottom + row * cut, Some);
        }
        d = band(d, bottom, bottom + row, |pts| {
            Some(
                pts.into_iter()
                    .map(|p| {
                        let u = ((p.y - bottom) / row).clamp(0.0, 1.0);
                        // 0 → +1 → −1 → 0 up the row, in straight strokes.
                        let zig = if u < 0.25 {
                            4.0 * u
                        } else if u < 0.75 {
                            1.0 - 4.0 * (u - 0.25)
                        } else {
                            -1.0 + 4.0 * (u - 0.75)
                        };
                        Vec2::new((p.x + swing * zig).clamp(-1.0, 1.0), p.y)
                    })
                    .collect(),
            )
        });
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
/// New sparkles start this many times a second.
const SPARKLE_HZ: f32 = 10.0;
/// Points a sparkle holds the beam for, step by step through its life: brightening, then
/// fading. At its peak it's the light of a line ~0.3 of the field long, in one spot.
const SPARKLE_LIFE: [u16; 3] = [6, 14, 6];

/// Twinkles: brief beam dwells at random vertices of the lit strokes, a few at a time (one
/// per 40 vertices, 2 to 6), each brightening and fading over `SPARKLE_LIFE`.
fn sparkle(mut d: Drawing, t: f32) -> Drawing {
    let vertices: Vec<(usize, usize)> = d
        .paths
        .iter()
        .enumerate()
        .filter(|(_, p)| p.intensity > 0.0)
        .flat_map(|(i, p)| (0..p.points.len()).map(move |j| (i, j)))
        .collect();
    if vertices.is_empty() {
        return d;
    }
    let alive = (vertices.len() / 40).clamp(2, 6);
    let per_step = alive.div_ceil(SPARKLE_LIFE.len());
    let now = (t.max(0.0) * SPARKLE_HZ) as u64;
    for (age, &points) in SPARKLE_LIFE.iter().enumerate() {
        let Some(born) = now.checked_sub(age as u64) else { continue };
        for k in 0..per_step as u64 {
            let pick = rand01(born.wrapping_mul(0x9E37_79B9).wrapping_add(k * 0x85EB_CA6B) ^ 0x5bd1_e995);
            let (i, j) = vertices[((pick * vertices.len() as f32) as usize).min(vertices.len() - 1)];
            d.paths[i].holds.push((j, points));
        }
    }
    d
}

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
        FxSource::new(Box::new(TestPattern::parse("square").unwrap()), fx, 10.0, 10.0, 180.0)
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
    fn random_adds_one_unset_effect_each_run() {
        let plain = Effects { tear: true, ..Default::default() };
        assert_eq!(plain.resolved(7), plain, "no Random: as set");
        let set = Effects { random: true, ..plain.clone() };
        let on = |fx: &Effects| [fx.glitch, fx.tear, fx.ripple, fx.scanline, fx.crt, fx.sparkle].iter().filter(|b| **b).count();
        let mut seen = std::collections::HashSet::new();
        for seed in 0..50 {
            let fx = set.resolved(seed);
            assert!(!fx.random && fx.tear && on(&fx) == 2 && fx.reveal == Reveal::None, "{fx:?}");
            seen.insert(format!("{fx:?}"));
        }
        assert_eq!(seen.len(), 5, "any of the five not already set");
        let all = Effects { glitch: true, tear: true, ripple: true, scanline: true, crt: true, sparkle: true, random: true, ..Default::default() };
        assert_eq!(on(&all.resolved(3)), 6, "nothing left to add");

        // On air: picked when it starts, and again each time it starts over.
        let mut src = wrap(set);
        let mut picks = std::collections::HashSet::new();
        for _ in 0..30 {
            src.drawing(Duration::from_secs(4));
            picks.insert(format!("{:?}", src.fx));
            src.drawing(Duration::ZERO);
            assert_eq!(on(&src.fx), 2);
        }
        assert!(picks.len() >= 3, "a fresh pick on each run: {picks:?}");
        let before = format!("{:?}", src.fx);
        for k in 0..40 {
            src.drawing(Duration::from_secs_f32(k as f32 * 0.1));
        }
        assert_eq!(format!("{:?}", src.fx), before, "kept through the run");
    }

    /// Content that runs longer than the show leaves it up.
    struct Long;
    impl Source for Long {
        fn name(&self) -> String {
            "long".into()
        }
        fn drawing(&mut self, _t: Duration) -> Drawing {
            square()
        }
        fn duration(&self) -> Option<Duration> {
            Some(Duration::from_secs(400))
        }
    }

    #[test]
    fn crt_switches_off_by_the_cap_on_content_that_runs_longer() {
        let mut c = FxSource::new(Box::new(Long), Effects { crt: true, ..Default::default() }, 0.0, 5.0, 180.0);
        let size = |d: &Drawing| bounds(d).map_or(0.0, |(lo, hi)| (hi.x - lo.x).max(hi.y - lo.y));
        assert!(size(&c.drawing(Duration::from_secs(100))) > 0.9, "the picture");
        assert!(size(&c.drawing(Duration::from_secs_f32(179.95))) < 0.03, "a dot as it's cut at 3:00");
    }

    #[test]
    fn glitch_moves_a_band_some_of_the_time() {
        let mut g = wrap(Effects { glitch: true, ..Default::default() });
        let plain = TestPattern::parse("square").unwrap().drawing(Duration::ZERO);
        let changed = (0..400).filter(|k| g.drawing(Duration::from_secs_f32(*k as f32 * 0.05)) != plain).count();
        assert!(changed > 5 && changed < 300, "glitches in {changed} of 400 frames");
    }

    #[test]
    fn tear_rows_take_turns_a_picture_apart() {
        let mut s = wrap(Effects { tear: true, ..Default::default() });
        let plain = TestPattern::parse("square").unwrap().drawing(Duration::ZERO);
        // The square spans ±0.8, so anything past that has been slid sideways. Highest first,
        // to follow a row down the picture.
        let slid = |d: &Drawing, side: f32| {
            let ys = d.paths.iter().flat_map(|p| &p.points).filter(|p| p.x * side > 0.8 + 1e-3);
            ys.map(|p| p.y).max_by(f32::total_cmp)
        };
        // A row apart, so one is always off the picture: a tear at every moment, but never two.
        for k in 0..104 {
            let d = s.drawing(Duration::from_secs_f32(k as f32 * 0.05));
            assert!((ink(&d) - ink(&plain)).abs() < 1e-3, "it slides the picture about, it doesn't blank any of it");
            let (right, left) = (slid(&d, 1.0), slid(&d, -1.0));
            assert!(right.is_some() != left.is_some(), "one row on the picture, one off it");
        }
        // Each row rolls on down, taking 2.6 s to cross; then the other one, leaning the other
        // way; and the pair comes back round in 5.2 s.
        let mut at = |t: f32, side: f32| slid(&s.drawing(Duration::from_secs_f32(t)), side).unwrap();
        let row = [at(0.1, 1.0), at(1.2, 1.0), at(2.3, 1.0)];
        assert!(row[0] > row[1] && row[1] > row[2], "rolling downward: {row:?}");
        let left = [at(2.8, -1.0), at(5.0, -1.0)];
        assert!(left[0] > left[1], "then the same again on the left: {left:?}");
        let (before, after) = (at(0.3, 1.0), at(5.5, 1.0));
        assert!((before - after).abs() < 1e-3, "one cycle later, the same picture");
    }

    #[test]
    fn ripple_rolls_two_squiggles_up_and_down_the_picture() {
        let mut s = wrap(Effects { ripple: true, ..Default::default() });
        let plain = TestPattern::parse("square").unwrap().drawing(Duration::ZERO);
        let pts = |d: &Drawing| d.paths.iter().flat_map(|p| p.points.clone()).collect::<Vec<_>>();
        // The square spans ±0.8 (rows 0.192 tall). A second in, the second row, a bigger
        // one, is the one near the middle; its points are looked for around its own centre.
        let climb = |t: f32| 1.792 / 5.2 * 10.0 / TAU * (TAU * t / 10.0).sin();
        let centre = -0.8 - 0.096 + 0.8 + climb(1.0);
        let d = s.drawing(Duration::from_secs_f32(1.0));
        let mid: Vec<Vec2> = pts(&d).into_iter().filter(|p| p.x > 0.0 && (p.y - centre).abs() < 0.1).collect();
        let right = mid.iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
        let left = mid.iter().min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
        assert!((right.x - 0.896).abs() < 1e-3 && (right.y - centre + 0.048).abs() < 1e-3, "right point in the lower half: {right:?}");
        assert!((left.x - 0.704).abs() < 1e-3 && (left.y - centre - 0.048).abs() < 1e-3, "left point in the upper half: {left:?}");
        // The heights of the rows' right points on the square's right side, for a row swinging
        // this far.
        let tips = |d: &Drawing, swing: f32| {
            let mut ys: Vec<f32> = pts(d).iter().filter(|p| (p.x - 0.8 - swing).abs() < 1e-3).map(|p| p.y).collect();
            ys.sort_by(f32::total_cmp);
            ys.dedup_by(|a, b| (*a - *b).abs() < 1e-2);
            ys
        };
        // At every moment there are two, half a picture apart, never one and never three: a
        // plain one and one swinging 1.2× as far (0.096 against 0.08). Nothing is blanked, and
        // the squiggles add only a little length.
        for k in 0..200 {
            let d = s.drawing(Duration::from_secs_f32(0.013 + k as f32 * 0.07));
            let (plain_row, bigger) = (tips(&d, 0.08), tips(&d, 0.096));
            assert_eq!((plain_row.len(), bigger.len()), (1, 1), "frame {k}: {plain_row:?} {bigger:?}");
            assert!(((plain_row[0] - bigger[0]).abs() - 0.8).abs() < 1e-2, "half a picture apart");
            assert!(ink(&d) >= ink(&plain) - 1e-3 && ink(&d) < ink(&plain) * 1.15, "ink {} against {}", ink(&d), ink(&plain));
        }
        // Its speed is a sine wave: a picture and a row (1.792) every 5.2 s upward at first,
        // still a quarter of the way through its ten seconds, as fast downward at half way.
        let mut at = |t: f32| tips(&s.drawing(Duration::from_secs_f32(t)), 0.096)[0];
        let mut speed = |t: f32| (at(t + 0.05) - at(t - 0.05)) / 0.1;
        let top = 1.792 / 5.2;
        assert!((speed(0.05) - top).abs() < 5e-3, "up at top speed: {}", speed(0.05));
        assert!(speed(2.5).abs() < 5e-3, "turning: {}", speed(2.5));
        assert!((speed(5.0) + top).abs() < 5e-3, "down at top speed: {}", speed(5.0));
        assert!((speed(1.25) - top * 0.5f32.sqrt()).abs() < 5e-3, "easing between: {}", speed(1.25));
        assert!((at(1.0) - at(11.0)).abs() < 1e-3, "ten seconds on, the same picture");
    }

    #[test]
    fn sparkles_hold_a_few_vertices_brightening_then_fading() {
        let mut s = wrap(Effects { sparkle: true, ..Default::default() });
        let holds = |d: &Drawing| -> Vec<(usize, usize, u16)> {
            d.paths.iter().enumerate().flat_map(|(i, p)| p.holds.iter().map(move |h| (i, h.0, h.1))).collect()
        };
        let a = holds(&s.drawing(Duration::from_millis(1250)));
        // The square: 2 alive, so one new each step, three ages: 6, 14 and 6 points.
        assert_eq!(a.len(), 3, "{a:?}");
        let mut pts: Vec<u16> = a.iter().map(|h| h.2).collect();
        pts.sort();
        assert_eq!(pts, [6, 6, 14]);
        assert!(a.iter().all(|&(i, j, _)| i == 0 && j < 4));
        // The same moment, the same sparkles; a moment later, they've moved on.
        assert_eq!(holds(&s.drawing(Duration::from_millis(1250))), a);
        let later: Vec<_> = (0..20).map(|k| holds(&s.drawing(Duration::from_millis(2000 + 100 * k)))).collect();
        assert!(later.iter().any(|h| *h != a));
        // Nothing else about the picture changes.
        let plain = wrap(Effects::default()).drawing(Duration::ZERO);
        let mut sparkled = s.drawing(Duration::from_millis(1250));
        sparkled.paths.iter_mut().for_each(|p| p.holds.clear());
        assert_eq!(sparkled, plain);
        assert!(!s.is_static());
    }

    #[test]
    fn effects_json_is_compact_and_defaults() {
        assert!(Effects::default().is_none());
        let fx: Effects = serde_json::from_str(r#"{"crt":true,"tear":true,"ripple":true,"reveal":"beam"}"#).unwrap();
        assert!(fx.crt && fx.tear && fx.ripple && fx.reveal == Reveal::Beam && !fx.glitch);
    }
}



