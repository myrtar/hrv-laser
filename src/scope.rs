//! A tap on the output stream: the last few thousand points as they go out, for the web
//! oscilloscope view. Each point is kept twice: as sent to the DAC (after calibration:
//! scale, offset, flips, keystone, pincushion, and laser timing) and as the audience sees
//! it on the wall (before calibration, i.e. rectified, assuming the calibration is right,
//! with the laser on and off where the content has it).

use std::sync::Mutex;

/// About 1.6 s at 20K pps; a viewer that falls further behind skips ahead.
const CAPACITY: usize = 1 << 15;

use crate::geom::Vec2;

/// Which coordinates a viewer wants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// As seen on the wall: content before calibration.
    #[default]
    Floor,
    /// As sent to the mirrors: after calibration.
    Dac,
}

/// Wire format, 5 bytes: x, y as little-endian i16 (±32767 = field edge), then drive 0..255.
/// Each view has its own drive: laser timing moves it in what's sent, not on the wall.
#[derive(Clone, Copy, Default)]
pub struct ScopePoint {
    dac: [i16; 2],
    dac_drive: u8,
    floor: [i16; 2],
    floor_drive: u8,
}

impl ScopePoint {
    pub fn new(dac: Vec2, dac_drive: f32, floor: Vec2, floor_drive: f32) -> Self {
        let axis = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        let level = |d: f32| (d.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { dac: [axis(dac.x), axis(dac.y)], dac_drive: level(dac_drive), floor: [axis(floor.x), axis(floor.y)], floor_drive: level(floor_drive) }
    }
}

pub struct Scope {
    inner: Mutex<Ring>,
}

struct Ring {
    buf: Vec<ScopePoint>,
    /// Points ever pushed; the newest is at `(total - 1) % CAPACITY`.
    total: u64,
}

impl Default for Scope {
    fn default() -> Self {
        Self { inner: Mutex::new(Ring { buf: vec![ScopePoint::default(); CAPACITY], total: 0 }) }
    }
}

impl Scope {
    pub fn push(&self, points: impl IntoIterator<Item = ScopePoint>) {
        let mut r = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for p in points {
            let i = (r.total % CAPACITY as u64) as usize;
            r.buf[i] = p;
            r.total += 1;
        }
    }

    /// Appends points newer than `cursor` (at most `max`, the newest ones) to `out` in wire
    /// format and advances `cursor`. A new viewer should start with `cursor = 0`.
    pub fn read_since(&self, cursor: &mut u64, max: usize, view: View, out: &mut Vec<u8>) {
        let r = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let oldest_kept = r.total.saturating_sub(CAPACITY as u64);
        let from = (*cursor).max(oldest_kept).max(r.total.saturating_sub(max as u64));
        for n in from..r.total {
            let p = r.buf[(n % CAPACITY as u64) as usize];
            let ([x, y], drive) = if view == View::Dac { (p.dac, p.dac_drive) } else { (p.floor, p.floor_drive) };
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(drive);
        }
        *cursor = r.total;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_new_points_and_skips_ahead_when_behind() {
        let s = Scope::default();
        let mut cursor = 0;
        let mut out = Vec::new();
        s.push((0..3).map(|i| ScopePoint::new(Vec2::new(i as f32 / 2.0, -1.0), 1.0, Vec2::ZERO, 1.0)));
        s.read_since(&mut cursor, 100, View::Dac, &mut out);
        assert_eq!(out.len(), 15);
        assert_eq!(&out[10..15], &[0xff, 0x7f, 0x01, 0x80, 255]); // x = 1.0, y = -1.0, full drive
        out.clear();
        s.read_since(&mut cursor, 100, View::Dac, &mut out);
        assert!(out.is_empty());
        s.push((0..50).map(|_| ScopePoint::default()));
        s.read_since(&mut cursor, 10, View::Dac, &mut out);
        assert_eq!(out.len(), 50, "only the newest 10 points");
        assert_eq!(cursor, 53);
    }

    #[test]
    fn floor_view_reads_the_uncalibrated_position_and_untimed_drive() {
        let s = Scope::default();
        // Sent with the laser still off (timing holds it back); on the wall it's already on.
        s.push([ScopePoint::new(Vec2::new(0.5, 0.5), 0.0, Vec2::new(-1.0, 0.0), 1.0)]);
        let (mut a, mut b) = (0, 0);
        let (mut dac, mut floor) = (Vec::new(), Vec::new());
        s.read_since(&mut a, 10, View::Dac, &mut dac);
        s.read_since(&mut b, 10, View::Floor, &mut floor);
        assert_eq!(&dac[..2], &16384i16.to_le_bytes());
        assert_eq!(&floor[..2], &(-32767i16).to_le_bytes());
        assert_eq!((dac[4], floor[4]), (0, 255));
    }
}
