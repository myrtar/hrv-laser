//! Real-time output thread. Loops the current frame into the DAC without ever
//! stopping; new frames are swapped in at frame boundaries via a blanked transition.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, Result};

use crate::dac::{quantize, Dac};
use crate::frame::{Frame, LaserPoint};
use crate::geom::Vec2;
use crate::laser::LaserConfig;
use crate::optimizer::{self, OptimizerConfig};

#[derive(Default)]
pub struct StreamStats {
    pub points: AtomicU64,
    pub frame_swaps: AtomicU64,
}

pub struct Streamer {
    frames: Sender<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    handle: Option<JoinHandle<Result<()>>>,
}

impl Streamer {
    /// `chunk` is how many points go to the DAC per write; smaller = lower latency, more syscalls.
    pub fn spawn(dac: Box<dyn Dac>, opt: OptimizerConfig, laser: LaserConfig, chunk: usize) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(StreamStats::default());
        let handle = std::thread::Builder::new().name("laser-output".into()).spawn({
            let (stop, stats) = (stop.clone(), stats.clone());
            move || run(dac, rx, stop, stats, opt, laser, chunk.max(1))
        })?;
        Ok(Self { frames: tx, stop, stats, handle: Some(handle) })
    }

    pub fn submit(&self, frame: Frame) {
        if !frame.is_empty() {
            let _ = self.frames.send(Arc::new(frame));
        }
    }

    pub fn stats(&self) -> &StreamStats {
        &self.stats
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

fn run(
    mut dac: Box<dyn Dac>,
    rx: Receiver<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    stats: Arc<StreamStats>,
    opt: OptimizerConfig,
    laser: LaserConfig,
    chunk: usize,
) -> Result<()> {
    let bits = dac.bits();
    let to_dac = |p: &LaserPoint| quantize(&LaserPoint { intensity: laser.drive(p.intensity), ..*p }, bits);
    let mut current: Arc<Frame> = Arc::new(optimizer::blank_frame(&opt));
    let mut idx = 0;
    let mut transition: VecDeque<LaserPoint> = VecDeque::new();
    let mut last_pos = Vec2::ZERO;
    let mut buf = Vec::with_capacity(chunk);

    while !stop.load(Ordering::Relaxed) {
        buf.clear();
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
            buf.push(to_dac(&p));
        }
        dac.write(&buf)?;
        stats.points.fetch_add(buf.len() as u64, Ordering::Relaxed);
    }

    let mut park: Vec<_> = optimizer::travel(last_pos, Vec2::ZERO, &opt)
        .iter()
        .map(to_dac)
        .collect();
    park.push(to_dac(&LaserPoint::blank(Vec2::ZERO)));
    dac.write(&park)?;
    dac.shutdown()
}
