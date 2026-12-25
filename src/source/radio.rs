//! The Radio slide: a channel the receiver (`crate::sdr`) watches, drawn live as an
//! S-meter or a spectrum trace, in the laser font. Without a receiver it says why, and still plays, so the
//! playlist doesn't skip it.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::anim::{label_in, rand01};
use super::Source;
use crate::font::{FontName, StrokeFont};
use crate::geom::{Drawing, Polyline, Vec2};
use crate::sdr::audio::ENVELOPE_HZ;
use crate::sdr::{RadioState, Snapshot, Status, KEYING_SECONDS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RadioStyle {
    /// A needle on an S-unit arc, with the channel and its reading.
    #[default]
    Meter,
    /// The band around the channels as a live trace.
    Spectrum,
    /// What's being sent, scrolling right to left: Morse (tone or carrier) as dots and
    /// dashes, voice as its syllables.
    Keying,
}

/// A Radio item's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RadioItem {
    /// What to call the channel on the wall: "SIMPLEX", "FOX".
    pub name: String,
    pub freq_mhz: f64,
    pub style: RadioStyle,
    /// Squelch: open this many dB over the noise floor.
    pub open_db: f32,
    /// Watch for SSTV pictures starting: their mode shows on the slide for a while.
    pub sstv: bool,
    /// Cut in over the playlist when the channel comes alive after a quiet spell.
    pub break_in: bool,
    /// Quiet needed before a transmission breaks in (0 = every transmission).
    pub quiet_minutes: f32,
    /// A transmission breaks in once it has lasted this long (a kerchunk doesn't).
    pub min_seconds: f32,
    /// The break-in ends this long after the transmission does...
    pub hang_seconds: f32,
    /// ...or after this long at most.
    pub max_seconds: f32,
}

impl Default for RadioItem {
    fn default() -> Self {
        Self {
            name: "SIMPLEX".into(),
            freq_mhz: 146.52,
            style: RadioStyle::Meter,
            open_db: 10.0,
            sstv: false,
            break_in: false,
            quiet_minutes: 5.0,
            min_seconds: 1.0,
            hang_seconds: 3.0,
            max_seconds: 60.0,
        }
    }
}

/// Where a channel may be: the RTL-SDR's range with an R820T tuner.
pub const FREQ_MHZ: std::ops::RangeInclusive<f64> = 24.0..=1766.0;

impl RadioItem {
    pub fn hz(&self) -> u64 {
        if FREQ_MHZ.contains(&self.freq_mhz) { (self.freq_mhz * 1e6).round() as u64 } else { 0 }
    }

    pub fn sanitized(mut self) -> Self {
        self.name = self.name.trim().to_uppercase().chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(16).collect();
        self.freq_mhz = if self.freq_mhz.is_finite() { self.freq_mhz.clamp(*FREQ_MHZ.start(), *FREQ_MHZ.end()) } else { 146.52 };
        // 1 kHz steps: finer than any channel plan, and the receiver keys channels by it.
        self.freq_mhz = (self.freq_mhz * 1000.0).round() / 1000.0;
        self.open_db = if self.open_db.is_finite() { self.open_db.clamp(3.0, 40.0) } else { 10.0 };
        let fit = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        self.quiet_minutes = fit(self.quiet_minutes, 0.0, 1440.0, 5.0);
        self.min_seconds = fit(self.min_seconds, 0.0, 30.0, 1.0);
        self.hang_seconds = fit(self.hang_seconds, 0.0, 60.0, 3.0);
        self.max_seconds = fit(self.max_seconds, 5.0, 600.0, 60.0);
        self
    }

    /// Whether the receiver has to demodulate this channel's audio.
    pub fn wants_audio(&self) -> bool {
        self.sstv || self.style == RadioStyle::Keying
    }

    /// "FOX 146.565"
    pub fn title(&self) -> String {
        let f = format!("{:.3}", self.freq_mhz);
        if self.name.is_empty() { f } else { format!("{} {f}", self.name) }
    }
}

