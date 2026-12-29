//! Real-time output thread. Loops the current frame into the DAC without ever
//! stopping; new frames are swapped in at frame boundaries via a blanked transition.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};

use crate::calibration::Calibration;
use crate::dac::{quantize, Dac};
use crate::frame::{Frame, LaserPoint};
use crate::gate::LaserGate;
use crate::geom::Vec2;
use crate::laser::LaserConfig;
use crate::optimizer::{self, OptimizerConfig};
use crate::scope::{Scope, ScopePoint};

#[derive(Default)]
pub struct StreamStats {
    pub points: AtomicU64,
    pub frame_swaps: AtomicU64,
    /// Most recent DAC queue latency, µs.
    pub latency_us: AtomicU64,
    /// The DAC can't be reached: points are being thrown away.
    pub dac_down: AtomicBool,
    pub dac_reconnects: AtomicU64,
}

pub struct Streamer {
    frames: Sender<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    calibration: Arc<Mutex<Calibration>>,
    /// Laser timing, µs: applied by the laser pin if there is one, otherwise by moving the
    /// laser drive against the positions in the stream itself, a point at a time.
    laser_shift: Arc<AtomicI64>,
    pin: bool,
    pps: u32,
    /// Signals on the spare colour channels, swapped whole when they change.
    signals: crate::signals::Shared,
    handle: Option<JoinHandle<Result<()>>>,
}

impl Streamer {
    /// `chunk` is how many points go to the DAC per write; smaller = lower latency, more syscalls.
    /// `gate`, if given, switches the laser pin in step with the points; `scope`, if given,
    /// receives a copy of every point sent.
    pub fn spawn(
        dac: Box<dyn Dac>,
        gate: Option<LaserGate>,
        scope: Option<Arc<Scope>>,
        opt: OptimizerConfig,
        laser: LaserConfig,
        pps: u32,
        chunk: usize,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(StreamStats::default());
        let calibration = Arc::new(Mutex::new(Calibration::default()));
        let signals: crate::signals::Shared = Default::default();
        let pin = gate.is_some();
        let laser_shift = gate.as_ref().map_or_else(|| Arc::new(AtomicI64::new(0)), LaserGate::shift_handle);
        let handle = std::thread::Builder::new().name("laser-output".into()).spawn({
            let (stop, stats, cal, shift, sig) = (stop.clone(), stats.clone(), calibration.clone(), laser_shift.clone(), signals.clone());
            move || run(dac, gate, scope, rx, stop, stats, cal, shift, sig, opt, laser, pps, chunk.max(1))
        })?;
        Ok(Self { frames: tx, stop, stats, calibration, laser_shift, pin, pps, signals, handle: Some(handle) })
    }

    /// Signals for the spare colour channels, from the next chunk on. `free`: the channels
    /// that don't carry the laser (`Config::signal_channels`); the rest stay the laser's.
    /// They play from `start`, and `beacons` go over them, each from when it began (by `clock`).
    pub fn set_signals(&self, s: &crate::signals::Signals, start: f64, beacons: &[(crate::beacon::Beacon, f64)], free: &[usize]) {
        let laser: Vec<usize> = (0..4).filter(|c| !free.contains(c)).collect();
        let mut c = s.compile(start, &laser);
        for (b, start) in beacons {
            c.put_beacon(b, *start, &laser);
        }
        *self.signals.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(c);
    }

    /// The signals' clock: seconds of points handed to the DAC so far.
    pub fn clock(&self) -> f64 {
        self.stats.points.load(Ordering::Relaxed) as f64 / self.pps as f64
    }

    /// Calibration for the points sent from now on (takes effect within one chunk).
    pub fn set_calibration(&self, cal: &Calibration) {
        let mut c = self.calibration.lock().unwrap_or_else(|e| e.into_inner());
        if *c != *cal {
            *c = cal.clone();
        }
    }

    /// Frames are in content space; calibration is applied as they're sent.
    pub fn submit(&self, frame: Frame) {
        if !frame.is_empty() {
            let _ = self.frames.send(Arc::new(frame));
        }
    }

    pub fn stats(&self) -> &StreamStats {
        &self.stats
    }

    /// Current laser timing, µs.
    pub fn laser_shift(&self) -> i64 {
        self.laser_shift.load(Ordering::Relaxed)
    }

    pub fn set_laser_shift(&self, us: i64) {
        self.laser_shift.store(us, Ordering::Relaxed);
    }

    /// The step laser timing actually moves in, µs: one point when it's done in the stream,
    /// None when a laser pin times it to the microsecond.
    pub fn laser_shift_step_us(&self) -> Option<f64> {
        (!self.pin).then(|| 1e6 / self.pps as f64)
    }

