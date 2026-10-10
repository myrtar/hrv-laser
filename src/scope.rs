//! A tap on the output stream: the last few thousand points exactly as they go to the
//! DAC (after calibration and laser drive), for the web oscilloscope view.

use std::sync::Mutex;

/// About 1.6 s at 20K pps; a viewer that falls further behind skips ahead.
const CAPACITY: usize = 1 << 15;

/// Wire format, 5 bytes: x, y as little-endian i16 (±32767 = field edge), then drive 0..255.
#[derive(Clone, Copy, Default)]
pub struct ScopePoint {
    pub x: i16,
    pub y: i16,
    pub drive: u8,
}

impl ScopePoint {
    pub fn new(x: f32, y: f32, drive: f32) -> Self {
        let axis = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        Self { x: axis(x), y: axis(y), drive: (drive.clamp(0.0, 1.0) * 255.0).round() as u8 }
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
    pub fn read_since(&self, cursor: &mut u64, max: usize, out: &mut Vec<u8>) {
        let r = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let oldest_kept = r.total.saturating_sub(CAPACITY as u64);
        let from = (*cursor).max(oldest_kept).max(r.total.saturating_sub(max as u64));
        for n in from..r.total {
            let p = r.buf[(n % CAPACITY as u64) as usize];
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.push(p.drive);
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
        s.push((0..3).map(|i| ScopePoint::new(i as f32 / 2.0, -1.0, 1.0)));
        s.read_since(&mut cursor, 100, &mut out);
        assert_eq!(out.len(), 15);
        assert_eq!(&out[10..15], &[0xff, 0x7f, 0x01, 0x80, 255]); // x = 1.0, y = -1.0, full drive
        out.clear();
        s.read_since(&mut cursor, 100, &mut out);
        assert!(out.is_empty());
        s.push((0..50).map(|_| ScopePoint::default()));
        s.read_since(&mut cursor, 10, &mut out);
        assert_eq!(out.len(), 50, "only the newest 10 points");
        assert_eq!(cursor, 53);
    }
}