/// S-units over the noise floor: 6 dB each, S9 at +54, then dB over S9.
pub fn s_reading(over_db: f32) -> String {
    let s = (over_db / 6.0).floor() as i32;
    if s >= 9 {
        let plus = ((over_db - 54.0) / 10.0).floor() as i32 * 10;
        if plus > 0 { format!("S9+{plus}") } else { "S9".into() }
    } else {
        format!("S{}", s.max(0))
    }
}

/// How fast the meter's shape turns while its channel is open, radians a second.
const SPIN: f32 = 0.6;
/// The most a corner jitters, as a share of the shape's radius (at S9+40).
const JITTER: f32 = 0.15;
/// New jitter this many times a second.
const JITTER_HZ: f32 = 20.0;

/// The S-meter's shape for `over_db` (dB over the noise), centred on `at`, turned `turn`.
/// Corners count S-units: with `m` = S-units, the corners sit at 2πk/m for k = 0..=⌊m⌋,
/// so the last one grows out of the first as the level rises, and at a whole S-unit the
/// shape is regular. Over S9 a notch between each pair of corners pinches it into a star.
/// It grows with the level (S1 small, S9 most of the field, a little more to S9+40), and
/// each corner jitters in and out by up to `JITTER` of the radius, more the stronger the
/// signal; `seed` picks the jitter (a new one `JITTER_HZ` times a second).
pub fn s_shape(over_db: f32, at: Vec2, turn: f32, seed: u64) -> Polyline {
    let m = (over_db / 6.0).clamp(1.0, 9.0);
    let plus = ((over_db - 54.0) / 40.0).clamp(0.0, 1.0);
    let r = 0.1 + 0.45 * (m - 1.0) / 8.0 + 0.12 * plus;
    let star = plus * 0.55;
    let shake = JITTER * ((over_db - 6.0) / 88.0).clamp(0.0, 1.0);
    let mut n = 0u64;
    let mut wobble = || {
        n += 1;
        1.0 + shake * (2.0 * rand01(seed.wrapping_mul(64).wrapping_add(n)) - 1.0)
    };
    let corners = m.floor() as usize;
    let up = std::f32::consts::FRAC_PI_2 + turn;
    let point = |a: f32, r: f32| at + Vec2::new((up + a).cos(), (up + a).sin()) * r;
    let tau = std::f32::consts::TAU;
    let mut pts = Vec::new();
    for k in 0..=corners {
        let a = tau * k as f32 / m;
        if k == corners && (a - tau).abs() < 1e-4 {
            break; // a whole S-unit: the last corner is the first
        }
        pts.push(point(a, r * wobble()));
        if star > 0.0 {
            let next = if k == corners { tau } else { tau * (k + 1) as f32 / m };
            pts.push(point((a + next) / 2.0, r * (1.0 - star) * wobble()));
        }
    }
    if pts.len() < 2 {
        // Below S1, or exactly S1: a small dot (a tiny ring, so it's drawn as a point).
        return Polyline::closed((0..6).map(|i| point(tau * i as f32 / 6.0, 0.015)).collect());
    }
    Polyline::closed(pts)
}

pub struct Radio {
    item: RadioItem,
    radio: Option<Arc<RadioState>>,
    font: &'static StrokeFont,
    /// The needle, with meter ballistics: up fast, down slowly.
    needle: f32,
    last_t: Option<Duration>,
}

impl Radio {
    /// Always the laser font: capitals, fewer strokes, quicker to scan live.
    pub fn new(item: &RadioItem, radio: Option<Arc<RadioState>>) -> Self {
        Self { item: item.clone().sanitized(), radio, font: StrokeFont::named(FontName::Laser), needle: 0.0, last_t: None }
    }

    /// Why there's no reading, if there isn't one.
    fn trouble(&self, snap: Option<&Snapshot>) -> Option<String> {
        let Some(s) = snap else { return Some("RADIO OFF IN CONFIG".into()) };
        match &s.status {
            Status::Running if s.channel(self.item.hz()).is_none() => Some("NOT IN TUNING".into()),
            Status::Running => None,
            Status::Off => Some("RADIO OFF IN CONFIG".into()),
            Status::Idle | Status::Starting => Some("TUNING".into()),
            Status::Down(_) => Some("NO RECEIVER".into()),
        }
    }

