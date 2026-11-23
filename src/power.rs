//! The Raspberry Pi's own view of its power supply and temperature, for the status light.
//!
//! A Pi can't measure its supply voltage or current (only the Pi 5 has a PMIC to read). What
//! its firmware does keep is a set of flags, the same ones `vcgencmd get_throttled` prints:
//! under-voltage, CPU frequency capped, throttled and soft temperature limit, each "now" and
//! "at some point since boot". From those, sampled every second, this reports whether the
//! supply was or is too weak: an under-voltage seen in the last few minutes means a
//! marginal supply that will dip again. Temperature is read too, and goes amber only once
//! it crosses a threshold (75 °C, the firmware's soft limit, or its 80 °C throttling).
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
/// Amber from here: hot enough to look at, short of the firmware's own limits.
const WARM_C: f32 = 75.0;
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

/// How a status line should look.
#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Ok,
    /// Amber: was a problem, or is close to one.
    Warn,
    /// Red: a problem right now.
    Bad,
}

/// One line of the status card: a few words, and how they should look.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Line {
    pub level: Level,
    pub text: String,
}

impl Line {
    fn new(level: Level, text: impl Into<String>) -> Self {
        Self { level, text: text.into() }
    }
}

/// What the status light and the status card show.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Report {
    /// False off a Pi (or without access to its firmware flags): the supply isn't known.
    pub available: bool,
    /// Amber light: the supply or temperature line isn't OK.
    pub warn: bool,
    /// The supply, as the Pi's firmware saw it: "OK", "under-voltage now", "dipped 3 min ago (2×)".
    pub supply: Line,
    /// CPU temperature: "52 °C", rising or not. Amber only once a threshold is actually crossed
    /// (the firmware's soft limit, throttling for heat, or WARM_C), never on a forecast alone.
    pub thermal: Option<Line>,
    pub under_voltage_now: bool,
    /// Seconds since this program last saw an under-voltage, if it has.
    pub under_voltage_ago: Option<u64>,
    /// Under-voltage samples seen since this program started.
    pub under_voltage_count: u64,
    pub temp_c: Option<f32>,
    /// Where the temperature is heading, per minute, over the last few.
    pub temp_trend_c_per_min: Option<f32>,
    /// Raw flags, as `vcgencmd get_throttled` would print them.
    pub flags: Option<String>,
}

/// Keeps the history that turns one-second samples into "was, is".
#[derive(Default)]
pub struct Monitor {
    /// The first sample: steady time is counted from here when no dip has been seen.
    first: Option<Instant>,
    last_low: Option<Instant>,
    low_count: u64,
    /// (when, °C), the last few minutes of temperature.
    temps: Vec<(Instant, f32)>,
}

impl Monitor {
    /// Folds in one sample (flags and temperature as read, `None` where unreadable).
    pub fn sample(&mut self, now: Instant, flags: Option<Throttled>, temp_c: Option<f32>) -> Report {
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
        let f = flags.unwrap_or_default();
        let first = *self.first.get_or_insert(now);
        if f.under_voltage_now() {
            self.last_low = Some(now);
            self.low_count += 1;
        }
        let ago = self.last_low.map(|t| now.duration_since(t));
        let recent = ago.is_some_and(|a| a <= RECENT);
        // Ten minutes without a dip (since the last one seen, or since this program started
        // when the firmware only says "since boot") and nothing slowed now: the supply is
        // taken as fixed, and the light goes back to green with a note of what happened.
        let steady = now.duration_since(self.last_low.unwrap_or(first)) >= RECENT;

        // The firmware slows the CPU for low voltage or for heat; with an under-voltage on
        // record it's put down to the supply, otherwise to the heat.
        let uv_ever = f.under_voltage_since_boot() || self.low_count > 0;
        let slowed_now = f.throttled_now() || f.capped_now();
        let slowed_ever = f.throttled_since_boot() || f.capped_since_boot();
        let slowed = |line: Line| match (slowed_now, slowed_ever) {
            (true, _) => Line::new(Level::Bad, format!("{}, CPU slowed", line.text)),
            (false, true) => Line::new(line.level.max_warn(), format!("{}, CPU slowed since boot", line.text)),
            _ => line,
        };

        let settled = steady && !slowed_now && !f.under_voltage_now();
        let mut supply = if f.under_voltage_now() {
            Line::new(Level::Bad, "under-voltage now")
        } else if recent {
            Line::new(Level::Warn, format!("dipped {} ago ({}×)", pretty(ago.unwrap().as_secs()), self.low_count))
        } else if settled && uv_ever {
            let when = ago.map_or("since boot".to_string(), |a| format!("{} ago", pretty(a.as_secs())));
            Line::new(Level::Ok, format!("OK, steady 10 min (dipped {when})"))
        } else if f.under_voltage_since_boot() {
            Line::new(Level::Warn, "dipped since boot")
        } else {
            Line::new(Level::Ok, "OK")
        };
        if uv_ever && !settled {
            supply = slowed(supply);
        }

        let thermal = temp_c.map(|t| {
            let rising = trend.filter(|r| *r >= 0.5).map_or(String::new(), |r| format!(", rising {r:.1}/min"));
            let text = format!("{t:.0} °C{rising}");
            let line = if f.soft_temp_now() {
                Line::new(Level::Bad, format!("{text}, at the soft limit"))
            } else if t >= THROTTLE_C {
                Line::new(Level::Bad, format!("{text}, throttling"))
            } else if f.soft_temp_since_boot() {
                Line::new(Level::Warn, format!("{text}, soft limit hit since boot"))
            } else if t >= WARM_C {
                Line::new(Level::Warn, format!("{text}, hot"))
            } else {
                Line::new(Level::Ok, text)
            };
            if uv_ever { line } else { slowed(line) }
        });

        let available = flags.is_some();
        let supply = if available { supply } else { Line::new(Level::Ok, "not monitored here") };
        let warn = (available && supply.level != Level::Ok) || thermal.as_ref().is_some_and(|l| l.level != Level::Ok);
        Report {
            available,
            warn,
            supply,
            thermal,
            under_voltage_now: f.under_voltage_now(),
            under_voltage_ago: ago.map(|a| a.as_secs()),
            under_voltage_count: self.low_count,
            temp_c,
            temp_trend_c_per_min: trend,
            flags: flags.map(|f| format!("0x{:x}", f.0)),
        }
    }
}

