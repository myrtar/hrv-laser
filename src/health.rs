//! Proprioception: the show's sense of its own body. A background thread keeps readings on
//! the network, disk and memory; the power monitor (`crate::power`) supplies temperature
//! and supply; the web server counts bad passwords and stamps score-feed posts. `assess`
//! holds those readings against a self-check item's thresholds, and the playlist
//! (`program`) and the self-check slide (`source::proprio`) act on what it finds.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How often the network, disk and memory are read.
const SAMPLE: Duration = Duration::from_secs(5);
/// A network gap shorter than this (a DHCP renewal, a Wi-Fi roam) isn't an outage.
pub const NET_GRACE: Duration = Duration::from_secs(30);
/// An under-voltage this recent still counts.
const DIP_RECENT: u64 = 600;

/// Which network the show depends on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetWatch {
    Off,
    /// Any wired or Wi-Fi interface with an address.
    #[default]
    Any,
    Wired,
    Wifi,
}

impl NetWatch {
    const ALL: [NetWatch; 3] = [NetWatch::Any, NetWatch::Wired, NetWatch::Wifi];

    fn index(self) -> Option<usize> {
        Self::ALL.iter().position(|w| *w == self)
    }

    fn covers(self, kind: &str) -> bool {
        match self {
            Self::Off => false,
            Self::Any => kind == "wired" || kind == "wifi",
            Self::Wired => kind == "wired",
            Self::Wifi => kind == "wifi",
        }
    }
}

/// A self-check item's settings: which checks are on, and where each one fires. 0 turns a
/// numeric check off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checks {
    /// In the normal cycle this long after startup; after that only when a check fires.
    pub intro_minutes: f32,
    pub page_seconds: f32,
    /// CPU temperature, °C.
    pub temp_c: f32,
    /// Under-voltage now, or in the last 10 minutes.
    pub power: bool,
    pub network: NetWatch,
    /// No score-feed post for this long (counted from startup until the first one).
    pub feed_minutes: f32,
    /// Wrong passwords in a row.
    pub password_failures: u32,
    /// Show-folder filesystem, percent used.
    pub disk_percent: f32,
    /// Memory, percent in use.
    pub memory_percent: f32,
    /// A check still failing cuts in again at most this often; 0 = once until it clears.
    pub renotify_minutes: f32,
    /// The radio receiver down (unplugged, `rtl_sdr` missing) while Radio items need it.
    pub radio: bool,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            intro_minutes: 30.0,
            page_seconds: 3.0,
            temp_c: 75.0,
            power: true,
            network: NetWatch::Any,
            feed_minutes: 0.0,
            password_failures: 5,
            disk_percent: 90.0,
            memory_percent: 90.0,
            renotify_minutes: 10.0,
            radio: true,
        }
    }
}

impl Checks {
    /// Out-of-range values brought back to something that works.
    pub fn sanitized(mut self) -> Self {
        let clamp = |v: f32, hi: f32| if v.is_finite() { v.clamp(0.0, hi) } else { 0.0 };
        self.intro_minutes = clamp(self.intro_minutes, 24.0 * 60.0);
        self.page_seconds = if self.page_seconds.is_finite() { self.page_seconds.clamp(1.0, 30.0) } else { 3.0 };
        self.temp_c = clamp(self.temp_c, 120.0);
        self.feed_minutes = clamp(self.feed_minutes, 24.0 * 60.0);
        self.password_failures = self.password_failures.min(1000);
        self.disk_percent = clamp(self.disk_percent, 100.0);
        self.memory_percent = clamp(self.memory_percent, 100.0);
        self.renotify_minutes = clamp(self.renotify_minutes, 24.0 * 60.0);
        self
    }
}

/// Everything the checks look at, at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readings {
    /// False when no monitor is running (tests, `preview`): nothing is claimed.
    pub monitored: bool,
    pub temp_c: Option<f32>,
    /// The Pi's firmware flags are readable (not on a laptop or the dev box).
    pub power_known: bool,
    pub under_voltage_now: bool,
    pub dipped_recently: bool,
    /// The panel's address, for the first page.
    pub address: Option<String>,
    /// How long each watch (any, wired, Wi-Fi) has had no interface with an address.
    pub net_down_for: [Option<Duration>; 3],
    /// Since the last score-feed post, or since startup before the first.
    pub feed_quiet: Duration,
    pub fed: bool,
    pub bad_passwords: u32,
    pub disk_percent: Option<f32>,
    pub memory_percent: Option<f32>,
    /// The receiver is meant to be running (enabled, with Radio items to watch).
    pub radio_wanted: bool,
    /// How long it has been down, if it is.
    pub radio_down_for: Option<Duration>,
}

