//! The Raspberry Pi's own view of its power supply and temperature, for the status light.
//!
//! A Pi can't measure its supply voltage or current (only the Pi 5 has a PMIC to read). What
//! its firmware does keep is a set of flags, the same ones `vcgencmd get_throttled` prints:
//! under-voltage, CPU frequency capped, throttled and soft temperature limit, each "now" and
//! "at some point since boot". From those, sampled every second, this reports whether the
//! supply was, is, or is likely to be too weak: an under-voltage seen in the last few
//! minutes means a marginal supply that will dip again. Temperature is read too, and
//! projected forward, since the firmware throttles at 80 °C.
//!
//! Off a Pi none of this exists, and the report says so rather than showing an all-clear.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Where newer Pi kernels publish the firmware's throttle flags, readable by anyone.
const THROTTLED_SYSFS: &str = "/sys/devices/platform/soc/soc:firmware/get_throttled";
const TEMP: &str = "/sys/class/thermal/thermal_zone0/temp";
/// An under-voltage this recent still counts as a warning, and as a forecast of more.
const RECENT: Duration = Duration::from_secs(600);
/// The firmware starts throttling the CPU here.
const THROTTLE_C: f32 = 80.0;
/// Forecast a temperature this far ahead.
const LOOKAHEAD_S: f32 = 600.0;
const SAMPLE: Duration = Duration::from_secs(1);

/// The firmware's throttle flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Throttled(pub u32);

impl Throttled {
    pub fn under_voltage_now(self) -> bool {
        self.0 & (1 << 0) != 0
    }
    pub fn capped_now(self) -> bool {
        self.0 & (1 << 1) != 0
    }
    pub fn throttled_now(self) -> bool {
        self.0 & (1 << 2) != 0
    }
    pub fn soft_temp_now(self) -> bool {
        self.0 & (1 << 3) != 0
    }
    pub fn under_voltage_since_boot(self) -> bool {
        self.0 & (1 << 16) != 0
    }
    pub fn capped_since_boot(self) -> bool {
        self.0 & (1 << 17) != 0
    }
    pub fn throttled_since_boot(self) -> bool {
        self.0 & (1 << 18) != 0
    }
    pub fn soft_temp_since_boot(self) -> bool {
        self.0 & (1 << 19) != 0
    }

    /// "0x50005", "throttled=0x50005" (vcgencmd) or "50005".
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s.strip_prefix("throttled=").unwrap_or(s);
        let s = s.strip_prefix("0x").unwrap_or(s);
        u32::from_str_radix(s, 16).ok().map(Self)
    }
}

/// What the status light and its panel show.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Report {
    /// False off a Pi (or without access to its firmware flags): nothing below is known.
    pub available: bool,
    /// Amber: something below the supply or temperature warrants a look.
    pub warn: bool,
    /// One line each, worst first, for the panel; empty when all is well.
    pub notes: Vec<String>,
    pub under_voltage_now: bool,
    /// Seconds since this program last saw an under-voltage, if it has.
    pub under_voltage_ago: Option<u64>,
    /// Under-voltage samples seen since this program started.
    pub under_voltage_count: u64,
    pub under_voltage_since_boot: bool,
    pub throttled_now: bool,
    pub throttled_since_boot: bool,
    pub temp_c: Option<f32>,
    /// Where the temperature is heading, per minute, over the last few.
    pub temp_trend_c_per_min: Option<f32>,
    /// Raw flags, as `vcgencmd get_throttled` would print them.
    pub flags: Option<String>,
}

/// Keeps the history that turns one-second samples into "was, is, will".
#[derive(Default)]
pub struct Monitor {
    last_low: Option<Instant>,
    low_count: u64,
    /// (when, °C), the last few minutes of temperature.
    temps: Vec<(Instant, f32)>,
}

impl Monitor {
    /// Folds in one sample (flags and temperature as read, `None` where unreadable).
    pub fn sample(&mut self, now: Instant, flags: Option<Throttled>, temp_c: Option<f32>) -> Report {
        let Some(f) = flags else {
            return Report { available: false, temp_c, ..Default::default() };
        };
        if f.under_voltage_now() {
            self.last_low = Some(now);
            self.low_count += 1;
        }
        if let Some(t) = temp_c {
            self.temps.push((now, t));
            self.temps.retain(|(at, _)| now.duration_since(*at) <= Duration::from_secs(300));
        }
        let trend = match (self.temps.first(), self.temps.last()) {
            (Some(&(a, ta)), Some(&(b, tb))) if b.duration_since(a) >= Duration::from_secs(60) => {
                Some((tb - ta) / b.duration_since(a).as_secs_f32() * 60.0)
            }
            _ => None,
        };
        let ago = self.last_low.map(|t| now.duration_since(t));
        let recent = ago.is_some_and(|a| a <= RECENT);

        let mut notes = Vec::new();
        if f.under_voltage_now() {
            notes.push("Supply too weak right now: under-voltage (below about 4.63 V)".to_string());
        } else if recent {
            let a = ago.unwrap().as_secs();
            notes.push(format!(
                "Supply dipped below about 4.63 V {} ago ({}× since start): marginal, likely to dip again",
                pretty(a),
                self.low_count
            ));
        } else if f.under_voltage_since_boot() {
            notes.push("Supply dipped below about 4.63 V at some point since boot (clears on reboot)".to_string());
        }
        if f.throttled_now() || f.capped_now() {
            notes.push("CPU slowed right now (throttled or frequency capped)".to_string());
        } else if f.throttled_since_boot() || f.capped_since_boot() {
            notes.push("CPU was slowed at some point since boot".to_string());
        }
        if f.soft_temp_now() {
            notes.push("Soft temperature limit reached".to_string());
        } else if f.soft_temp_since_boot() {
            notes.push("Soft temperature limit reached at some point since boot".to_string());
        }
        if let (Some(t), Some(r)) = (temp_c, trend) {
            if t < THROTTLE_C && r > 0.0 {
                let minutes = (THROTTLE_C - t) / r;
                if minutes * 60.0 <= LOOKAHEAD_S {
                    notes.push(format!("{t:.0} °C and rising {r:.1} °C/min: throttling at {THROTTLE_C:.0} °C in about {minutes:.0} min"));
                }
            }
        }
        Report {
            available: true,
            warn: !notes.is_empty(),
            notes,
            under_voltage_now: f.under_voltage_now(),
            under_voltage_ago: ago.map(|a| a.as_secs()),
            under_voltage_count: self.low_count,
            under_voltage_since_boot: f.under_voltage_since_boot(),
            throttled_now: f.throttled_now(),
            throttled_since_boot: f.throttled_since_boot(),
            temp_c,
            temp_trend_c_per_min: trend,
            flags: Some(format!("0x{:x}", f.0)),
        }
    }
}

