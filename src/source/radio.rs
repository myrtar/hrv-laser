//! The Radio slide: a channel the receiver (`crate::sdr`) watches, drawn live as an
//! S-meter or a spectrum trace, in the laser font. It's one channel, or each time it comes on the
//! strongest of those a group's slides name. Without a receiver it says why, and still plays, so the
//! playlist doesn't skip it.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::anim::{label_in, rand01};
use super::Source;
use crate::font::{FontName, StrokeFont, CAP_HEIGHT};
use crate::geom::{Drawing, Polyline, Vec2};
use crate::sdr::audio::ENVELOPE_HZ;
use crate::sdr::{scan, RadioState, Snapshot, Status, KEYING_SECONDS};
use crate::show::ShowStore;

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
    /// Show the strongest channel of this group's (its id) instead of `freq_mhz`, chosen each
    /// time the item comes on; the last few shown sit out (`sdr::scan`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<String>,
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
            scan: None,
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
        self.scan = self.scan.filter(|g| !g.is_empty());
        // Breaking in is for one channel's own item.
        self.break_in &= self.scan.is_none();
        self
    }

    /// Whether the receiver has to demodulate this channel's audio.
    pub fn wants_audio(&self) -> bool {
        self.sstv || self.style == RadioStyle::Keying
    }

    /// "FOX 146.565", or for a scanning item what it scans.
    pub fn title(&self) -> String {
        match &self.scan {
            Some(group) => format!("strongest of {group}"),
            None => self.channel(),
        }
    }

    /// "FOX 146.565"
    pub fn channel(&self) -> String {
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

/// How much of the field's width text may take.
const FIELD: f32 = 1.84;

pub struct Radio {
    item: RadioItem,
    radio: Option<Arc<RadioState>>,
    /// For a scanning item: the show its list comes from, and whether it's chosen yet.
    store: Option<Arc<ShowStore>>,
    chosen: bool,
    /// On the wall, not a preview: it holds the receiver on its channel.
    on_air: bool,
    font: &'static StrokeFont,
    /// The needle, with meter ballistics: up fast, down slowly.
    needle: f32,
    last_t: Option<Duration>,
}

impl Radio {
    /// Always the laser font: capitals, fewer strokes, quicker to scan live.
    pub fn new(item: &RadioItem, radio: Option<Arc<RadioState>>) -> Self {
        Self { item: item.clone().sanitized(), radio, store: None, chosen: false, on_air: false, font: StrokeFont::named(FontName::Laser), needle: 0.0, last_t: None }
    }

    /// With the show, for a scanning item's list of frequencies.
    pub fn with_show(mut self, store: Arc<ShowStore>) -> Self {
        self.store = Some(store);
        self
    }

    /// A scanning item's channel, picked once it's on: the strongest now. Until every
    /// channel has been listened to it waits, a few seconds at most.
    fn choose(&mut self, t: Duration) {
        let (Some(group), Some(store), Some(radio)) = (&self.item.scan, &self.store, &self.radio) else { return };
        let snap = radio.snapshot();
        if self.chosen || !matches!(snap.status, Status::Running) {
            return;
        }
        let stops = scan::stops(&store.read(), group);
        let all = stops.iter().all(|s| snap.channel(s.hz).is_some_and(|c| c.measured));
        if self.on_air && !all && t < SCAN_WAIT {
            return;
        }
        if let Some(stop) = radio.feature(group, &stops, self.on_air) {
            (self.item.name, self.item.freq_mhz) = (stop.name, stop.hz as f64 / 1e6);
            self.chosen = true;
        }
    }

    /// Why there's no reading, if there isn't one.
    fn trouble(&self, snap: Option<&Snapshot>) -> Option<String> {
        let Some(s) = snap else { return Some("RADIO OFF IN CONFIG".into()) };
        match &s.status {
            Status::Running if self.item.scan.is_some() && !self.chosen => Some(match (&self.store, &self.item.scan) {
                (Some(show), Some(group)) if scan::stops(&show.read(), group).is_empty() => "NO FREQUENCIES".into(),
                _ => "SCANNING".into(),
            }),
            Status::Running if s.channel(self.item.hz()).is_none() => Some("TUNING".into()),
            Status::Running => None,
            Status::Off => Some("RADIO OFF IN CONFIG".into()),
            Status::Idle | Status::Starting => Some("TUNING".into()),
            Status::Down(_) => Some("NO RECEIVER".into()),
        }
    }

    /// The channel's title along the bottom, always, so viewers can tune to it, and what's
    /// happening there above it. A title too long for a line puts its frequency under it.
    fn foot(&self, reading: Option<String>) -> Vec<Polyline> {
        if self.item.scan.is_some() && !self.chosen {
            return self.line(&reading.unwrap_or_default(), -0.84, 0.14);
        }
        let title = self.item.channel();
        let (mut out, over) = if self.width(&title, 0.14) <= FIELD || self.item.name.is_empty() {
            (self.line(&title, -0.84, 0.14), -0.64)
        } else {
            let mut two = self.line(&self.item.name, -0.68, 0.12);
            two.extend(self.line(&format!("{:.3}", self.item.freq_mhz), -0.87, 0.14));
            (two, -0.51)
        };
        if let Some(r) = reading {
            out.extend(self.line(&r, over, 0.1));
        }
        out
    }

    fn width(&self, text: &str, height: f32) -> f32 {
        self.font.layout(text).1 * height / CAP_HEIGHT
    }

    /// A line of text centred at height `y`, `height` tall or as much as fits across.
    fn line(&self, text: &str, y: f32, height: f32) -> Vec<Polyline> {
        let fit = (FIELD / self.width(text, height).max(1e-3)).min(1.0);
        label_in(self.font, text, Vec2::new(0.0, y), height * fit)
    }

    /// The S-meter, drawn the way galvos like: one closed shape, no jumps. Its corners count
    /// the S-units (S1 a dot, S2 a line, S3 a triangle ... S9 nine corners), the next
    /// corner growing out as the level climbs; over S9 it pinches into a star. It turns
    /// while the channel is open. The channel's title is always along the bottom, so viewers
    /// can tune to it; its reading goes above while it's open.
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
        out.extend(self.foot(trouble.or(open.then(|| s_reading(self.needle)))));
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
        out.extend(self.foot(reading));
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
        out.extend(self.foot(reading));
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

/// How long a scanning slide waits for channels not listened to yet.
const SCAN_WAIT: Duration = Duration::from_secs(4);

/// How long a decoded SSTV mode stays up (a Robot 36 picture takes 36 s).
const SSTV_SHOWN: Duration = Duration::from_secs(40);

impl Source for Radio {
    fn name(&self) -> String {
        format!("radio:{}", self.item.title())
    }

    fn on_air(&mut self) {
        self.on_air = true;
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        // The first frame (or a still preview) shows the reading as it is now.
        let dt = self.last_t.map_or(f32::INFINITY, |l| t.saturating_sub(l).as_secs_f32());
        self.last_t = Some(t);
        self.choose(t);
        if let Some(r) = self.radio.as_ref().filter(|_| self.on_air && (self.chosen || self.item.scan.is_none())) {
            r.latch(self.item.hz());
        }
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

    #[test]
    fn a_scanning_slide_picks_the_strongest_each_time_it_comes_on_and_holds_the_receiver_there() {
        use crate::sdr::ChannelState;
        use crate::show::{Group, Show};
        let dir = std::env::temp_dir().join(format!("hrv-radio-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ShowStore::open(&dir).unwrap();
        let slide = |t: &str| serde_json::from_value(serde_json::json!({"id": t, "content": {"kind": "text", "text": t}})).unwrap();
        let items = ["One 146.510", "Two 146.520", "Three 146.530", "Four 146.540", "Five 146.550"].map(slide).into();
        store.update(|s| { *s = Show { groups: vec![Group { id: "f".into(), name: "F".into(), shuffle: false, items }], ..Default::default() }; Ok(()) }).unwrap();
        let radio = RadioState::standalone();
        let item = RadioItem { scan: Some("f".into()), break_in: true, ..Default::default() };
        assert!(!item.clone().sanitized().break_in);
        let show = |on_air: bool| {
            let mut r = Radio::new(&item, Some(radio.clone())).with_show(store.clone());
            if on_air {
                r.on_air();
            }
            r.drawing(Duration::ZERO);
            r
        };
        radio.update(|s| s.status = Status::Running);
        assert_eq!(show(true).trouble(Some(&radio.snapshot())).as_deref(), Some("SCANNING"), "nothing measured yet");
        assert_eq!(radio.latched(), None, "so the receiver's left to scan");
        let hear = |db: [f32; 5]| radio.update(|s| {
            s.channels = db.iter().enumerate().map(|(i, db)| ChannelState { hz: 146_510_000 + 10_000 * i as u64, steady: db - 50.0, level: db - 50.0, floor: -50.0, measured: true, ..Default::default() }).collect();
        });
        hear([0.0, 20.0, 30.0, 10.0, 5.0]);
        assert_eq!(show(false).item.channel(), "THREE 146.530");
        let names: Vec<String> = (0..5).map(|_| show(true).item.name).collect();
        assert_eq!(names, ["THREE", "TWO", "FOUR", "FIVE", "THREE"], "previews don't count as shown");
        assert_eq!(radio.latched(), Some(146_530_000));
        // On the air, the title stays put: the same strokes along the bottom, plus a reading.
        let foot = |open: bool| {
            radio.update(|s| s.channels.iter_mut().for_each(|c| c.open = open));
            let mut r = Radio::new(&RadioItem { freq_mhz: 146.55, name: "FIVE".into(), ..Default::default() }, Some(radio.clone()));
            let all = r.drawing(Duration::ZERO).paths;
            let title: Vec<Polyline> = all.iter().filter(|p| p.points.iter().all(|q| q.y < -0.75)).cloned().collect();
            (title, all.len())
        };
        let (quiet, busy) = (foot(false), foot(true));
        assert!(!quiet.0.is_empty() && quiet.0 == busy.0 && busy.1 > quiet.1);
        // However long the title, in every style, it stays in the field and draws steadily.
        for style in [RadioStyle::Meter, RadioStyle::Spectrum, RadioStyle::Keying] {
            for name in ["NATIONAL SIMPLEX CALLING", "WWWWWWWWWWWWWWWWWWWWWWWWWWWW", "FOX 1", ""] {
                let mut r = Radio::new(&RadioItem { style, freq_mhz: 146.55, ..Default::default() }, Some(radio.clone()));
                r.item.name = name.into();
                let d = r.drawing(Duration::ZERO);
                assert!(d.paths.iter().flat_map(|p| &p.points).all(|q| q.x.abs() <= 0.95 && q.y.abs() <= 1.0), "{style:?} {name}");
                eprintln!("{style:?} {name:?}: {:.0} Hz", 20_000.0 / crate::optimizer::optimize_for(&d, &Default::default(), 20_000, 1.0).len() as f32);
            }
        }
        // Someone new comes up strong: they're next.
        hear([40.0, 20.0, 30.0, 10.0, 5.0]);
        assert_eq!(show(true).item.channel(), "ONE 146.510");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
