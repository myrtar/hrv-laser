//! Signals on the DAC's spare colour channels: a steady level, PWM, Morse code, or a text
//! message as serial data (for a light-sensor receiver: LiFi-style on-off keying).
//!
//! The Helios has four channels (red, green, blue, intensity), and the laser uses only the
//! ones in `[helios] channels`; the others are free. Each free channel can carry one of
//! these, generated point by point at the scan rate, so their timing is as exact as the
//! points themselves (50 µs steps at 20K pps). They run all the time, whatever the show
//! is doing, rests included; only a blackout turns them off. An event's beacon (`crate::beacon`) takes
//! its channel over from the signal set here for as long as it sends.
//!
//! Never wire a laser to a channel used for these: it would be switched on and off with
//! the mirrors standing still. A laser's channel goes in `[helios] channels`, which these
//! can't use.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::beacon::Beacon;
use crate::source::cw;

/// The colour channels by name, in the Helios's order. Index = `Channel as usize`.
pub const CHANNELS: [&str; 4] = ["red", "green", "blue", "intensity"];

/// What one channel sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum Signal {
    /// A steady level.
    On {
        #[serde(default = "full")]
        level: f32,
    },
    /// Square wave: `hz` cycles a second, on for `duty` (0..1) of each.
    Pwm {
        hz: f32,
        duty: f32,
        #[serde(default = "full")]
        level: f32,
    },
    /// `text` in Morse code at `wpm` (PARIS timing), over and over with a word gap between.
    Morse {
        text: String,
        wpm: f32,
        #[serde(default = "full")]
        level: f32,
    },
    /// `text` as serial data, over and over: 8N1 like a UART (idle on, a start bit off, 8
    /// data bits least significant first with on = 1, a stop bit on), `gap_ms` of idle
    /// between repeats. `invert` swaps on and off throughout.
    Data {
        text: String,
        baud: f32,
        #[serde(default = "default_gap")]
        gap_ms: f32,
        #[serde(default)]
        invert: bool,
        #[serde(default = "full")]
        level: f32,
    },
}

fn full() -> f32 {
    1.0
}

fn default_gap() -> f32 {
    100.0
}

/// What's wired to each channel, in the user's words ("IR fox on blue"), by channel name.
pub type Names = std::collections::BTreeMap<String, String>;

/// Names with their text cleaned; the blank ones are left out.
pub fn clean_names(names: Names) -> anyhow::Result<Names> {
    let mut out = Names::new();
    for (channel, name) in names {
        if !CHANNELS.contains(&channel.as_str()) {
            anyhow::bail!("no colour channel {channel:?}");
        }
        if !crate::show::strip_unsafe(&name, false).trim().is_empty() {
            let name = crate::show::clean_text(&name, crate::show::NAME_MAX, false, "channel name")?;
            out.insert(channel, name);
        }
    }
    Ok(out)
}

/// Every channel's signal, `None` = off. Saved with the show.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signals {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub red: Option<Signal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub green: Option<Signal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blue: Option<Signal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intensity: Option<Signal>,
}

impl Signals {
    pub fn is_empty(&self) -> bool {
        self.channels().iter().all(|s| s.is_none())
    }

    pub fn channels(&self) -> [&Option<Signal>; 4] {
        [&self.red, &self.green, &self.blue, &self.intensity]
    }

    /// Checks the values, naming the channel and the problem. `pps` bounds what can be
    /// timed: nothing faster than two points a cycle or bit.
    pub fn check(&self, pps: u32) -> anyhow::Result<()> {
        let max = pps as f32 / 2.0;
        for (name, s) in CHANNELS.iter().zip(self.channels()) {
            let Some(s) = s else { continue };
            let level = match s {
                Signal::On { level } | Signal::Pwm { level, .. } | Signal::Morse { level, .. } | Signal::Data { level, .. } => *level,
            };
            let fail = |why: String| anyhow::anyhow!("{name}: {why}");
            if !(0.0..=1.0).contains(&level) {
                return Err(fail("level is 0 to 100 %".into()));
            }
            match s {
                Signal::On { .. } => {}
                Signal::Pwm { hz, duty, .. } => {
                    if !(*hz > 0.0 && *hz <= max) {
                        return Err(fail(format!("PWM runs from just over 0 to {max:.0} Hz at {pps} pps")));
                    }
                    if !(0.0..=1.0).contains(duty) {
                        return Err(fail("duty is 0 to 100 %".into()));
                    }
                }
                Signal::Morse { text, wpm, .. } => {
                    if !(1.0..=100.0).contains(wpm) {
                        return Err(fail("Morse runs from 1 to 100 WPM".into()));
                    }
                    if text.chars().count() > 1000 {
                        return Err(fail("the text is 1000 characters at most".into()));
                    }
                    if cw::keying(text).marks.is_empty() {
                        return Err(fail("nothing in that text can be sent in Morse".into()));
                    }
                }
                Signal::Data { text, baud, gap_ms, .. } => {
                    if !(*baud >= 1.0 && *baud <= max) {
                        return Err(fail(format!("data runs from 1 to {max:.0} baud at {pps} pps")));
                    }
                    if text.is_empty() || text.len() > 1000 {
                        return Err(fail("the message is 1 to 1000 bytes".into()));
                    }
                    if !(0.0..=60_000.0).contains(gap_ms) {
                        return Err(fail("the gap is 0 to 60,000 ms".into()));
                    }
                }
            }
        }
        Ok(())
    }