    /// The S-meter, drawn the way galvos like: one closed shape, no jumps. Its corners count
    /// the S-units (S1 a dot, S2 a line, S3 a triangle ... S9 nine corners), the next
    /// corner growing out as the level climbs; over S9 it pinches into a star. It turns
    /// while the channel is open. One line of text under it.
    fn meter(&mut self, snap: Option<&Snapshot>, t: f32, dt: f32) -> Vec<Polyline> {
        let trouble = self.trouble(snap);
        let ch = snap.and_then(|s| s.channel(self.item.hz())).filter(|_| trouble.is_none());
        let target = ch.map_or(0.0, |c| c.over());
        // Meter ballistics: up fast, down slowly.
        let k = if target > self.needle { (dt / 0.05).min(1.0) } else { (dt / 0.6).min(1.0) };
        self.needle += (target - self.needle) * k;
        let open = ch.is_some_and(|c| c.open);
        // A slow turn while it's open; at rest, a corner points straight up.
        let turn = if open { t * SPIN } else { 0.0 };
        let mut out = vec![s_shape(self.needle, Vec2::new(0.0, 0.12), turn, (t * JITTER_HZ) as u64)];
        let line = match (&trouble, ch) {
            (Some(t), _) => t.clone(),
            (None, Some(c)) if c.open => format!("{} {}", self.item.name, s_reading(self.needle)),
            _ => self.item.title(),
        };
        out.extend(label_in(self.font, &line, Vec2::new(0.0, -0.84), 0.14));
        out
    }

    fn spectrum(&self, snap: Option<&Snapshot>) -> Vec<Polyline> {
        let mut out = Vec::new();
        let trouble = self.trouble(snap);
        let s = snap.filter(|s| !s.spectrum.is_empty() && trouble.is_none());
        let (left, right, base, top) = (-0.9_f32, 0.9_f32, -0.35_f32, 0.55_f32);
        if let Some(s) = s {
            // Scaled from the noise (the quieter half's middle) to 50 dB over it.
            let mut sorted = s.spectrum.clone();
            sorted.sort_by(f32::total_cmp);
            let noise = sorted[sorted.len() / 4];
            let n = s.spectrum.len();
            let pts = s
                .spectrum
                .iter()
                .enumerate()
                .map(|(i, db)| {
                    let x = left + (right - left) * i as f32 / (n - 1).max(1) as f32;
                    Vec2::new(x, base + (top - base) * ((db - noise + 3.0) / 53.0).clamp(0.0, 1.0))
                })
                .collect();
            out.push(Polyline::open(pts));
        } else {
            out.push(Polyline::open(vec![Vec2::new(left, base), Vec2::new(right, base)]));
        }
        // Only a reason or an open channel gets a second line: fewer strokes to draw.
        let reading = match (&trouble, snap.and_then(|s| s.channel(self.item.hz()))) {
            (Some(t), _) => Some(t.clone()),
            (None, Some(c)) if c.open => Some(format!("ON AIR {}", s_reading(c.over()))),
            _ => None,
        };
        out.extend(label_in(self.font, &self.item.title(), Vec2::new(0.0, -0.62), 0.14));
        if let Some(reading) = reading {
            out.extend(label_in(self.font, &reading, Vec2::new(0.0, -0.85), 0.12));
        }
        out
    }
}

