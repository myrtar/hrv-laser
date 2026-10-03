use std::time::Instant;

use anyhow::Result;

use super::{Dac, DacPoint, Pacer};

/// Stand-in for real hardware: consumes points at the configured rate so the rest
/// of the pipeline sees realistic timing, and reports throughput on shutdown.
pub struct SimDac {
    bits: u8,
    pacer: Pacer,
    started: Instant,
    points: u64,
}

impl SimDac {
    pub fn new(pps: u32, bits: u8) -> Self {
        Self { bits, pacer: Pacer::new(pps), started: Instant::now(), points: 0 }
    }
}

impl Dac for SimDac {
    fn name(&self) -> &str {
        "sim"
    }

    fn bits(&self) -> u8 {
        self.bits
    }

    fn write(&mut self, points: &[DacPoint]) -> Result<()> {
        self.points += points.len() as u64;
        self.pacer.wait_points(points.len());
        Ok(())
    }

    fn shutdown(&mut self) -> Result<()> {
        let secs = self.started.elapsed().as_secs_f64();
        eprintln!(
            "sim dac: {} points in {:.2}s ({:.0} pps), {} underruns",
            self.points,
            secs,
            self.points as f64 / secs,
            self.pacer.underruns
        );
        Ok(())
    }
}