    /// Ready to play from `start` (seconds from the start of output), with the channels that
    /// carry the laser left off.
    pub fn compile(&self, start: f64, laser: &[usize]) -> Compiled {
        let mut c = Compiled::default();
        for (i, s) in self.channels().into_iter().enumerate() {
            if laser.contains(&i) {
                continue;
            }
            c.channels[i] = s.as_ref().map(|s| (Wave::of(s), start));
        }
        c
    }
}

/// A signal turned into what the output thread needs: a level for any moment.
#[derive(Clone, Debug)]
enum Wave {
    Steady(u8),
    /// Period and on-time in seconds.
    Pwm { period: f64, on: f64, level: u8 },
    /// Key-down spans in seconds, and the message's length.
    Keyed { marks: Vec<(f64, f64)>, length: f64, level: u8 },
    /// One bool per bit time (true = on), played over and over.
    Bits { bits: Vec<bool>, bit: f64, level: u8 },
}

fn byte(level: f32) -> u8 {
    (level.clamp(0.0, 1.0) * 255.0).round() as u8
}

impl Wave {
    fn of(s: &Signal) -> Self {
        match s {
            Signal::On { level } => Self::Steady(byte(*level)),
            Signal::Pwm { hz, duty, level } => {
                let period = 1.0 / *hz as f64;
                Self::Pwm { period, on: period * duty.clamp(0.0, 1.0) as f64, level: byte(*level) }
            }
            Signal::Morse { text, wpm, level } => {
                // PARIS: a dit is 1.2 / WPM seconds.
                let unit = 1.2 / *wpm as f64;
                let k = cw::keying(text);
                Self::Keyed {
                    marks: k.marks.iter().map(|&(a, b)| (a as f64 * unit, b as f64 * unit)).collect(),
                    length: k.units as f64 * unit,
                    level: byte(*level),
                }
            }
            Signal::Data { text, baud, gap_ms, invert, level } => {
                let mut bits = Vec::new();
                for b in text.bytes() {
                    bits.push(false); // start
                    bits.extend((0..8).map(|i| b >> i & 1 == 1));
                    bits.push(true); // stop
                }
                let bit = 1.0 / *baud as f64;
                let idle = ((*gap_ms as f64 / 1000.0) / bit).round() as usize;
                bits.extend(std::iter::repeat_n(true, idle.max(1)));
                if *invert {
                    bits.iter_mut().for_each(|b| *b = !*b);
                }
                Self::Bits { bits, bit, level: byte(*level) }
            }
        }
    }

    fn at(&self, t: f64) -> u8 {
        match self {
            Self::Steady(l) => *l,
            Self::Pwm { period, on, level } => {
                if t.rem_euclid(*period) < *on { *level } else { 0 }
            }
            Self::Keyed { marks, length, level } => {
                let t = t.rem_euclid(*length);
                // The last mark that starts at or before t: is t inside it?
                let i = marks.partition_point(|m| m.0 <= t);
                if i > 0 && t < marks[i - 1].1 { *level } else { 0 }
            }
            Self::Bits { bits, bit, level } => {
                let n = (t / bit) as usize % bits.len();
                if bits[n] { *level } else { 0 }
            }
        }
    }
}

/// Every channel, ready to play. Shared with the output thread behind an `Arc`, swapped
/// whole when the settings change.
#[derive(Clone, Debug, Default)]
pub struct Compiled {
    /// Each with when it began, in seconds from the start of output.
    channels: [Option<(Wave, f64)>; 4],
}

impl Compiled {
    pub fn is_empty(&self) -> bool {
        self.channels.iter().all(Option::is_none)
    }

    /// Puts a beacon on its channel in place of any signal there, its message beginning at
    /// `start`. Never on a channel that carries the laser.
    pub fn put_beacon(&mut self, b: &Beacon, start: f64, laser: &[usize]) {
        let i = b.channel as usize;
        if laser.contains(&i) {
            return;
        }
        let t = b.timing();
        let marks = t.marks.iter().map(|&(a, b)| (a as f64 * t.unit, b as f64 * t.unit)).collect();
        self.channels[i] = Some((Wave::Keyed { marks, length: t.length, level: 255 }, start));
    }

    /// Each channel's level (0..255) `t` seconds from the start of output; 0 where off.
    pub fn levels(&self, t: f64) -> [u8; 4] {
        std::array::from_fn(|i| self.channels[i].as_ref().map_or(0, |(w, start)| w.at(t - start)))
    }
}

