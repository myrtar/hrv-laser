//! The radio receiver: an RTL-SDR dongle, run through the stock `rtl_sdr` tool, watching
//! the channels the show's Radio items name (simplex, the fox, SSTV), and those on the scan
//! list of a Radio item that shows the strongest of a group.
//!
//! One dongle hears one slice of spectrum at a time. When a single tuning covers every
//! channel the receiver stays on it, at the lowest sample rate that does; otherwise it
//! goes round them (`scan`), stopping where the slide on the wall holds it. (USB traffic on a Pi 3 is shared with the Helios and Ethernet). `rtl_sdr` writes raw
//! samples to a pipe; `dsp` turns them into levels, squelch and a spectrum, published in a
//! shared `RadioState` that the Radio slide draws from and the panel shows. The tool is
//! restarted when it exits and when the channels change.

pub mod audio;
pub mod dsp;
pub mod scan;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::show::ShowStore;
use crate::source::Content;
use dsp::Analyzer;

/// `[sdr]` in the config: the dongle and how hard to drive it.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct SdrConfig {
    pub enabled: bool,
    /// `rtl_sdr -d`: the dongle's index, or its serial number.
    pub device: String,
    /// Tuner gain, dB; unset = the dongle's automatic gain.
    pub gain: Option<f32>,
    /// Frequency correction, parts per million.
    pub ppm: i32,
    /// Highest sample rate it may use. Higher reaches channels further apart, at more USB
    /// traffic (2 bytes a sample) on a bus the Helios shares.
    pub max_rate: u32,
    /// The capture tool. Anything that takes `rtl_sdr`'s arguments and writes unsigned
    /// 8-bit I/Q to stdout will do (a script playing a recording, for testing).
    pub program: String,
    /// The tool for scanning channels too far apart for one tuning; takes `rtl_tcp`'s
    /// arguments and speaks its protocol.
    pub scan_program: String,
}

impl Default for SdrConfig {
    fn default() -> Self {
        Self { enabled: false, device: "0".into(), gain: None, ppm: 0, max_rate: 1_024_000, program: "rtl_sdr".into(), scan_program: "rtl_tcp".into() }
    }
}

/// Sample rates the RTL2832U does cleanly.
pub const RATES: [u32; 4] = [250_000, 1_024_000, 1_400_000, 2_048_000];
/// A channel kept this far from the centre, clear of the dongle's DC spur.
const DC_GUARD_HZ: f64 = 20_000.0;
/// A wanted channel: frequency and squelch opening, dB over the noise floor.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub hz: u64,
    pub open_db: f32,
    /// Demodulate its audio: a keying trace or SSTV watch wants it.
    pub audio: bool,
    /// While scanning, stay this long on a transmission just starting here (it may break in).
    pub linger: Duration,
}

/// Where the dongle is tuned and what it can hear there.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tuning {
    pub centre_hz: u64,
    pub rate: u32,
    /// Channels inside it.
    pub channels: Vec<u64>,
    /// Channels too far from the rest to fit (the first item's channel always fits).
    pub left_out: Vec<u64>,
}

/// One tuning for the channels, at the lowest rate that holds as many of them as it can,
/// keeping the first. None when there's nothing to tune.
pub fn plan(wants: &[u64], max_rate: u32) -> Option<Tuning> {
    let first = *wants.first()?;
    let rates: Vec<u32> = RATES.iter().copied().filter(|&r| r <= max_rate.max(RATES[0])).collect();
    // Drop the channel furthest from the first until the rest fit.
    let mut keep: Vec<u64> = wants.to_vec();
    keep.dedup();
    let mut left_out = Vec::new();
    loop {
        for &rate in &rates {
            if let Some(centre) = centre_for(&keep, rate) {
                return Some(Tuning { centre_hz: centre, rate, channels: keep, left_out });
            }
        }
        let far = keep.iter().copied().enumerate().skip(1).max_by_key(|&(_, f)| f.abs_diff(first))?.0;
        left_out.push(keep.remove(far));
    }
}

