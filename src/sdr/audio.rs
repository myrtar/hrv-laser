//! A channel's FM audio, for the channels that need it: the keying trace (what's being
//! sent, Morse or voice, as an envelope) and the SSTV header (VIS) detector.
//!
//! Every sample is mixed down to the channel, summed down to about 50k samples/s, filtered
//! and halved to about 25k, then FM-demodulated (the phase step between samples). The rate
//! comes out at 25 000 or 25 600 samples/s for the RTL rates we use, so a 10 ms block is
//! exactly 100 Hz per bin and the SSTV tones (100 Hz apart) don't leak into each other.

use std::f32::consts::PI;

use super::dsp::C;

/// About where the first decimation lands.
const STAGE1_HZ: f32 = 50_000.0;
/// The envelope's rate: one value per 5 ms.
pub const ENVELOPE_HZ: f32 = 200.0;
/// The FIR that halves the rate after the first stage: keeps an FM voice channel (±8 kHz).
const FIR_TAPS: usize = 15;
const FIR_CUTOFF_HZ: f32 = 10_000.0;

#[derive(Clone, Debug)]
pub struct Audio {
    /// Mixer: the running phasor and its step per sample.
    phase: C,
    step: C,
    /// First stage: sums `d1` samples.
    d1: usize,
    acc: C,
    count: usize,
    /// FIR history (at stage-one rate) and taps; every other output is kept.
    hist: [C; FIR_TAPS],
    at: usize,
    taps: [f32; FIR_TAPS],
    odd: bool,
    prev: C,
    /// DC blocker for the envelope (a frequency offset shows as DC).
    dc_x: f32,
    dc_y: f32,
    env_sum: f32,
    env_n: usize,
    env_len: usize,
    /// Envelope values (RMS of the audio, radians per sample) since the last drain.
    pub envelope: Vec<f32>,
    pub vis: Vis,
    /// A decoded SSTV mode since the last drain.
    pub sstv: Option<&'static str>,
    /// Audio samples a second (25 000 or 25 600).
    #[allow(dead_code)]
    pub rate: f32,
}

impl Audio {
    /// `offset_hz`: the channel's distance from the tuning centre; `rate`: the RTL's.
    pub fn new(offset_hz: f32, rate: u32) -> Self {
        // The step nearest 50k samples/s that leaves a whole 200 samples/s at the end (so
        // 10 ms is a whole number of samples and the bins land on 100 Hz).
        let near = (rate as f32 / STAGE1_HZ).round() as usize;
        let d1 = (near.saturating_sub(4).max(1)..=near + 4)
            .filter(|d| (rate as usize).is_multiple_of(2 * d) && (rate as usize / (2 * d)).is_multiple_of(200))
            .min_by_key(|d| d.abs_diff(near))
            .unwrap_or(near.max(1));
        let stage1 = rate as f32 / d1 as f32;
        let a = -2.0 * PI * offset_hz / rate as f32;
        let mut taps = [0.0; FIR_TAPS];
        let fc = FIR_CUTOFF_HZ / stage1;
        let mid = (FIR_TAPS / 2) as f32;
        for (i, t) in taps.iter_mut().enumerate() {
            let x = i as f32 - mid;
            let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * PI * fc * x).sin() / (PI * x) };
            let hamming = 0.54 - 0.46 * (2.0 * PI * i as f32 / (FIR_TAPS - 1) as f32).cos();
            *t = sinc * hamming;
        }
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        let rate_out = stage1 / 2.0;
        Self {
            phase: C { re: 1.0, im: 0.0 },
            step: C { re: a.cos(), im: a.sin() },
            d1,
            acc: C::default(),
            count: 0,
            hist: [C::default(); FIR_TAPS],
            at: 0,
            taps,
            odd: false,
            prev: C::default(),
            dc_x: 0.0,
            dc_y: 0.0,
            env_sum: 0.0,
            env_n: 0,
            env_len: (rate_out / ENVELOPE_HZ).round() as usize,
            envelope: Vec::new(),
            vis: Vis::new(rate_out),
            sstv: None,
            rate: rate_out,
        }
    }

    /// One RTL sample.
    #[inline]
    pub fn push(&mut self, s: C) {
        self.acc = self.acc.add(s.mul(self.phase));
        self.phase = self.phase.mul(self.step);
        self.count += 1;
        if self.count < self.d1 {
            return;
        }
        // Keeps the phasor on the unit circle (rounding would shrink or grow it).
        let m = self.phase.norm().sqrt();
        self.phase = C { re: self.phase.re / m, im: self.phase.im / m };
        let x = self.acc;
        (self.acc, self.count) = (C::default(), 0);
        self.hist[self.at] = x;
        self.at = (self.at + 1) % FIR_TAPS;
        self.odd = !self.odd;
        if self.odd {
            return;
        }
        let mut y = C::default();
        for (k, t) in self.taps.iter().enumerate() {
            let h = self.hist[(self.at + k) % FIR_TAPS];
            y = C { re: y.re + h.re * t, im: y.im + h.im * t };
        }
        self.demod(y);
    }

    fn demod(&mut self, z: C) {
        // The phase step since the last sample: the instantaneous frequency.
        let d = z.mul(C { re: self.prev.re, im: -self.prev.im });
        self.prev = z;
        let f = d.im.atan2(d.re);
        if let Some(mode) = self.vis.push(f) {
            self.sstv = Some(mode);
        }
        let y = f - self.dc_x + 0.995 * self.dc_y;
        (self.dc_x, self.dc_y) = (f, y);
        self.env_sum += y * y;
        self.env_n += 1;
        if self.env_n >= self.env_len {
            self.envelope.push((self.env_sum / self.env_n as f32).sqrt());
            (self.env_sum, self.env_n) = (0.0, 0);
        }
    }
}