impl Level {
    /// At least amber.
    fn max_warn(self) -> Self {
        if self == Level::Bad { Level::Bad } else { Level::Warn }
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
    fn was_and_is_turn_the_light_amber() {
        let t0 = Instant::now();
        let mut m = Monitor::default();
        // All clear.
        let r = m.sample(t0, Some(Throttled(0)), Some(45.0));
        assert!(r.available && !r.warn && r.supply == Line::new(Level::Ok, "OK"));
        assert_eq!(r.thermal, Some(Line::new(Level::Ok, "45 °C")));
        // Is: under-voltage now (and the CPU slowed for it).
        let r = m.sample(t0 + Duration::from_secs(1), Some(Throttled(0x50005)), Some(45.0));
        assert!(r.warn && r.supply.level == Level::Bad && r.supply.text == "under-voltage now, CPU slowed", "{:?}", r.supply);
        assert_eq!(r.thermal.unwrap().level, Level::Ok, "the slowdown is put down to the supply, not the heat");
        // Was, recently.
        let r = m.sample(t0 + Duration::from_secs(120), Some(Throttled(0x50000)), Some(45.0));
        assert!(r.warn && r.supply.level == Level::Warn && r.supply.text.starts_with("dipped 2 min ago (1×)"), "{:?}", r.supply);
        // Ten minutes steady: green again, though the firmware remembers until reboot.
        let r = m.sample(t0 + Duration::from_secs(1200), Some(Throttled(0x50000)), Some(45.0));
        assert!(!r.warn && r.supply.level == Level::Ok && r.supply.text == "OK, steady 10 min (dipped 20 min ago)", "{:?}", r.supply);
        // Unless the CPU is slowed right now.
        let r = m.sample(t0 + Duration::from_secs(1201), Some(Throttled(0x50004)), Some(45.0));
        assert!(r.warn && r.supply.level == Level::Bad, "{:?}", r.supply);
    }

    #[test]
    fn a_dip_from_before_startup_clears_after_ten_steady_minutes() {
        let t0 = Instant::now();
        let mut m = Monitor::default();
        let r = m.sample(t0, Some(Throttled(0x50000)), Some(45.0));
        assert!(r.warn && r.supply.text.starts_with("dipped since boot"), "{:?}", r.supply);
        let r = m.sample(t0 + Duration::from_secs(599), Some(Throttled(0x50000)), Some(45.0));
        assert!(r.warn);
        let r = m.sample(t0 + Duration::from_secs(600), Some(Throttled(0x50000)), Some(45.0));
        assert!(!r.warn && r.supply.text == "OK, steady 10 min (dipped since boot)", "{:?}", r.supply);
    }

    #[test]
    fn temperature_goes_amber_only_past_a_threshold() {
        let t0 = Instant::now();
        let mut m = Monitor::default();
        // Climbing fast but still cool: shown rising, not amber.
        for k in 0..=120 {
            m.sample(t0 + Duration::from_secs(k), Some(Throttled(0)), Some(50.0 + 2.0 * k as f32 / 60.0));
        }
        let r = m.sample(t0 + Duration::from_secs(121), Some(Throttled(0)), Some(54.0));
        let th = r.thermal.unwrap();
        assert!(!r.warn && th.level == Level::Ok && th.text.contains("rising"), "{th:?}");
        // Hot: amber. At the firmware's soft limit: red. Past it once: amber.
        assert_eq!(Monitor::default().sample(t0, Some(Throttled(0)), Some(76.0)).thermal.unwrap().level, Level::Warn);
        assert_eq!(Monitor::default().sample(t0, Some(Throttled(0x8)), Some(61.0)).thermal.unwrap().level, Level::Bad);
        let r = Monitor::default().sample(t0, Some(Throttled(0x80000)), Some(55.0));
        assert!(r.warn && r.thermal.unwrap().text.contains("since boot"));
        // Slowed with no under-voltage on record: the heat's doing.
        let r = Monitor::default().sample(t0, Some(Throttled(0x40000)), Some(70.0));
        assert!(r.supply.level == Level::Ok && r.thermal.unwrap().text.ends_with("CPU slowed since boot"));
    }

    #[test]
    fn off_a_pi_nothing_is_claimed() {
        let r = Monitor::default().sample(Instant::now(), None, Some(40.0));
        assert!(!r.available && !r.warn && r.flags.is_none());
        assert_eq!(r.thermal.unwrap().text, "40 °C", "a laptop's temperature still shows");
    }
}
