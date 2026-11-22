//! Hardware boundary. Everything above this works in normalized floats;
//! quantization to the DAC's bit depth happens here and only here.

#[cfg(feature = "alsa")]
mod audio;
pub mod helios;
mod pacer;
mod sim;

#[cfg(feature = "alsa")]
pub use audio::AudioDac;
pub use pacer::{sleep_until, Pacer};
pub use sim::SimDac;

use std::time::Duration;

use anyhow::Result;

use crate::frame::LaserPoint;

/// One quantized sample. u16 so backends of up to 16 bits share the type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DacPoint {
    pub x: u16,
    pub y: u16,
    pub i: u16,
    /// Levels (0..255) for the colour channels that don't carry the laser, by channel
    /// (red, green, blue, intensity): the signals in `crate::signals`. Only the Helios has
    /// them; other backends ignore this.
    pub aux: [u8; 4],
}

pub trait Dac: Send {
    fn name(&self) -> &str;

    /// Resolution of each channel, 1..=16.
    fn bits(&self) -> u8;

    /// Emit `points` at the device's scan rate. Blocks until the device can take more,
    /// which is what paces the output thread.
    fn write(&mut self, points: &[DacPoint]) -> Result<()>;

    /// How long until a point passed to the next `write` reaches the galvo
    /// (points already queued in the device ahead of it).
    fn latency(&self) -> Duration {
        Duration::ZERO
    }

    /// False while the device is unreachable and points are being thrown away (a USB DAC
    /// unplugged or wedged), so the UI can say nothing is reaching the mirrors.
    fn connected(&self) -> bool {
        true
    }

    /// How many times the device has had to be reconnected since the start.
    fn reconnects(&self) -> u64 {
        0
    }

    fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Maps [-1, 1] to [0, 2^bits - 1] and intensity [0, 1] to the same range.
pub fn quantize(p: &LaserPoint, bits: u8) -> DacPoint {
    let max = ((1u32 << bits) - 1) as f32;
    let axis = |v: f32| (((v.clamp(-1.0, 1.0) + 1.0) * 0.5) * max).round() as u16;
    DacPoint {
        x: axis(p.pos.x),
        y: axis(p.pos.y),
        i: (p.intensity.clamp(0.0, 1.0) * max).round() as u16,
        aux: [0; 4],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Vec2;

    #[test]
    fn quantize_spans_full_range() {
        for bits in [8u8, 12, 16] {
            let max = ((1u32 << bits) - 1) as u16;
            let lo = quantize(&LaserPoint::blank(Vec2::new(-1.0, -1.0)), bits);
            let hi = quantize(&LaserPoint::lit(Vec2::new(1.0, 1.0), 1.0), bits);
            assert_eq!((lo.x, lo.y, lo.i), (0, 0, 0));
            assert_eq!((hi.x, hi.y, hi.i), (max, max, max));
        }
    }

    #[test]
    fn quantize_clamps_out_of_range() {
        let p = quantize(&LaserPoint::lit(Vec2::new(3.0, -3.0), 2.0), 8);
        assert_eq!((p.x, p.y, p.i), (255, 0, 255));
    }
}