/// A receiver down this long is an outage, not a restart.
pub const RADIO_GRACE: Duration = Duration::from_secs(30);

/// One line of the slide.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub key: &'static str,
    /// Past its threshold: an alert.
    pub firing: bool,
    pub line: String,
}

fn minutes(d: Duration) -> String {
    let s = d.as_secs();
    if s < 90 { format!("{s} S") } else { format!("{} MIN", (s + 30) / 60) }
}

/// Every enabled check, in a fixed order, with its line and whether it fires. Lines are
/// capitals and plain ASCII so either font draws them.
pub fn assess(c: &Checks, r: &Readings) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut add = |key, firing, line: String| out.push(Finding { key, firing, line });
    if !r.monitored {
        add("monitor", false, "NOT MONITORED".into());
        return out;
    }
    if c.temp_c > 0.0 {
        match r.temp_c {
            Some(t) if t >= c.temp_c => add("temp", true, format!("CPU HOT {t:.0}C")),
            Some(t) => add("temp", false, format!("CPU {t:.0}C")),
            None => add("temp", false, "CPU TEMP ?".into()),
        }
    }
    if c.power {
        if !r.power_known {
            add("power", false, "POWER ?".into());
        } else if r.under_voltage_now {
            add("power", true, "UNDER-VOLTAGE".into());
        } else if r.dipped_recently {
            add("power", true, "POWER DIPPED".into());
        } else {
            add("power", false, "POWER OK".into());
        }
    }
    if let Some(i) = c.network.index() {
        match r.net_down_for[i] {
            Some(d) if d >= NET_GRACE => add("network", true, format!("NET DOWN {}", minutes(d))),
            Some(_) => add("network", false, "NET DROPPED".into()),
            None => add("network", false, "NET UP".into()),
        }
    }
    if c.feed_minutes > 0.0 {
        let quiet = r.feed_quiet >= Duration::from_secs_f32(c.feed_minutes * 60.0);
        match (quiet, r.fed) {
            (true, true) => add("feed", true, format!("FEED QUIET {}", minutes(r.feed_quiet))),
            (true, false) => add("feed", true, "NO SCORE FEED".into()),
            (false, true) => add("feed", false, format!("FEED {} AGO", minutes(r.feed_quiet))),
            (false, false) => add("feed", false, "FEED WAITING".into()),
        }
    }
    if c.password_failures > 0 {
        let n = r.bad_passwords;
        match n {
            0 => add("passwords", false, "PASSWORD OK".into()),
            1 => add("passwords", n >= c.password_failures, "1 BAD PASSWORD".into()),
            _ => add("passwords", n >= c.password_failures, format!("{n} BAD PASSWORDS")),
        }
    }
    if c.radio && r.radio_wanted {
        match r.radio_down_for {
            Some(d) if d >= RADIO_GRACE => add("radio", true, format!("RADIO DOWN {}", minutes(d))),
            Some(_) => add("radio", false, "RADIO STARTING".into()),
            None => add("radio", false, "RADIO OK".into()),
        }
    }
    if c.disk_percent > 0.0 {
        if let Some(p) = r.disk_percent {
            let firing = p >= c.disk_percent;
            add("disk", firing, if firing { format!("DISK {p:.0}% FULL") } else { format!("DISK {p:.0}%") });
        }
    }
    if c.memory_percent > 0.0 {
        if let Some(p) = r.memory_percent {
            let firing = p >= c.memory_percent;
            add("memory", firing, if firing { format!("MEMORY {p:.0}% USED") } else { format!("MEMORY {p:.0}%") });
        }
    }
    out
}

/// What the sampling thread last saw.
#[derive(Clone, Debug, Default)]
pub struct Sampled {
    pub address: Option<String>,
    /// Per watch (any, wired, Wi-Fi): since when nothing it covers has had an address.
    pub down_since: [Option<Instant>; 3],
    pub disk_percent: Option<f32>,
    pub memory_percent: Option<f32>,
}

pub struct Health {
    power: Arc<Mutex<crate::power::Report>>,
    started: Instant,
    last_feed: Mutex<Option<Instant>>,
    bad_passwords: AtomicU32,
    sampled: Mutex<Sampled>,
}

impl Health {
    pub fn new(power: Arc<Mutex<crate::power::Report>>) -> Self {
        Self { power, started: Instant::now(), last_feed: Mutex::new(None), bad_passwords: AtomicU32::new(0), sampled: Mutex::default() }
    }

