//! CW: text keyed as International Morse code, drawn as the keying signal scrolling right to
//! left (key down high, key up low; a clean square wave, no noise), with each letter under
//! its dits and dahs.

use std::time::Duration;

use super::anim::label_in;
use crate::font::{FontName, StrokeFont};
use super::text::clip_x;
use super::Source;
use crate::geom::{Drawing, Polyline, Vec2};

pub const DEFAULT_WPM: f32 = 15.0;
pub const WPM_RANGE: std::ops::RangeInclusive<f32> = 5.0..=60.0;

/// The scrolling window spans this many dit units at any speed, so the signal looks the
/// same and just moves faster at higher speeds.
const WINDOW_UNITS: f32 = 32.0;
const LEFT: f32 = -0.95;
const RIGHT: f32 = 0.95;
// Pulses are kept short: every dit or dah costs two vertical edges of scan time.
const LOW: f32 = 0.1;
const HIGH: f32 = 0.35;
const LETTER_Y: f32 = -0.2;
const LETTER_HEIGHT: f32 = 0.2;

/// International Morse code for the characters it knows; others are skipped.
pub fn code(c: char) -> Option<&'static str> {
    Some(match c.to_ascii_uppercase() {
        'A' => ".-",
        'B' => "-...",
        'C' => "-.-.",
        'D' => "-..",
        'E' => ".",
        'F' => "..-.",
        'G' => "--.",
        'H' => "....",
        'I' => "..",
        'J' => ".---",
        'K' => "-.-",
        'L' => ".-..",
        'M' => "--",
        'N' => "-.",
        'O' => "---",
        'P' => ".--.",
        'Q' => "--.-",
        'R' => ".-.",
        'S' => "...",
        'T' => "-",
        'U' => "..-",
        'V' => "...-",
        'W' => ".--",
        'X' => "-..-",
        'Y' => "-.--",
        'Z' => "--..",
        '0' => "-----",
        '1' => ".----",
        '2' => "..---",
        '3' => "...--",
        '4' => "....-",
        '5' => ".....",
        '6' => "-....",
        '7' => "--...",
        '8' => "---..",
        '9' => "----.",
        '.' => ".-.-.-",
        ',' => "--..--",
        '?' => "..--..",
        '\'' => ".----.",
        '!' => "-.-.--",
        '/' => "-..-.",
        '(' => "-.--.",
        ')' => "-.--.-",
        '&' => ".-...",
        ':' => "---...",
        ';' => "-.-.-.",
        '=' => "-...-",
        '+' => ".-.-.",
        '-' => "-....-",
        '_' => "..--.-",
        '"' => ".-..-.",
        '$' => "...-..-",
        '@' => ".--.-.",
        _ => return None,
    })
}

/// When the key is down, in dit units from the start, and where each letter sits.
#[derive(Debug, Default, PartialEq)]
pub struct Keying {
    /// Key-down spans (start, end).
    pub marks: Vec<(f32, f32)>,
    /// Each sent character and the span of its elements.
    pub letters: Vec<(char, f32, f32)>,
    /// Length of the whole message, including the word gap after it.
    pub units: f32,
}

/// Standard timing: dit 1, dah 3, 1 between elements, 3 between letters, 7 between words.
pub fn keying(text: &str) -> Keying {
    let mut k = Keying::default();
    let mut at = 0.0;
    for word in text.split_whitespace() {
        let mut first_letter = true;
        for c in word.chars() {
            let Some(code) = code(c) else { continue };
            if !first_letter {
                at += 3.0;
            }
            first_letter = false;
            let start = at;
            for (i, e) in code.chars().enumerate() {
                if i > 0 {
                    at += 1.0;
                }
                let len = if e == '-' { 3.0 } else { 1.0 };
                k.marks.push((at, at + len));
                at += len;
            }
            k.letters.push((c.to_ascii_uppercase(), start, at));
        }
        if !first_letter {
            at += 7.0;
        }
    }
    k.units = at;
    k
}

pub struct Cw {
    text: String,
    keying: Keying,
    unit_seconds: f32,
    /// For the letters under the signal.
    font: &'static StrokeFont,
}

impl Cw {
    pub fn new(text: &str, wpm: f32, font: FontName) -> Self {
        let wpm = wpm.clamp(*WPM_RANGE.start(), *WPM_RANGE.end());
        Self { text: text.to_string(), keying: keying(text), unit_seconds: 1.2 / wpm, font: StrokeFont::named(font) }
    }
}