pub type Shared = Arc<std::sync::Mutex<Arc<Compiled>>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(s: Signal) -> Wave {
        Wave::of(&s)
    }

    #[test]
    fn pwm_is_on_for_its_duty_of_each_cycle() {
        let w = wave(Signal::Pwm { hz: 100.0, duty: 0.25, level: 1.0 });
        assert_eq!(w.at(0.001), 255);
        assert_eq!(w.at(0.003), 0, "a quarter of 10 ms is 2.5 ms");
        assert_eq!(w.at(0.0101), 255, "the next cycle");
        let on = (0..20_000).filter(|i| w.at(*i as f64 / 20_000.0) > 0).count();
        assert!((on as f32 / 20_000.0 - 0.25).abs() < 0.001, "{on}");
    }

    #[test]
    fn morse_keys_the_letters_at_paris_timing_and_repeats() {
        // E (.) then a word gap: a 60 ms dit at 20 WPM, message 8 units long.
        let w = wave(Signal::Morse { text: "E".into(), wpm: 20.0, level: 0.5 });
        assert_eq!(w.at(0.030), 128, "key down, at half level");
        assert_eq!(w.at(0.070), 0, "the gap after it");
        assert_eq!(w.at(8.0 * 0.06 + 0.03), 128, "round again");
    }

    #[test]
    fn data_is_8n1_least_significant_bit_first_with_an_idle_gap() {
        // 'A' = 0x41 = 0100_0001: start 0, bits 1 0 0 0 0 0 1 0, stop 1, then idle.
        let w = wave(Signal::Data { text: "A".into(), baud: 1000.0, gap_ms: 5.0, invert: false, level: 1.0 });
        let sent: Vec<u8> = (0..15).map(|i| u8::from(w.at((i as f64 + 0.5) / 1000.0) > 0)).collect();
        assert_eq!(sent, [0, 1, 0, 0, 0, 0, 0, 1, 0, 1, 1, 1, 1, 1, 1]);
        assert_eq!(w.at(15.5 / 1000.0), 0, "the next start bit");
        let inv = wave(Signal::Data { text: "A".into(), baud: 1000.0, gap_ms: 5.0, invert: true, level: 1.0 });
        assert_eq!(inv.at(0.0005), 255, "inverted: the start bit is on");
    }

    #[test]
    fn the_lasers_own_channels_are_never_used_and_bad_values_are_refused() {
        let s = Signals { green: Some(Signal::On { level: 1.0 }), blue: Some(Signal::On { level: 1.0 }), ..Default::default() };
        assert_eq!(s.compile(0.0, &[1]).levels(0.0), [0, 0, 255, 0], "green carries the laser: left alone");
        let ok = |s: Signal| Signals { red: Some(s), ..Default::default() }.check(20_000);
        assert!(ok(Signal::Pwm { hz: 10_001.0, duty: 0.5, level: 1.0 }).is_err(), "over half the scan rate");
        assert!(ok(Signal::Pwm { hz: 1000.0, duty: 1.5, level: 1.0 }).is_err());
        assert!(ok(Signal::Morse { text: "~~".into(), wpm: 20.0, level: 1.0 }).is_err(), "nothing sendable");
        assert!(ok(Signal::Data { text: "73".into(), baud: 9600.0, gap_ms: 50.0, invert: false, level: 1.0 }).is_ok());
        assert!(ok(Signal::On { level: 2.0 }).unwrap_err().to_string().starts_with("red:"));
        let json: Signals = serde_json::from_str(r#"{"blue":{"mode":"morse","text":"K0HRV","wpm":18}}"#).unwrap();
        assert_eq!(json.blue, Some(Signal::Morse { text: "K0HRV".into(), wpm: 18.0, level: 1.0 }), "level defaults to full");
    }

    #[test]
    fn a_beacon_takes_its_channel_from_the_start_of_its_message_and_never_the_lasers() {
        let b: Beacon = serde_json::from_str(r#"{"channel":"blue","text":"E","wpm":6,"pause_seconds":1.8}"#).unwrap();
        let s = Signals { red: Some(Signal::On { level: 1.0 }), blue: Some(Signal::On { level: 0.5 }), ..Default::default() };
        let mut c = s.compile(0.0, &[1]);
        // A 0.2 s dit and a 1.8 s pause, from 100.3 s on.
        c.put_beacon(&b, 100.3, &[1]);
        assert_eq!(c.levels(100.31), [255, 0, 255, 0], "key down at once; red goes on as it was");
        assert_eq!(c.levels(100.6), [255, 0, 0, 0], "the pause, not blue's own signal");
        assert_eq!(c.levels(102.4), [255, 0, 255, 0], "round again");
        let mut c = s.compile(0.0, &[2]);
        c.put_beacon(&b, 0.0, &[2]);
        assert_eq!(c.levels(0.1)[2], 0, "blue carries the laser: nothing is put on it");
    }

    #[test]
    fn channel_names_are_cleaned_and_blank_ones_dropped() {
        let names = |c: &str, n: &str| clean_names([(c.to_string(), n.to_string())].into());
        assert_eq!(names("blue", " IR fox on blue\u{200B} ").unwrap()["blue"], "IR fox on blue");
        assert!(names("blue", "  ").unwrap().is_empty());
        assert!(names("ultraviolet", "x").is_err());
        assert!(names("blue", &"x".repeat(41)).is_err());
    }
}
