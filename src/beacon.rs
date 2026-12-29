//! Beacons: a Morse message an event sends on one of the DAC's spare colour channels
//! (`crate::signals`), for an infrared emitter that only a camera sees: a fox to hunt.
//! It has nothing to do with the mirrors or the playlist, and like the other signals it
//! keeps going through rests and takes; a blackout turns it off with everything else.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

use crate::dac::helios::Channel;
use crate::show::{clean_text, Event, Phase};
use crate::source::cw;

/// Slow enough to read off a phone's screen by eye.
pub const DEFAULT_WPM: f32 = 6.0;
const DEFAULT_PAUSE: f32 = 5.0;
const TEXT_MAX: usize = 100;

/// An event's beacon, saved with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Beacon {
    pub channel: Channel,
    pub text: String,
    #[serde(default = "default_wpm")]
    pub wpm: f32,
    /// Dark time between repeats; never shorter than the gap between words.
    #[serde(default = "default_pause")]
    pub pause_seconds: f32,
    #[serde(default)]
    pub when: When,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum When {
    /// Whenever the show is running, before and after the event too.
    Always,
    /// From the event's start to its end.
    #[default]
    During,
}

fn default_wpm() -> f32 {
    DEFAULT_WPM
}

fn default_pause() -> f32 {
    DEFAULT_PAUSE
}

/// One repeat of the message.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// Key-down spans, in dits from the start.
    pub marks: Vec<(f32, f32)>,
    /// Seconds a dit lasts.
    pub unit: f64,
    /// Seconds from one start to the next, the pause included.
    pub length: f64,
}

impl Beacon {
    /// With its text cleaned, or why it can't be sent.
    pub fn cleaned(mut self) -> anyhow::Result<Self> {
        self.text = clean_text(&self.text, TEXT_MAX, false, "beacon message")?;
        if cw::keying(&self.text).marks.is_empty() {
            anyhow::bail!("nothing in the beacon message can be sent in Morse");
        }
        if !(1.0..=100.0).contains(&self.wpm) {
            anyhow::bail!("a beacon runs from 1 to 100 WPM");
        }
        if !(0.0..=3600.0).contains(&self.pause_seconds) {
            anyhow::bail!("the beacon's pause is 0 to 3600 seconds");
        }
        Ok(self)
    }

    pub fn timing(&self) -> Timing {
        // PARIS: a dit is 1.2 / WPM seconds.
        let unit = 1.2 / self.wpm as f64;
        let k = cw::keying(&self.text);
        let sent = k.marks.last().map_or(0.0, |m| m.1) as f64 * unit;
        let word_gap = k.units as f64 * unit - sent;
        Timing { marks: k.marks, unit, length: sent + word_gap.max(self.pause_seconds as f64) }
    }
}

/// The events whose beacons send at `now`, on the channels in `free`: one a channel. Where
/// two want the same one, an event that's on beats an "always", then the first listed wins.
pub fn active<'a>(events: &'a [Event], now: NaiveDateTime, free: &[usize]) -> Vec<(&'a Event, &'a Beacon)> {
    let with = |when: When| events.iter().filter_map(move |e| e.beacon.as_ref().filter(|b| b.when == when).map(|b| (e, b)));
    let during = with(When::During).filter(|(e, _)| e.phase(now).0 == Phase::During);
    let mut out: Vec<(&Event, &Beacon)> = Vec::new();
    for (e, b) in during.chain(with(When::Always)) {
        if free.contains(&(b.channel as usize)) && !out.iter().any(|(_, o)| o.channel == b.channel) {
            out.push((e, b));
        }
    }
    out
}

/// A beacon that's due, for the web UI: enough to blink along with it. It's what goes to
/// the DAC; nothing here knows whether the emitter lights.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// The event's id and name.
    pub event: String,
    pub event_name: String,
    pub channel: Channel,
    /// The channel's name, if it was given one.
    pub name: Option<String>,
    pub text: String,
    /// It's going out. False in a blackout, and while the DAC is stuck or being reconnected.
    pub out: bool,
    /// A blackout has it off.
    pub blackout: bool,
    /// Seconds into this repeat.
    pub at: f64,
    /// As in `Timing`.
    pub marks: Vec<(f32, f32)>,
    pub unit: f64,
    pub length: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beacon(channel: Channel, text: &str, when: When) -> Beacon {
        Beacon { channel, text: text.into(), wpm: 6.0, pause_seconds: 5.0, when }
    }

    fn event(id: &str, hours: (u32, u32), beacon: Option<Beacon>) -> Event {
        let at = |h: u32| format!("2027-08-06T{h:02}:00:00").parse().unwrap();
        Event { id: id.into(), name: id.to_uppercase(), start: at(hours.0), end: at(hours.1), beacon }
    }

    #[test]
    fn the_pause_replaces_the_word_gap_but_never_cuts_it_short() {
        let mut b = beacon(Channel::Blue, "E", When::Always);
        let t = b.timing();
        assert!((t.unit - 0.2).abs() < 1e-6, "a dit at 6 WPM");
        assert!((t.length - 5.2).abs() < 1e-6, "one dit, then five seconds: {}", t.length);
        b.pause_seconds = 0.0;
        assert!((b.timing().length - 1.6).abs() < 1e-6, "one dit and a seven-dit word gap");
    }

    #[test]
    fn sends_during_its_event_or_always_and_the_event_that_is_on_wins_the_channel() {
        let events = [
            event("standby", (1, 2), Some(beacon(Channel::Blue, "QRX", When::Always))),
            event("plain", (9, 17), None),
            event("foxhunt", (10, 12), Some(beacon(Channel::Blue, "MOE", When::During))),
            event("other", (10, 12), Some(beacon(Channel::Red, "MOI", When::During))),
        ];
        let on = |time: &str, free: &[usize]| -> Vec<String> {
            active(&events, format!("2027-08-06T{time}").parse().unwrap(), free).iter().map(|(e, _)| e.id.clone()).collect()
        };
        assert_eq!(on("09:59:59", &[0, 2, 3]), ["standby"]);
        assert_eq!(on("10:00:00", &[0, 2, 3]), ["foxhunt", "other"]);
        assert_eq!(on("12:00:00", &[0, 2, 3]), ["standby"], "back to the standby message");
        assert_eq!(on("11:00:00", &[0, 3]), ["other"], "blue carries the laser: never sent there");
        assert!(on("11:00:00", &[]).is_empty());
    }

    #[test]
    fn defaults_fill_in_and_bad_values_are_refused() {
        let b: Beacon = serde_json::from_str(r#"{"channel":"blue","text":" MOE "}"#).unwrap();
        assert_eq!((b.wpm, b.pause_seconds, b.when), (6.0, 5.0, When::During));
        assert_eq!(b.clone().cleaned().unwrap().text, "MOE");
        for bad in [
            Beacon { text: "~~".into(), ..b.clone() },
            Beacon { text: " ".into(), ..b.clone() },
            Beacon { text: "E".repeat(TEXT_MAX + 1), ..b.clone() },
            Beacon { wpm: 0.0, ..b.clone() },
            Beacon { wpm: f32::NAN, ..b.clone() },
            Beacon { pause_seconds: -1.0, ..b.clone() },
        ] {
            assert!(bad.clone().cleaned().is_err(), "{bad:?}");
        }
    }
}