/// A centre that puts every channel in the usable band and none on the DC spur.
fn centre_for(chans: &[u64], rate: u32) -> Option<u64> {
    let (lo, hi) = (*chans.iter().min()? as f64, *chans.iter().max()? as f64);
    let reach = dsp::USABLE as f64 * rate as f64 - dsp::CHANNEL_HZ as f64 / 2.0;
    let fits = |c: f64| chans.iter().all(|&f| ((f as f64 - c).abs() <= reach) && (f as f64 - c).abs() >= DC_GUARD_HZ);
    // The middle, then steps either side; a lone channel sits a quarter of the band off.
    let mid = if chans.len() == 1 { lo + reach / 2.0 } else { (lo + hi) / 2.0 };
    (0..200).flat_map(|k| [mid + 5_000.0 * k as f64, mid - 5_000.0 * k as f64]).find(|&c| fits(c)).map(|c| c.round() as u64)
}

/// What the receiver is doing, for the slide and the panel.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum Status {
    /// `[sdr] enabled = false`.
    #[default]
    Off,
    /// No Radio items in the show.
    Idle,
    Starting,
    Running,
    /// Something's wrong: no dongle, no `rtl_sdr`, the dongle busy ...
    Down(String),
}

/// A watched channel, as last measured.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ChannelState {
    pub hz: u64,
    /// Level and noise floor, dBFS.
    pub level: f32,
    pub floor: f32,
    /// The level over a longer moment, to rank channels by.
    pub steady: f32,
    /// It's been listened to at least once.
    pub measured: bool,
    pub open: bool,
    #[serde(skip)]
    pub open_since: Option<Instant>,
    /// When it last went quiet (None while open, or never heard yet).
    #[serde(skip)]
    pub quiet_since: Option<Instant>,
    /// How long it had been quiet when it last opened: blips under `BLIP` don't count as
    /// being heard, so a kerchunk doesn't spoil the silence before a real transmission.
    #[serde(skip)]
    pub quiet_before: Option<Duration>,
    /// When a real transmission (one over `BLIP`) last ended; the receiver's start at first.
    #[serde(skip)]
    pub heard_until: Option<Instant>,
    /// What's being sent, last `KEYING_SECONDS`, `ENVELOPE_HZ` values a second: 0 when the
    /// carrier's down, else the carrier's step plus the audio's level (0.15 + audio).
    #[serde(skip)]
    pub keying: VecDeque<f32>,
    /// The last SSTV mode heard, and when.
    pub sstv: Option<&'static str>,
    #[serde(skip)]
    pub sstv_at: Option<Instant>,
}

/// An opening shorter than this isn't a transmission (a kerchunk, a burst of noise).
pub const BLIP: Duration = Duration::from_secs(1);
/// The carrier's step in the keying trace, under the audio's level.
const CARRIER_STEP: f32 = 0.15;
/// The audio is left out of the keying trace this long after the squelch opens.
const SETTLE: Duration = Duration::from_millis(60);
/// The keying trace's length.
pub const KEYING_SECONDS: f32 = 6.0;

impl ChannelState {
    /// dB over the noise floor.
    pub fn over(&self) -> f32 {
        (self.level - self.floor).max(0.0)
    }

    /// Signal strength to rank by, dB over the noise. (Not the raw level: the dongle's
    /// gain and the noise differ from band to band.)
    pub fn strength(&self) -> f32 {
        (self.steady - self.floor).max(0.0)
    }
}

/// The receiver's shared state.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub status: Status,
    pub tuning: Option<Tuning>,
    pub channels: Vec<ChannelState>,
    /// dBFS, low to high frequency across `spectrum_hz`.
    #[serde(skip)]
    pub spectrum: Vec<f32>,
    #[serde(skip)]
    pub spectrum_hz: (u64, u64),
    /// When the receiver stopped working, for the self-check.
    #[serde(skip)]
    pub down_since: Option<Instant>,
}