impl Source for Cw {
    fn name(&self) -> String {
        format!("cw:{:?}", self.text)
    }

    fn drawing(&mut self, t: Duration) -> Drawing {
        // Unit position now at the right edge; the window looks back WINDOW_UNITS from it.
        let now = t.as_secs_f32() / self.unit_seconds;
        let per_unit = (RIGHT - LEFT) / WINDOW_UNITS;
        let x = |u: f32| RIGHT - (now - u) * per_unit;
        let from = now - WINDOW_UNITS;

        // The signal: one stroke, low with a raised pulse per key-down, across the window.
        let mut wave = vec![Vec2::new(LEFT, LOW)];
        for &(a, b) in &self.keying.marks {
            if b <= from || a >= now {
                continue;
            }
            let (xa, xb) = (x(a.max(from)), x(b.min(now)));
            wave.extend([Vec2::new(xa, LOW), Vec2::new(xa, HIGH), Vec2::new(xb, HIGH), Vec2::new(xb, LOW)]);
        }
        wave.push(Vec2::new(RIGHT, LOW));
        wave.dedup();
        let mut paths = vec![Polyline::open(wave)];

        // Letters under their elements, scrolling along, cut at the window's edges.
        for &(c, a, b) in &self.keying.letters {
            if b <= from - 2.0 || a >= now {
                continue;
            }
            let centre = Vec2::new((x(a) + x(b)) / 2.0, LETTER_Y);
            for stroke in label_in(self.font, &c.to_string(), centre, LETTER_HEIGHT) {
                paths.extend(clip_x(&stroke.points, LEFT, RIGHT).into_iter().map(Polyline::open));
            }
        }
        Drawing { paths }
    }

    /// One pass: from the first dit entering on the right to the last leaving on the left.
    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32((self.keying.units + WINDOW_UNITS) * self.unit_seconds))
    }

    fn finished(&self, t: Duration) -> bool {
        self.duration().is_some_and(|d| t >= d)
    }

    /// Once the window has filled.
    fn preview_time(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(WINDOW_UNITS.min(self.keying.units) * self.unit_seconds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimizer::{optimize, OptimizerConfig};

    #[test]
    fn paris_is_fifty_units() {
        // The standard word: P .--. A .- R .-. I .. S ... and a word gap.
        assert_eq!(keying("PARIS").units, 50.0);
        let k = keying("E E");
        assert_eq!(k.marks, [(0.0, 1.0), (8.0, 9.0)], "E, a 7-unit word gap, E");
        assert_eq!(keying("ab").letters, [('A', 0.0, 5.0), ('B', 8.0, 17.0)]);
        assert_eq!(keying("A€B").letters.len(), 2, "unknown characters are skipped");
    }

    #[test]
    fn signal_has_two_levels_and_letters_scroll_with_it() {
        let mut cw = Cw::new("CQ CQ DE K0HRV", DEFAULT_WPM, FontName::Hershey);
        let d = cw.drawing(Duration::from_secs(2));
        let wave = &d.paths[0];
        assert!(wave.points.iter().all(|p| p.y == LOW || p.y == HIGH), "a clean square wave");
        assert!(wave.points.iter().any(|p| p.y == HIGH), "some key-down in view");
        assert!(d.paths.len() > 1, "letters under it");
        assert!(d.paths.iter().flat_map(|p| &p.points).all(|p| p.x >= LEFT - 1e-4 && p.x <= RIGHT + 1e-4));
        assert_ne!(cw.drawing(Duration::from_secs_f32(2.5)), d, "it scrolls");
    }

    #[test]
    fn faster_sends_take_less_time_and_frames_stay_in_budget() {
        let slow = Cw::new("CQ CQ DE K0HRV", 15.0, FontName::Hershey).duration().unwrap();
        let fast = Cw::new("CQ CQ DE K0HRV", 30.0, FontName::Hershey).duration().unwrap();
        assert!((slow.as_secs_f32() / fast.as_secs_f32() - 2.0).abs() < 1e-3);
        let mut cw = Cw::new("CQ CQ DE K0HRV QRV? 73 = 5NN TU", DEFAULT_WPM, FontName::Hershey);
        let worst = (0..200)
            .map(|k| optimize(&cw.drawing(Duration::from_secs_f32(k as f32 * 0.1)), &OptimizerConfig::default()).len())
            .max()
            .unwrap();
        eprintln!("cw worst {worst} points ({:.0} Hz)", 20_000.0 / worst as f32);
        assert!(worst <= 800, "{worst} points");
    }
}
