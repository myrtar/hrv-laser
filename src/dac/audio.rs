//! Sound-card backend via ALSA: I2S DAC HATs (IQaudio DAC+ / PCM5122) and USB interfaces.
//!
//! Channel 0 = X, 1 = Y, 2 = laser drive (only if the device has a third channel).
//! The card's own clock paces output: `writei` blocks while the buffer is full.
//! Points arrive at `pps` and are resampled to the card's rate; position is linearly
//! interpolated, laser drive is held so blanking edges stay sharp.

use std::time::Duration;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use anyhow::{Context, Result};

use super::{Dac, DacPoint};
use crate::config::AudioConfig;

pub struct AudioDac {
    pcm: PCM,
    rate: u32,
    channels: usize,
    resampler: Resampler,
    buf: Vec<i16>,
    underruns: u64,
}

impl AudioDac {
    pub fn open(cfg: &AudioConfig, pps: u32) -> Result<Self> {
        let pcm = PCM::new(&cfg.device, Direction::Playback, false)
            .with_context(|| format!("opening ALSA device {:?}", cfg.device))?;
        {
            let hw = HwParams::any(&pcm)?;
            hw.set_channels(cfg.channels).with_context(|| format!("{} channels not supported", cfg.channels))?;
            hw.set_rate_near(cfg.rate, ValueOr::Nearest)?;
            hw.set_format(Format::s16())?;
            hw.set_access(Access::RWInterleaved)?;
            let buffer = (cfg.rate as f32 * cfg.buffer_ms / 1000.0) as alsa::pcm::Frames;
            hw.set_buffer_size_near(buffer.max(64))?;
            hw.set_period_size_near((buffer / 4).max(16), ValueOr::Nearest)?;
            pcm.hw_params(&hw)?;
        }
        let hw = pcm.hw_params_current()?;
        let rate = hw.get_rate()?;
        eprintln!(
            "audio: {:?} {} Hz x{} ch, buffer {} frames ({:.1} ms){}",
            cfg.device,
            rate,
            cfg.channels,
            hw.get_buffer_size()?,
            hw.get_buffer_size()? as f32 * 1000.0 / rate as f32,
            if cfg.channels < 3 { " — no laser channel, blanking is NOT output" } else { "" },
        );
        drop(hw);

        Ok(Self {
            pcm,
            rate,
            channels: cfg.channels as usize,
            resampler: Resampler::new(pps, rate),
            buf: Vec::new(),
            underruns: 0,
        })
    }
}

/// Point stream at `pps` -> interleaved i16 frames at the card's rate.
struct Resampler {
    /// Points consumed per output frame (pps / rate).
    step: f64,
    phase: f64,
    prev: [f32; 3],
}

impl Resampler {
    fn new(pps: u32, rate: u32) -> Self {
        Self { step: pps as f64 / rate as f64, phase: 0.0, prev: [0.0; 3] }
    }

    fn process(&mut self, points: &[DacPoint], channels: usize, out: &mut Vec<i16>) {
        for p in points {
            // Midscale code = 0 V. Drive is unipolar: 0 V = off, positive full scale = full power.
            let next = [p.x as f32 - 32768.0, p.y as f32 - 32768.0, p.i as f32 / 2.0];
            while self.phase < 1.0 {
                let t = self.phase as f32;
                out.push((self.prev[0] + (next[0] - self.prev[0]) * t) as i16);
                out.push((self.prev[1] + (next[1] - self.prev[1]) * t) as i16);
                if channels > 2 {
                    out.push(self.prev[2] as i16);
                    out.extend(std::iter::repeat(0).take(channels - 3));
                }
                self.phase += self.step;
            }
            self.phase -= 1.0;
            self.prev = next;
        }
    }
}

impl Dac for AudioDac {
    fn name(&self) -> &str {
        "audio"
    }

    fn bits(&self) -> u8 {
        16
    }

    fn write(&mut self, points: &[DacPoint]) -> Result<()> {
        self.buf.clear();
        self.resampler.process(points, self.channels, &mut self.buf);

        let io = self.pcm.io_i16()?;
        let mut off = 0;
        while off < self.buf.len() {
            match io.writei(&self.buf[off..]) {
                Ok(frames) => off += frames * self.channels,
                Err(e) => {
                    self.underruns += 1;
                    self.pcm.try_recover(e, true).context("ALSA write failed")?;
                }
            }
        }
        Ok(())
    }

    fn latency(&self) -> Duration {
        // Before playback starts the queue is empty; errors (e.g. mid-recovery) count as 0.
        let frames = self.pcm.delay().unwrap_or(0).max(0);
        Duration::from_secs_f64(frames as f64 / self.rate as f64)
    }

    fn shutdown(&mut self) -> Result<()> {
        self.pcm.drain()?;
        eprintln!("audio dac: {} underruns", self.underruns);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: u16, y: u16, i: u16) -> DacPoint {
        DacPoint { x, y, i, aux: [0; 4] }
    }

    #[test]
    fn frame_count_tracks_rate_ratio_over_many_writes() {
        let mut r = Resampler::new(20_000, 48_000);
        let mut out = Vec::new();
        for _ in 0..1000 {
            r.process(&[pt(32768, 32768, 0); 20], 2, &mut out);
        }
        // 20k points at 20k pps = 1 s = 48k frames, give or take one.
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() <= 1, "{frames}");
    }

    #[test]
    fn extremes_and_midscale_map_to_full_i16_range() {
        let mut r = Resampler::new(1_000, 1_000);
        let mut out = Vec::new();
        r.process(&[pt(0, 65535, 0), pt(32768, 32768, 0), pt(0, 0, 0)], 2, &mut out);
        // One frame per point, each emitting the previous point.
        assert_eq!(&out[2..6], &[-32768, 32767, 0, 0]);
    }

    #[test]
    fn laser_channel_is_held_not_interpolated() {
        let mut r = Resampler::new(1_000, 4_000);
        let mut out = Vec::new();
        r.process(&[pt(0, 0, 65535), pt(65535, 65535, 0)], 4, &mut out);
        let drive: Vec<i16> = out.chunks(4).map(|f| f[2]).collect();
        // Frames during the second interval all carry the first point's full drive.
        assert_eq!(&drive[4..8], &[32767; 4]);
        assert!(out.chunks(4).all(|f| f[3] == 0));
    }
}