impl Snapshot {
    pub fn channel(&self, hz: u64) -> Option<&ChannelState> {
        self.channels.iter().find(|c| c.hz == hz)
    }

    /// Whether it's listening to this channel now (scanning, it comes and goes).
    pub fn hears(&self, hz: u64) -> bool {
        self.tuning.as_ref().is_none_or(|t| t.channels.contains(&hz))
    }
}

#[derive(Default)]
pub struct RadioState {
    snap: Mutex<Snapshot>,
    /// The channel a slide on the wall is showing, and when it last said so.
    latch: Mutex<Option<(u64, Instant)>>,
    /// Per scanned group, the channels last featured, latest last.
    featured: Mutex<HashMap<String, VecDeque<u64>>>,
}

/// A slide that hasn't drawn for this long has let go of the receiver.
const LATCH: Duration = Duration::from_millis(700);

impl RadioState {
    pub fn snapshot(&self) -> Snapshot {
        self.snap.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A receiver state of its own, for tests that play the receiver's part.
    #[cfg(test)]
    pub fn standalone() -> Arc<Self> {
        Arc::default()
    }

    /// Holds the receiver on a channel; called with every frame a slide draws on the wall.
    pub fn latch(&self, hz: u64) {
        *self.latch.lock().unwrap_or_else(|e| e.into_inner()) = Some((hz, Instant::now()));
    }

    /// The channel it's held on, if a slide is showing one.
    pub fn latched(&self) -> Option<u64> {
        self.latch.lock().unwrap_or_else(|e| e.into_inner()).filter(|(_, at)| at.elapsed() < LATCH).map(|(hz, _)| hz)
    }

    /// The channel to feature from a group's scan list (see `scan::strongest`). `on_air`:
    /// it's going on the wall, so it counts as featured.
    pub fn feature(&self, group: &str, stops: &[scan::Stop], on_air: bool) -> Option<scan::Stop> {
        let snap = self.snapshot();
        let mut featured = self.featured.lock().unwrap_or_else(|e| e.into_inner());
        let recent = featured.entry(group.into()).or_default();
        let stop = scan::strongest(&snap, stops, recent)?.clone();
        if on_air {
            recent.push_back(stop.hz);
            while recent.len() > scan::SIT_OUT {
                recent.pop_front();
            }
        }
        Some(stop)
    }

    /// The channels to watch, keeping what's known of those it already was.
    fn watch(&self, wants: &[Want]) {
        self.update(|s| {
            let mut old = std::mem::take(&mut s.channels);
            s.channels = wants
                .iter()
                .map(|w| old.iter().position(|c| c.hz == w.hz).map_or_else(|| ChannelState { hz: w.hz, ..Default::default() }, |i| old.swap_remove(i)))
                .collect();
        });
    }

    pub(crate) fn update(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut self.snap.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn set_status(&self, status: Status) {
        self.update(|s| {
            let down = matches!(status, Status::Down(_));
            if down && s.down_since.is_none() {
                s.down_since = Some(Instant::now());
            } else if !down {
                s.down_since = None;
            }
            if !matches!(status, Status::Running) {
                s.channels.iter_mut().for_each(|c| c.open = false);
            }
            s.status = status;
        });
    }
}

static RADIO: OnceLock<Arc<RadioState>> = OnceLock::new();

/// The receiver, if `[sdr]` is enabled.
pub fn get() -> Option<Arc<RadioState>> {
    RADIO.get().cloned()
}

/// The channels the show's enabled Radio items want, the main playlist's first, in order,
/// then the ones to scan.
pub fn wanted(store: &ShowStore) -> Vec<Want> {
    let show = store.read();
    let items = show.items.iter().chain(show.groups.iter().flat_map(|g| g.items.iter()));
    let (mut out, mut scanned): (Vec<Want>, Vec<Want>) = Default::default();
    for item in items.filter(|i| i.enabled) {
        if let Content::Radio(r) = &item.content {
            let audio = r.wants_audio();
            let list = match &r.scan {
                Some(group) => {
                    scanned.extend(scan::stops(&show, group).into_iter().map(|s| Want { hz: s.hz, open_db: r.open_db, audio, linger: Duration::ZERO }));
                    continue;
                }
                None => Want { hz: r.hz(), open_db: r.open_db, audio, linger: if r.break_in { Duration::from_secs_f32(r.min_seconds.clamp(0.0, 30.0)) + LINGER } else { Duration::ZERO } },
            };
            add(&mut out, list);
        }
    }
    // An item of its own sets a channel's squelch, wherever it comes in the show.
    for w in scanned {
        add(&mut out, w);
    }
    out
}

/// Past the time a transmission needs to break in, for the show to notice it.
const LINGER: Duration = Duration::from_millis(750);

fn add(out: &mut Vec<Want>, w: Want) {
    match out.iter_mut().find(|o| o.hz == w.hz) {
        Some(o) => (o.audio, o.linger) = (o.audio | w.audio, o.linger.max(w.linger)),
        None if w.hz > 0 => out.push(w),
        None => {}
    }
}

/// Starts the receiver thread (once per process).
pub fn start(cfg: SdrConfig, store: Arc<ShowStore>) -> Arc<RadioState> {
    let state = RADIO.get_or_init(Arc::default).clone();
    let s = state.clone();
    let _ = std::thread::Builder::new().name("sdr".into()).spawn(move || run(cfg, store, s));
    state
}

/// How long to wait before trying again after a failure; doubles up to a cap.
const BACKOFF: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(30));

fn run(cfg: SdrConfig, store: Arc<ShowStore>, state: Arc<RadioState>) {
    let mut backoff = BACKOFF.0;
    loop {
        let wants = wanted(&store);
        let Some(tuning) = plan(&wants.iter().map(|w| w.hz).collect::<Vec<_>>(), cfg.max_rate) else {
            state.set_status(Status::Idle);
            state.update(|s| (s.tuning, s.channels) = (None, Vec::new()));
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        state.set_status(Status::Starting);
        let started = Instant::now();
        state.watch(&wants);
        let result = if tuning.left_out.is_empty() {
            capture(&cfg, &store, &state, &wants, &tuning)
        } else {
            scan::scan(&cfg, &store, &state, &wants, &scan::tunings(&wants, cfg.max_rate))
        };
        if result != RETUNE {
            state.set_status(Status::Down(result.clone()));
        }
        // A run that went well for a while starts over quickly; repeated failures slow down.
        backoff = if started.elapsed() > Duration::from_secs(60) { BACKOFF.0 } else { (backoff * 2).min(BACKOFF.1) };
        if result != RETUNE {
            eprintln!("radio: {result}; trying again in {} s", backoff.as_secs());
            std::thread::sleep(backoff);
        }
    }
}

/// Ends a capture because the show's channels changed.
const RETUNE: &str = "retuning";

/// `rtl_sdr` takes output blocks in multiples of this (512 will do; this is what USB likes).
const BLOCK: usize = 16_384;

/// Measures a tuning's channels, demodulating those that want it if `audio`.
fn analyzer_for(tuning: &Tuning, wants: &[Want], audio: bool) -> Analyzer {
    let channels: Vec<(f32, f32, bool)> = tuning
        .channels
        .iter()
        .map(|&hz| {
            let w = wants.iter().find(|w| w.hz == hz);
            ((hz as f64 - tuning.centre_hz as f64) as f32, w.map_or(10.0, |w| w.open_db), audio && w.is_some_and(|w| w.audio))
        })
        .collect();
    Analyzer::new(tuning.rate, &channels)
}

/// Runs the tool for one tuning until it exits or the channels change. The reason it ended.
fn capture(cfg: &SdrConfig, store: &ShowStore, state: &RadioState, wants: &[Want], tuning: &Tuning) -> String {
    let mut cmd = Command::new(&cfg.program);
    cmd.args(["-d", &cfg.device, "-f", &tuning.centre_hz.to_string(), "-s", &tuning.rate.to_string()]);
    cmd.args(["-g", &cfg.gain.map_or("0".into(), |g| format!("{g:.1}")), "-p", &cfg.ppm.to_string()]);
    // About 30 ms at a time; left to itself it saves up half a second at the lowest rate.
    let block = (tuning.rate as usize * 2 / 30 / BLOCK).max(1) * BLOCK;
    cmd.args(["-b", &block.to_string(), "-"]);
    let mut child = match cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return format!("{} not installed (scripts/sdr-setup.sh)", cfg.program),
        Err(e) => return format!("can't run {}: {e}", cfg.program),
    };
    let errors = keep_stderr(&mut child);
    let mut analyzer = analyzer_for(tuning, wants, true);
    state.update(|s| s.tuning = Some(tuning.clone()));
    eprintln!(
        "radio: {} at {:.4} MHz, {} k samples/s",
        tuning.channels.iter().map(|h| format!("{:.4}", *h as f64 / 1e6)).collect::<Vec<_>>().join(", "),
        tuning.centre_hz as f64 / 1e6,
        tuning.rate / 1000,
    );
    let Some(mut out) = child.stdout.take() else { return "no output from the tool".into() };
    let revision = store.revision();
    let mut buf = vec![0u8; 16 * 1024];
    let mut last_spectrum = Instant::now();
    let mut running = false;
    let reason = loop {
        let n = match out.read(&mut buf) {
            Ok(0) => break stopped(&errors),
            Ok(n) => n,
            Err(e) => break format!("reading samples: {e}"),
        };
        if !running {
            running = true;
            state.set_status(Status::Running);
        }
        if analyzer.feed(&buf[..n]) > 0 {
            publish(state, &mut analyzer, tuning, &mut last_spectrum);
        }
        if store.revision() != revision && wanted(store) != wants {
            break RETUNE.into();
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    reason
}

/// Measurements (5 ms each) before a new tuning's levels count.
const WARM_UP: usize = 12;

/// Copies the latest levels out; the spectrum ~15 times a second.
fn publish(state: &RadioState, a: &mut Analyzer, tuning: &Tuning, last_spectrum: &mut Instant) {
    // The first few after tuning are too few to go by.
    if a.made < WARM_UP {
        return;
    }
    let now = Instant::now();
    let spectrum = (now.duration_since(*last_spectrum) >= Duration::from_millis(66)).then(|| {
        *last_spectrum = now;
        a.spectrum()
    });
    state.update(|s| {
        for (&hz, c) in tuning.channels.iter().zip(&mut a.channels) {
            let Some(cs) = s.channels.iter_mut().find(|cs| cs.hz == hz) else { continue };
            (cs.level, cs.floor, cs.steady, cs.measured) = (c.level, c.floor, c.steady, true);
            let heard_from = *cs.heard_until.get_or_insert(now);
            match (cs.open, c.open) {
                (false, true) => {
                    (cs.open_since, cs.quiet_since) = (Some(now), None);
                    cs.quiet_before = Some(now.duration_since(heard_from));
                }
                (true, false) => {
                    if cs.open_since.is_some_and(|t| now.duration_since(t) >= BLIP) {
                        cs.heard_until = Some(now);
                    }
                    (cs.open_since, cs.quiet_since) = (None, Some(now));
                }
                _ => {}
            }
            if cs.quiet_since.is_none() && !c.open && cs.open_since.is_none() {
                // Never heard yet: quiet since the receiver started.
                cs.quiet_since = Some(now);
            }
            cs.open = c.open;
            if let Some(audio) = &mut c.audio {
                // The noise burst as the squelch opens isn't what's sent: carrier only, at first.
                let settled = cs.open_since.is_some_and(|t| now.duration_since(t) >= SETTLE);
                for e in audio.envelope.drain(..) {
                    cs.keying.push_back(match (c.open, settled) {
                        (false, _) => 0.0,
                        (true, false) => CARRIER_STEP,
                        (true, true) => CARRIER_STEP + e,
                    });
                }
                let keep = (KEYING_SECONDS * audio::ENVELOPE_HZ) as usize;
                while cs.keying.len() > keep {
                    cs.keying.pop_front();
                }
                if let Some(mode) = audio.sstv.take() {
                    eprintln!("radio: SSTV {mode} on {:.4} MHz", cs.hz as f64 / 1e6);
                    (cs.sstv, cs.sstv_at) = (Some(mode), Some(now));
                }
            }
        }
        if let Some((points, lo, hi)) = spectrum {
            s.spectrum = points;
            let c = tuning.centre_hz as f64;
            s.spectrum_hz = ((c + lo as f64) as u64, (c + hi as f64) as u64);
        }
    });
}

/// The tool's last few lines of complaint, collected on a thread of their own.
fn keep_stderr(child: &mut Child) -> Arc<Mutex<VecDeque<String>>> {
    let lines = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(err) = child.stderr.take() {
        let keep = lines.clone();
        let _ = std::thread::Builder::new().name("sdr-stderr".into()).spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut l = keep.lock().unwrap_or_else(|e| e.into_inner());
                l.push_back(line);
                if l.len() > 20 {
                    l.pop_front();
                }
            }
        });
    }
    lines
}