    /// Parks the beam blanked at center and shuts the DAC down.
    pub fn stop(mut self) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        match self.handle.take().unwrap().join() {
            Ok(r) => r,
            Err(_) => Err(anyhow!("output thread panicked")),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut dac: Box<dyn Dac>,
    mut gate: Option<LaserGate>,
    scope: Option<Arc<Scope>>,
    rx: Receiver<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    calibration: Arc<Mutex<Calibration>>,
    laser_shift: Arc<AtomicI64>,
    signals: crate::signals::Shared,
    opt: OptimizerConfig,
    laser: LaserConfig,
    pps: u32,
    chunk: usize,
) -> Result<()> {
    // With a laser pin, it does the timing; otherwise the stream does, in whole points.
    let in_stream = gate.is_none();
    let mut delay = LaserDelay::default();
    let bits = dac.bits();
    let period = Duration::from_secs_f64(1.0 / pps as f64);
    let mut write = |dac: &mut Box<dyn Dac>, points: &[_]| {
        let latency = dac.latency();
        stats.latency_us.store(latency.as_micros() as u64, Ordering::Relaxed);
        if let Some(g) = &mut gate {
            g.schedule(points, Instant::now() + latency, period);
        }
        dac.write(points)
    };
    let driven = |p: &LaserPoint| LaserPoint { intensity: laser.drive(p.intensity), ..*p };
    let to_dac = |p: &LaserPoint| quantize(&driven(p), bits);
    let mut tapped = Vec::with_capacity(chunk);
    let mut current: Arc<Frame> = Arc::new(optimizer::blank_frame(&opt));
    // Points sent, as the signals' clock.
    let mut sent: u64 = 0;
    let mut idx = 0;
    let mut transition: VecDeque<LaserPoint> = VecDeque::new();
    // Content position (for transitions between frames) and where the mirrors are.
    let mut last_pos = Vec2::ZERO;
    let mut last_dac = Vec2::ZERO;
    let mut buf = Vec::with_capacity(chunk);

    while !stop.load(Ordering::Relaxed) {
        buf.clear();
        let cal = calibration.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let shift = if in_stream { points_for(laser_shift.load(Ordering::Relaxed), pps) } else { 0 };
        let sig = signals.lock().unwrap_or_else(|e| e.into_inner()).clone();
        while buf.len() < chunk {
            let p = match transition.pop_front() {
                Some(p) => p,
                None => {
                    if idx >= current.len() {
                        idx = 0;
                        // Only the newest frame matters; skip any that queued up behind it.
                        if let Some(next) = rx.try_iter().last() {
                            // Straight to its first stroke: its opening travel (from where
                            // its own loop ends) is only for when it repeats.
                            let entry = optimizer::entry(&next);
                            transition.extend(optimizer::travel(last_pos, next[entry].pos, &opt));
                            current = next;
                            idx = entry;
                            stats.frame_swaps.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    idx += 1;
                    current[idx - 1]
                }
            };
            last_pos = p.pos;
            let mut d = driven(&LaserPoint { pos: cal.apply(p.pos), ..p });
            // Outside the safety zone (or past the field's edge) the beam is off, whatever
            // the content asked for; the mirrors still go there.
            if !cal.in_zone(d.pos) {
                d.intensity = 0.0;
            }
            last_dac = d.pos;
            let s = delay.push(Sample { dac: d.pos, drive: d.intensity }, shift);
            let mut q = quantize(&LaserPoint { pos: s.dac, intensity: s.drive }, bits);
            if !sig.is_empty() {
                q.aux = sig.levels(sent as f64 / pps as f64);
            }
            sent += 1;
            buf.push(q);
            if scope.is_some() {
                // What's sent (timing applied) for the mirror view; the content as it should
                // look, untimed, for the wall view.
                tapped.push(ScopePoint::new(s.dac, s.drive, p.pos, d.intensity));
            }
        }
        if let Some(s) = &scope {
            s.push(tapped.drain(..));
        }
        write(&mut dac, &buf)?;
        stats.points.fetch_add(buf.len() as u64, Ordering::Relaxed);
        stats.dac_down.store(!dac.connected(), Ordering::Relaxed);
        stats.dac_reconnects.store(dac.reconnects(), Ordering::Relaxed);
    }

    // Park the mirrors themselves at centre (in DAC space, not calibrated content space).
    let mut park: Vec<_> = optimizer::travel(last_dac, Vec2::ZERO, &opt)
        .iter()
        .map(to_dac)
        .collect();
    park.push(to_dac(&LaserPoint::blank(Vec2::ZERO)));
    write(&mut dac, &park)?;
    // Laser off (gate thread joined) before the DAC goes quiet.
    drop(gate);
    dac.shutdown()
}

/// Furthest the laser drive can be moved against the positions, in points.
const MAX_SHIFT_POINTS: usize = 2000;

/// Laser timing in µs as whole points at `pps`.
fn points_for(us: i64, pps: u32) -> i64 {
    let max = MAX_SHIFT_POINTS as i64;
    ((us as f64 * pps as f64 / 1e6).round() as i64).clamp(-max, max)
}

/// One outgoing point: where the mirrors go, and the laser drive.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    dac: Vec2,
    drive: f32,
}

/// Moves the laser's on/off against the mirror positions by whole points, for outputs
/// that carry both in one stream (the Helios): the galvos lag their input, the laser
/// doesn't. + = laser later (each point gets the drive of the one `shift` before it);
/// − = laser earlier (the positions are held back instead).
#[derive(Default)]
struct LaserDelay {
    history: VecDeque<Sample>,
}

impl LaserDelay {
    fn push(&mut self, s: Sample, shift: i64) -> Sample {
        self.history.push_back(s);
        if self.history.len() > MAX_SHIFT_POINTS + 1 {
            self.history.pop_front();
        }
        let back = |n: u64| -> Option<&Sample> {
            let n = n as usize;
            self.history.len().checked_sub(n + 1).and_then(|i| self.history.get(i))
        };
        match shift {
            0 => s,
            k if k > 0 => Sample { drive: back(k as u64).map_or(0.0, |o| o.drive), ..s },
            k => {
                let o = back(k.unsigned_abs()).or(self.history.front()).copied().unwrap_or(s);
                Sample { dac: o.dac, drive: s.drive }
            }
        }
    }
}

/// Every point a `Tape` was given.
#[cfg(test)]
pub type Recorded = Arc<Mutex<Vec<crate::dac::DacPoint>>>;

/// A DAC for tests that keeps what it's sent, at the pace a real one would take it.
#[cfg(test)]
pub struct Tape(Recorded, crate::dac::Pacer);

#[cfg(test)]
impl Tape {
    pub fn new(points: Recorded, pps: u32) -> Self {
        Self(points, crate::dac::Pacer::new(pps))
    }
}

#[cfg(test)]
impl Dac for Tape {
    fn name(&self) -> &str {
        "tape"
    }
    fn bits(&self) -> u8 {
        12
    }
    fn write(&mut self, points: &[crate::dac::DacPoint]) -> Result<()> {
        self.0.lock().unwrap().extend_from_slice(points);
        self.1.wait_points(points.len());
        Ok(())
    }
}

#[cfg(test)]
mod signal_tests {
    use super::*;

    #[test]
    fn a_beacon_sends_with_the_laser_dark_and_goes_off_when_the_output_stops() {
        let tape = Recorded::default();
        let (pps, opt) = (20_000, OptimizerConfig::default());
        let dac = Box::new(Tape::new(tape.clone(), pps));
        let s = Streamer::spawn(dac, None, None, opt, LaserConfig::default(), pps, 64).unwrap();
        // 60 WPM: a 20 ms dit every 160 ms. No frame is ever submitted, so the laser has nothing to draw.
        let b = serde_json::from_str(r#"{"channel":"blue","text":"E","wpm":60,"pause_seconds":0}"#).unwrap();
        s.set_signals(&Default::default(), 0.0, &[(b, 0.0)], &[0, 2, 3]);
        while s.clock() < 0.5 {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.stop().unwrap();
        let points = tape.lock().unwrap();
        assert!(points.iter().all(|p| p.i == 0), "the laser stays off");
        assert!(points.iter().all(|p| (p.aux[0], p.aux[1], p.aux[3]) == (0, 0, 0)), "only blue sends");
        let keyed: Vec<bool> = points.iter().map(|p| p.aux[2] == 255).collect();
        assert!((3201..3599).all(|i| keyed[i]) && (3601..6399).all(|i| !keyed[i]), "the second dit, on time to within a point");
        assert_eq!(points.last().unwrap().aux, [0; 4], "stopping the output turns the emitter off");
    }
}

#[cfg(test)]
mod delay_tests {
    use super::*;

    fn run(shift: i64, lit: &[bool]) -> Vec<(f32, bool)> {
        let mut d = LaserDelay::default();
        lit.iter()
            .enumerate()
            .map(|(i, &on)| {
                let s = d.push(Sample { dac: Vec2::new(i as f32, 0.0), drive: if on { 1.0 } else { 0.0 } }, shift);
                (s.dac.x, s.drive > 0.0)
            })
            .collect()
    }

    #[test]
    fn later_moves_the_laser_onto_later_positions() {
        // Lit on points 2 and 3; two points later, it's lit at positions 4 and 5.
        let out = run(2, &[false, false, true, true, false, false, false]);
        let lit: Vec<f32> = out.iter().filter(|o| o.1).map(|o| o.0).collect();
        assert_eq!(lit, [4.0, 5.0]);
        assert!(out.iter().enumerate().all(|(i, o)| o.0 == i as f32), "positions untouched");
    }

    #[test]
    fn earlier_holds_the_positions_back_instead() {
        let out = run(-2, &[false, false, true, true, false, false, false]);
        // Lit on output points 2 and 3, which now carry positions 0 and 1.
        let lit: Vec<f32> = out.iter().filter(|o| o.1).map(|o| o.0).collect();
        assert_eq!(lit, [0.0, 1.0]);
    }

    #[test]
    fn microseconds_become_whole_points() {
        assert_eq!(points_for(0, 20_000), 0);
        assert_eq!(points_for(150, 20_000), 3);
        assert_eq!(points_for(-160, 20_000), -3);
        assert_eq!(points_for(1_000_000, 20_000), MAX_SHIFT_POINTS as i64);
        assert_eq!(run(0, &[true, false]), [(0.0, true), (1.0, false)]);
    }
}