/// The four VIS tones.
const TONES: [f32; 4] = [1100.0, 1200.0, 1300.0, 1900.0];
const T1100: u8 = 1;
const T1200: u8 = 2;
const T1300: u8 = 3;
const T1900: u8 = 4;
/// Hops a 30 ms bit lasts (2.5 ms hops).
const BIT: usize = 12;
/// History kept, in hops: a leader's worth before the start bit, plus the ten bits.
const KEEP: usize = 80 + 10 * BIT + 8;

/// Finds an SSTV VIS header (leader 1900 Hz, start bit 1200, seven data bits 1100 = 1 /
/// 1300 = 0 least first, even parity, stop bit 1200; 30 ms a bit) in demodulated audio.
#[derive(Clone, Debug)]
pub struct Vis {
    /// Audio (radians per sample), the last 10 ms.
    ring: Vec<f32>,
    at: usize,
    filled: bool,
    hop: usize,
    since: usize,
    /// Goertzel coefficients per tone.
    coef: [f32; 4],
    /// The tone heard per hop (0 = none clear), oldest first.
    heard: Vec<u8>,
}

impl Vis {
    pub fn new(rate: f32) -> Self {
        let n = (rate / 100.0).round() as usize;
        let coef = TONES.map(|f| 2.0 * (2.0 * PI * f / rate).cos());
        Self { ring: vec![0.0; n], at: 0, filled: false, hop: (n / 4).max(1), since: 0, coef, heard: Vec::with_capacity(KEEP + 1) }
    }