/// Why the tool stopped, in a few words, from what it printed.
fn stopped(errors: &Mutex<VecDeque<String>>) -> String {
    // Give the stderr thread a moment to catch the last lines.
    std::thread::sleep(Duration::from_millis(100));
    let lines = errors.lock().unwrap_or_else(|e| e.into_inner());
    let all = lines.iter().cloned().collect::<Vec<_>>().join("\n");
    explain(&all)
}

fn explain(stderr: &str) -> String {
    if stderr.contains("No supported devices") {
        "no RTL-SDR dongle found".into()
    } else if stderr.contains("usb_claim_interface") || stderr.contains("Failed to open") {
        "dongle busy (the kernel's DVB driver? see scripts/sdr-setup.sh)".into()
    } else if let Some(last) = stderr.lines().rev().find(|l| !l.trim().is_empty()) {
        format!("capture stopped: {}", last.trim())
    } else {
        "capture stopped".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_channel_sits_off_centre_at_the_lowest_rate() {
        let t = plan(&[146_520_000], 1_024_000).unwrap();
        assert_eq!(t.rate, 250_000);
        let off = t.centre_hz.abs_diff(146_520_000) as f64;
        assert!((DC_GUARD_HZ..=100_000.0).contains(&off), "{off}");
    }

    #[test]
    fn simplex_and_the_fox_share_the_lowest_rate() {
        let t = plan(&[146_520_000, 146_565_000], 1_024_000).unwrap();
        assert_eq!((t.rate, t.channels.len(), t.left_out.len()), (250_000, 2, 0), "{t:?}");
    }

    #[test]
    fn sstv_a_megahertz_away_needs_a_higher_rate_or_is_left_out() {
        let chans = [146_520_000, 146_565_000, 145_500_000];
        let t = plan(&chans, 2_048_000).unwrap();
        assert_eq!((t.rate, t.left_out.len()), (1_400_000, 0), "{t:?}");
        let t = plan(&chans, 1_024_000).unwrap();
        assert_eq!(t.rate, 250_000);
        assert_eq!(t.left_out, [145_500_000], "the one furthest from the first goes");
        assert!(plan(&[], 1_024_000).is_none());
    }

    #[test]
    fn explains_the_tools_failures() {
        assert_eq!(explain("No supported devices found.\n"), "no RTL-SDR dongle found");
        assert!(explain("usb_claim_interface error -6\nFailed to open rtlsdr device #0.").starts_with("dongle busy"));
        assert_eq!(explain(""), "capture stopped");
    }
}