impl Radio {
    /// The last `KEYING_SECONDS` of what's been sent, scrolling right to left: the carrier
    /// as a step, the audio on top of it, scaled to the loudest moment shown.
    fn keying(&self, snap: Option<&Snapshot>) -> Vec<Polyline> {
        let mut out = Vec::new();
        let trouble = self.trouble(snap);
        let ch = snap.and_then(|s| s.channel(self.item.hz())).filter(|_| trouble.is_none());
        let (left, right, base, top) = (-0.9_f32, 0.9_f32, -0.3_f32, 0.5_f32);
        let full = (KEYING_SECONDS * ENVELOPE_HZ) as usize;
        // Every 6th value (30 ms, finer than a fast dit) as the loudest of its six: ~200 points.
        const POOL: usize = 6;
        let values: Vec<f32> = ch.map(|c| c.keying.iter().copied().collect()).unwrap_or_default();
        let peak = values.iter().copied().fold(0.3_f32, f32::max);
        let slots = full / POOL;
        let start = slots.saturating_sub(values.len().div_ceil(POOL));
        let pts: Vec<Vec2> = (0..slots)
            .map(|i| {
                let v = if i < start {
                    0.0
                } else {
                    let a = (i - start) * POOL;
                    values.get(a..(a + POOL).min(values.len())).map_or(0.0, |w| w.iter().copied().fold(0.0, f32::max))
                };
                let x = left + (right - left) * i as f32 / (slots - 1) as f32;
                Vec2::new(x, base + (top - base) * (v / peak).clamp(0.0, 1.0))
            })
            .collect();
        out.push(Polyline::open(pts));
        let reading = match (&trouble, ch) {
            (Some(t), _) => Some(t.clone()),
            (None, Some(c)) if c.open => Some(format!("ON AIR {}", s_reading(c.over()))),
            _ => None,
        };
        out.extend(label_in(self.font, &self.item.title(), Vec2::new(0.0, -0.62), 0.14));
        if let Some(reading) = reading {
            out.extend(label_in(self.font, &reading, Vec2::new(0.0, -0.85), 0.12));
        }
        out
    }

    /// `SSTV ROBOT 36` across the top for a while after a picture's header was heard.
    fn sstv_banner(&self, snap: Option<&Snapshot>) -> Vec<Polyline> {
        let Some(c) = snap.and_then(|s| s.channel(self.item.hz())) else { return Vec::new() };
        match (c.sstv, c.sstv_at) {
            (Some(mode), Some(at)) if self.item.sstv && at.elapsed() < SSTV_SHOWN => {
                label_in(self.font, &format!("SSTV {mode}"), Vec2::new(0.0, 0.78), 0.13)
            }
            _ => Vec::new(),
        }
    }
}

/// How long a decoded SSTV mode stays up (a Robot 36 picture takes 36 s).
const SSTV_SHOWN: Duration = Duration::from_secs(40);

