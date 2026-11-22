//! The Radio slide: a channel the receiver (`crate::sdr`) watches, drawn live as an
//! S-meter or a spectrum trace, in the laser font. Without a receiver it says why, and still plays, so the
//! playlist doesn't skip it.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::anim::label_in;
use super::Source;
use crate::font::{FontName, StrokeFont};
use crate::geom::{Drawing, Polyline, Vec2};
use crate::sdr::{RadioState, Snapshot, Status};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RadioStyle {
    /// A needle on an S-unit arc, with the channel and its reading.
    #[default]
    Meter,
    /// The band around the channels as a live trace, each channel marked.
    Spectrum,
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
}

impl Default for RadioItem {
    fn default() -> Self {
        Self { name: "SIMPLEX".into(), freq_mhz: 146.52, style: RadioStyle::Meter, open_db: 10.0 }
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
        self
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

    fn meter(&mut self, snap: Option<&Snapshot>, dt: f32) -> Vec<Polyline> {
        let over = snap.and_then(|s| s.channel(self.item.hz())).filter(|_| self.trouble(snap).is_none()).map(|c| c.over());
        let target = over.unwrap_or(0.0);
        let k = if target > self.needle { (dt / 0.05).min(1.0) } else { (dt / 0.6).min(1.0) };
        self.needle += (target - self.needle) * k;

        // An arc from S0 (left) to S9+40 (right), ticks at S1, 3, 5, 7, 9, +20, +40.
        let (centre, r) = (Vec2::new(0.0, -0.45), 0.85);
        let (from, to) = (150.0_f32, 30.0_f32);
        let full = 94.0; // dB over the floor at the right end (S9+40)
        let angle = |db: f32| (from + (to - from) * (db / full).clamp(0.0, 1.0)).to_radians();
        let at = |a: f32, r: f32| centre + Vec2::new(a.cos(), a.sin()) * r;
        let mut out = Vec::new();
        let steps = 16;
        out.push(Polyline::open((0..=steps).map(|i| at(angle(full * i as f32 / steps as f32), r)).collect()));
        for db in [6.0, 18.0, 30.0, 42.0, 54.0, 74.0, 94.0] {
            let a = angle(db);
            out.push(Polyline::open(vec![at(a, r), at(a, r - if db == 54.0 { 0.12 } else { 0.07 })]));
        }
        out.push(Polyline::open(vec![at(angle(self.needle), 0.12), at(angle(self.needle), r - 0.03)]));

        let reading = match (self.trouble(snap), over) {
            (Some(t), _) => t,
            (None, Some(o)) => s_reading(o),
            (None, None) => "-".into(),
        };
        out.extend(label_in(self.font, &self.item.title(), Vec2::new(0.0, -0.62), 0.14));
        out.extend(label_in(self.font, &reading, Vec2::new(0.0, -0.85), 0.12));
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
            RadioStyle::Meter => self.meter(snap.as_ref(), dt),
            RadioStyle::Spectrum => self.spectrum(snap.as_ref()),
        };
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
    fn draws_in_both_styles_without_a_receiver() {
        for style in [RadioStyle::Meter, RadioStyle::Spectrum] {
            let mut r = Radio::new(&RadioItem { style, ..Default::default() }, None);
            let d = r.drawing(Duration::ZERO);
            assert!(d.paths.len() > 3, "{style:?}");
            assert_eq!(r.trouble(None).as_deref(), Some("RADIO OFF IN CONFIG"));
        }
    }
}
