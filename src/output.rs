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
}

pub struct Streamer {
    frames: Sender<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    calibration: Arc<Mutex<Calibration>>,
    laser_shift: Option<Arc<AtomicI64>>,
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
        let laser_shift = gate.as_ref().map(LaserGate::shift_handle);
        let handle = std::thread::Builder::new().name("laser-output".into()).spawn({
            let (stop, stats, cal) = (stop.clone(), stats.clone(), calibration.clone());
            move || run(dac, gate, scope, rx, stop, stats, cal, opt, laser, pps, chunk.max(1))
        })?;
        Ok(Self { frames: tx, stop, stats, calibration, laser_shift, handle: Some(handle) })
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

    /// Current laser pin shift in µs, if there is a laser pin.
    pub fn laser_shift(&self) -> Option<i64> {
        self.laser_shift.as_ref().map(|s| s.load(Ordering::Relaxed))
    }

    /// Returns false if there is no laser pin to shift.
    pub fn set_laser_shift(&self, us: i64) -> bool {
        self.laser_shift.as_ref().map(|s| s.store(us, Ordering::Relaxed)).is_some()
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
    opt: OptimizerConfig,
    laser: LaserConfig,
    pps: u32,
    chunk: usize,
) -> Result<()> {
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
    let mut idx = 0;
    let mut transition: VecDeque<LaserPoint> = VecDeque::new();
    // Content position (for transitions between frames) and where the mirrors are.
    let mut last_pos = Vec2::ZERO;
    let mut last_dac = Vec2::ZERO;
    let mut buf = Vec::with_capacity(chunk);

    while !stop.load(Ordering::Relaxed) {
        buf.clear();
        let cal = calibration.lock().unwrap_or_else(|e| e.into_inner()).clone();
        while buf.len() < chunk {
            let p = match transition.pop_front() {
                Some(p) => p,
                None => {
                    if idx >= current.len() {
                        idx = 0;
                        // Only the newest frame matters; skip any that queued up behind it.
                        if let Some(next) = rx.try_iter().last() {
                            transition.extend(optimizer::travel(last_pos, next[0].pos, &opt));
                            current = next;
                            stats.frame_swaps.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    idx += 1;
                    current[idx - 1]
                }
            };
            last_pos = p.pos;
            let d = driven(&LaserPoint { pos: cal.apply(p.pos), ..p });
            last_dac = d.pos;
            buf.push(quantize(&d, bits));
            if scope.is_some() {
                tapped.push(ScopePoint::new(d.pos, p.pos, d.intensity));
            }
        }
        if let Some(s) = &scope {
            s.push(tapped.drain(..));
        }
        write(&mut dac, &buf)?;
        stats.points.fetch_add(buf.len() as u64, Ordering::Relaxed);
    }

    // Park the mirrors themselves at centre (in DAC space, not calibrated content space).
    let mut park: Vec<_> = optimizer::travel(last_dac, Vec2::ZERO, &opt)
        .iter()
        .map(to_dac)
        .collect();
    park.push(to_dac(&LaserPoint::blank(Vec2::ZERO)));
    write(&mut dac, &park)?;
    drop(write);
    // Laser off (gate thread joined) before the DAC goes quiet.
    drop(gate);
    dac.shutdown()
}