    /// One audio sample; a mode's name when a header has just been read.
    pub fn push(&mut self, x: f32) -> Option<&'static str> {
        let n = self.ring.len();
        self.ring[self.at] = x;
        self.at = (self.at + 1) % n;
        self.filled |= self.at == 0;
        self.since += 1;
        if !self.filled || self.since < self.hop {
            return None;
        }
        self.since = 0;
        let tone = self.classify();
        self.heard.push(tone);
        if self.heard.len() > KEEP {
            self.heard.remove(0);
        }
        let mode = self.decode();
        if mode.is_some() {
            self.heard.clear();
        }
        mode
    }

    /// The tone in the last 10 ms, if one holds most of the sound.
    fn classify(&self) -> u8 {
        let n = self.ring.len();
        let mean = self.ring.iter().sum::<f32>() / n as f32;
        let energy: f32 = self.ring.iter().map(|x| (x - mean) * (x - mean)).sum();
        if energy <= 1e-9 {
            return 0;
        }
        let mut power = [0.0f32; 4];
        for (p, c) in power.iter_mut().zip(self.coef) {
            let (mut s1, mut s2) = (0.0f32, 0.0f32);
            for k in 0..n {
                let s = self.ring[(self.at + k) % n] - mean + c * s1 - s2;
                (s2, s1) = (s1, s);
            }
            *p = s1 * s1 + s2 * s2 - c * s1 * s2;
        }
        let best = (0..4).max_by(|&a, &b| power[a].total_cmp(&power[b])).unwrap_or(0);
        // A pure tone's Goertzel power is energy × n / 2; ask for most of that.
        if power[best] < 0.35 * energy * n as f32 / 2.0 {
            return 0;
        }
        best as u8 + 1
    }

    /// Reads a header whose start bit began exactly ten bits ago, so each is read once.
    fn decode(&self) -> Option<&'static str> {
        let h = &self.heard;
        if h.len() < KEEP {
            return None;
        }
        let e = h.len() - 10 * BIT - 1;
        // The start bit's first hop (the hop across the change itself may read as nothing).
        if h[e] != T1200 || h[e - 1] == T1200 || (h[e - 1] != T1900 && h[e - 2] != T1900) {
            return None;
        }
        // The leader before it: mostly 1900 Hz for 200 ms.
        let leader = h[e - 80..e].iter().filter(|&&t| t == T1900).count();
        if leader < 64 {
            return None;
        }
        // Each bit by a vote across its middle.
        let bit = |i: usize| {
            let c = e + i * BIT + BIT / 2;
            let mut votes = [0usize; 5];
            for &t in &h[c - 3..=c + 3] {
                votes[t as usize] += 1;
            }
            (0..5).max_by_key(|&t| votes[t]).filter(|&t| votes[t] >= 4).map(|t| t as u8)
        };
        if bit(0) != Some(T1200) || bit(9) != Some(T1200) {
            return None;
        }
        let mut code = 0u8;
        let mut ones = 0;
        for i in 0..8 {
            let one = match bit(1 + i)? {
                T1100 => true,
                T1300 => false,
                _ => return None,
            };
            if one {
                ones += 1;
                if i < 7 {
                    code |= 1 << i;
                }
            }
        }
        if ones % 2 != 0 {
            return None;
        }
        Some(mode_name(code))
    }
}