    pub fn readings(&self) -> Readings {
        let now = Instant::now();
        let p = self.power.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let s = self.sampled.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let last_feed = *self.last_feed.lock().unwrap_or_else(|e| e.into_inner());
        let radio = crate::sdr::get().map(|r| r.snapshot());
        let radio_wanted = radio.as_ref().is_some_and(|r| !matches!(r.status, crate::sdr::Status::Off | crate::sdr::Status::Idle));
        Readings {
            monitored: true,
            temp_c: p.temp_c,
            power_known: p.available,
            under_voltage_now: p.under_voltage_now,
            dipped_recently: p.under_voltage_ago.is_some_and(|a| a <= DIP_RECENT),
            address: s.address,
            net_down_for: s.down_since.map(|d| d.map(|at| now.saturating_duration_since(at))),
            feed_quiet: now.saturating_duration_since(last_feed.unwrap_or(self.started)),
            fed: last_feed.is_some(),
            bad_passwords: self.bad_passwords.load(Ordering::Relaxed),
            disk_percent: s.disk_percent,
            memory_percent: s.memory_percent,
            radio_wanted,
            radio_down_for: radio.and_then(|r| r.down_since).map(|at| now.saturating_duration_since(at)),
        }
    }

    pub fn set_sampled(&self, s: Sampled) {
        *self.sampled.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    pub fn fed(&self) {
        *self.last_feed.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// A password attempt: wrong ones count up, a right one resets the count.
    pub fn password(&self, ok: bool) {
        if ok {
            self.bad_passwords.store(0, Ordering::Relaxed);
        } else {
            self.bad_passwords.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// One sample of the network, disk and memory. `prev` carries the outage start times.
    fn sample(&self, data_dir: &Path) {
        let net = crate::net::cached();
        let now = Instant::now();
        let prev = self.sampled.lock().unwrap_or_else(|e| e.into_inner()).down_since;
        let mut down_since = [None; 3];
        for (i, w) in NetWatch::ALL.iter().enumerate() {
            let up = net.interfaces.iter().any(|f| w.covers(f.kind) && f.up && !f.addrs.is_empty());
            down_since[i] = if up { None } else { Some(prev[i].unwrap_or(now)) };
        }
        let address = net
            .interfaces
            .iter()
            .filter(|f| f.kind != "loopback" && f.up)
            .find_map(|f| f.addrs.first())
            .map(|a| a.split('/').next().unwrap_or(a).to_string());
        self.set_sampled(Sampled { address, down_since, disk_percent: disk_used(data_dir), memory_percent: memory_used() });
    }
}

/// Percent of the filesystem holding `dir` in use, as `df` counts it.
fn disk_used(dir: &Path) -> Option<f32> {
    let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the struct it's given; `path` is a valid C string.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let (total, free, avail) = (s.f_blocks as f64, s.f_bfree as f64, s.f_bavail as f64);
    let used = total - free;
    (used + avail > 0.0).then(|| (100.0 * used / (used + avail)) as f32)
}

fn memory_used() -> Option<f32> {
    meminfo_used(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

fn meminfo_used(text: &str) -> Option<f32> {
    let field = |name: &str| {
        text.lines().find_map(|l| l.strip_prefix(name)?.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
    };
    let (total, available) = (field("MemTotal:")?, field("MemAvailable:")?);
    (total > 0.0).then(|| (100.0 * (1.0 - available / total)) as f32)
}

static HEALTH: OnceLock<Arc<Health>> = OnceLock::new();

/// The running monitor, if one was started.
pub fn get() -> Option<Arc<Health>> {
    HEALTH.get().cloned()
}

/// Starts the monitor (once per process) on its own thread.
pub fn start(power: Arc<Mutex<crate::power::Report>>, data_dir: PathBuf) -> Arc<Health> {
    let health = HEALTH.get_or_init(|| Arc::new(Health::new(power))).clone();
    let h = health.clone();
    let _ = std::thread::Builder::new().name("health".into()).spawn(move || loop {
        h.sample(&data_dir);
        std::thread::sleep(SAMPLE);
    });
    health
}

/// A score-feed post arrived (no-op without a monitor).
pub fn fed() {
    if let Some(h) = HEALTH.get() {
        h.fed();
    }
}

/// A password attempt (no-op without a monitor).
pub fn password(ok: bool) {
    if let Some(h) = HEALTH.get() {
        h.password(ok);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Readings {
        Readings {
            monitored: true,
            temp_c: Some(52.0),
            power_known: true,
            address: Some("10.42.0.1".into()),
            disk_percent: Some(40.0),
            memory_percent: Some(30.0),
            ..Default::default()
        }
    }

    fn firing(c: &Checks, r: &Readings) -> Vec<&'static str> {
        assess(c, r).into_iter().filter(|f| f.firing).map(|f| f.key).collect()
    }

    #[test]
    fn all_clear_lists_every_enabled_check_and_fires_nothing() {
        let c = Checks::default();
        let f = assess(&c, &healthy());
        let lines: Vec<_> = f.iter().map(|f| f.line.as_str()).collect();
        assert_eq!(lines, ["CPU 52C", "POWER OK", "NET UP", "PASSWORD OK", "DISK 40%", "MEMORY 30%"], "feed is off by default");
        assert!(f.iter().all(|f| !f.firing));
    }

    #[test]
    fn each_check_fires_past_its_threshold() {
        let c = Checks { feed_minutes: 10.0, ..Default::default() };
        let r = Readings {
            temp_c: Some(78.0),
            dipped_recently: true,
            net_down_for: [Some(Duration::from_secs(120)), None, None],
            feed_quiet: Duration::from_secs(700),
            fed: true,
            bad_passwords: 5,
            disk_percent: Some(93.0),
            memory_percent: Some(91.0),
            ..healthy()
        };
        let f = assess(&c, &r);
        assert!(f.iter().all(|f| f.firing), "{f:?}");
        let lines: Vec<_> = f.iter().map(|f| f.line.as_str()).collect();
        assert_eq!(
            lines,
            ["CPU HOT 78C", "POWER DIPPED", "NET DOWN 2 MIN", "FEED QUIET 12 MIN", "5 BAD PASSWORDS", "DISK 93% FULL", "MEMORY 91% USED"]
        );
    }

    #[test]
    fn short_gaps_and_counts_below_threshold_dont_fire() {
        let c = Checks { feed_minutes: 10.0, ..Default::default() };
        let r = Readings { net_down_for: [Some(Duration::from_secs(10)), None, None], bad_passwords: 4, feed_quiet: Duration::from_secs(60), ..healthy() };
        assert!(firing(&c, &r).is_empty());
        // Nothing yet from the feed, but its time's up: that's an alert too.
        let r = Readings { feed_quiet: Duration::from_secs(601), ..healthy() };
        let f = assess(&c, &r);
        assert!(f.iter().any(|f| f.firing && f.line == "NO SCORE FEED"));
    }

    #[test]
    fn zero_or_off_disables_a_check_and_the_watch_picks_the_interface() {
        let c = Checks { temp_c: 0.0, power: false, network: NetWatch::Off, password_failures: 0, disk_percent: 0.0, memory_percent: 0.0, ..Default::default() };
        let r = Readings { temp_c: Some(99.0), under_voltage_now: true, bad_passwords: 50, ..healthy() };
        assert!(assess(&c, &r).is_empty());
        // Wi-Fi down for minutes, wired fine: only a Wi-Fi watch cares.
        let r = Readings { net_down_for: [None, None, Some(Duration::from_secs(300))], ..healthy() };
        assert!(firing(&Checks::default(), &r).is_empty());
        assert_eq!(firing(&Checks { network: NetWatch::Wifi, ..Default::default() }, &r), ["network"]);
    }

    #[test]
    fn the_radio_check_speaks_only_when_a_receiver_is_wanted() {
        let c = Checks::default();
        assert!(assess(&c, &healthy()).iter().all(|f| f.key != "radio"), "no receiver wanted: no line");
        let up = Readings { radio_wanted: true, ..healthy() };
        assert!(assess(&c, &up).iter().any(|f| f.key == "radio" && !f.firing && f.line == "RADIO OK"));
        let down = Readings { radio_wanted: true, radio_down_for: Some(Duration::from_secs(45)), ..healthy() };
        assert_eq!(firing(&c, &down), ["radio"]);
        assert!(firing(&Checks { radio: false, ..c }, &down).is_empty());
    }

    #[test]
    fn without_a_monitor_nothing_is_claimed() {
        let f = assess(&Checks::default(), &Readings::default());
        assert_eq!(f, [Finding { key: "monitor", firing: false, line: "NOT MONITORED".into() }]);
    }

    #[test]
    fn passwords_count_up_and_a_good_one_resets() {
        let h = Health::new(Default::default());
        for _ in 0..4 {
            h.password(false);
        }
        assert_eq!(h.readings().bad_passwords, 4);
        h.password(true);
        assert_eq!(h.readings().bad_passwords, 0);
    }

    #[test]
    fn reads_meminfo_and_settings_with_defaults() {
        let used = meminfo_used("MemTotal:  1000 kB\nMemFree: 100 kB\nMemAvailable:   250 kB\n").unwrap();
        assert!((used - 75.0).abs() < 1e-3);
        assert!(disk_used(Path::new("/")).is_some());
        let c: Checks = serde_json::from_str(r#"{"feed_minutes": 15}"#).unwrap();
        assert_eq!(c, Checks { feed_minutes: 15.0, ..Default::default() });
        let c: Checks = serde_json::from_str(r#"{"network": "wired", "page_seconds": 0}"#).unwrap();
        assert_eq!((c.network, c.clone().sanitized().page_seconds), (NetWatch::Wired, 1.0));
    }
}