impl Source for Radio {
    fn name(&self) -> String {
        format!("radio:{}", self.item.title())
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        // The first frame (or a still preview) shows the reading as it is now.
        let dt = self.last_t.map_or(f32::INFINITY, |l| t.saturating_sub(l).as_secs_f32());
        self.last_t = Some(t);
        let snap = self.radio.as_ref().map(|r| r.snapshot());
        let paths = match self.item.style {
            RadioStyle::Meter => self.meter(snap.as_ref(), t.as_secs_f32(), dt),
            RadioStyle::Spectrum => self.spectrum(snap.as_ref()),
            RadioStyle::Keying => self.keying(snap.as_ref()),
        };
        let mut paths = paths;
        paths.extend(self.sstv_banner(snap.as_ref()));
        Drawing { paths }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s_units_are_six_db_and_then_tens_over_s9() {
        assert_eq!(s_reading(0.0), "S0");
        assert_eq!(s_reading(13.0), "S2");
        assert_eq!(s_reading(54.0), "S9");
        assert_eq!(s_reading(66.0), "S9+10");
        assert_eq!(s_reading(95.0), "S9+40");
    }

    #[test]
    fn settings_are_cleaned_and_read_with_defaults() {
        let r: RadioItem = serde_json::from_str(r#"{"name":" fox ","freq_mhz":146.56549}"#).unwrap();
        let r = r.sanitized();
        assert_eq!((r.name.as_str(), r.freq_mhz, r.hz()), ("FOX", 146.565, 146_565_000));
        assert_eq!(r.title(), "FOX 146.565");
        assert_eq!(RadioItem { freq_mhz: 5.0, ..Default::default() }.hz(), 0, "out of the dongle's range");
    }

    #[test]
    fn the_meter_shape_has_a_corner_per_s_unit_and_turns_to_a_star_over_s9() {
        let corners = |db: f32| s_shape(db, Vec2::new(0.0, 0.0), 0.0, 1).points.len();
        assert_eq!(corners(0.0), 6, "below S1: the dot");
        assert_eq!(corners(12.0), 2, "S2: a line");
        assert_eq!(corners(18.0), 3, "S3: a triangle");
        assert_eq!(corners(19.5), 4, "S3 and a bit: a fourth corner growing");
        assert_eq!(corners(42.0), 7);
        assert_eq!(corners(54.0), 9, "S9");
        assert_eq!(corners(74.0), 18, "S9+20: nine points, nine notches");
        // The growing corner starts on the first one and opens out smoothly.
        let p = s_shape(18.3, Vec2::new(0.0, 0.0), 0.0, 1).points;
        assert!(p[3].dist(p[0]) < 0.05, "{:?}", p);
        let q = s_shape(23.7, Vec2::new(0.0, 0.0), 0.0, 1).points;
        assert!(q[3].dist(q[0]) > 0.2);
    }

    #[test]
    fn the_shape_grows_and_jitters_more_with_the_signal_never_past_15_percent() {
        let radii = |db: f32, seed: u64| -> Vec<f32> { s_shape(db, Vec2::new(0.0, 0.0), 0.0, seed).points.iter().map(|p| p.dist(Vec2::new(0.0, 0.0))).collect() };
        let biggest = |db: f32| (0..50).flat_map(|s| radii(db, s)).fold(0.0, f32::max);
        assert!(biggest(18.0) < biggest(36.0) && biggest(36.0) < biggest(54.0) && biggest(54.0) < biggest(94.0));
        // Jitter: a regular shape at S2 barely moves; at S9 the corners spread, within 15 %.
        let spread = |db: f32| {
            let all: Vec<f32> = (0..200).flat_map(|s| radii(db, s)).collect();
            let (lo, hi) = (all.iter().copied().fold(f32::MAX, f32::min), all.iter().copied().fold(0.0, f32::max));
            let mid = (lo + hi) / 2.0;
            (hi - lo) / 2.0 / mid
        };
        assert!(spread(12.0) < 0.02, "{}", spread(12.0));
        assert!(spread(54.0) > 0.05 && spread(54.0) <= JITTER + 1e-3, "{}", spread(54.0));
        assert!(spread(54.0) < spread(80.0) + 0.02);
        // The same seed gives the same shape (previews and tests are repeatable).
        assert_eq!(radii(60.0, 3), radii(60.0, 3));
    }

    /// Writes a contact sheet of the meter's shapes to $SHEET (an SVG).
    #[test]
    #[ignore]
    fn shape_sheet() {
        let levels = [3.0, 9.0, 12.0, 15.0, 18.0, 21.0, 24.0, 36.0, 48.0, 54.0, 74.0, 94.0];
        let mut svg = String::from(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 330"><rect width="1200" height="330" fill="#111"/>"##);
        for (i, db) in levels.iter().enumerate() {
            let (cx, cy) = (100.0 + 200.0 * (i % 6) as f32, 90.0 + 160.0 * (i / 6) as f32);
            let p = s_shape(*db, Vec2::new(0.0, 0.0), 0.0, 7);
            let pts: Vec<String> = p.points.iter().map(|q| format!("{},{}", cx + q.x * 130.0, cy - q.y * 130.0)).collect();
            svg += &format!(r##"<polygon points="{}" fill="none" stroke="#3f3" stroke-width="2"/><text x="{cx}" y="{}" fill="#aaa" font-size="16" text-anchor="middle">{}</text>"##, pts.join(" "), cy + 78.0, s_reading(*db));
        }
        svg += "</svg>";
        std::fs::write(std::env::var("SHEET").unwrap(), svg).unwrap();
    }

    #[test]
    fn draws_in_every_style_without_a_receiver() {
        for style in [RadioStyle::Meter, RadioStyle::Spectrum, RadioStyle::Keying] {
            let mut r = Radio::new(&RadioItem { style, ..Default::default() }, None);
            let d = r.drawing(Duration::ZERO);
            assert!(d.paths.len() > 3, "{style:?}");
            assert_eq!(r.trouble(None).as_deref(), Some("RADIO OFF IN CONFIG"));
        }
    }
}