fn pretty(s: u64) -> String {
    if s < 90 {
        format!("{s} s")
    } else {
        format!("{} min", (s + 30) / 60)
    }
}

/// The firmware flags: from sysfs on newer kernels, else from `vcgencmd` (which needs the
/// `video` group). None off a Pi.
fn read_flags() -> Option<Throttled> {
    if let Ok(s) = std::fs::read_to_string(THROTTLED_SYSFS) {
        if let Some(t) = Throttled::parse(&s) {
            return Some(t);
        }
    }
    let out = Command::new("vcgencmd").arg("get_throttled").output().ok()?;
    out.status.success().then(|| Throttled::parse(&String::from_utf8_lossy(&out.stdout))).flatten()
}

fn read_temp() -> Option<f32> {
    let s = std::fs::read_to_string(Path::new(TEMP)).ok()?;
    s.trim().parse::<f32>().ok().map(|m| m / 1000.0)
}

/// Samples every second on its own thread; the web UI reads the latest report.
pub fn spawn() -> Arc<Mutex<Report>> {
    let report = Arc::new(Mutex::new(Report::default()));
    let out = report.clone();
    let _ = std::thread::Builder::new().name("power".into()).spawn(move || {
        let mut m = Monitor::default();
        loop {
            let r = m.sample(Instant::now(), read_flags(), read_temp());
            *out.lock().unwrap_or_else(|e| e.into_inner()) = r;
            std::thread::sleep(SAMPLE);
        }
    });
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_flags_as_vcgencmd_and_sysfs_print_them() {
        assert_eq!(Throttled::parse("throttled=0x50005\n"), Some(Throttled(0x50005)));
        assert_eq!(Throttled::parse("50000"), Some(Throttled(0x50000)));
        let f = Throttled(0x50005);
        assert!(f.under_voltage_now() && f.throttled_now() && f.under_voltage_since_boot() && f.throttled_since_boot());
        assert!(!f.capped_now() && !f.soft_temp_now());
        assert_eq!(Throttled::parse("nonsense"), None);
    }

    #[test]
    fn was_is_and_will_turn_the_light_amber() {
        let t0 = Instant::now();
        let mut m = Monitor::default();
        // All clear.
        let r = m.sample(t0, Some(Throttled(0)), Some(45.0));
        assert!(r.available && !r.warn && r.notes.is_empty());
        // Is: under-voltage now.
        let r = m.sample(t0 + Duration::from_secs(1), Some(Throttled(0x50001)), Some(45.0));
        assert!(r.warn && r.under_voltage_now && r.notes[0].contains("right now"));
        // Was, recently: a forecast of more.
        let r = m.sample(t0 + Duration::from_secs(120), Some(Throttled(0x50000)), Some(45.0));
        assert!(r.warn && r.notes[0].contains("likely to dip again"), "{:?}", r.notes);
        assert_eq!((r.under_voltage_ago, r.under_voltage_count), (Some(119), 1));
        // Long ago: still amber (the firmware remembers until reboot), said so.
        let r = m.sample(t0 + Duration::from_secs(1200), Some(Throttled(0x50000)), Some(45.0));
        assert!(r.warn && r.notes[0].contains("since boot"));
    }

    #[test]
    fn a_climbing_temperature_is_forecast() {
        let t0 = Instant::now();
        let mut m = Monitor::default();
        for k in 0..=120 {
            // 2 °C a minute from 70 °C: 80 °C in about a minute from the end.
            m.sample(t0 + Duration::from_secs(k), Some(Throttled(0)), Some(70.0 + 2.0 * k as f32 / 60.0));
        }
        let r = m.sample(t0 + Duration::from_secs(121), Some(Throttled(0)), Some(74.03));
        assert!(r.warn && r.notes.iter().any(|n| n.contains("throttling at 80")), "{:?}", r.notes);
    }

    #[test]
    fn off_a_pi_nothing_is_claimed() {
        let r = Monitor::default().sample(Instant::now(), None, Some(40.0));
        assert!(!r.available && !r.warn);
    }
}