/// The common modes' VIS codes.
pub fn mode_name(code: u8) -> &'static str {
    match code {
        4 => "ROBOT 24",
        8 => "ROBOT 36",
        12 => "ROBOT 72",
        40 => "MARTIN M2",
        44 => "MARTIN M1",
        55 => "WRAASE SC2",
        56 => "SCOTTIE S2",
        60 => "SCOTTIE S1",
        76 => "SCOTTIE DX",
        93 => "PD 50",
        94 => "PD 290",
        95 => "PD 120",
        96 => "PD 180",
        97 => "PD 240",
        98 => "PD 160",
        99 => "PD 90",
        113 => "PASOKON P3",
        114 => "PASOKON P5",
        115 => "PASOKON P7",
        _ => "SSTV",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FM-modulates an audio frequency track onto a carrier at `offset` Hz (complex, RTL rate).
    fn fm(rate: u32, offset: f32, track: &[(f32, f32)], seed: &mut u32) -> Vec<C> {
        let mut out = Vec::new();
        let (mut carrier, mut audio) = (0.0f32, 0.0f32);
        for &(hz, secs) in track {
            for _ in 0..(secs * rate as f32) as usize {
                audio = (audio + 2.0 * PI * hz / rate as f32) % (2.0 * PI);
                // ±3 kHz deviation.
                let f = offset + 3000.0 * audio.sin() * if hz > 0.0 { 1.0 } else { 0.0 };
                carrier = (carrier + 2.0 * PI * f / rate as f32) % (2.0 * PI);
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = ((*seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.05;
                out.push(C { re: 0.5 * carrier.cos() + noise, im: 0.5 * carrier.sin() - noise });
            }
        }
        out
    }

    /// The VIS header for `code`, as (Hz, seconds).
    fn header(code: u8) -> Vec<(f32, f32)> {
        let mut t = vec![(1900.0, 0.3), (1200.0, 0.01), (1900.0, 0.3), (1200.0, 0.03)];
        let mut ones = 0;
        for i in 0..7 {
            let one = code >> i & 1 == 1;
            ones += one as u8;
            t.push((if one { 1100.0 } else { 1300.0 }, 0.03));
        }
        t.push((if ones % 2 == 1 { 1100.0 } else { 1300.0 }, 0.03));
        t.push((1200.0, 0.03));
        t.push((1500.0, 0.2));
        t
    }

    fn run(rate: u32, offset: f32, track: &[(f32, f32)]) -> (Audio, Vec<&'static str>) {
        let mut a = Audio::new(offset, rate);
        let mut seed = 3;
        let mut modes = Vec::new();
        for s in fm(rate, offset, track, &mut seed) {
            a.push(s);
            if let Some(m) = a.sstv.take() {
                modes.push(m);
            }
        }
        (a, modes)
    }

    /// `cargo test --release audio_cost -- --ignored --nocapture`: CPU per channel.
    #[test]
    #[ignore]
    fn audio_cost() {
        for rate in [250_000u32, 1_024_000, 2_048_000] {
            let mut a = Audio::new(-45_000.0, rate);
            let s: Vec<C> = (0..rate).map(|i| C { re: (i as f32 * 0.37).cos() * 0.3, im: (i as f32 * 0.37).sin() * 0.3 }).collect();
            let t = std::time::Instant::now();
            for x in &s {
                a.push(*x);
            }
            println!("{rate}: {:.1} ms per second of signal", t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    fn rates_come_out_at_whole_hundreds_per_10_ms() {
        for rate in [250_000, 1_024_000, 1_400_000, 2_048_000] {
            let a = Audio::new(30_000.0, rate);
            assert!((a.rate / 100.0).fract() == 0.0 && (24_000.0..=26_000.0).contains(&a.rate), "{rate}: {}", a.rate);
        }
    }

    #[test]
    fn reads_vis_headers_at_an_offset() {
        for (rate, code, name) in [(250_000, 8, "ROBOT 36"), (1_024_000, 44, "MARTIN M1"), (250_000, 60, "SCOTTIE S1"), (250_000, 99, "PD 90")] {
            let (_, modes) = run(rate, -45_000.0, &header(code));
            assert_eq!(modes, [name], "{rate} {code}");
        }
    }

    #[test]
    fn voice_like_tones_and_silence_read_as_no_header() {
        let track: Vec<(f32, f32)> = (0..60).map(|i| (300.0 + (i * 137 % 2200) as f32, 0.05)).collect();
        let (_, modes) = run(250_000, 30_000.0, &track);
        assert!(modes.is_empty(), "{modes:?}");
        let (_, modes) = run(250_000, 30_000.0, &[(0.0, 2.0)]);
        assert!(modes.is_empty());
    }

    #[test]
    fn the_envelope_follows_tone_keying() {
        // Morse "A" in MCW: dit, gap, dah, then quiet carrier.
        let (a, _) = run(250_000, 20_000.0, &[(0.0, 0.2), (800.0, 0.1), (0.0, 0.1), (800.0, 0.3), (0.0, 0.3)]);
        let e = &a.envelope;
        assert!((190..=210).contains(&e.len()), "{}", e.len());
        let at = |s: f32| e[(s * ENVELOPE_HZ) as usize];
        let (quiet, dit, gap, dah) = (at(0.15), at(0.25), at(0.37), at(0.55));
        assert!(dit > 5.0 * quiet && dah > 5.0 * quiet && dit > 5.0 * gap, "quiet {quiet} dit {dit} gap {gap} dah {dah}");
    }
}
